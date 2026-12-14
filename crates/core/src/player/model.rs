//! 播放层的命令、状态和事件。
//!
//! 这些类型不依赖 GStreamer；适配层负责在它们与底层播放器之间转换。

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::library::model::Lyric;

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

/// 当前歌曲的展示信息，供 UI 与 MPRIS Metadata 使用。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TrackInfo {
    id: u64,
    title: String,
    artist: String,
    /// 首位艺人的 ID；用于播放条点击作者名跳转艺人页。
    artist_id: Option<u64>,
    duration: Duration,
    art_url: Option<String>,
}

impl TrackInfo {
    pub fn new(
        id: u64,
        title: impl Into<String>,
        artist: impl Into<String>,
        duration: Duration,
        art_url: Option<String>,
    ) -> Self {
        Self {
            id,
            title: title.into(),
            artist: artist.into(),
            artist_id: None,
            duration,
            art_url,
        }
    }

    /// 0 视为未知，统一收敛为 `None`。
    pub fn with_artist_id(mut self, artist_id: Option<u64>) -> Self {
        self.artist_id = artist_id.filter(|id| *id != 0);
        self
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn artist(&self) -> &str {
        &self.artist
    }

    pub fn artist_id(&self) -> Option<u64> {
        self.artist_id
    }

    pub fn duration(&self) -> Duration {
        self.duration
    }

    pub fn art_url(&self) -> Option<&str> {
        self.art_url.as_deref()
    }
}

/// 播放失败的粗分类，供 UI 本地化提示。
///
/// 原始错误文本仍保留在事件与 `PlaybackState::Failed` 中，只用于日志与调试；
/// UI 不得依赖错误字符串内容做分类。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaybackFailureKind {
    /// 没有可用的播放地址（服务端 404，含「暂无可用播放地址」）。
    Unavailable,
    /// 登录态失效或需要登录。
    AuthRequired,
    /// 限流或操作频繁。
    RateLimited,
    /// 网络请求失败。
    Network,
    /// 本地播放器 / GStreamer / 音频管线错误。
    Player,
    /// 其余错误。
    #[default]
    Other,
}

/// 播放器对外暴露的状态。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

/// 当前歌曲歌词的显式生命周期。
///
/// 用状态而不是「空歌词」来区分「还在加载」和「确实没有歌词」，
/// 让桌面歌词可以显示不同占位文案。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LyricState {
    /// 正在请求歌词。
    Loading,
    /// 歌词已到达且非空。
    Ready(Arc<Lyric>),
    /// 请求成功但没有歌词行。
    Empty,
    /// 请求失败，消息可交给 UI 显示。
    Failed(String),
}

/// 系统音频输出设备：`id` 传给 GStreamer sink 的 `device` 属性。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: String,
    /// 下拉框里的短名称。
    pub display_name: String,
    /// 完整描述，供 tooltip / 无障碍标签展示。
    pub description: String,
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
    /// 切换音频输出；`None` 恢复系统默认设备。
    SetAudioDevice {
        device: Option<String>,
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
