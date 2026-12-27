//! 跨窗口长寿命宿主：播放控制器与托盘服务不随主窗口重建而停止。
//!
//! Wayland 上从托盘恢复窗口需要 activation token：已有窗口时注入 token 后激活，
//! 窗口已关闭到托盘时重建；播放和托盘任务必须留在窗口之外。

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{App, AppContext as _, Entity, Task, WeakEntity, WindowHandle, WindowId};
use reyalpcisum_core::service::dto::AudioQuality;
use reyalpcisum_core::service::music::MusicService;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::Notify;

use reyalpcisum_core::library::queue::RepeatMode;
use reyalpcisum_core::player::controller::{PlayerControllerCommand, PlayerControllerEvent};

use super::close_action::CloseAction;
use super::close_dialog::{self, CloseDialogRequest};
use super::playback::{self, PlaybackCommand};
use super::state::{
    osd_frame, CollectionIdentity, NavPage, ProgressState, SharedState, ThemeChoice,
};
use super::volume::VolumeState;
use super::{runtime, tray, AppShell};
use crate::instance::{self, ShowRequest};
use crate::process::protocol::service_ui::{LyricsConfigIpc, UiCommand};
use crate::process::service::{StateBridgeWake, UiSupervisor};
use crate::process::ui::HostIpc;

/// 所有任务共用的当前窗口引用；新窗口创建时替换，旧窗口失效后由 GPUI 拒绝更新。
pub type ActiveView = Arc<Mutex<Option<WeakEntity<AppShell>>>>;

#[derive(Clone)]
pub struct AppHost {
    pub active_view: ActiveView,
    pub(crate) commands: UnboundedSender<PlaybackCommand>,
    pub service: MusicService,
    pub shared: Entity<SharedState>,
    /// 高频播放进度与低频共享状态分开，避免进度更新重绘整个主窗口。
    pub progress: Entity<ProgressState>,
    /// 音量交互状态：拖动期间只失效音量视图，不重建整棵界面。
    pub volume: Entity<VolumeState>,
    /// MV 覆盖层打开时为真；音乐控制器据此拒绝启动音频，避免与 MV 叠音。
    pub mv_active: Arc<AtomicBool>,
    close_dialog_commands: UnboundedSender<CloseDialogRequest>,
    close_dialog_open: Arc<AtomicBool>,
    dialog_window: Arc<Mutex<Option<WindowId>>>,
    /// D-Bus bus name 所有权；`quit` 最先释放它。
    instance: Arc<instance::InstanceGuard>,
    /// 仅 service 模式持有；UI 子进程不创建第二份托盘。
    tray: Option<Arc<Mutex<tray::AppTray>>>,
    /// 仅 service 模式持有：拉起、激活与关闭 UI 子进程。
    ui: Option<Arc<UiSupervisor>>,
    /// 仅 UI 子进程持有：向 service 发送命令与状态。
    ipc: Option<Arc<HostIpc>>,
    /// IPC 快照版本；重复 revision 直接丢弃。
    pub(crate) player_revision: Arc<AtomicU64>,
    /// OSD 开关或拖动预览变化时唤醒播放循环；`Notify` 自动合并连续唤醒。
    osd_wakeup: Arc<Notify>,
    /// 共享快照 / 进度 / 音量 / OSD 写入后唤醒 service 状态桥任务。
    pub(crate) state_bridge: StateBridgeWake,
    /// 每次 OSD 开关自增；播放循环据此判断需要完整重推时间轴。
    osd_epoch: Arc<AtomicU64>,
    /// 本进程内已自动强制重拉过歌词的歌曲 ID（仅用于失败态每首歌重试一次）。
    auto_reload_lyric_attempted: Arc<Mutex<HashSet<u64>>>,
}

impl AppHost {
    /// service 进程：托盘/播放/OSD 常驻，主窗口由 `UiSupervisor` 拉起的子进程提供。
    pub(crate) fn start_service(
        service: MusicService,
        shared: Entity<SharedState>,
        progress: Entity<ProgressState>,
        instance: Arc<instance::InstanceGuard>,
        show_requests: Option<UnboundedReceiver<ShowRequest>>,
        ui: Arc<UiSupervisor>,
        cx: &mut App,
    ) -> Self {
        let host = Self::build(service, shared, progress, instance, show_requests, ui, cx);
        // OSD 只属于 service 进程；必须在 `service::start` 读取首帧
        // 快照前恢复，UI 子进程才能拿到 osd_enabled=true。
        if super::settings_store::desktop_lyrics_should_start() {
            host.set_desktop_lyrics(cx, true);
        }
        // 本次启动后的实际状态写为最近状态；开启失败时同样记录 false。
        if host.ipc.is_none() {
            super::settings_store::save_desktop_lyrics_last_enabled(
                host.shared.read(cx).osd_enabled(),
            );
        }
        spawn_bus_watchdog(host.clone(), cx);
        host
    }

    fn build(
        service: MusicService,
        shared: Entity<SharedState>,
        progress: Entity<ProgressState>,
        instance: Arc<instance::InstanceGuard>,
        show_requests: Option<UnboundedReceiver<ShowRequest>>,
        ui: Arc<UiSupervisor>,
        cx: &mut App,
    ) -> Self {
        let active_view = Arc::new(Mutex::new(None));
        let (commands, command_rx) = mpsc::unbounded_channel();
        let volume = cx.new(|_| VolumeState::new(commands.clone()));
        let (tray_commands, tray_rx) = mpsc::unbounded_channel();
        let (close_dialog_commands, _close_dialog_rx) = mpsc::unbounded_channel();
        let osd_wakeup = Arc::new(Notify::new());
        let osd_epoch = Arc::new(AtomicU64::new(0));
        let tray = Arc::new(Mutex::new(tray::AppTray::start(
            tray_commands.clone(),
            super::settings_store::tray_theme(),
        )));
        let playback_ui = Arc::clone(&ui);
        let host = Self {
            active_view: active_view.clone(),
            commands,
            service,
            shared,
            progress,
            volume: volume.clone(),
            mv_active: Arc::new(AtomicBool::new(false)),
            close_dialog_commands,
            close_dialog_open: Arc::new(AtomicBool::new(false)),
            dialog_window: Arc::new(Mutex::new(None)),
            instance,
            tray: Some(Arc::clone(&tray)),
            ui: Some(ui),
            ipc: None,
            player_revision: Arc::new(AtomicU64::new(0)),
            osd_wakeup: Arc::clone(&osd_wakeup),
            state_bridge: StateBridgeWake::new(),
            osd_epoch: Arc::clone(&osd_epoch),
            auto_reload_lyric_attempted: Arc::new(Mutex::new(HashSet::new())),
        };

        spawn_playback(
            host.service.clone(),
            active_view,
            host.shared.clone(),
            host.progress.clone(),
            volume,
            tray,
            command_rx,
            osd_wakeup,
            osd_epoch,
            Arc::clone(&host.mv_active),
            playback_ui,
            host.state_bridge.clone(),
            cx,
        );
        spawn_tray(host.clone(), tray_rx, cx);
        if let Some(requests) = show_requests {
            spawn_instance_requests(host.clone(), requests, cx);
        }
        if let Some(osd_close_rx) = reyalpcisum_desktop_lyrics::take_close_receiver() {
            spawn_osd_close(host.clone(), osd_close_rx, cx);
        }
        if let Some(osd_events) = reyalpcisum_desktop_lyrics::take_event_receiver() {
            spawn_osd_events(host.clone(), osd_events, cx);
        }
        host
    }

    /// UI 子进程：只持有窗口需要的实体，播放命令与状态全部经 IPC 转发。
    pub(crate) fn start_remote(
        service: MusicService,
        shared: Entity<SharedState>,
        progress: Entity<ProgressState>,
        initial: crate::process::ui::Snapshot,
        ipc: Arc<HostIpc>,
        cx: &mut App,
    ) -> Self {
        let (commands, mut command_rx) = mpsc::unbounded_channel();
        let volume = cx.new(|_| VolumeState::new(commands.clone()));
        let (close_dialog_commands, close_dialog_rx) = mpsc::unbounded_channel();
        let host = Self {
            active_view: Arc::new(Mutex::new(None)),
            commands,
            service,
            shared: shared.clone(),
            progress: progress.clone(),
            volume: volume.clone(),
            mv_active: Arc::new(AtomicBool::new(false)),
            close_dialog_commands,
            close_dialog_open: Arc::new(AtomicBool::new(false)),
            dialog_window: Arc::new(Mutex::new(None)),
            instance: Arc::new(instance::InstanceGuard::disabled()),
            tray: None,
            ui: None,
            ipc: Some(Arc::clone(&ipc)),
            player_revision: Arc::new(AtomicU64::new(initial.player.revision)),
            osd_wakeup: Arc::new(Notify::new()),
            state_bridge: StateBridgeWake::new(),
            osd_epoch: Arc::new(AtomicU64::new(0)),
            auto_reload_lyric_attempted: Arc::new(Mutex::new(HashSet::new())),
        };

        // 首帧快照只写一次实体，窗口创建时立即是 service 的实时状态。
        // 事件先恢复 UI 本地副作用，队列与歌词最后以显式字段为最终真值。
        let events = initial.player.events.clone();
        let queue_ids = initial.player.queue_ids.clone();
        let song_id = initial.player.song_id;
        let lyric_state = initial.player.lyric_state.clone();
        shared.update(cx, |shared, _| {
            for event in &events {
                shared.apply_playback_event(event);
            }
            if let Some(song_ids) = queue_ids {
                shared.apply_playback_event(&PlayerControllerEvent::QueueChanged { song_ids });
            }
            if let Some(lyric_state) = lyric_state {
                shared.apply_lyric_snapshot(song_id, lyric_state);
            }
            shared.set_playing_collection(initial.player.playing_collection);
            shared.set_osd_enabled(initial.osd_enabled);
        });
        let extrapolating = shared.read(cx).player().progress_running();
        progress.update(cx, |progress, cx| {
            progress.apply(&PlayerControllerEvent::PositionChanged {
                position: std::time::Duration::from_millis(initial.progress.position_ms),
            });
            progress.apply(&PlayerControllerEvent::DurationChanged {
                duration: std::time::Duration::from_millis(initial.progress.duration_ms),
            });
            progress.set_extrapolating(extrapolating, std::time::Instant::now());
            cx.notify();
        });
        volume.update(cx, |volume, cx| volume.apply_returned(initial.volume, cx));

        let outbound = Arc::clone(&ipc);
        let task = cx.spawn(async move |_| {
            while let Some(command) = runtime::scope(command_rx.recv()).await {
                let command = match command {
                    PlaybackCommand::Player(command) => UiCommand::Player(command),
                    PlaybackCommand::PlayCollection {
                        collection,
                        command,
                    } => UiCommand::PlayCollection {
                        collection,
                        command,
                    },
                    PlaybackCommand::Heartbeat { playlist_id } => {
                        UiCommand::SetHeartbeat { playlist_id }
                    }
                };
                outbound.send(command);
            }
        });
        keep_alive(task);

        spawn_close_dialog(host.clone(), close_dialog_rx, cx);
        host
    }

    pub fn bind_view(&self, view: WeakEntity<AppShell>) {
        if let Ok(mut active) = self.active_view.lock() {
            *active = Some(view);
        }
    }

    /// 托盘主题选择：service 自行解析并更新托盘，UI 只把选择转给 service。
    pub fn tray_set_theme(&self, choice: ThemeChoice) {
        if let Some(tray) = &self.tray {
            if let Ok(mut tray) = tray.lock() {
                tray.set_theme(choice);
            }
            return;
        }
        if let Some(ipc) = &self.ipc {
            ipc.send(UiCommand::SetTrayTheme(choice));
        }
    }

    /// 同步当前曲目的收藏状态，控制托盘“加入喜欢”项是否可点。
    pub fn tray_set_favorite(&self, favorited: bool) {
        if let Some(tray) = &self.tray {
            if let Ok(tray) = tray.lock() {
                tray.set_favorite(favorited);
            }
        } else if let Some(ipc) = &self.ipc {
            ipc.send(UiCommand::SetLiked(favorited));
        }
    }

    /// 同步桌面歌词勾选态；只写菜单缓存，不触碰视图，无主窗口时同样生效。
    pub fn tray_set_osd_enabled(&self, enabled: bool) {
        if let Some(tray) = &self.tray {
            if let Ok(mut tray) = tray.lock() {
                tray.set_osd_enabled(enabled);
            }
        }
    }

    /// 语言切换后刷新托盘菜单文案。
    pub fn tray_refresh_labels(&self) {
        if let Some(tray) = &self.tray {
            if let Ok(tray) = tray.lock() {
                tray.refresh_labels();
            }
        } else if let Some(ipc) = &self.ipc {
            ipc.send(UiCommand::SetLocale(gpui::component::locale().to_string()));
        }
    }

    pub fn tray_shutdown(&self) {
        if let Some(tray) = &self.tray {
            if let Ok(tray) = tray.lock() {
                tray.shutdown();
            }
        }
    }

    pub fn close_dialog_is_open(&self) -> bool {
        self.close_dialog_open.load(Ordering::Acquire)
    }

    /// 关闭询问窗口；主窗口关闭时也会调用，保证它不会成为孤儿窗口。
    pub fn close_dialog_window(&self, cx: &mut App) {
        let id = self
            .dialog_window
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        self.close_dialog_open.store(false, Ordering::Relaxed);
        if let Some(id) = id {
            let handle = WindowHandle::<close_dialog::CloseDialogView>::new(id);
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    /// 标题栏关闭：弹出独立确认窗口，避免重复创建。
    pub fn open_close_dialog(&self, cx: &mut App) {
        if self
            .close_dialog_open
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let host = self.clone();
        let open = close_dialog::open(
            cx,
            self.close_dialog_commands.clone(),
            self.close_dialog_open.clone(),
        );
        let task = cx.spawn(async move |cx| match open.await {
            Ok(handle) => {
                if host.close_dialog_open.load(Ordering::Acquire) {
                    if let Ok(mut dialog) = host.dialog_window.lock() {
                        *dialog = Some(handle.window_id());
                    }
                } else {
                    // 窗口打开期间主窗口/进程已收尾：丢弃迟到的确认窗口。
                    let _ = cx.update(|cx| {
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    });
                }
            }
            Err(_) => host.close_dialog_open.store(false, Ordering::Relaxed),
        });
        task.detach();
    }

    /// 从播放条切换 X11/XWayland 桌面歌词 OSD。
    pub fn toggle_desktop_lyrics(&self, cx: &mut App) {
        let enabled = self.shared.read(cx).osd_enabled();
        if let Some(ipc) = &self.ipc {
            // OSD 窗口在 service 进程，UI 只发开关意图。
            ipc.send(UiCommand::SetOsdEnabled(!enabled));
            return;
        }
        self.set_desktop_lyrics(cx, !enabled);
    }

    /// 唯一 OSD 开关实现：真正创建/销毁 OSD 并回写共享状态。
    pub(crate) fn set_desktop_lyrics(&self, cx: &mut App, enabled: bool) {
        if enabled == self.shared.read(cx).osd_enabled() {
            return;
        }
        if !enabled {
            reyalpcisum_desktop_lyrics::disable();
            self.set_osd_enabled(cx, false);
            return;
        }
        let frame = osd_frame(self.shared.read(cx), self.progress.read(cx));
        match reyalpcisum_desktop_lyrics::enable(frame, super::i18n::osd_hints()) {
            Ok(()) => {
                self.set_osd_enabled(cx, true);
                self.load_current_lyric_on_open(cx);
            }
            Err(error) => {
                eprintln!("Open desktop lyrics failed: {error}");
                self.set_osd_enabled(cx, false);
            }
        }
    }

    /// 开启桌面歌词时按需加载当前歌曲歌词：`Empty` 命中缓存或请求，`Failed` 每首歌重试一次。
    fn load_current_lyric_on_open(&self, cx: &mut App) {
        let (song_id, lyric_state) = {
            let shared = self.shared.read(cx);
            let player = shared.player();
            (player.song_id(), player.lyric_state().clone())
        };
        let decision = {
            let mut attempted = self
                .auto_reload_lyric_attempted
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            crate::player::auto_load_lyric_on_open(song_id, &lyric_state, &mut attempted)
        };
        if let Some((song_id, force)) = decision {
            self.send_command(PlayerControllerCommand::ReloadLyric { song_id, force });
        }
    }

    pub(crate) fn set_osd_enabled(&self, cx: &mut App, enabled: bool) {
        let changed = self.shared.update(cx, |shared, cx| {
            let changed = shared.osd_enabled() != enabled;
            shared.set_osd_enabled(enabled);
            cx.notify();
            changed
        });
        if changed {
            self.state_bridge.notify();
        }
        // 单一真源在 `SharedState`：所有入口（托盘 / 播放条 / OSD 关闭）
        // 都经这里写入，并统一回写托盘勾选态。
        self.tray_set_osd_enabled(enabled);
        // 最近状态只由 service 写入；UI 子进程不得覆盖 service 的记录。
        if self.ipc.is_none() {
            super::settings_store::save_desktop_lyrics_last_enabled(enabled);
        }
        self.osd_epoch.fetch_add(1, Ordering::AcqRel);
        self.osd_wakeup.notify_one();
    }

    /// 拖动进度预览时让 OSD 时钟立即跟随，不必等兜底 tick。
    pub fn wake_osd(&self) {
        self.osd_wakeup.notify_one();
    }

    /// 播放命令统一走同一有序通道；service 进程直接交给播放循环，UI 进程转发给 service。
    pub fn send_command(&self, command: PlayerControllerCommand) {
        let _ = self.commands.send(PlaybackCommand::Player(command));
    }

    /// 从封面卡启动合集：把合集身份与队列播放命令作为同一有序批次交给 service。
    pub(crate) fn play_collection(
        &self,
        collection: CollectionIdentity,
        command: PlayerControllerCommand,
    ) {
        let _ = self.commands.send(PlaybackCommand::PlayCollection {
            collection,
            command,
        });
    }

    /// 同步心动续拉状态；与播放命令共用通道，保证 ReorderQueue 之后才开启。
    pub fn set_heartbeat(&self, playlist_id: Option<u64>) {
        let _ = self
            .commands
            .send(PlaybackCommand::Heartbeat { playlist_id });
    }

    /// 登录/登出/刷新后 cookie 已写入；通知 service 重新加载会话。
    pub fn sync_session(&self) {
        if let Some(ipc) = &self.ipc {
            ipc.send(UiCommand::SyncSession);
        }
    }

    /// 设置页请求更新检查：只有 UI 子进程有 IPC 写端，service 不直接调用。
    pub fn check_updates(&self) -> bool {
        let Some(ipc) = &self.ipc else {
            return false;
        };
        ipc.send(UiCommand::CheckUpdate);
        true
    }

    /// 收藏状态写入：UI 进程把最终值同步给 service 的托盘与 OSD。
    pub fn set_liked(&self, liked: bool) {
        reyalpcisum_desktop_lyrics::set_liked(liked);
        if let Some(ipc) = &self.ipc {
            ipc.send(UiCommand::SetLiked(liked));
        }
        if let Some(tray) = &self.tray {
            if let Ok(tray) = tray.lock() {
                tray.set_favorite(liked);
            }
        }
    }

    /// 系统明暗：OSD 的 auto 主题跟随它，渲染路径每帧调用。
    pub fn set_system_dark(&self, dark: bool) {
        reyalpcisum_desktop_lyrics::set_system_dark(dark);
        if let Some(ipc) = &self.ipc {
            ipc.send(UiCommand::SetSystemDark(dark));
        }
    }

    /// 音质同时影响 UI 自己的浏览请求与 service 的播放地址解析。
    pub fn set_audio_quality(&self, quality: AudioQuality) {
        self.service.set_audio_quality(quality);
        if let Some(ipc) = &self.ipc {
            ipc.send(UiCommand::SetAudioQuality(quality));
        }
    }

    /// 设置页改动桌面歌词外观后，把完整快照推给 service。
    pub fn sync_lyrics_config(&self) {
        let Some(ipc) = &self.ipc else {
            return;
        };
        let rgba = |color: (u8, u8, u8, u8)| [color.0, color.1, color.2, color.3];
        ipc.send(UiCommand::SetLyricsConfig(LyricsConfigIpc {
            theme: reyalpcisum_desktop_lyrics::theme(),
            opacity: reyalpcisum_desktop_lyrics::opacity(),
            base: rgba(reyalpcisum_desktop_lyrics::base_color()),
            active: rgba(reyalpcisum_desktop_lyrics::active_color()),
            display_mode: reyalpcisum_desktop_lyrics::display_mode(),
            two_line_style: reyalpcisum_desktop_lyrics::two_line_style(),
            font_size: reyalpcisum_desktop_lyrics::font_size() as u8,
            transparent_guide: reyalpcisum_desktop_lyrics::transparent_guide(),
            transparent_guide_color: reyalpcisum_desktop_lyrics::transparent_guide_color(),
        }));
    }

    /// MV 开关：UI 与 service 共享同一道音乐门禁。
    pub fn set_mv_active(&self, active: bool) {
        self.mv_active.store(active, Ordering::Relaxed);
        if let Some(ipc) = &self.ipc {
            ipc.send(UiCommand::SetMvActive(active));
        }
    }

    /// 托盘“加入喜欢”：动作本身需要 UI 的喜欢列表与登录态。
    pub(crate) fn add_favorite(&self) {
        if let Some(ui) = &self.ui {
            ui.toggle_like();
        }
    }

    /// 托盘/第二实例/OSD 的“显示窗口”统一入口。
    pub(crate) fn request_show(
        &self,
        token: Option<String>,
        nav: Option<NavPage>,
        ack: Option<tokio::sync::oneshot::Sender<()>>,
    ) {
        if let Some(ui) = &self.ui {
            ui.show(token, nav == Some(NavPage::Profile), ack);
        }
    }

    /// UI 已处理 `seq` 对应的激活请求，回传确认。
    pub(crate) fn activated(&self, seq: u64) {
        if let Some(ipc) = &self.ipc {
            ipc.activated(seq);
        }
    }

    /// 退出：先释放 bus name，再停托盘和 OSD，最后结束进程。
    pub fn quit(&self, cx: &mut App) {
        // UI 子进程只负责通知 service；播放器/托盘由 service 统一收尾。
        if let Some(ipc) = &self.ipc {
            ipc.send_blocking(UiCommand::Quit);
            cx.quit();
            return;
        }
        // 第一优先：让新启动看到 name 已释放并成为新主实例，
        // 而不是把请求交给正在死亡的实例。
        self.instance.release();
        self.mv_active.store(false, Ordering::Relaxed);
        reyalpcisum_desktop_lyrics::disable();
        self.close_dialog_window(cx);
        self.tray_shutdown();
        if let Some(ui) = &self.ui {
            ui.shutdown();
        }
        cx.quit();
    }

    /// 最小化到托盘：UI 子进程通知 service 后直接退出，由内核回收全部 GUI 内存。
    pub fn close_main_window(&self, cx: &mut App) {
        // service 自身没有窗口；这里只应在 UI 子进程调用。
        let Some(ipc) = &self.ipc else {
            return;
        };
        ipc.send_blocking(UiCommand::Detach);
        cx.quit();
    }
}

/// 任务需要活到进程结束；只启动一次，故意泄漏句柄。
fn keep_alive(task: Task<()>) {
    std::mem::forget(task);
}

#[allow(clippy::too_many_arguments)]
fn spawn_playback(
    service: MusicService,
    view: ActiveView,
    shared: Entity<SharedState>,
    progress: Entity<ProgressState>,
    volume: Entity<VolumeState>,
    tray: Arc<Mutex<tray::AppTray>>,
    commands: UnboundedReceiver<PlaybackCommand>,
    osd_wakeup: Arc<Notify>,
    osd_epoch: Arc<AtomicU64>,
    mv_active: Arc<AtomicBool>,
    ui: Arc<UiSupervisor>,
    state_bridge: StateBridgeWake,
    cx: &mut App,
) {
    let task = cx.spawn(async move |cx| {
        playback::run(
            service,
            view,
            shared,
            progress,
            volume,
            tray,
            commands,
            osd_wakeup,
            osd_epoch,
            mv_active,
            ui,
            state_bridge,
            cx,
        )
        .await;
    });
    keep_alive(task);
}

fn spawn_tray(host: AppHost, mut commands: UnboundedReceiver<tray::TrayCommand>, cx: &mut App) {
    let task = cx.spawn(async move |cx| {
        while let Some(command) = runtime::scope(commands.recv()).await {
            match command {
                tray::TrayCommand::ShowMainWindow { token } => {
                    host.request_show(token, None, None);
                }
                // 托盘 Quit 是明确的退出意图：直接收尾进程，不弹关窗确认窗。
                tray::TrayCommand::Quit => {
                    let _ = cx.update(|cx| host.quit(cx));
                }
                // 播放命令不依赖主窗口：托盘常驻时也要立即下发。
                tray::TrayCommand::TogglePlayback => {
                    let has_song =
                        cx.update(|cx| host.shared.read(cx).player().song_id().is_some());
                    if has_song {
                        host.send_command(PlayerControllerCommand::TogglePlayPause);
                    }
                }
                tray::TrayCommand::Previous => {
                    host.send_command(PlayerControllerCommand::Previous);
                }
                tray::TrayCommand::Next => {
                    host.send_command(PlayerControllerCommand::Next);
                }
                tray::TrayCommand::ToggleRepeat => {
                    let mode = cx.update(|cx| match host.shared.read(cx).player().repeat() {
                        RepeatMode::None => RepeatMode::All,
                        RepeatMode::All => RepeatMode::One,
                        RepeatMode::One => RepeatMode::None,
                    });
                    host.send_command(PlayerControllerCommand::SetRepeat { mode });
                }
                tray::TrayCommand::AddFavorite => {
                    host.add_favorite();
                }
                // 桌面歌词不依赖主窗口：窗口关闭到托盘时也必须生效。
                tray::TrayCommand::ToggleDesktopLyrics => {
                    let _ = cx.update(|cx| host.toggle_desktop_lyrics(cx));
                }
            }
        }
    });
    keep_alive(task);
}

/// session bus 重启会关闭 D-Bus 连接；此时 name、托盘与 MPRIS 都已失效。
/// 只重新申请 name 会留下一个没有托盘、无法恢复的半残进程，所以直接优雅退出，
/// 由下一次启动重新拉起完整的 service。
fn spawn_bus_watchdog(host: AppHost, cx: &mut App) {
    let task = cx.spawn(async move |cx| loop {
        cx.background_executor().timer(Duration::from_secs(5)).await;
        if host.instance.is_closed() {
            eprintln!("session bus 连接已断开，退出 service");
            // 托盘自身的 D-Bus 连接也已失效，走完整 quit 可能卡在托盘关闭上；
            // 直接结束 UI 子进程并退出主循环即可。
            if let Some(ui) = &host.ui {
                ui.shutdown();
            }
            cx.update(|cx| cx.quit());
            break;
        }
    });
    keep_alive(task);
}

/// OSD 右上角叉按钮点击后，主程序停止 OSD 线程并同步开关状态。
/// 接收器是异步通道：OSD 未开启时任务挂起，不产生 50ms 轮询。
fn spawn_osd_events(
    host: AppHost,
    mut rx: UnboundedReceiver<reyalpcisum_desktop_lyrics::OsdEvent>,
    cx: &mut App,
) {
    use reyalpcisum_desktop_lyrics::OsdEvent;

    let task = cx.spawn(async move |cx| {
        while let Some(event) = runtime::scope(rx.recv()).await {
            let _ = cx.update(|cx| match event {
                OsdEvent::Prev => {
                    host.send_command(PlayerControllerCommand::Previous);
                }
                OsdEvent::Next => {
                    host.send_command(PlayerControllerCommand::Next);
                }
                OsdEvent::PlayPause => {
                    host.send_command(PlayerControllerCommand::TogglePlayPause);
                }
                OsdEvent::ToggleLike => {
                    host.add_favorite();
                }
                OsdEvent::OpenSettings => {
                    host.request_show(None, Some(super::state::NavPage::Profile), None);
                }
                OsdEvent::Close => {
                    reyalpcisum_desktop_lyrics::disable();
                    host.set_osd_enabled(cx, false);
                }
                OsdEvent::ToggleLock | OsdEvent::TogglePassthrough => {}
            });
        }
    });
    keep_alive(task);
}

fn spawn_osd_close(host: AppHost, mut rx: UnboundedReceiver<()>, cx: &mut App) {
    let task = cx.spawn(async move |cx| {
        while runtime::scope(rx.recv()).await.is_some() {
            let _ = cx.update(|cx| {
                reyalpcisum_desktop_lyrics::disable();
                host.set_osd_enabled(cx, false);
            });
        }
    });
    keep_alive(task);
}

fn spawn_close_dialog(
    host: AppHost,
    mut commands: UnboundedReceiver<CloseDialogRequest>,
    cx: &mut App,
) {
    let task = cx.spawn(async move |cx| {
        while let Some(request) = runtime::scope(commands.recv()).await {
            host.close_dialog_open.store(false, Ordering::Relaxed);
            let preference = if request.remember {
                request.action
            } else {
                CloseAction::Ask
            };
            preference.save();
            let view = host.active_view.lock().ok().and_then(|guard| guard.clone());
            if let Some(view) = view {
                let _ = view.update_in(cx, |view, window, cx| {
                    view.apply_close_preference(preference, window, cx);
                });
            }

            match request.action {
                CloseAction::Quit => cx.update(|cx| host.quit(cx)),
                CloseAction::Minimize => cx.update(|cx| host.close_main_window(cx)),
                CloseAction::Ask => {}
            }
        }
    });
    keep_alive(task);
}

/// 第二次启动由桌面图标 exec 的进程把显示请求转交到这里。
fn spawn_instance_requests(
    host: AppHost,
    mut requests: UnboundedReceiver<ShowRequest>,
    cx: &mut App,
) {
    let task = cx.spawn(async move |_| {
        while let Some(request) = runtime::scope(requests.recv()).await {
            // 窗口确认激活后才回应 D-Bus，发起方据此决定是退出还是重试。
            host.request_show(request.token, None, Some(request.ack));
        }
    });
    keep_alive(task);
}
