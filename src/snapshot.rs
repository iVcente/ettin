//! The state of a folder before a run, so that a review can tell new work from old.
//!
//! It only reads the folder and leaves its Git repository as it is.

use crate::files;
use crate::process;
use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// The folder among the documents of a run that holds the snapshots.
pub const FOLDER: &str = "before";

/// The largest file that is copied because Git doesn't know its earlier content.
const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// The most bytes that are copied per workspace.
const MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024;

/// Returns `git` with `args` for `folder`, without the programs that a repository can configure.
///
/// An agent may have edited the settings of the repository, and this runs outside of its sandbox.
fn git(folder: &Path, args: &[&str]) -> io::Result<Output> {
    let output = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
        .args(["-c", "core.safecrlf=false", "-c", "core.quotepath=false"])
        .args(args)
        .stdin(Stdio::null())
        .creation_flags(process::CREATE_NO_WINDOW)
        .output()?;
    if output.status.success() {
        return Ok(output);
    }
    let reason = String::from_utf8_lossy(&output.stderr);
    Err(io::Error::other(reason.trim().to_owned()))
}

/// Returns why no snapshot of `folder` can be taken, or `None` if it can.
pub fn problem(folder: &Path) -> Option<String> {
    let error = git(folder, &["rev-parse", "--verify", "HEAD"]).err()?;
    Some(format!("needs a Git repository with a commit: {error}"))
}

/// Saves how the `workspaces`, given by name and folder, look now into `documents`.
///
/// Does nothing if that happened before, so a restart never replaces the state before the work.
///
/// # Errors
///
/// Returns an error if a workspace can't be read or the files can't be written.
pub fn take<'a>(
    documents: &Path,
    workspaces: impl Iterator<Item = (&'a String, &'a PathBuf)>,
) -> io::Result<()> {
    let target = documents.join(FOLDER);
    if target.exists() {
        return Ok(());
    }
    // A crash leaves only the unfinished folder, which starts again from nothing.
    let unfinished = documents.with_extension("unfinished");
    match fs::remove_dir_all(&unfinished) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    for (name, folder) in workspaces {
        save(&unfinished, name, folder)?;
    }
    fs::create_dir_all(documents)?;
    fs::rename(&unfinished, &target)
}

/// Saves the state of the workspace called `name` in `folder` into `target`.
fn save(target: &Path, name: &str, folder: &Path) -> io::Result<()> {
    let diff = ["diff", "--no-ext-diff", "--no-textconv", "HEAD", "--", "."];
    let diff = git(folder, &diff)?.stdout;
    files::write_atomic(&target.join(format!("{name}.diff")), diff)?;
    let status = ["status", "--short", "--untracked-files=all", "--", "."];
    let status = git(folder, &status)?.stdout;
    files::write_atomic(&target.join(format!("{name}-status.txt")), status)?;
    let list = ["ls-files", "--others", "--exclude-standard", "-z"];
    let list = git(folder, &list)?.stdout;
    let mut left = MAX_TOTAL_BYTES;
    let mut omitted = String::new();
    for file in list
        .split(|byte| *byte == 0)
        .filter(|file| !file.is_empty())
    {
        let file = String::from_utf8_lossy(file).into_owned();
        match read_text(&folder.join(&file), left) {
            Some(content) if is_plain(Path::new(&file)) => {
                left -= content.len() as u64;
                files::write_atomic(&target.join(format!("{name}-new")).join(&file), content)?;
            }
            _ => omitted.push_str(&format!("{file}\n")),
        }
    }
    if !omitted.is_empty() {
        files::write_atomic(&target.join(format!("{name}-new-not-copied.txt")), omitted)?;
    }
    Ok(())
}

/// Returns whether `path` stays inside of the folder that it is joined to.
fn is_plain(path: &Path) -> bool {
    path.components()
        .all(|part| matches!(part, Component::Normal(_)))
}

/// Returns the content of the text file at `path` if it is small and at most `left` bytes long.
fn read_text(path: &Path, left: u64) -> Option<Vec<u8>> {
    // A link could lead to files outside of the workspace.
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES.min(left) {
        return None;
    }
    let content = fs::read(path).ok()?;
    let fits = content.len() as u64 <= left;
    (fits && !content.contains(&0)).then_some(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that a snapshot has old changes, is taken once and leaves the repository alone.
    #[test]
    fn snapshot_shows_the_state_before() {
        let folder = tempfile::tempdir().unwrap();
        let code = folder.path().join("code");
        let documents = folder.path().join("documents");
        fs::create_dir_all(code.join("new")).unwrap();
        assert!(problem(&code).is_some());
        fs::write(code.join("a.txt"), "one\n").unwrap();
        for args in [
            &["init", "-q"][..],
            &["add", "."],
            &[
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-qm",
                "first",
            ],
        ] {
            git(&code, args).unwrap();
        }
        assert_eq!(problem(&code), None);
        fs::write(code.join("a.txt"), "two\n").unwrap();
        fs::write(code.join("new").join("b.txt"), "fresh\n").unwrap();
        fs::write(code.join("c.bin"), [0, 1, 2]).unwrap();
        let index = fs::read(code.join(".git").join("index")).unwrap();

        let workspaces = [("code".to_owned(), code.clone())];
        let take = || {
            take(
                &documents,
                workspaces.iter().map(|(name, path)| (name, path)),
            )
        };
        take().unwrap();
        fs::write(code.join("a.txt"), "three\n").unwrap();
        take().unwrap();
        let read = |name: &str| fs::read_to_string(documents.join(FOLDER).join(name)).unwrap();
        assert!(read("code.diff").contains("+two"));
        assert!(read("code-status.txt").contains("?? new/b.txt"));
        assert_eq!(read("code-new/new/b.txt"), "fresh\n");
        assert_eq!(read("code-new-not-copied.txt"), "c.bin\n");
        assert_eq!(fs::read(code.join(".git").join("index")).unwrap(), index);
    }
}
