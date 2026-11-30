//! 跨窗口长寿命宿主：播放控制器与托盘服务不随主窗口重建而停止。
//!
//! Wayland 上从托盘恢复窗口需要“新建窗口时消费 SNI 给出的 activation token”，
//! 因此托盘点击会关闭旧窗口并重建；播放和托盘任务必须留在窗口之外。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver as StdReceiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{App, Entity, Task, WeakEntity, WindowHandle, WindowId};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use reyalpcisum_core::player::controller::PlayerControllerCommand;
use reyalpcisum_core::service::music::MusicService;

use super::close_action::CloseAction;
use super::close_dialog::{self, CloseDialogRequest};
use super::state::{osd_frame, ProgressState, SharedState};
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
    close_dialog_commands: UnboundedSender<CloseDialogRequest>,
    close_dialog_open: Arc<AtomicBool>,
    dialog_window: Arc<Mutex<Option<WindowId>>>,
    tray: Arc<Mutex<tray::AppTray>>,
}

impl AppHost {
    pub fn start(
        service: MusicService,
        shared: Entity<SharedState>,
        progress: Entity<ProgressState>,
        cx: &mut App,
    ) -> Self {
        let active_view = Arc::new(Mutex::new(None));
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (tray_commands, tray_rx) = mpsc::unbounded_channel();
        let (close_dialog_commands, close_dialog_rx) = mpsc::unbounded_channel();
        let tray = Arc::new(Mutex::new(tray::AppTray::start(tray_commands.clone())));
        let host = Self {
            active_view: active_view.clone(),
            commands,
            service,
            shared,
            progress,
            close_dialog_commands,
            close_dialog_open: Arc::new(AtomicBool::new(false)),
            dialog_window: Arc::new(Mutex::new(None)),
            tray,
        };

        spawn_playback(
            host.service.clone(),
            active_view,
            host.shared.clone(),
            host.progress.clone(),
            command_rx,
            cx,
        );
        spawn_tray(host.clone(), tray_rx, cx);
        spawn_close_dialog(host.clone(), close_dialog_rx, cx);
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

    pub fn tray_sync(
        &self,
        playing: bool,
        title: &str,
        repeat: reyalpcisum_core::library::queue::RepeatMode,
    ) {
        if let Ok(tray) = self.tray.lock() {
            tray.sync(playing, title, repeat);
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
        if let Err(error) = reyalpcisum_desktop_lyrics::enable(frame) {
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
    }

    /// 退出：先停托盘和 OSD，再结束进程。
    pub fn quit(&self, cx: &mut App) {
        reyalpcisum_desktop_lyrics::disable();
        self.close_dialog_window(cx);
        self.tray_shutdown();
        cx.quit();
    }

    /// 最小化到托盘：只关闭主窗口，宿主与托盘继续在后台运行。
    pub fn close_main_window(&self, cx: &mut App) {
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

/// 任务需要活到进程结束；只启动一次，故意泄漏句柄。
fn keep_alive(task: Task<()>) {
    std::mem::forget(task);
}

fn spawn_playback(
    service: MusicService,
    view: ActiveView,
    shared: Entity<SharedState>,
    progress: Entity<ProgressState>,
    commands: UnboundedReceiver<PlayerControllerCommand>,
    cx: &mut App,
) {
    let task = cx.spawn(async move |cx| {
        playback::run(service, view, shared, progress, commands, cx).await;
    });
    keep_alive(task);
}

fn spawn_tray(host: AppHost, mut commands: UnboundedReceiver<tray::TrayCommand>, cx: &mut App) {
    let task = cx.spawn(async move |cx| {
        while let Some(command) = runtime::scope(commands.recv()).await {
            match command {
                tray::TrayCommand::ShowMainWindow { token } => {
                    let view = host.active_view.lock().ok().and_then(|guard| guard.clone());
                    if let Some(view) = view {
                        let _ = view.update_in(cx, |view, window, cx| {
                            if let Some(token) = token {
                                window.set_activation_token(token);
                            }
                            window.activate_window();
                            view.focus_handle.focus(window, cx);
                        });
                    } else if let Err(error) =
                        cx.update(|cx| open_main_window(cx, host.clone(), token))
                    {
                        eprintln!("Restore main window failed: {error}");
                    }
                }
                tray::TrayCommand::Quit => cx.update(|cx| host.open_close_dialog(cx)),
                other => {
                    let view = host.active_view.lock().ok().and_then(|guard| guard.clone());
                    if let Some(view) = view {
                        let _ = view.update_in(cx, |view, window, cx| {
                            view.handle_tray_command(other, window, cx);
                        });
                    }
                }
            }
        }
    });
    keep_alive(task);
}

/// OSD 右上角叉按钮点击后，主程序停止 OSD 线程并同步开关状态。
/// 注意：不能用阻塞的 `recv()`，否则会卡住 GPUI 前台 executor，窗口无法绘制。
fn spawn_osd_events(
    host: AppHost,
    rx: StdReceiver<reyalpcisum_desktop_lyrics::OsdEvent>,
    cx: &mut App,
) {
    use reyalpcisum_desktop_lyrics::OsdEvent;

    let task = cx.spawn(async move |cx| loop {
        match rx.try_recv() {
            Ok(event) => {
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
                        if let Some(view) =
                            host.active_view.lock().ok().and_then(|guard| guard.clone())
                        {
                            let _ = view.update(cx, |view, cx| view.toggle_like(cx));
                        }
                    }
                    OsdEvent::OpenSettings => {
                        if let Some(view) =
                            host.active_view.lock().ok().and_then(|guard| guard.clone())
                        {
                            let _ = view.update(cx, |view, cx| {
                                view.go_to_view(super::state::NavPage::Profile, None, cx);
                            });
                        }
                    }
                    OsdEvent::Close => {
                        reyalpcisum_desktop_lyrics::disable();
                        host.shared.update(cx, |shared, cx| {
                            shared.set_osd_enabled(false);
                            cx.notify();
                        });
                    }
                    OsdEvent::ToggleLock | OsdEvent::TogglePassthrough => {}
                });
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => break,
        }
        cx.background_executor()
            .timer(Duration::from_millis(50))
            .await;
    });
    keep_alive(task);
}

fn spawn_osd_close(host: AppHost, rx: StdReceiver<()>, cx: &mut App) {
    let task = cx.spawn(async move |cx| loop {
        match rx.try_recv() {
            Ok(()) => {
                let _ = cx.update(|cx| {
                    reyalpcisum_desktop_lyrics::disable();
                    host.shared.update(cx, |shared, cx| {
                        shared.set_osd_enabled(false);
                        cx.notify();
                    });
                });
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => break,
        }
        cx.background_executor()
            .timer(Duration::from_millis(50))
            .await;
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
                    view.close_preference = preference;
                    view.close_action_select.update(cx, |state, cx| {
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
