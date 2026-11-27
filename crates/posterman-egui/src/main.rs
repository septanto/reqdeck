#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod editor;
mod explorer;
mod file_dialog;
mod finder;
mod highlight;
mod import_dialog;
mod response;

fn main() -> eframe::Result {
    let workspace = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Posterman")
            .with_inner_size([1100.0, 760.0])
            .with_min_inner_size([640.0, 400.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Posterman",
        options,
        Box::new(move |_cc| Ok(Box::new(app::PostermanApp::new(workspace)))),
    )
}
