mod app;
mod config;
mod serial;
mod ssh;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1360.0, 820.0])
            .with_min_inner_size([1000.0, 640.0])
            .with_title("SSCOM-RS 串口 / SSH / 文件传输"),
        ..Default::default()
    };
    eframe::run_native(
        "SSCOM-RS",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
