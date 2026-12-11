#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(feature = "tracy")]
#[global_allocator]
static GLOBAL: tracy_client::ProfiledAllocator<std::alloc::System> =
    tracy_client::ProfiledAllocator::new(std::alloc::System, 100);

mod app;
mod cards;
mod editor;
mod explorer;
mod file_dialog;
mod finder;
mod fonts;
mod fonts_dialog;
mod highlight;
mod icons;
mod import_dialog;
mod pins;
mod response;
mod theme;
mod toolbar;
mod variable_tooltip;

fn main() -> eframe::Result {
    #[cfg(feature = "tracy")]
    {
        use tracing_subscriber::layer::SubscriberExt;
        tracing::subscriber::set_global_default(
            tracing_subscriber::registry().with(tracing_tracy::TracyLayer::default()),
        )
        .expect("setup tracy");
    }

    let workspace = std::env::args_os().nth(1).map(std::path::PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Posterman")
            .with_inner_size([1200.0, 800.0])
            .with_min_inner_size([720.0, 460.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Posterman",
        options,
        Box::new(move |cc| {
            let mut app = app::PostermanApp::new(workspace);
            app.init_context(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}
