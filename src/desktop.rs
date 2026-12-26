//! The few things that ettin changes outside of its own folder, and how to undo them.
//!
//! That is an entry that starts it with Windows, and a short skill that tells agents what ettin is.

use crate::files;
use crate::process;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Where Windows lists the programs that start when a person signs in.
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// The name of the entry in the list.
const RUN_NAME: &str = "ettin";

/// The folders in the user profile where agent programs keep skills, next to their settings.
const AGENTS: [&str; 2] = [".claude", ".codex"];

/// The text in every skill file of ettin. Files without it belong to somebody else.
const MARK: &str = "This file is written by ettin";

/// The places outside of the home folder that belong to one installation.
#[derive(Debug, Clone)]
pub struct Desktop {
    /// The key in the registry of the user that lists programs to start.
    run_key: String,
    /// The user profile.
    profile: PathBuf,
    /// The folder with the installed programs.
    app: PathBuf,
}

impl Desktop {
    /// Returns the places of this user for the programs in the folder `app`.
    pub fn find(app: &Path) -> Option<Self> {
        let profile = PathBuf::from(std::env::var_os("USERPROFILE")?);
        Some(Self::new(RUN_KEY, &profile, app))
    }

    /// Uses other places, which lets a test leave the real ones alone.
    pub fn new(run_key: &str, profile: &Path, app: &Path) -> Self {
        Self {
            run_key: run_key.to_owned(),
            profile: profile.to_owned(),
            app: app.to_owned(),
        }
    }

    /// Returns the command that Windows runs at sign-in.
    fn start_command(&self) -> String {
        let program = self.app.join("ettin-ui.exe");
        format!("\"{}\" --background", program.display())
    }

    /// Returns whether ettin starts with Windows.
    pub fn starts_with_windows(&self) -> bool {
        let entry = process::read_registry(&self.run_key, RUN_NAME);
        entry.is_some_and(|command| command == self.start_command())
    }

    /// Decides whether ettin starts with Windows.
    ///
    /// # Errors
    ///
    /// Returns an error if the registry can't be changed.
    pub fn start_with_windows(&self, wanted: bool) -> io::Result<()> {
        if wanted {
            process::write_registry(&self.run_key, RUN_NAME, &self.start_command())
        } else if self.starts_with_windows() {
            process::delete_registry(&self.run_key, RUN_NAME)
        } else {
            Ok(())
        }
    }

    /// Returns the files of the skill, one for each agent program that this user has.
    fn skills(&self) -> impl Iterator<Item = PathBuf> {
        let folders = AGENTS.iter().map(|agent| self.profile.join(agent));
        folders
            .filter(|folder| folder.is_dir())
            .map(|folder| folder.join("skills").join("ettin").join("SKILL.md"))
    }

    /// Writes the skill for every agent program, or brings it up to date.
    ///
    /// A skill of the same name that somebody else wrote is left alone.
    ///
    /// # Errors
    ///
    /// Returns an error if a file can't be read or written.
    pub fn introduce(&self) -> io::Result<()> {
        let text = skill(&self.app.join("ettin.exe"));
        for file in self.skills() {
            match fs::read_to_string(&file) {
                Ok(old) if old == text || !old.contains(MARK) => {}
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => files::write_atomic(&file, &text)?,
            }
        }
        Ok(())
    }

    /// Removes the skill that [`Desktop::introduce`] wrote for these programs.
    ///
    /// # Errors
    ///
    /// Returns an error if a file can't be read or removed.
    pub fn withdraw(&self) -> io::Result<()> {
        let program = self.app.join("ettin.exe").display().to_string();
        for file in self.skills() {
            match fs::read_to_string(&file) {
                Ok(text) if text.contains(MARK) && text.contains(&program) => {}
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => continue,
            }
            fs::remove_file(&file)?;
            if let Some(folder) = file.parent() {
                // It stays if somebody put other files into it.
                let _ = fs::remove_dir(folder);
            }
        }
        Ok(())
    }
}

/// Returns the skill, which only says when ettin matters and where its manual is.
fn skill(program: &Path) -> String {
    let program = program.display();
    format!(
        "---\n\
        name: ettin\n\
        description: Queue and run coding work with ettin, the local app that lets Claude Code and \
        Codex work on handoffs unattended. Use when the user mentions ettin, or asks to queue, batch, \
        submit, start, check or report on handoffs or overnight agent work on this computer.\n\
        ---\n\n\
        # ettin\n\n\
        ettin runs handoffs: files that say which agent does what, in which folder, and how the result \
        is checked. You prepare and submit them, ettin starts the agents, and the user decides in the \
        ettin window what may run.\n\n\
        **Read the manual before you do anything else.** It fits the installed version and lists the \
        projects of this computer. In PowerShell:\n\n\
        ```\n& '{program}' guide\n```\n\n\
        Give every task a `model` and an `effort`. Without them it runs with the default that is set in \
        Claude Code or Codex.\n\n\
        If ettin itself started you for a task, ignore this skill and do the task.\n\n\
        {MARK} and replaced by updates. Switch it off in the settings of ettin.\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that both changes can be made and undone, and that foreign files survive.
    #[test]
    fn changes_can_be_undone() {
        let folder = tempfile::tempdir().unwrap();
        let profile = folder.path();
        for agent in AGENTS {
            fs::create_dir(profile.join(agent)).unwrap();
        }
        let key = format!(r"Software\ettin-test-{}", std::process::id());
        let desktop = Desktop::new(&key, profile, Path::new(r"C:\My Apps\ettin\app"));
        assert!(!desktop.starts_with_windows());
        desktop.start_with_windows(true).unwrap();
        let other = Desktop::new(&key, profile, Path::new(r"C:\Other"));
        // The entry of another installation is not this one's to remove.
        other.start_with_windows(false).unwrap();
        assert!(desktop.starts_with_windows() && !other.starts_with_windows());
        desktop.start_with_windows(false).unwrap();
        assert!(!desktop.starts_with_windows());
        process::delete_registry_key(&key).unwrap();

        let [claude, codex] = AGENTS.map(|agent| {
            let skill = profile.join(agent).join("skills").join("ettin");
            skill.join("SKILL.md")
        });
        files::write_atomic(&codex, "somebody else").unwrap();
        desktop.introduce().unwrap();
        let text = fs::read_to_string(&claude).unwrap();
        assert!(text.contains(r"& 'C:\My Apps\ettin\app\ettin.exe' guide"));
        assert!(text.is_ascii());
        other.withdraw().unwrap();
        assert!(claude.exists());
        desktop.withdraw().unwrap();
        assert!(!claude.parent().unwrap().exists());
        assert_eq!(fs::read_to_string(&codex).unwrap(), "somebody else");
    }
}
