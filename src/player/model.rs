//! 播放层的命令、状态和事件。
//!
//! 这些类型不依赖 GStreamer；适配层负责在它们与底层播放器之间转换。

use std::time::Duration;

/// 播放内核向调用方返回的错误，消息可交给 UI 显示。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayerError {
    Init(String),
    Create(String),
    State(String),
    Seek(String),
    Event(String),
}

impl std::fmt::Display for PlayerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Init(message) => write!(f, "播放器初始化失败：{message}"),
            Self::Create(message) => write!(f, "播放器创建失败：{message}"),
            Self::State(message) => write!(f, "播放器状态切换失败：{message}"),
            Self::Seek(message) => write!(f, "跳转播放位置失败：{message}"),
            Self::Event(message) => write!(f, "播放事件发送失败：{message}"),
        }
    }
}

impl std::error::Error for PlayerError {}

/// 播放器对外暴露的状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlaybackState {
    /// 尚未加载任何媒体。
    Idle,
    /// 已收到播放地址，正在准备管线。
    Loading,
    Playing,
    Paused,
    /// 播放到末尾。
    Ended,
    /// 播放失败，消息可直接给 UI 显示。
    Failed(String),
}

impl PlaybackState {
    pub fn is_playing(&self) -> bool {
        matches!(self, Self::Playing)
    }

    pub fn is_paused(&self) -> bool {
        matches!(self, Self::Paused)
    }
}

/// UI 或服务层向播放内核发出的意图。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayerCommand {
    /// 加载并播放一个网络音频地址。
    Load {
        url: String,
    },
    Play,
    Pause,
    Stop,
    /// 跳到指定播放位置。
    Seek {
        position: Duration,
    },
    /// 音量百分比，取值范围 0..=100；适配层负责钳制异常值。
    SetVolume {
        volume: u32,
    },
}

/// 播放内核向订阅者报告的变化。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlayerEvent {
    StateChanged { state: PlaybackState },
    PositionChanged { position: Duration },
    DurationChanged { duration: Duration },
    EndOfStream,
    Failed { message: String },
}
