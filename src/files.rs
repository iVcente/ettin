//! Helpers for the files that Ettin keeps and for the workspaces it watches.

use crate::model::Workspace;
use regex::Regex;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::UNIX_EPOCH;

/// The patterns that [`redact`] replaces, each with its replacement.
static SECRETS: LazyLock<[(Regex, &str); 3]> = LazyLock::new(|| {
    let pattern = |text| Regex::new(text).expect("the built-in patterns are valid");
    [
        (
            pattern(r"\b(?:sk-|ghp_|gho_|github_pat_)[A-Za-z0-9_\-]{8,}"),
            "<secret>",
        ),
        (
            pattern(r"(?i)\b(bearer\s+)[A-Za-z0-9._\-]{16,}"),
            "$1<secret>",
        ),
        (
            pattern(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9.\-]+\.[A-Za-z]{2,}"),
            "<email>",
        ),
    ]
});

/// Returns `bytes` as lowercase hexadecimal text.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Returns `text` without credentials and email addresses.
pub fn redact(text: &str) -> String {
    let start = text.to_owned();
    SECRETS.iter().fold(start, |text, (pattern, replacement)| {
        pattern.replace_all(&text, *replacement).into_owned()
    })
}

/// Applies [`redact`] to every text inside `value`.
pub fn redact_json(value: &mut Value) {
    match value {
        Value::String(text) => *text = redact(text),
        Value::Array(items) => items.iter_mut().for_each(redact_json),
        Value::Object(fields) => fields.values_mut().for_each(redact_json),
        _ => {}
    }
}

/// Writes `text` to `path` so that readers never see half of it.
///
/// # Errors
///
/// Returns an error if the folder or the file can't be written.
pub fn write_atomic(path: &Path, text: &str) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".{}.tmp", std::process::id()));
    let temporary = PathBuf::from(temporary);
    fs::write(&temporary, text)?;
    fs::rename(&temporary, path)
}

/// Writes `value` to `path` as JSON, like [`write_atomic`].
///
/// # Errors
///
/// Returns an error if the value can't be represented or the file can't be written.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    write_atomic(path, &serde_json::to_string_pretty(value)?)
}

/// Reads a JSON file. A missing file is `None`.
///
/// # Errors
///
/// Returns an error if the file exists but can't be read or doesn't have the expected content.
pub fn read_json<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Returns the last lines of the text file at `path`, without secrets and at most `limit` bytes long.
///
/// A missing file counts as empty, since most output files appear late.
///
/// # Errors
///
/// Returns an error if the file exists but can't be read.
pub fn tail(path: &Path, limit: u64) -> io::Result<String> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(String::new()),
        Err(error) => return Err(error),
    };
    let skipped = file.metadata()?.len().saturating_sub(limit);
    file.seek(SeekFrom::Start(skipped))?;
    let mut bytes = Vec::new();
    file.take(limit).read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    // A cut first line could hide the start of a secret from the patterns.
    let whole = match text.split_once('\n') {
        Some((_, rest)) if skipped > 0 => rest,
        None if skipped > 0 => "",
        _ => &text,
    };
    Ok(redact(whole))
}

/// Returns a digest of the files in `workspace` that changes whenever one is added, removed or edited.
///
/// It uses sizes and write times instead of content, since game projects are too large to read each
/// time. Ignored folders and links to other places are skipped.
///
/// # Errors
///
/// Returns an error if a folder can't be listed.
pub fn fingerprint(workspace: &Workspace) -> io::Result<String> {
    let mut lines = Vec::new();
    let mut pending = vec![workspace.path.clone()];
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                let name = entry.file_name();
                let ignored = |other: &String| name.eq_ignore_ascii_case(other);
                if !workspace.ignore.iter().any(ignored) {
                    pending.push(entry.path());
                }
            } else if kind.is_file() {
                let meta = entry.metadata()?;
                let written = meta
                    .modified()?
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default();
                lines.push(format!(
                    "{}|{}|{}",
                    entry.path().display(),
                    meta.len(),
                    written.as_nanos()
                ));
            }
        }
    }
    lines.sort();
    Ok(hex(&Sha256::digest(lines.join("\n"))))
}
