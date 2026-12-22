//! service 与 UI 子进程之间的命令与状态协议类型。
//!
//! 传输格式与 Unix socket 收发见 `crate::process::ipc`。

use std::sync::Arc;

use reyalpcisum_core::player::controller::{
    EndOfQueueReason, PlayerControllerCommand, PlayerControllerEvent,
};
use reyalpcisum_core::player::model::LyricState;
use reyalpcisum_core::service::dto::AudioQuality;
use serde::{Deserialize, Serialize};

use crate::state::{CollectionIdentity, ThemeChoice};
use crate::update::UpdateStatus;

/// UI 子进程发给 service 的命令。播放命令直接复用领域类型，避免两套协议漂移。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum UiCommand {
    /// 连接后的第一帧；版本不匹配由 service 关闭连接。
    VersionCheck {
        protocol_version: u32,
    },
    /// UI 已创建窗口，可用于托盘/第二实例的激活确认。
    Ready,
    /// UI 已处理对应 `seq` 的 Activate，window 已激活/聚焦。
    Activated {
        seq: u64,
    },
    /// UI 主动关闭到托盘；service 保留播放/托盘/OSD。
    Detach,
    /// 退出整个应用。
    Quit,
    Player(PlayerControllerCommand),
    /// 从封面卡启动合集播放；service 只在命令真正开始播放后记录合集身份。
    PlayCollection {
        collection: CollectionIdentity,
        command: PlayerControllerCommand,
    },
    SetOsdEnabled(bool),
    SetSystemDark(bool),
    SetLiked(bool),
    SetTrayTheme(ThemeChoice),
    SetLocale(String),
    SetAudioQuality(AudioQuality),
    /// MV 覆盖层开关：service 的播放循环据此拒绝启动音乐，避免叠音。
    SetMvActive(bool),
    /// UI 的桌面歌词外观已写入本地配置；service 以这份快照为准。
    SetLyricsConfig(LyricsConfigIpc),
    /// 同步心动模式续拉状态：`Some(playlist_id)` 为开启，`None` 为关闭/清理。
    SetHeartbeat {
        playlist_id: Option<u64>,
    },
    /// UI 登录/登出/刷新后写入了 cookie，service 需要重新加载会话。
    SyncSession,
    /// 设置页请求检查更新；网络请求只能由 service 发起。
    CheckUpdate,
}

/// 设置页可修改的桌面歌词外观字段；OSD 的位置/锁定等运行时状态仍归 service。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LyricsConfigIpc {
    pub theme: u8,
    pub opacity: u8,
    pub base: [u8; 4],
    pub active: [u8; 4],
    pub display_mode: u8,
    pub two_line_style: u8,
    pub font_size: u8,
    pub transparent_guide: bool,
    pub transparent_guide_color: u8,
}

/// 心动续拉失败类别；UI 据此复用现有本地化文案与鉴权分支。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum HeartbeatFailureKind {
    /// 返回为空，或过滤重复后没有新歌。
    Empty,
    /// 需要登录或登录已失效。
    AuthRequired,
    /// 接口返回 301。
    Api301,
    /// 其余请求错误。
    Other,
}

/// 播放状态投影；首帧为完整快照，后续帧只携带变化字段。
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct PlayerStateIpc {
    pub revision: u64,
    pub events: Vec<PlayerControllerEvent>,
    /// 当前封面卡合集身份；是否算“正在播放”仍由 UI 按播放状态判断。
    pub playing_collection: Option<CollectionIdentity>,
    /// 当前歌曲 ID。
    pub song_id: Option<u64>,
    /// `None` 表示与本连接上一帧相同；`Some` 为当前完整值。
    /// 事件重放完成后以该字段写入共享状态；首帧始终为 `Some`。
    pub lyric_state: Option<LyricState>,
    /// `None` 表示与本连接上一帧相同；`Some` 为当前完整队列顺序。
    /// 队列不再通过 `events` 里的 `QueueChanged` 传递；首帧始终为 `Some`。
    pub queue_ids: Option<Arc<Vec<u64>>>,
}

impl Default for PlayerStateIpc {
    fn default() -> Self {
        Self {
            revision: 0,
            events: Vec::new(),
            playing_collection: None,
            song_id: None,
            lyric_state: None,
            queue_ids: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ProgressIpc {
    pub position_ms: u64,
    pub duration_ms: u64,
}

/// service 发给 UI 的命令。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum ServiceCommand {
    /// 首连/重连的完整状态；之后只发送变化项。
    Snapshot {
        player: PlayerStateIpc,
        progress: ProgressIpc,
        volume: u32,
        osd_enabled: bool,
    },
    Player(PlayerStateIpc),
    Progress(ProgressIpc),
    Volume(u32),
    OsdEnabled(bool),
    /// 托盘/第二实例要求显示窗口；窗口不存在时 service 自己拉起 UI。
    Activate {
        token: Option<String>,
        open_settings: bool,
        /// 显示请求序号；UI 以 `UiCommand::Activated { seq }` 确认处理完毕。
        seq: u64,
    },
    /// 托盘「加入喜欢」：喜欢列表逻辑在 UI 进程，service 只转发动作。
    ToggleLike,
    /// 更新检查结果；`manual` 区分设置页点击与启动后台检查。
    UpdateStatus {
        manual: bool,
        status: UpdateStatus,
    },
    /// 心动续拉成功：同步追加后的完整队列 ID，供 UI 更新 `heartbeat.queue`。
    HeartbeatQueue {
        song_ids: Vec<u64>,
    },
    /// 心动续拉失败：service 已关闭续拉状态，UI 据此关闭心动模式并提示。
    HeartbeatFailed {
        kind: HeartbeatFailureKind,
        message: String,
    },
    /// 手动上一首/下一首触达队列边界；UI 显示对应提示，不中断当前播放。
    PlaybackBoundary {
        reason: EndOfQueueReason,
    },
    /// service 正在退出，UI 应清理窗口并结束。
    Shutdown,
}

#[cfg(test)]
mod tests {
    use reyalpcisum_core::library::queue::QueueMoveDirection;

    use super::*;

    #[test]
    fn move_queue_track_round_trips_through_ui_command() {
        let command = UiCommand::Player(PlayerControllerCommand::MoveQueueTrack {
            song_id: 42,
            direction: QueueMoveDirection::Down,
            expected_current_song: Some(7),
        });
        let encoded = serde_json::to_string(&command).unwrap();
        let decoded: UiCommand = serde_json::from_str(&encoded).unwrap();
        match decoded {
            UiCommand::Player(PlayerControllerCommand::MoveQueueTrack {
                song_id,
                direction,
                expected_current_song,
            }) => {
                assert_eq!(song_id, 42);
                assert_eq!(direction, QueueMoveDirection::Down);
                assert_eq!(expected_current_song, Some(7));
            }
            other => panic!("unexpected round-trip result: {other:?}"),
        }

        // 无当前曲时 `None` 也必须完整保留。
        let command = UiCommand::Player(PlayerControllerCommand::MoveQueueTrack {
            song_id: 3,
            direction: QueueMoveDirection::Up,
            expected_current_song: None,
        });
        let encoded = serde_json::to_string(&command).unwrap();
        let decoded: UiCommand = serde_json::from_str(&encoded).unwrap();
        match decoded {
            UiCommand::Player(PlayerControllerCommand::MoveQueueTrack {
                song_id,
                direction,
                expected_current_song,
            }) => {
                assert_eq!(song_id, 3);
                assert_eq!(direction, QueueMoveDirection::Up);
                assert_eq!(expected_current_song, None);
            }
            other => panic!("unexpected round-trip result: {other:?}"),
        }
    }

    use crate::state::{CollectionIdentity, CollectionKind};
    use reyalpcisum_core::player::model::PlaybackState;

    #[test]
    fn lyrics_config_round_trips_as_a_command() {
        let config = LyricsConfigIpc {
            theme: 2,
            opacity: 40,
            base: [0xFF, 0xFF, 0xFF, 0xFF],
            active: [0x00, 0x71, 0xE3, 0xFF],
            display_mode: 1,
            two_line_style: 1,
            font_size: 32,
            transparent_guide: false,
            transparent_guide_color: 0,
        };
        let bytes = serde_json::to_vec(&UiCommand::SetLyricsConfig(config)).unwrap();
        let decoded: UiCommand = serde_json::from_slice(&bytes).unwrap();
        match decoded {
            UiCommand::SetLyricsConfig(decoded) => assert_eq!(decoded, config),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn tray_theme_command_round_trips() {
        for choice in [ThemeChoice::Light, ThemeChoice::Dark, ThemeChoice::System] {
            let bytes = serde_json::to_vec(&UiCommand::SetTrayTheme(choice)).unwrap();
            match serde_json::from_slice::<UiCommand>(&bytes).unwrap() {
                UiCommand::SetTrayTheme(decoded) => assert_eq!(decoded, choice),
                other => panic!("unexpected command: {other:?}"),
            }
        }
    }

    #[test]
    fn heartbeat_commands_round_trip() {
        for playlist_id in [Some(42), None] {
            let bytes = serde_json::to_vec(&UiCommand::SetHeartbeat { playlist_id }).unwrap();
            match serde_json::from_slice::<UiCommand>(&bytes).unwrap() {
                UiCommand::SetHeartbeat {
                    playlist_id: decoded,
                } => {
                    assert_eq!(decoded, playlist_id)
                }
                other => panic!("unexpected command: {other:?}"),
            }
        }

        let bytes = serde_json::to_vec(&ServiceCommand::HeartbeatQueue {
            song_ids: vec![1, 2, 3],
        })
        .unwrap();
        match serde_json::from_slice::<ServiceCommand>(&bytes).unwrap() {
            ServiceCommand::HeartbeatQueue { song_ids } => assert_eq!(song_ids, vec![1, 2, 3]),
            other => panic!("unexpected command: {other:?}"),
        }

        let bytes = serde_json::to_vec(&ServiceCommand::HeartbeatFailed {
            kind: HeartbeatFailureKind::Api301,
            message: "301".to_string(),
        })
        .unwrap();
        match serde_json::from_slice::<ServiceCommand>(&bytes).unwrap() {
            ServiceCommand::HeartbeatFailed { kind, message } => {
                assert_eq!(kind, HeartbeatFailureKind::Api301);
                assert_eq!(message, "301");
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn playback_state_round_trips_as_part_of_event() {
        let event = PlayerControllerEvent::StateChanged {
            state: PlaybackState::Failed("boom".into()),
        };
        let encoded = serde_json::to_vec(&event).unwrap();
        let decoded: PlayerControllerEvent = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, event);
    }

    #[test]
    fn playback_boundary_round_trips() {
        let command = ServiceCommand::PlaybackBoundary {
            reason: EndOfQueueReason::ManualPrevious,
        };
        let encoded = serde_json::to_vec(&command).unwrap();
        match serde_json::from_slice::<ServiceCommand>(&encoded).unwrap() {
            ServiceCommand::PlaybackBoundary { reason } => {
                assert_eq!(reason, EndOfQueueReason::ManualPrevious);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn explicit_lyric_fields_round_trip_and_win_over_event_replay() {
        use crate::state::SharedState;
        use reyalpcisum_core::library::model::{Lyric, LyricLine};
        use reyalpcisum_core::player::model::LyricState;
        use std::sync::Arc;
        use std::time::Duration;

        let lyric = Lyric::new(vec![LyricLine::new(Duration::from_secs(1), "显式歌词")]);
        let state = PlayerStateIpc {
            revision: 4,
            events: vec![
                PlayerControllerEvent::CurrentSongChanged { song_id: Some(7) },
                // 即使事件里残留旧的歌词载荷，也不能覆盖显式字段。
                PlayerControllerEvent::LyricChanged {
                    state: LyricState::Loading,
                },
            ],
            playing_collection: None,
            song_id: Some(7),
            lyric_state: Some(LyricState::Ready(Arc::new(lyric.clone()))),
            queue_ids: Some(Arc::new(vec![7, 8])),
        };
        let bytes = serde_json::to_vec(&state).unwrap();
        let decoded: PlayerStateIpc = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded.song_id, Some(7));
        assert_eq!(
            decoded.lyric_state,
            Some(LyricState::Ready(Arc::new(lyric.clone())))
        );
        assert_eq!(decoded.queue_ids.as_deref(), Some(&vec![7, 8]));

        let mut shared = SharedState::new();
        for event in &decoded.events {
            shared.apply_playback_event(event);
        }
        let lyric_state = decoded.lyric_state.clone().unwrap();
        shared.apply_lyric_snapshot(decoded.song_id, lyric_state);
        assert_eq!(shared.player().song_id(), Some(7));
        assert_eq!(
            shared.player().lyric_state(),
            &LyricState::Ready(Arc::new(lyric.clone()))
        );
        assert_eq!(shared.player().lyric().lines(), lyric.lines());
    }

    #[test]
    fn incremental_player_state_round_trips_none_fields() {
        let state = PlayerStateIpc {
            revision: 12,
            events: vec![PlayerControllerEvent::StateChanged {
                state: PlaybackState::Playing,
            }],
            playing_collection: None,
            song_id: Some(5),
            lyric_state: None,
            queue_ids: None,
        };
        let bytes = serde_json::to_vec(&state).unwrap();
        let decoded: PlayerStateIpc = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, state);
        assert!(decoded.lyric_state.is_none());
        assert!(decoded.queue_ids.is_none());
    }

    #[test]
    fn playing_collection_round_trips_in_player_state_and_play_command() {
        let collection = CollectionIdentity {
            kind: CollectionKind::Album,
            id: 42,
        };
        let state = PlayerStateIpc {
            revision: 9,
            events: Vec::new(),
            playing_collection: Some(collection),
            song_id: Some(42),
            lyric_state: Some(reyalpcisum_core::player::model::LyricState::Loading),
            queue_ids: Some(Arc::new(vec![42, 43])),
        };
        let bytes = serde_json::to_vec(&state).unwrap();
        assert_eq!(
            serde_json::from_slice::<PlayerStateIpc>(&bytes).unwrap(),
            state
        );

        let command = UiCommand::PlayCollection {
            collection,
            command: PlayerControllerCommand::PlayQueueAt {
                song_ids: vec![1, 2],
                start_song_id: 1,
                start_source: None,
                start_track: None,
                shuffle: false,
                repeat: Some(reyalpcisum_core::library::queue::RepeatMode::All),
            },
        };
        let bytes = serde_json::to_vec(&command).unwrap();
        match serde_json::from_slice::<UiCommand>(&bytes).unwrap() {
            UiCommand::PlayCollection {
                collection: decoded_collection,
                command:
                    PlayerControllerCommand::PlayQueueAt {
                        song_ids, repeat, ..
                    },
            } => {
                assert_eq!(decoded_collection, collection);
                assert_eq!(song_ids, vec![1, 2]);
                assert_eq!(
                    repeat,
                    Some(reyalpcisum_core::library::queue::RepeatMode::All)
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }
}
