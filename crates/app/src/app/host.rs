//! 跨窗口长寿命宿主：播放控制器与托盘服务不随主窗口重建而停止。
//!
//! Wayland 上从托盘恢复窗口需要 activation token：已有窗口时注入 token 后激活，
//! 窗口已关闭到托盘时重建；播放和托盘任务必须留在窗口之外。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{App, AppContext as _, Entity, Task, WeakEntity, WindowHandle, WindowId};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::sync::Notify;

use reyalpcisum_core::library::queue::RepeatMode;
use reyalpcisum_core::player::controller::PlayerControllerCommand;
use reyalpcisum_core::service::music::MusicService;

use super::close_action::CloseAction;
use super::close_dialog::{self, CloseDialogRequest};
use super::single_instance::{self, ShowRequest};
use super::state::{osd_frame, NavPage, ProgressState, SharedState};
use super::volume::VolumeState;
use super::{open_main_window, playback, runtime, tray, AppView};

/// 所有任务共用的当前窗口引用；新窗口创建时替换，旧窗口失效后由 GPUI 拒绝更新。
pub type ActiveView = Arc<Mutex<Option<WeakEntity<AppView>>>>;

#[derive(Clone)]
pub struct AppHost {
    pub active_view: ActiveView,
    pub commands: UnboundedSender<PlayerControllerCommand>,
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
    instance: Arc<single_instance::InstanceGuard>,
    tray: Arc<Mutex<tray::AppTray>>,
    /// OSD 开关或拖动预览变化时唤醒播放循环；`Notify` 自动合并连续唤醒。
    osd_wakeup: Arc<Notify>,
    /// 每次 OSD 开关自增；播放循环据此判断需要完整重推时间轴。
    osd_epoch: Arc<AtomicU64>,
}

impl AppHost {
    pub fn start(
        service: MusicService,
        shared: Entity<SharedState>,
        progress: Entity<ProgressState>,
        instance: Arc<single_instance::InstanceGuard>,
        show_requests: Option<UnboundedReceiver<ShowRequest>>,
        cx: &mut App,
    ) -> Self {
        let active_view = Arc::new(Mutex::new(None));
        let (commands, command_rx) = mpsc::unbounded_channel();
        let volume = cx.new(|_| VolumeState::new(commands.clone()));
        let (tray_commands, tray_rx) = mpsc::unbounded_channel();
        let (close_dialog_commands, close_dialog_rx) = mpsc::unbounded_channel();
        let osd_wakeup = Arc::new(Notify::new());
        let osd_epoch = Arc::new(AtomicU64::new(0));
        let tray = Arc::new(Mutex::new(tray::AppTray::start(tray_commands.clone())));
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
            tray,
            osd_wakeup: Arc::clone(&osd_wakeup),
            osd_epoch: Arc::clone(&osd_epoch),
        };

        spawn_playback(
            host.service.clone(),
            active_view,
            host.shared.clone(),
            host.progress.clone(),
            volume,
            Arc::clone(&host.tray),
            command_rx,
            osd_wakeup,
            osd_epoch,
            Arc::clone(&host.mv_active),
            cx,
        );
        spawn_tray(host.clone(), tray_rx, cx);
        spawn_close_dialog(host.clone(), close_dialog_rx, cx);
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

    pub fn bind_view(&self, view: WeakEntity<AppView>) {
        if let Ok(mut active) = self.active_view.lock() {
            *active = Some(view);
        }
    }

    pub fn tray_set_theme(&self, dark: bool) {
        if let Ok(mut tray) = self.tray.lock() {
            tray.set_theme(dark);
        }
    }

    /// 同步当前曲目的收藏状态，控制托盘“加入喜欢”项是否可点。
    pub fn tray_set_favorite(&self, favorited: bool) {
        if let Ok(tray) = self.tray.lock() {
            tray.set_favorite(favorited);
        }
    }

    /// 同步桌面歌词勾选态；只写菜单缓存，不触碰视图，无主窗口时同样生效。
    pub fn tray_set_osd_enabled(&self, enabled: bool) {
        if let Ok(mut tray) = self.tray.lock() {
            tray.set_osd_enabled(enabled);
        }
    }

    /// 语言切换后刷新托盘菜单文案。
    pub fn tray_refresh_labels(&self) {
        if let Ok(tray) = self.tray.lock() {
            tray.refresh_labels();
        }
    }

    pub fn tray_shutdown(&self) {
        if let Ok(tray) = self.tray.lock() {
            tray.shutdown();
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

    /// 托盘 Quit / 标题栏关闭：弹出独立确认窗口，避免重复创建。
    pub fn open_close_dialog(&self, cx: &mut App) {
        if self
            .close_dialog_open
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return;
        }
        let result = close_dialog::open(
            cx,
            self.close_dialog_commands.clone(),
            self.close_dialog_open.clone(),
        );
        match result {
            Ok(handle) => {
                if let Ok(mut dialog) = self.dialog_window.lock() {
                    *dialog = Some(handle.window_id());
                }
            }
            Err(_) => self.close_dialog_open.store(false, Ordering::Relaxed),
        }
    }

    /// 从播放条切换 X11/XWayland 桌面歌词 OSD。
    pub fn toggle_desktop_lyrics(&self, cx: &mut App) {
        if self.shared.read(cx).osd_enabled() {
            reyalpcisum_desktop_lyrics::disable();
            self.set_osd_enabled(cx, false);
            return;
        }
        let frame = osd_frame(self.shared.read(cx), self.progress.read(cx));
        if let Err(error) = reyalpcisum_desktop_lyrics::enable(frame, super::i18n::osd_hints()) {
            eprintln!("Open desktop lyrics failed: {error}");
            self.set_osd_enabled(cx, false);
            return;
        }
        self.set_osd_enabled(cx, true);
    }

    fn set_osd_enabled(&self, cx: &mut App, enabled: bool) {
        self.shared.update(cx, |shared, cx| {
            shared.set_osd_enabled(enabled);
            cx.notify();
        });
        // 单一真源在 `SharedState`：所有入口（托盘 / 播放条 / OSD 关闭）
        // 都经这里写入，并统一回写托盘勾选态。
        self.tray_set_osd_enabled(enabled);
        self.osd_epoch.fetch_add(1, Ordering::AcqRel);
        self.osd_wakeup.notify_one();
    }

    /// 拖动进度预览时让 OSD 时钟立即跟随，不必等兜底 tick。
    pub fn wake_osd(&self) {
        self.osd_wakeup.notify_one();
    }

    /// 退出：先释放 bus name，再停托盘和 OSD，最后结束进程。
    pub fn quit(&self, cx: &mut App) {
        // 第一优先：让新启动看到 name 已释放并成为新主实例，
        // 而不是把请求交给正在死亡的实例。
        self.instance.release();
        self.mv_active.store(false, Ordering::Relaxed);
        reyalpcisum_desktop_lyrics::disable();
        self.close_dialog_window(cx);
        self.tray_shutdown();
        cx.quit();
    }

    /// 最小化到托盘：只关闭主窗口，宿主与托盘继续在后台运行。
    pub fn close_main_window(&self, cx: &mut App) {
        // 窗口关闭会释放 MV 播放层；音乐门禁必须同步解除，避免托盘恢复后无法播放。
        self.mv_active.store(false, Ordering::Relaxed);
        self.close_dialog_window(cx);
        let view = self.active_view.lock().ok().and_then(|guard| guard.clone());
        if let Some(view) = view {
            let _ = view.update_in(cx, |_, window, _| window.remove_window());
        }
        if let Ok(mut active) = self.active_view.lock() {
            *active = None;
        }
    }
}

/// 显示并聚焦主窗口；窗口已被最小化到托盘时重建。
///
/// `nav` 为 `Some` 时，无论窗口是已有还是新建，都切换到对应页面。
/// 托盘恢复与 OSD 设置入口共用这一份窗口生命周期逻辑。
fn show_main_window(
    host: &AppHost,
    token: Option<String>,
    nav: Option<NavPage>,
    cx: &mut App,
) -> anyhow::Result<()> {
    let view = host.active_view.lock().ok().and_then(|guard| guard.clone());
    if let Some(view) = view {
        let token = token.clone();
        let updated = view.update_in(cx, |view, window, cx| {
            if let Some(token) = token {
                window.set_activation_token(token);
            }
            // 最小化的窗口由 compositor 在激活请求中恢复并聚焦。
            window.activate_window();
            view.focus_handle.focus(window, cx);
            if let Some(nav) = nav {
                view.go_to_view(nav, None, None, cx);
            }
        });
        if updated.is_ok() {
            return Ok(());
        }
    }

    // 没有窗口，或 active_view 已失效：走与托盘一致的创建流程。
    let (handle, view) = open_main_window(cx, host.clone(), token)?;
    handle.update(cx, |_root, window, cx| {
        view.update(cx, |view, cx| {
            // `open_main_window` 只是暂存 activation token；必须显式 activate，
            // 否则 Wayland 不会消费它，从托盘恢复的新窗口无法获得焦点。
            window.activate_window();
            view.focus_handle.focus(window, cx);
            if let Some(nav) = nav {
                view.go_to_view(nav, None, None, cx);
            }
        });
    })?;
    Ok(())
}

/// 任务需要活到进程结束；只启动一次，故意泄漏句柄。
fn keep_alive(task: Task<()>) {
    std::mem::forget(task);
}

fn spawn_playback(
    service: MusicService,
    view: ActiveView,
    shared: Entity<SharedState>,
    progress: Entity<ProgressState>,
    volume: Entity<VolumeState>,
    tray: Arc<Mutex<tray::AppTray>>,
    commands: UnboundedReceiver<PlayerControllerCommand>,
    osd_wakeup: Arc<Notify>,
    osd_epoch: Arc<AtomicU64>,
    mv_active: Arc<AtomicBool>,
    cx: &mut App,
) {
    let task = cx.spawn(async move |cx| {
        playback::run(
            service, view, shared, progress, volume, tray, commands, osd_wakeup, osd_epoch,
            mv_active, cx,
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
                    if let Err(error) = cx.update(|cx| show_main_window(&host, token, None, cx)) {
                        eprintln!("Restore main window failed: {error}");
                    }
                }
                tray::TrayCommand::Quit => cx.update(|cx| host.open_close_dialog(cx)),
                // 播放命令不依赖主窗口：托盘常驻时也要立即下发。
                tray::TrayCommand::TogglePlayback => {
                    let has_song =
                        cx.update(|cx| host.shared.read(cx).player().song_id().is_some());
                    if has_song {
                        let _ = host.commands.send(PlayerControllerCommand::TogglePlayPause);
                    }
                }
                tray::TrayCommand::Previous => {
                    let _ = host.commands.send(PlayerControllerCommand::Previous);
                }
                tray::TrayCommand::Next => {
                    let _ = host.commands.send(PlayerControllerCommand::Next);
                }
                tray::TrayCommand::ToggleRepeat => {
                    let mode = cx.update(|cx| match host.shared.read(cx).player().repeat() {
                        RepeatMode::None => RepeatMode::All,
                        RepeatMode::All => RepeatMode::One,
                        RepeatMode::One => RepeatMode::None,
                    });
                    let _ = host
                        .commands
                        .send(PlayerControllerCommand::SetRepeat { mode });
                }
                tray::TrayCommand::AddFavorite => {
                    let view = host.active_view.lock().ok().and_then(|guard| guard.clone());
                    if let Some(view) = view {
                        let _ = view.update_in(cx, |view, _window, cx| view.add_favorite(cx));
                    }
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
                    let _ = host.commands.send(PlayerControllerCommand::Previous);
                }
                OsdEvent::Next => {
                    let _ = host.commands.send(PlayerControllerCommand::Next);
                }
                OsdEvent::PlayPause => {
                    let _ = host.commands.send(PlayerControllerCommand::TogglePlayPause);
                }
                OsdEvent::ToggleLike => {
                    if let Some(view) = host.active_view.lock().ok().and_then(|guard| guard.clone())
                    {
                        let _ = view.update(cx, |view, cx| view.toggle_like(cx));
                    }
                }
                OsdEvent::OpenSettings => {
                    if let Err(error) =
                        show_main_window(&host, None, Some(super::state::NavPage::Profile), cx)
                    {
                        eprintln!("Open desktop lyrics settings failed: {error}");
                    }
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
                    view.settings_ui.close_preference = preference;
                    view.settings_ui
                        .close_action_select
                        .update(cx, |state, cx| {
                            state.set_selected_value(&preference, window, cx)
                        });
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
    let task = cx.spawn(async move |cx| {
        while let Some(request) = runtime::scope(requests.recv()).await {
            match cx.update(|cx| show_main_window(&host, request.token, None, cx)) {
                // 窗口确实显示后才回应 D-Bus，发起方据此决定是退出还是重试。
                Ok(()) => {
                    let _ = request.ack.send(());
                }
                Err(error) => {
                    eprintln!("Show main window from second launch failed: {error}");
                }
            }
        }
    });
    keep_alive(task);
}
