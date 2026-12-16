//! service 与 UI 子进程之间的命令与状态协议类型。
//!
//! 传输格式与 Unix socket 收发见 `crate::process::ipc`。

use reyalpcisum_core::player::controller::{PlayerControllerCommand, PlayerControllerEvent};
use reyalpcisum_core::service::dto::AudioQuality;
use serde::{Deserialize, Serialize};

use crate::state::ThemeChoice;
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

/// 当前播放状态的完整投影；`revision` 用于 UI 丢弃重复快照。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct PlayerStateIpc {
    pub revision: u64,
    pub events: Vec<PlayerControllerEvent>,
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
    /// service 正在退出，UI 应清理窗口并结束。
    Shutdown,
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn playback_state_round_trips_as_part_of_event() {
        let event = PlayerControllerEvent::StateChanged {
            state: PlaybackState::Failed("boom".into()),
        };
        let encoded = serde_json::to_vec(&event).unwrap();
        let decoded: PlayerControllerEvent = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, event);
    }
}
