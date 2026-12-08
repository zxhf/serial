mod app;
mod config;
mod serial;
mod ssh;

fn main() -> eframe::Result<()> {
    let runtime = tokio::runtime::Runtime::new().expect("创建 tokio 运行时失败");
    let _guard = runtime.enter();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1360.0, 820.0])
            .with_min_inner_size([1000.0, 640.0])
            .with_title("SSCOM-RS"),
        ..Default::default()
    };

    eframe::run_native(
        "SSCOM-RS",
        options,
        Box::new(|cc| Ok(Box::new(app::App::new(cc)))),
    )
}
