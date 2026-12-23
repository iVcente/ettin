//! Updates of an installation from a folder that stands in for GitHub.
//!
//! The simulated agent plays the new version, since it can claim any version number.

mod common;

use common::{Fixture, PATIENCE, handoff, submit, task, wait_for};
use eframe::egui;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use ettin::dashboard::{Dashboard, Programs};
use ettin::files;
use ettin::ipc;
use ettin::store::Store;
use ettin::update::{Feed, Installation, UpdateError, Version};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

/// An installation of this version and a feed with a newer one.
struct Setup {
    /// The home folder with one submitted run.
    fixture: Fixture,
    /// The folder with the release.
    release: PathBuf,
    /// The installation.
    installation: Installation,
}

/// Returns the `file:` address of `path`.
fn address(path: &Path) -> String {
    format!("file:///{}", path.display().to_string().replace('\\', "/"))
}

impl Setup {
    /// Installs this version and publishes version 99.0.0.
    fn new() -> Self {
        let fixture = Fixture::new();
        let mut scheduler = fixture.open();
        submit(
            &mut scheduler,
            &handoff("night", "alpha", &task("a", "claude", "", "")),
        );
        drop(scheduler);
        let app = fixture.home.app();
        fs::create_dir_all(&app).unwrap();
        fs::copy(env!("CARGO_BIN_EXE_ettin"), app.join("ettin.exe")).unwrap();
        fs::write(app.join("ettin-ui.exe"), "the old window").unwrap();

        let release = fixture.path("alpha", "release");
        fs::create_dir_all(&release).unwrap();
        for name in ["ettin.exe", "ettin-ui.exe"] {
            fs::copy(env!("CARGO_BIN_EXE_ettin-fake-agent"), release.join(name)).unwrap();
        }
        let packed = Command::new("C:\\Windows\\System32\\tar.exe")
            .args([
                "-a",
                "-cf",
                "ettin-99.0.0-win-x64.zip",
                "ettin.exe",
                "ettin-ui.exe",
            ])
            .current_dir(&release)
            .status()
            .unwrap();
        assert!(packed.success());
        let feed = Feed {
            latest: address(&release.join("latest.json")),
            packages: address(&release),
        };
        let program = app.join("ettin.exe");
        let installation = Installation::find(&fixture.home, &program, feed).unwrap();
        let setup = Self {
            fixture,
            release,
            installation,
        };
        let digest = files::hex(&Sha256::digest(fs::read(setup.package()).unwrap()));
        setup.publish("v99.0.0", &format!("sha256:{digest}"), &setup.release);
        setup
    }

    /// Returns the file with the new version.
    fn package(&self) -> PathBuf {
        self.release.join("ettin-99.0.0-win-x64.zip")
    }

    /// Describes the latest release the way GitHub does.
    fn publish(&self, tag: &str, digest: &str, folder: &Path) {
        let asset = json!({
            "name": "ettin-99.0.0-win-x64.zip",
            "browser_download_url": address(&folder.join("ettin-99.0.0-win-x64.zip")),
            "digest": digest,
        });
        let latest = json!({"tag_name": tag, "assets": [asset]});
        files::write_json(&self.release.join("latest.json"), &latest).unwrap();
    }

    /// Returns whether the old programs and the old database are in place.
    fn is_untouched(&self) -> bool {
        let app = self.fixture.home.app();
        let runs = Store::open(&self.fixture.home.database()).and_then(|store| store.load());
        fs::read(app.join("ettin-ui.exe")).unwrap() == b"the old window"
            && fs::read(app.join("ettin.exe")).unwrap()
                == fs::read(env!("CARGO_BIN_EXE_ettin")).unwrap()
            && runs.unwrap().runs.contains_key("night")
    }
}

/// Checks a whole update, and that it keeps the old version and a copy of the database.
#[test]
fn new_versions_are_installed() {
    let setup = Setup::new();
    let home = &setup.fixture.home;
    let package = setup
        .installation
        .download(Version::own())
        .unwrap()
        .unwrap();
    assert_eq!(package.version.to_string(), "99.0.0");
    assert!(setup.is_untouched());
    setup.installation.install(&package).unwrap();
    setup.installation.open_dashboard(package.version).unwrap();
    let new = fs::read(env!("CARGO_BIN_EXE_ettin-fake-agent")).unwrap();
    for name in ["ettin.exe", "ettin-ui.exe"] {
        assert_eq!(fs::read(home.app().join(name)).unwrap(), new);
    }
    let previous = home.app().join("previous");
    assert_eq!(
        fs::read(previous.join("ettin-ui.exe")).unwrap(),
        b"the old window"
    );
    for database in [previous.join("ettin.db"), home.database()] {
        let state = Store::open(&database).unwrap().load().unwrap();
        assert!(state.runs.contains_key("night"));
    }
    assert!(
        setup
            .installation
            .download(package.version)
            .unwrap()
            .is_none()
    );
}

/// Checks that nothing is downloaded that isn't newer, complete and from the right place.
#[test]
fn doubtful_releases_are_refused() {
    let setup = Setup::new();
    let digest = files::hex(&Sha256::digest(fs::read(setup.package()).unwrap()));
    let good = format!("sha256:{digest}");
    let attempt = || setup.installation.download(Version::own());
    setup.publish("v0.0.1", &good, &setup.release);
    assert!(attempt().unwrap().is_none());
    let elsewhere = setup.fixture.path("beta", "code");
    for (tag, digest, folder) in [
        ("v99.0.0", "sha256:00", &setup.release),
        ("v99.0.0", "md5:00", &setup.release),
        ("v99.0.0", good.as_str(), &elsewhere),
        ("v99.0.1", good.as_str(), &setup.release),
        ("nightly", good.as_str(), &setup.release),
    ] {
        setup.publish(tag, digest, folder);
        assert!(
            matches!(attempt(), Err(UpdateError::Release(_))),
            "{tag} {digest}"
        );
    }
    fs::remove_file(setup.release.join("latest.json")).unwrap();
    assert!(matches!(attempt(), Err(UpdateError::Download(_))));
    assert!(setup.is_untouched());
}

/// Checks that a version that doesn't start gives way to the old one, with its database.
#[test]
fn broken_versions_are_undone() {
    for problem in ["broken-program", "broken-window"] {
        let setup = Setup::new();
        let sign = setup.fixture.home.path().join(problem);
        fs::write(&sign, "").unwrap();
        let package = setup
            .installation
            .download(Version::own())
            .unwrap()
            .unwrap();
        let result = setup
            .installation
            .install(&package)
            .and_then(|()| setup.installation.open_dashboard(package.version));
        assert!(matches!(result, Err(UpdateError::Broken(_))), "{result:?}");
        assert!(setup.is_untouched(), "{problem}");
    }
}

/// Checks that a worker without a scheduler keeps its version, and that compiled programs stay.
#[test]
fn work_and_other_programs_are_left_alone() {
    let setup = Setup::new();
    let fixture = &setup.fixture;
    let gate = fixture.path("alpha", "gate");
    let script = format!("[[attempt]]\nwait_for = '{}'", gate.display());
    let mut scheduler = fixture.open();
    fixture.start(&mut scheduler, "busy", &task("a", "claude", "", &script));
    scheduler.tick().unwrap();
    wait_for(|| ettin::host::stream_file(&fixture.attempt("busy/a/1")).exists());
    drop(scheduler);
    let package = setup
        .installation
        .download(Version::own())
        .unwrap()
        .unwrap();
    let result = setup.installation.install(&package);
    assert!(matches!(result, Err(UpdateError::Busy)), "{result:?}");
    assert!(setup.is_untouched());
    fs::write(gate, "").unwrap();
    fixture.settle(&mut fixture.open());

    let compiled = Path::new(env!("CARGO_BIN_EXE_ettin"));
    assert!(Installation::find(&fixture.home, compiled, Feed::default()).is_none());
}

/// Checks that the dashboard finds a new version by itself and waits for the running agent.
#[test]
fn dashboard_updates_between_attempts() {
    let setup = Setup::new();
    let fixture = &setup.fixture;
    let gate = fixture.path("alpha", "gate");
    let script = format!("[[attempt]]\nwait_for = '{}'", gate.display());
    let mut scheduler = fixture.open();
    fixture.start(&mut scheduler, "busy", &task("a", "claude", "", &script));
    let calls = ipc::listen(&fixture.home, std::env::current_exe().unwrap()).unwrap();
    let server = thread::spawn(move || scheduler.run(&calls).unwrap());
    wait_for(|| ettin::host::stream_file(&fixture.attempt("busy/a/1")).exists());

    let (home, clock) = (fixture.home.clone(), fixture.clock.clone());
    let programs = Programs {
        ettin: home.app().join("ettin.exe"),
        installation: Some(setup.installation.clone()),
        search: |_| None,
    };
    let builder = Harness::builder()
        .with_size(egui::vec2(1280.0, 760.0))
        .wgpu();
    let mut window = builder
        .build_eframe(move |creation| Dashboard::new(&creation.egui_ctx, home, programs, clock));
    let mut wait_for_text = |text: &str| {
        let started = Instant::now();
        while window.query_all_by_label_contains(text).next().is_none() {
            assert!(started.elapsed() < PATIENCE, "'{text}' never appeared");
            thread::sleep(Duration::from_millis(20));
            window.step();
        }
    };
    wait_for_text("Version 99.0.0 is ready");
    wait_for_text("working on busy/a/1");
    // A few rounds of the background thread, in which it must not touch anything.
    thread::sleep(Duration::from_secs(2));
    assert!(setup.is_untouched());
    fs::write(gate, "").unwrap();
    wait_for_text("Version 99.0.0 is installed");
    server.join().unwrap();
    let state = Store::open(&fixture.home.database())
        .unwrap()
        .load()
        .unwrap();
    assert_eq!(
        state.runs["busy"].task("a").unwrap().status,
        ettin::model::TaskStatus::Done
    );
}

/// Checks that the installer can end an idle scheduler, but not one with a running agent.
#[test]
fn installers_wait_for_agents() {
    let fixture = Fixture::new();
    ettin::update::make_way(&fixture.home).unwrap();
    let gate = fixture.path("alpha", "gate");
    let script = format!("[[attempt]]\nwait_for = '{}'", gate.display());
    let mut scheduler = fixture.open();
    fixture.start(&mut scheduler, "busy", &task("a", "claude", "", &script));
    let calls = ipc::listen(&fixture.home, std::env::current_exe().unwrap()).unwrap();
    let server = thread::spawn(move || scheduler.run(&calls).unwrap());
    wait_for(|| ettin::host::stream_file(&fixture.attempt("busy/a/1")).exists());
    let result = ettin::update::make_way(&fixture.home);
    assert!(matches!(result, Err(UpdateError::Busy)), "{result:?}");
    fs::write(gate, "").unwrap();
    wait_for(|| ettin::update::make_way(&fixture.home).is_ok());
    server.join().unwrap();
}
