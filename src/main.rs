mod app;
mod config;
mod serial;
mod ssh;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1120.0, 740.0])
            .with_min_inner_size([860.0, 560.0])
            .with_title("SSCOM-RS 串口助手 v0.3.0"),
        ..Default::default()
    };
    eframe::run_native(
        "sscom-rs",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
