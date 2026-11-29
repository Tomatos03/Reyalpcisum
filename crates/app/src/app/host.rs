//! 跨窗口长寿命宿主：播放控制器与托盘服务不随主窗口重建而停止。
//!
//! Wayland 上从托盘恢复窗口需要“新建窗口时消费 SNI 给出的 activation token”，
//! 因此托盘点击会关闭旧窗口并重建；播放和托盘任务必须留在窗口之外。

use std::sync::{Arc, Mutex};

use gpui::{App, Task, WeakEntity};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use reyalpcisum_core::player::controller::PlayerControllerCommand;

use super::{playback, runtime, tray, AppView};

/// 所有任务共用的当前窗口引用；新窗口创建时替换，旧窗口失效后由 GPUI 拒绝更新。
pub type ActiveView = Arc<Mutex<Option<WeakEntity<AppView>>>>;

#[derive(Clone)]
pub struct AppHost {
    pub active_view: ActiveView,
    pub commands: UnboundedSender<PlayerControllerCommand>,
    pub service: reyalpcisum_core::service::music::MusicService,
    tray_commands: UnboundedSender<tray::TrayCommand>,
}

impl AppHost {
    pub fn start(service: reyalpcisum_core::service::music::MusicService, cx: &mut App) -> Self {
        let active_view = Arc::new(Mutex::new(None));
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (tray_commands, tray_rx) = mpsc::unbounded_channel();
        let host = Self {
            active_view: active_view.clone(),
            commands,
            service,
            tray_commands,
        };

        spawn_playback(host.service.clone(), active_view.clone(), command_rx, cx);
        spawn_tray(active_view, tray_rx, cx);
        host
    }

    pub fn bind_view(&self, view: WeakEntity<AppView>) {
        if let Ok(mut active) = self.active_view.lock() {
            *active = Some(view);
        }
    }

    pub fn tray_sender(&self) -> UnboundedSender<tray::TrayCommand> {
        self.tray_commands.clone()
    }
}

/// 任务需要活到进程结束；只启动一次，故意泄漏句柄。
fn keep_alive(task: Task<()>) {
    std::mem::forget(task);
}

fn spawn_playback(
    service: reyalpcisum_core::service::music::MusicService,
    view: ActiveView,
    commands: UnboundedReceiver<PlayerControllerCommand>,
    cx: &mut App,
) {
    let task = cx.spawn(async move |cx| {
        playback::run(service, view, commands, cx).await;
    });
    keep_alive(task);
}

fn spawn_tray(view: ActiveView, mut commands: UnboundedReceiver<tray::TrayCommand>, cx: &mut App) {
    let task = cx.spawn(async move |cx| {
        while let Some(command) = runtime::scope(commands.recv()).await {
            let view = view.lock().ok().and_then(|guard| guard.clone());
            let Some(view) = view else { continue };
            let _ = view.update_in(cx, |view, window, cx| {
                view.handle_tray_command(command, window, cx);
            });
        }
    });
    keep_alive(task);
}
