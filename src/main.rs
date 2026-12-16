// No console window behind the app in Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod command;
mod download;
mod info;
mod settings;
mod thumbs;
mod tools;
mod updater;
mod util;

use eframe::egui;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Grabber")
            .with_app_id("grabber")
            .with_inner_size([920.0, 800.0])
            .with_min_inner_size([560.0, 480.0])
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../packaging/icons/256x256.png")).expect("the icon is a PNG")),
        ..Default::default()
    };
    eframe::run_native("Grabber", options, Box::new(|cc| Ok(Box::new(app::GrabberApp::new(cc)))))
}
