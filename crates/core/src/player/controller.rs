//! 播放控制器：把队列、歌曲 ID、播放 URL 与 GStreamer 播放器接起来。
//!
//! 播放链路上 UI 只发送 `PlayerControllerCommand` 并消费 `PlayerControllerEvent`，不直接调用播放器或 GStreamer。

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::library::model::{Lyric, Song};
use crate::library::queue::{PlaybackQueue, QueueMoveDirection, QueueSnapshot, RepeatMode};
use crate::player::engine::{GstreamerPlayer, PlayerEngine};
use crate::player::model::{
    LyricState, PlaybackFailureKind, PlaybackState, PlayerCommand, PlayerError, PlayerEvent,
    TrackInfo,
};
use crate::player::trace_enabled;
use crate::service::dto::{
    LyricRequest, ResolvedSongUrl, SearchSong, SongDetailRequest, SongUrlRequest,
};
use crate::service::music::{MusicService, ServiceError};

/// UI 或服务层向播放控制器提出的意图。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlayerControllerCommand {
    /// 用一组歌曲 ID 替换队列并开始播放第一首。
    PlayQueue {
        song_ids: Vec<u64>,
    },
    /// 用完整歌曲列表替换队列，并从指定歌曲开始播放。
    ///
    /// 列表顺序始终保留；`shuffle` 为真时生成洗牌顺序并把起点放到首位。
    /// `repeat` 为 `Some` 时在同一命令中更新循环模式，`None` 时保留原模式。
    /// `start_source` 是 UI 已解析的播放地址与试听标记，传入后不再重复请求。
    PlayQueueAt {
        song_ids: Vec<u64>,
        start_song_id: u64,
        start_source: Option<ResolvedSongUrl>,
        start_track: Option<TrackInfo>,
        shuffle: bool,
        repeat: Option<RepeatMode>,
    },
    /// 播放指定歌曲 ID。
    PlaySong {
        song_id: u64,
    },
    /// 把歌曲追加到当前队列末尾，不打断正在播放的曲目。
    Enqueue {
        song_ids: Vec<u64>,
    },
    /// 跳到当前队列实际播放顺序中的指定歌曲；保留完整队列与随机模式。
    JumpTo {
        song_id: u64,
        start_source: Option<ResolvedSongUrl>,
        start_track: Option<TrackInfo>,
    },
    /// 按新顺序替换队列；当前曲目继续播放，不重新加载地址。
    ReorderQueue {
        song_ids: Vec<u64>,
    },
    /// 在权威队列里把指定歌曲上移或下移一位，不重新加载当前曲目。
    ///
    /// `expected_current_song` 是点击时 UI 看到的当前曲目 ID；与控制器当前曲目
    /// 不一致时说明点击已过期（例如当前曲先自然播完切歌），命令安全丢弃。
    MoveQueueTrack {
        song_id: u64,
        direction: QueueMoveDirection,
        expected_current_song: Option<u64>,
    },
    Next,
    Previous,
    Pause,
    Resume,
    /// 媒体键常用：根据当前状态在播放与暂停之间切换。
    TogglePlayPause,
    Stop,
    /// 清空仅属于当前账号的详情 / 歌词缓存。
    ClearAccountCaches,
    /// 重新拉取指定歌曲的歌词；`force` 为真时跳过服务层歌词缓存。
    ReloadLyric {
        song_id: u64,
        force: bool,
    },
    Seek {
        position: Duration,
    },
    SetVolume {
        volume: u32,
    },
    /// 切换音频输出设备；`None` 恢复系统默认。
    SetOutputDevice {
        device: Option<String>,
    },
    SetRepeat {
        mode: RepeatMode,
    },
    /// 由上层生成歌曲 ID 的洗牌顺序后注入。
    Shuffle {
        order: Vec<u64>,
    },
    /// 开关随机播放，由控制器生成顺序；MPRIS 的 Shuffle 属性使用此命令。
    SetShuffle {
        enabled: bool,
    },
}

/// 队列到达末尾的原因；只有自然播完可以触发心动续拉。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EndOfQueueReason {
    /// 最后一首自然播放完成（EndOfStream）。
    Finished,
    /// 手动 Next 在最后一首处到达边界。
    ManualNext,
    /// 手动 Previous 在第一首处到达边界。
    ManualPrevious,
}

/// 播放控制器向 UI 报告的变化。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlayerControllerEvent {
    /// 播放状态变化。
    StateChanged { state: PlaybackState },
    /// 当前正在播放的歌曲 ID；没有歌曲时为 `None`。
    CurrentSongChanged { song_id: Option<u64> },
    /// 播放进度。
    PositionChanged { position: Duration },
    /// 当前歌曲总时长。
    DurationChanged { duration: Duration },
    /// 启动恢复出的「上次关闭前正在播放」状态；仅当恢复点仍对当前歌曲有效时为
    /// `Some(position)`，清除后为 `None`。仅用于 service 侧桌面歌词。
    RestoredProgressChanged { position: Option<Duration> },
    /// 当前歌曲展示信息。
    TrackInfoChanged { track: Option<TrackInfo> },
    /// 当前播放地址是否为试听片段。
    TrialChanged { is_trial: bool },
    /// 当前歌曲歌词生命周期；切歌时先进入 `Loading`，结果到达后再切换。
    LyricChanged { state: LyricState },
    /// 音量百分比变化。
    VolumeChanged { volume: u32 },
    /// 循环模式变化。
    RepeatModeChanged { mode: RepeatMode },
    /// 随机模式变化。
    ShuffleChanged { enabled: bool },
    /// 当前实际播放顺序；随机模式下是洗牌后的顺序。
    QueueChanged { song_ids: Arc<Vec<u64>> },
    /// 队列已到达末尾；`reason` 区分自然播完与手动边界。
    EndOfQueue { reason: EndOfQueueReason },
    /// 可显示的错误；`message` 只用于日志与调试，`kind` 供 UI 本地化提示。
    Failed {
        message: String,
        kind: PlaybackFailureKind,
    },
}

/// 播放控制器错误，消息可交给 UI 显示。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControllerError {
    Service(String),
    Player(String),
    Event(String),
}

impl fmt::Display for ControllerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Service(message) => write!(f, "获取播放地址失败：{message}"),
            Self::Player(message) => write!(f, "播放失败：{message}"),
            Self::Event(message) => write!(f, "播放事件发送失败：{message}"),
        }
    }
}

impl ControllerError {
    /// UI 提示使用的失败类别映射；原始消息不参与分类。
    pub fn failure_kind(&self) -> PlaybackFailureKind {
        match self {
            Self::Player(_) => PlaybackFailureKind::Player,
            Self::Service(_) | Self::Event(_) => PlaybackFailureKind::Other,
        }
    }
}

impl std::error::Error for ControllerError {}

impl From<ServiceError> for ControllerError {
    fn from(error: ServiceError) -> Self {
        Self::Service(error.to_string())
    }
}

impl From<PlayerError> for ControllerError {
    fn from(error: PlayerError) -> Self {
        Self::Player(error.to_string())
    }
}

/// 服务层错误到 UI 失败类别的映射；只看错误变体与状态码，不看消息文本。
fn playback_failure_kind(error: &ServiceError) -> PlaybackFailureKind {
    match error {
        ServiceError::AuthRequired(_) => PlaybackFailureKind::AuthRequired,
        ServiceError::RateLimited(_) => PlaybackFailureKind::RateLimited,
        ServiceError::Request(_) | ServiceError::Redirect { .. } => PlaybackFailureKind::Network,
        ServiceError::Api { code: 404, .. } => PlaybackFailureKind::Unavailable,
        _ => PlaybackFailureKind::Other,
    }
}

/// 后台加载任务通过通道回传的单个结果。
///
/// 每个结果都携带代际号；控制器只接受与当前 `load_generation` 一致的结果，
/// 快速切歌时旧请求自然被丢弃。
enum LoadProgress {
    Url {
        generation: u64,
        result: Result<ResolvedSongUrl, ServiceError>,
    },
    /// 启动恢复阶段预取的播放地址；使用独立的预取代际。
    Prefetch {
        generation: u64,
        song_id: u64,
        result: Result<ResolvedSongUrl, ServiceError>,
    },
    Detail {
        generation: u64,
        result: Result<Option<std::sync::Arc<SearchSong>>, ServiceError>,
    },
    Lyric {
        generation: u64,
        song_id: u64,
        result: Result<Lyric, ServiceError>,
    },
}

/// 已到达但尚未被首次播放消费的预取播放地址。
struct PrefetchedUrl {
    generation: u64,
    song_id: u64,
    source: ResolvedSongUrl,
}

const DETAIL_CACHE_CAP: usize = 32;
const DETAIL_CACHE_TTL: Duration = Duration::from_secs(300);

struct CachedDetail {
    track: TrackInfo,
    fetched_at: Instant,
}

/// 启动恢复的播放进度：只在第一次播放该曲时生效，任何主动切歌/停止都会丢弃。
struct ResumePoint {
    song_id: u64,
    position: Duration,
    /// 保存时的歌曲总时长；用于启动时先把进度条和总时长展示出来。
    duration: Duration,
    /// 关闭前是否处于播放态；用于桌面歌词恢复显示与进度落盘。
    playing: bool,
}

/// 播放控制器。持有队列、服务层、播放引擎与事件通道。
pub struct PlayerController<E: PlayerEngine = GstreamerPlayer> {
    queue: PlaybackQueue,
    service: MusicService,
    player: E,
    player_events: Receiver<PlayerEvent>,
    events: Sender<PlayerControllerEvent>,
    state: PlaybackState,
    /// 最近一次主动命令的目标状态。bus 旧事件与它冲突时只用于日志，不回写状态。
    pending_state: Option<PlaybackState>,
    current_track: Option<TrackInfo>,
    detail_cache: HashMap<u64, CachedDetail>,
    /// 当前播放地址是否为试听片段；每次开始加载都会重新计算。
    current_trial: bool,
    volume: u32,
    last_position: Option<Duration>,
    last_duration: Option<Duration>,
    /// 加载代际号：每次开始加载自增，用于丢弃旧请求的结果。
    load_generation: u64,
    /// 歌词代际号：独立于 URL/详情加载，强制重拉不会取消音频地址或详情请求。
    lyric_generation: u64,
    /// 预取代际号：恢复、停止、切歌或开始加载都会推进，用于丢弃旧预取结果。
    prefetch_generation: u64,
    /// 启动恢复阶段预取并已到达的播放地址；仅限当前歌曲匹配且代际一致时消费。
    prefetched_url: Option<PrefetchedUrl>,
    /// 已加载到终态（`Ready` / `Empty`）的歌词所属歌曲；只有同一首歌才可复用。
    lyric_loaded_song: Option<u64>,
    load_tx: UnboundedSender<LoadProgress>,
    load_rx: UnboundedReceiver<LoadProgress>,
    /// 后台加载结果到达时唤醒播放循环，避免固定频率轮询 `poll_load`。
    load_notify: Arc<Notify>,
    load_tasks: Vec<JoinHandle<()>>,
    /// 播放引擎是否已拿到可播放的 URL。`Loading` 且为 false 时 Resume 是 no-op。
    url_ready: bool,
    /// 启动恢复的播放进度；只对 `song_id` 生效，并首次加载后消耗。
    resume: Option<ResumePoint>,
    /// 引擎尚未进入可 seek 状态时收到的用户 Seek 目标；管线就绪后应用一次。
    pending_seek: Option<Duration>,
    /// 当前连续失败链中已经失败过的歌曲 ID；成功进入播放或显式操作后清空。
    failed_songs: HashSet<u64>,
}

impl PlayerController<GstreamerPlayer> {
    /// 构造控制器并返回 UI 侧事件接收器。
    pub fn new(
        service: MusicService,
    ) -> Result<(Self, Receiver<PlayerControllerEvent>), ControllerError> {
        let (player, player_events) = GstreamerPlayer::new()?;
        Ok(Self::with_engine(service, player, player_events))
    }
}

impl<E: PlayerEngine> PlayerController<E> {
    fn with_engine(
        service: MusicService,
        player: E,
        player_events: Receiver<PlayerEvent>,
    ) -> (Self, Receiver<PlayerControllerEvent>) {
        let (events, receiver) = mpsc::channel();
        let (load_tx, load_rx) = tokio::sync::mpsc::unbounded_channel();
        let load_notify = Arc::new(Notify::new());
        (
            Self {
                queue: PlaybackQueue::new(Vec::new()),
                service,
                player,
                player_events,
                events,
                state: PlaybackState::Idle,
                pending_state: None,
                current_track: None,
                detail_cache: HashMap::new(),
                current_trial: false,
                volume: 100,
                last_position: None,
                last_duration: None,
                load_generation: 0,
                lyric_generation: 0,
                prefetch_generation: 0,
                prefetched_url: None,
                lyric_loaded_song: None,
                load_tx,
                load_rx,
                load_notify,
                load_tasks: Vec::new(),
                url_ready: false,
                resume: None,
                pending_seek: None,
                failed_songs: HashSet::new(),
            },
            receiver,
        )
    }

    pub fn queue(&self) -> &PlaybackQueue {
        &self.queue
    }

    pub fn current_song(&self) -> Option<u64> {
        self.queue.current()
    }

    pub fn state(&self) -> &PlaybackState {
        &self.state
    }

    pub fn current_track(&self) -> Option<&TrackInfo> {
        self.current_track.as_ref()
    }

    fn cached_detail(&mut self, song_id: u64) -> Option<TrackInfo> {
        let entry = self.detail_cache.get(&song_id)?;
        if entry.fetched_at.elapsed() > DETAIL_CACHE_TTL {
            self.detail_cache.remove(&song_id);
            return None;
        }
        Some(entry.track.clone())
    }

    fn remember_detail(&mut self, track: TrackInfo) {
        if track.id() == 0 {
            return;
        }
        if self.detail_cache.len() >= DETAIL_CACHE_CAP
            && !self.detail_cache.contains_key(&track.id())
        {
            if let Some(oldest) = self
                .detail_cache
                .iter()
                .min_by_key(|(_, entry)| entry.fetched_at)
                .map(|(id, _)| *id)
            {
                self.detail_cache.remove(&oldest);
            }
        }
        self.detail_cache.insert(
            track.id(),
            CachedDetail {
                track,
                fetched_at: Instant::now(),
            },
        );
    }

    pub fn volume(&self) -> u32 {
        self.volume
    }

    pub fn is_shuffled(&self) -> bool {
        self.queue.is_shuffled()
    }

    /// 用持久化快照、播放位置与总时长恢复队列；保持 Idle，不自动播放。
    ///
    /// 只在启动阶段调用，初始事件快照由 app 层统一发布。这里仅更新当前曲目
    /// 身份并加载当前曲目详情，不请求音频 URL 或歌词；首次真正播放该曲时再 seek 到 `position`。
    pub fn restore_queue(
        &mut self,
        snapshot: QueueSnapshot,
        position: Duration,
        duration: Duration,
        playing: bool,
    ) {
        self.queue = PlaybackQueue::restore(snapshot);
        self.load_generation = self.load_generation.wrapping_add(1);
        self.lyric_generation = self.lyric_generation.wrapping_add(1);
        self.prefetch_generation = self.prefetch_generation.wrapping_add(1);
        self.prefetched_url = None;
        self.lyric_loaded_song = None;
        self.abort_load_tasks();
        self.service.set_current_song(self.queue.current());
        self.failed_songs.clear();
        self.url_ready = false;
        self.current_track = None;
        self.current_trial = false;
        self.last_position = None;
        self.last_duration = None;
        self.pending_seek = None;
        // 位置为 0 但上次正在播放时也必须保留恢复点，才能表达「恢复显示」；
        // 应用恢复点时位置为 0 不会向引擎发出无意义的 seek。
        self.resume = self
            .queue
            .current()
            .filter(|_| !position.is_zero() || playing)
            .map(|song_id| ResumePoint {
                song_id,
                position,
                duration,
                playing,
            });

        let Some(song_id) = self.queue.current() else {
            return;
        };

        let service = self.service.clone();
        let tx = self.load_tx.clone();
        let notify = Arc::clone(&self.load_notify);
        let generation = self.load_generation;
        self.load_tasks.push(tokio::spawn(async move {
            let result = service.song_detail(&SongDetailRequest::new(song_id)).await;
            let _ = tx.send(LoadProgress::Detail { generation, result });
            notify.notify_one();
        }));
    }

    /// 启动恢复阶段预取当前歌曲的播放地址；没有当前歌曲时无操作。
    ///
    /// 结果只通过后台通道回传并缓存在控制器内，供首次 `begin_load` 直接消费；
    /// 不向引擎发播放命令，也不广播状态 / 曲目事件。失败静默丢弃，首次播放
    /// 仍走正常的 `song_url` 请求。
    pub fn prefetch_current_url(&mut self) {
        let Some(song_id) = self.queue.current() else {
            return;
        };
        self.prefetched_url = None;
        self.prefetch_generation = self.prefetch_generation.wrapping_add(1);
        let generation = self.prefetch_generation;
        let service = self.service.clone();
        let tx = self.load_tx.clone();
        let notify = Arc::clone(&self.load_notify);
        self.load_tasks.push(tokio::spawn(async move {
            let result = service.song_url(&SongUrlRequest::new(song_id)).await;
            let _ = tx.send(LoadProgress::Prefetch {
                generation,
                song_id,
                result,
            });
            notify.notify_one();
        }));
    }

    /// 当前应落盘的播放位置：优先返回尚未应用的恢复进度。
    ///
    /// 用 `last_position` 而不是直接查引擎：加载新曲时引擎可能短暂报 0，
    /// 会把刚恢复的进度误写成 0；`last_position` 由进度事件维护，更稳定。
    pub fn playback_position(&self) -> Duration {
        if let Some(position) = self.pending_seek {
            return position;
        }
        if let Some(resume) = &self.resume {
            return resume.position;
        }
        self.last_position
            .or_else(|| self.player.position())
            .unwrap_or_default()
    }

    /// 当前应展示/落盘的歌曲总时长：优先使用引擎结果，其次使用恢复时保存的时长。
    pub fn playback_duration(&self) -> Duration {
        self.last_duration
            .or_else(|| {
                self.resume
                    .as_ref()
                    .map(|resume| resume.duration)
                    .filter(|duration| !duration.is_zero())
            })
            .or_else(|| self.player.duration())
            .unwrap_or_default()
    }

    /// 上次关闭前正在播放时，返回桌面歌词应恢复展示的播放位置。
    ///
    /// 仅对恢复出的当前歌曲有效；显式播放/切歌/停止、Seek、失败收敛或恢复点
    /// 被应用后都会随之清除。
    pub fn restored_progress(&self) -> Option<Duration> {
        let resume = self.resume.as_ref()?;
        (resume.playing && self.queue.current() == Some(resume.song_id)).then_some(resume.position)
    }

    /// 后台加载结果到达时触发；播放循环用它替代 `poll_load` 的定时轮询。
    pub fn load_wakeup(&self) -> Arc<Notify> {
        Arc::clone(&self.load_notify)
    }

    /// bus 事件到达时触发；引擎不支持时返回 `None`，播放循环退回定时轮询。
    pub fn event_wakeup(&self) -> Option<Arc<Notify>> {
        self.player.event_wakeup()
    }

    /// 处理一个控制器命令。涉及播放地址解析时会异步等待网络结果。
    pub async fn handle(
        &mut self,
        command: PlayerControllerCommand,
    ) -> Result<(), ControllerError> {
        if trace_enabled() {
            eprintln!(
                "[player-trace] controller command={:?} state_before={:?} pending={:?}",
                command, self.state, self.pending_state
            );
        }
        // 任何显式的切歌/停止都代表用户不再想接着恢复的进度播放。
        if matches!(
            &command,
            PlayerControllerCommand::PlayQueue { .. }
                | PlayerControllerCommand::PlayQueueAt { .. }
                | PlayerControllerCommand::PlaySong { .. }
                | PlayerControllerCommand::JumpTo { .. }
                | PlayerControllerCommand::Next
                | PlayerControllerCommand::Previous
                | PlayerControllerCommand::Stop
        ) {
            self.resume = None;
            self.pending_seek = None;
            // 显式播放 / 切歌 / 停止都代表新的一轮尝试，允许重新播放失败过的歌曲。
            self.failed_songs.clear();
        }
        match command {
            PlayerControllerCommand::PlayQueue { song_ids } => {
                let was_shuffled = self.queue.is_shuffled();
                self.queue.replace_songs(song_ids);
                self.queue.start();
                if was_shuffled {
                    self.emit(PlayerControllerEvent::ShuffleChanged { enabled: false })?;
                }
                self.emit_queue_changed()?;
                self.begin_load(None, None)?;
            }
            PlayerControllerCommand::PlayQueueAt {
                song_ids,
                start_song_id,
                start_source,
                start_track,
                shuffle,
                repeat,
            } => {
                let was_shuffled = self.queue.is_shuffled();
                self.queue.replace_songs(song_ids);
                if let Some(mode) = repeat {
                    self.queue.set_repeat(mode);
                    self.emit(PlayerControllerEvent::RepeatModeChanged { mode })?;
                }
                if shuffle {
                    // 随机开启时保留整张列表，只把起点提到播放顺序最前。
                    let order = shuffled_order_starting_with(
                        self.queue.song_ids(),
                        current_seed(),
                        start_song_id,
                    );
                    self.queue.enable_shuffle(order);
                }
                // 非随机与随机都保留完整列表；起点缺失时由 start_at 回退到第一首。
                self.queue.start_at(start_song_id);
                if shuffle != was_shuffled {
                    self.emit(PlayerControllerEvent::ShuffleChanged { enabled: shuffle })?;
                }
                self.emit_queue_changed()?;
                self.begin_load(start_source, start_track)?;
            }
            PlayerControllerCommand::PlaySong { song_id } => {
                let was_shuffled = self.queue.is_shuffled();
                self.queue.replace_songs(vec![song_id]);
                self.queue.start();
                if was_shuffled {
                    self.emit(PlayerControllerEvent::ShuffleChanged { enabled: false })?;
                }
                self.emit_queue_changed()?;
                self.begin_load(None, None)?;
            }
            PlayerControllerCommand::Enqueue { song_ids } => {
                let before_len = self.queue.song_ids().len();
                self.queue.append(&song_ids);
                if self.queue.song_ids().len() != before_len {
                    self.emit_queue_changed()?;
                }
            }
            PlayerControllerCommand::JumpTo {
                song_id,
                start_source,
                start_track,
            } => {
                if !self.queue.play_order().contains(&song_id) {
                    return Ok(());
                }
                self.queue.start_at(song_id);
                self.begin_load(start_source, start_track)?;
            }
            PlayerControllerCommand::ReorderQueue { song_ids } => {
                let was_shuffled = self.queue.is_shuffled();
                // replace_songs 会保留 current_song，因此不需要重新加载当前曲目。
                self.queue.replace_songs(song_ids);
                self.emit_queue_changed()?;
                if was_shuffled {
                    self.emit(PlayerControllerEvent::ShuffleChanged { enabled: false })?;
                }
            }
            PlayerControllerCommand::MoveQueueTrack {
                song_id,
                direction,
                expected_current_song,
            } => {
                if self.queue.current() != expected_current_song {
                    return Ok(());
                }
                let was_shuffled = self.queue.is_shuffled();
                if !self.queue.move_song(song_id, direction) {
                    return Ok(());
                }
                self.emit_queue_changed()?;
                if was_shuffled {
                    self.emit(PlayerControllerEvent::ShuffleChanged { enabled: false })?;
                }
            }
            PlayerControllerCommand::Next => {
                if self.queue.repeat() == RepeatMode::One && self.queue.current().is_some() {
                    self.restart_current()?;
                } else if self.queue.next().is_some() {
                    self.begin_load(None, None)?;
                } else {
                    self.emit(PlayerControllerEvent::EndOfQueue {
                        reason: EndOfQueueReason::ManualNext,
                    })?;
                }
            }
            PlayerControllerCommand::Previous => {
                // 单曲循环重播当前曲；其余模式直接切到上一首。
                if self.queue.repeat() == RepeatMode::One && self.queue.current().is_some() {
                    self.restart_current()?;
                } else if self.queue.previous().is_some() {
                    self.begin_load(None, None)?;
                } else {
                    self.emit(PlayerControllerEvent::EndOfQueue {
                        reason: EndOfQueueReason::ManualPrevious,
                    })?;
                }
            }
            PlayerControllerCommand::Pause => self.pause()?,
            PlayerControllerCommand::Resume => self.resume()?,
            PlayerControllerCommand::TogglePlayPause => self.toggle_play_pause()?,
            PlayerControllerCommand::Stop => {
                // 停止时取消在途加载，避免旧结果稍后写回状态。
                self.abort_load_tasks();
                self.load_generation = self.load_generation.wrapping_add(1);
                self.lyric_generation = self.lyric_generation.wrapping_add(1);
                self.prefetch_generation = self.prefetch_generation.wrapping_add(1);
                self.prefetched_url = None;
                self.lyric_loaded_song = None;
                self.url_ready = false;
                self.set_trial(false)?;
                self.player.handle(&PlayerCommand::Stop)?;
                self.last_position = None;
                self.last_duration = None;
                self.emit(PlayerControllerEvent::LyricChanged {
                    state: LyricState::Empty,
                })?;
                self.emit_command_state(PlaybackState::Idle)?;
            }
            PlayerControllerCommand::ClearAccountCaches => {
                self.detail_cache.clear();
                self.service.clear_caches();
                // 预取地址属于当前账号会话；清理缓存后旧地址不再复用。
                self.prefetched_url = None;
                self.prefetch_generation = self.prefetch_generation.wrapping_add(1);
            }
            PlayerControllerCommand::ReloadLyric { song_id, force } => {
                if self.queue.current() != Some(song_id) {
                    return Ok(());
                }
                self.lyric_loaded_song = None;
                self.lyric_generation = self.lyric_generation.wrapping_add(1);
                self.emit(PlayerControllerEvent::LyricChanged {
                    state: LyricState::Loading,
                })?;
                let generation = self.lyric_generation;
                let service = self.service.clone();
                let tx = self.load_tx.clone();
                let notify = Arc::clone(&self.load_notify);
                self.load_tasks.push(tokio::spawn(async move {
                    let result = service
                        .lyric_with_force(&LyricRequest::new(song_id), force)
                        .await;
                    let _ = tx.send(LoadProgress::Lyric {
                        generation,
                        song_id,
                        result,
                    });
                    notify.notify_one();
                }));
            }
            PlayerControllerCommand::Seek { position } => self.seek(position)?,
            PlayerControllerCommand::SetVolume { volume } => {
                let volume = volume.clamp(0, 100);
                // 拖动节流后仍可能收到重复值；相同音量不再回传，
                // 避免 MPRIS / UI 为没有变化的音量做一次多余刷新。
                if volume == self.volume {
                    return Ok(());
                }
                self.player.handle(&PlayerCommand::SetVolume { volume })?;
                self.volume = volume;
                self.emit(PlayerControllerEvent::VolumeChanged { volume })?;
            }
            PlayerControllerCommand::SetOutputDevice { device } => {
                self.player
                    .handle(&PlayerCommand::SetAudioDevice { device })?;
            }
            PlayerControllerCommand::SetRepeat { mode } => {
                self.queue.set_repeat(mode);
                self.emit(PlayerControllerEvent::RepeatModeChanged { mode })?;
            }
            PlayerControllerCommand::Shuffle { order } => {
                self.queue.enable_shuffle(order);
                self.emit(PlayerControllerEvent::ShuffleChanged { enabled: true })?;
                self.emit_queue_changed()?;
            }
            PlayerControllerCommand::SetShuffle { enabled } => {
                if enabled {
                    let order = shuffled_order(self.queue.song_ids(), current_seed());
                    self.queue.enable_shuffle(order);
                } else {
                    self.queue.disable_shuffle();
                }
                self.emit(PlayerControllerEvent::ShuffleChanged { enabled })?;
                self.emit_queue_changed()?;
            }
        }
        Ok(())
    }

    /// 把底层播放事件转换成控制器事件；遇到播放结束会自动加载下一首。
    pub async fn poll_events(&mut self) -> Result<(), ControllerError> {
        let events: Vec<PlayerEvent> = self.player_events.try_iter().collect();
        for event in events {
            match event {
                PlayerEvent::StateChanged { state } => {
                    self.apply_bus_state(state)?;
                    // 恢复进度只能在引擎真正进入可 seek 状态后应用一次。
                    // 以控制器的权威状态为准：bus 会先报 Idle / Paused 等中间态，
                    // 直接用原始事件判断会误触发 seek。
                    if matches!(self.state, PlaybackState::Paused | PlaybackState::Playing) {
                        if !self.apply_pending_seek()? {
                            // seek 失败已进入统一失败链；本批剩余事件来自旧管线。
                            break;
                        }
                        self.apply_resume_point()?;
                    }
                }
                PlayerEvent::Failed { message } => {
                    self.fail_current_song(message, PlaybackFailureKind::Player, false)?;
                    // 本批剩余事件都来自已经失败的旧管线；自动开始加载下一首后，
                    // 旧状态 / 进度事件不能再覆盖新的 Loading 状态。
                    break;
                }
                PlayerEvent::EndOfStream => {
                    // 试听片段播完后不再处于「试听中」；下一首若仍是试听，
                    // begin_load 会重新设置。
                    self.set_trial(false)?;
                    self.force_state(PlaybackState::Ended)?;
                    if self.queue.next().is_some() {
                        self.begin_load(None, None)?;
                    } else {
                        self.emit(PlayerControllerEvent::EndOfQueue {
                            reason: EndOfQueueReason::Finished,
                        })?;
                    }
                }
                PlayerEvent::PositionChanged { position } => {
                    self.emit_position(position)?;
                }
                PlayerEvent::DurationChanged { duration } => {
                    self.emit_duration(duration)?;
                }
            }
        }

        self.poll_progress()?;
        Ok(())
    }

    fn poll_progress(&mut self) -> Result<(), ControllerError> {
        if let Some(position) = self.player.position() {
            self.emit_position(position)?;
        }
        if let Some(duration) = self.player.duration() {
            self.emit_duration(duration)?;
        }
        Ok(())
    }

    fn emit_position(&mut self, position: Duration) -> Result<(), ControllerError> {
        if self.last_position == Some(position) {
            return Ok(());
        }
        self.last_position = Some(position);
        self.emit(PlayerControllerEvent::PositionChanged { position })
    }

    /// 处理用户 Seek：引擎可 seek 时立即执行；Idle / Loading 时先加载并记录目标。
    fn seek(&mut self, position: Duration) -> Result<(), ControllerError> {
        if self.queue.current().is_none() {
            return Err(ControllerError::Player("当前没有可播放的歌曲".to_string()));
        }
        // 用户主动 seek 始终覆盖启动恢复进度。
        self.resume = None;
        match self.state {
            PlaybackState::Idle => {
                // 恢复缓存后尚未加载：开始加载当前歌曲，管线可 seek 后应用目标并自动播放。
                self.begin_load(None, None)?;
                self.pending_seek = Some(position);
                Ok(())
            }
            PlaybackState::Loading => {
                // URL 尚未返回或管线尚未就绪：记录最新目标，等可 seek 后应用一次。
                self.pending_seek = Some(position);
                Ok(())
            }
            _ => {
                self.pending_seek = None;
                self.player.handle(&PlayerCommand::Seek { position })?;
                Ok(())
            }
        }
    }

    /// 应用引擎就绪前收到的用户 Seek 目标；只在可 seek 后调用一次。
    ///
    /// 返回 `false` 表示 seek 失败并已走 `fail_current_song` 失败收敛链。
    fn apply_pending_seek(&mut self) -> Result<bool, ControllerError> {
        let Some(position) = self.pending_seek.take() else {
            return Ok(true);
        };
        // 用户目标优先于启动恢复点。
        self.resume = None;
        if let Err(error) = self.player.handle(&PlayerCommand::Seek { position }) {
            self.fail_current_song(error.to_string(), PlaybackFailureKind::Player, false)?;
            return Ok(false);
        }
        self.emit_position(position)?;
        Ok(true)
    }

    /// 应用启动恢复的播放进度；只在当前曲目与记录一致时 seek 一次。
    ///
    /// 调用方需保证引擎已可 seek（bus 状态为 Paused / Playing）。
    /// 无论 seek 成功与否，恢复点都会被取走，避免永远返回旧进度。
    fn apply_resume_point(&mut self) -> Result<(), ControllerError> {
        let Some(current) = self.queue.current() else {
            self.resume = None;
            return Ok(());
        };
        let Some(resume) = self.resume.take() else {
            return Ok(());
        };
        if resume.song_id != current || resume.position.is_zero() {
            return Ok(());
        }
        self.player.handle(&PlayerCommand::Seek {
            position: resume.position,
        })?;
        self.emit_position(resume.position)
    }

    fn emit_duration(&mut self, duration: Duration) -> Result<(), ControllerError> {
        if self.last_duration == Some(duration) {
            return Ok(());
        }
        self.last_duration = Some(duration);
        self.emit(PlayerControllerEvent::DurationChanged { duration })
    }

    /// 开始加载当前队列歌曲：同步进入 Loading，网络请求全部转到后台任务。
    ///
    /// 出声关键路径只等 `start_source`（已解析）或后台 URL 任务；歌曲详情与歌词
    /// 各自并行获取，任何失败都不会阻止播放。
    fn begin_load(
        &mut self,
        start_source: Option<ResolvedSongUrl>,
        start_track: Option<TrackInfo>,
    ) -> Result<(), ControllerError> {
        // 推进代际前先吸收已经到达但尚未轮询的预取结果：
        // 预取完成与点击播放可能落在同一批命令里，不能被随后的取消丢掉。
        self.absorb_prefetch_result();
        let current_song = self.queue.current();
        let reuse_lyric = current_song.is_some() && self.lyric_loaded_song == current_song;
        let prefetch_generation = self.prefetch_generation;
        let prefetched_source = self.prefetched_url.take().and_then(|prefetch| {
            (prefetch.generation == prefetch_generation && Some(prefetch.song_id) == current_song)
                .then_some(prefetch.source)
        });
        self.prefetched_url = None;
        // 新的预取代际：旧在途任务的结果晚到也会因代际不符被丢弃。
        self.prefetch_generation = self.prefetch_generation.wrapping_add(1);
        // 新的代际：旧任务全部取消，旧结果即使晚到也会因代际不符被丢弃。
        self.load_generation = self.load_generation.wrapping_add(1);
        self.lyric_generation = self.lyric_generation.wrapping_add(1);
        self.abort_load_tasks();
        self.url_ready = false;
        self.pending_state = None;
        self.pending_seek = None;
        self.last_position = None;
        self.last_duration = None;
        // 先清掉上一首的试听状态，URL 结果到达后再设置当前曲目的标记。
        self.set_trial(false)?;

        self.service.set_current_song(current_song);
        let Some(song_id) = current_song else {
            self.player.handle(&PlayerCommand::Stop)?;
            self.current_track = None;
            self.lyric_loaded_song = None;
            self.emit(PlayerControllerEvent::TrackInfoChanged { track: None })?;
            self.emit(PlayerControllerEvent::CurrentSongChanged { song_id: None })?;
            self.emit(PlayerControllerEvent::LyricChanged {
                state: LyricState::Empty,
            })?;
            self.emit_command_state(PlaybackState::Idle)?;
            return Ok(());
        };

        // 立即停止旧音频：不等新 URL 返回，避免上一首继续出声。
        self.player.handle(&PlayerCommand::Stop)?;

        if !reuse_lyric {
            self.lyric_loaded_song = None;
        }
        self.emit_command_state(PlaybackState::Loading)?;
        self.emit(PlayerControllerEvent::CurrentSongChanged {
            song_id: Some(song_id),
        })?;
        if !reuse_lyric {
            self.emit(PlayerControllerEvent::LyricChanged {
                state: LyricState::Loading,
            })?;
        }
        // 注意：这里不清空 `current_track`，也不广播 TrackInfoChanged(None)。
        // 切歌期间保留上一首曲目信息，等新详情到达再替换，避免播放条控件被禁用。

        let generation = self.load_generation;
        let start_track = start_track.filter(|track| track.id() == song_id);
        let cached_track = self.cached_detail(song_id);
        let immediate_track = start_track.or(cached_track);
        let skip_detail = if let Some(track) = immediate_track {
            self.remember_detail(track.clone());
            self.current_track = Some(track.clone());
            self.emit(PlayerControllerEvent::TrackInfoChanged { track: Some(track) })?;
            true
        } else {
            false
        };

        // 显式传入的已解析地址优先；否则首次播放直接消费启动恢复阶段的预取结果。
        let start_source = start_source.or(prefetched_source);
        if let Some(source) = start_source {
            self.set_trial(source.trial)?;
            if let Err(error) = self.player.handle(&PlayerCommand::Load { url: source.url }) {
                // 同步 Load 失败也走统一失败链：不能把错误抛给 app 后停在 Loading。
                return self.fail_current_song(
                    error.to_string(),
                    PlaybackFailureKind::Player,
                    true,
                );
            }
            self.url_ready = true;
            // 此时管线可能仍是 READY，seek 会失败；等 bus 报告可播放状态后再应用。
        } else {
            let service = self.service.clone();
            let tx = self.load_tx.clone();
            let notify = Arc::clone(&self.load_notify);
            self.load_tasks.push(tokio::spawn(async move {
                let result = service.song_url(&SongUrlRequest::new(song_id)).await;
                let _ = tx.send(LoadProgress::Url { generation, result });
                notify.notify_one();
            }));
        }

        if !skip_detail {
            let service = self.service.clone();
            let tx = self.load_tx.clone();
            let notify = Arc::clone(&self.load_notify);
            self.load_tasks.push(tokio::spawn(async move {
                let result = service.song_detail(&SongDetailRequest::new(song_id)).await;
                let _ = tx.send(LoadProgress::Detail { generation, result });
                notify.notify_one();
            }));
        }

        // 当前歌曲歌词已加载到终态时保留已有歌词，等待 Playing 后由恢复逻辑接管。
        if !reuse_lyric {
            let lyric_generation = self.lyric_generation;
            let service = self.service.clone();
            let tx = self.load_tx.clone();
            let notify = Arc::clone(&self.load_notify);
            self.load_tasks.push(tokio::spawn(async move {
                let result = service.lyric(&LyricRequest::new(song_id)).await;
                let _ = tx.send(LoadProgress::Lyric {
                    generation: lyric_generation,
                    song_id,
                    result,
                });
                notify.notify_one();
            }));
        }

        Ok(())
    }

    /// 把通道中已经到达的预取结果吸收到控制器状态。
    ///
    /// 只接受当前歌曲且预取代际一致的成功结果；其余消息属于即将推进代际的
    /// 旧请求，随后的 `abort_load_tasks` 也会一并丢弃。
    fn absorb_prefetch_result(&mut self) {
        while let Ok(progress) = self.load_rx.try_recv() {
            if let LoadProgress::Prefetch {
                generation,
                song_id,
                result,
            } = progress
            {
                if generation == self.prefetch_generation && Some(song_id) == self.queue.current() {
                    if let Ok(source) = result {
                        self.prefetched_url = Some(PrefetchedUrl {
                            generation,
                            song_id,
                            source,
                        });
                    }
                }
            }
        }
    }

    /// 当前歌曲播放失败后的唯一收敛路径：报告一次失败，然后尝试下一首未失败歌曲。
    ///
    /// `clear_lyric` 用于保留 URL / 同步 Load 失败时清空歌词的原有行为；
    /// 引擎失败原本不清歌词，这里也不额外改动。
    fn fail_current_song(
        &mut self,
        message: String,
        kind: PlaybackFailureKind,
        clear_lyric: bool,
    ) -> Result<(), ControllerError> {
        self.url_ready = false;
        self.resume = None;
        self.pending_seek = None;
        // 失败后旧预取与已加载歌词都不再可信，后续重试需重新走加载流程。
        self.prefetched_url = None;
        self.prefetch_generation = self.prefetch_generation.wrapping_add(1);
        self.lyric_loaded_song = None;
        self.set_trial(false)?;
        if clear_lyric {
            self.emit(PlayerControllerEvent::LyricChanged {
                state: LyricState::Empty,
            })?;
        }
        self.emit(PlayerControllerEvent::Failed {
            message: message.clone(),
            kind,
        })?;

        if let Some(song_id) = self.queue.current() {
            self.failed_songs.insert(song_id);
        }
        if let Some(next_song_id) = self.next_song_after_failure() {
            self.queue.start_at(next_song_id);
            self.begin_load(None, None)
        } else {
            // 本轮所有歌曲都失败：保持失败态，不再发起新的加载；同时作废并
            // 取消仍在途的详情 / 歌词任务，避免失败后继续回写旧歌曲信息。
            self.load_generation = self.load_generation.wrapping_add(1);
            self.lyric_generation = self.lyric_generation.wrapping_add(1);
            self.prefetch_generation = self.prefetch_generation.wrapping_add(1);
            self.abort_load_tasks();
            self.force_state(PlaybackState::Failed(message))
        }
    }

    /// 按当前播放顺序寻找下一首不在本次失败链中的歌曲。
    ///
    /// `RepeatMode::None` 只向前走到队列末尾；`All` 与 `One` 都会回绕，
    /// 但已失败歌曲不会再次入选，因此单曲队列在 `One` 下也会直接停止。
    fn next_song_after_failure(&self) -> Option<u64> {
        let order = self.queue.play_order();
        let len = order.len();
        if len == 0 {
            return None;
        }
        let wrap = !matches!(self.queue.repeat(), RepeatMode::None);
        match self.queue.cursor() {
            Some(cursor) => {
                for index in (cursor + 1)..len {
                    let song_id = order[index];
                    if !self.failed_songs.contains(&song_id) {
                        return Some(song_id);
                    }
                }
                if wrap {
                    for song_id in &order[..cursor] {
                        if !self.failed_songs.contains(song_id) {
                            return Some(*song_id);
                        }
                    }
                }
                None
            }
            None => order
                .iter()
                .find(|song_id| !self.failed_songs.contains(song_id))
                .copied(),
        }
    }

    /// 应用后台加载结果；只接受与当前代际一致的结果。
    pub fn poll_load(&mut self) -> Result<(), ControllerError> {
        while let Ok(progress) = self.load_rx.try_recv() {
            match progress {
                LoadProgress::Url { generation, result } => {
                    if generation != self.load_generation {
                        continue;
                    }
                    match result {
                        Ok(source) => {
                            self.set_trial(source.trial)?;
                            if let Err(error) =
                                self.player.handle(&PlayerCommand::Load { url: source.url })
                            {
                                self.fail_current_song(
                                    error.to_string(),
                                    PlaybackFailureKind::Player,
                                    true,
                                )?;
                            } else {
                                self.url_ready = true;
                                // 等 bus 进入可播放状态后再 seek，见 `poll_events`。
                            }
                        }
                        Err(error) => {
                            let kind = playback_failure_kind(&error);
                            let message = error.to_string();
                            self.fail_current_song(message, kind, true)?;
                        }
                    }
                }
                LoadProgress::Prefetch {
                    generation,
                    song_id,
                    result,
                } => {
                    if generation != self.prefetch_generation
                        || self.queue.current() != Some(song_id)
                    {
                        continue;
                    }
                    // 失败静默丢弃：不广播 Failed、不改状态，首次播放回退正常请求。
                    if let Ok(source) = result {
                        self.prefetched_url = Some(PrefetchedUrl {
                            generation,
                            song_id,
                            source,
                        });
                    }
                }
                LoadProgress::Detail { generation, result } => {
                    if generation != self.load_generation {
                        continue;
                    }
                    // 详情失败 / 为空时保持旧信息，不阻断播放，也不广播空标题。
                    if let Ok(Some(song)) = result {
                        if let Some(track) = track_info_from_search_song(&song) {
                            // 详情里的时长可以让启动恢复的歌曲在真正播放前就有总时长。
                            if !track.duration().is_zero() {
                                self.emit_duration(track.duration())?;
                            }
                            self.remember_detail(track.clone());
                            self.current_track = Some(track.clone());
                            self.emit(PlayerControllerEvent::TrackInfoChanged {
                                track: Some(track),
                            })?;
                        }
                    }
                }
                LoadProgress::Lyric {
                    generation,
                    song_id,
                    result,
                } => {
                    if generation != self.lyric_generation || self.queue.current() != Some(song_id)
                    {
                        continue;
                    }
                    let state = match result {
                        Ok(lyric) if lyric.lines().is_empty() => LyricState::Empty,
                        Ok(lyric) => LyricState::Ready(Arc::new(lyric)),
                        Err(error) => LyricState::Failed(error.to_string()),
                    };
                    self.lyric_loaded_song = match &state {
                        LyricState::Ready(_) | LyricState::Empty => Some(song_id),
                        LyricState::Loading | LyricState::Failed(_) => None,
                    };
                    self.emit(PlayerControllerEvent::LyricChanged { state })?;
                }
            }
        }
        Ok(())
    }

    /// 取消所有在途加载任务，并清空可能已经排队的旧结果。
    fn abort_load_tasks(&mut self) {
        for task in self.load_tasks.drain(..) {
            task.abort();
        }
        while self.load_rx.try_recv().is_ok() {}
    }

    /// 更新试听标记；相同值不重复广播。
    fn set_trial(&mut self, trial: bool) -> Result<(), ControllerError> {
        if self.current_trial == trial {
            return Ok(());
        }
        self.current_trial = trial;
        self.emit(PlayerControllerEvent::TrialChanged { is_trial: trial })
    }

    fn emit(&self, event: PlayerControllerEvent) -> Result<(), ControllerError> {
        self.events
            .send(event)
            .map_err(|error| ControllerError::Event(error.to_string()))
    }

    fn emit_queue_changed(&self) -> Result<(), ControllerError> {
        self.emit(PlayerControllerEvent::QueueChanged {
            song_ids: Arc::new(self.queue.play_order().to_vec()),
        })
    }

    /// 主动状态变化：先记录目标状态，再立即广播。
    fn emit_command_state(&mut self, state: PlaybackState) -> Result<(), ControllerError> {
        self.pending_state = Some(state.clone());
        self.broadcast_state(state)
    }

    /// 无条件的权威状态（EOS / Error）：清掉待校正目标并广播。
    fn force_state(&mut self, state: PlaybackState) -> Result<(), ControllerError> {
        self.pending_state = None;
        self.broadcast_state(state)
    }

    /// 写入并广播状态；命令路径要求“相同状态也要发”，因此这里不去重。
    fn broadcast_state(&mut self, state: PlaybackState) -> Result<(), ControllerError> {
        if matches!(state, PlaybackState::Playing) {
            // 歌曲真正开始播放后，本轮失败链结束；之后再失败从新的一轮开始。
            self.failed_songs.clear();
        }
        self.state = state.clone();
        if trace_enabled() {
            eprintln!("[player-trace] controller emit_state={state:?}");
        }
        self.emit(PlayerControllerEvent::StateChanged { state })?;
        Ok(())
    }

    /// bus 状态只做校正：去重，并忽略与最近命令目标冲突的旧事件。
    fn apply_bus_state(&mut self, state: PlaybackState) -> Result<(), ControllerError> {
        if let Some(target) = self.pending_state.clone() {
            if state == target {
                self.pending_state = None;
                return Ok(());
            }
            if target == PlaybackState::Loading {
                // 加载期间总线会短暂报出 Idle / Paused（旧管线停止、新管线尚未就绪），
                // 旧管线的 Failed / Ended 也可能晚到；它们是中间态或陈旧事件，
                // 不能覆盖 Loading。真正的结果状态则接受并清掉 pending。
                match state {
                    PlaybackState::Idle
                    | PlaybackState::Paused
                    | PlaybackState::Failed(_)
                    | PlaybackState::Ended => {
                        if trace_enabled() {
                            eprintln!(
                                "[player-trace] controller ignore loading intermediate bus state={state:?}"
                            );
                        }
                        return Ok(());
                    }
                    _ => self.pending_state = None,
                }
            } else {
                match state {
                    PlaybackState::Failed(_) | PlaybackState::Ended => {
                        self.pending_state = None;
                        return self.broadcast_state(state);
                    }
                    _ => {
                        if trace_enabled() {
                            eprintln!(
                                "[player-trace] controller ignore stale bus state={state:?} pending={target:?}"
                            );
                        }
                        return Ok(());
                    }
                }
            }
        }
        if self.state == state {
            return Ok(());
        }
        self.broadcast_state(state)
    }

    fn pause(&mut self) -> Result<(), ControllerError> {
        if !self.state.is_playing() {
            return Ok(());
        }
        self.player.handle(&PlayerCommand::Pause)?;
        // 暂停后立即校正进度，桌面歌词冻结在真实位置而不是上一次轮询值。
        if let Some(position) = self.player.position() {
            self.emit_position(position)?;
        }
        self.emit_command_state(PlaybackState::Paused)
    }

    fn resume(&mut self) -> Result<(), ControllerError> {
        match self.state.clone() {
            PlaybackState::Paused => {
                self.player.handle(&PlayerCommand::Play)?;
                // 恢复时位置与暂停点常常相同；清掉去重状态，确保发出新锚点
                // 重置上层（UI / MPRIS / OSD）的本地外推时间基准。
                self.last_position = None;
                if let Some(position) = self.player.position() {
                    self.emit_position(position)?;
                }
                self.emit_command_state(PlaybackState::Playing)
            }
            PlaybackState::Loading => {
                // 还没有可用 URL 时不能向引擎发 Play（无 URI 会报错）；
                // Load 到达后会自动开始播放。
                if !self.url_ready {
                    return Ok(());
                }
                self.player.handle(&PlayerCommand::Play)?;
                if let Some(position) = self.player.position() {
                    self.emit_position(position)?;
                }
                self.emit_command_state(PlaybackState::Playing)
            }
            PlaybackState::Ended => {
                // 播放到末尾后管线仍在最后位置，先回到开头再播放。
                self.player.handle(&PlayerCommand::Seek {
                    position: Duration::ZERO,
                })?;
                self.last_position = None;
                self.player.handle(&PlayerCommand::Play)?;
                self.emit_position(Duration::ZERO)?;
                self.emit_command_state(PlaybackState::Playing)
            }
            PlaybackState::Playing => Ok(()),
            PlaybackState::Idle => {
                if self.queue.current().is_some() {
                    return self.begin_load(None, None);
                }
                Err(ControllerError::Player("当前没有可播放的歌曲".to_string()))
            }
            PlaybackState::Failed(message) => Err(ControllerError::Player(format!(
                "上次播放失败，无法继续：{message}"
            ))),
        }
    }

    /// 单曲循环下手动上一首/下一首：把当前曲拉回起点并继续播放。
    fn restart_current(&mut self) -> Result<(), ControllerError> {
        if self.queue.current().is_none() {
            return Ok(());
        }
        let can_seek = self.url_ready
            && matches!(
                self.state,
                PlaybackState::Playing | PlaybackState::Paused | PlaybackState::Ended
            );
        if !can_seek {
            return self.begin_load(None, None);
        }
        if self
            .player
            .handle(&PlayerCommand::Seek {
                position: Duration::ZERO,
            })
            .is_err()
        {
            return self.begin_load(None, None);
        }
        self.last_position = None;
        self.emit_position(Duration::ZERO)?;
        if !matches!(self.state, PlaybackState::Playing) {
            self.player.handle(&PlayerCommand::Play)?;
            self.emit_command_state(PlaybackState::Playing)?;
        }
        Ok(())
    }

    fn toggle_play_pause(&mut self) -> Result<(), ControllerError> {
        match next_toggle_state(&self.state, self.queue.current().is_some()) {
            Some(PlaybackState::Paused) => self.pause(),
            Some(PlaybackState::Playing) => self.resume(),
            _ => match &self.state {
                PlaybackState::Idle => {
                    Err(ControllerError::Player("当前没有可播放的歌曲".to_string()))
                }
                PlaybackState::Failed(message) => Err(ControllerError::Player(format!(
                    "上次播放失败，无法继续：{message}"
                ))),
                _ => Ok(()),
            },
        }
    }
}

/// 点击播放按钮时根据权威状态推导目标状态。
///
/// `None` 表示不应发出播放命令（没有歌曲 / Idle / 失败态）。
pub fn next_toggle_state(state: &PlaybackState, has_track: bool) -> Option<PlaybackState> {
    if !has_track {
        return None;
    }
    match state {
        PlaybackState::Playing => Some(PlaybackState::Paused),
        PlaybackState::Paused | PlaybackState::Ended | PlaybackState::Loading => {
            Some(PlaybackState::Playing)
        }
        PlaybackState::Idle => has_track.then_some(PlaybackState::Playing),
        PlaybackState::Failed(_) => None,
    }
}

/// 把服务层搜索结果转换为播放条展示信息；无有效歌曲身份时返回 `None`。
pub fn track_info_from_search_song(song: &SearchSong) -> Option<TrackInfo> {
    if song.id == 0 || song.name.trim().is_empty() {
        return None;
    }
    let first_artist = song.artists.first();
    let artist = first_artist
        .map(|artist| artist.name.clone())
        .unwrap_or_default();
    let artist_id = first_artist.map(|artist| artist.id).filter(|id| *id != 0);
    Some(
        TrackInfo::new(
            song.id,
            song.name.clone(),
            artist,
            Duration::from_millis(song.duration),
            song.album.as_ref().and_then(|album| album.pic_url.clone()),
        )
        .with_artist_id(artist_id),
    )
}

/// 从 UI 已持有的领域歌曲构造播放条信息，避免重复复制字段逻辑。
pub fn track_info_from_song(song: &Song) -> Option<TrackInfo> {
    if song.id() == 0 || song.title().trim().is_empty() {
        return None;
    }
    Some(
        TrackInfo::new(
            song.id(),
            song.title(),
            song.artist(),
            song.duration(),
            song.cover_url().map(str::to_owned),
        )
        .with_artist_id(song.artist_id()),
    )
}

fn current_seed() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(1)
        | 1
}

/// 用 xorshift 生成本地伪随机顺序；只用于播放顺序，不用于安全用途。
fn shuffled_order(ids: &[u64], seed: u64) -> Vec<u64> {
    let mut order = ids.to_vec();
    let mut state = seed | 1;
    for index in (1..order.len()).rev() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let swap = (state as usize) % (index + 1);
        order.swap(index, swap);
    }
    order
}

/// 洗牌后把起点曲移到最前；起点不在 `ids` 中时保持纯洗牌结果。
fn shuffled_order_starting_with(ids: &[u64], seed: u64, start: u64) -> Vec<u64> {
    let mut order = shuffled_order(ids, seed);
    if let Some(index) = order.iter().position(|&id| id == start) {
        order.remove(index);
        order.insert(0, start);
    }
    order
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[derive(Default)]
    struct MockEngine {
        commands: RefCell<Vec<PlayerCommand>>,
        fail_load: bool,
        fail_seek: bool,
        position: Option<Duration>,
    }

    impl PlayerEngine for MockEngine {
        fn handle(&self, command: &PlayerCommand) -> Result<(), PlayerError> {
            self.commands.borrow_mut().push(command.clone());
            if self.fail_load && matches!(command, PlayerCommand::Load { .. }) {
                return Err(PlayerError::State("load failed".to_string()));
            }
            if self.fail_seek && matches!(command, PlayerCommand::Seek { .. }) {
                return Err(PlayerError::Seek("seek failed".to_string()));
            }
            Ok(())
        }

        fn position(&self) -> Option<Duration> {
            self.position
        }

        fn duration(&self) -> Option<Duration> {
            None
        }
    }

    fn controller_with_engine_and_queue(
        engine: MockEngine,
        songs: Vec<u64>,
        repeat: RepeatMode,
    ) -> (
        PlayerController<MockEngine>,
        Receiver<PlayerControllerEvent>,
        Sender<PlayerEvent>,
    ) {
        let (player_events_tx, player_events) = mpsc::channel();
        let (mut controller, events) =
            PlayerController::with_engine(MusicService::new(None), engine, player_events);
        controller.queue = PlaybackQueue::new(songs);
        controller.queue.set_repeat(repeat);
        controller.queue.start();
        (controller, events, player_events_tx)
    }

    fn controller_with_queue(
        songs: Vec<u64>,
        repeat: RepeatMode,
    ) -> (
        PlayerController<MockEngine>,
        Receiver<PlayerControllerEvent>,
        Sender<PlayerEvent>,
    ) {
        controller_with_engine_and_queue(MockEngine::default(), songs, repeat)
    }

    fn test_controller_with_player_events() -> (
        PlayerController<MockEngine>,
        Receiver<PlayerControllerEvent>,
        Sender<PlayerEvent>,
    ) {
        controller_with_queue(vec![7], RepeatMode::All)
    }

    fn test_controller() -> (
        PlayerController<MockEngine>,
        Receiver<PlayerControllerEvent>,
    ) {
        let (controller, events, _player_events_tx) = test_controller_with_player_events();
        (controller, events)
    }

    fn state_events(events: &Receiver<PlayerControllerEvent>) -> Vec<PlaybackState> {
        let mut states = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let PlayerControllerEvent::StateChanged { state } = event {
                states.push(state);
            }
        }
        states
    }

    fn commands(controller: &PlayerController<MockEngine>) -> Vec<PlayerCommand> {
        controller.player.commands.borrow().clone()
    }

    fn source(url: &str, trial: bool) -> ResolvedSongUrl {
        ResolvedSongUrl {
            url: url.to_string(),
            trial,
        }
    }

    fn trial_events(events: &Receiver<PlayerControllerEvent>) -> Vec<bool> {
        let mut values = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let PlayerControllerEvent::TrialChanged { is_trial } = event {
                values.push(is_trial);
            }
        }
        values
    }

    fn queue_events(events: &Receiver<PlayerControllerEvent>) -> Vec<Vec<u64>> {
        let mut orders = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let PlayerControllerEvent::QueueChanged { song_ids } = event {
                orders.push(song_ids.as_ref().clone());
            }
        }
        orders
    }

    fn shuffle_and_queue_events(
        events: &Receiver<PlayerControllerEvent>,
    ) -> (Vec<bool>, Vec<Vec<u64>>) {
        let mut shuffle = Vec::new();
        let mut orders = Vec::new();
        while let Ok(event) = events.try_recv() {
            match event {
                PlayerControllerEvent::ShuffleChanged { enabled } => shuffle.push(enabled),
                PlayerControllerEvent::QueueChanged { song_ids } => {
                    orders.push(song_ids.as_ref().clone());
                }
                _ => {}
            }
        }
        (shuffle, orders)
    }

    #[test]
    fn controller_types_keep_domain_ids_and_states() {
        let command = PlayerControllerCommand::PlaySong { song_id: 42 };
        let event = PlayerControllerEvent::CurrentSongChanged { song_id: Some(42) };

        assert_eq!(command, PlayerControllerCommand::PlaySong { song_id: 42 });
        assert_eq!(
            event,
            PlayerControllerEvent::CurrentSongChanged { song_id: Some(42) }
        );
    }

    #[tokio::test]
    async fn play_queue_at_keeps_full_list_starts_at_selected_and_sets_repeat() {
        let (mut controller, events) = test_controller();
        controller.queue.set_repeat(RepeatMode::One);

        controller
            .handle(PlayerControllerCommand::PlayQueueAt {
                song_ids: vec![1, 2, 2, 3, 4],
                start_song_id: 3,
                start_source: Some(source("https://example.invalid/3.mp3", false)),
                start_track: None,
                shuffle: false,
                repeat: Some(RepeatMode::All),
            })
            .await
            .unwrap();

        assert_eq!(controller.queue.song_ids(), &[1u64, 2, 3, 4]);
        assert_eq!(controller.queue.play_order(), &[1u64, 2, 3, 4]);
        assert_eq!(controller.queue.current(), Some(3));
        assert_eq!(controller.queue.repeat(), RepeatMode::All);
        controller.queue.start_at(3);
        assert_eq!(controller.queue.previous(), Some(2));
        assert_eq!(controller.queue.next(), Some(3));
        assert_eq!(controller.queue.next(), Some(4));
        assert_eq!(controller.queue.next(), Some(1));
        controller.queue.start_at(4);

        let mut orders = Vec::new();
        let mut repeats = Vec::new();
        while let Ok(event) = events.try_recv() {
            match event {
                PlayerControllerEvent::QueueChanged { song_ids } => {
                    orders.push(song_ids.as_ref().clone());
                }
                PlayerControllerEvent::RepeatModeChanged { mode } => repeats.push(mode),
                _ => {}
            }
        }
        assert_eq!(orders, vec![vec![1, 2, 3, 4]]);
        assert_eq!(repeats, vec![RepeatMode::All]);
    }

    #[tokio::test]
    async fn play_queue_at_falls_back_to_first_when_start_is_missing() {
        let (mut controller, events) = test_controller();

        controller
            .handle(PlayerControllerCommand::PlayQueueAt {
                song_ids: vec![5, 6, 5],
                start_song_id: 9,
                start_source: None,
                start_track: None,
                shuffle: false,
                repeat: None,
            })
            .await
            .unwrap();

        assert_eq!(controller.queue.play_order(), &[5u64, 6]);
        assert_eq!(controller.queue.current(), Some(5));
        assert_eq!(queue_events(&events), vec![vec![5, 6]]);
    }

    #[tokio::test]
    async fn play_queue_at_with_shuffle_keeps_all_songs_and_starts_at_clicked() {
        let (mut controller, events) = test_controller();

        controller
            .handle(PlayerControllerCommand::PlayQueueAt {
                song_ids: vec![1, 2, 3, 4],
                start_song_id: 3,
                start_source: None,
                start_track: None,
                shuffle: true,
                repeat: Some(RepeatMode::All),
            })
            .await
            .unwrap();

        assert_eq!(controller.queue.song_ids(), &[1u64, 2, 3, 4]);
        assert_eq!(controller.queue.play_order().len(), 4);
        let mut ordered = controller.queue.play_order().to_vec();
        ordered.sort_unstable();
        assert_eq!(ordered, vec![1u64, 2, 3, 4]);
        assert_eq!(controller.queue.play_order().first(), Some(&3));
        assert_eq!(controller.queue.current(), Some(3));
        assert!(controller.queue.is_shuffled());
        assert_eq!(controller.queue.repeat(), RepeatMode::All);
        let (shuffle, orders) = shuffle_and_queue_events(&events);
        assert_eq!(shuffle, vec![true]);
        assert_eq!(orders.len(), 1);
        assert_eq!(orders[0].first(), Some(&3));
    }

    #[tokio::test]
    async fn play_queue_at_with_shuffle_does_not_disable_shuffle() {
        let (mut controller, events) = test_controller();
        controller.queue = PlaybackQueue::new(vec![1, 2, 3, 4]);
        controller.queue.enable_shuffle(vec![4, 3, 2, 1]);
        assert!(controller.queue.is_shuffled());
        while events.try_recv().is_ok() {}

        controller
            .handle(PlayerControllerCommand::PlayQueueAt {
                song_ids: vec![1, 2, 3, 4],
                start_song_id: 2,
                start_source: None,
                start_track: None,
                shuffle: true,
                repeat: None,
            })
            .await
            .unwrap();

        let (shuffle, _) = shuffle_and_queue_events(&events);
        assert!(
            !shuffle.contains(&false),
            "unexpected ShuffleChanged: {shuffle:?}"
        );
        assert!(controller.queue.is_shuffled());
        assert_eq!(controller.queue.current(), Some(2));
        assert_eq!(controller.queue.play_order().first(), Some(&2));
    }

    #[tokio::test]
    async fn play_queue_at_without_repeat_keeps_existing_mode() {
        let (mut controller, events) = test_controller();
        controller.queue.set_repeat(RepeatMode::One);

        controller
            .handle(PlayerControllerCommand::PlayQueueAt {
                song_ids: vec![1, 2, 3],
                start_song_id: 2,
                start_source: None,
                start_track: None,
                shuffle: false,
                repeat: None,
            })
            .await
            .unwrap();

        assert_eq!(controller.queue.play_order(), &[1u64, 2, 3]);
        assert_eq!(controller.queue.current(), Some(2));
        assert_eq!(controller.queue.repeat(), RepeatMode::One);
        assert!(events
            .try_iter()
            .all(|event| !matches!(event, PlayerControllerEvent::RepeatModeChanged { .. })));
    }

    #[tokio::test]
    async fn jump_to_keeps_full_queue_and_shuffle_order() {
        let (mut controller, events) = test_controller();
        controller.queue = PlaybackQueue::new(vec![1, 2, 3, 4]);
        controller.queue.enable_shuffle(vec![4, 2, 3, 1]);
        controller.queue.start_at(2);

        controller
            .handle(PlayerControllerCommand::JumpTo {
                song_id: 3,
                start_source: Some(source("https://example.invalid/3.mp3", false)),
                start_track: None,
            })
            .await
            .unwrap();

        assert_eq!(controller.queue.play_order(), &[4u64, 2, 3, 1]);
        assert_eq!(controller.queue.current(), Some(3));
        assert!(controller.queue.is_shuffled());
        let (shuffle, orders) = shuffle_and_queue_events(&events);
        assert!(shuffle.is_empty());
        assert!(orders.is_empty());
    }

    #[tokio::test]
    async fn jump_to_unknown_song_keeps_queue_and_emits_nothing() {
        let (mut controller, events) = test_controller();
        controller.queue = PlaybackQueue::new(vec![1, 2, 3]);
        controller.queue.start_at(2);

        controller
            .handle(PlayerControllerCommand::JumpTo {
                song_id: 9,
                start_source: None,
                start_track: None,
            })
            .await
            .unwrap();

        assert_eq!(controller.queue.play_order(), &[1u64, 2, 3]);
        assert_eq!(controller.queue.current(), Some(2));
        assert!(queue_events(&events).is_empty());
    }

    #[tokio::test]
    async fn enqueue_reports_only_when_new_ids_are_appended() {
        let (mut controller, events) = test_controller();

        controller
            .handle(PlayerControllerCommand::Enqueue {
                song_ids: vec![7, 7],
            })
            .await
            .unwrap();
        assert_eq!(controller.queue.song_ids(), &[7u64]);
        assert!(queue_events(&events).is_empty());

        controller
            .handle(PlayerControllerCommand::Enqueue {
                song_ids: vec![8, 8, 7],
            })
            .await
            .unwrap();
        assert_eq!(controller.queue.song_ids(), &[7u64, 8]);
        assert_eq!(queue_events(&events), vec![vec![7, 8]]);
    }

    #[tokio::test]
    async fn shuffle_commands_report_the_actual_play_order() {
        let (mut controller, events) = test_controller();
        controller.queue = PlaybackQueue::new(vec![1, 2, 3]);

        controller
            .handle(PlayerControllerCommand::Shuffle {
                order: vec![3, 1, 2],
            })
            .await
            .unwrap();
        let (shuffle, orders) = shuffle_and_queue_events(&events);
        assert_eq!(shuffle, vec![true]);
        assert_eq!(orders, vec![vec![3, 1, 2]]);

        controller
            .handle(PlayerControllerCommand::SetShuffle { enabled: false })
            .await
            .unwrap();
        let (shuffle, orders) = shuffle_and_queue_events(&events);
        assert_eq!(shuffle, vec![false]);
        assert_eq!(orders, vec![vec![1, 2, 3]]);
    }

    #[tokio::test]
    async fn move_queue_track_moves_current_and_earlier_tracks_without_reloading() {
        let (mut controller, events, _player_events_tx) =
            controller_with_queue(vec![1, 2, 3, 4], RepeatMode::All);
        controller.queue.start_at(2);
        controller.state = PlaybackState::Playing;
        controller.url_ready = true;
        let _ = drain_events(&events);

        // 移动当前曲：
        controller
            .handle(PlayerControllerCommand::MoveQueueTrack {
                song_id: 2,
                direction: QueueMoveDirection::Up,
                expected_current_song: Some(2),
            })
            .await
            .unwrap();
        assert_eq!(controller.queue.play_order(), &[2u64, 1, 3, 4]);
        assert_eq!(controller.queue.current(), Some(2));
        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert!(commands(&controller).is_empty());
        let emitted = drain_events(&events);
        assert!(!emitted
            .iter()
            .any(|event| matches!(event, PlayerControllerEvent::StateChanged { .. })));
        assert_eq!(
            emitted
                .iter()
                .filter_map(|event| match event {
                    PlayerControllerEvent::QueueChanged { song_ids } => {
                        Some(song_ids.as_ref().clone())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>(),
            vec![vec![2, 1, 3, 4]]
        );
        assert!(!emitted
            .iter()
            .any(|event| matches!(event, PlayerControllerEvent::ShuffleChanged { .. })));

        // 移动当前曲之前的歌曲，当前曲身份不变：
        controller
            .handle(PlayerControllerCommand::MoveQueueTrack {
                song_id: 1,
                direction: QueueMoveDirection::Down,
                expected_current_song: Some(2),
            })
            .await
            .unwrap();
        assert_eq!(controller.queue.play_order(), &[2u64, 3, 1, 4]);
        assert_eq!(controller.queue.current(), Some(2));
        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert!(commands(&controller).is_empty());
        assert_eq!(queue_events(&events), vec![vec![2, 3, 1, 4]]);
    }

    #[tokio::test]
    async fn move_queue_track_noops_emit_nothing_and_do_not_send_player_commands() {
        let (mut controller, events, _player_events_tx) =
            controller_with_queue(vec![1, 2, 3], RepeatMode::All);
        controller.queue.start_at(1);
        controller.state = PlaybackState::Playing;
        let _ = drain_events(&events);

        for (song_id, direction, expected) in [
            // 边界：
            (1, QueueMoveDirection::Up, Some(1)),
            (3, QueueMoveDirection::Down, Some(1)),
            // 未知歌曲：
            (9, QueueMoveDirection::Up, Some(1)),
            // 过期的当前曲：
            (3, QueueMoveDirection::Up, Some(2)),
            (2, QueueMoveDirection::Down, None),
        ] {
            controller
                .handle(PlayerControllerCommand::MoveQueueTrack {
                    song_id,
                    direction,
                    expected_current_song: expected,
                })
                .await
                .unwrap();
        }

        assert_eq!(controller.queue.play_order(), &[1u64, 2, 3]);
        assert_eq!(controller.queue.current(), Some(1));
        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert!(commands(&controller).is_empty());
        assert!(drain_events(&events).is_empty());
    }

    #[tokio::test]
    async fn move_queue_track_in_shuffle_disables_shuffle_and_emits_event() {
        let (mut controller, events, _player_events_tx) =
            controller_with_queue(vec![1, 2, 3, 4], RepeatMode::All);
        controller.queue.enable_shuffle(vec![4, 3, 2, 1]);
        controller.queue.start_at(3);
        controller.state = PlaybackState::Paused;
        let _ = drain_events(&events);

        controller
            .handle(PlayerControllerCommand::MoveQueueTrack {
                song_id: 3,
                direction: QueueMoveDirection::Up,
                expected_current_song: Some(3),
            })
            .await
            .unwrap();

        assert!(!controller.queue.is_shuffled());
        assert_eq!(controller.queue.play_order(), &[3u64, 4, 2, 1]);
        assert_eq!(controller.queue.song_ids(), &[3u64, 4, 2, 1]);
        assert_eq!(controller.queue.current(), Some(3));
        assert_eq!(controller.state(), &PlaybackState::Paused);
        assert!(commands(&controller).is_empty());
        let (shuffle, orders) = shuffle_and_queue_events(&events);
        assert_eq!(shuffle, vec![false]);
        assert_eq!(orders, vec![vec![3, 4, 2, 1]]);
    }

    #[tokio::test]
    async fn move_queue_track_applies_consecutive_rapid_moves_one_step_each() {
        let (mut controller, events, _player_events_tx) =
            controller_with_queue(vec![1, 2, 3, 4], RepeatMode::All);
        controller.queue.start_at(1);
        controller.state = PlaybackState::Playing;
        let _ = drain_events(&events);

        for _ in 0..2 {
            controller
                .handle(PlayerControllerCommand::MoveQueueTrack {
                    song_id: 4,
                    direction: QueueMoveDirection::Up,
                    expected_current_song: Some(1),
                })
                .await
                .unwrap();
        }

        assert_eq!(controller.queue.play_order(), &[1u64, 4, 2, 3]);
        assert_eq!(controller.queue.current(), Some(1));
        assert!(commands(&controller).is_empty());
        assert_eq!(
            queue_events(&events),
            vec![vec![1, 2, 4, 3], vec![1, 4, 2, 3]]
        );
    }

    #[tokio::test]
    async fn move_before_end_of_stream_uses_the_moved_order_for_next_song() {
        let (mut controller, events, player_events_tx) =
            controller_with_queue(vec![1, 2, 3], RepeatMode::None);
        controller.queue.start_at(1);
        controller.state = PlaybackState::Playing;
        let _ = drain_events(&events);

        controller
            .handle(PlayerControllerCommand::MoveQueueTrack {
                song_id: 3,
                direction: QueueMoveDirection::Up,
                expected_current_song: Some(1),
            })
            .await
            .unwrap();
        assert_eq!(controller.queue.play_order(), &[1u64, 3, 2]);
        assert_eq!(controller.queue.current(), Some(1));
        assert!(commands(&controller).is_empty());
        let _ = drain_events(&events);

        player_events_tx.send(PlayerEvent::EndOfStream).unwrap();
        controller.poll_events().await.unwrap();

        assert_eq!(controller.queue.current(), Some(3));
        assert_eq!(controller.current_song(), Some(3));
        assert_eq!(controller.state(), &PlaybackState::Loading);
    }

    #[tokio::test]
    async fn delayed_move_after_end_of_stream_is_dropped() {
        let (mut controller, events, player_events_tx) =
            controller_with_queue(vec![1, 2, 3], RepeatMode::None);
        controller.queue.start_at(1);
        controller.state = PlaybackState::Playing;
        let _ = drain_events(&events);

        player_events_tx.send(PlayerEvent::EndOfStream).unwrap();
        controller.poll_events().await.unwrap();
        assert_eq!(controller.queue.current(), Some(2));
        assert_eq!(controller.state(), &PlaybackState::Loading);
        let commands_after_eos = commands(&controller);
        let _ = drain_events(&events);

        controller
            .handle(PlayerControllerCommand::MoveQueueTrack {
                song_id: 3,
                direction: QueueMoveDirection::Up,
                expected_current_song: Some(1),
            })
            .await
            .unwrap();

        assert_eq!(controller.queue.play_order(), &[1u64, 2, 3]);
        assert_eq!(controller.queue.current(), Some(2));
        assert_eq!(controller.current_song(), Some(2));
        assert_eq!(controller.state(), &PlaybackState::Loading);
        assert_eq!(commands(&controller), commands_after_eos);
        assert!(drain_events(&events).is_empty());
    }

    #[test]
    fn next_toggle_state_covers_all_terminal_branches() {
        assert_eq!(
            next_toggle_state(&PlaybackState::Playing, true),
            Some(PlaybackState::Paused)
        );
        assert_eq!(
            next_toggle_state(&PlaybackState::Paused, true),
            Some(PlaybackState::Playing)
        );
        assert_eq!(
            next_toggle_state(&PlaybackState::Ended, true),
            Some(PlaybackState::Playing)
        );
        assert_eq!(
            next_toggle_state(&PlaybackState::Idle, true),
            Some(PlaybackState::Playing)
        );
        assert_eq!(next_toggle_state(&PlaybackState::Idle, false), None);
        assert_eq!(next_toggle_state(&PlaybackState::Playing, false), None);
    }

    #[test]
    fn idle_toggle_state_starts_playing_only_with_a_track() {
        assert_eq!(
            next_toggle_state(&PlaybackState::Idle, true),
            Some(PlaybackState::Playing)
        );
        assert_eq!(next_toggle_state(&PlaybackState::Idle, false), None);
    }

    #[tokio::test]
    async fn restore_queue_matches_snapshot_and_stays_idle_without_loading() {
        let (mut controller, events) = test_controller();

        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![1, 2, 3],
                play_order: vec![3, 1, 2],
                current_song: Some(3),
                repeat: RepeatMode::All,
                shuffle: true,
            },
            Duration::ZERO,
            Duration::ZERO,
            false,
        );

        assert_eq!(controller.queue().song_ids(), &[1u64, 2, 3]);
        assert_eq!(controller.queue().play_order(), &[3u64, 1, 2]);
        assert_eq!(controller.current_song(), Some(3));
        assert_eq!(controller.queue().repeat(), RepeatMode::All);
        assert!(controller.is_shuffled());

        assert_eq!(controller.state(), &PlaybackState::Idle);
        // 恢复不自动播放：不得向引擎发送 Load。
        assert!(!commands(&controller)
            .iter()
            .any(|command| matches!(command, PlayerCommand::Load { .. })));
        // 也不主动发布队列/当前曲目事件（由 app 层统一发布）。
        assert!(state_events(&events).is_empty());
    }

    #[tokio::test]
    async fn restore_queue_keeps_playing_display_state_and_zero_position() {
        let (mut controller, _events, _player_events_tx) = test_controller_with_player_events();
        let snapshot = || QueueSnapshot {
            song_ids: vec![1, 2],
            play_order: vec![1, 2],
            current_song: Some(2),
            repeat: RepeatMode::All,
            shuffle: false,
        };

        // 关闭前在播放：位置为 0 也要保留恢复显示状态。
        controller.restore_queue(snapshot(), Duration::ZERO, Duration::from_secs(215), true);
        assert_eq!(controller.state(), &PlaybackState::Idle);
        assert_eq!(controller.restored_progress(), Some(Duration::ZERO));

        // 关闭前已暂停：保留位置但不进入恢复显示。
        controller.restore_queue(
            snapshot(),
            Duration::from_secs(42),
            Duration::from_secs(215),
            false,
        );
        assert_eq!(controller.restored_progress(), None);
        assert_eq!(controller.playback_position(), Duration::from_secs(42));

        // 关闭前在播放且位置非零。
        controller.restore_queue(
            snapshot(),
            Duration::from_secs(42),
            Duration::from_secs(215),
            true,
        );
        assert_eq!(
            controller.restored_progress(),
            Some(Duration::from_secs(42))
        );
    }

    #[tokio::test]
    async fn restore_queue_playing_state_survives_resume_loading_until_applied() {
        let (mut controller, _events, player_events_tx) = test_controller_with_player_events();
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![1, 2],
                play_order: vec![1, 2],
                current_song: Some(2),
                repeat: RepeatMode::All,
                shuffle: false,
            },
            Duration::from_secs(42),
            Duration::from_secs(215),
            true,
        );
        assert_eq!(
            controller.restored_progress(),
            Some(Duration::from_secs(42))
        );

        controller
            .handle(PlayerControllerCommand::Resume)
            .await
            .unwrap();
        assert_eq!(controller.state(), &PlaybackState::Loading);
        assert_eq!(
            controller.restored_progress(),
            Some(Duration::from_secs(42)),
            "Loading 期间必须保留恢复显示，避免桌面歌词闪回"
        );

        let generation = controller.load_generation;
        controller
            .load_tx
            .send(LoadProgress::Url {
                generation,
                result: Ok(source("https://example.test/song.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert_eq!(
            controller.restored_progress(),
            Some(Duration::from_secs(42))
        );

        player_events_tx
            .send(PlayerEvent::StateChanged {
                state: PlaybackState::Playing,
            })
            .unwrap();
        controller.poll_events().await.unwrap();

        assert_eq!(controller.restored_progress(), None);
        assert!(commands(&controller).iter().any(|command| matches!(
            command,
            PlayerCommand::Seek { position } if *position == Duration::from_secs(42)
        )));
    }

    #[tokio::test]
    async fn toggle_play_pause_from_restored_idle_retains_display_during_loading() {
        let (mut controller, _events, _player_events_tx) = test_controller_with_player_events();
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![1, 2],
                play_order: vec![1, 2],
                current_song: Some(2),
                repeat: RepeatMode::All,
                shuffle: false,
            },
            Duration::from_secs(42),
            Duration::from_secs(215),
            true,
        );

        controller
            .handle(PlayerControllerCommand::TogglePlayPause)
            .await
            .unwrap();
        assert_eq!(controller.state(), &PlaybackState::Loading);
        assert_eq!(
            controller.restored_progress(),
            Some(Duration::from_secs(42))
        );
    }

    #[tokio::test]
    async fn zero_position_restored_playing_state_does_not_seek_when_applied() {
        let (mut controller, _events, player_events_tx) = test_controller_with_player_events();
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![1, 2],
                play_order: vec![1, 2],
                current_song: Some(2),
                repeat: RepeatMode::All,
                shuffle: false,
            },
            Duration::ZERO,
            Duration::from_secs(215),
            true,
        );
        assert_eq!(controller.restored_progress(), Some(Duration::ZERO));

        controller
            .handle(PlayerControllerCommand::Resume)
            .await
            .unwrap();
        let generation = controller.load_generation;
        controller
            .load_tx
            .send(LoadProgress::Url {
                generation,
                result: Ok(source("https://example.test/song.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();
        player_events_tx
            .send(PlayerEvent::StateChanged {
                state: PlaybackState::Playing,
            })
            .unwrap();
        controller.poll_events().await.unwrap();

        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert_eq!(controller.restored_progress(), None);
        assert!(!commands(&controller)
            .iter()
            .any(|command| matches!(command, PlayerCommand::Seek { .. })));
    }

    #[tokio::test]
    async fn explicit_commands_seek_and_failure_clear_restored_playback_state() {
        let snapshot = || QueueSnapshot {
            song_ids: vec![1, 2],
            play_order: vec![1, 2],
            current_song: Some(1),
            repeat: RepeatMode::All,
            shuffle: false,
        };

        for command in [
            PlayerControllerCommand::Stop,
            PlayerControllerCommand::Next,
            PlayerControllerCommand::Seek {
                position: Duration::from_secs(90),
            },
        ] {
            let (mut controller, _events, _player_events_tx) = test_controller_with_player_events();
            controller.restore_queue(
                snapshot(),
                Duration::from_secs(42),
                Duration::from_secs(215),
                true,
            );
            assert!(
                controller.restored_progress().is_some(),
                "恢复显示应初始有效"
            );
            controller.handle(command.clone()).await.unwrap();
            assert_eq!(
                controller.restored_progress(),
                None,
                "{command:?} 必须清除恢复显示"
            );
        }

        // 失败收敛同样清除恢复显示。
        let engine = MockEngine {
            fail_load: true,
            ..MockEngine::default()
        };
        let (mut controller, _events, _player_events_tx) =
            controller_with_engine_and_queue(engine, vec![2], RepeatMode::None);
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![2],
                play_order: vec![2],
                current_song: Some(2),
                repeat: RepeatMode::None,
                shuffle: false,
            },
            Duration::from_secs(42),
            Duration::from_secs(215),
            true,
        );
        controller
            .handle(PlayerControllerCommand::Resume)
            .await
            .unwrap();
        let generation = controller.load_generation;
        controller
            .load_tx
            .send(LoadProgress::Url {
                generation,
                result: Ok(source("https://example.test/fail.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert!(matches!(controller.state(), PlaybackState::Failed(_)));
        assert_eq!(controller.restored_progress(), None);
    }

    #[tokio::test]
    async fn restored_position_is_seeked_once_the_song_loads() {
        let (mut controller, _events, player_events_tx) = test_controller_with_player_events();
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![1, 2],
                play_order: vec![1, 2],
                current_song: Some(2),
                repeat: RepeatMode::All,
                shuffle: false,
            },
            Duration::from_secs(42),
            Duration::from_secs(215),
            false,
        );

        assert_eq!(controller.playback_position(), Duration::from_secs(42));
        assert_eq!(controller.playback_duration(), Duration::from_secs(215));

        controller
            .handle(PlayerControllerCommand::TogglePlayPause)
            .await
            .unwrap();
        assert_eq!(controller.state(), &PlaybackState::Loading);

        // 模拟 URL 解析完成：只加载、还不能 seek（管线此时仍为 READY）。
        let generation = controller.load_generation;
        controller
            .load_tx
            .send(LoadProgress::Url {
                generation,
                result: Ok(source("https://example.test/song.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert!(!commands(&controller)
            .iter()
            .any(|command| matches!(command, PlayerCommand::Seek { .. })));

        // bus 报告真正进入播放状态后，才应用一次恢复进度。
        player_events_tx
            .send(PlayerEvent::StateChanged {
                state: PlaybackState::Playing,
            })
            .unwrap();
        controller.poll_events().await.unwrap();

        assert_eq!(
            commands(&controller),
            vec![
                PlayerCommand::Stop,
                PlayerCommand::Load {
                    url: "https://example.test/song.mp3".to_string()
                },
                PlayerCommand::Seek {
                    position: Duration::from_secs(42)
                },
            ]
        );
        assert_eq!(controller.playback_position(), Duration::from_secs(42));
    }

    #[tokio::test]
    async fn detail_duration_fills_in_when_restore_had_none() {
        let (mut controller, _events) = test_controller();
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![1, 2],
                play_order: vec![1, 2],
                current_song: Some(2),
                repeat: RepeatMode::All,
                shuffle: false,
            },
            Duration::from_secs(42),
            Duration::ZERO,
            false,
        );
        assert_eq!(controller.playback_duration(), Duration::ZERO);

        let generation = controller.load_generation;
        let song: SearchSong = serde_json::from_value(serde_json::json!({
            "id": 2,
            "name": "歌曲",
            "ar": [{"id": 42, "name": "歌手"}],
            "dt": 215000
        }))
        .unwrap();
        controller
            .load_tx
            .send(LoadProgress::Detail {
                generation,
                result: Ok(Some(std::sync::Arc::new(song))),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert_eq!(controller.playback_duration(), Duration::from_secs(215));
    }

    #[tokio::test]
    async fn restored_position_is_seeked_once_after_intermediate_paused_state() {
        let (mut controller, _events, player_events_tx) = test_controller_with_player_events();
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![1, 2],
                play_order: vec![1, 2],
                current_song: Some(2),
                repeat: RepeatMode::All,
                shuffle: false,
            },
            Duration::from_secs(42),
            Duration::from_secs(215),
            false,
        );

        controller
            .handle(PlayerControllerCommand::TogglePlayPause)
            .await
            .unwrap();
        let generation = controller.load_generation;
        controller
            .load_tx
            .send(LoadProgress::Url {
                generation,
                result: Ok(source("https://example.test/song.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();

        // 加载期的 Paused 是中间态，不应触发 seek。
        player_events_tx
            .send(PlayerEvent::StateChanged {
                state: PlaybackState::Paused,
            })
            .unwrap();
        controller.poll_events().await.unwrap();
        assert!(!commands(&controller)
            .iter()
            .any(|command| matches!(command, PlayerCommand::Seek { .. })));

        player_events_tx
            .send(PlayerEvent::StateChanged {
                state: PlaybackState::Playing,
            })
            .unwrap();
        controller.poll_events().await.unwrap();

        let seeks = commands(&controller)
            .into_iter()
            .filter(|command| matches!(command, PlayerCommand::Seek { .. }))
            .count();
        assert_eq!(seeks, 1);
    }

    #[tokio::test]
    async fn switching_songs_drops_the_restored_position() {
        let (mut controller, _events) = test_controller();
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![1, 2],
                play_order: vec![1, 2],
                current_song: Some(1),
                repeat: RepeatMode::All,
                shuffle: false,
            },
            Duration::from_secs(42),
            Duration::from_secs(215),
            false,
        );

        controller
            .handle(PlayerControllerCommand::Next)
            .await
            .unwrap();
        let generation = controller.load_generation;
        controller
            .load_tx
            .send(LoadProgress::Url {
                generation,
                result: Ok(source("https://example.test/next.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert!(!commands(&controller).iter().any(|command| matches!(
            command,
            PlayerCommand::Seek { position } if *position == Duration::from_secs(42)
        )));
    }

    #[tokio::test]
    async fn seek_while_restored_idle_loads_then_seeks_target_and_plays() {
        let (mut controller, events, player_events_tx) = test_controller_with_player_events();
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![1, 2],
                play_order: vec![1, 2],
                current_song: Some(2),
                repeat: RepeatMode::All,
                shuffle: false,
            },
            Duration::from_secs(42),
            Duration::from_secs(215),
            false,
        );
        let _ = drain_events(&events);

        controller
            .handle(PlayerControllerCommand::Seek {
                position: Duration::from_secs(90),
            })
            .await
            .unwrap();

        assert_eq!(controller.state(), &PlaybackState::Loading);
        assert_eq!(controller.playback_position(), Duration::from_secs(90));
        assert!(controller.resume.is_none());
        // 先停止旧管线并等待 URL，不提前 seek，也不应用旧的恢复进度。
        assert_eq!(commands(&controller), vec![PlayerCommand::Stop]);

        let generation = controller.load_generation;
        controller
            .load_tx
            .send(LoadProgress::Url {
                generation,
                result: Ok(source("https://example.test/song.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(!commands(&controller)
            .iter()
            .any(|command| matches!(command, PlayerCommand::Seek { .. })));

        player_events_tx
            .send(PlayerEvent::StateChanged {
                state: PlaybackState::Playing,
            })
            .unwrap();
        controller.poll_events().await.unwrap();

        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert_eq!(
            commands(&controller),
            vec![
                PlayerCommand::Stop,
                PlayerCommand::Load {
                    url: "https://example.test/song.mp3".to_string()
                },
                PlayerCommand::Seek {
                    position: Duration::from_secs(90)
                },
            ]
        );
        assert_eq!(controller.playback_position(), Duration::from_secs(90));
        let emitted = drain_events(&events);
        assert!(emitted.iter().any(|event| matches!(
            event,
            PlayerControllerEvent::PositionChanged { position }
                if *position == Duration::from_secs(90)
        )));
        assert!(!commands(&controller).iter().any(|command| matches!(
            command,
            PlayerCommand::Seek { position } if *position == Duration::from_secs(42)
        )));

        // 后续状态切换只保留用户目标，不会重复应用恢复点。
        player_events_tx
            .send(PlayerEvent::StateChanged {
                state: PlaybackState::Paused,
            })
            .unwrap();
        controller.poll_events().await.unwrap();
        player_events_tx
            .send(PlayerEvent::StateChanged {
                state: PlaybackState::Playing,
            })
            .unwrap();
        controller.poll_events().await.unwrap();
        let seeks = commands(&controller)
            .into_iter()
            .filter(|command| matches!(command, PlayerCommand::Seek { .. }))
            .count();
        assert_eq!(seeks, 1);
    }

    #[tokio::test]
    async fn seek_during_loading_applies_only_the_latest_target() {
        let (mut controller, events, player_events_tx) = test_controller_with_player_events();
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![1, 2],
                play_order: vec![1, 2],
                current_song: Some(2),
                repeat: RepeatMode::All,
                shuffle: false,
            },
            Duration::from_secs(42),
            Duration::from_secs(215),
            false,
        );
        let _ = drain_events(&events);

        for seconds in [30u64, 60, 45] {
            controller
                .handle(PlayerControllerCommand::Seek {
                    position: Duration::from_secs(seconds),
                })
                .await
                .unwrap();
            assert_eq!(controller.state(), &PlaybackState::Loading);
        }
        assert_eq!(controller.playback_position(), Duration::from_secs(45));

        let generation = controller.load_generation;
        controller
            .load_tx
            .send(LoadProgress::Url {
                generation,
                result: Ok(source("https://example.test/song.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(!commands(&controller)
            .iter()
            .any(|command| matches!(command, PlayerCommand::Seek { .. })));

        player_events_tx
            .send(PlayerEvent::StateChanged {
                state: PlaybackState::Playing,
            })
            .unwrap();
        controller.poll_events().await.unwrap();

        let seeks: Vec<Duration> = commands(&controller)
            .into_iter()
            .filter_map(|command| match command {
                PlayerCommand::Seek { position } => Some(position),
                _ => None,
            })
            .collect();
        assert_eq!(seeks, vec![Duration::from_secs(45)]);
        assert_ne!(controller.state(), &PlaybackState::Loading);
        assert_eq!(controller.playback_position(), Duration::from_secs(45));
    }

    #[tokio::test]
    async fn seek_while_playing_or_paused_keeps_existing_behavior() {
        let (mut controller, events, _player_events_tx) =
            controller_with_queue(vec![7], RepeatMode::All);
        controller.url_ready = true;
        controller.state = PlaybackState::Playing;
        let _ = drain_events(&events);

        controller
            .handle(PlayerControllerCommand::Seek {
                position: Duration::from_secs(30),
            })
            .await
            .unwrap();
        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert_eq!(
            commands(&controller),
            vec![PlayerCommand::Seek {
                position: Duration::from_secs(30)
            }]
        );

        controller.state = PlaybackState::Paused;
        controller
            .handle(PlayerControllerCommand::Seek {
                position: Duration::from_secs(40),
            })
            .await
            .unwrap();
        assert_eq!(controller.state(), &PlaybackState::Paused);
        assert_eq!(
            commands(&controller),
            vec![
                PlayerCommand::Seek {
                    position: Duration::from_secs(30)
                },
                PlayerCommand::Seek {
                    position: Duration::from_secs(40)
                },
            ]
        );
        assert!(!commands(&controller)
            .iter()
            .any(|command| matches!(command, PlayerCommand::Play)));
    }

    #[tokio::test]
    async fn seek_without_a_current_song_returns_an_explicit_error() {
        for state in [
            PlaybackState::Idle,
            PlaybackState::Playing,
            PlaybackState::Paused,
        ] {
            let (mut controller, _events) = test_controller();
            controller.queue = PlaybackQueue::new(Vec::new());
            controller.state = state;

            let error = controller
                .handle(PlayerControllerCommand::Seek {
                    position: Duration::from_secs(12),
                })
                .await
                .unwrap_err();
            assert!(matches!(error, ControllerError::Player(_)));
            assert!(commands(&controller).is_empty());
        }
    }

    #[tokio::test]
    async fn failed_pending_seek_converges_through_failure_path() {
        let engine = MockEngine {
            fail_seek: true,
            ..MockEngine::default()
        };
        let (mut controller, events, player_events_tx) =
            controller_with_engine_and_queue(engine, vec![2], RepeatMode::None);
        controller.queue.start_at(2);
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![2],
                play_order: vec![2],
                current_song: Some(2),
                repeat: RepeatMode::None,
                shuffle: false,
            },
            Duration::from_secs(42),
            Duration::from_secs(215),
            false,
        );
        let _ = drain_events(&events);

        controller
            .handle(PlayerControllerCommand::Seek {
                position: Duration::from_secs(90),
            })
            .await
            .unwrap();
        let generation = controller.load_generation;
        controller
            .load_tx
            .send(LoadProgress::Url {
                generation,
                result: Ok(source("https://example.test/song.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();
        player_events_tx
            .send(PlayerEvent::StateChanged {
                state: PlaybackState::Playing,
            })
            .unwrap();
        controller.poll_events().await.unwrap();

        assert!(matches!(controller.state(), PlaybackState::Failed(_)));
        assert!(controller.pending_seek.is_none());
        let emitted = drain_events(&events);
        assert!(emitted.iter().any(|event| matches!(
            event,
            PlayerControllerEvent::Failed {
                kind: PlaybackFailureKind::Player,
                ..
            }
        )));
    }

    #[tokio::test]
    async fn previous_while_paused_loads_previous_song_instead_of_replaying() {
        let engine = MockEngine {
            position: Some(Duration::from_secs(5)),
            ..MockEngine::default()
        };
        let (mut controller, events, _player_events_tx) =
            controller_with_engine_and_queue(engine, vec![1, 2], RepeatMode::All);
        controller.queue.start_at(2);
        controller.state = PlaybackState::Paused;

        controller
            .handle(PlayerControllerCommand::Previous)
            .await
            .unwrap();

        assert_eq!(controller.queue.cursor(), Some(0));
        assert_eq!(controller.queue.current(), Some(1));
        assert_eq!(controller.current_song(), Some(1));
        assert_eq!(controller.state(), &PlaybackState::Loading);
        assert_eq!(current_song_changes(&drain_events(&events)), vec![Some(1)]);
    }

    #[tokio::test]
    async fn previous_while_playing_past_threshold_switches_to_previous_song() {
        let engine = MockEngine {
            position: Some(Duration::from_secs(5)),
            ..MockEngine::default()
        };
        let (mut controller, events, _player_events_tx) =
            controller_with_engine_and_queue(engine, vec![1, 2], RepeatMode::All);
        controller.queue.start_at(2);
        controller.state = PlaybackState::Playing;

        controller
            .handle(PlayerControllerCommand::Previous)
            .await
            .unwrap();

        assert_eq!(controller.queue.cursor(), Some(0));
        assert_eq!(controller.queue.current(), Some(1));
        assert_eq!(controller.current_song(), Some(1));
        assert_eq!(controller.state(), &PlaybackState::Loading);
        assert_eq!(current_song_changes(&drain_events(&events)), vec![Some(1)]);
    }

    #[tokio::test]
    async fn repeat_one_manual_navigation_restarts_current_and_natural_end_repeats() {
        let (mut controller, _events, player_events_tx) =
            controller_with_queue(vec![1, 2, 3], RepeatMode::One);
        controller.queue.start_at(2);
        controller.url_ready = true;
        controller.state = PlaybackState::Playing;
        controller.last_position = Some(Duration::from_secs(5));

        controller
            .handle(PlayerControllerCommand::Next)
            .await
            .unwrap();
        assert_eq!(controller.current_song(), Some(2));
        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert_eq!(controller.playback_position(), Duration::ZERO);
        assert_eq!(
            commands(&controller),
            vec![PlayerCommand::Seek {
                position: Duration::ZERO
            }]
        );

        controller.state = PlaybackState::Paused;
        controller.last_position = Some(Duration::from_secs(4));
        controller
            .handle(PlayerControllerCommand::Previous)
            .await
            .unwrap();
        assert_eq!(controller.current_song(), Some(2));
        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert_eq!(controller.playback_position(), Duration::ZERO);
        assert_eq!(
            commands(&controller),
            vec![
                PlayerCommand::Seek {
                    position: Duration::ZERO
                },
                PlayerCommand::Seek {
                    position: Duration::ZERO
                },
                PlayerCommand::Play,
            ]
        );

        player_events_tx.send(PlayerEvent::EndOfStream).unwrap();
        controller.poll_events().await.unwrap();
        assert_eq!(controller.current_song(), Some(2));
        assert_eq!(controller.queue.current(), Some(2));
    }

    #[tokio::test]
    async fn pause_only_sends_a_command_while_playing() {
        let (mut controller, events) = test_controller();
        controller.state = PlaybackState::Paused;

        controller
            .handle(PlayerControllerCommand::Pause)
            .await
            .unwrap();
        assert!(commands(&controller).is_empty());
        assert!(state_events(&events).is_empty());

        controller.state = PlaybackState::Playing;
        controller
            .handle(PlayerControllerCommand::Pause)
            .await
            .unwrap();
        assert_eq!(commands(&controller), vec![PlayerCommand::Pause]);
        assert_eq!(controller.state(), &PlaybackState::Paused);
        assert_eq!(state_events(&events), vec![PlaybackState::Paused]);
    }

    #[tokio::test]
    async fn resume_broadcasts_playing_immediately_from_paused_and_ended() {
        let (mut controller, events) = test_controller();

        controller.state = PlaybackState::Paused;
        controller
            .handle(PlayerControllerCommand::Resume)
            .await
            .unwrap();
        assert_eq!(commands(&controller), vec![PlayerCommand::Play]);
        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert_eq!(state_events(&events), vec![PlaybackState::Playing]);

        let (mut controller, events) = test_controller();
        controller.state = PlaybackState::Ended;
        controller
            .handle(PlayerControllerCommand::Resume)
            .await
            .unwrap();
        assert_eq!(
            commands(&controller),
            vec![
                PlayerCommand::Seek {
                    position: Duration::ZERO
                },
                PlayerCommand::Play
            ]
        );
        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert_eq!(state_events(&events), vec![PlaybackState::Playing]);
    }

    #[tokio::test]
    async fn consecutive_toggles_use_the_controller_state_and_end_on_last_intent() {
        let (mut controller, events) = test_controller();
        controller.state = PlaybackState::Playing;

        for _ in 0..6 {
            controller
                .handle(PlayerControllerCommand::TogglePlayPause)
                .await
                .unwrap();
        }

        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert_eq!(
            commands(&controller),
            vec![
                PlayerCommand::Pause,
                PlayerCommand::Play,
                PlayerCommand::Pause,
                PlayerCommand::Play,
                PlayerCommand::Pause,
                PlayerCommand::Play,
            ]
        );
        assert_eq!(
            state_events(&events),
            vec![
                PlaybackState::Paused,
                PlaybackState::Playing,
                PlaybackState::Paused,
                PlaybackState::Playing,
                PlaybackState::Paused,
                PlaybackState::Playing,
            ]
        );
    }

    #[tokio::test]
    async fn stale_bus_events_do_not_override_the_latest_command() {
        let (mut controller, events) = test_controller();
        controller.state = PlaybackState::Playing;

        controller
            .handle(PlayerControllerCommand::Pause)
            .await
            .unwrap();
        assert_eq!(state_events(&events), vec![PlaybackState::Paused]);

        // 旧事件（上一次 Playing）晚到：不能把状态改回去。
        controller.apply_bus_state(PlaybackState::Playing).unwrap();
        assert_eq!(controller.state(), &PlaybackState::Paused);
        assert!(state_events(&events).is_empty());

        // 目标状态确认到达：清掉 pending，但不重复广播。
        controller.apply_bus_state(PlaybackState::Paused).unwrap();
        assert!(controller.pending_state.is_none());
        assert!(state_events(&events).is_empty());

        // pending 清空后，bus 重新成为校正来源。
        controller.apply_bus_state(PlaybackState::Playing).unwrap();
        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert_eq!(state_events(&events), vec![PlaybackState::Playing]);
    }

    #[tokio::test]
    async fn repeated_bus_state_events_are_deduplicated() {
        let (mut controller, events) = test_controller();
        controller.state = PlaybackState::Paused;

        controller.apply_bus_state(PlaybackState::Paused).unwrap();
        assert!(state_events(&events).is_empty());
    }

    #[tokio::test]
    async fn stop_broadcasts_idle_immediately() {
        let (mut controller, events) = test_controller();
        controller.state = PlaybackState::Playing;

        controller
            .handle(PlayerControllerCommand::Stop)
            .await
            .unwrap();
        assert_eq!(commands(&controller), vec![PlayerCommand::Stop]);
        assert_eq!(controller.state(), &PlaybackState::Idle);
        assert_eq!(state_events(&events), vec![PlaybackState::Idle]);
    }

    #[tokio::test]
    async fn toggle_without_a_track_returns_an_explicit_error() {
        let (mut controller, _events) = test_controller();
        controller.queue = PlaybackQueue::new(Vec::new());
        controller.state = PlaybackState::Idle;

        let error = controller
            .handle(PlayerControllerCommand::TogglePlayPause)
            .await
            .unwrap_err();
        assert!(matches!(error, ControllerError::Player(_)));
        assert!(commands(&controller).is_empty());
    }

    fn lyric_with_lines(texts: &[&str]) -> Lyric {
        use crate::library::model::LyricLine;
        Lyric::new(
            texts
                .iter()
                .enumerate()
                .map(|(index, text)| LyricLine::new(Duration::from_secs(index as u64), *text))
                .collect(),
        )
    }

    fn lyric_states(events: &Receiver<PlayerControllerEvent>) -> Vec<LyricState> {
        let mut states = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let PlayerControllerEvent::LyricChanged { state } = event {
                states.push(state);
            }
        }
        states
    }

    #[tokio::test]
    async fn stale_generation_results_are_dropped() {
        let (mut controller, events) = test_controller();
        controller.load_generation = 2;
        controller.lyric_generation = 2;

        // 代际 1 的结果晚到：必须丢弃，不能回写旧歌词。
        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: 1,
                song_id: 7,
                result: Ok(lyric_with_lines(&["旧歌词"])),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(lyric_states(&events).is_empty());

        // 代际匹配但歌曲不匹配的结果同样丢弃。
        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: 2,
                song_id: 8,
                result: Ok(lyric_with_lines(&["别的歌"])),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(lyric_states(&events).is_empty());

        // 当前代际与当前歌曲的结果正常应用。
        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: 2,
                song_id: 7,
                result: Ok(lyric_with_lines(&["新歌词"])),
            })
            .unwrap();
        controller.poll_load().unwrap();
        let states = lyric_states(&events);
        assert!(
            matches!(states.as_slice(), [LyricState::Ready(_)]),
            "{states:?}"
        );
    }

    #[tokio::test]
    async fn stale_detail_and_url_results_are_dropped() {
        let (mut controller, events) = test_controller();
        controller.load_generation = 3;
        controller.state = PlaybackState::Playing;

        controller
            .load_tx
            .send(LoadProgress::Url {
                generation: 2,
                result: Ok(source("https://example.invalid/old.mp3", true)),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(commands(&controller).is_empty());

        controller
            .load_tx
            .send(LoadProgress::Detail {
                generation: 2,
                result: Ok(None),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(controller.current_track().is_none());
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn trial_url_emits_trial_changed() {
        let (mut controller, events) = test_controller();
        controller.load_generation = 1;

        controller
            .load_tx
            .send(LoadProgress::Url {
                generation: 1,
                result: Ok(source("https://example.invalid/trial.mp3", true)),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert!(controller.current_trial);
        assert_eq!(trial_events(&events), vec![true]);
    }

    #[tokio::test]
    async fn normal_url_does_not_report_trial() {
        let (mut controller, events) = test_controller();
        controller.load_generation = 1;

        controller
            .load_tx
            .send(LoadProgress::Url {
                generation: 1,
                result: Ok(source("https://example.invalid/free.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert!(!controller.current_trial);
        assert!(trial_events(&events).is_empty());
    }

    #[tokio::test]
    async fn stale_trial_result_does_not_change_current_state() {
        let (mut controller, events) = test_controller();
        controller.load_generation = 2;
        controller.current_trial = false;

        controller
            .load_tx
            .send(LoadProgress::Url {
                generation: 1,
                result: Ok(source("https://example.invalid/old.mp3", true)),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert!(!controller.current_trial);
        assert!(commands(&controller).is_empty());
        assert!(trial_events(&events).is_empty());
    }

    #[tokio::test]
    async fn start_source_carries_trial_into_play_queue_at() {
        let (mut controller, events) = test_controller();

        controller
            .handle(PlayerControllerCommand::PlayQueueAt {
                song_ids: vec![3, 4],
                start_song_id: 3,
                start_source: Some(source("https://example.invalid/trial.mp3", true)),
                start_track: None,
                shuffle: false,
                repeat: None,
            })
            .await
            .unwrap();

        assert!(controller.current_trial);
        assert_eq!(trial_events(&events), vec![true]);
        assert_eq!(
            commands(&controller),
            vec![
                PlayerCommand::Stop,
                PlayerCommand::Load {
                    url: "https://example.invalid/trial.mp3".to_string()
                }
            ]
        );
    }

    #[tokio::test]
    async fn start_source_carries_trial_into_jump_to() {
        let (mut controller, events) = test_controller();
        controller.queue = PlaybackQueue::new(vec![1, 2, 3]);
        controller.queue.start_at(1);

        controller
            .handle(PlayerControllerCommand::JumpTo {
                song_id: 2,
                start_source: Some(source("https://example.invalid/trial-2.mp3", true)),
                start_track: None,
            })
            .await
            .unwrap();

        assert!(controller.current_trial);
        assert_eq!(trial_events(&events), vec![true]);
    }

    #[tokio::test]
    async fn start_track_skips_detail_task_and_publishes_immediately() {
        let (mut controller, _events) = test_controller();
        let track = TrackInfo::new(
            7,
            "已知歌曲",
            "已知歌手",
            Duration::from_secs(4),
            Some("https://example.invalid/cover.jpg".to_string()),
        );

        controller
            .handle(PlayerControllerCommand::PlayQueueAt {
                song_ids: vec![7],
                start_song_id: 7,
                start_source: None,
                start_track: Some(track.clone()),
                shuffle: false,
                repeat: None,
            })
            .await
            .unwrap();

        assert_eq!(controller.current_track(), Some(&track));
        assert_eq!(controller.load_tasks.len(), 2, "URL + lyric，跳过一次详情");
    }

    #[tokio::test]
    async fn cached_detail_skips_second_detail_task() {
        let (mut controller, _events) = test_controller();
        let track = TrackInfo::new(7, "缓存歌曲", "缓存歌手", Duration::from_secs(3), None);
        controller.remember_detail(track.clone());

        controller
            .handle(PlayerControllerCommand::PlayQueueAt {
                song_ids: vec![7],
                start_song_id: 7,
                start_source: Some(source("https://example.invalid/7.mp3", false)),
                start_track: None,
                shuffle: false,
                repeat: None,
            })
            .await
            .unwrap();

        assert_eq!(controller.current_track(), Some(&track));
        assert_eq!(controller.load_tasks.len(), 1, "只保留歌词任务");
    }

    #[tokio::test]
    async fn clear_account_caches_drops_detail_entries() {
        let (mut controller, _events) = test_controller();
        controller.remember_detail(TrackInfo::new(
            7,
            "账号歌曲",
            "账号歌手",
            Duration::from_secs(3),
            None,
        ));
        assert!(!controller.detail_cache.is_empty());

        controller
            .handle(PlayerControllerCommand::ClearAccountCaches)
            .await
            .unwrap();
        assert!(controller.detail_cache.is_empty());
    }

    #[test]
    fn search_song_track_helper_keeps_metadata_and_rejects_unknown() {
        let song: SearchSong = serde_json::from_value(serde_json::json!({
            "id": 7,
            "name": "歌曲",
            "ar": [{"id": 42, "name": "歌手"}],
            "dt": 4200,
            "al": {"picUrl": "https://example.invalid/cover.jpg"}
        }))
        .unwrap();
        let track = track_info_from_search_song(&song).unwrap();
        assert_eq!(track.id(), 7);
        assert_eq!(track.title(), "歌曲");
        assert_eq!(track.artist(), "歌手");
        assert_eq!(track.artist_id(), Some(42));
        assert_eq!(track.duration(), Duration::from_millis(4200));
        assert_eq!(track.art_url(), Some("https://example.invalid/cover.jpg"));

        let unknown: SearchSong = serde_json::from_value(serde_json::json!({"id": 0})).unwrap();
        assert!(track_info_from_search_song(&unknown).is_none());
    }

    #[tokio::test]
    async fn natural_end_of_stream_reports_finished_end_of_queue() {
        let (player_events_tx, player_events) = mpsc::channel();
        let (mut controller, events) = PlayerController::with_engine(
            MusicService::new(None),
            MockEngine::default(),
            player_events,
        );
        controller.queue = PlaybackQueue::new(vec![7, 8]);
        controller.queue.set_repeat(RepeatMode::None);
        controller.queue.start_at(8);

        player_events_tx.send(PlayerEvent::EndOfStream).unwrap();
        controller.poll_events().await.unwrap();

        let emitted = drain_events(&events);
        assert_eq!(controller.state(), &PlaybackState::Ended);
        assert!(!controller.state().is_playing());
        assert!(emitted.iter().any(|event| matches!(
            event,
            PlayerControllerEvent::EndOfQueue {
                reason: EndOfQueueReason::Finished
            }
        )));
    }

    #[tokio::test]
    async fn manual_next_at_last_song_reports_manual_boundary() {
        let (mut controller, events, _player_events_tx) =
            controller_with_queue(vec![7, 8], RepeatMode::None);
        controller.queue.start_at(8);
        controller.url_ready = true;
        controller.state = PlaybackState::Playing;
        controller.last_position = Some(Duration::from_secs(5));

        controller
            .handle(PlayerControllerCommand::Next)
            .await
            .unwrap();

        let emitted = drain_events(&events);
        assert!(emitted.iter().any(|event| matches!(
            event,
            PlayerControllerEvent::EndOfQueue {
                reason: EndOfQueueReason::ManualNext
            }
        )));
        assert_eq!(controller.current_song(), Some(8));
        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert_eq!(controller.playback_position(), Duration::from_secs(5));
        assert!(commands(&controller).is_empty());
    }

    #[tokio::test]
    async fn manual_previous_at_first_song_reports_manual_boundary() {
        let (mut controller, events, _player_events_tx) =
            controller_with_queue(vec![7, 8], RepeatMode::None);
        controller.queue.start_at(7);
        controller.url_ready = true;
        controller.state = PlaybackState::Playing;
        controller.last_position = Some(Duration::from_secs(5));

        controller
            .handle(PlayerControllerCommand::Previous)
            .await
            .unwrap();

        let emitted = drain_events(&events);
        assert!(emitted.iter().any(|event| matches!(
            event,
            PlayerControllerEvent::EndOfQueue {
                reason: EndOfQueueReason::ManualPrevious
            }
        )));
        assert_eq!(controller.current_song(), Some(7));
        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert_eq!(controller.playback_position(), Duration::from_secs(5));
        assert!(commands(&controller).is_empty());
    }

    #[tokio::test]
    async fn manual_previous_boundary_reports_manual_previous() {
        let (mut controller, events, _player_events_tx) =
            controller_with_queue(Vec::new(), RepeatMode::None);

        controller
            .handle(PlayerControllerCommand::Previous)
            .await
            .unwrap();

        let emitted = drain_events(&events);
        assert!(emitted.iter().any(|event| matches!(
            event,
            PlayerControllerEvent::EndOfQueue {
                reason: EndOfQueueReason::ManualPrevious
            }
        )));
    }

    #[tokio::test]
    async fn end_of_stream_clears_trial_when_queue_ends() {
        let (player_events_tx, player_events) = mpsc::channel();
        let (mut controller, events) = PlayerController::with_engine(
            MusicService::new(None),
            MockEngine::default(),
            player_events,
        );
        controller.queue = PlaybackQueue::new(vec![7]);
        controller.queue.set_repeat(RepeatMode::None);
        controller.queue.start();
        controller.current_trial = true;

        player_events_tx.send(PlayerEvent::EndOfStream).unwrap();
        controller.poll_events().await.unwrap();

        assert!(!controller.current_trial);
        assert_eq!(trial_events(&events), vec![false]);
    }

    #[tokio::test]
    async fn playback_failure_clears_trial() {
        let (player_events_tx, player_events) = mpsc::channel();
        let (mut controller, events) = PlayerController::with_engine(
            MusicService::new(None),
            MockEngine::default(),
            player_events,
        );
        controller.queue = PlaybackQueue::new(vec![7]);
        controller.queue.start();
        controller.current_trial = true;

        player_events_tx
            .send(PlayerEvent::Failed {
                message: "boom".to_string(),
            })
            .unwrap();
        controller.poll_events().await.unwrap();

        assert!(!controller.current_trial);
        assert_eq!(trial_events(&events), vec![false]);
    }

    #[tokio::test]
    async fn url_failure_enters_failed_and_clears_lyrics() {
        let (mut controller, events) = test_controller();
        controller.load_generation = 1;
        controller.state = PlaybackState::Loading;
        controller.url_ready = false;

        controller
            .load_tx
            .send(LoadProgress::Url {
                generation: 1,
                result: Err(ServiceError::Request("boom".to_string())),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert!(!controller.url_ready);
        assert!(!controller.current_trial);
        assert!(matches!(controller.state(), PlaybackState::Failed(_)));
        assert!(matches!(
            lyric_states(&events).as_slice(),
            [LyricState::Empty]
        ));
    }

    fn failure_kinds(events: &Receiver<PlayerControllerEvent>) -> Vec<PlaybackFailureKind> {
        let mut kinds = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let PlayerControllerEvent::Failed { kind, .. } = event {
                kinds.push(kind);
            }
        }
        kinds
    }

    #[test]
    fn service_errors_map_to_failure_kinds() {
        assert_eq!(
            playback_failure_kind(&ServiceError::AuthRequired("login".to_string())),
            PlaybackFailureKind::AuthRequired
        );
        assert_eq!(
            playback_failure_kind(&ServiceError::RateLimited("slow down".to_string())),
            PlaybackFailureKind::RateLimited
        );
        assert_eq!(
            playback_failure_kind(&ServiceError::Request("offline".to_string())),
            PlaybackFailureKind::Network
        );
        assert_eq!(
            playback_failure_kind(&ServiceError::Redirect {
                code: 302,
                message: "moved".to_string(),
            }),
            PlaybackFailureKind::Network
        );
        assert_eq!(
            playback_failure_kind(&ServiceError::Api {
                code: 404,
                message: "no url".to_string(),
            }),
            PlaybackFailureKind::Unavailable
        );
        assert_eq!(
            playback_failure_kind(&ServiceError::Api {
                code: 500,
                message: "oops".to_string(),
            }),
            PlaybackFailureKind::Other
        );
        assert_eq!(
            playback_failure_kind(&ServiceError::MalformedResponse("bad".to_string())),
            PlaybackFailureKind::Other
        );
    }

    #[tokio::test]
    async fn url_failure_reports_unavailable_for_server_404() {
        let (mut controller, events) = test_controller();
        controller.load_generation = 1;
        controller.state = PlaybackState::Loading;

        controller
            .load_tx
            .send(LoadProgress::Url {
                generation: 1,
                result: Err(ServiceError::Api {
                    code: 404,
                    message: "该歌曲暂无可用播放地址".to_string(),
                }),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert_eq!(
            failure_kinds(&events),
            vec![PlaybackFailureKind::Unavailable]
        );
    }

    #[tokio::test]
    async fn engine_failure_reports_player_kind() {
        let (player_events_tx, player_events) = mpsc::channel();
        let (mut controller, events) = PlayerController::with_engine(
            MusicService::new(None),
            MockEngine::default(),
            player_events,
        );
        controller.queue = PlaybackQueue::new(vec![7]);
        controller.queue.start();

        player_events_tx
            .send(PlayerEvent::Failed {
                message: "boom".to_string(),
            })
            .unwrap();
        controller.poll_events().await.unwrap();

        assert_eq!(failure_kinds(&events), vec![PlaybackFailureKind::Player]);
    }

    #[tokio::test]
    async fn detail_failure_keeps_track_and_playback_state() {
        let (mut controller, events) = test_controller();
        controller.load_generation = 1;
        controller.state = PlaybackState::Playing;
        let existing = TrackInfo::new(7, "上一首", "艺术家", Duration::from_secs(3), None);
        controller.current_track = Some(existing.clone());

        controller
            .load_tx
            .send(LoadProgress::Detail {
                generation: 1,
                result: Err(ServiceError::Request("detail down".to_string())),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert_eq!(controller.current_track(), Some(&existing));
        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn lyric_results_map_to_empty_failed_and_ready() {
        let (mut controller, events) = test_controller();
        controller.load_generation = 1;
        controller.lyric_generation = 1;

        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: 1,
                song_id: 7,
                result: Ok(Lyric::default()),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(matches!(
            lyric_states(&events).as_slice(),
            [LyricState::Empty]
        ));

        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: 1,
                song_id: 7,
                result: Err(ServiceError::Request("lyric down".to_string())),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(matches!(
            lyric_states(&events).as_slice(),
            [LyricState::Failed(_)]
        ));

        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: 1,
                song_id: 7,
                result: Ok(lyric_with_lines(&["第一行"])),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(matches!(
            lyric_states(&events).as_slice(),
            [LyricState::Ready(_)]
        ));
    }

    #[tokio::test]
    async fn reload_lyric_current_song_emits_loading_then_ready() {
        let (mut controller, events) = test_controller();
        controller.state = PlaybackState::Playing;

        controller
            .handle(PlayerControllerCommand::ReloadLyric {
                song_id: 7,
                force: true,
            })
            .await
            .unwrap();
        assert!(matches!(
            lyric_states(&events).as_slice(),
            [LyricState::Loading]
        ));

        let generation = controller.lyric_generation;
        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation,
                song_id: 7,
                result: Ok(lyric_with_lines(&["重拉歌词"])),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(matches!(
            lyric_states(&events).as_slice(),
            [LyricState::Ready(lyric)] if **lyric == lyric_with_lines(&["重拉歌词"])
        ));
    }

    #[tokio::test]
    async fn reload_lyric_ignores_other_songs() {
        let (mut controller, events) = test_controller();
        let generation = controller.lyric_generation;

        controller
            .handle(PlayerControllerCommand::ReloadLyric {
                song_id: 99,
                force: true,
            })
            .await
            .unwrap();

        assert!(drain_events(&events).is_empty());
        assert_eq!(controller.lyric_generation, generation);
    }

    #[tokio::test]
    async fn reload_lyric_drops_results_after_song_switch_or_second_reload() {
        let (mut controller, events, _player_events_tx) =
            controller_with_queue(vec![7, 8], RepeatMode::All);
        controller.state = PlaybackState::Playing;

        controller
            .handle(PlayerControllerCommand::ReloadLyric {
                song_id: 7,
                force: true,
            })
            .await
            .unwrap();
        let old_generation = controller.lyric_generation;
        let _ = lyric_states(&events);

        // 第二次重拉同一首歌：前一次的结果被代际过滤。
        controller
            .handle(PlayerControllerCommand::ReloadLyric {
                song_id: 7,
                force: true,
            })
            .await
            .unwrap();
        let latest_generation = controller.lyric_generation;
        assert_ne!(latest_generation, old_generation);
        let _ = lyric_states(&events);

        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: old_generation,
                song_id: 7,
                result: Ok(lyric_with_lines(&["旧结果"])),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(lyric_states(&events).is_empty());

        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: latest_generation,
                song_id: 7,
                result: Ok(lyric_with_lines(&["新结果"])),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(matches!(
            lyric_states(&events).as_slice(),
            [LyricState::Ready(lyric)] if lyric.lines()[0].text() == "新结果"
        ));

        // 切歌后旧歌曲的重拉结果同样丢弃。
        controller
            .handle(PlayerControllerCommand::ReloadLyric {
                song_id: 7,
                force: true,
            })
            .await
            .unwrap();
        let old_song_generation = controller.lyric_generation;
        let _ = lyric_states(&events);
        controller
            .handle(PlayerControllerCommand::Next)
            .await
            .unwrap();
        assert_eq!(controller.current_song(), Some(8));
        let _ = lyric_states(&events);

        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: old_song_generation,
                song_id: 7,
                result: Ok(lyric_with_lines(&["上一首"])),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(lyric_states(&events).is_empty());
    }

    #[tokio::test]
    async fn reload_lyric_failure_and_empty_are_terminal_states() {
        let (mut controller, events) = test_controller();

        controller
            .handle(PlayerControllerCommand::ReloadLyric {
                song_id: 7,
                force: true,
            })
            .await
            .unwrap();
        let _ = lyric_states(&events);
        let generation = controller.lyric_generation;
        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation,
                song_id: 7,
                result: Err(ServiceError::Request("lyric down".to_string())),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(matches!(
            lyric_states(&events).as_slice(),
            [LyricState::Failed(_)]
        ));

        controller
            .handle(PlayerControllerCommand::ReloadLyric {
                song_id: 7,
                force: true,
            })
            .await
            .unwrap();
        let _ = lyric_states(&events);
        let generation = controller.lyric_generation;
        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation,
                song_id: 7,
                result: Ok(Lyric::default()),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(matches!(
            lyric_states(&events).as_slice(),
            [LyricState::Empty]
        ));
    }

    #[tokio::test]
    async fn loading_pending_ignores_idle_and_paused_but_accepts_playing() {
        let (mut controller, events) = test_controller();
        controller.state = PlaybackState::Loading;
        controller.pending_state = Some(PlaybackState::Loading);

        controller.apply_bus_state(PlaybackState::Idle).unwrap();
        assert_eq!(controller.state(), &PlaybackState::Loading);
        assert_eq!(controller.pending_state, Some(PlaybackState::Loading));

        controller.apply_bus_state(PlaybackState::Paused).unwrap();
        assert_eq!(controller.state(), &PlaybackState::Loading);
        assert_eq!(controller.pending_state, Some(PlaybackState::Loading));

        controller.apply_bus_state(PlaybackState::Playing).unwrap();
        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert!(controller.pending_state.is_none());
        assert_eq!(state_events(&events), vec![PlaybackState::Playing]);
    }

    #[tokio::test]
    async fn resume_while_loading_without_url_is_a_noop() {
        let (mut controller, events) = test_controller();
        controller.state = PlaybackState::Loading;
        controller.url_ready = false;

        controller
            .handle(PlayerControllerCommand::Resume)
            .await
            .unwrap();
        assert!(commands(&controller).is_empty());
        assert_eq!(controller.state(), &PlaybackState::Loading);
        assert!(state_events(&events).is_empty());

        controller.url_ready = true;
        controller
            .handle(PlayerControllerCommand::Resume)
            .await
            .unwrap();
        assert_eq!(commands(&controller), vec![PlayerCommand::Play]);
        assert_eq!(controller.state(), &PlaybackState::Playing);
    }

    #[tokio::test]
    async fn resume_emits_a_fresh_position_anchor_even_when_position_is_unchanged() {
        let (mut controller, events, _player_events_tx) =
            controller_with_queue(vec![7], RepeatMode::All);
        controller.player.position = Some(Duration::from_secs(5));
        controller.state = PlaybackState::Playing;
        controller.last_position = Some(Duration::from_secs(5));
        let _ = drain_events(&events);

        controller
            .handle(PlayerControllerCommand::Pause)
            .await
            .unwrap();
        let _ = drain_events(&events);

        // 恢复时引擎位置仍与暂停点相同；去重不能吞掉新锚点，
        // 否则上层 UI 会用暂停前的时间戳继续外推。
        controller
            .handle(PlayerControllerCommand::Resume)
            .await
            .unwrap();
        let emitted = drain_events(&events);
        assert!(emitted.iter().any(|event| matches!(
            event,
            PlayerControllerEvent::PositionChanged { position }
                if *position == Duration::from_secs(5)
        )));
        assert_eq!(controller.state(), &PlaybackState::Playing);
    }
    fn drain_events(events: &Receiver<PlayerControllerEvent>) -> Vec<PlayerControllerEvent> {
        events.try_iter().collect()
    }

    fn failed_messages(events: &[PlayerControllerEvent]) -> Vec<&str> {
        events
            .iter()
            .filter_map(|event| match event {
                PlayerControllerEvent::Failed { message, .. } => Some(message.as_str()),
                _ => None,
            })
            .collect()
    }

    fn current_song_changes(events: &[PlayerControllerEvent]) -> Vec<Option<u64>> {
        events
            .iter()
            .filter_map(|event| match event {
                PlayerControllerEvent::CurrentSongChanged { song_id } => Some(*song_id),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn url_failure_auto_switches_and_drops_stale_results() {
        let (mut controller, events, player_events_tx) =
            controller_with_queue(vec![1, 2], RepeatMode::All);
        controller.state = PlaybackState::Loading;
        controller.load_generation = 1;
        let old_generation = controller.load_generation;

        controller
            .load_tx
            .send(LoadProgress::Url {
                generation: old_generation,
                result: Err(ServiceError::Api {
                    code: 404,
                    message: "no url".to_string(),
                }),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert_eq!(controller.current_song(), Some(2));
        assert_eq!(controller.state(), &PlaybackState::Loading);
        let emitted = drain_events(&events);
        let failure_at = emitted
            .iter()
            .position(|event| matches!(event, PlayerControllerEvent::Failed { .. }))
            .expect("failure event");
        let next_song_at = emitted
            .iter()
            .position(|event| {
                matches!(
                    event,
                    PlayerControllerEvent::CurrentSongChanged { song_id: Some(2) }
                )
            })
            .expect("next song event");
        assert!(failure_at < next_song_at, "{emitted:?}");
        assert_eq!(failed_messages(&emitted).len(), 1);

        let next_generation = controller.load_generation;
        assert_ne!(next_generation, old_generation);

        // 自动跳转后，旧歌曲的 URL / 详情 / 歌词结果都必须因代际不符被丢弃。
        let stale_song: SearchSong = serde_json::from_value(serde_json::json!({
            "id": 1,
            "name": "旧歌曲",
            "ar": [{"id": 1, "name": "旧歌手"}],
            "dt": 1000
        }))
        .unwrap();
        controller
            .load_tx
            .send(LoadProgress::Url {
                generation: old_generation,
                result: Ok(source("https://example.invalid/1.mp3", false)),
            })
            .unwrap();
        controller
            .load_tx
            .send(LoadProgress::Detail {
                generation: old_generation,
                result: Ok(Some(std::sync::Arc::new(stale_song))),
            })
            .unwrap();
        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: old_generation,
                song_id: 1,
                result: Ok(lyric_with_lines(&["旧歌词"])),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert_eq!(controller.current_song(), Some(2));
        assert!(controller.current_track().is_none());
        assert!(
            events.try_recv().is_err(),
            "stale results must not emit events"
        );
        assert!(commands(&controller).iter().all(|command| !matches!(
            command,
            PlayerCommand::Load { url } if url.contains("/1.mp3")
        )));

        controller
            .load_tx
            .send(LoadProgress::Url {
                generation: next_generation,
                result: Ok(source("https://example.invalid/2.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(commands(&controller).iter().any(|command| matches!(
            command,
            PlayerCommand::Load { url } if url == "https://example.invalid/2.mp3"
        )));

        player_events_tx
            .send(PlayerEvent::StateChanged {
                state: PlaybackState::Playing,
            })
            .unwrap();
        controller.poll_events().await.unwrap();
        assert_eq!(controller.state(), &PlaybackState::Playing);
    }

    #[tokio::test]
    async fn engine_failure_auto_switches_and_drops_rest_of_batch() {
        let (mut controller, events, player_events_tx) =
            controller_with_queue(vec![1, 2, 3], RepeatMode::All);
        controller.state = PlaybackState::Playing;

        player_events_tx
            .send(PlayerEvent::Failed {
                message: "boom".to_string(),
            })
            .unwrap();
        // 同一批里旧管线随后上报的 Failed 状态不能覆盖下一首的 Loading。
        player_events_tx
            .send(PlayerEvent::StateChanged {
                state: PlaybackState::Failed("boom".to_string()),
            })
            .unwrap();
        controller.poll_events().await.unwrap();

        assert_eq!(controller.current_song(), Some(2));
        assert_eq!(controller.state(), &PlaybackState::Loading);
        let emitted = drain_events(&events);
        assert_eq!(failed_messages(&emitted), vec!["boom"]);
        let failure_at = emitted
            .iter()
            .position(|event| matches!(event, PlayerControllerEvent::Failed { .. }))
            .unwrap();
        let next_song_at = emitted
            .iter()
            .position(|event| {
                matches!(
                    event,
                    PlayerControllerEvent::CurrentSongChanged { song_id: Some(2) }
                )
            })
            .unwrap();
        assert!(failure_at < next_song_at, "{emitted:?}");
        assert!(!emitted.iter().any(|event| matches!(
            event,
            PlayerControllerEvent::StateChanged {
                state: PlaybackState::Failed(_)
            }
        )));
    }

    #[tokio::test]
    async fn repeat_all_failure_chain_tries_each_song_once_and_stops() {
        let (mut controller, events, player_events_tx) =
            controller_with_queue(vec![1, 2, 3], RepeatMode::All);

        for (index, message) in ["first", "second", "third"].into_iter().enumerate() {
            player_events_tx
                .send(PlayerEvent::Failed {
                    message: message.to_string(),
                })
                .unwrap();
            controller.poll_events().await.unwrap();

            if index < 2 {
                assert_eq!(controller.current_song(), Some(index as u64 + 2));
                assert_eq!(controller.state(), &PlaybackState::Loading);
            } else {
                assert_eq!(controller.current_song(), Some(3));
                assert_eq!(
                    controller.state(),
                    &PlaybackState::Failed("third".to_string())
                );
            }
        }

        // 整轮失败后再次轮询也不能重新开始切歌。
        controller.poll_events().await.unwrap();
        assert_eq!(
            controller.state(),
            &PlaybackState::Failed("third".to_string())
        );

        let emitted = drain_events(&events);
        assert_eq!(failed_messages(&emitted), vec!["first", "second", "third"]);
        assert_eq!(
            current_song_changes(&emitted),
            vec![Some(2), Some(3)],
            "{emitted:?}"
        );
        assert!(!commands(&controller)
            .iter()
            .any(|command| matches!(command, PlayerCommand::Load { .. })));
        assert_eq!(
            commands(&controller)
                .iter()
                .filter(|command| matches!(command, PlayerCommand::Stop))
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn repeat_none_failure_chain_stops_at_last_song() {
        let (mut controller, events, player_events_tx) =
            controller_with_queue(vec![1, 2, 3], RepeatMode::None);
        controller.queue.start_at(2);

        player_events_tx
            .send(PlayerEvent::Failed {
                message: "two".to_string(),
            })
            .unwrap();
        controller.poll_events().await.unwrap();
        assert_eq!(controller.current_song(), Some(3));
        assert_eq!(controller.state(), &PlaybackState::Loading);

        player_events_tx
            .send(PlayerEvent::Failed {
                message: "three".to_string(),
            })
            .unwrap();
        controller.poll_events().await.unwrap();
        assert_eq!(controller.current_song(), Some(3));
        assert_eq!(
            controller.state(),
            &PlaybackState::Failed("three".to_string())
        );

        let emitted = drain_events(&events);
        assert_eq!(failed_messages(&emitted), vec!["two", "three"]);
        assert_eq!(current_song_changes(&emitted), vec![Some(3)]);
    }

    #[tokio::test]
    async fn repeat_one_failure_chain_moves_on_instead_of_retrying() {
        let (mut controller, events, player_events_tx) =
            controller_with_queue(vec![1, 2], RepeatMode::One);

        player_events_tx
            .send(PlayerEvent::Failed {
                message: "one".to_string(),
            })
            .unwrap();
        controller.poll_events().await.unwrap();
        assert_eq!(controller.current_song(), Some(2));
        assert_eq!(controller.state(), &PlaybackState::Loading);

        player_events_tx
            .send(PlayerEvent::Failed {
                message: "two".to_string(),
            })
            .unwrap();
        controller.poll_events().await.unwrap();
        assert_eq!(controller.current_song(), Some(2));
        assert_eq!(
            controller.state(),
            &PlaybackState::Failed("two".to_string())
        );

        let emitted = drain_events(&events);
        assert_eq!(failed_messages(&emitted), vec!["one", "two"]);
        assert_eq!(current_song_changes(&emitted), vec![Some(2)]);
    }

    #[tokio::test]
    async fn single_song_failure_stops_under_every_repeat_mode() {
        for repeat in [RepeatMode::None, RepeatMode::All, RepeatMode::One] {
            let (mut controller, events, player_events_tx) = controller_with_queue(vec![7], repeat);

            player_events_tx
                .send(PlayerEvent::Failed {
                    message: "boom".to_string(),
                })
                .unwrap();
            controller.poll_events().await.unwrap();

            assert_eq!(controller.current_song(), Some(7));
            assert_eq!(
                controller.state(),
                &PlaybackState::Failed("boom".to_string())
            );
            let emitted = drain_events(&events);
            assert_eq!(failed_messages(&emitted), vec!["boom"]);
            assert!(current_song_changes(&emitted).is_empty());
            assert!(commands(&controller).is_empty());
        }
    }

    #[tokio::test]
    async fn manual_playback_commands_clear_failure_chain() {
        let commands_to_try = vec![
            PlayerControllerCommand::Next,
            PlayerControllerCommand::Previous,
            PlayerControllerCommand::PlaySong { song_id: 2 },
            PlayerControllerCommand::PlayQueue {
                song_ids: vec![1, 2],
            },
            PlayerControllerCommand::JumpTo {
                song_id: 2,
                start_source: None,
                start_track: None,
            },
            PlayerControllerCommand::Stop,
        ];

        for command in commands_to_try {
            let (mut controller, _events, player_events_tx) =
                controller_with_queue(vec![1, 2], RepeatMode::All);
            player_events_tx
                .send(PlayerEvent::Failed {
                    message: "boom".to_string(),
                })
                .unwrap();
            controller.poll_events().await.unwrap();
            assert_eq!(controller.failed_songs.len(), 1);

            controller.handle(command).await.unwrap();
            assert!(
                controller.failed_songs.is_empty(),
                "explicit playback command must clear the failure chain"
            );
        }
    }

    #[tokio::test]
    async fn playing_clears_failure_chain_for_the_next_round() {
        let (mut controller, _events, player_events_tx) =
            controller_with_queue(vec![1, 2], RepeatMode::All);

        player_events_tx
            .send(PlayerEvent::Failed {
                message: "first".to_string(),
            })
            .unwrap();
        controller.poll_events().await.unwrap();
        assert_eq!(controller.current_song(), Some(2));
        assert!(controller.failed_songs.contains(&1));

        player_events_tx
            .send(PlayerEvent::StateChanged {
                state: PlaybackState::Playing,
            })
            .unwrap();
        controller.poll_events().await.unwrap();
        assert_eq!(controller.state(), &PlaybackState::Playing);
        assert!(controller.failed_songs.is_empty());

        // 下一首再次失败时属于新的一轮，之前失败过的歌曲可以重新尝试。
        player_events_tx
            .send(PlayerEvent::Failed {
                message: "second".to_string(),
            })
            .unwrap();
        controller.poll_events().await.unwrap();
        assert_eq!(controller.current_song(), Some(1));
        assert_eq!(controller.state(), &PlaybackState::Loading);
        assert!(controller.failed_songs.contains(&2));
        assert!(!controller.failed_songs.contains(&1));
    }

    #[tokio::test]
    async fn detail_and_lyric_failures_do_not_switch_songs() {
        let (mut controller, events, _player_events_tx) =
            controller_with_queue(vec![1, 2], RepeatMode::All);
        controller.state = PlaybackState::Loading;
        controller.load_generation = 5;
        controller.lyric_generation = 5;

        controller
            .load_tx
            .send(LoadProgress::Detail {
                generation: 5,
                result: Err(ServiceError::Request("detail down".to_string())),
            })
            .unwrap();
        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: 5,
                song_id: 1,
                result: Err(ServiceError::Request("lyric down".to_string())),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert_eq!(controller.current_song(), Some(1));
        assert_eq!(controller.state(), &PlaybackState::Loading);
        assert!(controller.failed_songs.is_empty());
        let emitted = drain_events(&events);
        assert!(failed_messages(&emitted).is_empty());
        assert!(current_song_changes(&emitted).is_empty());
        assert!(commands(&controller).is_empty());
    }

    #[tokio::test]
    async fn synchronous_start_source_failure_auto_switches_once() {
        let engine = MockEngine {
            fail_load: true,
            ..MockEngine::default()
        };
        let (mut controller, events, _player_events_tx) =
            controller_with_engine_and_queue(engine, vec![1, 2], RepeatMode::All);

        controller
            .handle(PlayerControllerCommand::PlayQueueAt {
                song_ids: vec![1, 2],
                start_song_id: 1,
                start_source: Some(source("https://example.invalid/1.mp3", false)),
                start_track: None,
                shuffle: false,
                repeat: None,
            })
            .await
            .unwrap();

        assert_eq!(controller.current_song(), Some(2));
        assert_eq!(controller.state(), &PlaybackState::Loading);
        let emitted = drain_events(&events);
        let failures: Vec<_> = emitted
            .iter()
            .filter_map(|event| match event {
                PlayerControllerEvent::Failed { kind, .. } => Some(*kind),
                _ => None,
            })
            .collect();
        assert_eq!(failures, vec![PlaybackFailureKind::Player]);
        let failure_at = emitted
            .iter()
            .position(|event| matches!(event, PlayerControllerEvent::Failed { .. }))
            .unwrap();
        let next_song_at = emitted
            .iter()
            .position(|event| {
                matches!(
                    event,
                    PlayerControllerEvent::CurrentSongChanged { song_id: Some(2) }
                )
            })
            .unwrap();
        assert!(failure_at < next_song_at, "{emitted:?}");

        let recorded = commands(&controller);
        assert_eq!(
            recorded
                .iter()
                .filter(|command| matches!(command, PlayerCommand::Stop))
                .count(),
            2
        );
        assert_eq!(
            recorded
                .iter()
                .filter(|command| matches!(command, PlayerCommand::Load { .. }))
                .count(),
            1
        );
        // 失败歌曲的详情 / 歌词任务不应启动；新歌仍有 URL、详情、歌词三个任务。
        assert_eq!(controller.load_tasks.len(), 3);
    }

    #[tokio::test]
    async fn resolved_url_load_failure_auto_switches_once_and_drops_stale_results() {
        let engine = MockEngine {
            fail_load: true,
            ..MockEngine::default()
        };
        let (mut controller, events, _player_events_tx) =
            controller_with_engine_and_queue(engine, vec![1, 2], RepeatMode::All);
        controller.state = PlaybackState::Loading;
        controller.load_generation = 4;

        controller
            .load_tx
            .send(LoadProgress::Url {
                generation: 4,
                result: Ok(source("https://example.invalid/1.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert_eq!(controller.current_song(), Some(2));
        assert_eq!(controller.state(), &PlaybackState::Loading);
        assert_ne!(controller.load_generation, 4);
        let emitted = drain_events(&events);
        assert_eq!(
            failed_messages(&emitted).len(),
            1,
            "synchronous Load failure must report exactly once"
        );
        assert!(emitted.iter().any(|event| matches!(
            event,
            PlayerControllerEvent::Failed {
                kind: PlaybackFailureKind::Player,
                ..
            }
        )));

        controller
            .load_tx
            .send(LoadProgress::Url {
                generation: 4,
                result: Ok(source("https://example.invalid/old.mp3", false)),
            })
            .unwrap();
        controller
            .load_tx
            .send(LoadProgress::Detail {
                generation: 4,
                result: Ok(None),
            })
            .unwrap();
        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: 4,
                song_id: 1,
                result: Ok(lyric_with_lines(&["旧歌词"])),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert_eq!(controller.current_song(), Some(2));
        assert!(events.try_recv().is_err());
        assert!(commands(&controller).iter().all(|command| !matches!(
            command,
            PlayerCommand::Load { url } if url.ends_with("/old.mp3")
        )));
    }

    #[tokio::test]
    async fn terminal_failure_discards_late_detail_and_lyric_results() {
        let (mut controller, events, _player_events_tx) =
            controller_with_queue(vec![7], RepeatMode::All);
        controller.state = PlaybackState::Loading;
        controller.load_generation = 3;

        controller
            .load_tx
            .send(LoadProgress::Url {
                generation: 3,
                result: Err(ServiceError::Request("offline".to_string())),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert_eq!(
            controller.state(),
            &PlaybackState::Failed("网络请求失败：offline".to_string())
        );
        assert_ne!(controller.load_generation, 3);
        let _ = drain_events(&events);

        // 停止在 Failed 后，失败歌曲仍在途的详情 / 歌词结果必须被代际过滤掉。
        controller
            .load_tx
            .send(LoadProgress::Detail {
                generation: 3,
                result: Ok(Some(std::sync::Arc::new(
                    serde_json::from_value(serde_json::json!({
                        "id": 7,
                        "name": "失败歌曲",
                        "ar": [{"id": 1, "name": "歌手"}],
                        "dt": 1000
                    }))
                    .unwrap(),
                ))),
            })
            .unwrap();
        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: 3,
                song_id: 7,
                result: Ok(lyric_with_lines(&["旧歌词"])),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert!(drain_events(&events).is_empty());
        assert!(controller.current_track().is_none());
    }

    #[tokio::test]
    async fn restore_queue_restores_song_identity_without_requesting_lyrics() {
        let service = MusicService::new(None);
        let observer = service.clone();
        let (player_events_tx, player_events) = mpsc::channel();
        let (mut controller, events) =
            PlayerController::with_engine(service, MockEngine::default(), player_events);
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![1, 2],
                play_order: vec![1, 2],
                current_song: Some(2),
                repeat: RepeatMode::All,
                shuffle: false,
            },
            Duration::from_secs(10),
            Duration::from_secs(200),
            false,
        );
        for _ in 0..100 {
            if observer
                .request_log_snapshot()
                .iter()
                .any(|(kind, id)| *kind == "detail" && *id == 2)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let log = observer.request_log_snapshot();
        assert!(log.contains(&("detail", 2)), "{log:?}");
        assert!(
            !log.iter()
                .any(|(kind, _)| *kind == "lyric" || *kind == "url"),
            "恢复队列不得主动请求歌词或 URL：{log:?}"
        );
        assert!(lyric_states(&events).is_empty());
        assert_eq!(controller.load_tasks.len(), 1);
        let _ = player_events_tx;
    }

    #[tokio::test]
    async fn playback_and_queue_changes_do_not_request_next_song() {
        let service = MusicService::new(None);
        let observer = service.clone();
        let (player_events_tx, player_events) = mpsc::channel();
        let (mut controller, _events) =
            PlayerController::with_engine(service, MockEngine::default(), player_events);
        controller.queue = PlaybackQueue::new(vec![10, 20, 30]);
        controller.queue.start();
        controller.begin_load(None, None).unwrap();

        for _ in 0..100 {
            if observer.request_log_snapshot().len() >= 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let log = observer.request_log_snapshot();
        assert_eq!(log.len(), 3, "{log:?}");
        assert!(log.iter().all(|(_, id)| *id == 10), "{log:?}");
        assert_eq!(controller.load_tasks.len(), 3);

        observer.clear_request_log();
        player_events_tx
            .send(PlayerEvent::StateChanged {
                state: PlaybackState::Playing,
            })
            .unwrap();
        controller.poll_events().await.unwrap();
        controller
            .handle(PlayerControllerCommand::Enqueue { song_ids: vec![40] })
            .await
            .unwrap();
        controller
            .handle(PlayerControllerCommand::ReorderQueue {
                song_ids: vec![10, 30, 20, 40],
            })
            .await
            .unwrap();
        controller
            .handle(PlayerControllerCommand::MoveQueueTrack {
                song_id: 30,
                direction: QueueMoveDirection::Up,
                expected_current_song: Some(10),
            })
            .await
            .unwrap();
        controller
            .handle(PlayerControllerCommand::SetRepeat {
                mode: RepeatMode::One,
            })
            .await
            .unwrap();
        controller
            .handle(PlayerControllerCommand::Shuffle {
                order: vec![20, 10, 30, 40],
            })
            .await
            .unwrap();
        controller
            .handle(PlayerControllerCommand::SetShuffle { enabled: false })
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;

        assert!(
            observer.request_log_snapshot().is_empty(),
            "进入播放与队列变化不得请求下一首：{:?}",
            observer.request_log_snapshot()
        );
        assert_eq!(controller.load_tasks.len(), 3);
    }

    #[tokio::test]
    async fn restored_loaded_lyrics_are_reused_without_loading_or_lyric_request() {
        for command in [
            PlayerControllerCommand::TogglePlayPause,
            PlayerControllerCommand::Resume,
        ] {
            let service = MusicService::new(None);
            let observer = service.clone();
            let (player_events_tx, player_events) = mpsc::channel();
            let (mut controller, events) =
                PlayerController::with_engine(service, MockEngine::default(), player_events);
            controller.restore_queue(
                QueueSnapshot {
                    song_ids: vec![1, 2],
                    play_order: vec![1, 2],
                    current_song: Some(2),
                    repeat: RepeatMode::All,
                    shuffle: false,
                },
                Duration::from_secs(42),
                Duration::from_secs(215),
                true,
            );
            let track = TrackInfo::new(2, "恢复歌曲", "歌手", Duration::from_secs(215), None);
            controller.remember_detail(track);
            let _ = player_events_tx;

            // 模拟启动桌面歌词恢复：先加载歌词并到达 Ready 终态。
            controller
                .handle(PlayerControllerCommand::ReloadLyric {
                    song_id: 2,
                    force: false,
                })
                .await
                .unwrap();
            for _ in 0..200 {
                let log = observer.request_log_snapshot();
                if log.contains(&("lyric", 2)) && log.contains(&("detail", 2)) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            // 取消仍在途的真实请求，改为注入确定结果，避免测试依赖网络。
            controller.abort_load_tasks();
            controller
                .load_tx
                .send(LoadProgress::Lyric {
                    generation: controller.lyric_generation,
                    song_id: 2,
                    result: Ok(lyric_with_lines(&["恢复歌词"])),
                })
                .unwrap();
            controller.poll_load().unwrap();
            let startup_events = drain_events(&events);
            assert!(startup_events.iter().any(|event| matches!(
                event,
                PlayerControllerEvent::LyricChanged {
                    state: LyricState::Ready(_)
                }
            )));
            observer.clear_request_log();

            // 预取结果尚在通道中、未轮询：点击播放时必须先吸收，不能被代际推进丢弃。
            controller
                .load_tx
                .send(LoadProgress::Prefetch {
                    generation: controller.prefetch_generation,
                    song_id: 2,
                    result: Ok(source("https://example.test/restored.mp3", false)),
                })
                .unwrap();

            controller.handle(command.clone()).await.unwrap();

            let emitted = drain_events(&events);
            assert!(
                emitted.iter().any(|event| matches!(
                    event,
                    PlayerControllerEvent::StateChanged {
                        state: PlaybackState::Loading
                    }
                )),
                "{command:?}: {emitted:?}"
            );
            assert!(
                !emitted.iter().any(|event| matches!(
                    event,
                    PlayerControllerEvent::LyricChanged {
                        state: LyricState::Loading
                    }
                )),
                "{command:?} 不应重新广播歌词 Loading：{emitted:?}"
            );
            assert!(
                !emitted
                    .iter()
                    .any(|event| matches!(event, PlayerControllerEvent::LyricChanged { .. })),
                "{command:?} 应保留已有歌词：{emitted:?}"
            );
            assert!(
                commands(&controller).contains(&PlayerCommand::Load {
                    url: "https://example.test/restored.mp3".to_string(),
                }),
                "{command:?} 应直接消费预取地址：{:?}",
                commands(&controller)
            );

            tokio::time::sleep(Duration::from_millis(20)).await;
            let log = observer.request_log_snapshot();
            assert!(
                log.is_empty(),
                "{command:?} 不应重新请求歌词或 URL：{log:?}"
            );
        }
    }

    #[tokio::test]
    async fn first_play_consumes_prefetched_url_without_requesting_url_again() {
        let service = MusicService::new(None);
        let observer = service.clone();
        let (player_events_tx, player_events) = mpsc::channel();
        let (mut controller, events) =
            PlayerController::with_engine(service, MockEngine::default(), player_events);
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![7],
                play_order: vec![7],
                current_song: Some(7),
                repeat: RepeatMode::All,
                shuffle: false,
            },
            Duration::from_secs(10),
            Duration::from_secs(200),
            false,
        );
        let track = TrackInfo::new(7, "预取歌曲", "歌手", Duration::from_secs(200), None);
        controller.remember_detail(track);
        let _ = player_events_tx;

        controller.prefetch_current_url();
        for _ in 0..200 {
            let log = observer.request_log_snapshot();
            if log.contains(&("url", 7)) && log.contains(&("detail", 7)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert!(observer.request_log_snapshot().contains(&("url", 7)));
        // 取消真实预取请求，改为注入确定结果。
        controller.abort_load_tasks();
        observer.clear_request_log();
        let _ = drain_events(&events);

        // 预取结果已到达但尚未 poll_load：首次播放应在推进代际前吸收它。
        controller
            .load_tx
            .send(LoadProgress::Prefetch {
                generation: controller.prefetch_generation,
                song_id: 7,
                result: Ok(source("https://example.test/prefetched.mp3", true)),
            })
            .unwrap();

        controller
            .handle(PlayerControllerCommand::TogglePlayPause)
            .await
            .unwrap();

        assert!(controller.current_trial);
        assert!(commands(&controller).contains(&PlayerCommand::Load {
            url: "https://example.test/prefetched.mp3".to_string(),
        }));
        let emitted = drain_events(&events);
        assert!(emitted.iter().any(|event| matches!(
            event,
            PlayerControllerEvent::TrialChanged { is_trial: true }
        )));

        tokio::time::sleep(Duration::from_millis(20)).await;
        let log = observer.request_log_snapshot();
        assert!(
            !log.iter()
                .any(|(kind, _)| *kind == "url" || *kind == "detail"),
            "首次播放不应再请求 URL / 详情：{log:?}"
        );
    }

    #[tokio::test]
    async fn prefetch_failure_is_silent_and_first_play_falls_back_to_url_request() {
        let service = MusicService::new(None);
        let observer = service.clone();
        let (player_events_tx, player_events) = mpsc::channel();
        let (mut controller, events) =
            PlayerController::with_engine(service, MockEngine::default(), player_events);
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![7],
                play_order: vec![7],
                current_song: Some(7),
                repeat: RepeatMode::All,
                shuffle: false,
            },
            Duration::from_secs(10),
            Duration::from_secs(200),
            false,
        );
        let track = TrackInfo::new(7, "失败回退", "歌手", Duration::from_secs(200), None);
        controller.remember_detail(track);
        let _ = player_events_tx;

        controller.prefetch_current_url();
        for _ in 0..200 {
            let log = observer.request_log_snapshot();
            if log.contains(&("url", 7)) && log.contains(&("detail", 7)) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert!(observer.request_log_snapshot().contains(&("url", 7)));
        controller.abort_load_tasks();
        observer.clear_request_log();
        let _ = drain_events(&events);

        controller
            .load_tx
            .send(LoadProgress::Prefetch {
                generation: controller.prefetch_generation,
                song_id: 7,
                result: Err(ServiceError::Request("offline".to_string())),
            })
            .unwrap();
        controller.poll_load().unwrap();

        assert_eq!(controller.state(), &PlaybackState::Idle);
        assert!(drain_events(&events).is_empty(), "预取失败必须静默");
        assert!(controller.prefetched_url.is_none());
        assert!(commands(&controller).is_empty());

        controller
            .handle(PlayerControllerCommand::TogglePlayPause)
            .await
            .unwrap();
        let mut saw_url_request = false;
        for _ in 0..200 {
            if observer.request_log_snapshot().contains(&("url", 7)) {
                saw_url_request = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert!(saw_url_request, "预取失败后必须回退到正常 URL 请求");
        assert!(
            !commands(&controller)
                .iter()
                .any(|command| matches!(command, PlayerCommand::Load { .. })),
            "URL 尚未返回时不应发出 Load"
        );
    }

    #[tokio::test]
    async fn prefetch_results_are_dropped_after_song_switch_stop_and_restore() {
        let (mut controller, events, _player_events_tx) =
            controller_with_queue(vec![2, 3], RepeatMode::All);
        let snapshot = |current_song| QueueSnapshot {
            song_ids: vec![2, 3],
            play_order: vec![2, 3],
            current_song: Some(current_song),
            repeat: RepeatMode::All,
            shuffle: false,
        };
        controller.restore_queue(
            snapshot(2),
            Duration::from_secs(10),
            Duration::from_secs(100),
            false,
        );
        controller.abort_load_tasks();
        let stale_generation = controller.prefetch_generation;

        // 代际匹配但不是当前歌曲的预取结果直接丢弃。
        controller
            .load_tx
            .send(LoadProgress::Prefetch {
                generation: stale_generation,
                song_id: 99,
                result: Ok(source("https://example.test/other.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(controller.prefetched_url.is_none());

        controller
            .load_tx
            .send(LoadProgress::Prefetch {
                generation: stale_generation,
                song_id: 2,
                result: Ok(source("https://example.test/song-2.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(controller.prefetched_url.is_some());
        let _ = drain_events(&events);

        // 切歌后旧歌曲预取结果不能用于新歌。
        controller
            .handle(PlayerControllerCommand::Next)
            .await
            .unwrap();
        assert_eq!(controller.current_song(), Some(3));
        assert!(controller.prefetched_url.is_none());
        assert!(!commands(&controller).iter().any(|command| matches!(
            command,
            PlayerCommand::Load { url } if url.contains("song-2")
        )));
        controller.abort_load_tasks();

        // 切歌推进代际后，旧代际结果即使歌曲字段匹配当前歌曲也必须丢弃。
        controller
            .load_tx
            .send(LoadProgress::Prefetch {
                generation: stale_generation,
                song_id: 3,
                result: Ok(source("https://example.test/stale-3.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(controller.prefetched_url.is_none());

        // 停止推进预取代际并清空缓存，旧结果不能复活。
        let before_stop = controller.prefetch_generation;
        controller
            .load_tx
            .send(LoadProgress::Prefetch {
                generation: before_stop,
                song_id: 3,
                result: Ok(source("https://example.test/song-3.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(controller.prefetched_url.is_some());
        controller
            .handle(PlayerControllerCommand::Stop)
            .await
            .unwrap();
        assert!(controller.prefetched_url.is_none());
        assert_ne!(controller.prefetch_generation, before_stop);
        controller
            .load_tx
            .send(LoadProgress::Prefetch {
                generation: before_stop,
                song_id: 3,
                result: Ok(source("https://example.test/stale-3-after-stop.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(controller.prefetched_url.is_none());

        // 重新恢复队列同样作废已有预取与旧代际结果。
        controller.restore_queue(
            snapshot(3),
            Duration::from_secs(5),
            Duration::from_secs(100),
            false,
        );
        controller.abort_load_tasks();
        let before_restore = controller.prefetch_generation;
        controller
            .load_tx
            .send(LoadProgress::Prefetch {
                generation: before_restore,
                song_id: 3,
                result: Ok(source("https://example.test/restored-3.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(controller.prefetched_url.is_some());
        controller.restore_queue(
            snapshot(3),
            Duration::from_secs(5),
            Duration::from_secs(100),
            false,
        );
        assert!(controller.prefetched_url.is_none());
        assert_ne!(controller.prefetch_generation, before_restore);
        controller
            .load_tx
            .send(LoadProgress::Prefetch {
                generation: before_restore,
                song_id: 3,
                result: Ok(source("https://example.test/stale-restored-3.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(controller.prefetched_url.is_none());
    }

    #[tokio::test]
    async fn explicit_start_source_overrides_prefetched_url() {
        let (mut controller, _events, _player_events_tx) =
            controller_with_queue(vec![7], RepeatMode::All);
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![7],
                play_order: vec![7],
                current_song: Some(7),
                repeat: RepeatMode::All,
                shuffle: false,
            },
            Duration::from_secs(10),
            Duration::from_secs(100),
            false,
        );
        controller
            .load_tx
            .send(LoadProgress::Prefetch {
                generation: controller.prefetch_generation,
                song_id: 7,
                result: Ok(source("https://example.test/prefetched.mp3", false)),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(controller.prefetched_url.is_some());

        controller
            .handle(PlayerControllerCommand::PlayQueueAt {
                song_ids: vec![7],
                start_song_id: 7,
                start_source: Some(source("https://example.test/explicit.mp3", true)),
                start_track: None,
                shuffle: false,
                repeat: None,
            })
            .await
            .unwrap();

        assert!(controller.prefetched_url.is_none());
        assert!(controller.current_trial);
        assert!(commands(&controller).contains(&PlayerCommand::Load {
            url: "https://example.test/explicit.mp3".to_string(),
        }));
        assert!(!commands(&controller).iter().any(|command| matches!(
            command,
            PlayerCommand::Load { url } if url.contains("prefetched")
        )));
    }

    #[tokio::test]
    async fn lyric_loading_restarts_after_switch_failure_stop_and_reload() {
        let (mut controller, events, _player_events_tx) =
            controller_with_queue(vec![1, 2], RepeatMode::All);
        controller.restore_queue(
            QueueSnapshot {
                song_ids: vec![1, 2],
                play_order: vec![1, 2],
                current_song: Some(1),
                repeat: RepeatMode::All,
                shuffle: false,
            },
            Duration::from_secs(10),
            Duration::from_secs(100),
            false,
        );
        let lyric_generation = controller.lyric_generation;
        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: lyric_generation,
                song_id: 1,
                result: Ok(lyric_with_lines(&["第一首"])),
            })
            .unwrap();
        controller.poll_load().unwrap();
        let _ = drain_events(&events);

        // 切到不同歌曲：即使上一首已加载，新歌仍重新进入 Loading。
        controller
            .handle(PlayerControllerCommand::Next)
            .await
            .unwrap();
        let switched = lyric_states(&events);
        assert!(
            matches!(switched.as_slice(), [LyricState::Loading]),
            "切歌应重新加载歌词：{switched:?}"
        );
        controller.abort_load_tasks();

        // 歌词失败后重试同一首歌：重新进入 Loading。
        let lyric_generation = controller.lyric_generation;
        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: lyric_generation,
                song_id: 2,
                result: Err(ServiceError::Request("lyric down".to_string())),
            })
            .unwrap();
        controller.poll_load().unwrap();
        assert!(controller.lyric_loaded_song.is_none());
        let _ = drain_events(&events);
        controller
            .handle(PlayerControllerCommand::PlayQueueAt {
                song_ids: vec![2],
                start_song_id: 2,
                start_source: Some(source("https://example.test/2.mp3", false)),
                start_track: None,
                shuffle: false,
                repeat: None,
            })
            .await
            .unwrap();
        let retried = lyric_states(&events);
        assert!(
            matches!(retried.as_slice(), [LyricState::Loading]),
            "歌词失败后重试应重新加载：{retried:?}"
        );
        controller.abort_load_tasks();

        // 歌词 Ready 后 Stop 清空，再次播放仍需重新进入 Loading。
        let lyric_generation = controller.lyric_generation;
        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: lyric_generation,
                song_id: 2,
                result: Ok(lyric_with_lines(&["第二首"])),
            })
            .unwrap();
        controller.poll_load().unwrap();
        let _ = drain_events(&events);
        controller
            .handle(PlayerControllerCommand::Stop)
            .await
            .unwrap();
        let _ = drain_events(&events);
        controller
            .handle(PlayerControllerCommand::PlayQueueAt {
                song_ids: vec![2],
                start_song_id: 2,
                start_source: Some(source("https://example.test/2-again.mp3", false)),
                start_track: None,
                shuffle: false,
                repeat: None,
            })
            .await
            .unwrap();
        let after_stop = lyric_states(&events);
        assert!(
            matches!(after_stop.as_slice(), [LyricState::Loading]),
            "Stop 后再播放应重新加载歌词：{after_stop:?}"
        );
        controller.abort_load_tasks();

        // 显式 ReloadLyric 始终广播 Loading。
        let lyric_generation = controller.lyric_generation;
        controller
            .load_tx
            .send(LoadProgress::Lyric {
                generation: lyric_generation,
                song_id: 2,
                result: Ok(lyric_with_lines(&["再次加载"])),
            })
            .unwrap();
        controller.poll_load().unwrap();
        let _ = drain_events(&events);
        controller
            .handle(PlayerControllerCommand::ReloadLyric {
                song_id: 2,
                force: true,
            })
            .await
            .unwrap();
        let reloaded = lyric_states(&events);
        assert!(
            matches!(reloaded.as_slice(), [LyricState::Loading]),
            "ReloadLyric 应广播 Loading：{reloaded:?}"
        );
    }
}
