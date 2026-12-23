//! The file that decides who owns an attempt.
//!
//! The scheduler saves a reservation before it starts a host process. If it crashes right then,
//! nobody knows whether the host is about to appear. So both sides have to create the same file: the
//! host before it starts an agent, the scheduler before it gives up on the host. Windows lets only
//! one of them succeed, and the loser backs off.

use crate::files;
use crate::model::ProcessIdentity;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::Path;

/// The name of the file inside the attempt folder.
const FILE: &str = "claim.json";

/// Who won an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Claim {
    /// A host process owns it and may start the agent.
    Host(ProcessIdentity),
    /// The scheduler withdrew it. No host may start an agent anymore.
    Withdrawn,
}

/// Tries to take the attempt in `folder` and returns the claim that won, which may be another one.
///
/// # Errors
///
/// Returns an error if the file can't be created or read. Nobody owns the attempt then.
pub fn take(folder: &Path, claim: Claim) -> io::Result<Claim> {
    fs::create_dir_all(folder)?;
    let temporary = folder.join(format!("claim.{}.tmp", std::process::id()));
    fs::write(&temporary, serde_json::to_vec(&claim)?)?;
    // A link appears with its full content or not at all, and it never replaces an existing file.
    let linked = fs::hard_link(&temporary, folder.join(FILE));
    fs::remove_file(&temporary)?;
    match linked {
        Ok(()) => Ok(claim),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            read(folder)?.ok_or_else(|| io::Error::other("the claim disappeared"))
        }
        Err(error) => Err(error),
    }
}

/// Returns the claim in `folder`, if somebody made one.
///
/// # Errors
///
/// Returns an error if the file exists but can't be read.
pub fn read(folder: &Path) -> io::Result<Option<Claim>> {
    files::read_json(&folder.join(FILE))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that the first claim wins, whichever side makes it.
    #[test]
    fn first_claim_wins() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let host = Claim::Host(ProcessIdentity { pid: 1, created: 2 });
        assert_eq!(read(folder.path())?, None);
        assert_eq!(take(folder.path(), Claim::Withdrawn)?, Claim::Withdrawn);
        assert_eq!(take(folder.path(), host)?, Claim::Withdrawn);

        let folder = tempfile::tempdir()?;
        assert_eq!(take(folder.path(), host)?, host);
        assert_eq!(take(folder.path(), Claim::Withdrawn)?, host);
        Ok(())
    }
}
