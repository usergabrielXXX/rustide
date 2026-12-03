mod app;
mod dap;
mod editor;
mod fs;
mod highlight;
mod lsp;
mod persist;
mod plugin;
mod process;
mod terminal;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default().with_inner_size([1280.0, 720.0]),
        ..Default::default()
    };

    eframe::run_native(
        "RustIDE",
        options,
        Box::new(|_cc| Ok(Box::new(app::RustIdeApp::default()))),
    )
}
