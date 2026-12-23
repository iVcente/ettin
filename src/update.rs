//! Finds, checks and installs new versions of the programs.
//!
//! Releases are on GitHub and consist of the installer, which also hands out the programs without
//! installing them. Downloading is left to `curl`, which is part of Windows. Only programs in the folder `app` of the home folder are ever replaced, so a
//! version that was just compiled stays as it is.

use crate::config::Home;
use crate::desktop::Desktop;
use crate::files;
use crate::ipc::{self, Request};
use crate::process;
use crate::store::{Store, StoreError};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs::{self, File};
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::str::FromStr;
use std::thread;
use std::time::{Duration, Instant};

/// The programs of an installation.
const PROGRAMS: [&str; 2] = ["ettin.exe", "ettin-ui.exe"];

/// Where Windows lists the installed app. The ID is the one in `scripts/installer.iss`.
const APPS_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\{6E0C5B3A-7D0B-4B0E-9C57-2C1F6B0E77A1}_is1";

/// How long the scheduler may take to end, and a new dashboard to open.
const PATIENCE: Duration = Duration::from_secs(30);

/// How often a wait looks again.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Why there is no update.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    /// A download failed.
    #[error("the download failed: {0}")]
    Download(String),
    /// The release doesn't look like one of ettin.
    #[error("the release can't be used: {0}")]
    Release(String),
    /// An attempt or a scheduler is in the way.
    #[error("ettin is still working, try again when no agent is running")]
    Busy,
    /// The new version doesn't work. The old one is back.
    #[error("the new version doesn't start, so the old one was kept: {0}")]
    Broken(String),
    /// The database can't be read or copied.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// A file or process operation failed.
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A version such as 1.2.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u32, u32, u32);

impl Version {
    /// Returns the version of this program.
    pub fn own() -> Self {
        let text = env!("CARGO_PKG_VERSION");
        text.parse().expect("the package has a plain version")
    }
}

impl FromStr for Version {
    type Err = UpdateError;

    fn from_str(text: &str) -> Result<Self, UpdateError> {
        let parts: Result<Vec<u32>, _> = text.split('.').map(str::parse).collect();
        match parts.as_deref() {
            Ok([major, minor, patch]) => Ok(Self(*major, *minor, *patch)),
            _ => Err(UpdateError::Release(format!("'{text}' is not a version"))),
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// Where releases come from.
#[derive(Debug, Clone)]
pub struct Feed {
    /// The address that describes the latest release.
    pub latest: String,
    /// What the address of every package starts with.
    pub packages: String,
}

impl Default for Feed {
    fn default() -> Self {
        Self {
            latest: "https://api.github.com/repos/iVcente/ettin/releases/latest".to_owned(),
            packages: "https://github.com/iVcente/ettin/releases/download/".to_owned(),
        }
    }
}

/// The description of a release by GitHub.
#[derive(Debug, Deserialize)]
struct Release {
    /// The tag, which is the version after a `v`.
    tag_name: String,
    /// The files.
    assets: Vec<Asset>,
}

/// A file of a [`Release`].
#[derive(Debug, Deserialize)]
struct Asset {
    /// The file name.
    name: String,
    /// Its address.
    browser_download_url: String,
    /// The checksum, as `sha256:` and hexadecimal digits.
    digest: Option<String>,
}

/// A new version that was downloaded and checked, but not installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    /// The version.
    pub version: Version,
    /// The folder with its programs.
    folder: PathBuf,
}

/// The installed programs of a home folder.
#[derive(Debug, Clone)]
pub struct Installation {
    /// The home folder.
    home: Home,
    /// Where new versions come from.
    feed: Feed,
}

impl Installation {
    /// Returns the installation in `home` if `program` belongs to it.
    pub fn find(home: &Home, program: &Path, feed: Feed) -> Option<Self> {
        let full = |path: &Path| fs::canonicalize(path).ok();
        let folder = full(program.parent()?)?;
        (Some(folder) == full(&home.app())).then(|| Self {
            home: home.clone(),
            feed,
        })
    }

    /// Downloads the latest version if it is newer than `current`.
    ///
    /// # Errors
    ///
    /// Returns an error if the latest release can't be read, downloaded or trusted.
    pub fn download(&self, current: Version) -> Result<Option<Package>, UpdateError> {
        let folder = self.home.app().join("download");
        remove_folder(&folder)?;
        fs::create_dir_all(&folder)?;
        let description = folder.join("latest.json");
        fetch(&self.feed.latest, &description)?;
        let release: Release = files::read_json(&description)?
            .ok_or_else(|| UpdateError::Download("the answer is empty".to_owned()))?;
        let version: Version = release.tag_name.trim_start_matches('v').parse()?;
        if version <= current {
            return Ok(None);
        }
        let name = format!("ettin-{version}-setup.exe");
        let unusable = |what: &str| UpdateError::Release(format!("{name} {what}"));
        let asset = release.assets.iter().find(|asset| asset.name == name);
        let asset = asset.ok_or_else(|| unusable("is missing"))?;
        if !asset.browser_download_url.starts_with(&self.feed.packages) {
            return Err(unusable("comes from another place"));
        }
        let digest = asset.digest.as_deref();
        let expected = digest.and_then(|digest| digest.strip_prefix("sha256:"));
        let expected = expected.ok_or_else(|| unusable("has no checksum"))?;
        let installer = folder.join(&name);
        fetch(&asset.browser_download_url, &installer)?;
        let actual = files::hex(&Sha256::digest(fs::read(&installer)?));
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(unusable("doesn't match its checksum"));
        }
        let programs = folder.join("programs");
        fs::create_dir_all(&programs)?;
        // The installer never reports success here, since it installs nothing. The files count.
        quiet(&installer)
            .args(["/VERYSILENT", "/SUPPRESSMSGBOXES"])
            .arg(format!("/UNPACK={}", programs.display()))
            .status()?;
        if !PROGRAMS.iter().all(|name| programs.join(name).is_file()) {
            return Err(unusable("doesn't contain the programs"));
        }
        let said = run(quiet(&programs.join(PROGRAMS[0])).arg("--version"))?;
        if said.trim() != format!("ettin {version}") {
            return Err(unusable("contains another version"));
        }
        Ok(Some(Package {
            version,
            folder: programs,
        }))
    }

    /// Replaces the programs with those of `package`, and puts the old ones back if they don't work.
    ///
    /// The scheduler has to be ending or gone. The old programs and a copy of the database stay in the
    /// folder `previous`.
    ///
    /// # Errors
    ///
    /// Returns an error if anything is still working or the new version isn't usable. The old version
    /// is in place then.
    pub fn install(&self, package: &Package) -> Result<(), UpdateError> {
        // While this file is locked, neither a scheduler nor another update can start.
        let lock = lock(&self.home)?;
        let database = self.home.database();
        let store = match database.exists() {
            true => Some(Store::open_read_only(&database)?),
            false => None,
        };
        // A worker outlives its scheduler and still needs its version of the programs.
        if let Some(store) = &store
            && store.load()?.open_attempts().next().is_some()
        {
            return Err(UpdateError::Busy);
        }
        let previous = self.previous();
        remove_folder(&previous)?;
        fs::create_dir_all(&previous)?;
        if let Some(store) = store {
            store.back_up(&previous.join("ettin.db"))?;
        }
        let result = self.replace(&package.folder);
        drop(lock);
        // Opening everything also upgrades the database, but starts no work.
        let checked = result.and_then(|()| {
            let program = self.home.app().join(PROGRAMS[0]);
            run(quiet(&program)
                .arg("--home")
                .arg(self.home.path())
                .arg("verify"))
            .map(drop)
        });
        if let Err(error) = checked {
            self.restore()?;
            return Err(UpdateError::Broken(error.to_string()));
        }
        Ok(())
    }

    /// Opens the dashboard of the installed `version` and waits until it works.
    ///
    /// With `hidden` it only shows up next to the clock.
    ///
    /// # Errors
    ///
    /// Returns an error if it doesn't. The old version is in place then.
    pub fn open_dashboard(&self, version: Version, hidden: bool) -> Result<(), UpdateError> {
        // The new window looks for updates too, which empties the folder of the downloads.
        let sign = self.home.app().join("opened");
        match fs::remove_file(&sign) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        let mut window = Command::new(self.home.app().join(PROGRAMS[1]))
            .arg("--home")
            .arg(self.home.path())
            .arg("--opened")
            .arg(&sign)
            .args(hidden.then_some("--background"))
            .spawn()?;
        let started = Instant::now();
        while started.elapsed() < PATIENCE {
            if sign.exists() {
                self.register(version);
                return Ok(());
            }
            if window.try_wait()?.is_some() {
                break;
            }
            thread::sleep(POLL_INTERVAL);
        }
        // It may have opened in the last moment, but nobody can tell, so it has to go.
        let _ = window.kill();
        let _ = window.wait();
        self.restore()?;
        Err(UpdateError::Broken("its window did not open".to_owned()))
    }

    /// Shows `version` in the list of installed apps, if the installer put this installation there.
    fn register(&self, version: Version) {
        let query = run(system("reg.exe").args(["query", APPS_KEY, "/v", "InstallLocation"]));
        let folder = self.home.app().display().to_string().to_lowercase();
        // Another installation, such as one for a test, must not change the entry.
        if !query.is_ok_and(|text| text.to_lowercase().contains(&folder)) {
            return;
        }
        let text = version.to_string();
        let change = ["add", APPS_KEY, "/f", "/v", "DisplayVersion", "/d", &text];
        if let Err(error) = run(system("reg.exe").args(change)) {
            tracing::warn!(%error, "Could not change the version in the list of installed apps.");
        }
    }

    /// Returns the folder with the version before the last update.
    fn previous(&self) -> PathBuf {
        self.home.app().join("previous")
    }

    /// Moves the programs in `folder` into place and the old ones to the folder `previous`.
    fn replace(&self, folder: &Path) -> Result<(), UpdateError> {
        for name in PROGRAMS {
            let current = self.home.app().join(name);
            // Windows lets a running program be renamed, but not overwritten.
            fs::rename(&current, self.previous().join(name))?;
            fs::rename(folder.join(name), current)?;
        }
        Ok(())
    }

    /// Puts the programs and the database of the folder `previous` back.
    fn restore(&self) -> Result<(), UpdateError> {
        let _lock = lock(&self.home)?;
        let download = self.home.app().join("download");
        fs::create_dir_all(&download)?;
        for name in PROGRAMS {
            let (old, current) = (self.previous().join(name), self.home.app().join(name));
            if !old.exists() {
                continue;
            }
            if current.exists() {
                fs::rename(&current, download.join(name))?;
            }
            fs::rename(old, current)?;
        }
        let copy = self.previous().join("ettin.db");
        if copy.exists() {
            let database = self.home.database();
            // Leftovers of the journal belong to the replaced file and would damage the copy.
            for ending in ["-wal", "-shm"] {
                let mut path = database.clone().into_os_string();
                path.push(ending);
                match fs::remove_file(path) {
                    Err(error) if error.kind() != io::ErrorKind::NotFound => {
                        return Err(error.into());
                    }
                    _ => {}
                }
            }
            fs::copy(copy, database)?;
        }
        Ok(())
    }
}

/// Ends the scheduler of `home` unless an agent is running.
///
/// # Errors
///
/// Returns an error if an attempt is open or the scheduler doesn't end in time.
pub fn make_way(home: &Home) -> Result<(), UpdateError> {
    let busy = || -> Result<bool, UpdateError> {
        if !home.database().exists() {
            return Ok(false);
        }
        let state = Store::open_read_only(&home.database())?.load()?;
        Ok(state.open_attempts().next().is_some())
    };
    if busy()? {
        return Err(UpdateError::Busy);
    }
    if !home.path().exists() {
        return Ok(());
    }
    ipc::call(home, &Request::Drain)?;
    let _lock = lock(home)?;
    // An attempt may have started right before the scheduler got the request.
    if busy()? {
        Err(UpdateError::Busy)
    } else {
        Ok(())
    }
}

/// Undoes what the installed programs of `home` changed outside of it, for the uninstaller.
///
/// # Errors
///
/// Returns an error if something can't be removed.
pub fn retire(home: &Home) -> Result<(), UpdateError> {
    if let Some(desktop) = Desktop::find(&home.app()) {
        desktop.start_with_windows(false)?;
        desktop.withdraw()?;
    }
    Ok(())
}

/// Waits until no scheduler of `home` is left and keeps new ones from starting.
fn lock(home: &Home) -> Result<File, UpdateError> {
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.lock())?;
    let started = Instant::now();
    while started.elapsed() < PATIENCE {
        if file.try_lock().is_ok() {
            return Ok(file);
        }
        thread::sleep(POLL_INTERVAL);
    }
    Err(UpdateError::Busy)
}

/// Removes `folder` with everything in it, if it exists.
fn remove_folder(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Returns a command for `program` that opens no window.
fn quiet(program: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .stdin(Stdio::null())
        .creation_flags(process::CREATE_NO_WINDOW);
    command
}

/// Returns a command for a program that is part of Windows.
///
/// The full path keeps programs of the same name in other folders out.
fn system(name: &str) -> Command {
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    quiet(&Path::new(&windows).join("System32").join(name))
}

/// Downloads `address` to `target`.
fn fetch(address: &str, target: &Path) -> Result<(), UpdateError> {
    let options = [
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto-redir",
        "=https",
        "--connect-timeout",
        "15",
        "--max-time",
        "300",
        "--user-agent",
        "ettin",
        "--output",
    ];
    let mut curl = system("curl.exe");
    curl.args(options).arg(target).arg(address);
    match run(&mut curl) {
        Ok(_) => Ok(()),
        Err(UpdateError::Broken(detail)) => Err(UpdateError::Download(detail)),
        Err(error) => Err(error),
    }
}

/// Runs `command` to its end and returns its output, or what it complained about.
fn run(command: &mut Command) -> Result<String, UpdateError> {
    let output = command.output()?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let complaint = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    Err(UpdateError::Broken(if complaint.is_empty() {
        output.status.to_string()
    } else {
        complaint
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that versions compare by number and that anything unusual is refused.
    #[test]
    fn versions_compare_by_number() {
        let version = |text: &str| text.parse::<Version>();
        assert!(version("0.10.0").unwrap() > version("0.9.12").unwrap());
        assert_eq!(version("1.2.3").unwrap().to_string(), "1.2.3");
        for bad in ["", "1.2", "1.2.3.4", "1.2.3-beta", "1.2.x"] {
            assert!(version(bad).is_err(), "{bad}");
        }
    }
}
