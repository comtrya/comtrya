//! The events a run tells its observer, in the order things happen

use super::*;
use pretty_assertions::assert_eq;
use std::collections::HashMap;

#[test]
fn events_tell_what_happens_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = Loaded {
        manifests: HashMap::from([manifest("app", &["broken"], &dir.path().join("app"))]),
        errors: vec![broken("broken")],
    };
    let loaded_ok = Loaded {
        manifests: HashMap::from([manifest("ok", &[], &dir.path().join("ok"))]),
        errors: vec![],
    };
    let events = std::sync::Mutex::new(vec![]);
    let record = |event: &Event| events.lock().unwrap().push(name(event));
    let options = Options {
        observer: &record,
        ..Default::default()
    };

    run(loaded, dir.path(), PlanCx::empty(), &options);
    run(loaded_ok, dir.path(), PlanCx::empty(), &options);

    assert_eq!(
        vec![
            "broken",
            "start app",
            "skip: dependency",
            "start ok",
            "action directory.create",
            "step",
            "action done: true",
            "done, failed: false",
        ],
        events.into_inner().unwrap()
    );
}

#[cfg(unix)]
#[test]
fn lines_a_program_prints_are_events() {
    let dir = tempfile::tempdir().unwrap();
    let yaml = "actions:\n  - action: command.run\n    command: sh\n    args: [-c, 'echo one; echo two >&2']\n";
    let manifest = Manifest {
        name: Some(String::from("echo")),
        ..serde_yaml_ng::from_str(yaml).unwrap()
    };
    let loaded = Loaded {
        manifests: HashMap::from([(String::from("echo"), manifest)]),
        errors: vec![],
    };
    let lines = std::sync::Mutex::new(vec![]);
    let record = |event: &Event| {
        if let Event::StepOutput { stream, line } = event {
            lines.lock().unwrap().push(format!("{stream:?} {line}"));
        }
    };
    let options = Options {
        observer: &record,
        ..Default::default()
    };

    run(loaded, dir.path(), PlanCx::empty(), &options);

    let mut lines = lines.into_inner().unwrap();
    lines.sort();
    assert_eq!(vec!["Stderr two", "Stdout one"], lines);
}

/// The summaries of the actions that changed something, when the manifests below `dir` run
fn summaries(dir: &Path, loaded: Loaded) -> Vec<String> {
    let summaries = std::sync::Mutex::new(vec![]);
    let record = |event: &Event| {
        if let Event::ActionDone {
            summary: Some(summary),
        } = event
        {
            summaries.lock().unwrap().push(summary.clone());
        }
    };
    let options = Options {
        observer: &record,
        ..Default::default()
    };

    run(loaded, dir, PlanCx::empty(), &options);
    summaries.into_inner().unwrap()
}

/// A `directory.create` of `<dir>/action` with a variant for `<dir>/variant` whose `where` is
/// true, in manifest `version`. Version 1 variants repeat every field
fn with_variant(dir: &Path, version: u32) -> String {
    // Single quotes: a Windows path in double quotes would read `\U…` as an escape
    let action = dir.join("action");
    let variant = dir.join("variant");
    format!(
        "version: {version}\nactions:\n  - action: directory.create\n    path: '{}'\n    variants:\n      - where: \"true\"\n        path: '{}'\n",
        action.display(),
        variant.display()
    )
}

/// The manifests `(name, contents)`, loaded from files below `dir`
fn loaded(dir: &Path, manifests: &[(&str, &str)]) -> Loaded {
    let manifest_dir = dir.join("manifests");
    std::fs::create_dir_all(&manifest_dir).unwrap();
    for (name, contents) in manifests {
        std::fs::write(manifest_dir.join(format!("{name}.yaml")), contents).unwrap();
    }
    let loaded = crate::manifests::load_all(manifest_dir, &crate::contexts::Contexts::default());
    assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
    loaded
}

#[test]
fn the_summary_is_of_the_variant_that_applies_in_version_1() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = loaded(dir.path(), &[("a", &with_variant(dir.path(), 1))]);

    let summaries = summaries(dir.path(), loaded);

    let variant = dir.path().join("variant");
    assert_eq!(
        vec![format!("Create directory {}", variant.display())],
        summaries
    );
    assert!(variant.is_dir());
}

#[test]
fn the_summary_is_of_the_variant_that_applies_in_version_2() {
    let dir = tempfile::tempdir().unwrap();
    let loaded = loaded(dir.path(), &[("a", &with_variant(dir.path(), 2))]);

    let summaries = summaries(dir.path(), loaded);

    let variant = dir.path().join("variant");
    assert_eq!(
        vec![format!("Create directory {}", variant.display())],
        summaries
    );
}

#[cfg(unix)]
#[test]
fn the_summary_is_of_the_variant_that_applies_when_the_action_reads_registered_values() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().display();
    let manifest = format!(
        "version: 2\nactions:\n  - action: command.run\n    command: echo\n    args: [x]\n    register: x\n  - action: directory.create\n    path: \"{base}/action-{{{{ registered.x.stdout }}}}\"\n    variants:\n      - where: \"true\"\n        path: \"{base}/variant-{{{{ registered.x.stdout }}}}\"\n"
    );
    let loaded = loaded(dir.path(), &[("a", &manifest)]);

    let summaries = summaries(dir.path(), loaded);

    let variant = dir.path().join("variant-x");
    assert_eq!(
        format!("Create directory {}", variant.display()),
        summaries[1]
    );
}

#[test]
fn a_title_wins_over_the_summary_of_the_variant() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = with_variant(dir.path(), 2).replace(
        "  - action: directory.create\n",
        "  - action: directory.create\n    title: a directory\n",
    );
    let loaded = loaded(dir.path(), &[("a", &manifest)]);

    assert_eq!(vec!["a directory"], summaries(dir.path(), loaded));
}

/// Runs a manifest of `yaml` and gives its events, also in a dry run
fn events_of(yaml: &str, dry_run: bool) -> Vec<String> {
    let dir = tempfile::tempdir().unwrap();
    let yaml = yaml.replace("DIR", &dir.path().display().to_string());
    let loaded = Loaded {
        manifests: HashMap::from([manifest_from("app", &yaml)]),
        errors: vec![],
    };
    let events = std::sync::Mutex::new(vec![]);
    let record = |event: &Event| events.lock().unwrap().push(name(event));
    let options = Options {
        observer: &record,
        dry_run,
        ..Default::default()
    };

    run(loaded, dir.path(), PlanCx::empty(), &options);
    events.into_inner().unwrap()
}

#[test]
fn an_action_whose_where_is_false_is_skipped_not_done() {
    let yaml = "actions:\n  - action: directory.create\n    path: DIR/skipped\n    where: 1 == 2\n";

    for dry_run in [false, true] {
        assert_eq!(
            vec![
                "start app",
                "action directory.create",
                "skip action: where",
                "done, failed: false",
            ],
            events_of(yaml, dry_run)
        );
    }
}

#[test]
fn an_action_that_a_variant_applies_to_is_not_skipped() {
    let yaml = "actions:\n  - action: directory.create\n    path: DIR/skipped\n    where: 1 == 2\n    variants:\n      - where: 1 == 1\n        path: DIR/variant\n";

    assert_eq!(
        vec![
            "start app",
            "action directory.create",
            "step",
            "action done: true",
            "done, failed: false",
        ],
        events_of(yaml, false)
    );
}
