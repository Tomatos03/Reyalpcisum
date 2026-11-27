//! Reyalpcisum 入口：Linux 桌面、GPUI 自绘、无 WebView。
//!
//! ```sh
//! cargo run            # 开发构建
//! cargo run --release  # 低内存发布构建
//! ```
//!
//! 当前为第 1 步：只有一个带主题色的窗口。

mod app;
mod library;
mod service;

use app::AppView;
use gpui::{px, size, AppContext as _, Bounds, WindowBounds, WindowOptions};

/// Wayland app_id / X11 桌面条目匹配用。
const APP_ID: &str = "reyalpcisum";

fn main() {
    // 注册全部图标资源，避免默认子集缺图标时静默画空白。
    gpui::application()
        .with_assets(gpui::assets::AllAssets)
        .run(|cx| {
            // 必须先 init，再创建任何 gpui-kit 组件 / 窗口。
            gpui::init(cx);
            cx.set_app_identity(APP_ID, "Reyalpcisum");

            let bounds = Bounds::centered(None, size(px(960.0), px(640.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(640.0), px(420.0))),
                app_id: Some(APP_ID.to_string()),
                ..Default::default()
            };

            // open_window 会挂上 Root：弹窗、通知、tooltip 后续可直接用。
            gpui::open_window(options, cx, |_window, cx| cx.new(|_| AppView))
                .expect("打开主窗口失败");
        });
}
