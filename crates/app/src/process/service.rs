//! `--service`：无窗口后台进程的 IPC 服务与播放状态桥。
//!
//! service 仍然复用 `AppHost`/`playback` 的 GPUI 事件循环，但永不创建窗口；
//! 主窗口是 `--ui` 子进程，关闭到托盘时子进程直接退出，由内核回收 GPU/字体/堆内存。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::App;
use reyalpcisum_core::player::controller::PlayerControllerEvent;
use reyalpcisum_core::player::model::LyricState;
use reyalpcisum_core::service::cookie::CookieStore;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot, watch, Notify};
use tokio::time::timeout;

use super::ipc::{self, PROTOCOL_VERSION};
use super::protocol::service_ui::{PlayerStateIpc, ProgressIpc, ServiceCommand, UiCommand};
use crate::host::AppHost;
use crate::playback::PlaybackCommand;
use crate::runtime;
use crate::state::{PlayerSnapshot, ProgressState, SharedState};
use crate::update::{self, UpdateStatus};
use crate::volume::VolumeState;

const VERSION_CHECK_TIMEOUT: Duration = Duration::from_secs(3);
/// 启动后只做一次静默检查；不轮询，避免给 GitHub 和 service 制造持续负载。
const AUTO_UPDATE_DELAY: Duration = Duration::from_secs(8);
/// UI 已连接时，Activate 从发出到 `Activated` 确认的上限。
const ACTIVATE_ACK_TIMEOUT: Duration = Duration::from_secs(5);
/// 从拉起 `--ui` 到窗口出现的上限：5s 连接 + 5s 握手 + 进程/GPU 初始化余量。
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(15);
/// 重启 UI 的最小间隔，避免 waiter 与 watchdog 同时触发时拉起两个进程。
const LAUNCH_BACKOFF: Duration = Duration::from_secs(1);
/// 一个显示请求最多尝试的次数（首次 + 一次重启）。
const MAX_SHOW_ATTEMPTS: u8 = 2;
/// socket 路径被外部清理/抢占后的自检与重绑周期。
const SOCKET_CHECK_INTERVAL: Duration = Duration::from_secs(5);
/// 启动时 socket 仍被刚失去 bus name 的旧实例占用时的等待窗口。
/// 旧实例靠 bus watchdog 退出，最长要 5s 才发现连接断开，这里留出余量。
const BIND_RETRY_TIMEOUT: Duration = Duration::from_secs(6);
const BIND_RETRY_DELAY: Duration = Duration::from_millis(50);

/// 启动 service 侧的 IPC bridge 与 socket server，并拉起首个 UI 子进程。
/// 调用后不阻塞 GPUI 主循环。
pub(crate) fn start(
    cx: &mut App,
    host: AppHost,
    ui: Arc<UiSupervisor>,
    startup_token: Option<String>,
) {
    // 首帧快照直接用 service 的当前状态：UI 在状态桥首次同步之前连接也不会
    // 先显示空队列/错误音量。
    let initial_player = {
        let shared = host.shared.read(cx);
        player_state(shared.player_revision(), shared.player())
    };
    let initial_progress = {
        let progress = host.progress.read(cx);
        ProgressIpc {
            position_ms: progress.anchor_position().as_millis() as u64,
            duration_ms: progress.duration().as_millis() as u64,
        }
    };
    let initial_volume = host.volume.read(cx).percent();
    let initial_osd = host.shared.read(cx).osd_enabled();

    let (player_tx, _) = watch::channel(initial_player);
    let (progress_tx, _) = watch::channel(initial_progress);
    let (volume_tx, _) = watch::channel(initial_volume);
    let (osd_tx, _) = watch::channel(initial_osd);

    spawn_state_bridge(
        cx,
        &host,
        player_tx.clone(),
        progress_tx.clone(),
        volume_tx.clone(),
        osd_tx.clone(),
    );

    let (control_tx, control_rx) = mpsc::unbounded_channel();
    spawn_control_task(cx, host.clone(), Arc::clone(&ui), control_rx);
    spawn_auto_update_check(Arc::clone(&ui));
    spawn_memory_log(cx);

    let Some(path) = ipc::socket_path() else {
        eprintln!("service IPC 未启动：XDG_RUNTIME_DIR 不可用");
        return;
    };
    let (listener, bound) = {
        // 当前进程已拿到 bus name，说明 socket 上的监听者不可能是另一个存活实例：
        // 它要么正在退出（刚释放 name），要么已失去 session bus 尚未被 watchdog 结束。
        // 直接 exit 会让紧接着的重启静默失败，因此先等它把 socket 一起关掉。
        let deadline = Instant::now() + BIND_RETRY_TIMEOUT;
        loop {
            match ipc::bind(&path) {
                Ok(bound) => break bound,
                Err(error)
                    if error.kind() == std::io::ErrorKind::AddrInUse
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(BIND_RETRY_DELAY);
                }
                Err(error) => {
                    eprintln!("service IPC 绑定失败: {error}");
                    // 没有 IPC 的 service 无法再显示窗口；继续持有 bus name 只会变成僵尸。
                    std::process::exit(1);
                }
            }
        }
    };

    let host_commands = host.commands.clone();
    let server_ui = Arc::clone(&ui);
    let server_path = path.clone();
    runtime::handle().spawn(async move {
        if let Err(error) = run(
            listener,
            server_path,
            bound,
            host_commands,
            control_tx,
            player_tx,
            progress_tx,
            volume_tx,
            osd_tx,
            server_ui,
        )
        .await
        {
            eprintln!("service IPC 退出: {error}");
        }
    });
    // 监听已经 bind，子进程可以立即连接；首帧窗口由 service 主动拉起。
    ui.launch_initial(startup_token);
}

fn spawn_memory_log(cx: &mut App) {
    if !crate::perf::enabled() {
        return;
    }
    // 关闭到托盘后 service 仍在运行；5 秒一次足够观察稳定态，不制造高频唤醒。
    let task = cx.spawn(async move |cx| loop {
        cx.background_executor().timer(Duration::from_secs(5)).await;
        crate::perf::log_memory("service");
    });
    task.detach();
}

/// 启动后延迟检查一次；只有新版本才会被记录并推送给当前 UI。
fn spawn_auto_update_check(ui: Arc<UiSupervisor>) {
    runtime::handle().spawn(async move {
        tokio::time::sleep(AUTO_UPDATE_DELAY).await;
        let status = update::check().await;
        ui.report_update(false, status);
    });
}

/// 状态桥写入信号：写入方只调用 `notify`，桥任务被唤醒后统一读取最新实体。
///
/// `Notify::notify_one` 在没有等待者时保留一个许可，因此“读取完成之后、开始
/// 等待之前”到达的通知不会丢失；连续多次写入合并成一次唤醒，空闲时任务
/// 真正挂起、不产生周期唤醒。
#[derive(Clone, Default)]
pub(crate) struct StateBridgeWake {
    notify: Arc<Notify>,
}

impl StateBridgeWake {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn notify(&self) {
        self.notify.notify_one();
    }

    /// 等待下一次变化；已保存的许可会让它立即返回。
    pub(crate) async fn notified(&self) {
        self.notify.notified().await;
    }
}

/// 状态桥每次唤醒后读取到的一组最新值。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BridgeState {
    revision: u64,
    progress: ProgressIpc,
    volume: u32,
    osd: bool,
}

impl BridgeState {
    fn read(shared: &SharedState, progress: &ProgressState, volume: &VolumeState) -> Self {
        Self {
            revision: shared.player_revision(),
            progress: ProgressIpc {
                position_ms: progress.anchor_position().as_millis() as u64,
                duration_ms: progress.duration().as_millis() as u64,
            },
            volume: volume.percent(),
            osd: shared.osd_enabled(),
        }
    }
}

fn replace_if_changed<T: Clone + PartialEq>(current: &mut T, next: &T) -> bool {
    if *current == *next {
        false
    } else {
        *current = next.clone();
        true
    }
}

/// 把最新值推送到 watch：只有 `player_revision` 变化时才调用 `build_player`
/// 构造完整 `PlayerStateIpc`；进度 / 音量 / OSD 仅在值真正变化时发送。
fn sync_state_bridge(
    state: BridgeState,
    last_revision: &mut Option<u64>,
    build_player: impl FnOnce() -> PlayerStateIpc,
    player_tx: &watch::Sender<PlayerStateIpc>,
    progress_tx: &watch::Sender<ProgressIpc>,
    volume_tx: &watch::Sender<u32>,
    osd_tx: &watch::Sender<bool>,
) {
    if *last_revision != Some(state.revision) {
        *last_revision = Some(state.revision);
        player_tx.send_replace(build_player());
    }
    progress_tx.send_if_modified(|current| replace_if_changed(current, &state.progress));
    volume_tx.send_if_modified(|current| replace_if_changed(current, &state.volume));
    osd_tx.send_if_modified(|current| replace_if_changed(current, &state.osd));
}

fn spawn_state_bridge(
    cx: &mut App,
    host: &AppHost,
    player_tx: watch::Sender<PlayerStateIpc>,
    progress_tx: watch::Sender<ProgressIpc>,
    volume_tx: watch::Sender<u32>,
    osd_tx: watch::Sender<bool>,
) {
    let shared = host.shared.clone();
    let progress = host.progress.clone();
    let volume = host.volume.clone();
    let wake = host.state_bridge.clone();

    let task = cx.spawn(async move |cx| {
        let mut last_revision = None;
        loop {
            let state = cx.update(|cx| {
                let shared = shared.read(cx);
                let progress = progress.read(cx);
                let volume = volume.read(cx);
                BridgeState::read(&shared, &progress, &volume)
            });
            sync_state_bridge(
                state,
                &mut last_revision,
                || {
                    cx.update(|cx| {
                        let shared = shared.read(cx);
                        player_state(state.revision, shared.player())
                    })
                },
                &player_tx,
                &progress_tx,
                &volume_tx,
                &osd_tx,
            );
            runtime::scope(wake.notified()).await;
        }
    });
    task.detach();
}

fn spawn_control_task(
    cx: &mut App,
    host: AppHost,
    ui: Arc<UiSupervisor>,
    mut control_rx: mpsc::UnboundedReceiver<UiCommand>,
) {
    let task = cx.spawn(async move |cx| {
        while let Some(command) = runtime::scope(control_rx.recv()).await {
            match command {
                UiCommand::SetOsdEnabled(enabled) => {
                    let _ = cx.update(|cx| host.set_desktop_lyrics(cx, enabled));
                }
                UiCommand::SetSystemDark(dark) => {
                    reyalpcisum_desktop_lyrics::set_system_dark(dark);
                }
                UiCommand::SetLiked(liked) => {
                    reyalpcisum_desktop_lyrics::set_liked(liked);
                    host.tray_set_favorite(liked);
                }
                UiCommand::SetTrayTheme(choice) => host.tray_set_theme(choice),
                UiCommand::SetLocale(code) => {
                    let choice = crate::i18n::LocaleChoice::from_code(&code);
                    let _ = cx.update(|cx| {
                        crate::i18n::switch(choice, cx);
                        host.tray_refresh_labels();
                    });
                }
                UiCommand::SetAudioQuality(quality) => host.service.set_audio_quality(quality),
                UiCommand::SetMvActive(active) => {
                    host.mv_active.store(active, Ordering::Relaxed);
                }
                UiCommand::SetLyricsConfig(config) => {
                    reyalpcisum_desktop_lyrics::apply_appearance(
                        reyalpcisum_desktop_lyrics::LyricsAppearance {
                            theme: config.theme,
                            opacity: config.opacity,
                            base: (
                                config.base[0],
                                config.base[1],
                                config.base[2],
                                config.base[3],
                            ),
                            active: (
                                config.active[0],
                                config.active[1],
                                config.active[2],
                                config.active[3],
                            ),
                            display_mode: config.display_mode,
                            two_line_style: config.two_line_style,
                            font_size: config.font_size,
                            transparent_guide: config.transparent_guide,
                            transparent_guide_color: config.transparent_guide_color,
                        },
                    );
                }
                UiCommand::SyncSession => {
                    sync_session(&host);
                    // 换号/登录/登出：清空服务端心动续拉状态，避免旧歌单跨账号续拉。
                    let _ = host
                        .commands
                        .send(PlaybackCommand::Heartbeat { playlist_id: None });
                }
                UiCommand::CheckUpdate => {
                    // 网络请求在 tokio worker 上完成，结果仍回到 service 的
                    // supervisor；UI 只等 IPC 事件，不被请求阻塞。
                    let ui = Arc::clone(&ui);
                    runtime::handle().spawn(async move {
                        let status = update::check().await;
                        ui.report_update(true, status);
                    });
                }
                UiCommand::Quit => {
                    let _ = cx.update(|cx| host.quit(cx));
                    break;
                }
                // Player / PlayCollection / SetHeartbeat 由 ui_session 直接送入播放循环，
                // 与命令保持同一顺序。
                UiCommand::Player(_)
                | UiCommand::PlayCollection { .. }
                | UiCommand::SetHeartbeat { .. }
                | UiCommand::VersionCheck { .. }
                | UiCommand::Ready
                | UiCommand::Activated { .. }
                | UiCommand::Detach => {}
            }
        }
    });
    task.detach();
}

/// UI 是 cookie 的唯一写端；service 只重新加载，用来让 URL/歌词请求跟上新账号。
fn sync_session(host: &AppHost) {
    let Ok(store) = CookieStore::new(crate::APP_ID) else {
        return;
    };
    let cookie = match store.load() {
        Ok(cookie) => cookie,
        Err(error) => {
            eprintln!("读取 service cookie 失败: {error}");
            return;
        }
    };
    let mut service = host.service.clone();
    let result = match cookie {
        Some(cookie) => service.apply_cookie(cookie),
        None => service.clear_cookie(),
    };
    if let Err(error) = result {
        eprintln!("同步 service 会话失败: {error}");
    }
}

fn player_events(player: &PlayerSnapshot) -> Vec<PlayerControllerEvent> {
    let mut events = vec![
        PlayerControllerEvent::StateChanged {
            state: player.state().clone(),
        },
        PlayerControllerEvent::CurrentSongChanged {
            song_id: player.song_id(),
        },
        PlayerControllerEvent::TrackInfoChanged {
            track: player.track().cloned(),
        },
        PlayerControllerEvent::TrialChanged {
            is_trial: player.trial(),
        },
        PlayerControllerEvent::RepeatModeChanged {
            mode: player.repeat(),
        },
        PlayerControllerEvent::ShuffleChanged {
            enabled: player.shuffle(),
        },
    ];
    // 失败信息在下次播放尝试前保持有效：引擎报错后总线仍可能发 Idle/Loading 等收尾状态，
    // 不能因为当前状态不是 Failed 就丢弃提示。UI 按 (message, kind) 去重，不会重复弹。
    if let Some(failure) = player.failure() {
        events.push(PlayerControllerEvent::Failed {
            message: failure.message().to_string(),
            kind: failure.kind(),
        });
    }
    events
}

/// 把 service 的播放快照投影成完整 IPC 状态；合集身份不落盘，但随每次快照同步。
fn player_state(revision: u64, player: &PlayerSnapshot) -> PlayerStateIpc {
    PlayerStateIpc {
        revision,
        events: player_events(player),
        playing_collection: player.playing_collection(),
        song_id: player.song_id(),
        lyric_state: Some(player.lyric_state().clone()),
        queue_ids: Some(player.queue_ids_arc()),
    }
}

/// 单条 UI 连接的变化跟踪器：只保留上次发送的队列 Arc 与歌词状态，恒定大小。
struct PlayerDeltaTracker {
    queue_ids: Arc<Vec<u64>>,
    lyric_state: LyricState,
}

impl PlayerDeltaTracker {
    fn from_snapshot(snapshot: &PlayerStateIpc) -> Self {
        Self {
            queue_ids: snapshot
                .queue_ids
                .clone()
                .expect("首帧快照必须携带完整队列"),
            lyric_state: snapshot
                .lyric_state
                .clone()
                .expect("首帧快照必须携带完整歌词状态"),
        }
    }

    /// 根据 watch 中的完整状态生成增量帧；未变化字段置为 `None`。
    fn delta(&mut self, state: &PlayerStateIpc) -> PlayerStateIpc {
        let queue_ids = state.queue_ids.as_ref().and_then(|ids| {
            if Arc::ptr_eq(&self.queue_ids, ids) {
                None
            } else {
                self.queue_ids = Arc::clone(ids);
                Some(Arc::clone(ids))
            }
        });
        let lyric_state = state.lyric_state.as_ref().and_then(|next| {
            if lyric_state_eq(&self.lyric_state, next) {
                None
            } else {
                self.lyric_state = next.clone();
                Some(next.clone())
            }
        });
        PlayerStateIpc {
            revision: state.revision,
            events: state.events.clone(),
            playing_collection: state.playing_collection,
            song_id: state.song_id,
            lyric_state,
            queue_ids,
        }
    }
}

/// 歌词变化判定：`Loading`/`Empty` 按变体相等，`Ready` 按 Arc 指针，`Failed` 比较消息。
fn lyric_state_eq(previous: &LyricState, next: &LyricState) -> bool {
    match (previous, next) {
        (LyricState::Loading, LyricState::Loading) | (LyricState::Empty, LyricState::Empty) => true,
        (LyricState::Ready(a), LyricState::Ready(b)) => Arc::ptr_eq(a, b),
        (LyricState::Failed(a), LyricState::Failed(b)) => a == b,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// UI 子进程监管
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub(crate) struct UiLaunch {
    token: Option<String>,
    open_settings: bool,
}

struct ChildSlot {
    pid: u32,
    generation: u64,
    spawned_at: Instant,
    /// 该子进程是否已经建立过 IPC 连接。连接过又断开说明它在退出，不能当成"启动中"。
    connected: bool,
}

struct ConnectionState {
    id: u64,
    sender: mpsc::UnboundedSender<ServiceCommand>,
    /// UI 已创建窗口（`UiCommand::Ready`）。
    ready: bool,
}

/// 一次尚未确认的显示请求；watchdog 在超时后负责重启 UI 或放弃。
struct PendingShow {
    seq: u64,
    launch: UiLaunch,
    /// 第二实例的 D-Bus ack：窗口激活后才回复。
    ack: Option<oneshot::Sender<()>>,
    deadline: Instant,
    attempts: u8,
    last_relaunch_at: Option<Instant>,
}

#[derive(Default)]
struct SupervisorInner {
    /// 当前连接的写端；连接结束时清空。
    events: Mutex<Option<ConnectionState>>,
    child: Mutex<Option<ChildSlot>>,
    /// 尚未确认的显示意图；连接建立后补发，子进程退出/超时后重启。
    pending_show: Mutex<Option<PendingShow>>,
    /// 已知可用更新；UI 尚未连接或窗口尚未创建时先留在这里。
    update_notice: Mutex<Option<UpdateStatus>>,
    next_connection: AtomicU64,
    next_child: AtomicU64,
    next_show: AtomicU64,
    /// 串行化「结束旧子进程 + 拉起新子进程」，避免两个并发重启互相杀掉刚拉起的 UI。
    launch_lock: Mutex<()>,
    shutting_down: AtomicBool,
}

/// service 侧唯一持有 UI 子进程生命周期的地方。
#[derive(Clone)]
pub(crate) struct UiSupervisor {
    inner: Arc<SupervisorInner>,
}

impl UiSupervisor {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(SupervisorInner::default()),
        }
    }

    /// 启动首个 UI；把启动器的 activation token 一并交给窗口。
    pub(crate) fn launch_initial(&self, token: Option<String>) {
        self.launch(
            UiLaunch {
                token,
                open_settings: false,
            },
            false,
        );
    }

    /// 托盘/第二实例请求显示窗口：已连接则发激活事件，否则拉起子进程。
    ///
    /// 不再把「子进程仍存在」当成「窗口还能显示」：没有可用连接时，陈旧/卡住的
    /// 子进程会被杀掉并重新拉起；显示请求由 watchdog 在超时后重试。
    pub(crate) fn show(
        &self,
        token: Option<String>,
        open_settings: bool,
        ack: Option<oneshot::Sender<()>>,
    ) {
        let seq = self.inner.next_show.fetch_add(1, Ordering::AcqRel);
        let launch = UiLaunch {
            token: token.clone(),
            open_settings,
        };

        let now = Instant::now();
        if let Some(ready) = self.connection_ready() {
            // 先登记再发送：UI 可能在 send 之后立刻回 Activated。
            let deadline = now
                + if ready {
                    ACTIVATE_ACK_TIMEOUT
                } else {
                    LAUNCH_TIMEOUT
                };
            self.store_pending(PendingShow {
                seq,
                launch: launch.clone(),
                ack,
                deadline,
                attempts: 0,
                last_relaunch_at: None,
            });
            if self.send_event(ServiceCommand::Activate {
                token,
                open_settings,
                seq,
            }) {
                self.arm_watchdog(seq);
                return;
            }
            // 连接恰好在这一刻断开：沿用已登记的请求，走重启路径。
            // `ack` 已由 store_pending 收进旧请求，这里传 None 会把它接回来。
            self.store_pending(PendingShow {
                seq,
                launch: launch.clone(),
                ack: None,
                deadline: now + LAUNCH_TIMEOUT,
                attempts: 1,
                last_relaunch_at: Some(now),
            });
            self.launch(launch, true);
            self.arm_watchdog(seq);
            return;
        }

        // 没有可用连接：子进程可能还在启动，也可能已经卡死/正在退出。
        let (starting, deadline) = match self.inner.child.lock().ok().and_then(|child| {
            child
                .as_ref()
                .map(|child| (child.connected, child.spawned_at))
        }) {
            // 还没连上且仍在启动预算内：等它；deadline 用它自己的启动截止时间。
            Some((false, spawned_at)) if spawned_at.elapsed() < LAUNCH_TIMEOUT => {
                (true, spawned_at + LAUNCH_TIMEOUT)
            }
            _ => (false, now + LAUNCH_TIMEOUT),
        };

        let (attempts, last_relaunch_at) = if starting {
            (0, None)
        } else {
            // 下面会立即拉起新进程，记作第 1 次尝试。
            (1, Some(now))
        };
        self.store_pending(PendingShow {
            seq,
            launch: launch.clone(),
            ack,
            deadline,
            attempts,
            last_relaunch_at,
        });

        // 子进程可能恰好在刚才连上；先补发一次，避免误杀健康的 UI。
        if self.send_event(ServiceCommand::Activate {
            token,
            open_settings,
            seq,
        }) {
            self.arm_watchdog(seq);
            return;
        }

        if !starting {
            self.launch(launch, true);
        }
        self.arm_watchdog(seq);
    }

    fn connection_ready(&self) -> Option<bool> {
        self.inner
            .events
            .lock()
            .ok()
            .and_then(|events| events.as_ref().map(|conn| conn.ready))
    }

    /// 托盘“加入喜欢”：动作在 UI，未连接时静默丢弃（没有窗口可承载结果）。
    pub(crate) fn toggle_like(&self) {
        self.send_event(ServiceCommand::ToggleLike);
    }

    /// 退出前通知 UI 并结束子进程。
    pub(crate) fn shutdown(&self) {
        self.inner.shutting_down.store(true, Ordering::Release);
        self.send_event(ServiceCommand::Shutdown);
        // 丢弃未完成的显示请求及其 D-Bus ack，避免 watchdog 在退出过程中重启 UI。
        if let Ok(mut pending) = self.inner.pending_show.lock() {
            let _ = pending.take();
        }
        // 与 launch 使用同一把锁：shutting_down 置位后 launch 不会再拉起新进程。
        let Ok(_guard) = self.inner.launch_lock.lock() else {
            return;
        };
        let slot = self
            .inner
            .child
            .lock()
            .ok()
            .and_then(|mut child| child.take());
        if let Some(slot) = slot {
            // SAFETY: pid 来自刚 spawn 的子进程；信号只影响该进程。
            unsafe {
                libc::kill(slot.pid as i32, libc::SIGTERM);
            }
        }
    }

    pub(crate) fn send_event(&self, event: ServiceCommand) -> bool {
        let Ok(events) = self.inner.events.lock() else {
            return false;
        };
        let Some(conn) = events.as_ref() else {
            return false;
        };
        conn.sender.send(event).is_ok()
    }

    /// 保存新的显示请求；托盘请求没有 ack，不能因此丢掉第二实例正在等待的确认。
    fn store_pending(&self, mut pending: PendingShow) {
        let Ok(mut slot) = self.inner.pending_show.lock() else {
            return;
        };
        if pending.ack.is_none() {
            pending.ack = slot.as_mut().and_then(|old| old.ack.take());
        }
        *slot = Some(pending);
    }

    /// 在后台等待本次显示请求的 deadline；超时则重启 UI，仍失败则放弃。
    fn arm_watchdog(&self, seq: u64) {
        let supervisor = self.clone();
        runtime::handle().spawn(async move {
            loop {
                let deadline = {
                    let Ok(pending) = supervisor.inner.pending_show.lock() else {
                        return;
                    };
                    match pending.as_ref() {
                        Some(pending) if pending.seq == seq => pending.deadline,
                        _ => return,
                    }
                };
                let now = Instant::now();
                if deadline > now {
                    tokio::time::sleep(deadline - now).await;
                    continue;
                }
                if !supervisor.respawn_pending(seq, false) {
                    return;
                }
            }
        });
    }

    /// 超时/子进程提前退出时重启 UI。`force` 表示不等 deadline（子进程刚退出）。
    /// 返回 `true` 表示请求仍在进行，watchdog 应继续等待。
    fn respawn_pending(&self, seq: u64, force: bool) -> bool {
        let launch = {
            let Ok(mut slot) = self.inner.pending_show.lock() else {
                return false;
            };
            let now = Instant::now();
            let (give_up, launch) = match slot.as_mut() {
                None => return false,
                Some(pending) if pending.seq != seq => return false,
                Some(pending) if !force && now < pending.deadline => return true,
                Some(pending) => {
                    if let Some(last) = pending.last_relaunch_at {
                        if now.duration_since(last) < LAUNCH_BACKOFF {
                            // waiter 与 watchdog 撞在一起：只重启一次。
                            pending.deadline = last + LAUNCH_BACKOFF;
                            return true;
                        }
                    }
                    if pending.attempts >= MAX_SHOW_ATTEMPTS {
                        (true, None)
                    } else {
                        pending.attempts += 1;
                        pending.last_relaunch_at = Some(now);
                        pending.deadline = now + LAUNCH_TIMEOUT;
                        (false, Some(pending.launch.clone()))
                    }
                }
            };
            if give_up {
                let _ = slot.take();
                eprintln!("UI 多次重启后仍未显示窗口，放弃本次显示请求");
                return false;
            }
            launch.expect("未放弃时一定有下一次启动参数")
        };

        self.launch(launch, true);
        true
    }

    /// 强制结束当前 UI 子进程；槽位同时清空，等待线程的代际检查会忽略旧进程。
    fn kill_child(&self) {
        let slot = self
            .inner
            .child
            .lock()
            .ok()
            .and_then(|mut child| child.take());
        if let Some(slot) = slot {
            // SAFETY: pid 来自本进程 spawn 的 UI 子进程；SIGKILL 只影响该进程。
            unsafe {
                libc::kill(slot.pid as i32, libc::SIGKILL);
            }
        }
    }

    /// 子进程退出（正常关闭或被杀）后的清理；若仍有显示请求则立即重启。
    fn on_child_exit(&self, generation: u64) {
        let cleared = self.inner.child.lock().ok().is_some_and(|mut child| {
            if child
                .as_ref()
                .is_some_and(|slot| slot.generation == generation)
            {
                *child = None;
                true
            } else {
                false
            }
        });
        if !cleared || self.inner.shutting_down.load(Ordering::Acquire) {
            return;
        }

        let seq = self
            .inner
            .pending_show
            .lock()
            .ok()
            .and_then(|pending| pending.as_ref().map(|pending| pending.seq));
        if let Some(seq) = seq {
            let _ = self.respawn_pending(seq, true);
        }
    }

    /// 记录检查结果：只缓存“可用更新”；手动检查为“已是最新”时清掉缓存，
    /// 自动检查不覆盖/清掉已知的新版本；失败/暂无发布保留缓存。没有 UI 时只写缓存。
    fn report_update(&self, manual: bool, status: UpdateStatus) {
        match &status {
            UpdateStatus::Available { .. } => {
                if let Ok(mut notice) = self.inner.update_notice.lock() {
                    *notice = Some(status.clone());
                }
            }
            // 只有手动检查是用户刚发起的权威结果；自动检查可能早于手动
            // 请求返回，不能用它的旧 UpToDate 清掉刚发现的可用更新。
            UpdateStatus::UpToDate { .. } => {
                if manual {
                    if let Ok(mut notice) = self.inner.update_notice.lock() {
                        *notice = None;
                    }
                }
            }
            UpdateStatus::NoRelease { .. } | UpdateStatus::Failed { .. } => {}
        }
        self.send_event(ServiceCommand::UpdateStatus { manual, status });
    }

    fn attach(&self, sender: mpsc::UnboundedSender<ServiceCommand>) -> u64 {
        let id = self.inner.next_connection.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut events) = self.inner.events.lock() {
            *events = Some(ConnectionState {
                id,
                sender,
                ready: false,
            });
        }
        if let Ok(mut child) = self.inner.child.lock() {
            if let Some(child) = child.as_mut() {
                child.connected = true;
            }
        }
        // 子进程启动期间到达的显示意图在连接建立后补发。
        let pending = self.inner.pending_show.lock().ok().and_then(|pending| {
            pending.as_ref().map(|pending| {
                (
                    pending.seq,
                    pending.launch.token.clone(),
                    pending.launch.open_settings,
                )
            })
        });
        if let Some((seq, token, open_settings)) = pending {
            self.send_event(ServiceCommand::Activate {
                token,
                open_settings,
                seq,
            });
        }
        // 更新检查可能早于 UI 连接完成；缓存中的新版本在这里补发。
        // 事件先进入 channel，ui_session 写完 Snapshot 后才开始消费。
        let notice = self
            .inner
            .update_notice
            .lock()
            .ok()
            .and_then(|notice| notice.clone());
        if let Some(status) = notice {
            self.send_event(ServiceCommand::UpdateStatus {
                manual: false,
                status,
            });
        }
        id
    }

    fn detach(&self, id: u64) -> bool {
        if let Ok(mut events) = self.inner.events.lock() {
            if events.as_ref().is_some_and(|conn| conn.id == id) {
                *events = None;
                return true;
            }
        }
        false
    }

    /// UI 已创建窗口；把等待中的显示请求再留出激活确认时间。
    fn ready(&self, id: u64) {
        if let Ok(mut events) = self.inner.events.lock() {
            if let Some(conn) = events.as_mut() {
                if conn.id == id {
                    conn.ready = true;
                }
            }
        }
        if let Ok(mut pending) = self.inner.pending_show.lock() {
            if let Some(pending) = pending.as_mut() {
                let deadline = Instant::now() + ACTIVATE_ACK_TIMEOUT;
                if deadline > pending.deadline {
                    pending.deadline = deadline;
                }
            }
        }
    }

    /// UI 已处理 `seq` 对应的 Activate：完成显示请求并回复第二实例。
    fn activated(&self, id: u64, seq: u64) {
        let current = self
            .inner
            .events
            .lock()
            .ok()
            .is_some_and(|events| events.as_ref().is_some_and(|conn| conn.id == id));
        if !current {
            return;
        }
        let ack = self.inner.pending_show.lock().ok().and_then(|mut slot| {
            if slot.as_ref().is_some_and(|pending| pending.seq == seq) {
                slot.take().and_then(|pending| pending.ack)
            } else {
                None
            }
        });
        if let Some(ack) = ack {
            let _ = ack.send(());
        }
    }

    /// 拉起 UI 子进程。`replace` 为真时先结束当前子进程；整个过程由
    /// `launch_lock` 串行化，避免并发的重启互相杀掉刚拉起的 UI。
    fn launch(&self, launch: UiLaunch, replace: bool) {
        let Ok(_guard) = self.inner.launch_lock.lock() else {
            return;
        };
        if self.inner.shutting_down.load(Ordering::Acquire) {
            return;
        }
        if replace {
            self.kill_child();
        }
        if let Err(error) = self.spawn_process(launch) {
            eprintln!("拉起 UI 子进程失败: {error}");
        }
    }

    fn spawn_process(&self, launch: UiLaunch) -> std::io::Result<()> {
        let exe = std::env::current_exe()?;
        let mut command = std::process::Command::new(exe);
        command.arg("--ui");
        if let Some(token) = &launch.token {
            command.arg(format!("--token={token}"));
        }
        if launch.open_settings {
            command.arg("--settings");
        }
        // service 自己带了这个标记；子进程必须恢复完整字体系统与 worker 线程。
        command.env_remove("REYALPCISUM_SERVICE");
        let mut child = command.spawn()?;
        let pid = child.id();
        let generation = self.inner.next_child.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut slot) = self.inner.child.lock() {
            *slot = Some(ChildSlot {
                pid,
                generation,
                spawned_at: Instant::now(),
                connected: false,
            });
        }
        // 阻塞 wait 放进独立线程：不留僵尸，也不给 service 增加轮询定时器。
        let supervisor = self.clone();
        if let Err(error) = std::thread::Builder::new()
            .name("reyalpcisum-ui-wait".into())
            .spawn(move || {
                let _ = child.wait();
                supervisor.on_child_exit(generation);
            })
        {
            // 没有回收线程时子进程会变僵尸、slot 也永远不空；终止并清空，避免 tray 失效。
            eprintln!("启动 UI 等待线程失败: {error}");
            // SAFETY: pid 来自刚 spawn 的子进程；信号与 waitpid 只影响该进程。
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
                // 没有 wait 线程回收时，kill 只会让子进程变成僵尸；必须显式 waitpid。
                libc::waitpid(pid as i32, std::ptr::null_mut(), 0);
            }
            if let Ok(mut slot) = self.inner.child.lock() {
                if slot
                    .as_ref()
                    .is_some_and(|slot| slot.generation == generation)
                {
                    *slot = None;
                }
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// socket server
// ---------------------------------------------------------------------------

async fn run(
    mut listener: UnixListener,
    path: PathBuf,
    mut bound: ipc::SocketId,
    host_commands: mpsc::UnboundedSender<PlaybackCommand>,
    control_tx: mpsc::UnboundedSender<UiCommand>,
    player_tx: watch::Sender<PlayerStateIpc>,
    progress_tx: watch::Sender<ProgressIpc>,
    volume_tx: watch::Sender<u32>,
    osd_tx: watch::Sender<bool>,
    ui: Arc<UiSupervisor>,
) -> std::io::Result<()> {
    let mut backoff = Duration::from_millis(50);
    let mut socket_check = tokio::time::interval(SOCKET_CHECK_INTERVAL);
    socket_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        let (accepted, relisten) = tokio::select! {
            accepted = listener.accept() => (Some(accepted), false),
            _ = socket_check.tick() => (None, !ipc::socket_path_is(&path, bound)),
        };

        if let Some(accepted) = accepted {
            match accepted {
                Ok((stream, _)) => {
                    backoff = Duration::from_millis(50);
                    if !ipc::peer_is_same_uid(&stream).unwrap_or(false) {
                        continue;
                    }

                    let host_commands = host_commands.clone();
                    let control_tx = control_tx.clone();
                    let player_tx = player_tx.clone();
                    let progress_tx = progress_tx.clone();
                    let volume_tx = volume_tx.clone();
                    let osd_tx = osd_tx.clone();
                    let ui = ui.clone();
                    tokio::spawn(async move {
                        if let Err(error) = handle_ui(
                            stream,
                            host_commands,
                            control_tx,
                            player_tx,
                            progress_tx,
                            volume_tx,
                            osd_tx,
                            ui,
                        )
                        .await
                        {
                            eprintln!("service UI 连接结束: {error}");
                        }
                    });
                }
                Err(error) => {
                    // 单次 accept 失败（EMFILE/ENFILE/ECONNABORTED 等）不能让 IPC 永久失效。
                    eprintln!("service IPC accept 失败: {error}");
                    tokio::time::sleep(backoff).await;
                    backoff = (backoff * 2).min(Duration::from_secs(1));
                }
            }
        }

        if relisten {
            rebind_socket(&mut listener, &path, &mut bound);
        }
    }
}

fn rebind_socket(listener: &mut UnixListener, path: &Path, bound: &mut ipc::SocketId) {
    match ipc::bind(path) {
        Ok((new_listener, new_id)) => {
            eprintln!("service IPC 重新绑定 {}", path.display());
            *listener = new_listener;
            *bound = new_id;
        }
        Err(error) => eprintln!("service IPC 重新绑定失败: {error}"),
    }
}

async fn handle_ui(
    mut stream: UnixStream,
    host_commands: mpsc::UnboundedSender<PlaybackCommand>,
    control_tx: mpsc::UnboundedSender<UiCommand>,
    player_tx: watch::Sender<PlayerStateIpc>,
    progress_tx: watch::Sender<ProgressIpc>,
    volume_tx: watch::Sender<u32>,
    osd_tx: watch::Sender<bool>,
    ui: Arc<UiSupervisor>,
) -> std::io::Result<()> {
    let version_check: Option<UiCommand> =
        timeout(VERSION_CHECK_TIMEOUT, ipc::read_frame(&mut stream))
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "IPC 版本校验超时"))??;

    // 首帧必须是 VersionCheck，且协议版本一致；否则直接结束这条连接。
    let Some(UiCommand::VersionCheck { protocol_version }) = version_check else {
        return Ok(());
    };

    if protocol_version != PROTOCOL_VERSION {
        return Ok(());
    }

    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let connection = ui.attach(event_tx);
    let cleanup_commands = host_commands.clone();

    let result = ui_session(
        stream,
        host_commands,
        control_tx.clone(),
        player_tx,
        progress_tx,
        volume_tx,
        osd_tx,
        Arc::clone(&ui),
        connection,
        event_rx,
    )
    .await;

    // 任何退出路径（含写错误与 EOF）都要清理连接与 MV 门禁。
    let detached_current = ui.detach(connection);
    let _ = control_tx.send(UiCommand::SetMvActive(false));
    if detached_current {
        // UI 进程退出/关闭到托盘后，心动续拉会话随之结束；
        // 否则重新拉起的 UI 显示心动关闭，而 service 仍在后台续拉。
        let _ = cleanup_commands.send(PlaybackCommand::Heartbeat { playlist_id: None });
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn ui_session(
    stream: UnixStream,
    host_commands: mpsc::UnboundedSender<PlaybackCommand>,
    control_tx: mpsc::UnboundedSender<UiCommand>,
    player_tx: watch::Sender<PlayerStateIpc>,
    progress_tx: watch::Sender<ProgressIpc>,
    volume_tx: watch::Sender<u32>,
    osd_tx: watch::Sender<bool>,
    ui: Arc<UiSupervisor>,
    connection: u64,
    mut event_rx: mpsc::UnboundedReceiver<ServiceCommand>,
) -> std::io::Result<()> {
    let (mut reader, mut writer) = tokio::io::split(stream);

    // 读帧必须由独立任务完成：放进 select! 会在其他分支同时就绪时取消 midway
    // 读取并丢掉已消费的长度头/半帧，导致整条流错位。
    let (command_tx, mut command_rx) = mpsc::unbounded_channel();
    let reader_task = tokio::spawn(async move {
        loop {
            match ipc::read_frame::<_, UiCommand>(&mut reader).await {
                Ok(Some(command)) => {
                    if command_tx.send(command).is_err() {
                        break;
                    }
                }
                _ => break,
            }
        }
    });

    let mut player_rx = player_tx.subscribe();
    let mut progress_rx = progress_tx.subscribe();
    let mut volume_rx = volume_tx.subscribe();
    let mut osd_rx = osd_tx.subscribe();

    let initial_player = player_rx.borrow().clone();
    let mut player_tracker = PlayerDeltaTracker::from_snapshot(&initial_player);
    let snapshot = ServiceCommand::Snapshot {
        player: initial_player,
        progress: *progress_rx.borrow(),
        volume: *volume_rx.borrow(),
        osd_enabled: *osd_rx.borrow(),
    };
    ipc::write_frame(&mut writer, &snapshot).await?;

    loop {
        tokio::select! {
            command = command_rx.recv() => {
                match command {
                    Some(UiCommand::Ready) => ui.ready(connection),
                    Some(UiCommand::Activated { seq }) => ui.activated(connection, seq),
                    Some(UiCommand::Player(command)) => {
                        if host_commands
                            .send(PlaybackCommand::Player(command))
                            .is_err()
                        {
                            break;
                        }
                    }
                    Some(UiCommand::PlayCollection {
                        collection,
                        command,
                    }) => {
                        if host_commands
                            .send(PlaybackCommand::PlayCollection {
                                collection,
                                command,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Some(UiCommand::SetHeartbeat { playlist_id }) => {
                        if host_commands
                            .send(PlaybackCommand::Heartbeat { playlist_id })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Some(UiCommand::Quit) => {
                        let _ = control_tx.send(UiCommand::Quit);
                        break;
                    }
                    Some(UiCommand::Detach) => break,
                    Some(command) => {
                        if control_tx.send(command).is_err() {
                            break;
                        }
                    }
                    // 读任务已结束：UI 进程关闭了连接。
                    None => break,
                }
            }
            event = event_rx.recv() => {
                match event {
                    Some(event) => ipc::write_frame(&mut writer, &event).await?,
                    None => break,
                }
            }
            _ = player_rx.changed() => {
                let full = player_rx.borrow_and_update().clone();
                let player = player_tracker.delta(&full);
                ipc::write_frame(&mut writer, &ServiceCommand::Player(player)).await?;
            }
            _ = progress_rx.changed() => {
                let progress = *progress_rx.borrow_and_update();
                ipc::write_frame(&mut writer, &ServiceCommand::Progress(progress)).await?;
            }
            _ = volume_rx.changed() => {
                let volume = *volume_rx.borrow_and_update();
                ipc::write_frame(&mut writer, &ServiceCommand::Volume(volume)).await?;
            }
            _ = osd_rx.changed() => {
                let osd_enabled = *osd_rx.borrow_and_update();
                ipc::write_frame(&mut writer, &ServiceCommand::OsdEnabled(osd_enabled)).await?;
            }
        }
    }

    // 会话结束时中止读任务，确保 socket 读端也被释放；否则写端关闭后
    // UI 可能一直等不到 EOF。
    reader_task.abort();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{CollectionIdentity, CollectionKind, SharedState};
    use reyalpcisum_core::library::model::{Lyric, LyricLine};
    use reyalpcisum_core::player::model::{LyricState, PlaybackFailureKind, PlaybackState};
    use std::sync::Arc;
    use std::time::Duration;

    fn failures(events: &[PlayerControllerEvent]) -> Vec<(&str, PlaybackFailureKind)> {
        events
            .iter()
            .filter_map(|event| match event {
                PlayerControllerEvent::Failed { message, kind } => Some((message.as_str(), *kind)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn failure_is_projected_after_state_changed() {
        let mut player = PlayerSnapshot::new();
        player.apply(PlayerControllerEvent::Failed {
            message: "boom".to_string(),
            kind: PlaybackFailureKind::Unavailable,
        });
        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Failed("boom".to_string()),
        });

        let events = player_events(&player);
        assert_eq!(
            failures(&events),
            vec![("boom", PlaybackFailureKind::Unavailable)]
        );
        assert!(matches!(
            events.first(),
            Some(PlayerControllerEvent::StateChanged { .. })
        ));
        assert!(matches!(
            events.last(),
            Some(PlayerControllerEvent::Failed { .. })
        ));
    }

    #[test]
    fn failure_survives_follow_up_bus_state() {
        let mut player = PlayerSnapshot::new();
        player.apply(PlayerControllerEvent::Failed {
            message: "boom".to_string(),
            kind: PlaybackFailureKind::Player,
        });
        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Failed("boom".to_string()),
        });
        // 引擎报错后总线还会发收尾状态，投影必须继续带上失败原因。
        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Idle,
        });

        let events = player_events(&player);
        assert_eq!(
            failures(&events),
            vec![("boom", PlaybackFailureKind::Player)]
        );
    }

    #[test]
    fn new_playback_attempt_stops_projecting_failure() {
        let mut player = PlayerSnapshot::new();
        player.apply(PlayerControllerEvent::Failed {
            message: "boom".to_string(),
            kind: PlaybackFailureKind::Network,
        });
        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Failed("boom".to_string()),
        });
        player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: Some(7) });

        let events = player_events(&player);
        assert!(failures(&events).is_empty());
    }

    #[test]
    fn ready_lyric_snapshot_round_trips_through_ipc_and_restores_lines() {
        let lyric = Lyric::new(vec![
            LyricLine::new(Duration::from_secs(1), "第一行"),
            LyricLine::new(Duration::from_secs(2), "第二行"),
        ]);
        let queue = Arc::new(vec![4, 2, 9]);
        let mut player = PlayerSnapshot::new();
        player.apply(PlayerControllerEvent::QueueChanged {
            song_ids: Arc::clone(&queue),
        });
        player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: Some(7) });
        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Playing,
        });
        player.apply(PlayerControllerEvent::LyricChanged {
            state: LyricState::Ready(Arc::new(lyric.clone())),
        });

        let state = player_state(player.revision(), &player);
        assert_eq!(state.song_id, Some(7));
        assert_eq!(
            state.lyric_state,
            Some(LyricState::Ready(Arc::new(lyric.clone())))
        );
        assert!(
            state
                .queue_ids
                .as_ref()
                .is_some_and(|ids| Arc::ptr_eq(ids, &queue)),
            "完整快照必须复用队列 Arc，并携带当前队列"
        );
        assert!(
            !state
                .events
                .iter()
                .any(|event| matches!(event, PlayerControllerEvent::QueueChanged { .. })),
            "队列只通过 queue_ids 字段传递，不能再由事件重放提供"
        );
        assert!(
            !state
                .events
                .iter()
                .any(|event| matches!(event, PlayerControllerEvent::LyricChanged { .. })),
            "歌词只通过显式字段恢复，不能再由事件重放提供"
        );

        let bytes = serde_json::to_vec(&state).unwrap();
        let decoded: PlayerStateIpc = serde_json::from_slice(&bytes).unwrap();

        let mut shared = SharedState::new();
        for event in &decoded.events {
            shared.apply_playback_event(event);
        }
        if let Some(song_ids) = decoded.queue_ids.clone() {
            shared.apply_playback_event(&PlayerControllerEvent::QueueChanged { song_ids });
        }
        shared.apply_lyric_snapshot(
            decoded.song_id,
            decoded.lyric_state.clone().expect("首帧歌词必须完整"),
        );
        assert_eq!(shared.player().song_id(), Some(7));
        assert_eq!(shared.player().queue_ids(), &[4, 2, 9]);
        assert!(shared.player().queue_id_set().contains(&9));
        assert_eq!(shared.player().lyric().lines(), lyric.lines());
        assert_eq!(
            shared.player().lyric_state(),
            &LyricState::Ready(Arc::new(lyric))
        );
    }

    fn full_player_state(
        revision: u64,
        queue: Arc<Vec<u64>>,
        lyric_state: LyricState,
    ) -> PlayerStateIpc {
        PlayerStateIpc {
            revision,
            events: Vec::new(),
            playing_collection: None,
            song_id: Some(7),
            lyric_state: Some(lyric_state),
            queue_ids: Some(queue),
        }
    }

    #[test]
    fn delta_tracker_omits_unchanged_queue_and_lyric() {
        let queue = Arc::new(vec![1, 2, 3]);
        let initial = full_player_state(1, Arc::clone(&queue), LyricState::Loading);
        let mut tracker = PlayerDeltaTracker::from_snapshot(&initial);

        let delta = tracker.delta(&initial);
        assert!(delta.queue_ids.is_none());
        assert!(delta.lyric_state.is_none());
        assert_eq!(delta.revision, 1);
        assert_eq!(delta.song_id, Some(7));

        let next_queue = Arc::new(vec![3, 2, 1]);
        let changed = full_player_state(2, Arc::clone(&next_queue), LyricState::Loading);
        let delta = tracker.delta(&changed);
        let ids = delta.queue_ids.as_ref().expect("队列变化必须发送完整队列");
        assert!(Arc::ptr_eq(ids, &next_queue));
        assert!(delta.lyric_state.is_none());

        let repeated = tracker.delta(&changed);
        assert!(repeated.queue_ids.is_none());
        assert!(repeated.lyric_state.is_none());

        let newer = full_player_state(3, Arc::new(vec![9]), LyricState::Loading);
        assert!(tracker.delta(&newer).queue_ids.is_some());
    }

    #[test]
    fn delta_tracker_detects_lyric_state_changes() {
        let queue = Arc::new(Vec::new());
        let lyric_a = Arc::new(Lyric::new(vec![LyricLine::new(
            Duration::from_secs(1),
            "same",
        )]));
        let lyric_a_copy = Arc::new((*lyric_a).clone());
        let lyric_b = Arc::new(Lyric::new(vec![LyricLine::new(
            Duration::from_secs(1),
            "same",
        )]));
        let mut tracker = PlayerDeltaTracker::from_snapshot(&full_player_state(
            0,
            Arc::clone(&queue),
            LyricState::Loading,
        ));

        let delta = tracker.delta(&full_player_state(
            1,
            Arc::clone(&queue),
            LyricState::Loading,
        ));
        assert!(delta.lyric_state.is_none());

        let delta = tracker.delta(&full_player_state(2, Arc::clone(&queue), LyricState::Empty));
        assert_eq!(delta.lyric_state, Some(LyricState::Empty));

        let delta = tracker.delta(&full_player_state(3, Arc::clone(&queue), LyricState::Empty));
        assert!(delta.lyric_state.is_none());

        let delta = tracker.delta(&full_player_state(
            4,
            Arc::clone(&queue),
            LyricState::Ready(Arc::clone(&lyric_a)),
        ));
        assert!(matches!(
            delta.lyric_state,
            Some(LyricState::Ready(ref arc)) if Arc::ptr_eq(arc, &lyric_a)
        ));

        // 同一个 Arc 未变化；内容相同但不同 Arc 视为变化。
        let delta = tracker.delta(&full_player_state(
            5,
            Arc::clone(&queue),
            LyricState::Ready(Arc::clone(&lyric_a)),
        ));
        assert!(delta.lyric_state.is_none());

        let delta = tracker.delta(&full_player_state(
            6,
            Arc::clone(&queue),
            LyricState::Ready(Arc::clone(&lyric_a_copy)),
        ));
        assert!(matches!(
            delta.lyric_state,
            Some(LyricState::Ready(ref arc)) if Arc::ptr_eq(arc, &lyric_a_copy)
        ));

        let delta = tracker.delta(&full_player_state(
            7,
            Arc::clone(&queue),
            LyricState::Ready(Arc::clone(&lyric_b)),
        ));
        assert!(delta.lyric_state.is_some());

        let delta = tracker.delta(&full_player_state(
            8,
            Arc::clone(&queue),
            LyricState::Failed("first".to_string()),
        ));
        assert_eq!(delta.lyric_state, Some(LyricState::Failed("first".into())));

        let delta = tracker.delta(&full_player_state(
            9,
            Arc::clone(&queue),
            LyricState::Failed("first".to_string()),
        ));
        assert!(delta.lyric_state.is_none());

        let delta = tracker.delta(&full_player_state(
            10,
            Arc::clone(&queue),
            LyricState::Failed("second".to_string()),
        ));
        assert_eq!(delta.lyric_state, Some(LyricState::Failed("second".into())));

        let delta = tracker.delta(&full_player_state(
            11,
            Arc::clone(&queue),
            LyricState::Loading,
        ));
        assert_eq!(delta.lyric_state, Some(LyricState::Loading));
    }

    #[tokio::test]
    async fn reconnect_snapshot_starts_from_full_player_state() {
        let queue = Arc::new(vec![4, 2, 9]);
        let lyric = Lyric::new(vec![LyricLine::new(Duration::from_secs(1), "line")]);
        let initial = full_player_state(
            1,
            Arc::clone(&queue),
            LyricState::Ready(Arc::new(lyric.clone())),
        );
        let (player_tx, _) = watch::channel(initial);
        let (host_tx, _host_rx) = mpsc::unbounded_channel();
        let (control_tx, _control_rx) = mpsc::unbounded_channel();
        let (progress_tx, _) = watch::channel(ProgressIpc::default());
        let (volume_tx, _) = watch::channel(0);
        let (osd_tx, _) = watch::channel(false);
        let ui = Arc::new(UiSupervisor::new());

        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let (client, server) = tokio::net::UnixStream::pair().unwrap();
        let first_task = tokio::spawn(ui_session(
            server,
            host_tx.clone(),
            control_tx.clone(),
            player_tx.clone(),
            progress_tx.clone(),
            volume_tx.clone(),
            osd_tx.clone(),
            Arc::clone(&ui),
            1,
            event_rx,
        ));
        let mut client = client;
        let first: ServiceCommand = ipc::read_frame(&mut client).await.unwrap().unwrap();
        let first = match first {
            ServiceCommand::Snapshot { player, .. } => player,
            other => panic!("unexpected first frame: {other:?}"),
        };
        assert_eq!(first.queue_ids.as_deref(), Some(&*queue));
        assert_eq!(
            first.lyric_state,
            Some(LyricState::Ready(Arc::new(lyric.clone())))
        );
        assert!(!first
            .events
            .iter()
            .any(|event| matches!(event, PlayerControllerEvent::QueueChanged { .. })));

        let next_lyric = Lyric::new(vec![LyricLine::new(Duration::from_secs(2), "next")]);
        let next_lyric_state = LyricState::Ready(Arc::new(next_lyric.clone()));
        player_tx.send_replace(full_player_state(
            2,
            Arc::clone(&queue),
            next_lyric_state.clone(),
        ));
        let frame: ServiceCommand = ipc::read_frame(&mut client).await.unwrap().unwrap();
        let delta = match frame {
            ServiceCommand::Player(player) => player,
            other => panic!("unexpected delta frame: {other:?}"),
        };
        assert!(delta.queue_ids.is_none());
        assert_eq!(delta.lyric_state, Some(next_lyric_state.clone()));

        // 新连接/重连必须重新发送完整快照，不继承旧连接的跟踪状态。
        let (event_tx2, event_rx2) = mpsc::unbounded_channel();
        let (client2, server2) = tokio::net::UnixStream::pair().unwrap();
        let second_task = tokio::spawn(ui_session(
            server2,
            host_tx,
            control_tx,
            player_tx,
            progress_tx,
            volume_tx,
            osd_tx,
            ui,
            2,
            event_rx2,
        ));
        let mut client2 = client2;
        let reconnect: ServiceCommand = ipc::read_frame(&mut client2).await.unwrap().unwrap();
        let reconnect = match reconnect {
            ServiceCommand::Snapshot { player, .. } => player,
            other => panic!("unexpected reconnect frame: {other:?}"),
        };
        assert_eq!(reconnect.queue_ids.as_deref(), Some(&*queue));
        assert_eq!(reconnect.lyric_state, Some(next_lyric_state));
        assert!(!reconnect
            .events
            .iter()
            .any(|event| matches!(event, PlayerControllerEvent::QueueChanged { .. })));

        first_task.abort();
        second_task.abort();
        drop(client);
        drop(client2);
        drop(event_tx);
        drop(event_tx2);
    }

    #[test]
    fn player_state_projects_collection_identity_without_bypassing_ended_check() {
        fn restore(state: &PlayerStateIpc) -> PlayerSnapshot {
            let mut restored = PlayerSnapshot::new();
            for event in &state.events {
                restored.apply(event.clone());
            }
            restored.set_playing_collection(state.playing_collection);
            restored
        }

        let album = CollectionIdentity {
            kind: CollectionKind::Album,
            id: 42,
        };
        let mut player = PlayerSnapshot::new();
        player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: Some(7) });
        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Playing,
        });
        player.set_playing_collection(Some(album));

        let state = player_state(player.revision(), &player);
        assert_eq!(state.playing_collection, Some(album));
        assert_eq!(player.active_playing_collection(), Some(album));
        assert_eq!(restore(&state).active_playing_collection(), Some(album));

        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Ended,
        });
        let state = player_state(player.revision(), &player);
        assert_eq!(state.playing_collection, Some(album));
        assert_eq!(player.active_playing_collection(), None);
        let restored = restore(&state);
        assert_eq!(restored.playing_collection(), Some(album));
        assert_eq!(restored.active_playing_collection(), None);
        assert!(!player.state().is_playing());
    }

    fn bridge_state(revision: u64, position_ms: u64, volume: u32, osd: bool) -> BridgeState {
        BridgeState {
            revision,
            progress: ProgressIpc {
                position_ms,
                duration_ms: 180_000,
            },
            volume,
            osd,
        }
    }

    #[test]
    fn state_bridge_only_rebuilds_player_when_revision_changes() {
        let (player_tx, mut player_rx) = watch::channel(PlayerStateIpc::default());
        let (progress_tx, mut progress_rx) = watch::channel(ProgressIpc::default());
        let (volume_tx, mut volume_rx) = watch::channel(0u32);
        let (osd_tx, mut osd_rx) = watch::channel(false);
        let mut last_revision = None;
        let mut builds = 0;

        let state = bridge_state(1, 1000, 60, true);
        sync_state_bridge(
            state,
            &mut last_revision,
            || {
                builds += 1;
                full_player_state(1, Arc::new(vec![1, 2]), LyricState::Empty)
            },
            &player_tx,
            &progress_tx,
            &volume_tx,
            &osd_tx,
        );
        assert_eq!(last_revision, Some(1));
        assert_eq!(builds, 1);
        assert_eq!(player_rx.borrow().revision, 1);
        assert!(player_rx.has_changed().unwrap());
        player_rx.borrow_and_update();
        assert_eq!(progress_rx.borrow().position_ms, 1000);
        assert!(progress_rx.has_changed().unwrap());
        progress_rx.borrow_and_update();
        assert_eq!(*volume_rx.borrow(), 60);
        assert!(volume_rx.has_changed().unwrap());
        volume_rx.borrow_and_update();
        assert!(*osd_rx.borrow());
        assert!(osd_rx.has_changed().unwrap());
        osd_rx.borrow_and_update();

        // 相同值不重复构造、不重复发送。
        sync_state_bridge(
            state,
            &mut last_revision,
            || {
                builds += 1;
                unreachable!("revision 未变时不应构造完整 player 状态")
            },
            &player_tx,
            &progress_tx,
            &volume_tx,
            &osd_tx,
        );
        assert_eq!(builds, 1);
        assert!(!player_rx.has_changed().unwrap());
        assert!(!progress_rx.has_changed().unwrap());
        assert!(!volume_rx.has_changed().unwrap());
        assert!(!osd_rx.has_changed().unwrap());

        // 仅进度 / 音量 / OSD 变化：各自只在值改变时发送，player 不重建。
        let changed = BridgeState {
            progress: ProgressIpc {
                position_ms: 2000,
                ..state.progress
            },
            volume: 75,
            osd: false,
            ..state
        };
        sync_state_bridge(
            changed,
            &mut last_revision,
            || {
                builds += 1;
                unreachable!("只有进度变化时不应构造完整 player 状态")
            },
            &player_tx,
            &progress_tx,
            &volume_tx,
            &osd_tx,
        );
        assert_eq!(builds, 1);
        assert!(!player_rx.has_changed().unwrap());
        assert!(progress_rx.has_changed().unwrap());
        progress_rx.borrow_and_update();
        assert_eq!(progress_rx.borrow().position_ms, 2000);
        assert!(volume_rx.has_changed().unwrap());
        volume_rx.borrow_and_update();
        assert_eq!(*volume_rx.borrow(), 75);
        assert!(osd_rx.has_changed().unwrap());
        osd_rx.borrow_and_update();
        assert!(!*osd_rx.borrow());

        // revision 变化才重建并替换完整快照。
        let next = bridge_state(2, 2000, 75, false);
        sync_state_bridge(
            next,
            &mut last_revision,
            || {
                builds += 1;
                full_player_state(2, Arc::new(vec![3]), LyricState::Empty)
            },
            &player_tx,
            &progress_tx,
            &volume_tx,
            &osd_tx,
        );
        assert_eq!(last_revision, Some(2));
        assert_eq!(builds, 2);
        assert!(player_rx.has_changed().unwrap());
        assert_eq!(player_rx.borrow().revision, 2);
        assert!(!progress_rx.has_changed().unwrap());
        assert!(!volume_rx.has_changed().unwrap());
        assert!(!osd_rx.has_changed().unwrap());
    }

    #[tokio::test]
    async fn state_bridge_wake_keeps_permit_between_read_and_wait() {
        let wake = StateBridgeWake::new();
        // 读取完成之后、开始等待之前到达的通知仍保留许可。
        let notified = wake.notified();
        wake.notify();
        tokio::time::timeout(Duration::from_secs(1), notified)
            .await
            .expect("读取与等待之间的通知不能丢失");

        // 连续多次写入合并为一个待处理许可，不积压重复唤醒。
        wake.notify();
        wake.notify();
        tokio::time::timeout(Duration::from_secs(1), wake.notified())
            .await
            .expect("待处理许可应立即可用");
        assert!(
            tokio::time::timeout(Duration::from_millis(20), wake.notified())
                .await
                .is_err(),
            "多次写入只保留一个许可，不能留下额外唤醒"
        );
    }
}
