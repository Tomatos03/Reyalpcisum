//! 播放控制器：把队列、歌曲 ID、播放 URL 与 GStreamer 播放器接起来。
//!
//! UI 只发送 `PlayerControllerCommand` 并消费 `PlayerControllerEvent`，不直接调用服务层或 GStreamer。

use std::fmt;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::library::model::Lyric;
use crate::library::queue::{PlaybackQueue, RepeatMode};
use crate::player::engine::GstreamerPlayer;
use crate::player::model::{PlaybackState, PlayerCommand, PlayerError, PlayerEvent, TrackInfo};
use crate::service::dto::{LyricRequest, SongDetailRequest, SongUrlRequest};
use crate::service::music::{MusicService, ServiceError};

/// UI 或服务层向播放控制器提出的意图。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayerControllerCommand {
    /// 用一组歌曲 ID 替换队列并开始播放第一首。
    PlayQueue {
        song_ids: Vec<u64>,
    },
    /// 替换队列并从指定歌曲开始播放，便于 UI 从搜索结果中部启动。
    /// `start_url` 是 UI 搜索时已解析的播放地址，传入后不再重复请求。
    PlayQueueAt {
        song_ids: Vec<u64>,
        start_song_id: u64,
        start_url: Option<String>,
    },
    /// 播放指定歌曲 ID。
    PlaySong {
        song_id: u64,
    },
    /// 把歌曲追加到当前队列末尾，不打断正在播放的曲目。
    Enqueue {
        song_ids: Vec<u64>,
    },
    /// 按新顺序替换队列；当前曲目继续播放，不重新加载地址。
    ReorderQueue {
        song_ids: Vec<u64>,
    },
    Next,
    Previous,
    Pause,
    Resume,
    /// 媒体键常用：根据当前状态在播放与暂停之间切换。
    TogglePlayPause,
    Stop,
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

/// 播放控制器向 UI 报告的变化。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayerControllerEvent {
    /// 播放状态变化。
    StateChanged { state: PlaybackState },
    /// 当前正在播放的歌曲 ID；没有歌曲时为 `None`。
    CurrentSongChanged { song_id: Option<u64> },
    /// 播放进度。
    PositionChanged { position: Duration },
    /// 当前歌曲总时长。
    DurationChanged { duration: Duration },
    /// 当前歌曲展示信息。
    TrackInfoChanged { track: Option<TrackInfo> },
    /// 当前歌曲歌词；切歌或没有歌词时为空。
    LyricChanged { lyric: Lyric },
    /// 音量百分比变化。
    VolumeChanged { volume: u32 },
    /// 循环模式变化。
    RepeatModeChanged { mode: RepeatMode },
    /// 随机模式变化。
    ShuffleChanged { enabled: bool },
    /// 队列已播放到末尾；是否继续由 `RepeatMode` 决定。
    EndOfQueue,
    /// 可显示的错误。
    Failed { message: String },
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

/// 播放控制器。持有队列、服务层、播放引擎与事件通道。
pub struct PlayerController {
    queue: PlaybackQueue,
    service: MusicService,
    player: GstreamerPlayer,
    player_events: Receiver<PlayerEvent>,
    events: Sender<PlayerControllerEvent>,
    state: PlaybackState,
    current_track: Option<TrackInfo>,
    volume: u32,
    last_position: Option<Duration>,
    last_duration: Option<Duration>,
}

impl PlayerController {
    /// 构造控制器并返回 UI 侧事件接收器。
    pub fn new(
        service: MusicService,
    ) -> Result<(Self, Receiver<PlayerControllerEvent>), ControllerError> {
        let (player, player_events) = GstreamerPlayer::new()?;
        let (events, receiver) = mpsc::channel();

        Ok((
            Self {
                queue: PlaybackQueue::new(Vec::new()),
                service,
                player,
                player_events,
                events,
                state: PlaybackState::Idle,
                current_track: None,
                volume: 100,
                last_position: None,
                last_duration: None,
            },
            receiver,
        ))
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

    pub fn volume(&self) -> u32 {
        self.volume
    }

    /// 当前播放位置，供 MPRIS 启动时发布快照。
    pub fn position(&self) -> Duration {
        self.player.position().unwrap_or_default()
    }

    pub fn is_shuffled(&self) -> bool {
        self.queue.is_shuffled()
    }

    /// 处理一个控制器命令。涉及播放地址解析时会异步等待网络结果。
    pub async fn handle(
        &mut self,
        command: PlayerControllerCommand,
    ) -> Result<(), ControllerError> {
        match command {
            PlayerControllerCommand::PlayQueue { song_ids } => {
                self.queue.replace_songs(song_ids);
                self.queue.start();
                self.load_current(None).await?;
            }
            PlayerControllerCommand::PlayQueueAt {
                song_ids,
                start_song_id,
                start_url,
            } => {
                self.queue.replace_songs(song_ids);
                self.queue.start_at(start_song_id);
                self.load_current(start_url).await?;
            }
            PlayerControllerCommand::PlaySong { song_id } => {
                self.queue.replace_songs(vec![song_id]);
                self.queue.start();
                self.load_current(None).await?;
            }
            PlayerControllerCommand::Enqueue { song_ids } => {
                self.queue.append(&song_ids);
            }
            PlayerControllerCommand::ReorderQueue { song_ids } => {
                let was_shuffled = self.queue.is_shuffled();
                // replace_songs 会保留 current_song，因此不需要重新加载当前曲目。
                self.queue.replace_songs(song_ids);
                if was_shuffled {
                    self.emit(PlayerControllerEvent::ShuffleChanged { enabled: false })?;
                }
            }
            PlayerControllerCommand::Next => {
                if self.queue.next().is_some() {
                    self.load_current(None).await?;
                } else {
                    self.emit(PlayerControllerEvent::EndOfQueue)?;
                    self.emit(PlayerControllerEvent::StateChanged {
                        state: PlaybackState::Ended,
                    })?;
                }
            }
            PlayerControllerCommand::Previous => {
                let played_long = self
                    .player
                    .position()
                    .is_some_and(|position| position >= Duration::from_secs(3));
                if played_long {
                    self.load_current(None).await?;
                } else if self.queue.previous().is_some() {
                    self.load_current(None).await?;
                } else {
                    self.emit(PlayerControllerEvent::EndOfQueue)?;
                }
            }
            PlayerControllerCommand::Pause => {
                self.player.handle(&PlayerCommand::Pause)?;
            }
            PlayerControllerCommand::Resume => {
                self.player.handle(&PlayerCommand::Play)?;
            }
            PlayerControllerCommand::TogglePlayPause => {
                if self.state.is_playing() {
                    self.player.handle(&PlayerCommand::Pause)?;
                } else {
                    self.player.handle(&PlayerCommand::Play)?;
                }
            }
            PlayerControllerCommand::Stop => {
                self.player.handle(&PlayerCommand::Stop)?;
                self.last_position = None;
                self.last_duration = None;
            }
            PlayerControllerCommand::Seek { position } => {
                self.player.handle(&PlayerCommand::Seek { position })?;
            }
            PlayerControllerCommand::SetVolume { volume } => {
                self.player.handle(&PlayerCommand::SetVolume { volume })?;
                self.volume = volume.clamp(0, 100);
                self.emit(PlayerControllerEvent::VolumeChanged {
                    volume: self.volume,
                })?;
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
            }
            PlayerControllerCommand::SetShuffle { enabled } => {
                if enabled {
                    let order = shuffled_order(self.queue.song_ids(), current_seed());
                    self.queue.enable_shuffle(order);
                } else {
                    self.queue.disable_shuffle();
                }
                self.emit(PlayerControllerEvent::ShuffleChanged { enabled })?;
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
                    self.emit_state(state)?;
                }
                PlayerEvent::Failed { message } => {
                    self.emit(PlayerControllerEvent::Failed {
                        message: message.clone(),
                    })?;
                    self.emit_state(PlaybackState::Failed(message))?;
                }
                PlayerEvent::EndOfStream => {
                    self.emit_state(PlaybackState::Ended)?;
                    if self.queue.next().is_some() {
                        self.load_current(None).await?;
                    } else {
                        self.emit(PlayerControllerEvent::EndOfQueue)?;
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

    fn emit_duration(&mut self, duration: Duration) -> Result<(), ControllerError> {
        if self.last_duration == Some(duration) {
            return Ok(());
        }
        self.last_duration = Some(duration);
        self.emit(PlayerControllerEvent::DurationChanged { duration })
    }

    async fn load_current(&mut self, url_override: Option<String>) -> Result<(), ControllerError> {
        self.last_position = None;
        self.last_duration = None;
        let Some(song_id) = self.queue.current() else {
            self.emit(PlayerControllerEvent::CurrentSongChanged { song_id: None })?;
            self.emit(PlayerControllerEvent::LyricChanged {
                lyric: Lyric::default(),
            })?;
            return Ok(());
        };
        self.load_song(song_id, url_override).await
    }

    async fn load_song(
        &mut self,
        song_id: u64,
        url_override: Option<String>,
    ) -> Result<(), ControllerError> {
        let url = match url_override {
            Some(url) => url,
            None => self.service.song_url(&SongUrlRequest::new(song_id)).await?,
        };
        let detail = self
            .service
            .song_detail(&SongDetailRequest::new(song_id))
            .await?;
        let lyric = self
            .service
            .lyric(&LyricRequest::new(song_id))
            .await
            .unwrap_or_default();
        self.player.handle(&PlayerCommand::Load { url })?;
        self.emit_state(PlaybackState::Loading)?;
        self.current_track = detail.map(|song| {
            let artist = song
                .artists
                .first()
                .map(|a| a.name.clone())
                .unwrap_or_default();
            TrackInfo::new(
                song.id,
                song.name,
                artist,
                Duration::from_millis(song.duration),
                song.album.and_then(|album| album.pic_url),
            )
        });
        self.emit(PlayerControllerEvent::TrackInfoChanged {
            track: self.current_track.clone(),
        })?;
        self.emit(PlayerControllerEvent::LyricChanged { lyric })?;
        self.emit(PlayerControllerEvent::CurrentSongChanged {
            song_id: Some(song_id),
        })
    }

    fn emit(&self, event: PlayerControllerEvent) -> Result<(), ControllerError> {
        self.events
            .send(event)
            .map_err(|error| ControllerError::Event(error.to_string()))
    }

    fn emit_state(&mut self, state: PlaybackState) -> Result<(), ControllerError> {
        self.state = state.clone();
        self.emit(PlayerControllerEvent::StateChanged { state })
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
