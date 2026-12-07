//! Renders `file.copy` sources that are templates, with `{% include %}`, `{% import %}` and
//! `{% extends %}` of other files
//!
//! Tera only knows templates that were added to it before rendering. So the names that a
//! template refers to are read from its tags, and those files, and the files they refer to in
//! turn, are added first. Only files that are named get read, never a whole directory.

use crate::atoms::BoxError;
use crate::contexts::{to_tera, Contexts};
use crate::tera_functions::register_functions;
use regex::Regex;
use std::collections::HashSet;
use std::error::Error as StdError;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;
use tera::Tera;

/// Renders `contents` with the contexts. Names in include, import and extends tags are files
/// below `dir`
pub(super) fn render(
    contents: &[u8],
    contexts: &Contexts,
    dir: &Path,
) -> Result<Vec<u8>, BoxError> {
    let contents = std::str::from_utf8(contents)?;

    let mut tera = Tera::default();
    register_functions(&mut tera);
    add_referenced(&mut tera, contents, dir, &mut HashSet::new())?;

    let rendered = tera
        .render_str(contents, &to_tera(contexts))
        // Tera's own message only says that rendering failed, the source says why
        .map_err(|err| err.source().map_or(err.to_string(), ToString::to_string))?;

    Ok(rendered.into_bytes())
}

/// A file that a template refers to by name
struct Reference {
    /// The name in the tag, which is the path below the template directory
    name: String,
    /// Whether the tag says `ignore missing`, so a missing file is no error
    optional: bool,
}

/// Adds the files that `template` refers to, and the ones they refer to, to `tera`. `added`
/// holds the names already added, so a file is read once and loops end
fn add_referenced(
    tera: &mut Tera,
    template: &str,
    dir: &Path,
    added: &mut HashSet<String>,
) -> Result<(), BoxError> {
    for reference in references(template) {
        if !added.insert(reference.name.clone()) {
            continue;
        }
        let Some(contents) = read(dir, &reference)? else {
            continue;
        };
        tera.add_raw_template(&reference.name, &contents)
            .map_err(|err| format!("include `{}`: {}", reference.name, describe(&err)))?;
        add_referenced(tera, &contents, dir, added)?;
    }
    Ok(())
}

/// The contents of the file `reference` names, or `None` when it's missing but optional
fn read(dir: &Path, reference: &Reference) -> Result<Option<String>, BoxError> {
    let path = inside(dir, &reference.name)?;

    match std::fs::read_to_string(&path) {
        Ok(contents) => Ok(Some(contents)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound && reference.optional => Ok(None),
        Err(err) => Err(format!(
            "include `{}`: can't read {}: {err}",
            reference.name,
            path.display()
        )
        .into()),
    }
}

/// The path of `name` below `dir`. Names that lead out of `dir`, absolute or with `..`, are
/// an error, so a template can only use files from its own directory
fn inside(dir: &Path, name: &str) -> Result<PathBuf, BoxError> {
    let escapes = Path::new(name).components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    });

    if escapes {
        Err(format!("include `{name}` is outside of {}", dir.display()).into())
    } else {
        Ok(dir.join(name))
    }
}

/// The files that the include, import and extends tags of `template` name. Text in raw blocks
/// isn't a tag, so it's left out
fn references(template: &str) -> Vec<Reference> {
    /// A raw block, whose text Tera doesn't read as tags
    static RAW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s)\{%-?\s*raw\s*-?%\}.*?\{%-?\s*endraw\s*-?%\}").expect("a valid regex")
    });
    /// A tag that names other templates, with everything after its keyword
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s)\{%-?\s*(include|import|extends)\s(.*?)-?%\}").expect("a valid regex")
    });

    let template = RAW.replace_all(template, "");
    TAG.captures_iter(&template)
        .flat_map(|tag| {
            let optional = tag[2].contains("ignore missing");
            let names = match &tag[1] {
                // `import "macros" as m`: only the first string is a name
                "import" => quoted(&tag[2]).into_iter().take(1).collect(),
                _ => quoted(&tag[2]),
            };
            names
                .into_iter()
                .map(move |name| Reference { name, optional })
        })
        .collect()
}

/// The strings in double or single quotes in `text`
fn quoted(text: &str) -> Vec<String> {
    /// A string in double or single quotes
    static QUOTED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""([^"]*)"|'([^']*)'"#).expect("a valid regex"));

    QUOTED
        .captures_iter(text)
        .filter_map(|string| string.get(1).or_else(|| string.get(2)))
        .map(|name| name.as_str().to_string())
        .collect()
}

/// Tera's message with its source, which says what's wrong
fn describe(err: &tera::Error) -> String {
    err.source()
        .map_or(err.to_string(), |source| format!("{err}: {source}"))
}
