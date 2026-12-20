// SPDX-License-Identifier: GPL-3.0-or-later
//! UpdateLab: a stand-in app for trying FerroSchem's updater (`crates/update`,
//! copied verbatim) with real installers on every platform.
//!
//! - `update-lab` opens a small window: Check, Update, Restart.
//! - `update-lab --update-now` does the whole update without a window and
//!   prints each step (for CI and remote shells).
//! - `update-lab --version`, `update-lab --where` (how this copy was installed).
//! - If `<config>/update-lab/e2e-marker` exists, a start without arguments
//!   writes this version into the file it names and quits: CI checks that the
//!   updated copy started again.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use eframe::egui;
use ferroschem_update::{
    CheckOutcome, InstallOutcome, Installation, Offer, Prepared, UpdateConfig, platform_name,
};
use semver::Version;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const ENDPOINT: &str =
    "https://github.com/lokesh31415/update-lab/releases/latest/download/latest.json";
/// The lab's own key; FerroSchem's release key is never used here.
const KEYS: &[&str] = &["RWTyo9isG5uDAYo2brl2AWosKPVGopuFLBBE5bniVR+JpUzGrddRv1Xq"];

fn config_dir() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config"))
    }?;
    Some(base.join("update-lab"))
}

fn config() -> UpdateConfig {
    let endpoint = std::env::var("UPDATE_LAB_URL").unwrap_or_else(|_| ENDPOINT.to_owned());
    UpdateConfig {
        endpoint,
        keys: KEYS.iter().map(|k| (*k).to_owned()).collect(),
        product: "update-lab".to_owned(),
        current: Version::parse(VERSION).unwrap_or_else(|_| Version::new(0, 0, 0)),
        platform: platform_name(),
        installation: Installation::detect_current(),
        user_agent: format!("UpdateLab/{VERSION}"),
    }
}

fn downloads_for(offer: &Offer) -> Result<PathBuf, String> {
    config_dir()
        .map(|d| d.join("updates").join(offer.version.to_string()))
        .ok_or_else(|| "no config folder".to_owned())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version") => {
            println!("{VERSION}");
            return ExitCode::SUCCESS;
        }
        Some("--where") => {
            println!("{:?} on {:?}", config().installation, platform_name());
            return ExitCode::SUCCESS;
        }
        Some("--update-now") => return update_now(),
        _ => {}
    }
    if let Some(dir) = config_dir() {
        let cfg = config();
        ferroschem_update::cleanup_leftovers(&cfg.installation, &dir.join("updates"), &cfg.current);
        if let Ok(target) = std::fs::read_to_string(dir.join("e2e-marker")) {
            let _ = std::fs::write(target.trim(), format!("{VERSION}\n"));
            return ExitCode::SUCCESS;
        }
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([520.0, 360.0]),
        ..Default::default()
    };
    match eframe::run_native(
        "UpdateLab",
        options,
        Box::new(|_| Ok(Box::new(LabApp::default()))),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("window: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Check, download, prepare and install, printing each step.
fn update_now() -> ExitCode {
    match run_update_now() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("update failed: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run_update_now() -> Result<(), String> {
    let cfg = config();
    println!("UpdateLab {VERSION}, {:?}", cfg.installation);
    let offer = match ferroschem_update::check(&cfg)? {
        CheckOutcome::UpToDate { latest } => {
            println!("up to date (latest {latest})");
            return Ok(());
        }
        CheckOutcome::Available(offer) => *offer,
    };
    println!("available: {}", offer.version);
    if let Some(reason) = &offer.manual_reason {
        return Err(format!("manual update: {reason}"));
    }
    let file = offer.file.clone().ok_or("no file for this copy")?;
    let cancel = AtomicBool::new(false);
    let last = Mutex::new(0_u64);
    let progress = |got: u64, total: u64| {
        let pct = got.saturating_mul(100).checked_div(total).unwrap_or(0);
        if let Ok(mut last) = last.lock()
            && pct >= *last + 20
        {
            *last = pct;
            println!("  {pct}%");
        }
    };
    let downloaded =
        ferroschem_update::download(&cfg, &file, &downloads_for(&offer)?, &progress, &cancel)?;
    println!("downloaded and verified: {}", downloaded.path.display());
    let prepared = ferroschem_update::prepare(&cfg.installation, &downloaded)?;
    println!("prepared: {prepared:?}");
    match ferroschem_update::install(&prepared, std::process::id())? {
        InstallOutcome::Restarting => println!("installed; restarting"),
        InstallOutcome::InstallerRunning => println!("installer runs after this process ends"),
        InstallOutcome::InstallerOpened { opened, command } => {
            println!("handed to the system installer (opened: {opened}); command: {command}");
        }
    }
    Ok(())
}

#[derive(Default)]
struct Shared {
    log: Vec<String>,
    offer: Option<Offer>,
    prepared: Option<Prepared>,
    busy: bool,
}

#[derive(Default)]
struct LabApp {
    shared: Arc<Mutex<Shared>>,
}

impl LabApp {
    fn log(shared: &Arc<Mutex<Shared>>, line: String) {
        if let Ok(mut s) = shared.lock() {
            s.log.push(line);
        }
    }

    fn spawn(&self, ctx: &egui::Context, work: impl FnOnce(&Arc<Mutex<Shared>>) + Send + 'static) {
        let shared = Arc::clone(&self.shared);
        let ctx = ctx.clone();
        if let Ok(mut s) = shared.lock() {
            s.busy = true;
        }
        std::thread::spawn(move || {
            work(&shared);
            if let Ok(mut s) = shared.lock() {
                s.busy = false;
            }
            ctx.request_repaint();
        });
    }
}

impl eframe::App for LabApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let (busy, has_offer, ready, log) = match self.shared.lock() {
            Ok(s) => (
                s.busy,
                s.offer
                    .as_ref()
                    .is_some_and(|o| o.file.is_some() && o.manual_reason.is_none()),
                s.prepared.is_some(),
                s.log.clone(),
            ),
            Err(_) => return,
        };
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading(format!("UpdateLab {VERSION}"));
            ui.label(format!("{:?}", config().installation));
            ui.horizontal(|ui| {
                if ui.add_enabled(!busy, egui::Button::new("Check")).clicked() {
                    self.spawn(ctx, |shared| match ferroschem_update::check(&config()) {
                        Ok(CheckOutcome::UpToDate { latest }) => {
                            Self::log(shared, format!("Up to date (latest {latest})"));
                        }
                        Ok(CheckOutcome::Available(offer)) => {
                            Self::log(
                                shared,
                                format!(
                                    "{} is available. {}",
                                    offer.version,
                                    offer.manual_reason.clone().unwrap_or_default()
                                ),
                            );
                            if let Ok(mut s) = shared.lock() {
                                s.offer = Some(*offer);
                            }
                        }
                        Err(e) => Self::log(shared, format!("Check failed: {e}")),
                    });
                }
                if ui
                    .add_enabled(!busy && has_offer, egui::Button::new("Update"))
                    .clicked()
                {
                    let offer = self.shared.lock().ok().and_then(|s| s.offer.clone());
                    self.spawn(ctx, move |shared| {
                        let Some(offer) = offer else { return };
                        let cfg = config();
                        let result = offer
                            .file
                            .clone()
                            .ok_or_else(|| "no file".to_owned())
                            .and_then(|file| {
                                let cancel = AtomicBool::new(false);
                                ferroschem_update::download(
                                    &cfg,
                                    &file,
                                    &downloads_for(&offer)?,
                                    &|_, _| {},
                                    &cancel,
                                )
                            })
                            .and_then(|d| ferroschem_update::prepare(&cfg.installation, &d));
                        match result {
                            Ok(prepared) => {
                                Self::log(shared, "Ready: press Restart".to_owned());
                                if let Ok(mut s) = shared.lock() {
                                    s.prepared = Some(prepared);
                                }
                            }
                            Err(e) => Self::log(shared, format!("Update failed: {e}")),
                        }
                    });
                }
                if ui
                    .add_enabled(!busy && ready, egui::Button::new("Restart"))
                    .clicked()
                {
                    let prepared = self.shared.lock().ok().and_then(|s| s.prepared.clone());
                    if let Some(prepared) = prepared {
                        match ferroschem_update::install(&prepared, std::process::id()) {
                            Ok(InstallOutcome::InstallerOpened { opened, command }) => {
                                Self::log(
                                    &self.shared,
                                    format!("Opened installer: {opened}. Or run: {command}"),
                                );
                            }
                            Ok(_) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                            Err(e) => Self::log(&self.shared, format!("Install failed: {e}")),
                        }
                    }
                }
            });
            ui.separator();
            for line in &log {
                ui.label(line);
            }
        });
    }
}
