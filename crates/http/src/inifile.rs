//! Saving `/_node/_local/_config` changes, as CouchDB writes them to its last ini file: here
//! `<data dir>/local.ini`, which the server reads at startup after its `--config` files.
//! The file is edited in place: other lines, comments and the order of sections stay.

use std::io;
use std::path::Path;
use std::sync::Mutex;

/// One writer at a time.
static WRITING: Mutex<()> = Mutex::new(());

/// The `[section]` a line opens, if it does.
fn section_of(line: &str) -> Option<&str> {
    line.trim().strip_prefix('[')?.strip_suffix(']').map(str::trim)
}

/// The key of a `key = value` line, if it is one (not a comment).
fn key_of(line: &str) -> Option<&str> {
    let t = line.trim();
    if t.is_empty() || t.starts_with(';') || t.starts_with('#') || t.starts_with('[') {
        return None;
    }
    t.split_once('=').map(|(k, _)| k.trim())
}

/// `text` with `key` of `section` set to `value`, or removed (`None`).
pub fn edit(text: &str, section: &str, key: &str, value: Option<&str>) -> String {
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    let mut current: Option<String> = None;
    let mut section_end: Option<usize> = None;
    let mut found: Option<usize> = None;
    for (i, l) in lines.iter().enumerate() {
        if let Some(s) = section_of(l) {
            current = Some(s.to_string());
            continue;
        }
        if current.as_deref() == Some(section) {
            if key_of(l).is_some() || !l.trim().is_empty() {
                section_end = Some(i + 1);
            }
            if key_of(l) == Some(key) {
                found = Some(i);
            }
        }
    }
    // a section header with nothing under it yet
    if section_end.is_none() {
        section_end = lines
            .iter()
            .rposition(|l| section_of(l) == Some(section))
            .map(|i| i + 1);
    }
    let line = value.map(|v| format!("{key} = {v}"));
    match (found, line) {
        (Some(i), Some(l)) => lines[i] = l,
        (Some(i), None) => {
            lines.remove(i);
        }
        (None, Some(l)) => match section_end {
            Some(at) => lines.insert(at, l),
            None => {
                if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                    lines.push(String::new());
                }
                lines.push(format!("[{section}]"));
                lines.push(l);
            }
        },
        (None, None) => {}
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Sets (or with `None` removes) a setting in the file at `path`, made if missing. Written to
/// a new file then renamed over the old one: a crash leaves one or the other whole.
pub fn save(path: &Path, section: &str, key: &str, value: Option<&str>) -> io::Result<()> {
    let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if value.is_none() {
                return Ok(());
            }
            "; settings changed through /_node/_local/_config (read after --config files)\n".into()
        }
        Err(e) => return Err(e),
    };
    let new = edit(&text, section, key, value);
    if new == text {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("ini.tmp");
    std::fs::write(&tmp, new)?;
    // the file keeps admins' password hashes: readable by its owner only
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
    }
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::edit;

    #[test]
    fn edits_in_place() {
        let t = "; top\n[a]\nx = 1\n; note\ny = 2\n\n[b]\nz = 3\n";
        assert_eq!(
            edit(t, "a", "x", Some("9")),
            "; top\n[a]\nx = 9\n; note\ny = 2\n\n[b]\nz = 3\n"
        );
        assert_eq!(
            edit(t, "a", "w", Some("0")),
            "; top\n[a]\nx = 1\n; note\ny = 2\nw = 0\n\n[b]\nz = 3\n"
        );
        assert_eq!(edit(t, "a", "y", None), "; top\n[a]\nx = 1\n; note\n\n[b]\nz = 3\n");
        assert_eq!(edit(t, "c", "k", Some("v")), format!("{t}\n[c]\nk = v\n"));
        assert_eq!(edit(t, "c", "k", None), t);
        // a key in a comment is not the key
        assert_eq!(edit("[a]\n;x = 1\n", "a", "x", Some("2")), "[a]\n;x = 1\nx = 2\n");
        // an empty section takes its first key
        assert_eq!(
            edit("[a]\n[b]\nq = 1\n", "a", "x", Some("2")),
            "[a]\nx = 2\n[b]\nq = 1\n"
        );
        assert_eq!(edit("", "a", "x", Some("2")), "[a]\nx = 2\n");
    }
}
