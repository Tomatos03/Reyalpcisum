//! 播放控制器：把队列、歌曲 ID、播放 URL 与 GStreamer 播放器接起来。
//!
//! UI 只发送 `PlayerControllerCommand` 并消费 `PlayerControllerEvent`，不直接调用服务层或 GStreamer。

use std::fmt;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use crate::library::queue::{PlaybackQueue, RepeatMode};
use crate::player::engine::GstreamerPlayer;
use crate::player::model::{PlaybackState, PlayerCommand, PlayerError, PlayerEvent};
use crate::service::dto::SongUrlRequest;
use crate::service::music::{MusicService, ServiceError};

/// UI 或服务层向播放控制器提出的意图。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayerControllerCommand {
    /// 用一组歌曲 ID 替换队列并开始播放第一首。
    PlayQueue {
        song_ids: Vec<u64>,
    },
    /// 播放指定歌曲 ID。
    PlaySong {
        song_id: u64,
    },
    Next,
    Previous,
    Pause,
    Resume,
    Stop,
    Seek {
        position: Duration,
    },
    SetVolume {
        volume: u32,
    },
    SetRepeat {
        mode: RepeatMode,
    },
    /// 由上层生成歌曲 ID 的洗牌顺序后注入。
    Shuffle {
        order: Vec<u64>,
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

    /// 处理一个控制器命令。涉及播放地址解析时会异步等待网络结果。
    pub async fn handle(
        &mut self,
        command: PlayerControllerCommand,
    ) -> Result<(), ControllerError> {
        match command {
            PlayerControllerCommand::PlayQueue { song_ids } => {
                self.queue.replace_songs(song_ids);
                self.queue.start();
                self.load_current().await?;
            }
            PlayerControllerCommand::PlaySong { song_id } => {
                self.queue.replace_songs(vec![song_id]);
                self.queue.start();
                self.load_current().await?;
            }
            PlayerControllerCommand::Next => {
                if self.queue.next().is_some() {
                    self.load_current().await?;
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
                    self.load_current().await?;
                } else if self.queue.previous().is_some() {
                    self.load_current().await?;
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
            }
            PlayerControllerCommand::SetRepeat { mode } => {
                self.queue.set_repeat(mode);
            }
            PlayerControllerCommand::Shuffle { order } => {
                self.queue.enable_shuffle(order);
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
                    self.emit(PlayerControllerEvent::StateChanged { state })?;
                }
                PlayerEvent::Failed { message } => {
                    self.emit(PlayerControllerEvent::Failed {
                        message: message.clone(),
                    })?;
                    self.emit(PlayerControllerEvent::StateChanged {
                        state: PlaybackState::Failed(message),
                    })?;
                }
                PlayerEvent::EndOfStream => {
                    self.emit(PlayerControllerEvent::StateChanged {
                        state: PlaybackState::Ended,
                    })?;
                    if self.queue.next().is_some() {
                        self.load_current().await?;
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

    async fn load_current(&mut self) -> Result<(), ControllerError> {
        self.last_position = None;
        self.last_duration = None;
        let Some(song_id) = self.queue.current() else {
            self.emit(PlayerControllerEvent::CurrentSongChanged { song_id: None })?;
            return Ok(());
        };
        self.load_song(song_id).await
    }

    async fn load_song(&mut self, song_id: u64) -> Result<(), ControllerError> {
        let url = self.service.song_url(&SongUrlRequest::new(song_id)).await?;
        self.player.handle(&PlayerCommand::Load { url })?;
        self.emit(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Loading,
        })?;
        self.emit(PlayerControllerEvent::CurrentSongChanged {
            song_id: Some(song_id),
        })
    }

    fn emit(&self, event: PlayerControllerEvent) -> Result<(), ControllerError> {
        self.events
            .send(event)
            .map_err(|error| ControllerError::Event(error.to_string()))
    }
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
