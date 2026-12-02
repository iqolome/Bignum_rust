#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! BIGNUM 的桌面外壳：eframe/egui 原生窗口。
//!
//! 与旧版 tao + wry 外壳的区别：不再加载任何 WebView、没有 HTML/CSS/JS，
//! 界面全部由 egui 立即模式绘制；计算内核（`engine.rs`）保持不变。

mod app;
mod engine;

use std::sync::Arc;

use eframe::egui;

use app::BignumApp;

/// 应用图标：编译期嵌入 `static/IonCalculator.png`（黑色计算器字形 + 透明背景）。
const ICON_PNG: &[u8] = include_bytes!("../static/IonCalculator.png");

fn main() -> eframe::Result {
    let icon = load_icon();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(app::WINDOW_TITLE)
            .with_inner_size([1280.0, 840.0])
            .with_min_inner_size([900.0, 620.0])
            // 标题栏 / 任务栏图标；统一用暖铜色重着色，深色任务栏上也能看清。
            .with_icon(Arc::new(icon.clone())),
        ..Default::default()
    };

    let result = eframe::run_native(
        app::WINDOW_TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(BignumApp::new(cc, icon)))),
    );

    if let Err(error) = &result {
        // GPU/驱动初始化失败时给用户一个可见的原因，而不是静默退出。
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("BIGNUM 启动失败")
            .set_description(format!(
                "无法创建图形界面：{error}\n\n请确认显卡驱动可用（需要 DirectX 12 或 Vulkan）。"
            ))
            .show();
    }
    result
}

/// 解码内置 PNG 图标，并把黑色字形重着色为应用主色。
///
/// 图标文件是黑色字形 + alpha 通道，直接放到深色界面上会“隐形”，
/// 因此按 alpha 通道重新着色；窗口图标与界面内的品牌图标共用这一份数据。
fn load_icon() -> egui::IconData {
    let mut icon = eframe::icon_data::from_png_bytes(ICON_PNG).expect("内置应用图标解码失败");
    tint_icon(&mut icon, app::ACCENT.to_array());
    icon
}

/// 把图标像素统一替换成 `rgb`，保留原 alpha。
fn tint_icon(icon: &mut egui::IconData, rgb: [u8; 4]) {
    for px in icon.rgba.as_chunks_mut::<4>().0 {
        if px[3] == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else {
            px[0] = rgb[0];
            px[1] = rgb[1];
            px[2] = rgb[2];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ICON_PNG, tint_icon};
    use eframe::egui;

    const TINT: [u8; 4] = [217, 119, 59, 255];

    #[test]
    fn bundled_icon_decodes_and_is_square() {
        let icon = eframe::icon_data::from_png_bytes(ICON_PNG).expect("内置图标应当可以解码");
        assert_eq!(icon.width, icon.height);
        assert!(icon.width >= 32, "图标边长过小：{}", icon.width);
        assert_eq!(
            icon.rgba.len(),
            icon.width as usize * icon.height as usize * 4
        );
        assert!(
            icon.rgba.as_chunks::<4>().0.iter().any(|px| px[3] > 0),
            "图标不应是全透明空白图"
        );
    }

    #[test]
    fn tinted_icon_keeps_alpha_and_changes_rgb() {
        let mut icon = egui::IconData {
            rgba: vec![0, 0, 0, 255, 0, 0, 0, 0, 1, 2, 3, 90],
            width: 3,
            height: 1,
        };
        tint_icon(&mut icon, TINT);
        assert_eq!(&icon.rgba[0..4], &[217, 119, 59, 255]);
        assert_eq!(&icon.rgba[4..8], &[0, 0, 0, 0]);
        assert_eq!(&icon.rgba[8..12], &[217, 119, 59, 90]);
    }
}
