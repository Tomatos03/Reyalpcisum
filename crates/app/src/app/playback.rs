//! 在 GPUI 前台任务中独占驱动播放控制器。
//!
//! GStreamer 命令要求同一线程调用，因此控制器不放在视图里，
//! 而是由单个长寿命任务持有；视图只通过通道发送命令、接收事件。

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use gpui::{AsyncApp, Entity};
use tokio::sync::mpsc::UnboundedReceiver;

use reyalpcisum_core::player::controller::{
    PlayerController, PlayerControllerCommand, PlayerControllerEvent,
};
use reyalpcisum_core::player::model::PlaybackState;
use reyalpcisum_core::player::mpris::MprisBridge;
use reyalpcisum_core::service::music::MusicService;

use super::host::ActiveView;
use super::runtime as tokio_scope;
use super::state::{ProgressState, SharedState};
use reyalpcisum_desktop_lyrics::{OsdMode, TimelineLine};

struct PlaybackRuntime {
    view: ActiveView,
    shared: Entity<SharedState>,
    progress: Entity<ProgressState>,
    commands: UnboundedReceiver<PlayerControllerCommand>,
    events: Receiver<PlayerControllerEvent>,
}

pub(super) async fn run(
    service: MusicService,
    view: ActiveView,
    shared: Entity<SharedState>,
    progress: Entity<ProgressState>,
    commands: UnboundedReceiver<PlayerControllerCommand>,
    cx: &mut AsyncApp,
) {
    let (mut controller, events) = match PlayerController::new(service) {
        Ok(pair) => pair,
        Err(error) => {
            publish(
                &shared,
                &progress,
                &view,
                PlayerControllerEvent::Failed {
                    message: error.to_string(),
                },
                cx,
            );
            return;
        }
    };

    // MPRIS 是可选能力：D-Bus 获取失败（例如已有同名实例）时只记录，
    // 不影响主播放器。
    let (mpris, mut mpris_rx, mut mpris_run) =
        match tokio_scope::scope(MprisBridge::new("Reyalpcisum", "reyalpcisum")).await {
            Ok((bridge, receiver)) => {
                // LocalServerRunTask 可能 !Unpin；装箱后才能用 as_mut() 轮询。
                let run = Box::pin(bridge.run());
                (Some(bridge), Some(receiver), Some(run))
            }
            Err(error) => {
                eprintln!("MPRIS bridge unavailable: {error}");
                (None, None, None)
            }
        };

    let mut runtime = PlaybackRuntime {
        view,
        shared,
        progress,
        commands,
        events,
    };
    runtime
        .publish_snapshot(&controller, mpris.as_ref(), cx)
        .await;

    // 播放器仍按 50ms 轮询；桌面歌词只在时间轴 / 时钟状态变化时推送。
    let mut last_poll = Instant::now();
    let mut osd_sync = OsdSyncState::new();
    loop {
        while let Ok(command) = runtime.commands.try_recv() {
            if let Err(error) = tokio_scope::scope(controller.handle(command)).await {
                runtime.report_error(error.to_string(), cx);
            }
        }
        if let Some(receiver) = mpris_rx.as_mut() {
            while let Ok(command) = receiver.try_recv() {
                if let Err(error) = tokio_scope::scope(controller.handle(command)).await {
                    runtime.report_error(error.to_string(), cx);
                }
            }
        }
        // MPRIS 的本地服务任务是非 Send 的 future；由播放循环在同一线程轮询，
        // 每次只 poll 一次，不阻塞主循环。
        let mut mpris_done = false;
        if let Some(task) = mpris_run.as_mut() {
            mpris_done = tokio_scope::scope(async {
                matches!(futures::poll!(task.as_mut()), std::task::Poll::Ready(()))
            })
            .await;
        }
        if mpris_done {
            mpris_run = None;
        }

        if last_poll.elapsed() >= Duration::from_millis(48) {
            if let Err(error) = tokio_scope::scope(controller.poll_events()).await {
                runtime.report_error(error.to_string(), cx);
            }
            runtime.drain_events(mpris.as_ref(), cx).await;
            last_poll = Instant::now();
        }

        sync_osd(&runtime.shared, &runtime.progress, &mut osd_sync, cx);

        cx.background_executor()
            .timer(Duration::from_millis(16))
            .await;
    }
}

impl PlaybackRuntime {
    async fn publish_snapshot(
        &self,
        controller: &PlayerController,
        mpris: Option<&MprisBridge>,
        cx: &mut AsyncApp,
    ) {
        if let Some(bridge) = mpris {
            let result = tokio_scope::scope(bridge.publish_snapshot(
                controller.state(),
                controller.current_track(),
                controller.position(),
                controller.volume(),
                controller.queue().repeat(),
                controller.is_shuffled(),
            ))
            .await;
            if let Err(error) = result {
                eprintln!("Publishing MPRIS snapshot failed: {error}");
            }
        }
        publish(
            &self.shared,
            &self.progress,
            &self.view,
            PlayerControllerEvent::StateChanged {
                state: PlaybackState::Idle,
            },
            cx,
        );
        publish(
            &self.shared,
            &self.progress,
            &self.view,
            PlayerControllerEvent::CurrentSongChanged { song_id: None },
            cx,
        );
        publish(
            &self.shared,
            &self.progress,
            &self.view,
            PlayerControllerEvent::VolumeChanged {
                volume: controller.volume(),
            },
            cx,
        );
        publish(
            &self.shared,
            &self.progress,
            &self.view,
            PlayerControllerEvent::RepeatModeChanged {
                mode: controller.queue().repeat(),
            },
            cx,
        );
        publish(
            &self.shared,
            &self.progress,
            &self.view,
            PlayerControllerEvent::ShuffleChanged { enabled: false },
            cx,
        );
    }

    async fn drain_events(&self, mpris: Option<&MprisBridge>, cx: &mut AsyncApp) {
        while let Ok(event) = self.events.try_recv() {
            if let Some(bridge) = mpris {
                if let Err(error) = tokio_scope::scope(bridge.apply_event(&event)).await {
                    eprintln!("Publishing MPRIS event failed: {error}");
                }
            }
            publish(&self.shared, &self.progress, &self.view, event, cx);
        }
    }

    fn report_error(&self, message: String, cx: &mut AsyncApp) {
        publish(
            &self.shared,
            &self.progress,
            &self.view,
            PlayerControllerEvent::Failed { message },
            cx,
        );
    }
}

fn publish(
    shared: &Entity<SharedState>,
    progress: &Entity<ProgressState>,
    view: &ActiveView,
    event: PlayerControllerEvent,
    cx: &mut AsyncApp,
) {
    // 低频快照先写入；高频进度走独立实体，避免带着整棵 AppView 重绘。
    // SharedState 只在拖动预览被进度清理等情况下真正变化。
    let shared_changed =
        cx.update(|cx| shared.update(cx, |shared, _| shared.apply_playback_event(&event)));

    let is_progress = matches!(
        &event,
        PlayerControllerEvent::PositionChanged { .. }
            | PlayerControllerEvent::DurationChanged { .. }
    );

    if is_progress {
        let _ = cx.update(|cx| {
            progress.update(cx, |progress, cx| {
                if progress.apply(&event) {
                    cx.notify();
                }
            });
        });
        if shared_changed {
            // 拖动预览被清掉时，只需让读取预览的进度视图刷新。
            let _ = cx.update(|cx| shared.update(cx, |_, cx| cx.notify()));
        }
        return;
    }

    let _ = cx.update(|cx| shared.update(cx, |_, cx| cx.notify()));
    let current = view.lock().ok().and_then(|guard| guard.clone());
    if let Some(current) = current {
        let _ = current.update(cx, |view, cx| view.apply_playback_event(event, cx));
    }
    let _ = shared_changed;
}

/// 记录上一帧已推送给 OSD 的歌词时间轴与时钟状态。
struct OsdSyncState {
    timeline: Vec<TimelineLine>,
    mode: OsdMode,
    playing: bool,
    last_clock: Instant,
    last_position: Duration,
    last_preview: Option<Duration>,
    was_enabled: bool,
}

impl OsdSyncState {
    fn new() -> Self {
        Self {
            timeline: Vec::new(),
            mode: OsdMode::Idle,
            playing: false,
            last_clock: Instant::now(),
            last_position: Duration::ZERO,
            last_preview: None,
            was_enabled: false,
        }
    }
}

/// 只在切歌 / 播放状态变化 / seek / 拖动预览时推送，其余时间由 OSD 本地插值。
fn sync_osd(
    shared: &Entity<SharedState>,
    progress: &Entity<ProgressState>,
    sync: &mut OsdSyncState,
    cx: &mut AsyncApp,
) {
    if !reyalpcisum_desktop_lyrics::enabled() {
        sync.was_enabled = false;
        return;
    }
    // OSD 实例可能刚重建：即使缓存未变也要完整重推一次。
    let resend = !sync.was_enabled;
    sync.was_enabled = true;
    let (playing, mode, timeline, position, preview) = cx.update(|cx| {
        let shared = shared.read(cx);
        let progress = progress.read(cx);
        let player = shared.player();
        let state = player.state();
        let mode = if matches!(state, PlaybackState::Loading) {
            OsdMode::Loading
        } else if player.lyric().lines().is_empty() {
            OsdMode::Idle
        } else {
            OsdMode::Lyrics
        };
        let timeline = player
            .lyric()
            .lines()
            .iter()
            .map(|line| TimelineLine {
                time: line.time(),
                text: line.text().to_string(),
            })
            .collect::<Vec<_>>();
        (
            state.is_playing(),
            mode,
            timeline,
            progress.position(),
            shared.scrub_preview().map(|(_, target)| target),
        )
    });

    let timeline_changed = resend || timeline != sync.timeline;
    if timeline_changed {
        reyalpcisum_desktop_lyrics::publish_timeline(timeline.clone());
        sync.timeline = timeline;
    }
    let mode_changed = resend || mode != sync.mode;
    if mode_changed {
        reyalpcisum_desktop_lyrics::publish_mode(mode);
        sync.mode = mode;
    }

    let anchor_position = preview.unwrap_or(position);
    let anchor_playing = preview.is_none() && playing;
    let preview_changed = preview != sync.last_preview;
    let seeked = sync.last_preview.is_none()
        && sync.last_position.abs_diff(anchor_position) > Duration::from_millis(250);
    if resend
        || timeline_changed
        || mode_changed
        || playing != sync.playing
        || preview_changed
        || seeked
        || sync.last_clock.elapsed() >= Duration::from_secs(5)
    {
        reyalpcisum_desktop_lyrics::publish_clock(anchor_position, anchor_playing);
        sync.playing = playing;
        sync.last_clock = Instant::now();
        sync.last_position = anchor_position;
        sync.last_preview = preview;
    }
}
