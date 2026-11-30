//! Actions: what manifests ask for, like `file.copy` or `package.install`. Each action plans the
//! steps that bring the system there.
//!
//! An action is the user's words: one entry under `actions:` in a manifest. Every action can
//! have a `where` condition, `variants` for other systems, and `continue_on_error`:
//!
//! ```yaml
//! actions:
//!   - action: package.install
//!     list: [git]
//!     where: os.name != "Windows"
//!   - action: command.run
//!     command: brew
//!     args: [install, git]
//!     variants:
//!       - where: os.name == "Arch Linux"
//!         command: pacman
//!         args: [-S, --noconfirm, git]
//! ```
//!
//! [`Actions`] is the list of all actions by name. Each holds a [`ConditionalVariantAction`]: the
//! action's own fields, its `where` and its variants. [`ConditionalVariantAction::select`] picks
//! the version that applies to the contexts, and [`Action::plan`] turns it into
//! [`Step`]s. Planning only looks at the system; the [`executor`](crate::executor) runs the
//! steps later, so a dry run can show them.
//!
//! ```
//! use comtrya_lib::manifests::Manifest;
//!
//! let manifest: Manifest = serde_yaml_ng::from_str(
//!     "actions:\n  - action: cmd.run\n    command: echo\n    args: [hi]\n",
//! )
//! .unwrap();
//!
//! let action = &manifest.actions[0];
//! assert_eq!(action.name(), "command.run"); // `cmd.run` is an alias
//! assert_eq!(action.summarize(), "Run echo");
//! ```
//!
//! To add an action: write a struct with its fields in a module here, implement [`Action`] for
//! it by planning steps of existing [`atoms`](crate::atoms), and add a line to the `actions!`
//! table in `registry.rs`. Its name, aliases, `Display` and schema come from that line. The
//! actions in `directory` are short ones to copy.

mod binary;
mod command;
/// Actions that read what earlier actions registered
mod deferred;
pub use deferred::Deferred;
mod directory;
mod error;
pub use error::{Error, Result};
mod file;
mod git;
mod group;
mod macos;
mod package;
pub use package::PackageProviders;
/// Reading actions from manifests
mod parse;
mod registry;
pub use registry::Actions;
mod user;

use crate::{
    contexts::{evaluate_condition_with, Contexts, Facts},
    manifests::Manifest,
    registered::{self, Registers},
    steps::Step,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tracing::{error, warn};

/// For `skip_serializing_if`: a flag that's off isn't written, like in manifests from before it
/// existed
fn is_false(flag: &bool) -> bool {
    !flag
}

/// A field that a manifest sets but comtrya doesn't use, and what to do instead
type Ignored = (&'static str, &'static str);

/// Warns about each ignored field, so a manifest doesn't silently do less than it says
fn warn_ignored(ignored: &[Ignored]) {
    for (field, instead) in ignored {
        warn!("`{field}` is ignored, {instead}");
    }
}

/// The full path of `program` in `PATH`
fn find(program: &str) -> Result<std::path::PathBuf> {
    which::which(program).map_err(|_| crate::atoms::Error::CommandNotFound(program.into()).into())
}

/// An action with its `where` condition and its variants, see [`ConditionalVariantAction::select`].
/// Read by hand, see the `parse` module; the serde attributes are for writing it and the schema
#[derive(JsonSchema, Clone, Debug, PartialEq, Eq, Serialize, Default)]
pub struct ConditionalVariantAction<T> {
    /// The action's own fields
    #[serde(flatten)]
    pub action: T,

    /// `where`: the action only runs when it's true
    #[serde(rename = "where")]
    pub condition: Option<String>,

    /// Other versions of the action, for other conditions
    #[serde(default)]
    pub variants: Vec<Variant<T>>,

    /// `continue_on_error`: when the action fails, the manifest goes on with its next action
    /// and still counts as done
    #[serde(default, skip_serializing_if = "is_false")]
    pub continue_on_error: bool,

    /// `title` (manifest version 2): what log lines show instead of the generated summary.
    /// Set by the version 2 loader, so version 1 manifests don't know the key
    #[serde(skip)]
    #[schemars(skip)]
    pub title: Option<String>,

    /// `register` (manifest version 2): the name later actions read what this one printed by,
    /// see [`crate::registered`]. Set by the version 2 loader, like `title`
    #[serde(skip)]
    #[schemars(skip)]
    pub register: Option<String>,

    /// The summary of the action or variant that applied, once it was planned, for the log line
    /// after it ran. Before that, the summary is the action's own
    #[serde(skip)]
    #[schemars(skip)]
    pub(crate) planned: std::sync::OnceLock<String>,
}

/// Another version of an action, used instead of it when its `where` is true
#[derive(JsonSchema, Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Variant<T> {
    /// The fields of this version
    #[serde(flatten)]
    pub action: T,

    /// `where`: when this version applies. A variant without one never applies
    #[serde(rename = "where")]
    pub condition: Option<String>,
}

impl<T> Variant<T> {
    /// A variant of `action` for `condition`
    pub fn new(action: T, condition: Option<String>) -> Self {
        Self { action, condition }
    }
}

impl<T> Action for ConditionalVariantAction<T>
where
    T: Action,
{
    fn summarize(&self) -> String {
        self.title
            .clone()
            .or_else(|| self.planned.get().cloned())
            .unwrap_or_else(|| self.action.summarize())
    }

    fn continue_on_error(&self) -> bool {
        self.continue_on_error
    }

    fn register(&self) -> Option<&str> {
        self.register.as_deref()
    }

    fn reads_registered(&self) -> bool {
        self.conditions()
            .any(|condition| registered::names_in(condition).next().is_some())
    }

    fn plan(&self, manifest: &Manifest, cx: &PlanCx) -> Result<Vec<Step>> {
        Ok(self.plan_if_applies(manifest, cx)?.unwrap_or_default())
    }

    fn plan_if_applies(&self, manifest: &Manifest, cx: &PlanCx) -> Result<Option<Vec<Step>>> {
        let unregistered = self
            .conditions()
            .find_map(|condition| registered::missing(condition, cx.registered));
        if let Some(name) = unregistered {
            return Err(Error::NotRegistered {
                name: name.to_string(),
            });
        }

        let Some(action) = self.select_with(cx.contexts, cx.registered)? else {
            return Ok(None);
        };
        let _ = self.planned.set(action.summarize());

        let steps = action.plan(manifest, cx)?;
        if !action.privileged() {
            return Ok(Some(steps));
        }
        Ok(Some(steps.into_iter().map(Step::as_root).collect()))
    }
}

impl<T> ConditionalVariantAction<T> {
    /// The action's own `where` and those of its variants
    fn conditions(&self) -> impl Iterator<Item = &str> {
        let variants = self.variants.iter().map(|variant| &variant.condition);
        std::iter::once(&self.condition)
            .chain(variants)
            .filter_map(Option::as_deref)
    }

    /// The action that applies: the first variant whose `where` is true, else the action itself
    /// if its own `where` is true or missing, else `None`. These are the v1 rules:
    ///
    /// - A variant applies even when the action's own `where` is false
    /// - A variant without `where` never applies
    /// - A variant's `where` that can't be evaluated counts as false, the action's is an error
    ///
    /// # Errors
    ///
    /// When the action's own `where` can't be evaluated
    pub fn select(&self, contexts: &Contexts) -> Result<Option<&T>> {
        self.select_with(contexts, &registered::NONE)
    }

    /// Like [`ConditionalVariantAction::select`], with what actions registered so far for the
    /// conditions to read
    ///
    /// # Errors
    ///
    /// When the action's own `where` can't be evaluated
    pub fn select_with(&self, contexts: &Contexts, registers: &Registers) -> Result<Option<&T>> {
        let variant = self.variants.iter().find(|variant| {
            variant.condition.as_ref().is_some_and(|condition| {
                evaluate_condition_with(condition, contexts, registers).unwrap_or_else(|error| {
                    error!(
                        "Failed execution condition for action: {}",
                        crate::error_chain(&error)
                    );
                    false
                })
            })
        });

        if let Some(variant) = variant {
            return Ok(Some(&variant.action));
        }

        let Some(condition) = &self.condition else {
            return Ok(Some(&self.action));
        };

        match evaluate_condition_with(condition, contexts, registers) {
            Ok(true) => Ok(Some(&self.action)),
            Ok(false) => Ok(None),
            Err(error) => Err(Error::Condition {
                condition: condition.clone(),
                source: error.into(),
            }),
        }
    }
}

/// Not used
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActionResult {
    /// Output / response
    pub message: String,
}

/// Not used
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ActionError {
    /// Error message
    pub message: String,
}

impl<E: std::error::Error> From<E> for ActionError {
    fn from(e: E) -> Self {
        ActionError {
            message: format!("{e}"),
        }
    }
}

/// What every action can do
pub trait Action {
    /// One line about what the action does, for the output
    fn summarize(&self) -> String;
    /// The steps that bring the system to what the action asks for. Doesn't change the system
    ///
    /// # Errors
    ///
    /// When the action can't be planned, like a missing source file or no package provider
    fn plan(&self, manifest: &Manifest, cx: &PlanCx) -> Result<Vec<Step>>;

    /// Like [`Action::plan`], but `None` when the action doesn't apply: its `where` is false
    /// and no variant applies. The run tells that apart from an action with nothing to do
    ///
    /// # Errors
    ///
    /// Like [`Action::plan`]
    fn plan_if_applies(&self, manifest: &Manifest, cx: &PlanCx) -> Result<Option<Vec<Step>>> {
        self.plan(manifest, cx).map(Some)
    }

    /// Whether all of its steps run as root, see `privileged` on the file and directory actions
    fn privileged(&self) -> bool {
        false
    }

    /// Whether the manifest goes on when this action fails, see `continue_on_error`
    fn continue_on_error(&self) -> bool {
        false
    }

    /// The name of its `register`, if it keeps what it printed, see [`crate::registered`]
    fn register(&self) -> Option<&str> {
        None
    }

    /// Whether its fields or conditions read what earlier actions registered. A dry run runs
    /// no commands, so it skips such an action
    fn reads_registered(&self) -> bool {
        false
    }
}

/// What actions plan with: the typed facts about this machine, and the contexts that templates
/// and `where` conditions see
#[derive(Clone, Copy, Debug)]
pub struct PlanCx<'a> {
    /// What comtrya knows about the system and its configuration
    pub facts: &'a Facts,
    /// The same, as templates and `where` see it
    pub contexts: &'a Contexts,
    /// What earlier actions of the run registered, `registered.*` in templates and `where`
    pub registered: &'a Registers,
}

impl<'a> PlanCx<'a> {
    /// The facts and the contexts made from them, before any action registered something
    pub fn new(facts: &'a Facts, contexts: &'a Contexts) -> Self {
        Self {
            facts,
            contexts,
            registered: &registered::NONE,
        }
    }

    /// The same, with what earlier actions registered
    #[must_use]
    pub fn with_registered(self, registered: &'a Registers) -> Self {
        Self { registered, ..self }
    }
}

#[cfg(test)]
impl PlanCx<'static> {
    /// Default facts and no contexts, for tests that don't care
    pub fn empty() -> Self {
        use std::sync::LazyLock;

        static FACTS: LazyLock<Facts> = LazyLock::new(Facts::default);
        static CONTEXTS: LazyLock<Contexts> = LazyLock::new(Contexts::default);

        Self::new(&FACTS, &CONTEXTS)
    }
}

#[cfg(test)]
mod tests {
    use crate::actions::{command::run::RunCommand, Actions};
    use crate::manifests::Manifest;

    #[test]
    fn can_parse_some_advanced_stuff() {
        let content = r"
actions:
- action: command.run
  command: echo
  args:
    - hi
  variants:
    - where: Debian
      command: halt
";
        let m: Manifest = serde_yaml_ng::from_str(content).unwrap();

        let action = &m.actions[0];

        let Actions::CommandRun(ext) = action else {
            panic!("did not get a command to run");
        };

        assert_eq!(
            ext.action,
            RunCommand {
                command: "echo".into(),
                args: vec!["hi".into()],
                privileged: false,
                dir: std::env::current_dir()
                    .unwrap()
                    .into_os_string()
                    .into_string()
                    .unwrap(),
                ..Default::default()
            }
        );

        let variant = &ext.variants[0];
        assert_eq!(variant.condition, Some(String::from("Debian")));
        assert_eq!(variant.action.command, "halt");
    }

    #[test]
    fn display_shows_the_action_name() {
        let content = r"
actions:
- action: bin.gh
  name: comtrya
  directory: /tmp
  repository: comtrya/comtrya
";
        let m: Manifest = serde_yaml_ng::from_str(content).unwrap();
        let action = &m.actions[0];

        let serialized = serde_json::to_value(action).unwrap();
        assert_eq!(serialized["action"], action.to_string());
        assert_eq!("binary.github", action.to_string());
    }

    mod select {
        use super::super::{ConditionalVariantAction, Variant};
        use crate::contexts::Contexts;
        use crate::values::Value;
        use pretty_assertions::assert_eq;
        use std::collections::BTreeMap;

        fn linux() -> Contexts {
            Contexts::from([(
                String::from("os"),
                BTreeMap::from([(String::from("name"), Value::from("linux"))]),
            )])
        }

        fn action(
            condition: Option<&str>,
            variants: &[(Option<&str>, &'static str)],
        ) -> ConditionalVariantAction<&'static str> {
            ConditionalVariantAction {
                action: "action",
                condition: condition.map(String::from),
                variants: variants
                    .iter()
                    .map(|(condition, name)| Variant::new(*name, condition.map(String::from)))
                    .collect(),
                continue_on_error: false,
                title: None,
                register: None,
                planned: std::sync::OnceLock::new(),
            }
        }

        fn selected(action: &ConditionalVariantAction<&'static str>) -> Option<&'static str> {
            action.select(&linux()).unwrap().copied()
        }

        const LINUX: Option<&str> = Some(r#"os.name == "linux""#);
        const MACOS: Option<&str> = Some(r#"os.name == "macos""#);

        #[test]
        fn without_conditions_the_action_applies() {
            assert_eq!(Some("action"), selected(&action(None, &[])));
        }

        #[test]
        fn the_action_where_decides_without_a_matching_variant() {
            assert_eq!(
                Some("action"),
                selected(&action(LINUX, &[(MACOS, "macos")]))
            );
            assert_eq!(None, selected(&action(MACOS, &[(MACOS, "macos")])));
        }

        #[test]
        fn the_first_matching_variant_wins() {
            let action = action(
                None,
                &[(MACOS, "macos"), (LINUX, "first"), (LINUX, "second")],
            );

            assert_eq!(Some("first"), selected(&action));
        }

        #[test]
        fn a_variant_applies_even_when_the_action_where_is_false() {
            assert_eq!(Some("linux"), selected(&action(MACOS, &[(LINUX, "linux")])));
        }

        #[test]
        fn a_variant_without_where_never_applies() {
            assert_eq!(
                Some("action"),
                selected(&action(None, &[(None, "variant")]))
            );
        }

        #[test]
        fn a_broken_variant_where_counts_as_false() {
            let action = action(None, &[(Some("os.name =="), "broken"), (LINUX, "linux")]);

            assert_eq!(Some("linux"), selected(&action));
        }

        #[test]
        fn a_broken_action_where_is_an_error() {
            assert!(action(Some("os.name =="), &[]).select(&linux()).is_err());
        }
    }

    #[test]
    fn a_privileged_action_plans_root_steps() {
        use crate::actions::PlanCx;
        use crate::atoms::RunAs;

        let dir = tempfile::tempdir().unwrap();
        for key in ["privileged", "sudo"] {
            let yaml = format!(
                "- action: directory.create\n  path: '{}'\n  {key}: true\n",
                dir.path().join("new").display()
            );
            let actions: Vec<Actions> = serde_yaml_ng::from_str(&yaml).unwrap();

            let steps = actions[0]
                .inner_ref()
                .plan(&Manifest::default(), &PlanCx::empty())
                .unwrap();

            assert!(!steps.is_empty());
            assert!(steps.iter().all(|step| step.run_as == RunAs::Root), "{key}");
        }
    }
}
