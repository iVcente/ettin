//! The dashboard program. It has no console, so it is separate from the `ettin` command.

#![windows_subsystem = "windows"]

use clap::Parser;
use ettin::adapter;
use ettin::clock::Clock;
use ettin::config::Home;
use ettin::dashboard::{Dashboard, Programs};
use ettin::process;
use ettin::update::{Feed, Installation};
use std::error::Error;
use std::path::PathBuf;

/// Show the runs of ettin and approve new ones.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// The folder with settings and data. Defaults to ettin in the local application data.
    #[arg(long, env = "ETTIN_HOME")]
    home: Option<PathBuf>,
    /// A file to create once the window works. An update waits for it.
    #[arg(long, hide = true)]
    opened: Option<PathBuf>,
}

/// The icon of the window and its button in the taskbar.
const ICON: &[u8] = include_bytes!("../../assets/icon.png");

fn main() -> Result<(), Box<dyn Error>> {
    let usual = || Home::usual().ok_or("LOCALAPPDATA is not set, use --home");
    let cli = Cli::parse();
    let home = cli.home.map(Home::new).map_or_else(usual, Ok)?;
    let program = std::env::current_exe()?.with_file_name("ettin.exe");
    let installation = Installation::find(&home, &program, Feed::default());
    // The installer waits until every installed dashboard is closed. Others don't concern it.
    let _sign = installation
        .is_some()
        .then(|| process::put_up_sign("ettin-dashboard"))
        .transpose()?;
    let programs = Programs {
        ettin: program,
        installation,
        search: adapter::find_program,
    };
    let icon = eframe::icon_data::from_png_bytes(ICON)?;
    let viewport = egui::ViewportBuilder::default()
        .with_icon(icon)
        .with_inner_size([1280.0, 760.0])
        .with_min_inner_size([900.0, 500.0]);
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "ettin",
        options,
        Box::new(|creation| {
            let dashboard = Dashboard::new(&creation.egui_ctx, home, programs, Clock::System);
            if let Some(sign) = cli.opened {
                std::fs::write(sign, "")?;
            }
            Ok(Box::new(dashboard))
        }),
    )?;
    Ok(())
}
