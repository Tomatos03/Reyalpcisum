//! Reyalpcisum 入口：Linux 桌面、GPUI 自绘、无 WebView。
//!
//! 两个进程角色：
//! - 默认 / `--service`：无窗口后台进程，持有播放/托盘/MPRIS/OSD，并监管 UI 子进程；
//! - `--ui`：GPUI 子进程，只负责窗口；关闭到托盘时直接退出，回收 GUI 内存。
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

/// UI 进程 tokio worker 数。
///
/// 实测（16 核、12 个并发 SDK 请求 ×5）：1=589ms、2=414ms、3=345ms、
/// 4=313ms、6=317ms、8=310ms、16=278ms。4 是拐点；这里取 6 留出余量，
/// 不按 `available_parallelism()` 的 16 开满。
const UI_TOKIO_WORKERS: usize = 6;
/// service 同时 1–2 个网络请求；3 个 worker 比最低值多留一个余量。
const SERVICE_TOKIO_WORKERS: usize = 3;
/// 阻塞池只用于 DNS 等短任务；tokio 默认上限 512，异常时会无依据地拉高线程数。
/// 16 足以覆盖 UI 的并发域名解析，又不会无限扩张。
const MAX_BLOCKING_THREADS: usize = 16;
/// GPUI 后台线程负责图片/资源解码：24 张 512² PNG 在 4 线程下 367ms，
/// 6 线程 324ms，8 线程 297ms，16 线程 215ms 但多占约 10MB。
/// 取拐点以上的 6，给滚动时的封面突发留余量；service 不渲染窗口取 2。
const UI_GPUI_WORKERS: usize = 6;
const SERVICE_GPUI_WORKERS: usize = 2;
const GPUI_WORKERS_ENV: &str = "REYALPCISUM_GPUI_WORKERS";

fn main() {
    // 每帧 3.7–8.3 MiB 的临时帧缓冲会把 glibc 动态 mmap 阈值推高，free 后
    // 仍常驻堆里。固定大块分配阈值，让这些缓冲走 mmap，释放即归还内核。
    // 所有进程角色都受益。
    // SAFETY: mallopt 只调整当前进程的分配策略，没有内存安全前提。
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        // `--mv-helper` 是 MV 解码子进程入口：必须在单实例仲裁、tokio 与 GPUI
        // 初始化之前分流，否则会抢主实例锁或创建窗口。
        Some("--mv-helper") => app::mv_helper::run(),
        Some("--ui") => run_ui(app::ui_process::Launch::parse(&args[1..])),
        // 默认就是 service；`--service` 仍会被当成 service（显式别名）。
        _ => run_service(),
    }
}

/// 单实例仲裁必须在创建 tokio runtime 之前：zbus 自己管理运行时，
/// 第二实例只需转交请求后立刻退出。
fn acquire_instance() -> Option<(
    Arc<app::single_instance::InstanceGuard>,
    Option<tokio::sync::mpsc::UnboundedReceiver<app::single_instance::ShowRequest>>,
)> {
    match app::single_instance::acquire() {
        app::single_instance::Acquired::Primary(guard, requests) => {
            Some((Arc::new(guard), Some(requests)))
        }
        // 已通知运行中的实例显示窗口，本进程不再创建第二个托盘/播放器。
        app::single_instance::Acquired::Forwarded => None,
        app::single_instance::Acquired::Failed(error) => {
            eprintln!("Reyalpcisum is already running but did not accept activation: {error}");
            std::process::exit(1);
        }
        app::single_instance::Acquired::Unavailable(error) => {
            eprintln!("Single instance unavailable: {error}");
            Some((
                Arc::new(app::single_instance::InstanceGuard::disabled()),
                None,
            ))
        }
    }
}

fn create_runtime(worker_threads: usize) -> tokio::runtime::Runtime {
    // SDK 使用 reqwest/tokio；在网络请求时保持 tokio 运行时上下文。
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .max_blocking_threads(MAX_BLOCKING_THREADS)
        .enable_all()
        .build()
        .expect("创建 tokio 运行时失败");
    app::runtime::install(runtime.handle().clone());
    runtime
}

/// service 模式：没有窗口，只跑播放内核、托盘、MPRIS 与桌面歌词。
fn run_service() {
    // 必须在 GPUI 平台初始化前设置：service 不需要系统字体数据库，
    // 也不应把 GPUI worker 线程拉满。
    std::env::set_var("REYALPCISUM_SERVICE", "1");
    std::env::set_var(GPUI_WORKERS_ENV, SERVICE_GPUI_WORKERS.to_string());

    let Some((instance, show_requests)) = acquire_instance() else {
        return;
    };

    // GPUI 平台会从环境变量里取走并删除 token；先读出来交给 UI 子进程。
    let startup_token = std::env::var("XDG_ACTIVATION_TOKEN")
        .ok()
        .filter(|token| !token.is_empty());

    let _runtime = create_runtime(SERVICE_TOKIO_WORKERS);
    let _runtime_guard = _runtime.enter();

    gpui::application()
        .with_quit_mode(gpui::QuitMode::Explicit)
        // service 永不创建窗口：不连接 Wayland/X11，省掉平台连接与输入法初始化。
        .with_windowing(gpui::WindowingRequest::Headless)
        .run(move |cx| {
            // 只保留文案与身份；主题、字体和 gpui-component 图层都留给 UI 进程。
            app::i18n::apply(app::initial_locale());
            cx.set_app_identity(APP_ID, APP_NAME);

            let service = app::restored_service();
            let shared = cx.new(|_| app::state::SharedState::new());
            let progress = cx.new(|_| app::state::ProgressState::new());
            let ui = Arc::new(app::service_process::UiSupervisor::new());
            let host = app::host::AppHost::start_service(
                service,
                shared,
                progress,
                instance,
                show_requests,
                Arc::clone(&ui),
                cx,
            );
            app::service_process::start(cx, host, ui, startup_token);
        });
}

/// UI 子进程：先完成 IPC 握手，再创建窗口。
fn run_ui(launch: app::ui_process::Launch) {
    // 父进程 service 会带上该标记；UI 需要完整字体系统与常规 worker 数量。
    std::env::remove_var("REYALPCISUM_SERVICE");
    // 线程数显式指定，避免跟随核数使用桌面无关的 16 个 worker。
    std::env::set_var(GPUI_WORKERS_ENV, UI_GPUI_WORKERS.to_string());
    // 桌面歌词外观由 service 统一落盘；UI 只改本地值并发送快照。
    reyalpcisum_desktop_lyrics::set_persist(false);

    // `connect` 内部会用 runtime::handle() 启动读写任务，必须先安装。
    let _runtime = create_runtime(UI_TOKIO_WORKERS);
    let _runtime_guard = _runtime.enter();

    let connection = match app::ui_process::connect() {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!("UI 无法连接 service: {error}");
            return;
        }
    };

    let http_client: Arc<dyn gpui::http_client::HttpClient> = app::http::NativeHttpClient::shared();

    gpui::application()
        .with_http_client(http_client)
        .with_assets(gpui::assets::AllAssets)
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            configure_ui(cx);
            let service = app::restored_service();
            let shared = cx.new(|_| app::state::SharedState::new());
            let progress = cx.new(|_| app::state::ProgressState::new());
            // 窗口创建后重放首帧事件，恢复队列选中行与收藏态。
            let initial_events = connection.snapshot.player.events.clone();
            let host = app::host::AppHost::start_remote(
                service,
                shared,
                progress,
                connection.snapshot,
                Arc::clone(&connection.ipc),
                cx,
            );

            // 托盘 Quit 且窗口已关闭：只弹确认窗，不把主窗口一起拉起来。
            if launch.close_dialog && !launch.open_settings {
                app::ui_process::spawn_reader(cx, host.clone(), connection.events);
                host.open_close_dialog(cx);
                if !host.close_dialog_is_open() {
                    cx.quit();
                    return;
                }
                connection.ipc.ready();
                // 取消确认后没有其他窗口，进程应退出而不是常驻无窗口状态。
                std::mem::forget(cx.on_window_closed(|cx, _| cx.quit()));
                return;
            }

            let (handle, view) = app::open_main_window(cx, host.clone(), launch.token.clone())
                .expect("打开主窗口失败");
            let _ = view.update(cx, |view, cx| {
                for event in &initial_events {
                    view.apply_playback_event(event, cx);
                }
                cx.notify();
            });

            // 事件循环在窗口创建后才开始消费积压的 service 事件。
            app::ui_process::spawn_reader(cx, host.clone(), connection.events);
            connection.ipc.ready();

            if launch.open_settings {
                let _ = handle.update(cx, |_root, _window, cx| {
                    view.update(cx, |view, cx| {
                        view.go_to_view(app::state::NavPage::Profile, None, None, cx)
                    })
                });
            }
            if launch.close_dialog {
                host.open_close_dialog(cx);
            }
        });
}

/// 窗口进程共用的 GPUI 初始化；service 不创建窗口，因此不调用。
fn configure_ui(cx: &mut gpui::App) {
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
}
