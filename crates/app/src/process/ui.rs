//! `--ui`：GUI 子进程。
//!
//! 播放、托盘、MPRIS 与桌面歌词都在 service 进程；这里只保留窗口所需的 GPUI
//! 实体，通过 `$XDG_RUNTIME_DIR/reyalpcisum/ui.sock` 接收状态、发送命令。
//! 关闭到托盘时本进程直接退出，Mesa/wgpu/字体映射与全部 GUI 堆由内核回收。

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reyalpcisum_core::player::controller::PlayerControllerEvent;
use tokio::sync::mpsc;

use super::ipc::{self, PROTOCOL_VERSION};
use super::protocol::service_ui::{PlayerStateIpc, ProgressIpc, ServiceCommand, UiCommand};
use crate::host::AppHost;
use crate::runtime;
use crate::state::{SharedState, View};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// UI 本地进度刷新间隔：保持原 20Hz 视觉节奏与进度条 48ms transition 对齐。
const UI_PROGRESS_TICK_INTERVAL: Duration = Duration::from_millis(48);

/// 播放中且未处于恢复显示态时，UI 本地 ticker 才需要 20Hz 唤醒。
fn ui_progress_ticker_active(shared: &SharedState) -> bool {
    shared.player().progress_running()
}

/// 计算下一次 UI 本地进度刷新时间；不活跃时返回 `None`，不保留周期唤醒。
fn next_progress_tick(active: bool, last_tick: Option<Instant>, now: Instant) -> Option<Instant> {
    if !active {
        return None;
    }
    Some(match last_tick {
        Some(last) if last + UI_PROGRESS_TICK_INTERVAL > now => last + UI_PROGRESS_TICK_INTERVAL,
        _ => now,
    })
}

/// service 在拉起本进程时附带的显示意图。
#[derive(Clone, Debug, Default)]
pub(crate) struct Launch {
    pub token: Option<String>,
    pub open_settings: bool,
}

impl Launch {
    pub(crate) fn parse(args: &[String]) -> Self {
        let mut launch = Self::default();
        for arg in args {
            if let Some(token) = arg.strip_prefix("--token=") {
                launch.token = (!token.is_empty()).then(|| token.to_string());
            } else if arg == "--settings" {
                launch.open_settings = true;
            }
        }
        launch
    }
}

/// 首帧快照；窗口创建前先写入本地实体。
pub(crate) struct Snapshot {
    pub player: PlayerStateIpc,
    pub progress: ProgressIpc,
    pub volume: u32,
    pub osd_enabled: bool,
}

/// UI 进程通往 service 的唯一写端。
pub(crate) struct HostIpc {
    outbound: mpsc::UnboundedSender<Outbound>,
}

enum Outbound {
    Command(UiCommand),
    /// 控制消息必须落盘后才能退出进程（Quit/Detach）。
    Flush(UiCommand, std::sync::mpsc::SyncSender<()>),
}

impl HostIpc {
    pub(crate) fn send(&self, command: UiCommand) {
        let _ = self.outbound.send(Outbound::Command(command));
    }

    pub(crate) fn send_blocking(&self, command: UiCommand) {
        let (ack_tx, ack_rx) = std::sync::mpsc::sync_channel(1);
        if self.outbound.send(Outbound::Flush(command, ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(Duration::from_secs(1));
        }
    }

    /// 窗口已创建；service 据此把连接标记为 ready 并调整激活确认超时。
    pub(crate) fn ready(&self) {
        self.send(UiCommand::Ready);
    }

    /// 已处理对应 `seq` 的 Activate；service 据此结束该显示请求。
    pub(crate) fn activated(&self, seq: u64) {
        self.send(UiCommand::Activated { seq });
    }
}

/// 进度事件的 latest-wins 槽位：socket reader 只覆盖最新值并用容量 1 的
/// 唤醒通道通知 UI，不把进度帧塞进无界事件队列；UI 卡顿期间旧进度
/// 直接丢弃，恢复后只需应用最新一条。
pub(crate) struct ProgressMailbox {
    latest: Mutex<Option<ProgressIpc>>,
    wake: mpsc::Sender<()>,
}

impl ProgressMailbox {
    fn publish(&self, progress: ProgressIpc) {
        *self
            .latest
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(progress);
        // 容量 1：已有未消费的唤醒时无需重复排队。
        let _ = self.wake.try_send(());
    }

    fn take_latest(&self) -> Option<ProgressIpc> {
        self.latest
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
    }
}

pub(crate) struct Connection {
    pub snapshot: Snapshot,
    pub ipc: Arc<HostIpc>,
    pub events: mpsc::UnboundedReceiver<ServiceCommand>,
    pub progress: Arc<ProgressMailbox>,
    pub progress_wake: mpsc::Receiver<()>,
}

/// 连接 service 并完成 VersionCheck/Snapshot 握手。只在创建 GPUI 应用之前调用。
pub(crate) fn connect() -> anyhow::Result<Connection> {
    let path = ipc::socket_path()
        .ok_or_else(|| anyhow::anyhow!("XDG_RUNTIME_DIR 不可用，无法连接 service"))?;

    let mut stream = ipc::connect_blocking(&path, CONNECT_TIMEOUT)
        .map_err(|error| anyhow::anyhow!("连接 service IPC 失败: {error}"))?;

    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    ipc::write_frame_blocking(
        &mut stream,
        &UiCommand::VersionCheck {
            protocol_version: PROTOCOL_VERSION,
        },
    )?;
    let snapshot = match ipc::read_frame_blocking::<_, ServiceCommand>(&mut stream)? {
        Some(ServiceCommand::Snapshot {
            player,
            progress,
            volume,
            osd_enabled,
        }) => Snapshot {
            player,
            progress,
            volume,
            osd_enabled,
        },
        _ => anyhow::bail!("service 未返回首帧快照"),
    };
    stream.set_read_timeout(None)?;
    stream.set_nonblocking(true)?;

    let stream = tokio::net::UnixStream::from_std(stream)?;
    let (reader, writer) = tokio::io::split(stream);
    let (outbound_tx, outbound_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::unbounded_channel();
    let (progress_wake_tx, progress_wake_rx) = mpsc::channel(1);
    let progress = Arc::new(ProgressMailbox {
        latest: Mutex::new(None),
        wake: progress_wake_tx,
    });

    spawn_writer(writer, outbound_rx, event_tx.clone());
    spawn_socket_reader(reader, event_tx, Arc::clone(&progress));

    Ok(Connection {
        snapshot,
        ipc: Arc::new(HostIpc {
            outbound: outbound_tx,
        }),
        events: event_rx,
        progress,
        progress_wake: progress_wake_rx,
    })
}

fn spawn_writer(
    mut writer: tokio::io::WriteHalf<tokio::net::UnixStream>,
    mut outbound: mpsc::UnboundedReceiver<Outbound>,
    events: mpsc::UnboundedSender<ServiceCommand>,
) {
    runtime::handle().spawn(async move {
        while let Some(message) = outbound.recv().await {
            let result = match message {
                Outbound::Command(command) => ipc::write_frame(&mut writer, &command).await,
                Outbound::Flush(command, ack) => {
                    let result = ipc::write_frame(&mut writer, &command).await;
                    let _ = ack.send(());
                    result
                }
            };
            if result.is_err() {
                // 写端已断时 UI 无法再发命令；主动退出，让 service 按需重新拉起。
                let _ = events.send(ServiceCommand::Shutdown);
                break;
            }
        }
    });
}

fn spawn_socket_reader(
    mut reader: tokio::io::ReadHalf<tokio::net::UnixStream>,
    events: mpsc::UnboundedSender<ServiceCommand>,
    progress: Arc<ProgressMailbox>,
) {
    runtime::handle().spawn(async move {
        loop {
            match ipc::read_frame::<_, ServiceCommand>(&mut reader).await {
                Ok(Some(ServiceCommand::Progress(next))) => progress.publish(next),
                Ok(Some(event)) => {
                    if events.send(event).is_err() {
                        break;
                    }
                }
                _ => break,
            }
        }
        // 读端结束意味着 service 已断开。writer 也持有 events 发送端，只释放这里
        // 的 sender 不会关闭 channel；不主动注入 Shutdown 时 UI 会一直挂着死窗口。
        let _ = events.send(ServiceCommand::Shutdown);
    });
}

/// 在 GPUI 前台循环里消费 service 事件；连接断开即退出 UI 进程。
pub(crate) fn spawn_reader(
    cx: &mut gpui::App,
    host: AppHost,
    mut events: mpsc::UnboundedReceiver<ServiceCommand>,
    progress: Arc<ProgressMailbox>,
    mut progress_wake: mpsc::Receiver<()>,
) {
    let task = cx.spawn(async move |cx| {
        enum Wake {
            Event(Option<ServiceCommand>),
            Progress,
            Tick,
        }

        let mut last_tick: Option<Instant> = None;
        'events: loop {
            let now = Instant::now();
            let active = cx.update(|cx| ui_progress_ticker_active(&host.shared.read(cx)));
            let deadline = next_progress_tick(active, last_tick, now);
            if deadline.is_none() {
                last_tick = None;
            }
            let wake = runtime::scope(async {
                let tick = async move {
                    match deadline {
                        Some(deadline) => {
                            let delay = deadline.saturating_duration_since(Instant::now());
                            tokio::time::sleep(delay).await;
                        }
                        None => std::future::pending::<()>().await,
                    }
                };
                tokio::select! {
                    event = events.recv() => Wake::Event(event),
                    _ = progress_wake.recv() => Wake::Progress,
                    _ = tick => Wake::Tick,
                }
            })
            .await;

            let mut connection_closed = false;
            let mut ticked = false;
            let mut pending = Vec::new();
            match wake {
                Wake::Event(Some(event)) => pending.push(event),
                Wake::Event(None) => connection_closed = true,
                Wake::Progress => {}
                Wake::Tick => ticked = true,
            }
            // 一次排空非进度事件，保持原有顺序与语义。
            while let Ok(event) = events.try_recv() {
                pending.push(event);
            }
            for event in pending {
                if !apply_event(&host, event, cx) {
                    break 'events;
                }
            }
            // 进度在非进度事件之后应用，避免 Snapshot 的初始进度覆盖刚到的更新值。
            if let Some(progress) = progress.take_latest() {
                apply_progress(&host, progress, cx);
            }
            if ticked {
                // 20Hz 只做通知：订阅者读取的是基于锚点的本地外推值，不写回锚点。
                // 期间状态若已切到暂停 / 恢复显示，立即停表。
                let active = cx.update(|cx| ui_progress_ticker_active(&host.shared.read(cx)));
                if active {
                    last_tick = Some(Instant::now());
                    let _ = cx.update(|cx| {
                        host.progress.update(cx, |_, cx| cx.notify());
                    });
                } else {
                    last_tick = None;
                }
            }
            if connection_closed {
                break;
            }
        }
        // service 已退出或 socket 断开：没有播放内核与托盘，窗口不应继续存在。
        let _ = cx.update(|cx| cx.quit());
    });
    task.detach();
}

fn apply_event(host: &AppHost, event: ServiceCommand, cx: &mut gpui::AsyncApp) -> bool {
    match event {
        ServiceCommand::Snapshot {
            player,
            progress,
            volume,
            osd_enabled,
        } => {
            apply_player(host, player, cx);
            apply_progress(host, progress, cx);
            let _ = cx.update(|cx| {
                host.volume
                    .update(cx, |state, cx| state.apply_returned(volume, cx))
            });
            let _ = cx.update(|cx| {
                host.shared.update(cx, |shared, cx| {
                    if shared.osd_enabled() != osd_enabled {
                        shared.set_osd_enabled(osd_enabled);
                        cx.notify();
                    }
                })
            });
        }
        ServiceCommand::Player(player) => apply_player(host, player, cx),
        ServiceCommand::Progress(progress) => apply_progress(host, progress, cx),
        ServiceCommand::Volume(volume) => {
            let _ = cx.update(|cx| {
                host.volume
                    .update(cx, |state, cx| state.apply_returned(volume, cx))
            });
        }
        ServiceCommand::OsdEnabled(enabled) => {
            let _ = cx.update(|cx| {
                host.shared.update(cx, |shared, cx| {
                    if shared.osd_enabled() != enabled {
                        shared.set_osd_enabled(enabled);
                        cx.notify();
                    }
                })
            });
        }
        ServiceCommand::Activate {
            token,
            open_settings,
            seq,
        } => {
            if activate_window(host, token, open_settings, cx) {
                host.activated(seq);
            }
        }
        ServiceCommand::ToggleLike => {
            let view = host.active_view.lock().ok().and_then(|guard| guard.clone());
            if let Some(view) = view {
                let _ = cx.update(|cx| view.update(cx, |view, cx| view.toggle_like(cx)));
            }
        }
        ServiceCommand::UpdateStatus { manual, status } => {
            let view = host.active_view.lock().ok().and_then(|guard| guard.clone());
            if let Some(view) = view {
                let _ = cx.update(|cx| {
                    view.update(cx, |view, cx| view.apply_update_status(manual, status, cx))
                });
            }
        }
        ServiceCommand::HeartbeatQueue { song_ids } => {
            let view = host.active_view.lock().ok().and_then(|guard| guard.clone());
            if let Some(view) = view {
                let _ = cx.update(|cx| {
                    view.update(cx, |view, cx| view.apply_heartbeat_queue(song_ids, cx))
                });
            }
        }
        ServiceCommand::HeartbeatFailed { kind, message } => {
            let view = host.active_view.lock().ok().and_then(|guard| guard.clone());
            if let Some(view) = view {
                let _ = cx.update(|cx| {
                    view.update(cx, |view, cx| {
                        view.apply_heartbeat_failed(kind, message, cx)
                    })
                });
            }
        }
        ServiceCommand::PlaybackBoundary { reason } => {
            let view = host.active_view.lock().ok().and_then(|guard| guard.clone());
            if let Some(view) = view {
                let _ = cx.update(|cx| {
                    view.update(cx, |view, cx| view.show_playback_boundary(reason, cx))
                });
            }
        }
        ServiceCommand::Shutdown => return false,
    }
    true
}

/// revision 单调递增；重复或旧快照丢弃，0 作为未编号快照始终接受。
fn should_accept_player_revision(current: u64, incoming: u64) -> bool {
    incoming == 0 || incoming > current
}

struct PlayerFieldChanges {
    queue_changed: bool,
    lyric_changed: bool,
    collection_changed: bool,
}

/// 将 IPC 状态里显式携带的队列/歌词/合集字段写入共享状态。
/// `None` 表示与本连接上一帧相同，直接跳过，不做比较或重建。
fn apply_player_fields(shared: &mut SharedState, player: &PlayerStateIpc) -> PlayerFieldChanges {
    let queue_changed = match &player.queue_ids {
        Some(song_ids) => shared.apply_playback_event(&PlayerControllerEvent::QueueChanged {
            song_ids: Arc::clone(song_ids),
        }),
        None => false,
    };
    let lyric_changed = match &player.lyric_state {
        Some(lyric_state) => shared.apply_lyric_snapshot(player.song_id, lyric_state.clone()),
        None => false,
    };
    let collection_changed = shared.set_playing_collection(player.playing_collection);
    PlayerFieldChanges {
        queue_changed,
        lyric_changed,
        collection_changed,
    }
}

fn apply_player(host: &AppHost, player: PlayerStateIpc, cx: &mut gpui::AsyncApp) {
    let current = host.player_revision.load(Ordering::Acquire);
    if !should_accept_player_revision(current, player.revision) {
        return;
    }
    host.player_revision
        .store(player.revision, Ordering::Release);

    let mut notify_shared = false;
    for event in &player.events {
        let changed = cx.update(|cx| {
            host.shared.update(cx, |shared, cx| {
                let changed = shared.apply_playback_event(event);
                if changed {
                    cx.notify();
                }
                changed
            })
        });
        notify_shared |= changed;

        let view = host.active_view.lock().ok().and_then(|guard| guard.clone());
        if let Some(view) = view {
            let _ = cx.update(|cx| {
                view.update(cx, |view, cx| {
                    let view_changed = view.apply_playback_event(event, cx);
                    // 只有真正写入快照的失败才提示一次；同一快照重复投影会被去重。
                    // 没有活动窗口时 view 为 None，静默跳过。
                    if changed {
                        if let PlayerControllerEvent::Failed { kind, .. } = event {
                            view.show_playback_failure(*kind, cx);
                        }
                    }
                    // 根视图直接读 SharedState（播放条/播放状态），快照变化也必须重绘。
                    if view_changed || notify_shared {
                        cx.notify();
                    }
                })
            });
        }
    }

    let fields = cx.update(|cx| {
        host.shared.update(cx, |shared, cx| {
            let fields = apply_player_fields(shared, &player);
            if fields.queue_changed || fields.lyric_changed || fields.collection_changed {
                cx.notify();
            }
            fields
        })
    });
    notify_shared |= fields.queue_changed || fields.lyric_changed || fields.collection_changed;

    if let Some(song_ids) = player.queue_ids.clone() {
        let event = PlayerControllerEvent::QueueChanged { song_ids };
        let view = host.active_view.lock().ok().and_then(|guard| guard.clone());
        if let Some(view) = view {
            let _ = cx.update(|cx| {
                view.update(cx, |view, cx| {
                    let view_changed = view.apply_playback_event(&event, cx);
                    if view_changed || notify_shared {
                        cx.notify();
                    }
                })
            });
        }
    }
    if fields.lyric_changed || fields.collection_changed {
        let view = host.active_view.lock().ok().and_then(|guard| guard.clone());
        if let Some(view) = view {
            let _ = cx.update(|cx| view.update(cx, |_, cx| cx.notify()));
        }
    }
    if notify_shared {
        let _ = cx.update(|cx| host.shared.update(cx, |_, cx| cx.notify()));
    }
    // 播放态变化后同步外推门控：恢复播放时重置时间基准，暂停立即停表。
    let _ = cx.update(|cx| {
        let extrapolating = host.shared.read(cx).player().progress_running();
        host.progress.update(cx, |progress, cx| {
            if progress.set_extrapolating(extrapolating, Instant::now()) {
                cx.notify();
            }
        })
    });
}

fn apply_progress(host: &AppHost, progress: ProgressIpc, cx: &mut gpui::AsyncApp) {
    let _ = cx.update(|cx| {
        host.progress.update(cx, |state, cx| {
            let changed = state.apply(&PlayerControllerEvent::PositionChanged {
                position: Duration::from_millis(progress.position_ms),
            });
            let changed = state.apply(&PlayerControllerEvent::DurationChanged {
                duration: Duration::from_millis(progress.duration_ms),
            }) || changed;
            if changed {
                cx.notify();
            }
        })
    });
}

/// 托盘/第二实例激活：注入 token、聚焦主窗口，必要时切到设置页。
/// 返回 `false` 表示没有可用的窗口，service 应重启 UI 而不是当作已显示。
fn activate_window(
    host: &AppHost,
    token: Option<String>,
    open_settings: bool,
    cx: &mut gpui::AsyncApp,
) -> bool {
    let view = host.active_view.lock().ok().and_then(|guard| guard.clone());
    let Some(view) = view else {
        return false;
    };
    cx.update(|cx| {
        view.update_in(cx, |view, window, cx| {
            if let Some(token) = token {
                window.set_activation_token(token);
            }
            window.activate_window();
            view.focus_handle().focus(window, cx);
            if open_settings {
                view.push_view(View::Profile, cx);
            }
        })
        .is_ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::SharedState;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn reconnect_loading_snapshot_then_ready_update_replaces_lyric() {
        use std::sync::Arc;
        use std::time::Duration;

        use reyalpcisum_core::library::model::{Lyric, LyricLine};
        use reyalpcisum_core::player::model::LyricState;

        use crate::state::SharedState;

        fn restore_shared(shared: &mut SharedState, snapshot: &PlayerStateIpc) {
            for event in &snapshot.events {
                shared.apply_playback_event(event);
            }
            if let Some(song_ids) = snapshot.queue_ids.clone() {
                shared.apply_playback_event(&PlayerControllerEvent::QueueChanged { song_ids });
            }
            if let Some(lyric_state) = snapshot.lyric_state.clone() {
                shared.apply_lyric_snapshot(snapshot.song_id, lyric_state);
            }
        }

        let mut shared = SharedState::new();
        let loading = PlayerStateIpc {
            revision: 2,
            events: vec![PlayerControllerEvent::CurrentSongChanged { song_id: Some(7) }],
            playing_collection: None,
            song_id: Some(7),
            lyric_state: Some(LyricState::Loading),
            queue_ids: Some(Arc::new(vec![7, 8])),
        };
        assert!(should_accept_player_revision(1, loading.revision));
        restore_shared(&mut shared, &loading);
        assert_eq!(shared.player().song_id(), Some(7));
        assert_eq!(shared.player().queue_ids(), &[7, 8]);
        assert_eq!(shared.player().lyric_state(), &LyricState::Loading);
        assert!(shared.player().lyric().lines().is_empty());

        let lyric = Lyric::new(vec![LyricLine::new(Duration::from_secs(1), "重连后的歌词")]);
        let ready = PlayerStateIpc {
            revision: 3,
            events: Vec::new(),
            playing_collection: None,
            song_id: Some(7),
            lyric_state: Some(LyricState::Ready(Arc::new(lyric.clone()))),
            queue_ids: Some(Arc::new(vec![7, 8])),
        };
        assert!(should_accept_player_revision(
            loading.revision,
            ready.revision
        ));
        restore_shared(&mut shared, &ready);
        assert_eq!(
            shared.player().lyric_state(),
            ready.lyric_state.as_ref().unwrap()
        );
        assert_eq!(shared.player().lyric().lines(), lyric.lines());

        // 重复或旧 revision 必须被丢弃。
        assert!(!should_accept_player_revision(3, 3));
        assert!(!should_accept_player_revision(3, 2));
        assert!(should_accept_player_revision(3, 0));
    }

    #[test]
    fn player_delta_fields_skip_none_lyric_and_apply_queue() {
        use std::sync::Arc;
        use std::time::Duration;

        use reyalpcisum_core::library::model::{Lyric, LyricLine};
        use reyalpcisum_core::player::model::LyricState;

        use crate::state::SharedState;

        let lyric = Lyric::new(vec![LyricLine::new(Duration::from_secs(1), "已有歌词")]);
        let mut shared = SharedState::new();
        shared
            .apply_playback_event(&PlayerControllerEvent::CurrentSongChanged { song_id: Some(7) });
        assert!(shared.apply_lyric_snapshot(Some(7), LyricState::Ready(Arc::new(lyric.clone()))));
        shared.apply_playback_event(&PlayerControllerEvent::QueueChanged {
            song_ids: Arc::new(vec![1]),
        });

        let delta = PlayerStateIpc {
            revision: 4,
            events: Vec::new(),
            playing_collection: None,
            song_id: Some(7),
            lyric_state: None,
            queue_ids: Some(Arc::new(vec![9, 8])),
        };
        let changes = apply_player_fields(&mut shared, &delta);
        assert!(changes.queue_changed);
        assert!(!changes.lyric_changed);
        assert!(!changes.collection_changed);
        assert_eq!(shared.player().queue_ids(), &[9, 8]);
        assert!(shared.player().queue_id_set().contains(&8));
        assert_eq!(shared.player().lyric().lines(), lyric.lines());
        assert_eq!(
            shared.player().lyric_state(),
            &LyricState::Ready(Arc::new(lyric.clone()))
        );

        // queue_ids 为 None 时保持现有顺序，只应用歌词变化。
        let delta = PlayerStateIpc {
            revision: 5,
            events: Vec::new(),
            playing_collection: None,
            song_id: Some(7),
            lyric_state: Some(LyricState::Empty),
            queue_ids: None,
        };
        let changes = apply_player_fields(&mut shared, &delta);
        assert!(!changes.queue_changed);
        assert!(changes.lyric_changed);
        assert_eq!(shared.player().queue_ids(), &[9, 8]);
        assert_eq!(shared.player().lyric_state(), &LyricState::Empty);
        assert!(shared.player().lyric().lines().is_empty());

        // 完整快照里的 Some 歌词仍要写入共享状态。
        let next_lyric = Lyric::new(vec![LyricLine::new(Duration::from_secs(2), "新歌词")]);
        let delta = PlayerStateIpc {
            revision: 6,
            events: Vec::new(),
            playing_collection: None,
            song_id: Some(7),
            lyric_state: Some(LyricState::Ready(Arc::new(next_lyric.clone()))),
            queue_ids: None,
        };
        let changes = apply_player_fields(&mut shared, &delta);
        assert!(changes.lyric_changed);
        assert_eq!(shared.player().lyric().lines(), next_lyric.lines());
        assert_eq!(
            shared.player().lyric_state(),
            &LyricState::Ready(Arc::new(next_lyric))
        );
    }

    #[test]
    fn ui_progress_ticker_runs_at_20hz_only_while_playing() {
        use reyalpcisum_core::player::model::PlaybackState;

        let now = Instant::now();
        let mut shared = SharedState::new();
        assert!(!ui_progress_ticker_active(&shared));
        assert_eq!(next_progress_tick(false, None, now), None);

        shared.apply_playback_event(&PlayerControllerEvent::StateChanged {
            state: PlaybackState::Playing,
        });
        assert!(ui_progress_ticker_active(&shared));
        // 开始播放立即刷新一次，随后按 48ms（约 20Hz）节奏推进。
        let first = next_progress_tick(true, None, now).expect("playing ticker");
        assert_eq!(first, now);
        let second = next_progress_tick(true, Some(first), now).expect("playing ticker");
        assert_eq!(second, first + Duration::from_millis(48));
        // 周期内仍按下一次 48ms 对齐；事件处理延迟超过一个周期时立即补一次。
        assert_eq!(
            next_progress_tick(true, Some(second), second + Duration::from_millis(5)),
            Some(second + Duration::from_millis(48))
        );
        let late = second + Duration::from_millis(50);
        assert_eq!(next_progress_tick(true, Some(second), late), Some(late));

        // 恢复显示态不外推，本地 ticker 停止。
        shared.apply_playback_event(&PlayerControllerEvent::RestoredProgressChanged {
            position: Some(Duration::from_secs(5)),
        });
        assert!(!ui_progress_ticker_active(&shared));
        assert_eq!(next_progress_tick(false, Some(late), late), None);

        shared.apply_playback_event(&PlayerControllerEvent::RestoredProgressChanged {
            position: None,
        });
        assert!(ui_progress_ticker_active(&shared));

        // 暂停后立即停表，不保留 20Hz 唤醒。
        shared.apply_playback_event(&PlayerControllerEvent::StateChanged {
            state: PlaybackState::Paused,
        });
        assert!(!ui_progress_ticker_active(&shared));
        assert_eq!(next_progress_tick(false, Some(late), late), None);
    }

    #[test]
    fn launch_args_round_trip() {
        let launch = Launch::parse(&args(&["--token=abc123", "--settings"]));
        assert_eq!(launch.token.as_deref(), Some("abc123"));
        assert!(launch.open_settings);

        let empty = Launch::parse(&args(&[]));
        assert!(empty.token.is_none());
        assert!(!empty.open_settings);
    }

    fn progress(position_ms: u64) -> ProgressIpc {
        ProgressIpc {
            position_ms,
            duration_ms: 180_000,
        }
    }

    #[test]
    fn progress_mailbox_keeps_only_latest_and_wakes_once() {
        let (wake_tx, mut wake_rx) = mpsc::channel(1);
        let mailbox = ProgressMailbox {
            latest: Mutex::new(None),
            wake: wake_tx,
        };

        assert!(mailbox.take_latest().is_none());
        mailbox.publish(progress(10));
        mailbox.publish(progress(20));
        mailbox.publish(progress(30));
        assert_eq!(mailbox.take_latest().map(|p| p.position_ms), Some(30));
        assert!(mailbox.take_latest().is_none());
        // 连续进度只保留一个唤醒，不会在 UI 卡顿期间积压旧进度帧。
        assert!(wake_rx.try_recv().is_ok());
        assert!(wake_rx.try_recv().is_err());
    }

    #[test]
    fn progress_mailbox_publishes_after_wake_consumed() {
        let (wake_tx, mut wake_rx) = mpsc::channel(1);
        let mailbox = ProgressMailbox {
            latest: Mutex::new(None),
            wake: wake_tx,
        };
        mailbox.publish(progress(10));
        assert!(wake_rx.try_recv().is_ok());
        assert_eq!(mailbox.take_latest().map(|p| p.position_ms), Some(10));

        mailbox.publish(progress(20));
        mailbox.publish(progress(30));
        assert_eq!(wake_rx.try_recv().is_ok(), true);
        assert_eq!(mailbox.take_latest().map(|p| p.position_ms), Some(30));
    }
}
