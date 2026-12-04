//! Graphical configurator for CH57x macro keyboards.
//!
//! Runs on Linux, Windows (and macOS). Uses the same parser, config format
//! and USB code as the `ch57x-keyboard-tool` command-line utility.

// Don't open a console window next to the GUI on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod doc;
mod tester;

use std::path::PathBuf;

use eframe::egui;

fn main() -> eframe::Result<()> {
    env_logger::init();

    // Optional: path to a YAML mapping to open on start.
    let initial = std::env::args_os().nth(1).map(PathBuf::from);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("CH57x Keyboard Configurator")
            .with_app_id("ch57x-keyboard-gui")
            .with_inner_size([1180.0, 740.0])
            .with_min_inner_size([860.0, 520.0]),
        ..Default::default()
    };

    eframe::run_native(
        "CH57x Keyboard Configurator",
        options,
        Box::new(move |cc| Ok(Box::new(app::App::new(cc, initial)))),
    )
}
