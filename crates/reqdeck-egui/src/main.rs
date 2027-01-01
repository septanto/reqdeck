#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod cards;
mod code_editor;
mod completion_popup;
mod curl_import_dialog;
mod doc_tooltip;
mod editor;
mod editor_snippets;
mod explorer;
mod file_dialog;
mod finder;
mod fonts;
mod fonts_dialog;
mod highlight;
mod http_snippets;
mod icons;
mod import_dialog;
mod import_ui;
mod js_snippets;
mod pins;
mod postman_import_dialog;
mod request_nav;
mod response;
#[cfg(test)]
pub(crate) mod test_util;
mod theme;
mod toolbar;
mod variable_tooltip;

fn main() -> eframe::Result {
    let workspace = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("ReqDeck")
            .with_inner_size([1200.0, 800.0])
            .with_min_inner_size([720.0, 460.0]),
        ..Default::default()
    };
    eframe::run_native(
        "ReqDeck",
        options,
        Box::new(move |cc| {
            let mut app = app::ReqDeckApp::new(workspace);
            app.init_context(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}
