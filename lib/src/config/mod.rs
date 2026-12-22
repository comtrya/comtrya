//! `Comtrya.yaml`: the configuration of a run. It can also be `Comtrya.yml` or `Comtrya.toml`

use crate::actions::PackageProviders;
use crate::contexts::privilege::Privilege;
use crate::manifests::{closest, Ignore, InvalidGlob, UnknownKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use thiserror::Error as ThisError;
use tracing::warn;

/// The names the config file can have, in the order they're looked for in a directory
pub const FILE_NAMES: [&str; 3] = ["Comtrya.yaml", "Comtrya.yml", "Comtrya.toml"];

/// Why the config file can't be read
#[derive(Debug, ThisError)]
pub enum ParseError {
    /// It isn't valid YAML, or not a config
    #[error(transparent)]
    Yaml(#[from] serde_yaml_ng::Error),
    /// It isn't valid TOML, or not a config
    #[error(transparent)]
    Toml(#[from] toml::de::Error),
    /// A glob in `ignore` can't be read
    #[error(transparent)]
    Ignore(#[from] InvalidGlob),
}

/// Reads the contents of the config file at `path`: TOML for a `.toml` file, YAML otherwise. An
/// empty file is the default config
///
/// # Errors
///
/// When the contents aren't valid TOML or YAML for a config, or a glob in `ignore` can't be read
pub fn parse(contents: &str, path: &Path) -> Result<Config, ParseError> {
    if contents.trim().is_empty() {
        return Ok(Config::default());
    }

    let config: Config = match path.extension().and_then(|extension| extension.to_str()) {
        Some("toml") => toml::from_str(contents)?,
        _ => serde_yaml_ng::from_str(contents)?,
    };
    config.ignored()?;
    for unknown in unknown_keys(contents, path) {
        warn!("{unknown}");
    }
    Ok(config)
}

/// The options in the config file at `path` that comtrya doesn't know, like a misspelled
/// `manifest_path`. They're ignored, so they're warned about, with the option that's closest
fn unknown_keys(contents: &str, path: &Path) -> Vec<UnknownKey> {
    let Some(options) = options_of(contents, path) else {
        return vec![];
    };
    let known = known_options();

    let at = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy();
    options
        .keys()
        .filter(|key| !known.contains(key))
        .map(|key| UnknownKey {
            at: at.to_string(),
            key: key.clone(),
            closest: closest(key, known.iter().map(String::as_str)),
        })
        .collect()
}

/// The options set in the config file at `path`, by name. `None` for an empty file or one that
/// isn't a map
fn options_of(contents: &str, path: &Path) -> Option<serde_json::Map<String, Value>> {
    let value: Value = match path.extension().and_then(|extension| extension.to_str()) {
        Some("toml") => toml::from_str(contents).ok()?,
        _ => serde_yaml_ng::from_str(contents).ok()?,
    };
    match value {
        Value::Object(options) => Some(options),
        _ => None,
    }
}

/// The names of all options of [`Config`], taken from its fields, so the list can't fall
/// behind a new option
fn known_options() -> Vec<String> {
    match serde_json::to_value(Config::default()) {
        Ok(Value::Object(fields)) => fields.keys().cloned().collect(),
        _ => vec![],
    }
}

/// The contents of `Comtrya.yaml`. Everything is optional
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Config {
    /// Where the manifests are: directories, or git repositories as `https://`, `git://` or
    /// `ssh://` URLs
    #[serde(default)]
    pub manifest_paths: Vec<String>,

    /// The manifests `comtrya apply` runs when `-m` doesn't name any, with their dependencies.
    /// All manifests when it's empty
    #[serde(default)]
    pub default_manifests: Vec<String>,

    /// Values for manifests, the `variables` context
    #[serde(default)]
    pub variables: BTreeMap<String, String>,

    /// More variables, from `file+yaml://`, `file+toml://`, `dns+txt://` or `op://` sources, the
    /// `include_variables` context
    #[serde(default)]
    pub include_variables: Option<Vec<String>>,

    /// Don't look for a newer comtrya at startup
    #[serde(default)]
    pub disable_update_check: bool,

    /// The program that runs privileged commands, `sudo` by default
    #[serde(default)]
    pub privilege: Privilege,

    /// Used by `package.*` actions without a `provider`, instead of the default for the OS
    #[serde(default)]
    pub package_provider: Option<PackageProviders>,

    /// Globs of paths below the manifest directory that aren't manifests, like app configs
    /// written in YAML. Relative to the manifest directory, see [`Ignore`]
    #[serde(default)]
    pub ignore: Vec<String>,

    /// Ignore files specified by .gitignore, Git excludes and global Git config
    #[serde(default = "get_true")]
    pub respect_gitignore: bool,
}

impl Config {
    /// The compiled `ignore` globs
    ///
    /// # Errors
    ///
    /// When a glob can't be read
    pub fn ignored(&self) -> Result<Ignore, InvalidGlob> {
        Ignore::new(&self.ignore, self.respect_gitignore)
    }
}

/// We respect Git ignore files by default
fn get_true() -> bool {
    true
}

/// The config without a file: every option at its default. By hand, because `respect_gitignore`
/// defaults to `true`, like it does in a file without it
impl Default for Config {
    fn default() -> Self {
        Self {
            manifest_paths: Vec::new(),
            default_manifests: Vec::new(),
            variables: BTreeMap::new(),
            include_variables: None,
            disable_update_check: false,
            privilege: Privilege::default(),
            package_provider: None,
            ignore: Vec::new(),
            respect_gitignore: get_true(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignore_is_read_from_yaml_and_toml() {
        let yaml = parse("ignore: [\"zsh/**\"]\n", Path::new("Comtrya.yaml")).unwrap();
        let toml = parse("ignore = [\"zsh/**\"]\n", Path::new("Comtrya.toml")).unwrap();

        assert_eq!(vec!["zsh/**"], yaml.ignore);
        assert_eq!(vec!["zsh/**"], toml.ignore);
    }

    #[test]
    fn gitignore_is_respected_without_a_config_and_unless_turned_off() {
        let empty = parse("", Path::new("Comtrya.yaml")).unwrap();
        let off = parse("respect_gitignore: false\n", Path::new("Comtrya.yaml")).unwrap();

        assert!(Config::default().respect_gitignore);
        assert!(empty.respect_gitignore);
        assert!(!off.respect_gitignore);
    }

    /// The unknown keys of the config file `name`, as messages
    fn unknown(contents: &str, name: &str) -> Vec<String> {
        unknown_keys(contents, Path::new(name))
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn a_misspelled_option_is_found_in_yaml_and_toml_with_the_one_it_means() {
        assert_eq!(
            vec!["`manifest_path` in Comtrya.yaml is ignored, did you mean `manifest_paths`?"],
            unknown("manifest_path: [a]\n", "Comtrya.yaml")
        );
        assert_eq!(
            vec!["`manifest_path` in Comtrya.toml is ignored, did you mean `manifest_paths`?"],
            unknown("manifest_path = [\"a\"]\n", "Comtrya.toml")
        );
    }

    #[test]
    fn every_option_is_known_and_a_different_word_has_no_suggestion() {
        let yaml = "manifest_paths: [a]\ndefault_manifests: [b]\nvariables: {a: b}\n\
            include_variables: []\ndisable_update_check: true\nprivilege: doas\n\
            package_provider: homebrew\nignore: []\ncolour: blue\n";

        assert_eq!(
            vec!["`colour` in Comtrya.yaml is ignored"],
            unknown(yaml, "Comtrya.yaml")
        );
    }

    #[test]
    fn an_empty_config_has_no_unknown_keys() {
        assert_eq!(Vec::<String>::new(), unknown("", "Comtrya.yaml"));
    }

    #[test]
    fn an_invalid_ignore_glob_fails_the_config() {
        let err = parse("ignore: [\"zsh/[a\"]\n", Path::new("Comtrya.yaml")).unwrap_err();

        assert!(matches!(err, ParseError::Ignore(_)), "{err}");
    }
}
