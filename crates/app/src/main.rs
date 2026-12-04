//! Reyalpcisum 入口：Linux 桌面、GPUI 自绘、无 WebView。
//!
//! ```sh
//! cargo run -p reyalpcisum-app             # 开发构建
//! cargo run -p reyalpcisum-app --release   # 低内存发布构建
//! ```

mod app;

// 应用自己的文案词库；组件层词库由 gpui-component 自身注册。
rust_i18n::i18n!("locales", fallback = "en");

use std::sync::Arc;

use gpui::{px, AppContext as _};

/// Wayland app_id / X11 桌面条目匹配用。
pub(crate) const APP_ID: &str = "reyalpcisum";
/// 与桌面条目的 Name 保持一致，标题栏品牌也读这里。
pub(crate) const APP_NAME: &str = "Reyalpcisum";
/// 项目主页；标题栏品牌与设置页页脚都跳转到这里。
pub(crate) const PROJECT_URL: &str = "https://github.com/Tomatos03/Reyalpcisum";
/// 项目作者 GitHub 用户名，设置页页脚展示。
pub(crate) const PROJECT_AUTHOR: &str = "Tomatos03";

fn main() {
    // 每帧 3.7–8.3 MiB 的临时帧缓冲会把 glibc 动态 mmap 阈值推高，free 后
    // 仍常驻堆里。固定大块分配阈值，让这些缓冲走 mmap，释放即归还内核。
    // 主进程与 helper 都受益。
    // SAFETY: mallopt 只调整当前进程的分配策略，没有内存安全前提。
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
    }

    // `--mv-helper` 是 MV 解码子进程入口：必须在单实例仲裁、tokio 与 GPUI
    // 初始化之前分流，否则会抢主实例锁或创建窗口。
    if std::env::args().nth(1).as_deref() == Some("--mv-helper") {
        app::mv_helper::run();
        return;
    }

    // 单实例仲裁必须在创建 tokio runtime 之前：zbus 自己管理运行时，
    // 第二实例只需转交请求后立刻退出。
    let (instance, show_requests) = match app::single_instance::acquire() {
        app::single_instance::Acquired::Primary(guard, requests) => {
            (Arc::new(guard), Some(requests))
        }
        // 已通知运行中的实例显示窗口，本进程不再创建第二个托盘/播放器。
        app::single_instance::Acquired::Forwarded => return,
        app::single_instance::Acquired::Failed(error) => {
            eprintln!("Reyalpcisum is already running but did not accept activation: {error}");
            std::process::exit(1);
        }
        app::single_instance::Acquired::Unavailable(error) => {
            eprintln!("Single instance unavailable: {error}");
            (
                Arc::new(app::single_instance::InstanceGuard::disabled()),
                None,
            )
        }
    };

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
        // Linux 默认最后一个窗口关闭即退出；托盘后台运行需要显式退出。
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            // locale 是 GPUI 响应式系统之外的全局状态，必须在组件与窗口创建前设好。
            app::i18n::apply(app::initial_locale());
            // 必须先 init，再创建任何 gpui-kit 组件 / 窗口。
            gpui::init(cx);
            app::theme::apply(cx);
            cx.set_app_identity(APP_ID, APP_NAME);

            // Root 表面透明：内容层圆角外的四角要透出桌面（参考 mditor）。
            gpui::component::Root::register_plugin::<app::window_rounding::TransparentRootSurface>(
                cx,
                app::window_rounding::transparent_root_surface,
            );
            app::window_rounding::sync_border_radius();
            // 方形 1px 外框会在圆角外露出白边；vendored patch 允许关掉它。
            gpui::component::set_window_border_size(px(0.0));

            // 播放控制器与托盘服务由长寿命宿主持有，窗口重建时不中断。
            let service = app::restored_service();
            let shared = cx.new(|_| app::state::SharedState::new());
            let progress = cx.new(|_| app::state::ProgressState::new());
            let host =
                app::host::AppHost::start(service, shared, progress, instance, show_requests, cx);

            app::open_main_window(cx, host, None).expect("打开主窗口失败");
        });
}
