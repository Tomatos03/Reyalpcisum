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
use gpui::{
    px, size, AppContext as _, Bounds, WindowBackgroundAppearance, WindowBounds, WindowDecorations,
    WindowOptions,
};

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

            // Root 表面透明：内容层圆角外的四角要透出桌面（参考 mditor）。
            gpui::component::Root::register_plugin::<app::window_rounding::TransparentRootSurface>(
                cx,
                app::window_rounding::transparent_root_surface,
            );
            app::window_rounding::sync_border_radius();
            // 方形 1px 外框会在圆角外露出白边；vendored patch 允许关掉它。
            gpui::component::set_window_border_size(px(0.0));

            let bounds = Bounds::centered(None, size(px(1480.0), px(940.0)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(800.0), px(600.0))),
                window_decorations: Some(WindowDecorations::Client),
                window_background: WindowBackgroundAppearance::Transparent,
                app_id: Some(APP_ID.to_string()),
                ..Default::default()
            };

            // 主窗口与 OSD 歌词窗口共享同一份播放状态实体。
            let shared = cx.new(|_| app::state::SharedState::new());

            // open_window 会挂上 Root：弹窗、通知、tooltip 后续可直接用。
            let main_shared = shared.clone();
            gpui::open_window(options, cx, move |window, cx| {
                cx.new(|cx| AppView::new(window, cx, main_shared))
            })
            .expect("打开主窗口失败");

            // 歌词展示已由主窗口内的沉浸式页面承载，不再额外创建独立窗口。
            drop(shared);
        });
}
