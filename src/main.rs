#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod calibrate;
mod config;
mod engine;
mod gate;
mod keys;
mod voice;

use eframe::egui;

/// 실제로 F24를 누르는 테스트끼리 겹치지 않게 한다.
#[cfg(test)]
static F24_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn main() -> eframe::Result {
    keys::prepare_process();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([460.0, 745.0])
            .with_min_inner_size([420.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Don't Push to Talk",
        options,
        Box::new(|cc| {
            Ok(Box::new(app::App::new(
                &cc.egui_ctx,
                config::default_path(),
            )))
        }),
    )
}
