//! The dashboard program. It has no console, so it is separate from the `ettin` command.

#![windows_subsystem = "windows"]

use clap::Parser;
use ettin::clock::Clock;
use ettin::config::Home;
use ettin::dashboard::{Caller, Dashboard, Programs, WindowCall};
use ettin::desktop::Desktop;
use ettin::process::{self, Bell};
use ettin::update::{Feed, Installation};
use ettin::{adapter, ipc, scheduler};
use std::error::Error;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// Show the runs of ettin and approve new ones.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    /// The folder with settings and data. Defaults to ettin in the local application data.
    #[arg(long, env = "ETTIN_HOME")]
    home: Option<PathBuf>,
    /// Start the scheduler without a window. Windows uses this when a person signs in.
    #[arg(long)]
    background: bool,
    /// A file to create once the window works. An update waits for it.
    #[arg(long, hide = true)]
    opened: Option<PathBuf>,
}

/// The icon of the window, its button in the taskbar and the tray.
const ICON: &[u8] = include_bytes!("../../assets/icon.png");

/// The width and height of the icon next to the clock.
const TRAY_SIZE: u32 = 32;

/// The dashboard together with its icon next to the clock.
struct Program {
    /// The window.
    dashboard: Dashboard,
    /// The picture for the tray.
    picture: Icon,
    /// The icon in the tray, while there is one.
    tray: Option<TrayIcon>,
    /// Whether the tray refused the icon, so that this isn't tried again all the time.
    refused: bool,
}

impl eframe::App for Program {
    fn logic(&mut self, context: &egui::Context, _frame: &mut eframe::Frame) {
        self.dashboard.update(context);
        let wanted = self.dashboard.wants_tray();
        if !wanted {
            self.tray = None;
        } else if self.tray.is_none() && !self.refused {
            self.tray = add_to_tray(&self.picture, &self.dashboard.caller()).ok();
            self.refused = self.tray.is_none();
            if self.refused {
                // Without an icon nobody could bring the window back.
                self.dashboard.caller().call(WindowCall::Show);
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.dashboard.show(ui);
    }
}

/// Puts the icon with its menu next to the clock.
fn add_to_tray(picture: &Icon, caller: &Caller) -> Result<TrayIcon, Box<dyn Error>> {
    let (open, quit, end) = (
        MenuItem::new("Open ettin", true, None),
        MenuItem::new("Quit (agents keep working)", true, None),
        MenuItem::new("Quit and stop all agents", true, None),
    );
    let menu = Menu::with_items(&[&open, &quit, &end])?;
    let (quit, end) = (quit.id().clone(), end.id().clone());
    let menu_caller = caller.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        menu_caller.call(if event.id == quit {
            WindowCall::Quit
        } else if event.id == end {
            WindowCall::StopAndQuit
        } else {
            WindowCall::Show
        });
    })));
    let caller = caller.clone();
    TrayIconEvent::set_event_handler(Some(move |event| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            caller.call(WindowCall::Show);
        }
    }));
    let tray = TrayIconBuilder::new()
        .with_tooltip("ettin")
        .with_icon(picture.clone())
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false);
    Ok(tray.build()?)
}

/// Returns the picture for the tray, made from the pixels of the large `icon`.
fn tray_picture(icon: &egui::IconData) -> Result<Icon, Box<dyn Error>> {
    let mut pixels = Vec::new();
    for y in 0..TRAY_SIZE {
        for x in 0..TRAY_SIZE {
            pixels.extend(average(icon, x, y));
        }
    }
    Ok(Icon::from_rgba(pixels, TRAY_SIZE, TRAY_SIZE)?)
}

/// Returns the average color of the part of `icon` that becomes the pixel at `x` and `y`.
fn average(icon: &egui::IconData, x: u32, y: u32) -> [u8; 4] {
    let range = |index: u32, size: u32| {
        let start = index * size / TRAY_SIZE;
        start..((index + 1) * size / TRAY_SIZE).max(start + 1)
    };
    let mut sums = [0_u32; 4];
    let mut count = 0;
    for row in range(y, icon.height) {
        for column in range(x, icon.width) {
            let start = ((row * icon.width + column) * 4) as usize;
            let pixel = &icon.rgba[start..start + 4];
            let alpha = u32::from(pixel[3]);
            for (sum, value) in sums.iter_mut().zip(&pixel[..3]) {
                // Transparent pixels have a color too, which must not shine through.
                *sum += u32::from(*value) * alpha;
            }
            sums[3] += alpha;
            count += 1;
        }
    }
    let alpha = sums[3].max(1);
    [
        sums[0] / alpha,
        sums[1] / alpha,
        sums[2] / alpha,
        sums[3] / count,
    ]
    .map(|value| u8::try_from(value).unwrap_or(u8::MAX))
}

fn main() -> Result<(), Box<dyn Error>> {
    let usual = || Home::usual().ok_or("LOCALAPPDATA is not set, use --home");
    let cli = Cli::parse();
    let home = cli.home.map(Home::new).map_or_else(usual, Ok)?;
    let program = std::env::current_exe()?.with_file_name("ettin.exe");
    // During an update the old version starts the scheduler, once it knows that this one works.
    let updating = cli.opened.is_some();
    if cli.background && !updating {
        let started = if home.settings_file().exists() {
            scheduler::start_background(&home, &program).map(|_| ())
        } else {
            Ok(())
        };
        if !home.preferences()?.keep_in_tray {
            return Ok(started?);
        }
        // The window shows that the scheduler is off, so a problem doesn't have to end this.
    }
    std::fs::create_dir_all(home.path())?;
    let (bell, known) = Bell::new(&ipc::name(&home, "dashboard")?)?;
    if known && !updating {
        if !cli.background {
            bell.ring()?;
        }
        return Ok(());
    }
    // Projects are started and stopped one by one, so the scheduler itself is always on. The window
    // says so if that didn't work.
    if !updating && home.settings_file().exists() {
        let _ = scheduler::start_background(&home, &program);
    }
    let installation = Installation::find(&home, &program, Feed::default());
    // The installer waits until every installed dashboard is closed. Others don't concern it.
    let _sign = installation
        .is_some()
        .then(|| process::put_up_sign("ettin-dashboard"))
        .transpose()?;
    let desktop = installation
        .is_some()
        .then(|| Desktop::find(&home.app()))
        .flatten();
    let programs = Programs {
        ettin: program,
        installation,
        desktop,
        search: adapter::find_program,
    };
    let icon = eframe::icon_data::from_png_bytes(ICON)?;
    let picture = tray_picture(&icon)?;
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
        Box::new(move |creation| {
            let context = &creation.egui_ctx;
            let mut dashboard = Dashboard::new(context, home, programs, Clock::System);
            if cli.background {
                dashboard.hide(context);
            }
            let caller = dashboard.caller();
            thread::spawn(move || {
                while bell.wait() {
                    caller.call(WindowCall::Show);
                }
            });
            if let Some(sign) = cli.opened {
                std::fs::write(sign, "")?;
            }
            Ok(Box::new(Program {
                dashboard,
                picture,
                tray: None,
                refused: false,
            }))
        }),
    )?;
    Ok(())
}
