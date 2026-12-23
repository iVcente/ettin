//! The dashboard program. It has no console, so it is separate from the `ettin` command.

#![windows_subsystem = "windows"]

use clap::Parser;
use ettin::clock::Clock;
use ettin::config::Home;
use ettin::dashboard::Dashboard;
use std::error::Error;
use std::path::PathBuf;

/// Show the runs of ettin and approve new ones.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// The folder with settings and data. Defaults to ettin in the local application data.
    #[arg(long, env = "ETTIN_HOME")]
    home: Option<PathBuf>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let usual = || Home::usual().ok_or("LOCALAPPDATA is not set, use --home");
    let home = Cli::parse().home.map(Home::new).map_or_else(usual, Ok)?;
    let program = std::env::current_exe()?.with_file_name("ettin.exe");
    let viewport = egui::ViewportBuilder::default()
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
            Ok(Box::new(Dashboard::new(
                &creation.egui_ctx,
                home,
                program,
                Clock::System,
            )))
        }),
    )?;
    Ok(())
}
