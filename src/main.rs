#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;

use anyhow::Result;
use sscom_rs::config;

fn main() -> Result<()> {
    let settings = config::load_settings();
    let options = eframe::NativeOptions {
        viewport: egui_viewport(),
        ..Default::default()
    };

    eframe::run_native(
        "SSCOM-RS 串口助手",
        options,
        Box::new(|creation_context| {
            configure_fonts(&creation_context.egui_ctx);
            Ok(Box::new(app::SerialApp::new(settings)))
        }),
    )
    .map_err(|error| anyhow::anyhow!("无法启动图形界面：{error}"))
}

fn egui_viewport() -> eframe::egui::ViewportBuilder {
    eframe::egui::ViewportBuilder::default()
        .with_inner_size([1180.0, 760.0])
        .with_min_inner_size([900.0, 600.0])
        .with_icon(load_window_icon())
}

fn load_window_icon() -> eframe::egui::IconData {
    // A small generated 32×32 icon: a simple serial connector motif.
    let size = 32_usize;
    let mut rgba = vec![0_u8; size * size * 4];
    for y in 0..size {
        for x in 0..size {
            let index = (y * size + x) * 4;
            let inside = (4..28).contains(&x) && (5..27).contains(&y);
            let pin_area = (10..22).contains(&x) && (20..27).contains(&y);
            if inside {
                rgba[index] = if pin_area { 23 } else { 32 };
                rgba[index + 1] = if pin_area { 201 } else { 132 };
                rgba[index + 2] = if pin_area { 155 } else { 90 };
                rgba[index + 3] = 255;
            }
        }
    }
    eframe::egui::IconData {
        rgba,
        width: size as u32,
        height: size as u32,
    }
}

fn configure_fonts(ctx: &eframe::egui::Context) {
    use eframe::egui::{FontData, FontDefinitions, FontFamily};

    let mut fonts = FontDefinitions::default();
    let candidates = [
        "/usr/share/fonts/opentype/noto-cjk-otf/NotoSansCJKsc-Regular.otf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\simhei.ttf",
    ];

    for path in candidates {
        if let Ok(data) = std::fs::read(path) {
            fonts
                .font_data
                .insert("system-cjk".to_owned(), FontData::from_owned(data).into());
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "system-cjk".to_owned());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .push("system-cjk".to_owned());
            break;
        }
    }

    ctx.set_fonts(fonts);
}
