//! MPRIS 到 `PlayerController` 的双向桥。
//!
//! - D-Bus 方法调用 → `PlayerControllerCommand`
//! - `PlayerControllerEvent` / 控制器快照 → MPRIS 属性与 Metadata

use std::time::Duration;

use mpris_server::LocalServerRunTask;
use mpris_server::{
    zbus::Result as ZbusResult, LoopStatus, Metadata, PlaybackStatus, Player, Time, TrackId, Volume,
};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::library::queue::RepeatMode;
use crate::player::controller::{PlayerControllerCommand, PlayerControllerEvent};
use crate::player::model::{PlaybackState, TrackInfo};

/// MPRIS 桥接器。持有 D-Bus 上的 MPRIS Player 对象。
pub struct MprisBridge {
    player: Player,
}

impl MprisBridge {
    /// 创建 MPRIS Player，并返回控制器侧的命令接收器。
    ///
    /// `bus_name_suffix` 会成为 `org.mpris.MediaPlayer2.<suffix>` 的后缀。
    pub async fn new(
        identity: &str,
        bus_name_suffix: &str,
    ) -> ZbusResult<(Self, UnboundedReceiver<PlayerControllerCommand>)> {
        let player = Player::builder(bus_name_suffix)
            .identity(identity)
            .desktop_entry(identity)
            .can_play(true)
            .can_pause(true)
            .can_go_next(true)
            .can_go_previous(true)
            .can_seek(true)
            .build()
            .await?;

        let (sender, receiver) = mpsc::unbounded_channel();

        connect_play(&player, &sender);
        connect_pause(&player, &sender);
        connect_play_pause(&player, &sender);
        connect_next(&player, &sender);
        connect_previous(&player, &sender);
        connect_stop(&player, &sender);
        connect_seek(&player, &sender);
        connect_set_position(&player, &sender);
        connect_set_volume(&player, &sender);
        connect_set_loop_status(&player, &sender);
        connect_set_shuffle(&player, &sender);

        Ok((Self { player }, receiver))
    }

    /// 返回 D-Bus 服务运行任务；必须在当前 tokio local runtime 中 await。
    pub fn run(&self) -> LocalServerRunTask {
        self.player.run()
    }

    /// 把控制器事件同步到 MPRIS 属性。
    pub async fn apply_event(&self, event: &PlayerControllerEvent) -> ZbusResult<()> {
        match event {
            PlayerControllerEvent::StateChanged { state } => self.publish_state(state).await,
            PlayerControllerEvent::TrackInfoChanged { track } => {
                self.publish_metadata(track.as_ref()).await
            }
            PlayerControllerEvent::PositionChanged { position } => {
                self.publish_position(*position);
                Ok(())
            }
            PlayerControllerEvent::DurationChanged { duration } => {
                self.player.seeked(to_mpris_time(*duration)).await
            }
            PlayerControllerEvent::VolumeChanged { volume } => self.publish_volume(*volume).await,
            PlayerControllerEvent::RepeatModeChanged { mode } => {
                self.player.set_loop_status(to_loop_status(*mode)).await
            }
            PlayerControllerEvent::ShuffleChanged { enabled } => {
                self.player.set_shuffle(*enabled).await
            }
            PlayerControllerEvent::CurrentSongChanged { .. }
            | PlayerControllerEvent::TrialChanged { .. }
            | PlayerControllerEvent::LyricChanged { .. }
            | PlayerControllerEvent::RestoredProgressChanged { .. }
            | PlayerControllerEvent::QueueChanged { .. }
            | PlayerControllerEvent::EndOfQueue { .. }
            | PlayerControllerEvent::Failed { .. } => Ok(()),
        }
    }

    /// 一次性发布完整快照，供启动或重连后同步状态。
    pub async fn publish_snapshot(
        &self,
        state: &PlaybackState,
        track: Option<&TrackInfo>,
        position: Duration,
        volume: u32,
        repeat: RepeatMode,
        shuffle: bool,
    ) -> ZbusResult<()> {
        self.publish_state(state).await?;
        self.publish_metadata(track).await?;
        self.publish_position(position);
        self.publish_volume(volume).await?;
        self.player.set_loop_status(to_loop_status(repeat)).await?;
        self.player.set_shuffle(shuffle).await
    }

    async fn publish_state(&self, state: &PlaybackState) -> ZbusResult<()> {
        let status = match state {
            PlaybackState::Playing => PlaybackStatus::Playing,
            PlaybackState::Paused => PlaybackStatus::Paused,
            PlaybackState::Failed(_) => PlaybackStatus::Stopped,
            _ => PlaybackStatus::Stopped,
        };
        self.player.set_playback_status(status).await?;
        self.player
            .set_can_pause(state.is_playing() || state.is_paused())
            .await?;
        self.player.set_can_play(!state.is_playing()).await
    }

    async fn publish_metadata(&self, track: Option<&TrackInfo>) -> ZbusResult<()> {
        let Some(track) = track else {
            let metadata = Metadata::builder().trackid(TrackId::NO_TRACK).build();
            return self.player.set_metadata(metadata).await;
        };

        let path = format!("/org/reyalpcisum/Track/{}", track.id());
        let track_id = TrackId::try_from(path)?;
        let mut metadata = Metadata::builder()
            .trackid(track_id)
            .title(track.title())
            .artist([track.artist().to_string()])
            .length(to_mpris_time(track.duration()))
            .build();
        if let Some(url) = track.art_url() {
            metadata.set_art_url(Some(url));
        }
        self.player.set_metadata(metadata).await
    }

    fn publish_position(&self, position: Duration) {
        self.player.set_position(to_mpris_time(position));
    }

    async fn publish_volume(&self, volume: u32) -> ZbusResult<()> {
        self.player
            .set_volume(volume.clamp(0, 100) as Volume / 100.0)
            .await
    }
}

fn send(sender: &UnboundedSender<PlayerControllerCommand>, command: PlayerControllerCommand) {
    let _ = sender.send(command);
}

fn to_mpris_time(duration: Duration) -> Time {
    Time::from_micros(duration.as_micros() as i64)
}

fn to_loop_status(mode: RepeatMode) -> LoopStatus {
    match mode {
        RepeatMode::None => LoopStatus::None,
        RepeatMode::One => LoopStatus::Track,
        RepeatMode::All => LoopStatus::Playlist,
    }
}

fn from_loop_status(status: LoopStatus) -> RepeatMode {
    match status {
        LoopStatus::None => RepeatMode::None,
        LoopStatus::Track => RepeatMode::One,
        LoopStatus::Playlist => RepeatMode::All,
    }
}

fn from_volume(volume: Volume) -> u32 {
    (volume.clamp(0.0, 1.0) * 100.0).round() as u32
}

fn connect_play(player: &Player, sender: &UnboundedSender<PlayerControllerCommand>) {
    let sender = sender.clone();
    player.connect_play(move |_| send(&sender, PlayerControllerCommand::Resume));
}

fn connect_pause(player: &Player, sender: &UnboundedSender<PlayerControllerCommand>) {
    let sender = sender.clone();
    player.connect_pause(move |_| send(&sender, PlayerControllerCommand::Pause));
}

fn connect_play_pause(player: &Player, sender: &UnboundedSender<PlayerControllerCommand>) {
    let sender = sender.clone();
    player.connect_play_pause(move |_| send(&sender, PlayerControllerCommand::TogglePlayPause));
}

fn connect_next(player: &Player, sender: &UnboundedSender<PlayerControllerCommand>) {
    let sender = sender.clone();
    player.connect_next(move |_| send(&sender, PlayerControllerCommand::Next));
}

fn connect_previous(player: &Player, sender: &UnboundedSender<PlayerControllerCommand>) {
    let sender = sender.clone();
    player.connect_previous(move |_| send(&sender, PlayerControllerCommand::Previous));
}

fn connect_stop(player: &Player, sender: &UnboundedSender<PlayerControllerCommand>) {
    let sender = sender.clone();
    player.connect_stop(move |_| send(&sender, PlayerControllerCommand::Stop));
}

fn connect_seek(player: &Player, sender: &UnboundedSender<PlayerControllerCommand>) {
    let sender = sender.clone();
    player.connect_seek(move |_, offset| {
        let micros = offset.as_micros().max(0) as u64;
        send(
            &sender,
            PlayerControllerCommand::Seek {
                position: Duration::from_micros(micros),
            },
        );
    });
}

fn connect_set_position(player: &Player, sender: &UnboundedSender<PlayerControllerCommand>) {
    let sender = sender.clone();
    player.connect_set_position(move |_, _, position| {
        let micros = position.as_micros().max(0) as u64;
        send(
            &sender,
            PlayerControllerCommand::Seek {
                position: Duration::from_micros(micros),
            },
        );
    });
}

fn connect_set_volume(player: &Player, sender: &UnboundedSender<PlayerControllerCommand>) {
    let sender = sender.clone();
    player.connect_set_volume(move |_, volume| {
        send(
            &sender,
            PlayerControllerCommand::SetVolume {
                volume: from_volume(volume),
            },
        );
    });
}

fn connect_set_loop_status(player: &Player, sender: &UnboundedSender<PlayerControllerCommand>) {
    let sender = sender.clone();
    player.connect_set_loop_status(move |_, status| {
        send(
            &sender,
            PlayerControllerCommand::SetRepeat {
                mode: from_loop_status(status),
            },
        );
    });
}

fn connect_set_shuffle(player: &Player, sender: &UnboundedSender<PlayerControllerCommand>) {
    let sender = sender.clone();
    player.connect_set_shuffle(move |_, enabled| {
        send(&sender, PlayerControllerCommand::SetShuffle { enabled });
    });
}
