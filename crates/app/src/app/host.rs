//! 跨窗口长寿命宿主：播放控制器与托盘服务不随主窗口重建而停止。
//!
//! Wayland 上从托盘恢复窗口需要“新建窗口时消费 SNI 给出的 activation token”，
//! 因此托盘点击会关闭旧窗口并重建；播放和托盘任务必须留在窗口之外。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use gpui::{App, Entity, Task, WeakEntity, WindowHandle, WindowId};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use reyalpcisum_core::player::controller::PlayerControllerCommand;
use reyalpcisum_core::service::music::MusicService;

use super::close_action::CloseAction;
use super::close_dialog::{self, CloseDialogRequest};
use super::state::SharedState;
use super::{open_main_window, playback, runtime, tray, AppView};

/// 所有任务共用的当前窗口引用；新窗口创建时替换，旧窗口失效后由 GPUI 拒绝更新。
pub type ActiveView = Arc<Mutex<Option<WeakEntity<AppView>>>>;

#[derive(Clone)]
pub struct AppHost {
    pub active_view: ActiveView,
    pub commands: UnboundedSender<PlayerControllerCommand>,
    pub service: MusicService,
    pub shared: Entity<SharedState>,
    close_dialog_commands: UnboundedSender<CloseDialogRequest>,
    close_dialog_open: Arc<AtomicBool>,
    dialog_window: Arc<Mutex<Option<WindowId>>>,
    tray: Arc<Mutex<tray::AppTray>>,
}

impl AppHost {
    pub fn start(service: MusicService, shared: Entity<SharedState>, cx: &mut App) -> Self {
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
            close_dialog_commands,
            close_dialog_open: Arc::new(AtomicBool::new(false)),
            dialog_window: Arc::new(Mutex::new(None)),
            tray,
        };

        spawn_playback(host.service.clone(), active_view, command_rx, cx);
        spawn_tray(host.clone(), tray_rx, cx);
        spawn_close_dialog(host.clone(), close_dialog_rx, cx);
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

    pub fn tray_shutdown(&self) {
        if let Ok(tray) = self.tray.lock() {
            tray.shutdown();
        }
    }

    pub fn tray_status(&self) -> String {
        self.tray
            .lock()
            .map(|tray| tray.status())
            .unwrap_or_else(|_| "Unavailable".to_string())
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

    /// 退出：先停托盘，再结束进程。
    pub fn quit(&self, cx: &mut App) {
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
    commands: UnboundedReceiver<PlayerControllerCommand>,
    cx: &mut App,
) {
    let task = cx.spawn(async move |cx| {
        playback::run(service, view, commands, cx).await;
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
            let label: &'static str = preference.label();
            let view = host.active_view.lock().ok().and_then(|guard| guard.clone());
            if let Some(view) = view {
                let _ = view.update_in(cx, |view, window, cx| {
                    view.close_preference = preference;
                    view.close_action_select
                        .update(cx, |state, cx| state.set_selected_value(&label, window, cx));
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
