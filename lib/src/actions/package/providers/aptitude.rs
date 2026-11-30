//! apt on Debian, Ubuntu and their derivatives. Repositories are written as deb822 files,
//! PPAs are added with `add-apt-repository`

use super::PackageProvider;
use crate::actions::package::{
    repository::{PackageRepository, RepositoryKey},
    PackageVariant,
};
use crate::actions::{Error, Result};
use crate::atoms::command::Exec;
use crate::contexts::Facts;
use crate::runner::{self, CommandSpec, Runner};
use crate::steps::Step;
use crate::utilities;
use std::sync::Arc;
use tracing::warn;
use which::which;

/// apt, as `aptitude`, `apt` or `apt-get`. Installs only the missing packages, and reads the
/// package lists first when they don't have one of them. Changes go through `apt-get`, whose
/// command line is stable for scripts; `apt list` only reads
#[derive(Clone)]
pub struct Aptitude {
    /// Runs `dpkg-query` and `apt list` to find the installed and the upgradable packages
    runner: Arc<dyn Runner>,
}

impl Default for Aptitude {
    fn default() -> Self {
        Self {
            runner: runner::system(),
        }
    }
}

impl Aptitude {
    /// The requested packages that dpkg doesn't list as installed (`ii`)
    fn missing(&self, package: &PackageVariant) -> Result<Vec<String>> {
        let command =
            CommandSpec::new("dpkg-query").args(["-W", "-f=${db:Status-Abbrev}${Package}\\n"]);
        let installed = super::listed(&*self.runner, &command, |line| line.strip_prefix("ii "))?;

        Ok(super::missing(package, |p| installed.contains(p)))
    }

    /// The requested packages that `apt list --upgradable` lists, like
    /// `git/stable 1:2.39.5 amd64 [upgradable from: 1:2.39.2]`. It compares with the package
    /// lists from the last `apt update`
    fn outdated(&self, installed: &[String]) -> Result<Vec<String>> {
        if installed.is_empty() {
            return Ok(vec![]);
        }

        let command = CommandSpec::new("apt").args(["list", "--upgradable"]);
        let upgradable = super::listed(&*self.runner, &command, |line| {
            line.split_once('/').map(|(name, _)| name)
        })?;

        Ok(installed
            .iter()
            .filter(|p| upgradable.contains(*p))
            .cloned()
            .collect())
    }

    /// The `packages` that apt's package lists don't have, like on a fresh system before the
    /// first `apt update`. `apt-cache policy` prints nothing for a package it doesn't know, and
    /// `Candidate: (none)` for one it knows only by name
    fn unknown(&self, packages: &[String]) -> Result<Vec<String>> {
        if packages.is_empty() {
            return Ok(vec![]);
        }

        let command = CommandSpec::new("apt-cache")
            .arg("policy")
            .args(packages.iter().cloned());
        let output = super::query(&*self.runner, &command)?;
        let policy = String::from_utf8_lossy(&output.stdout);
        let known = with_candidate(&policy);
        Ok(packages
            .iter()
            .filter(|p| !known.contains(p.as_str()))
            .cloned()
            .collect())
    }

    /// `apt-get install` for `targets`, after `apt-get update` if the package lists don't have some of
    /// the `missing` ones. Local `.deb` files aren't in the lists
    fn install_steps(
        &self,
        package: &PackageVariant,
        targets: Vec<String>,
        missing: &[String],
    ) -> Result<Vec<Step>> {
        let mut steps = vec![];
        if !package.file && !self.unknown(missing)?.is_empty() {
            steps.push(self.apt_update());
        }

        // The executor runs the steps before it plans the next action, which asks again
        self.runner.forget();
        steps.push(self.install_step(package, targets));
        Ok(steps)
    }

    /// `apt-get install` for the packages
    fn install_step(&self, package: &PackageVariant, packages: Vec<String>) -> Step {
        self.apt_get_install(package.extra_args.iter().cloned().chain(packages))
    }

    /// `apt-get install` with `arguments`. `apt-get` keeps the downloaded packages, unlike
    /// `apt`, so it's told not to
    fn apt_get_install(&self, arguments: impl Iterator<Item = String>) -> Step {
        let options = [
            "install",
            "--yes",
            "-o",
            "APT::Keep-Downloaded-Packages=false",
        ];
        self.privileged_exec(
            "apt-get",
            options
                .into_iter()
                .map(String::from)
                .chain(arguments)
                .collect(),
        )
    }

    /// Keeps apt and the package scripts from asking questions
    fn env(&self) -> Vec<(String, String)> {
        vec![(
            String::from("DEBIAN_FRONTEND"),
            String::from("noninteractive"),
        )]
    }

    /// Runs `command` with the privilege provider and without questions
    fn privileged_exec(&self, command: &str, arguments: Vec<String>) -> Step {
        Step::new(Exec {
            command: String::from(command),
            arguments,
            environment: self.env(),
            ..Default::default()
        })
        .as_root()
    }

    /// Installs what comtrya itself needs, like `curl` for repository keys
    fn apt_install(&self, packages: &[&str]) -> Step {
        self.apt_get_install(packages.iter().map(std::string::ToString::to_string))
    }

    /// Reads the package lists again, after a repository was added
    fn apt_update(&self) -> Step {
        self.privileged_exec("apt-get", vec![String::from("update")])
    }

    /// Where the key of a repository is downloaded to, and what `Signed-By` points to
    fn key_path(key: &RepositoryKey) -> String {
        let key_name = key
            .name
            .clone()
            .unwrap_or_else(|| utilities::sha256(&key.url));
        format!("/usr/share/keyrings/{key_name}.asc")
    }
}

/// The packages in the output of `apt-cache policy` that have a version to install: each
/// package is a line `name:`, followed by indented lines like `Candidate: 7.88.1-10`
fn with_candidate(policy: &str) -> std::collections::HashSet<&str> {
    let mut known = std::collections::HashSet::new();
    let mut current = None;
    for line in policy.lines() {
        if !line.starts_with(char::is_whitespace) {
            current = line.strip_suffix(':');
        } else if let Some(candidate) = line.trim().strip_prefix("Candidate:") {
            if candidate.trim() != "(none)" {
                known.extend(current);
            }
        }
    }
    known
}

/// A repository in the one-line format `<uri> <suite> [<component>...]`,
/// e.g. `https://download.docker.com/linux/debian trixie stable`
struct DebRepository<'a> {
    /// Where the repository is, like `https://download.docker.com/linux/debian`
    uri: &'a str,
    /// The release, like `trixie`
    suite: &'a str,
    /// The parts of the release, like `main` or `stable`. Can be empty
    components: Vec<&'a str>,
}

impl<'a> DebRepository<'a> {
    /// Splits the one-line format, and fails without a URI and a suite
    fn parse(name: &'a str) -> Result<Self> {
        let mut parts = name.split_whitespace();

        match (parts.next(), parts.next()) {
            (Some(uri), Some(suite)) => Ok(DebRepository {
                uri,
                suite,
                components: parts.collect(),
            }),
            _ => Err(Error::Invalid {
                field: "name",
                problem: format!("must be '<uri> <suite> [<component>...]', got '{name}'"),
            }),
        }
    }

    /// Path of the deb822 sources file, derived from the URI, so running again updates the same file
    fn sources_path(&self) -> String {
        let name = self
            .uri
            .split_once("://")
            .map_or(self.uri, |(_, rest)| rest)
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '.')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("-");

        format!("/etc/apt/sources.list.d/comtrya-{name}.sources")
    }

    /// The contents of the sources file
    fn deb822(&self, signed_by: Option<&str>) -> String {
        let mut contents = format!("Types: deb\nURIs: {}\nSuites: {}\n", self.uri, self.suite);

        if !self.components.is_empty() {
            contents.push_str(&format!("Components: {}\n", self.components.join(" ")));
        }

        if let Some(signed_by) = signed_by {
            contents.push_str(&format!("Signed-By: {signed_by}\n"));
        }

        contents
    }
}

impl PackageProvider for Aptitude {
    fn name(&self) -> &str {
        "Aptitude"
    }

    fn available(&self) -> bool {
        if which("apt-get").is_ok() {
            true
        } else {
            warn!(message = "apt-get not available");
            false
        }
    }

    fn bootstrap(&self, _facts: &Facts) -> Vec<Step> {
        // apt can't be installed by comtrya
        vec![]
    }

    fn has_repository(&self, repository: &PackageRepository) -> bool {
        if repository.name.starts_with("ppa:") {
            return false;
        }

        let Ok(deb) = DebRepository::parse(&repository.name) else {
            return false;
        };

        let signed_by = repository.key.as_ref().map(Aptitude::key_path);
        let key_present = signed_by
            .as_ref()
            .is_none_or(|path| std::path::Path::new(path).exists());

        key_present
            && std::fs::read_to_string(deb.sources_path())
                .is_ok_and(|contents| contents == deb.deb822(signed_by.as_deref()))
    }

    fn add_repository(&self, repository: &PackageRepository, _facts: &Facts) -> Result<Vec<Step>> {
        let mut steps: Vec<Step> = vec![];

        // PPAs only exist on Ubuntu, which still ships add-apt-repository
        if repository.name.starts_with("ppa:") {
            if which("add-apt-repository").is_err() {
                steps.push(self.apt_install(&["software-properties-common"]));
            }

            steps.push(self.privileged_exec(
                "add-apt-repository",
                vec![String::from("--yes"), repository.name.clone()],
            ));
            steps.push(self.apt_update());

            return Ok(steps);
        }

        let deb = DebRepository::parse(&repository.name)?;

        let signed_by = match &repository.key {
            Some(key) => {
                let key_path = Aptitude::key_path(key);

                if which("curl").is_err() {
                    steps.push(self.apt_install(&["curl", "ca-certificates"]));
                }

                steps.push(self.privileged_exec(
                    "curl",
                    vec![
                        String::from("-fsSL"),
                        String::from("-o"),
                        key_path.clone(),
                        key.url.clone(),
                    ],
                ));

                Some(key_path)
            }
            None => None,
        };

        // Write a deb822 .sources file, the format apt recommends since Debian 13.
        // The contents and path are passed as arguments, so the shell never interprets them.
        steps.push(self.privileged_exec(
            "sh",
            vec![
                String::from("-c"),
                String::from(r#"printf '%s' "$1" > "$2""#),
                String::from("sh"),
                deb.deb822(signed_by.as_deref()),
                deb.sources_path(),
            ],
        ));
        steps.push(self.apt_update());

        Ok(steps)
    }

    /// The missing packages. Local `.deb` files are always installed, dpkg knows them by
    /// their package name only
    fn query(&self, package: &PackageVariant) -> Result<Vec<String>> {
        if package.file {
            return Ok(package.packages());
        }
        self.missing(package)
    }

    fn install(&self, package: &PackageVariant, _facts: &Facts) -> Result<Vec<Step>> {
        let missing = self.query(package)?;
        if missing.is_empty() {
            return Ok(vec![]);
        }

        self.install_steps(package, missing.clone(), &missing)
    }

    /// `apt-get install` installs the missing packages and upgrades the outdated ones alike
    fn upgrade(&self, package: &PackageVariant, _facts: &Facts) -> Result<Vec<Step>> {
        let missing = self.missing(package)?;
        let outdated = self.outdated(&super::installed(package, &missing))?;
        let targets: Vec<String> = package
            .packages()
            .into_iter()
            .filter(|p| missing.contains(p) || outdated.contains(p))
            .collect();
        if targets.is_empty() {
            return Ok(vec![]);
        }

        self.install_steps(package, targets, &missing)
    }

    fn remove(&self, package: &PackageVariant, _facts: &Facts) -> Result<Vec<Step>> {
        let installed = super::installed(package, &self.missing(package)?);
        if installed.is_empty() {
            return Ok(vec![]);
        }

        self.runner.forget();
        Ok(vec![self.privileged_exec(
            "apt-get",
            [String::from("remove"), String::from("--yes")]
                .into_iter()
                .chain(installed)
                .collect(),
        )])
    }
}

#[cfg(test)]
mod test {
    use crate::actions::package::repository::RepositoryKey;
    use crate::atoms::RunAs;
    use crate::contexts::Facts;
    use pretty_assertions::assert_eq;

    use super::*;

    fn add_repository(repository: PackageRepository) -> Vec<String> {
        Aptitude::default()
            .add_repository(&repository, &Facts::default())
            .unwrap()
            .iter()
            .map(|step| step.atom.to_string())
            .collect()
    }

    #[test]
    fn test_parse_repository() {
        let deb =
            DebRepository::parse("https://download.docker.com/linux/debian trixie stable").unwrap();

        assert_eq!("https://download.docker.com/linux/debian", deb.uri);
        assert_eq!("trixie", deb.suite);
        assert_eq!(vec!["stable"], deb.components);
        assert_eq!(
            "/etc/apt/sources.list.d/comtrya-download.docker.com-linux-debian.sources",
            deb.sources_path()
        );

        assert!(DebRepository::parse("https://example.com").is_err());
    }

    #[test]
    fn test_deb822() {
        let deb = DebRepository::parse("https://example.com/debian trixie main contrib").unwrap();

        assert_eq!(
            "Types: deb\nURIs: https://example.com/debian\nSuites: trixie\nComponents: main contrib\nSigned-By: /usr/share/keyrings/example.asc\n",
            deb.deb822(Some("/usr/share/keyrings/example.asc"))
        );

        // Flat repositories have no components
        let deb = DebRepository::parse("https://example.com/debian ./").unwrap();
        assert_eq!(
            "Types: deb\nURIs: https://example.com/debian\nSuites: ./\n",
            deb.deb822(None)
        );
    }

    #[test]
    fn test_add_repository_without_key() {
        let steps = add_repository(PackageRepository {
            name: String::from("https://example.com/debian trixie main"),
            ..Default::default()
        });

        assert_eq!(2, steps.len());
        assert!(steps[0].contains("sh -c"));
        assert!(steps[0].contains("URIs: https://example.com/debian"));
        assert!(steps[0].contains("/etc/apt/sources.list.d/comtrya-example.com-debian.sources"));
        assert!(!steps[0].contains("Signed-By"));
        assert!(steps[1].contains("apt-get update"));
    }

    #[test]
    fn test_add_repository_with_key() {
        let steps = add_repository(PackageRepository {
            name: String::from("https://example.com/debian trixie main"),
            key: Some(RepositoryKey {
                url: String::from("https://example.com/key.asc"),
                name: Some(String::from("example")),
                ..Default::default()
            }),
            ..Default::default()
        });

        let n = steps.len();
        assert!(steps[n - 3].contains("curl -fsSL -o /usr/share/keyrings/example.asc"));
        assert!(steps[n - 2].contains("Signed-By: /usr/share/keyrings/example.asc"));
        assert!(steps[n - 1].contains("apt-get update"));
    }

    #[test]
    fn test_regression_share_ring() {
        let steps = add_repository(PackageRepository {
            name: String::from("https://example.com/debian trixie main"),
            key: Some(RepositoryKey {
                url: String::from("abc"),
                fingerprint: Some(String::from("abc")),
                ..Default::default()
            }),
            ..Default::default()
        });

        assert!(steps
            .iter()
            .any(|step| step.contains(" /usr/share/keyrings/")));
    }

    #[test]
    fn test_add_repository_ppa() {
        let steps = add_repository(PackageRepository {
            name: String::from("ppa:neovim-ppa/stable"),
            ..Default::default()
        });

        let n = steps.len();
        assert!(steps[n - 2].contains("add-apt-repository --yes ppa:neovim-ppa/stable"));
        assert!(steps[n - 1].contains("apt-get update"));
    }

    #[test]
    fn test_add_repository_invalid() {
        assert!(Aptitude::default()
            .add_repository(
                &PackageRepository {
                    name: String::from("test"),
                    ..Default::default()
                },
                &Facts::default(),
            )
            .is_err());
    }

    #[test]
    fn every_apt_step_runs_as_root() {
        let repository = PackageRepository {
            name: String::from("ppa:neovim-ppa/stable"),
            ..Default::default()
        };
        let mut steps = Aptitude::default()
            .add_repository(&repository, &Facts::default())
            .unwrap();
        steps.extend(
            installed_git_and_vim("")
                .install(&packages(&["curl"]), &Facts::default())
                .unwrap(),
        );

        assert!(!steps.is_empty());
        for step in steps {
            assert_eq!(RunAs::Root, step.run_as, "{step}");
        }
    }

    /// apt with `git` and `vim` installed, `curl` removed but configured, and `apt list
    /// --upgradable` answering `upgradable`. Its package lists know `curl`
    fn installed_git_and_vim(upgradable: &str) -> Aptitude {
        with_lists(upgradable, CURL_POLICY)
    }

    /// What `apt-cache policy curl` prints when the package lists have `curl`
    const CURL_POLICY: &str = "curl:\n  Installed: (none)\n  Candidate: 7.88.1-10+deb12u15\n  Version table:\n     7.88.1-10+deb12u15 500\n        500 http://deb.debian.org/debian bookworm/main arm64 Packages\n";

    /// Like [`installed_git_and_vim`], with `apt-cache policy curl` answering `policy`
    fn with_lists(upgradable: &str, policy: &str) -> Aptitude {
        use crate::runner::fake::{succeeds, FakeRunner};

        Aptitude {
            runner: FakeRunner::new()
                .answer(
                    r"dpkg-query -W -f=${db:Status-Abbrev}${Package}\n",
                    succeeds("ii git\nii vim\nrc curl\n"),
                )
                .answer(
                    "apt list --upgradable",
                    succeeds(&format!("Listing...\n{upgradable}")),
                )
                .answer("apt-cache policy curl", succeeds(policy))
                .shared(),
        }
    }

    fn packages(list: &[&str]) -> PackageVariant {
        PackageVariant {
            list: list.iter().map(ToString::to_string).collect(),
            ..Default::default()
        }
    }

    fn commands(steps: &[Step]) -> Vec<String> {
        steps.iter().map(|step| step.atom.to_string()).collect()
    }

    #[test]
    fn latest_installs_missing_and_upgradable_packages() {
        let apt = installed_git_and_vim("vim/stable 2:9.1 amd64 [upgradable from: 2:9.0]\n");

        let steps = apt
            .upgrade(&packages(&["git", "vim", "curl"]), &Facts::default())
            .unwrap();

        assert_eq!(
            vec!["Run apt-get install --yes -o APT::Keep-Downloaded-Packages=false vim curl"],
            commands(&steps)
        );
        assert_eq!(RunAs::Root, steps[0].run_as);
    }

    #[test]
    fn latest_does_nothing_when_everything_is_up_to_date() {
        let apt = installed_git_and_vim("");

        let steps = apt
            .upgrade(&packages(&["git", "vim"]), &Facts::default())
            .unwrap();

        assert!(steps.is_empty());
    }

    #[test]
    fn absent_removes_only_installed_packages() {
        let apt = installed_git_and_vim("");

        let steps = apt
            .remove(&packages(&["vim", "curl"]), &Facts::default())
            .unwrap();
        let nothing = apt.remove(&packages(&["curl"]), &Facts::default()).unwrap();

        assert_eq!(vec!["Run apt-get remove --yes vim"], commands(&steps));
        assert_eq!(RunAs::Root, steps[0].run_as);
        assert!(nothing.is_empty());
    }

    #[test]
    fn present_installs_only_the_missing_packages() {
        let steps = installed_git_and_vim("")
            .install(&packages(&["git", "vim", "curl"]), &Facts::default())
            .unwrap();

        assert_eq!(
            vec!["Run apt-get install --yes -o APT::Keep-Downloaded-Packages=false curl"],
            commands(&steps)
        );
    }

    #[test]
    fn present_does_nothing_when_everything_is_installed() {
        let steps = installed_git_and_vim("")
            .install(&packages(&["git", "vim"]), &Facts::default())
            .unwrap();

        assert_eq!(Vec::<String>::new(), commands(&steps));
    }

    #[test]
    fn present_reads_the_package_lists_first_when_apt_doesnt_know_a_package() {
        // A fresh system: the package lists are empty, `apt-cache policy` prints nothing
        let steps = with_lists("", "")
            .install(&packages(&["git", "curl"]), &Facts::default())
            .unwrap();

        assert_eq!(
            vec![
                "Run apt-get update",
                "Run apt-get install --yes -o APT::Keep-Downloaded-Packages=false curl"
            ],
            commands(&steps)
        );
        assert!(steps.iter().all(|step| step.run_as == RunAs::Root));
    }

    #[test]
    fn a_package_apt_knows_only_by_name_counts_as_unknown() {
        let steps = with_lists("", "curl:\n  Installed: (none)\n  Candidate: (none)\n")
            .install(&packages(&["curl"]), &Facts::default())
            .unwrap();

        assert_eq!(
            vec![
                "Run apt-get update",
                "Run apt-get install --yes -o APT::Keep-Downloaded-Packages=false curl"
            ],
            commands(&steps)
        );
    }

    #[test]
    fn latest_reads_the_package_lists_first_when_apt_doesnt_know_a_missing_package() {
        let steps = with_lists("vim/stable 2:9.1 amd64 [upgradable from: 2:9.0]\n", "")
            .upgrade(&packages(&["vim", "curl"]), &Facts::default())
            .unwrap();

        assert_eq!(
            vec![
                "Run apt-get update",
                "Run apt-get install --yes -o APT::Keep-Downloaded-Packages=false vim curl"
            ],
            commands(&steps)
        );
    }

    #[test]
    fn a_local_deb_file_doesnt_ask_the_package_lists() {
        let file = PackageVariant {
            file: true,
            ..packages(&["./tool.deb"])
        };

        let steps = with_lists("", "")
            .install(&file, &Facts::default())
            .unwrap();

        assert_eq!(
            vec!["Run apt-get install --yes -o APT::Keep-Downloaded-Packages=false ./tool.deb"],
            commands(&steps)
        );
    }
}
