//! Reyalpcisum 入口：Linux 桌面、GPUI 自绘、无 WebView。
//!
//! ```sh
//! cargo run -p reyalpcisum-app             # 开发构建
//! cargo run -p reyalpcisum-app --release   # 低内存发布构建
//! ```
//!
//! 当前为第 6 步：视觉打磨把封面、主题色、歌词和克制动效接起来。

mod app;

use std::sync::Arc;

use app::AppView;
use gpui::{px, size, AppContext as _, Bounds, WindowBounds, WindowOptions};

/// Wayland app_id / X11 桌面条目匹配用。
const APP_ID: &str = "reyalpcisum";

fn main() {
    // SDK 使用 reqwest/tokio；在网络请求时保持 tokio 运行时上下文。
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("创建 tokio 运行时失败");
    let _runtime_guard = runtime.enter();
    app::runtime::install(runtime.handle().clone());

    let http_client: Arc<dyn gpui::http_client::HttpClient> = app::http::NativeHttpClient::shared();

    // 注册全部图标资源；安装 HTTP 客户端后才能加载远程封面。
    gpui::application()
        .with_http_client(http_client)
        .with_assets(gpui::assets::AllAssets)
        .run(|cx| {
            // 必须先 init，再创建任何 gpui-kit 组件 / 窗口。
            gpui::init(cx);
            app::theme::apply(cx);
            cx.set_app_identity(APP_ID, "Reyalpcisum");

            let bounds = Bounds::centered(None, size(px(960.0), px(640.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(640.0), px(420.0))),
                app_id: Some(APP_ID.to_string()),
                ..Default::default()
            };

            // open_window 会挂上 Root：弹窗、通知、tooltip 后续可直接用。
            gpui::open_window(options, cx, |window, cx| {
                cx.new(|cx| AppView::new(window, cx))
            })
            .expect("打开主窗口失败");
        });
}
