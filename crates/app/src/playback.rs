//! 在 GPUI 前台任务中独占驱动播放控制器。
//!
//! GStreamer 命令要求同一线程调用，因此控制器不放在视图里，
//! 而是由单个长寿命任务持有；视图只通过通道发送命令、接收事件。
//!
//! 循环由命令、MPRIS、加载结果、bus 事件与 OSD 状态变化唤醒。播放中按 1s
//! 推送进度锚点（UI 在本地以 20Hz 插值，service 同时刷新 MPRIS、OSD 漂移
//! 校准与进度落盘）；暂停 / Idle 且 OSD 关闭时不保留任何固定周期任务。

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use gpui::{AsyncApp, Entity};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::Notify;

use reyalpcisum_core::library::model::{Lyric, Song};
use reyalpcisum_core::library::queue::{QueueSnapshot, RepeatMode};
use reyalpcisum_core::player::controller::{
    ControllerError, EndOfQueueReason, PlayerController, PlayerControllerCommand,
    PlayerControllerEvent,
};
use reyalpcisum_core::player::model::{LyricState, PlaybackFailureKind, PlaybackState};
use reyalpcisum_core::player::mpris::MprisBridge;
use reyalpcisum_core::service::music::{MusicService, ServiceError};

use super::host::ActiveView;
use super::process::protocol::service_ui::{HeartbeatFailureKind, ServiceCommand};
use super::process::service::{StateBridgeWake, UiSupervisor};
use super::queue_store;
use super::runtime as tokio_scope;
use super::settings_store::autoplay_queue_on_start;
use super::state::{osd_mode, CollectionIdentity, ProgressState, SharedState};
use super::tray;
use super::volume::VolumeState;
use reyalpcisum_desktop_lyrics::{OsdMode, TimelineChar, TimelineLine};

/// 播放中的进度锚点与后台兜底间隔（1s）。
///
/// UI 在本地用单调时钟按 20Hz 插值；service 只用这个周期推送锚点并刷新
/// MPRIS 位置、OSD 漂移校准与 5s 进度落盘。暂停 / Idle 且 OSD 开启时同样
/// 用这个间隔做时钟重推与状态校验。
const PROGRESS_ANCHOR_INTERVAL: Duration = Duration::from_secs(1);
/// 命令之后补一次进度查询：seek 等命令不会改变播放状态，
/// 也不一定立即产生 bus 事件，需要短延迟后再校准一次。
const COMMAND_RESYNC_DELAY: Duration = Duration::from_millis(50);
/// MPRIS 音量属性发布的最小间隔；UI 不受这个防抖影响。
const MPRIS_VOLUME_INTERVAL: Duration = Duration::from_millis(120);
/// 播放中写盘进度的最小间隔；切换状态时会立即写。
const QUEUE_PROGRESS_INTERVAL: Duration = Duration::from_secs(5);

/// 宿主发往播放循环的命令：播放控制与心动续拉状态共用同一有序通道。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PlaybackCommand {
    Player(PlayerControllerCommand),
    /// 从封面卡启动合集：与播放命令同一批处理，成功后才记录合集身份。
    PlayCollection {
        collection: CollectionIdentity,
        command: PlayerControllerCommand,
    },
    /// 同步心动模式续拉状态；`Some(playlist_id)` 为开启，`None` 为关闭/清理。
    Heartbeat {
        playlist_id: Option<u64>,
    },
}

/// 一次在途的心动续拉请求；用于结果返回时校验会话、队列与歌曲未变化。
#[derive(Clone)]
struct HeartbeatInFlight {
    request_id: u64,
    generation: u64,
    seed_song_id: u64,
    queue: QueueSnapshot,
}

/// 后台请求回传的结果与发起时的校验快照。
struct HeartbeatResult {
    request: HeartbeatInFlight,
    result: Result<Vec<u64>, ServiceError>,
}

/// service 侧的心动续拉会话状态。
#[derive(Default)]
struct HeartbeatExtension {
    playlist_id: Option<u64>,
    generation: u64,
    next_request_id: u64,
    in_flight: Option<HeartbeatInFlight>,
}

impl HeartbeatExtension {
    /// 开启或关闭续拉；任何状态同步都会推进代际并丢弃旧请求。
    fn set(&mut self, playlist_id: Option<u64>) {
        self.generation = self.generation.wrapping_add(1);
        self.playlist_id = playlist_id;
        self.in_flight = None;
    }

    fn enabled(&self) -> bool {
        self.playlist_id.is_some()
    }

    fn begin(&mut self, seed_song_id: u64, queue: QueueSnapshot) -> HeartbeatInFlight {
        self.next_request_id = self.next_request_id.wrapping_add(1);
        let request = HeartbeatInFlight {
            request_id: self.next_request_id,
            generation: self.generation,
            seed_song_id,
            queue,
        };
        self.in_flight = Some(request.clone());
        request
    }
}

struct PlaybackRuntime {
    view: ActiveView,
    shared: Entity<SharedState>,
    progress: Entity<ProgressState>,
    volume: Entity<VolumeState>,
    tray: Arc<Mutex<tray::AppTray>>,
    commands: UnboundedReceiver<PlaybackCommand>,
    events: Receiver<PlayerControllerEvent>,
    /// 仅 service 进程持有：向已连接的 UI 推送心动续拉结果。
    ui: Arc<UiSupervisor>,
    heartbeat: HeartbeatExtension,
    heartbeat_service: MusicService,
    heartbeat_tx: UnboundedSender<HeartbeatResult>,
    heartbeat_rx: UnboundedReceiver<HeartbeatResult>,
    heartbeat_wakeup: Arc<Notify>,
    /// OSD 开关代际；变化时强制重推时间轴、模式与时钟。
    osd_epoch: Arc<AtomicU64>,
    /// 待发布到 MPRIS 的 latest 音量；UI 立即刷新，D-Bus 端防抖。
    mpris_volume: Option<u32>,
    mpris_volume_at: Option<Instant>,
    /// 最近一次提交落盘的队列与进度；用于跳过无变化的写入。
    saved_queue: QueueSnapshot,
    saved_progress: queue_store::StoredProgress,
    /// 最近一次发布到共享快照的恢复显示位置；仅变化时发布事件。
    published_restored_progress: Option<Duration>,
    /// 启动时没有独立的进度文件（升级迁移或首次运行）：第一次 settle 补写一次。
    progress_needs_write: bool,
    /// 播放中进度落盘的限流时间点，避免每个进度 tick 都写文件。
    last_progress_save: Instant,
    /// 本轮是否收到过队列事件；未置位时连快照都不导出。
    queue_dirty: bool,
    /// MV 覆盖层打开时拒绝任何会启动音乐播放的命令。
    mv_active: Arc<AtomicBool>,
    /// 共享快照 / 进度 / 音量变化后唤醒 service 的状态桥任务。
    state_bridge: StateBridgeWake,
}

/// 播放循环的唤醒源。命令、MPRIS、加载结果与 bus 事件都是即时唤醒；
/// `Tick` 只负责播放进度或 OSD 时钟的周期刷新。
enum Wake {
    Command(Option<PlaybackCommand>),
    Mpris(Option<PlayerControllerCommand>),
    Osd,
    Load,
    Bus,
    Heartbeat,
    MprisDone,
    Tick,
}

pub(super) async fn run(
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
    cx: &mut AsyncApp,
) {
    // 续拉请求在后台任务里使用独立的 MusicService 克隆；cookie 变化由共享客户端同步。
    let heartbeat_service = service.clone();
    let (mut controller, events) = match PlayerController::new(service) {
        Ok(pair) => pair,
        Err(error) => {
            publish(
                &shared,
                &progress,
                &volume,
                &view,
                &tray,
                &state_bridge,
                PlayerControllerEvent::Failed {
                    message: error.to_string(),
                    kind: PlaybackFailureKind::Player,
                },
                cx,
            );
            return;
        }
    };

    // 队列恢复必须在 MPRIS 建桥之前完成，让初始快照反映恢复后的状态。
    let mut progress_from_file = false;
    if let Some(loaded) = queue_store::load() {
        progress_from_file = loaded.progress_from_file;
        tokio_scope::scope(async {
            controller.restore_queue(
                loaded.queue.snapshot,
                loaded.queue.position,
                loaded.queue.duration,
                loaded.queue.playing,
            );
        })
        .await;
    }

    // MPRIS 是可选能力：D-Bus 获取失败（例如已有同名实例）时只记录，
    // 不影响主播放器。
    let (mpris, mut mpris_rx, mut mpris_run): (
        Option<MprisBridge>,
        Option<UnboundedReceiver<PlayerControllerCommand>>,
        Option<Pin<Box<dyn Future<Output = ()>>>>,
    ) = match tokio_scope::scope(MprisBridge::new("Reyalpcisum", "reyalpcisum")).await {
        Ok((bridge, receiver)) => {
            // LocalServerRunTask 可能 !Unpin 且 !Send；装箱后留在当前前台任务里轮询。
            let run: Pin<Box<dyn Future<Output = ()>>> = Box::pin(bridge.run());
            (Some(bridge), Some(receiver), Some(run))
        }
        Err(error) => {
            eprintln!("MPRIS bridge unavailable: {error}");
            (None, None, None)
        }
    };

    let (heartbeat_tx, heartbeat_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut runtime = PlaybackRuntime {
        view,
        shared,
        progress,
        volume,
        tray,
        commands,
        events,
        ui,
        heartbeat: HeartbeatExtension::default(),
        heartbeat_service,
        heartbeat_tx,
        heartbeat_rx,
        heartbeat_wakeup: Arc::new(Notify::new()),
        osd_epoch,
        mpris_volume: None,
        mpris_volume_at: None,
        saved_queue: controller.queue().snapshot(),
        saved_progress: stored_progress(&controller),
        published_restored_progress: None,
        progress_needs_write: !progress_from_file,
        last_progress_save: Instant::now(),
        queue_dirty: false,
        mv_active,
        state_bridge,
    };
    runtime
        .publish_snapshot(&controller, mpris.as_ref(), cx)
        .await;

    // 默认不自动播放；只有设置开启且恢复出的队列非空时才启动。
    let mut autoplay_started = false;
    if autoplay_queue_on_start() && !controller.queue().song_ids().is_empty() {
        autoplay_started = true;
        let command = if controller.current_song().is_some() {
            PlayerControllerCommand::Resume
        } else {
            // 队列存在但从未开始播放：Next 会把游标落到第一首。
            PlayerControllerCommand::Next
        };
        if let Err(error) = tokio_scope::scope(controller.handle(command)).await {
            runtime.report_error(error, cx);
        }
    }

    // 自动播放已由 begin_load 加载当前歌词与 URL；未自动播放时：
    // - 启动恢复阶段预取当前歌曲播放地址（只缓存、不播放），首次点击播放直接复用；
    // - 桌面歌词按设置开启时再在启动阶段为当前歌曲按需恢复歌词，其余情况保持 Empty。
    if !autoplay_started {
        controller.prefetch_current_url();
        let osd_enabled = cx.update(|cx| runtime.shared.read(cx).osd_enabled());
        let song_id = controller.current_song();
        let (shared_song_id, lyric_state) = cx.update(|cx| {
            let shared = runtime.shared.read(cx);
            let player = shared.player();
            (player.song_id(), player.lyric_state().clone())
        });
        if let Some(song_id) = startup_desktop_lyric_request(
            osd_enabled,
            autoplay_started,
            song_id,
            shared_song_id,
            &lyric_state,
        ) {
            if let Err(error) =
                tokio_scope::scope(controller.handle(PlayerControllerCommand::ReloadLyric {
                    song_id,
                    force: false,
                }))
                .await
            {
                runtime.report_error(error, cx);
            }
        }
    }

    // 所有唤醒源都是事件驱动；暂停 / Idle 且 OSD 关闭时不设置定时器。
    let load_wakeup = controller.load_wakeup();
    let bus_wakeup = controller.event_wakeup();
    let heartbeat_wakeup = Arc::clone(&runtime.heartbeat_wakeup);
    let mut last_tick = Instant::now();
    let mut resync_at: Option<Instant> = None;
    let mut osd_sync = OsdSyncState::new();
    let due = runtime
        .settle(&mut controller, mpris.as_ref(), &mut osd_sync, cx)
        .await;
    merge_deadline(&mut resync_at, due);

    loop {
        let interval = tick_interval(controller.state());
        let now = Instant::now();
        let periodic_due =
            interval.is_some_and(|interval| now.saturating_duration_since(last_tick) >= interval);
        let resync_due = resync_at.is_some_and(|at| now >= at);
        if periodic_due || resync_due {
            if periodic_due {
                last_tick = now;
            }
            if resync_due {
                resync_at = None;
            }
            let due = runtime
                .settle(&mut controller, mpris.as_ref(), &mut osd_sync, cx)
                .await;
            merge_deadline(&mut resync_at, due);
            continue;
        }

        let periodic_delay = interval
            .map(|interval| interval.saturating_sub(now.saturating_duration_since(last_tick)));
        let resync_delay = resync_at.map(|at| at.saturating_duration_since(now));
        let delay = match (periodic_delay, resync_delay) {
            (Some(periodic), Some(resync)) => Some(periodic.min(resync)),
            (periodic, resync) => periodic.or(resync),
        };
        let timer = delay.map(|delay| cx.background_executor().timer(delay));
        let wake = tokio_scope::scope(async {
            tokio::select! {
                command = runtime.commands.recv() => Wake::Command(command),
                command = recv_mpris(&mut mpris_rx) => Wake::Mpris(command),
                _ = wait_notify(Some(osd_wakeup.as_ref())) => Wake::Osd,
                _ = wait_notify(Some(load_wakeup.as_ref())) => Wake::Load,
                _ = wait_notify(bus_wakeup.as_deref()) => Wake::Bus,
                _ = wait_notify(Some(heartbeat_wakeup.as_ref())) => Wake::Heartbeat,
                _ = wait_mpris(&mut mpris_run) => Wake::MprisDone,
                _ = async move {
                    match timer {
                        Some(timer) => timer.await,
                        None => std::future::pending().await,
                    }
                } => Wake::Tick,
            }
        })
        .await;

        let ticked = matches!(wake, Wake::Tick);
        let mut batch: Vec<PlaybackCommand> = Vec::new();
        let mut pending_mpris = None;
        match wake {
            Wake::Command(None) => break,
            Wake::Command(Some(command)) => batch.push(command),
            Wake::Mpris(command) => {
                // UI / 托盘命令始终先于 MPRIS 命令处理，保持原有顺序。
                pending_mpris = command;
                if pending_mpris.is_none() {
                    mpris_rx = None;
                }
            }
            Wake::MprisDone => mpris_run = None,
            Wake::Osd | Wake::Load | Wake::Bus | Wake::Heartbeat | Wake::Tick => {}
        }

        while let Ok(command) = runtime.commands.try_recv() {
            batch.push(command);
        }
        if let Some(command) = pending_mpris {
            batch.push(PlaybackCommand::Player(command));
        }
        if let Some(receiver) = mpris_rx.as_mut() {
            while let Ok(command) = receiver.try_recv() {
                batch.push(PlaybackCommand::Player(command));
            }
        }
        let handled_command = !batch.is_empty();
        if handled_command {
            runtime.handle_commands(&mut controller, batch, cx).await;
        }

        if ticked {
            let now = Instant::now();
            if interval.is_some_and(|interval| now.saturating_duration_since(last_tick) >= interval)
            {
                last_tick = now;
            }
            if resync_at.is_some_and(|at| now >= at) {
                resync_at = None;
            }
        }
        if handled_command {
            resync_at = Some(Instant::now() + COMMAND_RESYNC_DELAY);
        }
        let due = runtime
            .settle(&mut controller, mpris.as_ref(), &mut osd_sync, cx)
            .await;
        merge_deadline(&mut resync_at, due);
    }
}

/// 把 MPRIS 音量防抖到期时间合入下一次唤醒时间；保留更早的那个。
fn merge_deadline(resync_at: &mut Option<Instant>, deadline: Option<Instant>) {
    if let Some(deadline) = deadline {
        *resync_at = Some(resync_at.map_or(deadline, |at| at.min(deadline)));
    }
}

/// 启动时是否为桌面歌词按需恢复当前歌曲歌词。
///
/// 仅在桌面歌词实际开启、未自动开始播放、当前歌曲已恢复且歌词状态为
/// `Empty`（未主动加载过）时触发；`Loading` / `Ready` 不重复请求。
fn startup_desktop_lyric_request(
    osd_enabled: bool,
    autoplay_started: bool,
    controller_song: Option<u64>,
    shared_song: Option<u64>,
    lyric_state: &LyricState,
) -> Option<u64> {
    if !osd_enabled || autoplay_started {
        return None;
    }
    let song_id = controller_song?;
    (shared_song == Some(song_id) && matches!(lyric_state, LyricState::Empty)).then_some(song_id)
}

/// 播放中按 1s 刷新进度锚点；非播放且 OSD 开启时同样 1s 兜底，
/// 其余情况完全依赖命令、MPRIS、加载结果与 bus 事件唤醒。
fn tick_interval(state: &PlaybackState) -> Option<Duration> {
    tick_interval_with_osd(state, reyalpcisum_desktop_lyrics::enabled())
}

fn tick_interval_with_osd(state: &PlaybackState, osd_enabled: bool) -> Option<Duration> {
    if state.is_playing() || osd_enabled {
        Some(PROGRESS_ANCHOR_INTERVAL)
    } else {
        None
    }
}

async fn recv_mpris(
    receiver: &mut Option<UnboundedReceiver<PlayerControllerCommand>>,
) -> Option<PlayerControllerCommand> {
    let Some(rx) = receiver.as_mut() else {
        return std::future::pending().await;
    };
    let command = rx.recv().await;
    if command.is_none() {
        *receiver = None;
    }
    command
}

async fn wait_notify(notify: Option<&Notify>) {
    match notify {
        Some(notify) => notify.notified().await,
        None => std::future::pending().await,
    }
}

async fn wait_mpris(run: &mut Option<Pin<Box<dyn Future<Output = ()>>>>) {
    match run {
        Some(run) => run.as_mut().await,
        None => std::future::pending().await,
    }
}

impl PlaybackRuntime {
    async fn handle_command(
        &self,
        controller: &mut PlayerController,
        command: PlayerControllerCommand,
        cx: &mut AsyncApp,
    ) -> bool {
        if self.mv_active.load(Ordering::Relaxed) && starts_music_playback(&command) {
            return false;
        }
        if let Err(error) = tokio_scope::scope(controller.handle(command)).await {
            self.report_error(error, cx);
            return false;
        }
        true
    }

    /// 把合集身份写入 service 的共享快照；revision 变化后由状态桥推给 UI。
    fn set_playing_collection(&self, collection: Option<CollectionIdentity>, cx: &mut AsyncApp) {
        let changed = cx.update(|cx| {
            self.shared.update(cx, |shared, cx| {
                let changed = shared.set_playing_collection(collection);
                if changed {
                    cx.notify();
                }
                changed
            })
        });
        if changed {
            self.state_bridge.notify();
        }
    }

    /// 一轮排空：`SetVolume` 按 latest-wins 合并成一条，其余命令保持原顺序。
    /// 音量先于本轮其他命令 flush，保证播放 / 切歌 / seek 的顺序语义不变。
    async fn handle_commands(
        &mut self,
        controller: &mut PlayerController,
        commands: Vec<PlaybackCommand>,
        cx: &mut AsyncApp,
    ) {
        for command in coalesce_volume_commands(commands) {
            match command {
                PlaybackCommand::Player(command) => {
                    if command_replaces_playing_collection(&command) {
                        self.set_playing_collection(None, cx);
                    }
                    let _ = self.handle_command(controller, command, cx).await;
                    if controller.queue().song_ids().is_empty() {
                        self.set_playing_collection(None, cx);
                    }
                }
                PlaybackCommand::PlayCollection {
                    collection,
                    command,
                } => {
                    let starts_queue = matches!(
                        &command,
                        PlayerControllerCommand::PlayQueue { .. }
                            | PlayerControllerCommand::PlayQueueAt { .. }
                            | PlayerControllerCommand::PlaySong { .. }
                    );
                    let handled = self.handle_command(controller, command, cx).await;
                    let started = handled
                        && starts_queue
                        && !controller.queue().song_ids().is_empty()
                        && matches!(
                            controller.state(),
                            PlaybackState::Loading | PlaybackState::Playing
                        );
                    self.set_playing_collection(started.then_some(collection), cx);
                }
                PlaybackCommand::Heartbeat { playlist_id } => {
                    self.heartbeat.set(playlist_id);
                }
            }
        }
    }

    /// 一次唤醒后的统一收敛：bus / 加载结果、UI / MPRIS 事件、OSD 状态。
    /// 命令之后也会调用，确保 seek 等无状态变化的命令立即校准进度。
    /// 返回 MPRIS 音量防抖还未到期的唤醒时间（如果有）。
    async fn settle(
        &mut self,
        controller: &mut PlayerController,
        mpris: Option<&MprisBridge>,
        osd_sync: &mut OsdSyncState,
        cx: &mut AsyncApp,
    ) -> Option<Instant> {
        if let Err(error) = tokio_scope::scope(controller.poll_events()).await {
            self.report_error(error, cx);
        }
        if let Err(error) = controller.poll_load() {
            self.report_error(error, cx);
        }
        self.drain_events(controller, mpris, cx).await;
        if self.process_heartbeat_results(controller, cx).await {
            // 续拉成功会追加队列并前进到下一首；这些事件仍需经过同一发布路径。
            self.drain_events(controller, mpris, cx).await;
        }
        if let Some(bridge) = mpris {
            self.flush_mpris_volume(bridge).await;
        }
        // 恢复显示状态必须在桌面歌词同步前写入共享快照。
        self.sync_restored_progress(controller, cx);
        sync_osd(&self.shared, &self.progress, &self.osd_epoch, osd_sync, cx);
        self.persist_queue(controller);
        self.persist_progress(controller);
        self.mpris_volume_deadline()
    }

    async fn publish_snapshot(
        &mut self,
        controller: &PlayerController,
        mpris: Option<&MprisBridge>,
        cx: &mut AsyncApp,
    ) {
        if let Some(bridge) = mpris {
            let result = tokio_scope::scope(bridge.publish_snapshot(
                controller.state(),
                controller.current_track(),
                controller.playback_position(),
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
            &self.volume,
            &self.view,
            &self.tray,
            &self.state_bridge,
            PlayerControllerEvent::StateChanged {
                state: PlaybackState::Idle,
            },
            cx,
        );
        publish(
            &self.shared,
            &self.progress,
            &self.volume,
            &self.view,
            &self.tray,
            &self.state_bridge,
            PlayerControllerEvent::CurrentSongChanged {
                song_id: controller.current_song(),
            },
            cx,
        );
        publish(
            &self.shared,
            &self.progress,
            &self.volume,
            &self.view,
            &self.tray,
            &self.state_bridge,
            PlayerControllerEvent::VolumeChanged {
                volume: controller.volume(),
            },
            cx,
        );
        publish(
            &self.shared,
            &self.progress,
            &self.volume,
            &self.view,
            &self.tray,
            &self.state_bridge,
            PlayerControllerEvent::RepeatModeChanged {
                mode: controller.queue().repeat(),
            },
            cx,
        );
        publish(
            &self.shared,
            &self.progress,
            &self.volume,
            &self.view,
            &self.tray,
            &self.state_bridge,
            PlayerControllerEvent::ShuffleChanged {
                enabled: controller.is_shuffled(),
            },
            cx,
        );
        publish(
            &self.shared,
            &self.progress,
            &self.volume,
            &self.view,
            &self.tray,
            &self.state_bridge,
            PlayerControllerEvent::QueueChanged {
                song_ids: Arc::new(controller.queue().play_order().to_vec()),
            },
            cx,
        );
        // 恢复出的队列在真正播放前也把上次的进度与总时长展示出来。
        publish(
            &self.shared,
            &self.progress,
            &self.volume,
            &self.view,
            &self.tray,
            &self.state_bridge,
            PlayerControllerEvent::PositionChanged {
                position: controller.playback_position(),
            },
            cx,
        );
        publish(
            &self.shared,
            &self.progress,
            &self.volume,
            &self.view,
            &self.tray,
            &self.state_bridge,
            PlayerControllerEvent::DurationChanged {
                duration: controller.playback_duration(),
            },
            cx,
        );
        self.publish_restored_progress(controller.restored_progress(), cx);
    }

    /// 只在控制器恢复显示状态变化时发布事件，避免每个 tick 重复投影。
    fn sync_restored_progress(&mut self, controller: &PlayerController, cx: &mut AsyncApp) {
        let position = controller.restored_progress();
        if position == self.published_restored_progress {
            return;
        }
        self.publish_restored_progress(position, cx);
    }

    fn publish_restored_progress(&mut self, position: Option<Duration>, cx: &mut AsyncApp) {
        self.published_restored_progress = position;
        publish(
            &self.shared,
            &self.progress,
            &self.volume,
            &self.view,
            &self.tray,
            &self.state_bridge,
            PlayerControllerEvent::RestoredProgressChanged { position },
            cx,
        );
    }

    async fn drain_events(
        &mut self,
        controller: &PlayerController,
        mpris: Option<&MprisBridge>,
        cx: &mut AsyncApp,
    ) {
        let mut batch = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            batch.push(event);
        }
        for event in coalesce_volume_events(batch) {
            if let PlayerControllerEvent::EndOfQueue { reason } = &event {
                match reason {
                    EndOfQueueReason::Finished => self.start_heartbeat_request(controller),
                    EndOfQueueReason::ManualNext | EndOfQueueReason::ManualPrevious => {
                        let _ = self
                            .ui
                            .send_event(ServiceCommand::PlaybackBoundary { reason: *reason });
                    }
                }
            }
            if let PlayerControllerEvent::VolumeChanged { volume } = event {
                // 先让 UI 拿到最新值，再做可能阻塞的 D-Bus 发布。
                publish(
                    &self.shared,
                    &self.progress,
                    &self.volume,
                    &self.view,
                    &self.tray,
                    &self.state_bridge,
                    PlayerControllerEvent::VolumeChanged { volume },
                    cx,
                );
                // D-Bus 端只保留 latest，按 120ms 防抖发布。
                if let Some(bridge) = mpris {
                    self.mpris_volume = Some(volume);
                    self.flush_mpris_volume(bridge).await;
                }
                continue;
            }
            if queue_event(&event) {
                self.queue_dirty = true;
            }
            if let Some(bridge) = mpris {
                if let Err(error) = tokio_scope::scope(bridge.apply_event(&event)).await {
                    eprintln!("Publishing MPRIS event failed: {error}");
                }
            }
            publish(
                &self.shared,
                &self.progress,
                &self.volume,
                &self.view,
                &self.tray,
                &self.state_bridge,
                event,
                cx,
            );
        }
    }

    /// 只在队列事件置脏后导出快照；内容与上次落盘一致时跳过写文件。
    fn persist_queue(&mut self, controller: &PlayerController) {
        if !self.queue_dirty {
            return;
        }
        self.queue_dirty = false;
        let snapshot = controller.queue().snapshot();
        if snapshot == self.saved_queue {
            return;
        }
        // 只写队列文件，进度由 `persist_progress` 独立落盘。
        queue_store::save_queue(&snapshot);
        self.saved_queue = snapshot;
    }

    /// 记录播放进度：播放中每 5 秒写一次，播放态变化、
    /// 暂停 / 结束 / 停止 / 失败时立即写。
    fn persist_progress(&mut self, controller: &PlayerController) {
        let progress = stored_progress(controller);
        let playing_changed = progress.playing != self.saved_progress.playing;
        if !progress_write_allowed(
            controller.state().is_playing(),
            playing_changed,
            self.last_progress_save.elapsed(),
            self.progress_needs_write,
        ) {
            return;
        }
        if progress == self.saved_progress && !self.progress_needs_write {
            return;
        }
        queue_store::save_progress(&progress);
        self.saved_progress = progress;
        self.progress_needs_write = false;
        self.last_progress_save = Instant::now();
    }

    /// 在防抖窗口结束后把 latest 音量写到 MPRIS；没有待发值或还没到期时为空操作。
    async fn flush_mpris_volume(&mut self, bridge: &MprisBridge) {
        let Some(volume) = self.mpris_volume else {
            return;
        };
        let now = Instant::now();
        if !mpris_volume_due(self.mpris_volume_at, now) {
            return;
        }
        self.mpris_volume = None;
        self.mpris_volume_at = Some(now);
        if trace_enabled() {
            eprintln!("[player-trace] mpris_volume published={volume}");
        }
        let event = PlayerControllerEvent::VolumeChanged { volume };
        if let Err(error) = tokio_scope::scope(bridge.apply_event(&event)).await {
            eprintln!("Publishing MPRIS event failed: {error}");
        }
    }

    /// 有待发布的音量时返回下次检查时间，供播放循环唤醒。
    fn mpris_volume_deadline(&self) -> Option<Instant> {
        self.mpris_volume?;
        Some(
            self.mpris_volume_at
                .map_or_else(Instant::now, |last| last + MPRIS_VOLUME_INTERVAL),
        )
    }

    /// 自然播到队尾且心动开启、非循环、无在途请求时，后台续拉下一批推荐。
    /// 网络请求放到 tokio worker，不阻塞播放循环的进度、命令与 MPRIS。
    fn start_heartbeat_request(&mut self, controller: &PlayerController) {
        if !self.heartbeat.enabled() || self.heartbeat.in_flight.is_some() {
            return;
        }
        if self.mv_active.load(Ordering::Relaxed) {
            return;
        }
        if controller.queue().repeat() != RepeatMode::None {
            return;
        }
        let Some(seed_song_id) = controller.current_song() else {
            return;
        };
        let Some(playlist_id) = self.heartbeat.playlist_id else {
            return;
        };
        let request = self
            .heartbeat
            .begin(seed_song_id, controller.queue().snapshot());
        let worker_request = request.clone();
        let service = self.heartbeat_service.clone();
        let tx = self.heartbeat_tx.clone();
        let wakeup = Arc::clone(&self.heartbeat_wakeup);
        tokio_scope::handle().spawn(async move {
            let result = service
                .heartbeat_songs(seed_song_id, playlist_id)
                .await
                .map(|songs| songs.iter().map(Song::id).collect());
            let _ = tx.send(HeartbeatResult {
                request: worker_request,
                result,
            });
            wakeup.notify_one();
        });
    }

    /// 处理后台续拉结果；返回是否需要再次发布控制器事件。
    async fn process_heartbeat_results(
        &mut self,
        controller: &mut PlayerController,
        cx: &mut AsyncApp,
    ) -> bool {
        let mut publishes_events = false;
        while let Ok(outcome) = self.heartbeat_rx.try_recv() {
            let matches_in_flight = self
                .heartbeat
                .in_flight
                .as_ref()
                .is_some_and(|current| current.request_id == outcome.request.request_id);
            if !matches_in_flight {
                continue;
            }
            self.heartbeat.in_flight = None;
            let queue = controller.queue().snapshot();
            if !heartbeat_result_applies(
                self.heartbeat.enabled(),
                self.heartbeat.generation,
                controller.current_song(),
                &queue,
                controller.state(),
                self.mv_active.load(Ordering::Relaxed),
                &outcome.request,
            ) {
                // 结果返回前心动状态、循环模式、播放状态、当前歌曲或队列已变化：
                // 静默丢弃，避免在 Stop / 重播 / MV 期间自动切歌。
                continue;
            }
            match outcome.result {
                Err(error) => {
                    let kind = heartbeat_failure_kind(&error);
                    let message = error.to_string();
                    self.fail_heartbeat(kind, message);
                }
                Ok(ids) => {
                    let new_ids = new_heartbeat_song_ids(ids, &queue.song_ids);
                    if new_ids.is_empty() {
                        self.fail_heartbeat(HeartbeatFailureKind::Empty, String::new());
                        continue;
                    }
                    let _ = self
                        .handle_command(
                            controller,
                            PlayerControllerCommand::Enqueue { song_ids: new_ids },
                            cx,
                        )
                        .await;
                    let _ = self
                        .handle_command(controller, PlayerControllerCommand::Next, cx)
                        .await;
                    let song_ids = controller.queue().song_ids().to_vec();
                    self.ui
                        .send_event(ServiceCommand::HeartbeatQueue { song_ids });
                    publishes_events = true;
                }
            }
        }
        publishes_events
    }

    /// 失败或无新歌：清空续拉状态并通知 UI 关闭心动模式。
    fn fail_heartbeat(&mut self, kind: HeartbeatFailureKind, message: String) {
        self.heartbeat.set(None);
        self.ui
            .send_event(ServiceCommand::HeartbeatFailed { kind, message });
    }

    fn report_error(&self, error: ControllerError, cx: &mut AsyncApp) {
        let kind = error.failure_kind();
        publish(
            &self.shared,
            &self.progress,
            &self.volume,
            &self.view,
            &self.tray,
            &self.state_bridge,
            PlayerControllerEvent::Failed {
                message: error.to_string(),
                kind,
            },
            cx,
        );
    }
}

/// 续拉结果返回时再次校验：心动开启且代际未变、仍停在队尾且未打开 MV、
/// 循环仍为 None、当前歌曲与队列未变。
fn heartbeat_result_applies(
    enabled: bool,
    generation: u64,
    current_song: Option<u64>,
    queue: &QueueSnapshot,
    state: &PlaybackState,
    mv_active: bool,
    request: &HeartbeatInFlight,
) -> bool {
    enabled
        && !mv_active
        && matches!(state, PlaybackState::Ended)
        && generation == request.generation
        && current_song == Some(request.seed_song_id)
        && queue.repeat == RepeatMode::None
        && queue == &request.queue
}

/// 按返回顺序去重，并过滤掉当前队列已存在的歌曲 ID（含种子歌）。
fn new_heartbeat_song_ids(recommended: Vec<u64>, existing: &[u64]) -> Vec<u64> {
    let existing: HashSet<u64> = existing.iter().copied().collect();
    let mut seen = HashSet::new();
    recommended
        .into_iter()
        .filter(|id| !existing.contains(id) && seen.insert(*id))
        .collect()
}

fn heartbeat_failure_kind(error: &ServiceError) -> HeartbeatFailureKind {
    match error {
        ServiceError::AuthRequired(_) => HeartbeatFailureKind::AuthRequired,
        ServiceError::Api { code: 301, .. } => HeartbeatFailureKind::Api301,
        _ => HeartbeatFailureKind::Other,
    }
}

/// 当前需要落盘的播放进度；与队列文件分开写入。
fn stored_progress(controller: &PlayerController) -> queue_store::StoredProgress {
    stored_progress_for(
        controller.current_song(),
        controller.playback_position(),
        controller.playback_duration(),
        controller.state().is_playing(),
        controller.restored_progress(),
    )
}

fn stored_progress_for(
    song_id: Option<u64>,
    position: Duration,
    duration: Duration,
    state_playing: bool,
    restored_progress: Option<Duration>,
) -> queue_store::StoredProgress {
    queue_store::StoredProgress {
        song_id,
        position,
        duration,
        playing: stored_playing(state_playing, restored_progress),
    }
}

/// 落盘的「是否正在播放」：恢复出的上次播放态也视为播放意图，
/// 避免启动后第一次 settle 就把 progress 文件里的 playing 抹成 false。
fn stored_playing(state_playing: bool, restored_progress: Option<Duration>) -> bool {
    state_playing || restored_progress.is_some()
}

/// 播放中进度落盘是否允许：播放态变化（尤其进入 Playing）与首次补写
/// 不受 5 秒节流限制；非播放态（暂停 / 停止 / 结束 / 失败）立即写。
fn progress_write_allowed(
    state_playing: bool,
    playing_changed: bool,
    since_last_save: Duration,
    needs_write: bool,
) -> bool {
    !state_playing || playing_changed || needs_write || since_last_save >= QUEUE_PROGRESS_INTERVAL
}

/// 只有会改变持久化队列状态的事件才需要触发落盘。
/// MV 打开时，这些命令会重新加载或启动音频，必须拒绝；音量/设备/停止等安全命令放行。
fn starts_music_playback(command: &PlayerControllerCommand) -> bool {
    matches!(
        command,
        PlayerControllerCommand::PlayQueue { .. }
            | PlayerControllerCommand::PlayQueueAt { .. }
            | PlayerControllerCommand::PlaySong { .. }
            | PlayerControllerCommand::JumpTo { .. }
            | PlayerControllerCommand::Next
            | PlayerControllerCommand::Previous
            | PlayerControllerCommand::Resume
            | PlayerControllerCommand::TogglePlayPause
    )
}

/// 替换/开始新队列的命令必须清掉旧封面卡合集身份。
///
/// `Next`/`Previous`/`JumpTo`/`Enqueue`/`Shuffle` 仍属于当前队列，
/// 不改变播放来源；`ReorderQueue` 会整条替换队列（含心动模式切换），需要清除。
fn command_replaces_playing_collection(command: &PlayerControllerCommand) -> bool {
    matches!(
        command,
        PlayerControllerCommand::PlayQueue { .. }
            | PlayerControllerCommand::PlayQueueAt { .. }
            | PlayerControllerCommand::PlaySong { .. }
            | PlayerControllerCommand::ReorderQueue { .. }
    )
}

fn queue_event(event: &PlayerControllerEvent) -> bool {
    matches!(
        event,
        PlayerControllerEvent::QueueChanged { .. }
            | PlayerControllerEvent::CurrentSongChanged { .. }
            | PlayerControllerEvent::RepeatModeChanged { .. }
            | PlayerControllerEvent::ShuffleChanged { .. }
    )
}

/// `SetVolume` 只保留本轮最后一个值，其他命令按原顺序跟随。
///
/// 鼠标拖动可能在一轮里排空几十条命令；逐条调用 GStreamer 和 MPRIS
/// 会让主线程工作量随事件数线性增长。
fn coalesce_volume_commands(commands: Vec<PlaybackCommand>) -> Vec<PlaybackCommand> {
    let mut latest_volume = None;
    let mut rest = Vec::with_capacity(commands.len());
    for command in commands {
        match command {
            PlaybackCommand::Player(PlayerControllerCommand::SetVolume { volume }) => {
                latest_volume = Some(volume);
            }
            other => rest.push(other),
        }
    }
    let mut coalesced = Vec::with_capacity(rest.len() + usize::from(latest_volume.is_some()));
    if let Some(volume) = latest_volume {
        coalesced.push(PlaybackCommand::Player(
            PlayerControllerCommand::SetVolume { volume },
        ));
    }
    coalesced.extend(rest);
    coalesced
}

/// 同一批 `VolumeChanged` 只保留最后一个，MPRIS 与 UI 每批最多收到一次。
fn coalesce_volume_events(events: Vec<PlayerControllerEvent>) -> Vec<PlayerControllerEvent> {
    let mut latest_volume = None;
    let mut rest = Vec::with_capacity(events.len());
    for event in events {
        match event {
            PlayerControllerEvent::VolumeChanged { volume } => latest_volume = Some(volume),
            other => rest.push(other),
        }
    }
    if let Some(volume) = latest_volume {
        rest.push(PlayerControllerEvent::VolumeChanged { volume });
    }
    rest
}

/// MPRIS 音量属性的防抖窗口是否已过。
fn mpris_volume_due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|last| now.saturating_duration_since(last) >= MPRIS_VOLUME_INTERVAL)
}

fn trace_enabled() -> bool {
    static TRACE: OnceLock<bool> = OnceLock::new();
    *TRACE.get_or_init(|| {
        std::env::var("REYALPCISUM_TRACE_PLAYER")
            .map(|value| value != "0")
            .unwrap_or(false)
    })
}

/// 托盘可能在没有主窗口时仍需同步，因此不依赖 `AppShell::apply_playback_event`。
fn sync_tray(
    tray: &Arc<Mutex<tray::AppTray>>,
    shared: &Entity<SharedState>,
    event: &PlayerControllerEvent,
    cx: &mut AsyncApp,
) {
    if !matches!(
        event,
        PlayerControllerEvent::StateChanged { .. }
            | PlayerControllerEvent::TrackInfoChanged { .. }
            | PlayerControllerEvent::RepeatModeChanged { .. }
    ) {
        return;
    }
    let _ = cx.update(|cx| {
        let player = shared.read(cx).player();
        let title = player
            .track()
            .map(|track| track.title().to_string())
            .unwrap_or_else(|| "Reyalpcisum".to_string());
        if let Ok(tray) = tray.lock() {
            tray.sync(player.state().is_playing(), &title, player.repeat());
        }
    });
}

/// 进度事件只刷新 ProgressState 相关子视图，不进入根视图通知路径。
fn is_progress_event(event: &PlayerControllerEvent) -> bool {
    matches!(
        event,
        PlayerControllerEvent::PositionChanged { .. }
            | PlayerControllerEvent::DurationChanged { .. }
    )
}

/// 低频事件是否必须让当前 AppShell 重绘。
///
/// 播放条与沉浸页的播放按钮在 `AppShell::render` 中直接读取 SharedState；
/// vendored GPUI 对普通 Entity 的 notify 不会失效已缓存的根视图，
/// 所以共享快照变化时必须显式 notify 根视图。视图本地状态变化同理。
/// 进度由 ProgressState 单独刷新（service 低频锚点 + UI 本地插值），
/// 不触发整棵 AppShell 重建。
fn view_refresh_needed(
    event: &PlayerControllerEvent,
    shared_changed: bool,
    view_changed: bool,
) -> bool {
    !is_progress_event(event) && (shared_changed || view_changed)
}

fn publish(
    shared: &Entity<SharedState>,
    progress: &Entity<ProgressState>,
    volume: &Entity<VolumeState>,
    view: &ActiveView,
    tray: &Arc<Mutex<tray::AppTray>>,
    state_bridge: &StateBridgeWake,
    event: PlayerControllerEvent,
    cx: &mut AsyncApp,
) {
    let trace = trace_enabled();
    let event_desc = trace.then(|| format!("{event:?}"));

    // 音量走独立实体：拖动中的回传直接丢弃，不写 SharedState、
    // 也不重建根视图；非拖动时的回传只刷新两个音量视图。
    if let PlayerControllerEvent::VolumeChanged { volume: level } = event {
        let accepted = cx.update(|cx| {
            volume.update(cx, |state, cx| {
                let before = state.ratio();
                state.apply_returned(level, cx);
                state.ratio() != before
            })
        });
        if accepted {
            state_bridge.notify();
        }
        if let Some(event) = event_desc {
            eprintln!("[player-trace] publish event={event} volume_only=true accepted={accepted}");
        }
        return;
    }

    // 低频快照先写入；进度走独立实体，避免带着整棵 AppShell 重绘。
    // SharedState 只在真正变化时 notify。
    let shared_changed = cx.update(|cx| {
        let shared_changed = shared.update(cx, |shared, _| shared.apply_playback_event(&event));
        let extrapolating = shared.read(cx).player().progress_running();
        progress.update(cx, |progress, cx| {
            if progress.set_extrapolating(extrapolating, Instant::now()) {
                cx.notify();
            }
        });
        shared_changed
    });
    let shared_applied = true;

    let is_progress = is_progress_event(&event);

    if is_progress {
        let progress_changed = cx.update(|cx| {
            progress.update(cx, |progress, cx| {
                let changed = progress.apply(&event);
                if changed {
                    cx.notify();
                }
                changed
            })
        });
        if shared_changed {
            // 拖动预览被清掉时，只需让读取预览的进度视图刷新。
            let _ = cx.update(|cx| shared.update(cx, |_, cx| cx.notify()));
        }
        if shared_changed || progress_changed {
            state_bridge.notify();
        }
        if let Some(event) = event_desc {
            eprintln!(
                "[player-trace] publish event={event} shared_applied={shared_applied} shared_changed={shared_changed} progress_only=true"
            );
        }
        return;
    }

    if shared_changed {
        let _ = cx.update(|cx| shared.update(cx, |_, cx| cx.notify()));
        state_bridge.notify();
    }
    sync_tray(tray, shared, &event, cx);
    let current = view.lock().ok().and_then(|guard| guard.clone());
    let (view_changed, view_notified) = if let Some(current) = current {
        current
            .update(cx, |view, cx| {
                let changed = view.apply_playback_event(&event, cx);
                // 共享快照变化也要重绘根视图：播放条与沉浸页直接读取它。
                let notify = view_refresh_needed(&event, shared_changed, changed);
                if notify {
                    cx.notify();
                }
                (changed, notify)
            })
            .unwrap_or((false, false))
    } else {
        (false, false)
    };
    if let Some(event) = event_desc {
        eprintln!(
            "[player-trace] publish event={event} shared_applied={shared_applied} shared_changed={shared_changed} view_changed={view_changed} view_notified={view_notified}"
        );
    }
}

/// 记录上一帧已推送给 OSD 的歌词时间轴与时钟状态。
struct OsdSyncState {
    /// 构建 `timeline` 时使用的歌词句柄；歌词在 `Arc` 内不可变，
    /// 指针身份不变即可直接复用缓存。
    lyric: Option<Arc<Lyric>>,
    timeline: Vec<TimelineLine>,
    mode: OsdMode,
    playing: bool,
    last_clock: Instant,
    last_position: Duration,
    last_preview: Option<Duration>,
    was_enabled: bool,
    /// 上一次同步时的 OSD 开关代际。
    last_epoch: u64,
}

impl OsdSyncState {
    fn new() -> Self {
        Self {
            lyric: None,
            timeline: Vec::new(),
            mode: OsdMode::Idle,
            playing: false,
            last_clock: Instant::now(),
            last_position: Duration::ZERO,
            last_preview: None,
            was_enabled: false,
            last_epoch: 0,
        }
    }
}

/// 只在切歌 / 播放状态变化 / seek / 拖动预览时推送，其余时间由 OSD 本地插值。
fn sync_osd(
    shared: &Entity<SharedState>,
    progress: &Entity<ProgressState>,
    osd_epoch: &AtomicU64,
    sync: &mut OsdSyncState,
    cx: &mut AsyncApp,
) {
    let epoch = osd_epoch.load(Ordering::Acquire);
    if !reyalpcisum_desktop_lyrics::enabled() {
        sync.was_enabled = false;
        sync.last_epoch = epoch;
        return;
    }
    // OSD 实例可能刚重建：即使缓存未变也要完整重推一次。
    // 用代际而不是只看 enabled，避免“关闭后立刻重开”被合并成一次唤醒时漏推。
    let resend = !sync.was_enabled || sync.last_epoch != epoch;
    sync.was_enabled = true;
    sync.last_epoch = epoch;
    // 只把需要的数据读成拥有所有权的值；SharedState / ProgressState 的读借用
    // 不跨越下面的 OSD 命令发送。
    let (playing, mode, lyric, position, preview) = cx.update(|cx| {
        let shared = shared.read(cx);
        let progress = progress.read(cx);
        let player = shared.player();
        let restored = player.restored_progress();
        (
            // 恢复显示期间固定为暂停/静止样式，也不被加载中引擎上报的 0 进度覆盖。
            player.state().is_playing() && restored.is_none(),
            osd_mode(player),
            player.lyric_arc(),
            restored.unwrap_or_else(|| progress.anchor_position()),
            shared.scrub_preview().map(|(_, target)| target),
        )
    });

    // 歌词 `Arc` 内不可变：指针未变且不是重推时直接复用缓存，
    // 避免每帧构建 Vec<TimelineLine> 并逐行分配字符串。
    let lyric_changed = lyric_identity_changed(sync.lyric.as_ref(), &lyric);
    if resend || lyric_changed {
        let timeline = timeline_from_lyric(&lyric);
        reyalpcisum_desktop_lyrics::publish_timeline(timeline.clone());
        sync.lyric = Some(lyric);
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
    // 播放中锚点本身会随 1s 周期推进；与本地预期位置比较才能识别真正的 seek，
    // 否则每个 1s tick 都会被误判为 seek 而重推 OSD 时钟。
    let seeked = osd_anchor_seeked(
        sync.last_position,
        sync.playing,
        sync.last_clock.elapsed(),
        sync.last_preview,
        anchor_position,
    );
    if resend
        || lyric_changed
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

/// 锚点是否偏离本地外推的预期位置（真正的 seek）。
///
/// 播放中预期位置随上次锚点发布时间推进；距离超过 250ms 才视为 seek，
/// 避免 1s 锚点周期的正常前进触发 OSD 时钟重推。拖动预览期间不判定。
fn osd_anchor_seeked(
    last_position: Duration,
    last_playing: bool,
    elapsed: Duration,
    last_preview: Option<Duration>,
    anchor_position: Duration,
) -> bool {
    if last_preview.is_some() {
        return false;
    }
    let expected = if last_playing {
        last_position.saturating_add(elapsed)
    } else {
        last_position
    };
    expected.abs_diff(anchor_position) > Duration::from_millis(250)
}

/// 歌词句柄身份是否变化。`Lyric` 在 `Arc` 内不可变，
/// 因此指针相同就等价于内容相同，无需哈希或逐行比较。
fn lyric_identity_changed(cached: Option<&Arc<Lyric>>, current: &Arc<Lyric>) -> bool {
    cached.is_none_or(|cached| !Arc::ptr_eq(cached, current))
}

/// 把歌词投影成 OSD 时间轴；只在歌词句柄变化或 OSD 重新启用时调用。
///
/// 这是 `osd_frame` 与播放循环共用的唯一转换，保证两边的字符时间字段一致。
pub(super) fn timeline_from_lyric(lyric: &Lyric) -> Vec<TimelineLine> {
    lyric
        .lines()
        .iter()
        .map(|line| TimelineLine {
            time: line.time(),
            text: line.text().to_string(),
            chars: line
                .chars()
                .iter()
                .map(|ch| TimelineChar {
                    start: ch.start(),
                    duration: ch.duration(),
                    len: ch.byte_len(),
                })
                .collect(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use reyalpcisum_core::library::model::{LyricChar, LyricLine};
    use reyalpcisum_core::library::queue::RepeatMode;
    use reyalpcisum_core::player::model::TrackInfo;

    #[test]
    fn timeline_follows_lyric_order_and_text() {
        let lyric = Lyric::new(vec![
            LyricLine::new(Duration::from_secs(3), "third"),
            LyricLine::new(Duration::ZERO, "first"),
            LyricLine::new(Duration::from_secs(2), "second"),
        ]);

        assert_eq!(
            timeline_from_lyric(&lyric),
            vec![
                TimelineLine {
                    time: Duration::ZERO,
                    text: "first".to_owned(),
                    chars: Vec::new(),
                },
                TimelineLine {
                    time: Duration::from_secs(2),
                    text: "second".to_owned(),
                    chars: Vec::new(),
                },
                TimelineLine {
                    time: Duration::from_secs(3),
                    text: "third".to_owned(),
                    chars: Vec::new(),
                },
            ]
        );
    }

    #[test]
    fn empty_lyric_yields_empty_timeline() {
        assert!(timeline_from_lyric(&Lyric::default()).is_empty());
    }

    #[test]
    fn timeline_carries_real_char_times() {
        let lyric = Lyric::new(vec![LyricLine::with_chars(
            Duration::ZERO,
            "都 是",
            vec![
                LyricChar::new(Duration::ZERO, Duration::from_millis(1_000), 4),
                LyricChar::new(Duration::from_millis(1_200), Duration::from_millis(800), 3),
            ],
        )]);

        let timeline = timeline_from_lyric(&lyric);
        assert_eq!(timeline.len(), 1);
        assert_eq!(timeline[0].text, "都 是");
        assert_eq!(
            timeline[0].chars,
            vec![
                TimelineChar {
                    start: Duration::ZERO,
                    duration: Duration::from_millis(1_000),
                    len: 4,
                },
                TimelineChar {
                    start: Duration::from_millis(1_200),
                    duration: Duration::from_millis(800),
                    len: 3,
                },
            ]
        );
    }

    #[test]
    fn startup_desktop_lyric_only_restores_when_osd_enabled_and_idle_empty() {
        assert_eq!(
            startup_desktop_lyric_request(true, false, Some(7), Some(7), &LyricState::Empty),
            Some(7)
        );
        assert_eq!(
            startup_desktop_lyric_request(false, false, Some(7), Some(7), &LyricState::Empty),
            None
        );
        assert_eq!(
            startup_desktop_lyric_request(true, true, Some(7), Some(7), &LyricState::Empty),
            None
        );
        assert_eq!(
            startup_desktop_lyric_request(true, false, Some(7), Some(7), &LyricState::Loading),
            None
        );
        assert_eq!(
            startup_desktop_lyric_request(true, false, Some(7), Some(8), &LyricState::Empty),
            None
        );
        assert_eq!(
            startup_desktop_lyric_request(true, false, None, None, &LyricState::Empty),
            None
        );
    }

    #[test]
    fn only_queue_events_mark_the_queue_dirty() {
        let queue_events = [
            PlayerControllerEvent::QueueChanged {
                song_ids: Arc::new(vec![1]),
            },
            PlayerControllerEvent::CurrentSongChanged { song_id: Some(1) },
            PlayerControllerEvent::RepeatModeChanged {
                mode: RepeatMode::One,
            },
            PlayerControllerEvent::ShuffleChanged { enabled: true },
        ];
        for event in queue_events {
            assert!(queue_event(&event), "{event:?} should mark the queue dirty");
        }

        let other_events = [
            PlayerControllerEvent::PositionChanged {
                position: Duration::from_secs(1),
            },
            PlayerControllerEvent::VolumeChanged { volume: 50 },
            PlayerControllerEvent::StateChanged {
                state: PlaybackState::Idle,
            },
        ];
        for event in other_events {
            assert!(
                !queue_event(&event),
                "{event:?} must not mark the queue dirty"
            );
        }
    }

    #[test]
    fn volume_commands_collapse_to_the_last_value_without_reordering() {
        let commands = vec![
            PlaybackCommand::Player(PlayerControllerCommand::SetVolume { volume: 10 }),
            PlaybackCommand::Player(PlayerControllerCommand::Next),
            PlaybackCommand::Player(PlayerControllerCommand::SetVolume { volume: 20 }),
            PlaybackCommand::Player(PlayerControllerCommand::SetVolume { volume: 30 }),
            PlaybackCommand::Player(PlayerControllerCommand::Seek {
                position: Duration::from_secs(5),
            }),
            PlaybackCommand::Player(PlayerControllerCommand::SetVolume { volume: 40 }),
        ];
        assert_eq!(
            coalesce_volume_commands(commands),
            vec![
                PlaybackCommand::Player(PlayerControllerCommand::SetVolume { volume: 40 }),
                PlaybackCommand::Player(PlayerControllerCommand::Next),
                PlaybackCommand::Player(PlayerControllerCommand::Seek {
                    position: Duration::from_secs(5),
                }),
            ]
        );
    }

    #[test]
    fn no_volume_command_leaves_other_order_intact() {
        let commands = vec![
            PlaybackCommand::Player(PlayerControllerCommand::Pause),
            PlaybackCommand::Heartbeat {
                playlist_id: Some(42),
            },
            PlaybackCommand::Player(PlayerControllerCommand::Next),
        ];
        assert_eq!(coalesce_volume_commands(commands.clone()), commands);
    }

    #[test]
    fn queue_replacement_commands_clear_the_playing_collection() {
        for command in [
            PlayerControllerCommand::PlayQueue {
                song_ids: vec![1, 2],
            },
            PlayerControllerCommand::PlayQueueAt {
                song_ids: vec![1, 2],
                start_song_id: 1,
                start_source: None,
                start_track: None,
                shuffle: false,
                repeat: None,
            },
            PlayerControllerCommand::PlaySong { song_id: 1 },
            PlayerControllerCommand::ReorderQueue {
                song_ids: vec![2, 1],
            },
        ] {
            assert!(
                command_replaces_playing_collection(&command),
                "{command:?} must clear the playing collection"
            );
        }

        for command in [
            PlayerControllerCommand::Next,
            PlayerControllerCommand::Previous,
            PlayerControllerCommand::Pause,
            PlayerControllerCommand::Resume,
            PlayerControllerCommand::Stop,
            PlayerControllerCommand::Enqueue { song_ids: vec![3] },
            PlayerControllerCommand::JumpTo {
                song_id: 2,
                start_source: None,
                start_track: None,
            },
            PlayerControllerCommand::MoveQueueTrack {
                song_id: 2,
                direction: reyalpcisum_core::library::queue::QueueMoveDirection::Up,
                expected_current_song: Some(1),
            },
            PlayerControllerCommand::SetShuffle { enabled: true },
            PlayerControllerCommand::SetRepeat {
                mode: RepeatMode::None,
            },
        ] {
            assert!(
                !command_replaces_playing_collection(&command),
                "{command:?} must keep the current collection"
            );
        }
    }

    #[test]
    fn heartbeat_filter_keeps_order_dedups_and_excludes_existing() {
        assert_eq!(
            new_heartbeat_song_ids(vec![3, 3, 4, 1, 5, 4, 2], &[1, 2]),
            vec![3, 4, 5]
        );
        assert!(new_heartbeat_song_ids(vec![1, 2], &[1, 2]).is_empty());
        assert!(new_heartbeat_song_ids(Vec::new(), &[1, 2]).is_empty());
    }

    #[test]
    fn heartbeat_result_is_dropped_when_session_state_changed() {
        let queue = QueueSnapshot {
            song_ids: vec![1, 2],
            play_order: vec![1, 2],
            current_song: Some(2),
            repeat: RepeatMode::None,
            shuffle: false,
        };
        let mut extension = HeartbeatExtension::default();
        extension.set(Some(42));
        let request = extension.begin(2, queue.clone());

        assert!(heartbeat_result_applies(
            extension.enabled(),
            extension.generation,
            Some(2),
            &queue,
            &PlaybackState::Ended,
            false,
            &request,
        ));

        // 播放状态、MV 开关、当前歌曲、循环模式、代际或队列任一项变化都必须丢弃结果。
        assert!(!heartbeat_result_applies(
            true,
            extension.generation,
            Some(2),
            &queue,
            &PlaybackState::Idle,
            false,
            &request,
        ));
        assert!(!heartbeat_result_applies(
            true,
            extension.generation,
            Some(2),
            &queue,
            &PlaybackState::Playing,
            false,
            &request,
        ));
        assert!(!heartbeat_result_applies(
            true,
            extension.generation,
            Some(2),
            &queue,
            &PlaybackState::Ended,
            true,
            &request,
        ));
        assert!(!heartbeat_result_applies(
            true,
            extension.generation,
            Some(1),
            &queue,
            &PlaybackState::Ended,
            false,
            &request,
        ));
        let mut looping = queue.clone();
        looping.repeat = RepeatMode::All;
        assert!(!heartbeat_result_applies(
            true,
            extension.generation,
            Some(2),
            &looping,
            &PlaybackState::Ended,
            false,
            &request,
        ));
        assert!(!heartbeat_result_applies(
            true,
            extension.generation.wrapping_add(1),
            Some(2),
            &queue,
            &PlaybackState::Ended,
            false,
            &request,
        ));
        let mut appended = queue.clone();
        appended.song_ids.push(3);
        appended.play_order.push(3);
        assert!(!heartbeat_result_applies(
            true,
            extension.generation,
            Some(2),
            &appended,
            &PlaybackState::Ended,
            false,
            &request,
        ));
        extension.set(None);
        assert!(!heartbeat_result_applies(
            extension.enabled(),
            extension.generation,
            Some(2),
            &queue,
            &PlaybackState::Ended,
            false,
            &request,
        ));
        assert!(extension.in_flight.is_none());
    }

    #[test]
    fn volume_events_publish_only_the_last_value_per_batch() {
        let events = vec![
            PlayerControllerEvent::VolumeChanged { volume: 10 },
            PlayerControllerEvent::VolumeChanged { volume: 20 },
            PlayerControllerEvent::StateChanged {
                state: PlaybackState::Paused,
            },
            PlayerControllerEvent::VolumeChanged { volume: 30 },
        ];
        assert_eq!(
            coalesce_volume_events(events),
            vec![
                PlayerControllerEvent::StateChanged {
                    state: PlaybackState::Paused,
                },
                PlayerControllerEvent::VolumeChanged { volume: 30 },
            ]
        );
    }

    #[test]
    fn empty_batch_stays_empty() {
        assert!(coalesce_volume_commands(Vec::new()).is_empty());
        assert!(coalesce_volume_events(Vec::new()).is_empty());
    }

    #[test]
    fn service_ticks_once_per_second_while_playing_or_osd_enabled() {
        assert_eq!(
            tick_interval_with_osd(&PlaybackState::Playing, false),
            Some(Duration::from_secs(1))
        );
        assert_eq!(
            tick_interval_with_osd(&PlaybackState::Playing, true),
            Some(Duration::from_secs(1))
        );
        for state in [
            PlaybackState::Paused,
            PlaybackState::Idle,
            PlaybackState::Loading,
            PlaybackState::Ended,
            PlaybackState::Failed("boom".to_string()),
        ] {
            assert_eq!(
                tick_interval_with_osd(&state, false),
                None,
                "{state:?} with OSD disabled must stay event-driven"
            );
            assert_eq!(
                tick_interval_with_osd(&state, true),
                Some(Duration::from_secs(1)),
                "{state:?} with OSD enabled keeps the 1s fallback"
            );
        }
        assert_eq!(PROGRESS_ANCHOR_INTERVAL, Duration::from_secs(1));
    }

    #[test]
    fn osd_clock_publish_detects_real_seeks_but_not_one_second_anchor_ticks() {
        let position = Duration::from_secs(10);
        // 正常播放 1s 后锚点前进 1s：与本地预期一致，不是 seek。
        assert!(!osd_anchor_seeked(
            position,
            true,
            Duration::from_secs(1),
            None,
            position + Duration::from_secs(1),
        ));
        // 实际 seek 偏离预期超过 250ms。
        assert!(osd_anchor_seeked(
            position,
            true,
            Duration::from_secs(1),
            None,
            position + Duration::from_secs(6),
        ));
        // 暂停时不推进预期位置。
        assert!(!osd_anchor_seeked(
            position,
            false,
            Duration::from_secs(5),
            None,
            position,
        ));
        // 拖动预览期间不判定 seek。
        assert!(!osd_anchor_seeked(
            position,
            true,
            Duration::from_secs(1),
            Some(position + Duration::from_secs(50)),
            Duration::from_secs(2),
        ));
    }

    #[test]
    fn mpris_volume_is_throttled_to_the_interval() {
        let start = Instant::now();
        assert!(mpris_volume_due(None, start));
        assert!(!mpris_volume_due(
            Some(start),
            start + MPRIS_VOLUME_INTERVAL - Duration::from_millis(1)
        ));
        assert!(mpris_volume_due(Some(start), start + MPRIS_VOLUME_INTERVAL));
    }

    #[test]
    fn low_frequency_events_refresh_the_app_shell() {
        let events = [
            PlayerControllerEvent::StateChanged {
                state: PlaybackState::Playing,
            },
            PlayerControllerEvent::TrackInfoChanged {
                track: Some(TrackInfo::new(
                    7,
                    "标题",
                    "艺术家",
                    Duration::from_secs(3),
                    None,
                )),
            },
        ];
        let mut shared = SharedState::new();
        for event in &events {
            let shared_changed = shared.apply_playback_event(event);
            assert!(shared_changed, "{event:?} 应改变共享快照");
            assert!(!is_progress_event(event));
            assert!(view_refresh_needed(event, shared_changed, false));
            assert!(view_refresh_needed(event, false, true));
            assert!(!view_refresh_needed(event, false, false));
        }
    }

    #[test]
    fn progress_events_never_refresh_the_whole_app_shell() {
        let events = [
            PlayerControllerEvent::PositionChanged {
                position: Duration::from_secs(5),
            },
            PlayerControllerEvent::DurationChanged {
                duration: Duration::from_secs(180),
            },
        ];
        for event in &events {
            assert!(is_progress_event(event));
            assert!(!view_refresh_needed(event, true, true));
        }
    }

    #[test]
    fn playing_state_write_is_not_delayed_by_the_playing_throttle() {
        // 进入 Playing 的首次落盘不能被 5 秒节流挡住。
        assert!(progress_write_allowed(true, true, Duration::ZERO, false));
        // 播放中进度未变仍受最多 5 秒节流。
        assert!(!progress_write_allowed(
            true,
            false,
            QUEUE_PROGRESS_INTERVAL - Duration::from_millis(1),
            false
        ));
        assert!(progress_write_allowed(
            true,
            false,
            QUEUE_PROGRESS_INTERVAL,
            false
        ));
        // 暂停 / 停止 / 结束 / 失败等非播放态立即写。
        assert!(progress_write_allowed(false, false, Duration::ZERO, false));
        // 首次补写也不受节流。
        assert!(progress_write_allowed(true, false, Duration::ZERO, true));
    }

    #[test]
    fn stored_progress_keeps_restored_and_playing_flags() {
        let restored = stored_progress_for(
            Some(7),
            Duration::from_secs(42),
            Duration::from_secs(215),
            false,
            Some(Duration::from_secs(42)),
        );
        assert!(restored.playing);
        assert_eq!(restored.position, Duration::from_secs(42));

        let playing = stored_progress_for(
            Some(7),
            Duration::from_secs(43),
            Duration::from_secs(215),
            true,
            None,
        );
        assert!(playing.playing);

        let paused = stored_progress_for(
            Some(7),
            Duration::from_secs(43),
            Duration::from_secs(215),
            false,
            None,
        );
        assert!(!paused.playing);
        assert!(!stored_playing(false, None));
        assert!(stored_playing(false, Some(Duration::ZERO)));
    }

    #[test]
    fn lyric_identity_uses_pointer_not_content() {
        let first = Arc::new(Lyric::new(vec![LyricLine::new(Duration::ZERO, "line")]));
        let same = Arc::clone(&first);
        let reloaded = Arc::new(Lyric::new(vec![LyricLine::new(Duration::ZERO, "line")]));

        assert!(lyric_identity_changed(None, &first));
        assert!(!lyric_identity_changed(Some(&first), &same));
        assert!(lyric_identity_changed(Some(&first), &reloaded));
    }
}
