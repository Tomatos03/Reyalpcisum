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

mod app_root;
mod app_shell;
mod auth;
mod close_action;
mod close_dialog;
mod component;
mod detail_cache;
mod dialog;
mod format;
pub mod host;
pub mod http;
pub(crate) mod i18n;
pub(crate) mod image_cache;
pub(crate) mod image_url;
mod immersive;
mod instance;
mod load;
mod metrics;
mod motion;
mod mv;
mod mv_client;
mod navigation;
pub(crate) mod perf;
mod playback;
mod player;
mod presentation;
mod process;
mod queue_store;
mod render_target;
pub mod runtime;
mod settings_store;
mod sidebar;
mod smooth_scroll;
pub mod state;
pub mod theme;
mod titlebar;
mod tray;
pub(crate) mod update;
mod views;
mod volume;
pub(crate) mod window_rounding;

pub(crate) use app_shell::*;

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
/// 透传给 libpulse，让 WirePlumber 不保存/恢复本应用默认/回退 sink 流的
/// volume 与 mute。PipeWire sink 在 `stream-properties` 上直接声明该属性
/// （见 `crates/core/src/player/audio.rs`）；保留此环境变量覆盖默认 sink 路径。
/// 语法来自 PulseAudio 属性命名：`PULSE_PROP_<property>` → `state.restore-props`。
const PULSE_RESTORE_PROPS_ENV: &str = "PULSE_PROP_state.restore-props";

fn main() {
    // 每帧 3.7–8.3 MiB 的临时帧缓冲会把 glibc 动态 mmap 阈值推高，free 后
    // 仍常驻堆里。固定大块分配阈值，让这些缓冲走 mmap，释放即归还内核。
    // 所有进程角色都受益。
    // SAFETY: mallopt 只调整当前进程的分配策略，没有内存安全前提。
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 128 * 1024);
    }

    // 水杉语音输入会通过 pactl 临时静音其它应用的 sink-input，且只恢复自己
    // 记录过身份（index, object.serial）的流；播放中换歌会重建流，新流不在
    // 名单里，于是被永久静音。WirePlumber 又会按 application.name 把 mute
    // 持久化到 stream-properties，并在每个同 key 新节点上重新套用，让一次
    // 临时静音变成之后所有流都静音。
    //
    // 在流属性上声明 `state.restore-props = false`，WirePlumber 就不再为本
    // 应用保存/恢复 volume 与 mute；水杉的实时静音仍然生效（它走
    // pactl set-sink-input-mute），语音输入结束后新流是干净的未静音状态。
    // PipeWire sink 在 `stream-properties` 中直接带上该属性，这里的
    // `PULSE_PROP_*` 环境变量覆盖默认/回退的 libpulse sink 路径。
    // 本应用音量由 playbin 软件音量（PlayerCommand::SetVolume）控制，不依赖
    // 流属性恢复。代价是系统音量面板里对本应用的静音不会跨应用重启保留。
    //
    // 必须在 `match args.first()` 分流之前、任何线程与 GStreamer/Pulse 初始化
    // 之前设置：`--mv-helper` / `--ui` / service 三种角色都要生效，且子进程
    // 会继承该环境变量。无条件覆盖，保持行为确定。
    std::env::set_var(PULSE_RESTORE_PROPS_ENV, "false");

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        // `--mv-helper` 是 MV 解码子进程入口：必须在单实例仲裁、tokio 与 GPUI
        // 初始化之前分流，否则会抢主实例锁或创建窗口。
        Some("--mv-helper") => process::mv::run(),
        Some("--ui") => run_ui(process::ui::Launch::parse(&args[1..])),
        // 默认就是 service；`--service` 仍会被当成 service（显式别名）。
        _ => run_service(),
    }
}

/// 单实例仲裁必须在创建 tokio runtime 之前：zbus 自己管理运行时，
/// 第二实例只需转交请求后立刻退出。
fn acquire_instance() -> Option<(
    Arc<instance::InstanceGuard>,
    Option<tokio::sync::mpsc::UnboundedReceiver<instance::ShowRequest>>,
)> {
    match instance::acquire() {
        instance::Acquired::Primary(guard, requests) => Some((Arc::new(guard), Some(requests))),
        // 已通知运行中的实例显示窗口，本进程不再创建第二个托盘/播放器。
        instance::Acquired::Forwarded => None,
        instance::Acquired::Failed(error) => {
            eprintln!("Reyalpcisum is already running but did not accept activation: {error}");
            std::process::exit(1);
        }
        // 仲裁不可用时启动副本会产生两个托盘与两份播放器；宁可明确失败。
        instance::Acquired::Unavailable(error) => {
            eprintln!("Single instance unavailable: {error}");
            std::process::exit(1);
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
    runtime::install(runtime.handle().clone());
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
            i18n::apply(app_shell::initial_locale());
            cx.set_app_identity(APP_ID, APP_NAME);

            let service = app_shell::restored_service();
            let shared = cx.new(|_| state::SharedState::new());
            let progress = cx.new(|_| state::ProgressState::new());
            let ui = Arc::new(process::service::UiSupervisor::new());
            let host = host::AppHost::start_service(
                service,
                shared,
                progress,
                instance,
                show_requests,
                Arc::clone(&ui),
                cx,
            );
            process::service::start(cx, host, ui, startup_token);
        });

    // GPUI 已返回：托盘/OSD/UI 子进程都已在 quit 路径收尾。
    // 跳过 tokio Runtime 的析构等待，避免阻塞池里的网络任务拖住进程退出。
    std::process::exit(0);
}

/// UI 子进程：先完成 IPC 握手，再创建窗口。
fn run_ui(launch: process::ui::Launch) {
    // 父进程 service 会带上该标记；UI 需要完整字体系统与常规 worker 数量。
    std::env::remove_var("REYALPCISUM_SERVICE");
    // 线程数显式指定，避免跟随核数使用桌面无关的 16 个 worker。
    std::env::set_var(GPUI_WORKERS_ENV, UI_GPUI_WORKERS.to_string());
    // 桌面歌词外观由 service 统一落盘；UI 只改本地值并发送快照。
    reyalpcisum_desktop_lyrics::set_persist(false);

    // `connect` 内部会用 runtime::handle() 启动读写任务，必须先安装。
    let _runtime = create_runtime(UI_TOKIO_WORKERS);
    let _runtime_guard = _runtime.enter();

    let connection = match process::ui::connect() {
        Ok(connection) => connection,
        Err(error) => {
            eprintln!("UI 无法连接 service: {error}");
            // 不进入 tokio Runtime 析构，保证父进程的 wait() 立即返回。
            std::process::exit(1);
        }
    };

    let http_client: Arc<dyn gpui::http_client::HttpClient> = http::NativeHttpClient::shared();
    // 提前构造，退出路径（正常 quit 与 service 的 SIGTERM）都复用同一份缓存句柄。
    let service = app_shell::restored_ui_service();
    let exit_service = service.clone();
    let signal_service = service.clone();
    runtime::handle().spawn(async move {
        use tokio::signal::unix::{signal, SignalKind};
        let Ok(mut terminate) = signal(SignalKind::terminate()) else {
            return;
        };
        terminate.recv().await;
        signal_service.flush_song_meta_cache();
        std::process::exit(0);
    });

    gpui::application()
        .with_http_client(http_client)
        .with_assets(gpui::assets::AllAssets)
        .with_quit_mode(gpui::QuitMode::Explicit)
        .run(move |cx| {
            configure_ui(cx);
            let shared = cx.new(|_| state::SharedState::new());
            let progress = cx.new(|_| state::ProgressState::new());
            // 窗口创建后重放首帧事件，恢复队列选中行与收藏态。
            let initial_events = connection.snapshot.player.events.clone();
            let host = host::AppHost::start_remote(
                service,
                shared,
                progress,
                connection.snapshot,
                Arc::clone(&connection.ipc),
                cx,
            );

            let open = app_shell::open_main_window(cx, host.clone(), launch.token.clone());
            let task = cx.spawn(async move |cx| {
                let (handle, view) = match open.await {
                    Ok(opened) => opened,
                    Err(error) => {
                        eprintln!("打开主窗口失败: {error:#}");
                        let _ = cx.update(|cx| cx.quit());
                        return;
                    }
                };
                let _ = cx.update(|cx| {
                    let _ = view.update(cx, |view, cx| {
                        for event in &initial_events {
                            view.apply_playback_event(event, cx);
                        }
                        cx.notify();
                    });

                    // 事件循环在窗口创建后才开始消费积压的 service 事件。
                    process::ui::spawn_reader(
                        cx,
                        host.clone(),
                        connection.events,
                        connection.progress,
                        connection.progress_wake,
                    );
                    connection.ipc.ready();

                    if launch.open_settings {
                        let _ = handle.update(cx, |_root, _window, cx| {
                            view.update(cx, |view, cx| view.push_view(state::View::Profile, cx))
                        });
                    }
                });
            });
            task.detach();
        });

    // GPUI 已返回：先刷出歌曲元数据缓存的待写更新（有界等待），再跳过 tokio
    // Runtime 的析构等待（阻塞池里的 DNS 等任务可能拖很久），保证快速回收子进程。
    exit_service.flush_song_meta_cache();
    std::process::exit(0);
}

/// 窗口进程共用的 GPUI 初始化；service 不创建窗口，因此不调用。
fn configure_ui(cx: &mut gpui::App) {
    // locale 是 GPUI 响应式系统之外的全局状态，必须在组件与窗口创建前设好。
    i18n::apply(app_shell::initial_locale());
    // 必须先 init，再创建任何 gpui-kit 组件 / 窗口。
    gpui::init(cx);
    theme::apply(cx);
    cx.set_app_identity(APP_ID, APP_NAME);

    // Root 表面透明：内容层圆角外的四角要透出桌面（参考 mditor）。
    gpui::component::Root::register_plugin::<window_rounding::TransparentRootSurface>(
        cx,
        window_rounding::transparent_root_surface,
    );
    // 方形 1px 外框会在圆角外露出白边；vendored patch 允许关掉它。
    gpui::component::set_window_border_size(px(0.0));
}
