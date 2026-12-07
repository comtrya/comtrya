//! Black-box tests for `comtrya apply` and `comtrya status`: real manifests in a tempdir, run
//! through the binary. They pin behaviour users rely on, independent of how it's implemented.

use assert_cmd::{assert::Assert, Command};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Fixture {
            dir: TempDir::new().expect("could not create tempdir"),
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Writes a manifest below `manifests/`
    fn manifest(&self, name: &str, contents: &str) -> &Self {
        let path = self.path().join("manifests").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
        self
    }

    /// A `directory.create` action for `<tempdir>/out/<name>`, to observe that a manifest ran
    fn create(&self, name: &str) -> String {
        format!(
            "  - action: directory.create\n    path: '{}'\n",
            self.out(name).display()
        )
    }

    fn out(&self, name: &str) -> PathBuf {
        self.path().join("out").join(name)
    }

    fn created(&self, name: &str) -> bool {
        self.out(name).is_dir()
    }

    /// Runs comtrya isolated from the user's own Comtrya.yaml and config directory
    fn command(&self, args: &[&str]) -> Command {
        let manifests = self.path().join("manifests");
        let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("comtrya"));
        cmd.current_dir(self.path())
            .env("HOME", self.path())
            .env("XDG_CONFIG_HOME", self.path())
            .args(["--no-color", "-d"])
            .arg(manifests)
            .args(args);
        cmd
    }

    fn run(&self, args: &[&str]) -> Assert {
        self.command(args).assert().success()
    }

    /// Like `run`, but a manifest is expected to fail, so comtrya must exit with an error
    fn run_failing(&self, args: &[&str]) -> Assert {
        self.command(args).assert().failure()
    }
}

#[test]
fn applies_all_manifests() {
    let f = Fixture::new();
    f.manifest("one.yaml", &format!("actions:\n{}", f.create("one")))
        .manifest("nested/two.yaml", &format!("actions:\n{}", f.create("two")));

    f.run(&["apply"]);

    assert!(f.created("one"));
    assert!(f.created("two"));
}

#[test]
fn toml_manifests_are_applied() {
    let f = Fixture::new();
    f.manifest(
        "one.toml",
        &format!(
            "[[actions]]\naction = \"directory.create\"\npath = '{}'\n",
            f.out("one").display()
        ),
    );

    f.run(&["apply"]);

    assert!(f.created("one"));
}

#[test]
fn dry_run_changes_nothing() {
    let f = Fixture::new();
    f.manifest("one.yaml", &format!("actions:\n{}", f.create("one")));

    f.run(&["apply", "--dry-run"]);

    assert!(!f.created("one"));
}

#[test]
fn selected_manifests_run_with_their_dependencies_only() {
    let f = Fixture::new();
    f.manifest(
        "app.yaml",
        &format!("depends:\n  - lib\nactions:\n{}", f.create("app")),
    )
    .manifest("lib.yaml", &format!("actions:\n{}", f.create("lib")))
    .manifest("other.yaml", &format!("actions:\n{}", f.create("other")));

    f.run(&["apply", "-m", "app"]);

    assert!(f.created("app"));
    assert!(f.created("lib"));
    assert!(!f.created("other"));
}

#[test]
fn nested_manifests_are_selected_by_dotted_name() {
    let f = Fixture::new();
    f.manifest(
        "dev/tools.yaml",
        &format!("actions:\n{}", f.create("tools")),
    )
    .manifest("dev/main.yaml", &format!("actions:\n{}", f.create("dev")))
    .manifest("other.yaml", &format!("actions:\n{}", f.create("other")));

    // `dev/main.yaml` is called `dev`, `dev/tools.yaml` is `dev.tools`
    f.run(&["apply", "-m", "dev.tools,dev"]);

    assert!(f.created("tools"));
    assert!(f.created("dev"));
    assert!(!f.created("other"));
}

#[test]
fn where_condition_skips_manifest() {
    let f = Fixture::new();
    f.manifest(
        "skipped.yaml",
        &format!(
            "where: os.name == \"no-such-os\"\nactions:\n{}",
            f.create("skipped")
        ),
    )
    .manifest(
        "applied.yaml",
        &format!(
            "where: os.name != \"no-such-os\"\nactions:\n{}",
            f.create("applied")
        ),
    );

    f.run(&["apply"]);

    assert!(!f.created("skipped"));
    assert!(f.created("applied"));
}

#[test]
fn where_condition_sees_defined_variables() {
    let f = Fixture::new();
    f.manifest(
        "work.yaml",
        &format!(
            "where: variables.profile == \"work\"\nactions:\n{}",
            f.create("work")
        ),
    );

    f.run(&["apply"]);
    assert!(!f.created("work"));

    f.run(&["-D", "profile=work", "apply"]);
    assert!(f.created("work"));
}

/// Templates of a manifest that `where` skips may fail, e.g. on a Windows-only env var (#283)
#[test]
fn where_condition_skips_manifest_before_rendering_templates() {
    let f = Fixture::new();
    let windows_only = |condition: &str| {
        format!(
            "where: {condition}\nactions:\n  - action: directory.create\n    path: '{{{{ get_env(name=\"COMTRYA_UNSET_VARIABLE\") }}}}'\n"
        )
    };
    f.manifest("skipped.yaml", &windows_only("os.name == \"no-such-os\""))
        .manifest(
            "applied.yaml",
            &format!("actions:\n{}", f.create("applied")),
        );

    let output = f.run(&["apply"]).get_output().clone();
    let log = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);

    assert!(f.created("applied"));
    assert!(!log.contains("ERROR"), "{log}");

    // Where the manifest applies, the broken template is still reported
    f.manifest("skipped.yaml", &windows_only("os.name != \"no-such-os\""));

    let output = f.run_failing(&["apply"]).get_output().clone();
    let log = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);

    assert!(log.contains("COMTRYA_UNSET_VARIABLE"), "{log}");
}

/// A manifest for a newer format is refused instead of misread, and fails the run
#[test]
fn manifests_with_a_newer_version_are_skipped() {
    let f = Fixture::new();
    f.manifest(
        "newer.yaml",
        &format!("version: 3\nactions:\n{}", f.create("newer")),
    )
    .manifest(
        "current.yaml",
        &format!("version: 1\nactions:\n{}", f.create("current")),
    );

    let output = f.run_failing(&["apply"]).get_output().clone();
    let log = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);

    assert!(f.created("current"));
    assert!(!f.created("newer"));
    assert!(log.contains("manifest version 3"), "{log}");
}

/// A version 2 manifest runs, and the log shows the title of an action instead of its summary
#[test]
fn version_2_manifests_run_and_show_titles() {
    let f = Fixture::new();
    f.manifest(
        "two.yaml",
        &format!(
            "version: 2\nactions:\n{}    title: Make the output directory\n",
            f.create("two")
        ),
    );

    let stdout = f.run(&["apply"]).get_output().stdout.clone();
    let stdout = String::from_utf8_lossy(&stdout);

    assert!(f.created("two"));
    assert!(stdout.contains("Make the output directory"), "{stdout}");
}

#[test]
fn templates_are_rendered_with_variables() {
    let f = Fixture::new();
    f.manifest(
        "one.yaml",
        "actions:\n  - action: directory.create\n    path: '{{ variables.base }}/{{ variables.name }}'\n",
    );

    let base = f.path().join("out").display().to_string();
    let base = format!("base={base}");
    f.run(&["-D", &base, "-D", "name=rendered", "apply"]);

    assert!(f.created("rendered"));
}

#[test]
fn label_selects_manifests() {
    let f = Fixture::new();
    f.manifest(
        "desktop.yaml",
        &format!("labels:\n  - desktop\nactions:\n{}", f.create("desktop")),
    )
    .manifest(
        "server.yaml",
        &format!("labels:\n  - server\nactions:\n{}", f.create("server")),
    )
    .manifest(
        "unlabeled.yaml",
        &format!("actions:\n{}", f.create("unlabeled")),
    );

    f.run(&["apply", "-l", "desktop"]);

    assert!(f.created("desktop"));
    assert!(!f.created("server"));
    assert!(!f.created("unlabeled"));
}

#[test]
fn broken_manifests_dont_stop_the_others() {
    let f = Fixture::new();
    f.manifest("invalid.yaml", "actions:\n  - action: no.such.action\n")
        .manifest(
            "unknown-variable.yaml",
            &format!(
                "actions:\n  - action: directory.create\n    path: '{{{{ variables.missing }}}}'\n{}",
                f.create("never")
            ),
        )
        .manifest("valid.yaml", &format!("actions:\n{}", f.create("valid")));

    let output = f.run_failing(&["apply"]).get_output().clone();
    let log = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);

    assert!(f.created("valid"));
    assert!(!f.created("never"));
    assert!(log.contains("Manifest 'invalid'"), "{log}");
    assert!(log.contains("Manifest 'unknown-variable'"), "{log}");
}

/// A manifest that depends on one that can't be loaded must not run without it
#[test]
fn manifests_that_depend_on_a_broken_one_are_skipped() {
    let f = Fixture::new();
    f.manifest("broken.yaml", "actions:\n  - action: no.such.action\n")
        .manifest(
            "dependent.yaml",
            &format!("depends: [broken]\nactions:\n{}", f.create("dependent")),
        )
        .manifest(
            "missing.yaml",
            &format!(
                "depends: [no-such-manifest]\nactions:\n{}",
                f.create("missing")
            ),
        )
        .manifest(
            "unrelated.yaml",
            &format!("actions:\n{}", f.create("unrelated")),
        );

    let output = f.run_failing(&["apply"]).get_output().clone();
    let log = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);

    assert!(f.created("unrelated"));
    assert!(!f.created("dependent"));
    assert!(!f.created("missing"));
    assert!(log.contains("no-such-manifest"), "{log}");
}

/// Selecting a broken manifest with `-m` fails too, instead of doing nothing
#[test]
fn selecting_a_broken_manifest_fails() {
    let f = Fixture::new();
    f.manifest("broken.yaml", "actions:\n  - action: no.such.action\n");

    f.run_failing(&["apply", "-m", "broken"]);
}

/// `--dry-run` is how CI checks manifests, so broken ones must fail it
#[test]
fn dry_run_fails_on_broken_manifests() {
    let f = Fixture::new();
    f.manifest("broken.yaml", "actions:\n  - action: no.such.action\n")
        .manifest("valid.yaml", &format!("actions:\n{}", f.create("valid")));

    f.run_failing(&["apply", "--dry-run"]);
    f.run_failing(&["status"]);

    assert!(!f.created("valid"));
}

/// A `file.copy` whose source is missing, which fails when the action is planned
fn copy_missing(f: &Fixture, name: &str) -> String {
    format!(
        "  - action: file.copy\n    from: {name}\n    to: '{}'\n",
        f.out(name).display()
    )
}

/// Actions that can't be planned fail a dry run too, like they fail a real one
#[test]
fn dry_run_fails_when_an_action_cant_be_planned() {
    let f = Fixture::new();
    f.manifest(
        "broken.yaml",
        &format!("actions:\n{}", copy_missing(&f, "zshrc")),
    )
    .manifest("valid.yaml", &format!("actions:\n{}", f.create("valid")));

    let output = f.run_failing(&["apply", "--dry-run"]).get_output().clone();
    let log = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);

    assert!(log.contains("zshrc doesn't exist"), "{log}");
    assert!(log.contains("1 manifest(s) failed"), "{log}");
    assert!(!f.created("valid"));
}

/// A dry run changes nothing, so it reports every action of a manifest that can't be planned
#[test]
fn dry_run_reports_every_action_that_cant_be_planned() {
    let f = Fixture::new();
    f.manifest(
        "broken.yaml",
        &format!(
            "actions:\n{}{}{}",
            copy_missing(&f, "zshrc"),
            f.create("between"),
            copy_missing(&f, "bashrc")
        ),
    );

    let stdout = f
        .run_failing(&["apply", "--dry-run"])
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8_lossy(&stdout);

    assert!(stdout.contains("zshrc doesn't exist"), "{stdout}");
    assert!(stdout.contains("bashrc doesn't exist"), "{stdout}");
}

#[test]
fn dry_run_skips_dependents_of_an_action_that_cant_be_planned() {
    let f = Fixture::new();
    f.manifest(
        "broken.yaml",
        &format!("actions:\n{}", copy_missing(&f, "zshrc")),
    )
    .manifest(
        "dependent.yaml",
        &format!("depends: [broken]\nactions:\n{}", f.create("dependent")),
    );

    let output = f.run_failing(&["apply", "--dry-run"]).get_output().clone();
    let log = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);

    assert!(
        log.contains("Skipping manifest, because a dependency failed"),
        "{log}"
    );
    assert!(log.contains("2 manifest(s) failed"), "{log}");
}

/// Output of a failing run, to check that it explains the error instead of panicking
fn failure_log(f: &Fixture, args: &[&str]) -> String {
    let output = f.run_failing(args).get_output().clone();
    let log = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(!log.contains("panicked"), "{log}");
    log.to_string()
}

#[test]
fn a_missing_manifest_directory_is_reported() {
    let f = Fixture::new();

    let log = failure_log(&f, &["apply"]);

    assert!(log.contains("Can't find the manifests at"), "{log}");
    assert!(log.contains("doesn't exist or can't be read"), "{log}");
}

#[test]
fn a_missing_directory_copy_source_is_reported() {
    let f = Fixture::new();
    f.manifest(
        "dir.yaml",
        &format!(
            "actions:\n  - action: directory.copy\n    from: nope\n    to: '{}'\n",
            f.out("copy").display()
        ),
    );

    let log = failure_log(&f, &["apply"]);

    assert!(log.contains("nope doesn't exist"), "{log}");
}

#[test]
fn file_link_without_source_is_reported() {
    let f = Fixture::new();
    f.manifest(
        "link.yaml",
        &format!(
            "actions:\n  - action: file.link\n    target: '{}'\n",
            f.out("link").display()
        ),
    );

    let log = failure_log(&f, &["apply"]);

    assert!(log.contains("file.link needs `from`"), "{log}");
}

/// YAML and TOML files in `files` directories are files for actions, never manifests (#575)
#[test]
fn files_directories_are_not_loaded_as_manifests() {
    let f = Fixture::new();
    let leak = format!("actions:\n{}", f.create("leaked"));
    let leak_toml = format!(
        "[[actions]]\naction = \"directory.create\"\npath = '{}'\n",
        f.out("leaked-toml").display()
    );
    f.manifest("app/main.yaml", &format!("actions:\n{}", f.create("app")))
        .manifest("app/files/config.yaml", &leak)
        .manifest("app/files/nested/deep.yml", &leak)
        .manifest("app/files/settings.toml", &leak_toml)
        .manifest("files/top-level.yaml", &leak);

    f.run(&["apply"]);

    assert!(f.created("app"));
    assert!(!f.created("leaked"));
    assert!(!f.created("leaked-toml"));

    let output = f.run(&["status"]).get_output().stdout.clone();
    let status = String::from_utf8_lossy(&output);
    assert!(status.contains("| app "), "{status}");
    assert!(!status.contains("files"), "{status}");
}

/// `directory.copy` copies the contents of `from` into `to` on every platform, never `from` itself
#[test]
fn directory_copy_copies_the_contents_into_to() {
    let f = Fixture::new();
    let to = f.out("copied");
    f.manifest(
        "app/main.yaml",
        &format!(
            "actions:\n  - action: directory.copy\n    from: dotfiles\n    to: '{}'\n",
            to.display()
        ),
    )
    .manifest("app/files/dotfiles/top.txt", "top")
    .manifest("app/files/dotfiles/nested/deep.txt", "deep");
    std::fs::create_dir_all(&to).unwrap();
    std::fs::write(to.join("mine.txt"), "mine").unwrap();

    f.run(&["apply"]);

    let read = |path: &str| std::fs::read_to_string(to.join(path)).unwrap();
    assert_eq!("top", read("top.txt"));
    assert_eq!("deep", read("nested/deep.txt"));
    assert_eq!("mine", read("mine.txt"));
    assert!(!to.join("dotfiles").exists());
}

/// Everything comtrya printed
fn output_log(assert: Assert) -> String {
    let output = assert.get_output();
    String::from_utf8_lossy(&output.stdout).to_string() + &String::from_utf8_lossy(&output.stderr)
}

/// `Comtrya.yaml` (or `.yml`, `.toml`) next to the manifests is the config, not a manifest named
/// `Comtrya`
#[test]
fn the_config_file_is_not_a_manifest() {
    for (name, contents) in [
        ("Comtrya.yaml", "variables:\n  a: b\n"),
        ("Comtrya.yml", "variables:\n  a: b\n"),
        ("Comtrya.toml", "[variables]\na = \"b\"\n"),
    ] {
        let f = Fixture::new();
        f.manifest(name, contents)
            .manifest("app.yaml", &format!("actions:\n{}", f.create("app")));

        let log = output_log(f.run(&["status"]));

        assert!(log.contains("| app "), "{name}: {log}");
        assert!(!log.contains("Comtrya "), "{name}: {log}");
        assert!(!log.contains("ignored"), "{name}: {log}");
    }
}

/// `ignore` in the config leaves out app configs below the manifest directory
#[test]
fn ignored_paths_are_not_manifests() {
    let f = Fixture::new();
    f.manifest("zsh/zsh.yaml", &format!("actions:\n{}", f.create("zsh")))
        .manifest("zsh/plugins/config.yaml", "not: [a manifest\n");
    f.run_failing(&["apply"]);

    // Found in the working directory
    std::fs::write(f.path().join("Comtrya.yaml"), "ignore:\n  - zsh/plugins\n").unwrap();
    f.run(&["apply"]);

    assert!(f.created("zsh"));
}

#[test]
fn keys_nothing_reads_are_warned_about() {
    let f = Fixture::new();
    f.manifest(
        "app.yaml",
        "actions:\n  - action: command.run\n    command: echo\n    ags: [a]\n",
    );

    let log = output_log(f.run(&["status"]));

    assert!(
        log.contains("`ags` in action 1 (command.run) is ignored, did you mean `args`?"),
        "{log}"
    );
}

/// A misspelled required field fails loading, and the error names the likely typo
#[test]
fn a_misspelled_required_field_is_named_in_the_error() {
    let f = Fixture::new();
    let action = f.create("app").replace("path:", "pth:");
    f.manifest("app.yaml", &format!("actions:\n{action}"));

    let log = failure_log(&f, &["status"]);

    assert!(log.contains("missing field `path`"), "{log}");
    assert!(log.contains("did you mean `path`?"), "{log}");
}

/// A misspelled action name fails loading, and the error names the closest action
#[test]
fn a_misspelled_action_name_suggests_the_closest_action() {
    let f = Fixture::new();
    f.manifest(
        "app.yaml",
        "actions:\n  - action: file.cpy\n    from: a\n    to: b\n",
    );

    let log = failure_log(&f, &["status"]);

    assert!(
        log.contains("actions[0]: unknown action `file.cpy`, did you mean `file.copy`?"),
        "{log}"
    );
    assert!(!log.contains("expected one of"), "{log}");
}

#[test]
fn user_directories_work_in_double_quoted_strings() {
    // On Windows, `C:\Users\...` in a double-quoted YAML string is an invalid escape
    let f = Fixture::new();
    f.manifest(
        "dirs.yaml",
        &format!(
            "actions:\n  - action: directory.create\n    path: \"{{{{ user.home_dir }}}}\"\n{}",
            f.create("ran")
        ),
    );

    f.run(&["apply"]);

    assert!(f.created("ran"));
}

/// Without a `files` directory, the error names the missing file instead of panicking (#246)
#[test]
fn a_missing_source_file_is_reported() {
    let f = Fixture::new();
    f.manifest(
        "zsh.yaml",
        &format!(
            "actions:\n  - action: file.copy\n    from: zshrc\n    to: '{}'\n",
            f.out("zshrc").display()
        ),
    );

    let output = f.run_failing(&["apply"]).get_output().clone();
    let stdout = String::from_utf8_lossy(&output.stdout);

    let error = stdout
        .lines()
        .find(|line| line.contains("zshrc doesn't exist"))
        .unwrap_or_else(|| panic!("missing file not named in:\n{stdout}"));
    assert!(error.contains("ERROR"), "{error}");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("panicked"));
}

#[test]
fn file_copy_renders_templates() {
    let f = Fixture::new();
    f.manifest(
        "dotfiles/main.yaml",
        &format!(
            "actions:\n  - action: file.copy\n    from: gitconfig\n    to: '{}'\n    template: true\n",
            f.out("gitconfig").display()
        ),
    )
    .manifest("dotfiles/files/gitconfig", "name = {{ variables.name }}\n");
    std::fs::create_dir_all(f.path().join("out")).unwrap();

    f.run(&["-D", "name=Comtrya", "apply"]);

    assert_eq!(
        "name = Comtrya\n",
        std::fs::read_to_string(f.out("gitconfig")).unwrap()
    );
}

#[cfg(unix)]
#[test]
fn file_copy_processes_contents_with_a_command() {
    let f = Fixture::new();
    f.manifest(
        "dotfiles/main.yaml",
        &format!(
            "actions:\n  - action: file.copy\n    from: greeting\n    to: '{}'\n    process_with: [tr, h, H]\n    template: true\n",
            f.out("greeting").display()
        ),
    )
    .manifest("dotfiles/files/greeting", "hello {{ variables.name }}\n");
    std::fs::create_dir_all(f.path().join("out")).unwrap();

    f.run(&["-D", "name=Comtrya", "apply"]);

    // The command runs first, so the template is rendered from its output
    assert_eq!(
        "Hello Comtrya\n",
        std::fs::read_to_string(f.out("greeting")).unwrap()
    );
}

/// `--dry-run` shows what `file.copy` would change in an existing file (#593)
#[test]
fn file_copy_dry_run_shows_a_diff() {
    let f = Fixture::new();
    let to = f.out("config");
    f.manifest(
        "dotfiles/main.yaml",
        &format!(
            "actions:\n  - action: file.copy\n    from: config\n    to: '{}'\n",
            to.display()
        ),
    )
    .manifest("dotfiles/files/config", "one\nnew line\nthree\n");
    std::fs::create_dir_all(f.path().join("out")).unwrap();
    std::fs::write(&to, "one\nold line\nthree\n").unwrap();

    let output = f.run(&["apply", "--dry-run"]).get_output().stdout.clone();
    let log = String::from_utf8_lossy(&output);

    assert!(log.contains("-old line"), "{log}");
    assert!(log.contains("+new line"), "{log}");
    assert_eq!(
        "one\nold line\nthree\n",
        std::fs::read_to_string(&to).unwrap()
    );
}

/// Contents produced by `process_with`, e.g. decrypted secrets, never show up in a diff
#[cfg(unix)]
#[test]
fn file_copy_dry_run_does_not_show_processed_contents() {
    let f = Fixture::new();
    let to = f.out("secret");
    f.manifest(
        "dotfiles/main.yaml",
        &format!(
            "actions:\n  - action: file.copy\n    from: secret\n    to: '{}'\n    process_with: [tr, a-z, A-Z]\n",
            to.display()
        ),
    )
    .manifest("dotfiles/files/secret", "new-password\n");
    std::fs::create_dir_all(f.path().join("out")).unwrap();
    std::fs::write(&to, "OLD-PASSWORD\n").unwrap();

    let output = f.run(&["apply", "--dry-run"]).get_output().stdout.clone();
    let log = String::from_utf8_lossy(&output);

    assert!(log.contains("not shown"), "{log}");
    assert!(!log.contains("PASSWORD"), "{log}");
}

/// Decrypts a file with the throwaway key in `tests/fixtures/gpg`, in its own keyring.
/// Skipped when gpg isn't installed, except in CI, where it must run.
#[cfg(unix)]
#[test]
fn file_copy_decrypts_with_gpg() {
    use std::process::Command as Process;

    if Process::new("gpg").arg("--version").output().is_err() {
        assert!(
            std::env::var_os("CI").is_none(),
            "gpg must be installed in CI"
        );
        eprintln!("gpg not found, skipping");
        return;
    }

    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/gpg");
    // gpg-agent's socket lives in GNUPGHOME, and socket paths must stay short
    let gnupg_home = tempfile::Builder::new()
        .prefix("gpg")
        .tempdir_in("/tmp")
        .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(gnupg_home.path(), std::fs::Permissions::from_mode(0o700))
            .unwrap();
    }
    let gpg = |args: &[&str]| {
        let status = Process::new("gpg")
            .env("GNUPGHOME", gnupg_home.path())
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "gpg {args:?} failed");
    };
    gpg(&[
        "--batch",
        "--quiet",
        "--import",
        fixtures.join("secret-key.asc").to_str().unwrap(),
    ]);

    let f = Fixture::new();
    f.manifest(
        "dotfiles/main.yaml",
        &format!(
            "actions:\n  - action: file.copy\n    from: credentials.fish.asc\n    to: '{}'\n    chmod: 600\n    process_with: [gpg, --batch, --quiet, --decrypt]\n",
            f.out("credentials.fish").display()
        ),
    );
    let files = f.path().join("manifests/dotfiles/files");
    std::fs::create_dir_all(&files).unwrap();
    std::fs::copy(
        fixtures.join("credentials.fish.asc"),
        files.join("credentials.fish.asc"),
    )
    .unwrap();
    std::fs::create_dir_all(f.path().join("out")).unwrap();

    let result = f
        .command(&["apply"])
        .env("GNUPGHOME", gnupg_home.path())
        .assert();
    let _ = Process::new("gpgconf")
        .env("GNUPGHOME", gnupg_home.path())
        .args(["--kill", "gpg-agent"])
        .status();
    result.success();

    let target = f.out("credentials.fish");
    assert_eq!(
        "set -gx API_TOKEN not-a-real-token\n",
        std::fs::read_to_string(&target).unwrap()
    );
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        0o600,
        std::fs::metadata(&target).unwrap().permissions().mode() & 0o777
    );
}

#[cfg(unix)]
#[test]
fn file_link_links_into_files_directory() {
    let f = Fixture::new();
    f.manifest(
        "dotfiles/main.yaml",
        &format!(
            "actions:\n  - action: file.link\n    from: vimrc\n    to: '{}'\n",
            f.out("vimrc").display()
        ),
    )
    .manifest("dotfiles/files/vimrc", "set number\n");
    std::fs::create_dir_all(f.path().join("out")).unwrap();

    f.run(&["apply"]);

    let target = std::fs::read_link(f.out("vimrc")).unwrap();
    assert!(target.ends_with("dotfiles/files/vimrc"), "{target:?}");
    assert_eq!(
        "set number\n",
        std::fs::read_to_string(f.out("vimrc")).unwrap()
    );
}

#[test]
fn contexts_lists_builtin_contexts() {
    let f = Fixture::new();
    std::fs::create_dir_all(f.path().join("manifests")).unwrap();

    let output = f.run(&["contexts"]).get_output().stdout.clone();
    let output = String::from_utf8_lossy(&output);

    for context in ["env", "os", "user", "variables"] {
        assert!(
            output.lines().any(|line| line.trim() == context),
            "{context} missing"
        );
    }
}

/// `stdout` writes the command's output to a file, relative to `dir` (#117)
#[cfg(unix)]
#[test]
fn command_run_writes_stdout_to_a_file() {
    let f = Fixture::new();
    f.manifest(
        "completions.yaml",
        &format!(
            "actions:\n  - action: command.run\n    command: echo\n    args:\n      - complete -c comtrya\n    dir: '{}'\n    stdout: out/completions/comtrya\n",
            f.path().display()
        ),
    );

    f.run(&["apply"]);

    assert_eq!(
        "complete -c comtrya\n",
        std::fs::read_to_string(f.out("completions").join("comtrya")).unwrap()
    );
}

/// `env` only applies to its command. It used to be set on comtrya itself and removed
/// afterwards, which left later commands without a PATH
#[cfg(unix)]
#[test]
fn command_run_env_does_not_leak_into_later_actions() {
    let f = Fixture::new();
    f.manifest(
        "env.yaml",
        &format!(
            "actions:\n  - action: command.run\n    command: sh\n    args: ['-c', 'test \"$GREETING\" = hi']\n    env:\n      GREETING: hi\n      PATH: /usr/bin:/bin\n  - action: command.run\n    command: sh\n    args: ['-c', 'test -z \"$GREETING\"']\n{}",
            f.create("after")
        ),
    );

    f.run(&["apply"]);

    assert!(f.created("after"));
}

/// `op://` in include_variables, with a fake 1Password CLI on PATH instead of a real vault (#306)
#[cfg(unix)]
mod one_password {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// Installs a fake `op` running `script`, and a Comtrya.yaml including `include`
    fn setup(f: &Fixture, script: &str, include: &str) -> (String, PathBuf) {
        let bin = f.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let op = bin.join("op");
        std::fs::write(&op, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&op, std::fs::Permissions::from_mode(0o755)).unwrap();

        let config = f.path().join("Comtrya.yaml");
        std::fs::write(&config, format!("include_variables:\n  - '{include}'\n")).unwrap();

        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        (path, config)
    }

    fn log(output: &std::process::Output) -> String {
        String::from_utf8_lossy(&output.stdout).to_string()
            + &String::from_utf8_lossy(&output.stderr)
    }

    #[test]
    fn item_fields_become_variables() {
        let f = Fixture::new();
        let script = format!(
            "echo \"$@\" > '{}'\necho '{{\"fields\": [{{\"label\": \"folder\", \"value\": \"from-op\"}}]}}'",
            f.path().join("args").display()
        );
        let (path, config) = setup(&f, &script, "op://My Vault/Laptop?account=my.1password.com");
        f.manifest(
            "secret.yaml",
            &format!(
                "actions:\n  - action: directory.create\n    path: '{}/{{{{ include_variables.folder }}}}'\n",
                f.path().join("out").display()
            ),
        );

        let mut cmd = f.command(&["-c", config.to_str().unwrap(), "apply"]);
        let output = cmd.env("PATH", &path).output().unwrap();

        assert!(output.status.success(), "{}", log(&output));
        assert!(f.created("from-op"), "{}", log(&output));

        // `comtrya contexts` lists the key, but keeps the value to itself
        let mut cmd = f.command(&["-c", config.to_str().unwrap(), "contexts"]);
        let output = cmd.env("PATH", &path).output().unwrap();
        let contexts = log(&output);
        assert!(contexts.contains("folder"), "{contexts}");
        assert!(!contexts.contains("from-op"), "value shown: {contexts}");

        let args = std::fs::read_to_string(f.path().join("args")).unwrap();
        assert_eq!(
            args.trim(),
            "item get Laptop --vault My Vault --format json --account my.1password.com"
        );
    }

    #[test]
    fn op_errors_are_reported() {
        let f = Fixture::new();
        let (path, config) = setup(
            &f,
            "echo '[ERROR] You are not currently signed in.' >&2\nexit 1",
            "op://Private/GitHub",
        );
        std::fs::create_dir_all(f.path().join("manifests")).unwrap();

        let mut cmd = f.command(&["-c", config.to_str().unwrap(), "contexts"]);
        let output = cmd.env("PATH", path).output().unwrap();

        let log = log(&output);
        assert!(log.contains("You are not currently signed in"), "{log}");
        assert!(log.contains("op signin"), "{log}");
    }
}

/// `package_provider` in Comtrya.yaml replaces the OS default; `provider` on an action wins (#456).
/// zypper and xbps have no bootstrap, so planning fails before anything is installed, with a
/// predictable message on CI runners
#[test]
fn package_provider_can_be_configured() {
    let f = Fixture::new();
    std::fs::write(
        f.path().join("Comtrya.yaml"),
        "disable_update_check: true\npackage_provider: zypper\n",
    )
    .unwrap();
    f.manifest(
        "configured.yaml",
        "actions:\n  - action: package.install\n    name: curl\n",
    );

    let output = f.run_failing(&["apply"]).get_output().clone();
    let log = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(
        log.contains("package provider Zypper isn't available"),
        "{log}"
    );

    f.manifest(
        "configured.yaml",
        "actions:\n  - action: package.install\n    name: curl\n    provider: xbps\n",
    );

    let output = f.run_failing(&["apply"]).get_output().clone();
    let log = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(
        log.contains("package provider Xbps isn't available"),
        "{log}"
    );
    assert!(!log.contains("Zypper"), "{log}");

    // `package` is reserved in Rhai, so the context is `packages`
    std::fs::remove_file(f.path().join("manifests/configured.yaml")).unwrap();
    f.manifest(
        "where.yaml",
        &format!(
            "where: packages.provider == \"zypper\"\nactions:\n{}",
            f.create("{{ packages.provider }}")
        ),
    );

    f.run(&["apply"]);
    assert!(f.created("zypper"));
}

/// An unknown provider name in Comtrya.yaml is an error that names the valid ones
#[test]
fn an_unknown_package_provider_is_reported() {
    let f = Fixture::new();
    std::fs::write(f.path().join("Comtrya.yaml"), "package_provider: nope\n").unwrap();
    std::fs::create_dir_all(f.path().join("manifests")).unwrap();

    let output = f.run_failing(&["apply"]).get_output().clone();
    let log = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(log.contains("unknown variant `nope`"), "{log}");
}

/// Only the first of `manifest_paths` is used. The others are named in a warning, not dropped
/// silently. `-d` replaces the list, so it gets no warning
#[test]
fn more_than_one_manifest_path_warns_about_the_ignored_ones() {
    let f = Fixture::new();
    std::fs::write(
        f.path().join("Comtrya.yaml"),
        "disable_update_check: true\nmanifest_paths:\n  - manifests\n  - more-manifests\n",
    )
    .unwrap();
    f.manifest("one.yaml", &format!("actions:\n{}", f.create("one")));

    let mut cmd = Command::new(assert_cmd::cargo::cargo_bin!("comtrya"));
    cmd.current_dir(f.path())
        .env("HOME", f.path())
        .env("XDG_CONFIG_HOME", f.path())
        .args(["--no-color", "apply"]);
    let output = cmd.assert().success().get_output().clone();
    let log = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);

    assert!(f.created("one"));
    assert!(
        log.contains("Only the first of manifest_paths is used"),
        "{log}"
    );
    assert!(log.contains("more-manifests"), "{log}");

    let output = f.run(&["apply"]).get_output().clone();
    let log = String::from_utf8_lossy(&output.stdout) + String::from_utf8_lossy(&output.stderr);
    assert!(!log.contains("manifest_paths"), "{log}");
}

#[cfg(unix)]
mod order {
    use super::*;

    /// A `command.run` action appending `name` to `<tempdir>/log`
    fn log(f: &Fixture, name: &str) -> String {
        format!(
            "  - action: command.run\n    command: sh\n    args:\n      - -c\n      - echo {name} >> '{}'\n",
            f.path().join("log").display()
        )
    }

    fn logged(f: &Fixture) -> Vec<String> {
        std::fs::read_to_string(f.path().join("log"))
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect()
    }

    #[test]
    fn dependencies_run_first() {
        let f = Fixture::new();
        f.manifest(
            "app.yaml",
            &format!("depends:\n  - lib\nactions:\n{}", log(&f, "app")),
        )
        .manifest(
            "lib.yaml",
            &format!("depends:\n  - base\nactions:\n{}", log(&f, "lib")),
        )
        .manifest("base.yaml", &format!("actions:\n{}", log(&f, "base")));

        f.run(&["apply", "-m", "app"]);

        assert_eq!(vec!["base", "lib", "app"], logged(&f));
    }

    #[test]
    fn relative_dependencies_resolve_in_the_same_directory() {
        let f = Fixture::new();
        f.manifest(
            "dev/app.yaml",
            &format!("depends:\n  - ./lib\nactions:\n{}", log(&f, "app")),
        )
        .manifest("dev/lib.yaml", &format!("actions:\n{}", log(&f, "dev.lib")))
        .manifest("lib.yaml", &format!("actions:\n{}", log(&f, "lib")));

        f.run(&["apply", "-m", "dev.app"]);

        assert_eq!(vec!["dev.lib", "app"], logged(&f));
    }

    #[test]
    fn actions_run_in_order() {
        let f = Fixture::new();
        f.manifest(
            "one.yaml",
            &format!("actions:\n{}{}{}", log(&f, "1"), log(&f, "2"), log(&f, "3")),
        );

        f.run(&["apply"]);

        assert_eq!(vec!["1", "2", "3"], logged(&f));
    }

    #[test]
    fn dependents_dont_run_when_a_dependency_fails() {
        let f = Fixture::new();
        f.manifest(
            "app.yaml",
            &format!("depends:\n  - lib\nactions:\n{}", log(&f, "app")),
        )
        .manifest(
            "lib.yaml",
            &format!(
                "actions:\n{}  - action: command.run\n    command: 'false'\n",
                log(&f, "lib")
            ),
        );

        f.run_failing(&["apply", "-m", "app"]);

        assert_eq!(vec!["lib"], logged(&f));
    }

    fn fail() -> &'static str {
        "  - action: command.run\n    command: 'false'\n"
    }

    #[test]
    fn a_failing_command_reports_why() {
        let f = Fixture::new();
        f.manifest(
            "broken.yaml",
            "actions:\n  - action: command.run\n    command: sh\n    args:\n      - -c\n      - echo something broke >&2; exit 3\n",
        );

        let output = f.run_failing(&["apply"]).get_output().clone();
        let stdout = String::from_utf8_lossy(&output.stdout);

        let error = stdout
            .lines()
            .find(|line| line.contains("ERROR") && line.contains("exit code"))
            .unwrap_or_else(|| panic!("no error with the exit code in:\n{stdout}"));
        assert!(error.contains("exit code: 3"), "{error}");
        assert!(error.contains("something broke"), "{error}");
    }

    #[test]
    fn remaining_actions_of_a_failing_manifest_are_skipped() {
        let f = Fixture::new();
        f.manifest(
            "one.yaml",
            &format!("actions:\n{}{}{}", log(&f, "1"), fail(), log(&f, "2")),
        );

        f.run_failing(&["apply"]);

        assert_eq!(vec!["1"], logged(&f));
    }

    #[test]
    fn unrelated_manifests_run_when_one_fails() {
        let f = Fixture::new();
        f.manifest("broken.yaml", &format!("actions:\n{}", fail()));
        // Manifests run in no particular order, so use several to make it unlikely that all of
        // them happen to run before the failing one
        let others: Vec<String> = (0..9).map(|i| format!("other{i}")).collect();
        for other in &others {
            f.manifest(
                &format!("{other}.yaml"),
                &format!("actions:\n{}", log(&f, other)),
            );
        }

        f.run_failing(&["apply"]);

        let mut ran = logged(&f);
        ran.sort();
        assert_eq!(others, ran);
    }

    #[test]
    fn dependents_are_skipped_transitively() {
        let f = Fixture::new();
        f.manifest(
            "app.yaml",
            &format!("depends:\n  - lib\nactions:\n{}", log(&f, "app")),
        )
        .manifest(
            "lib.yaml",
            &format!("depends:\n  - base\nactions:\n{}", log(&f, "lib")),
        )
        .manifest("base.yaml", &format!("actions:\n{}", fail()))
        .manifest(
            "tool.yaml",
            &format!("depends:\n  - shared\nactions:\n{}", log(&f, "tool")),
        )
        .manifest("shared.yaml", &format!("actions:\n{}", log(&f, "shared")));

        f.run_failing(&["apply"]);

        let mut ran = logged(&f);
        ran.sort();
        assert_eq!(vec!["shared", "tool"], ran);
    }
}

/// Examples that fail to load, e.g. only on one platform
const KNOWN_FAILURES: [&str; 0] = [];

/// Every example in the repository must load. Catches breaking changes to the manifest format.
#[test]
fn all_examples_load() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let home = TempDir::new().unwrap();

    // Offline replacement for examples/Comtrya.yaml, whose include_variables needs DNS
    let config = home.path().join("Comtrya.yaml");
    std::fs::write(
        &config,
        "variables:\n  fkbr: sxoe\n  kuci: xhpv\n  hello: hello\n  foo: foo\n",
    )
    .unwrap();

    let output = Command::new(assert_cmd::cargo::cargo_bin!("comtrya"))
        // Some examples read files relative to the repository root
        .current_dir(repo)
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path())
        .env("AGE_PASSPHRASE", "not-a-secret")
        .args(["--no-color", "-c"])
        .arg(&config)
        .args(["-d", "examples", "status"])
        .output()
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");

    let errors: Vec<&str> = stdout.lines().filter(|l| l.contains("ERROR")).collect();
    let failing = errors.len();
    for known in KNOWN_FAILURES {
        assert!(
            errors.iter().any(|error| error.contains(known)),
            "{known} loads now, remove it from KNOWN_FAILURES"
        );
    }
    assert_eq!(KNOWN_FAILURES.len(), failing, "{stdout}");

    // One table row per manifest file. Long names wrap, so only count rows with an action count
    let manifest_files = walkdir::WalkDir::new(repo.join("examples"))
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| {
            let path = e.path();
            path.extension()
                .is_some_and(|ext| ext == "yaml" || ext == "yml" || ext == "toml")
                && path.file_name().is_some_and(|name| name != "Comtrya.yaml")
                && !path.components().any(|c| c.as_os_str() == "files")
        })
        .count();
    let rows = stdout
        .lines()
        .filter(|line| {
            let cells: Vec<&str> = line.split('|').collect();
            cells.len() > 2 && cells[2].trim().parse::<usize>().is_ok()
        })
        .count();

    assert!(manifest_files > 20, "only {manifest_files} examples found");
    assert_eq!(manifest_files - failing, rows, "{stdout}");
}

/// A dry run doesn't make the archive an earlier action writes, so the archive is missing when
/// the unpacking is checked. It still shows that it would be unpacked (#128)
#[test]
fn dry_run_shows_a_step_that_needs_what_an_earlier_step_makes() {
    let f = Fixture::new();
    let files = f.path().join("manifests/files");
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(files.join("archive.tar.gz"), "not unpacked in a dry run").unwrap();
    let archive = f.out("archive.tar.gz");
    f.manifest(
        "unpack.yaml",
        &format!(
            "actions:\n  - action: file.copy\n    from: archive.tar.gz\n    to: '{}'\n  - action: file.unarchive\n    from: '{}'\n    to: '{}'\n",
            archive.display(),
            archive.display(),
            f.out("unpacked").display()
        ),
    );

    let stdout = f.run(&["apply", "--dry-run"]).get_output().stdout.clone();
    let stdout = String::from_utf8_lossy(&stdout);

    let unpack = format!(
        "Unpack {} into {}",
        archive.display(),
        f.out("unpacked").display()
    );
    assert!(stdout.contains(&unpack), "{stdout}");
    assert!(!archive.exists());
}

/// Linking a program an earlier step would unpack, like neovim into /opt: a dry run shows the
/// link instead of failing because the program isn't there yet
#[test]
fn dry_run_shows_a_link_to_what_an_earlier_step_makes() {
    let f = Fixture::new();
    let unpacked = f.out("opt/nvim");
    f.manifest(
        "nvim.yaml",
        &format!(
            "actions:\n  - action: directory.create\n    path: '{}'\n  - action: file.link\n    source: '{}'\n    target: '{}'\n",
            unpacked.display(),
            unpacked.join("bin/nvim").display(),
            f.out("bin/nvim").display()
        ),
    );

    let stdout = f.run(&["apply", "--dry-run"]).get_output().stdout.clone();
    let stdout = String::from_utf8_lossy(&stdout);

    let link = format!(
        "Link {} to {}",
        f.out("bin/nvim").display(),
        unpacked.join("bin/nvim").display()
    );
    assert!(stdout.contains(&link), "{stdout}");
    assert!(!unpacked.exists());
}

#[test]
fn jobs_run_manifests_at_once_after_their_dependencies() {
    let f = Fixture::new();
    f.manifest("base.yaml", &format!("actions:\n{}", f.create("base")))
        .manifest(
            "app.yaml",
            &format!("depends: [base]\nactions:\n{}", f.create("base/app")),
        )
        .manifest("other.yaml", &format!("actions:\n{}", f.create("other")));

    let stdout = f.run(&["apply", "--jobs", "3"]).get_output().stdout.clone();
    let stdout = String::from_utf8_lossy(&stdout);

    assert!(f.created("base/app") && f.created("other"));
    // Every line still names its manifest, also when manifests run at once
    for line in stdout.lines().filter(|line| line.contains("Completed")) {
        assert!(line.contains("manifest="), "{line}");
    }
}

#[test]
fn jobs_must_be_at_least_one() {
    let f = Fixture::new();

    f.command(&["apply", "--jobs", "0"]).assert().failure();
}

/// `default_manifests` in Comtrya.yaml are what `apply` runs without `-m`, with their
/// dependencies; `-m` still picks others (#237)
#[test]
fn default_manifests_run_without_a_selection() {
    let f = Fixture::new();
    std::fs::write(
        f.path().join("Comtrya.yaml"),
        "disable_update_check: true\ndefault_manifests: [dev]\n",
    )
    .unwrap();
    f.manifest(
        "dev.yaml",
        &format!("depends: [base]\nactions:\n{}", f.create("dev")),
    )
    .manifest("base.yaml", &format!("actions:\n{}", f.create("base")))
    .manifest("other.yaml", &format!("actions:\n{}", f.create("other")));

    f.run(&["apply"]);

    assert!(f.created("dev"));
    assert!(f.created("base"));
    assert!(!f.created("other"));

    f.run(&["apply", "-m", "other"]);

    assert!(f.created("other"));
}

/// A name in `-m` that matches no manifest is an error, and nothing runs, not even the known
/// ones. All unknown names are named at once, with a hint for a name in a directory
#[test]
fn unknown_manifest_names_are_an_error() {
    let f = Fixture::new();
    f.manifest("one.yaml", &format!("actions:\n{}", f.create("one")))
        .manifest("apps/git.yaml", &format!("actions:\n{}", f.create("git")));

    let out = f
        .run_failing(&["apply", "-m", "one,git,nope"])
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);

    assert!(stderr.contains("git, nope"), "{stderr}");
    assert!(stderr.contains("apps.git"), "{stderr}");
    assert!(!f.created("one"));
}

/// The same for `default_manifests` in Comtrya.yaml
#[test]
fn unknown_default_manifests_are_an_error() {
    let f = Fixture::new();
    std::fs::write(
        f.path().join("Comtrya.yaml"),
        "disable_update_check: true\ndefault_manifests: [one, gone]\n",
    )
    .unwrap();
    f.manifest("one.yaml", &format!("actions:\n{}", f.create("one")));

    let out = f.run_failing(&["apply"]).get_output().clone();

    assert!(String::from_utf8_lossy(&out.stderr).contains("gone"));
    assert!(!f.created("one"));
}

/// A manifest that can't be loaded is still a known name: it fails, it isn't unknown
#[test]
fn a_broken_manifest_is_not_an_unknown_name() {
    let f = Fixture::new();
    f.manifest("broken.yaml", "actions: [");

    let out = f
        .run_failing(&["apply", "-m", "broken"])
        .get_output()
        .clone();

    assert!(!String::from_utf8_lossy(&out.stderr).contains("Unknown"));
}

/// `continue_on_error`: the failure is a warning, the manifest goes on and counts as done (#288)
#[cfg(unix)]
#[test]
fn continue_on_error_warns_and_goes_on() {
    let f = Fixture::new();
    f.manifest(
        "tolerant.yaml",
        &format!(
            "actions:\n  - action: command.run\n    command: 'false'\n    continue_on_error: true\n{}",
            f.create("after")
        ),
    );

    let output = f.run(&["apply"]).get_output().clone();
    let stdout = String::from_utf8_lossy(&output.stdout);

    let line = stdout
        .lines()
        .find(|line| line.contains("continuing (continue_on_error)"))
        .unwrap_or_else(|| panic!("no warning in:\n{stdout}"));
    assert!(line.contains("WARN"), "{line}");
    assert!(!stdout.contains("ERROR"), "{stdout}");
    assert!(f.created("after"));
}

/// Writes `contents` to `path` below the tempdir
fn write(f: &Fixture, path: &str, contents: &str) {
    let path = f.path().join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

/// A `file.copy` action from `from` to `<tempdir>/out/<to>`
fn copy(f: &Fixture, from: &str, to: &str) -> String {
    format!(
        "  - action: file.copy\n    from: {from}\n    to: '{}'\n",
        f.out(to).display()
    )
}

#[test]
fn version_2_copies_dot_paths_from_next_to_the_manifest() {
    let f = Fixture::new();
    write(&f, "manifests/zsh/zshrc", "next to the manifest");
    write(&f, "manifests/shared/x", "one level up");
    write(&f, "manifests/zsh/files/plain", "below files");
    f.manifest(
        "zsh/zsh.yaml",
        &format!(
            "version: 2\nactions:\n{}{}{}",
            copy(&f, "./zshrc", "zshrc"),
            copy(&f, "../shared/x", "x"),
            copy(&f, "plain", "plain")
        ),
    );

    f.run(&["apply"]);

    let read = |name: &str| std::fs::read_to_string(f.out(name)).unwrap();
    assert_eq!("next to the manifest", read("zshrc"));
    assert_eq!("one level up", read("x"));
    assert_eq!("below files", read("plain"));
}

#[test]
fn version_1_dot_paths_stay_below_files() {
    let f = Fixture::new();
    write(&f, "manifests/zsh/zshrc", "next to the manifest");
    write(&f, "manifests/zsh/files/zshrc", "below files");
    f.manifest(
        "zsh/zsh.yaml",
        &format!("actions:\n{}", copy(&f, "./zshrc", "zshrc")),
    );

    f.run(&["apply"]);

    assert_eq!(
        "below files",
        std::fs::read_to_string(f.out("zshrc")).unwrap()
    );
}

#[test]
fn templates_and_where_see_the_manifest_name_and_directory() {
    let f = Fixture::new();
    for version in ["", "version: 2\n"] {
        let name = if version.is_empty() { "one" } else { "two" };
        f.manifest(
            &format!("dev/{name}.yaml"),
            &format!(
                "{version}where: manifest.name == \"dev.{name}\"\nactions:\n  - action: file.copy\n    from: '{{{{ manifest.dir }}}}/{name}.yaml'\n    to: '{}'\n",
                f.out(name).display()
            ),
        );
    }

    f.run(&["apply"]);

    for name in ["one", "two"] {
        let copied = std::fs::read_to_string(f.out(name)).unwrap();
        assert!(copied.contains("manifest.name"), "{name}: {copied}");
    }
}
