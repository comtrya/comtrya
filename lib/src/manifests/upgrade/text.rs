//! A manifest that needs nothing but `version: 2` keeps its text, so its comments, order and
//! formatting stay as they are

/// `text` with `version: 2` (`version = 2` in TOML): a top-level `version` line becomes it,
/// otherwise it's added as the first line, after a YAML `---`
pub(super) fn with_version_line(text: &str, toml: bool) -> String {
    let line = if toml { "version = 2" } else { "version: 2" };
    let mut lines: Vec<&str> = text.split_inclusive('\n').collect();

    if let Some(at) = lines.iter().position(|old| is_version_line(old, toml)) {
        let end = &lines[at][lines[at].trim_end_matches(['\n', '\r']).len()..];
        let new = format!("{line}{end}");
        return replaced(&lines, at, &new);
    }
    let at = lines
        .iter()
        .position(|old| old.trim_end() == "---")
        .filter(|&at| lines[..at].iter().all(|old| is_blank_or_comment(old)))
        .map_or(0, |at| at + 1);
    let new = format!("{line}\n");
    lines.insert(at, &new);
    lines.concat()
}

/// `lines` with the one at `at` replaced by `new`
fn replaced(lines: &[&str], at: usize, new: &str) -> String {
    let mut lines = lines.to_vec();
    lines[at] = new;
    lines.concat()
}

/// Whether `line` is a top-level `version: 1` (`version = 1` in TOML), with or without quotes
/// or a comment
fn is_version_line(line: &str, toml: bool) -> bool {
    let separator = if toml { '=' } else { ':' };
    let Some(value) = line
        .strip_prefix("version")
        .and_then(|rest| rest.trim_start().strip_prefix(separator))
    else {
        return false;
    };
    let value = value.split(" #").next().unwrap_or_default().trim();
    matches!(value, "1" | "\"1\"" | "'1'")
}

/// Whether `line` holds nothing for YAML
fn is_blank_or_comment(line: &str) -> bool {
    let line = line.trim();
    line.is_empty() || line.starts_with('#')
}
