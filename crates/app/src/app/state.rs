//! 主窗口与 OSD 歌词窗口共享的展示状态。
//!
//! `SharedState` 是唯一的播放状态副本：播放事件写入它，两个窗口只读它，
//! 通过 `Entity` 的订阅通知刷新，避免跨窗口再建一条事件通道。

use std::time::Duration;

use reyalpcisum_core::library::model::{Lyric, LyricLine};
use reyalpcisum_core::library::queue::RepeatMode;
use reyalpcisum_core::player::controller::PlayerControllerEvent;
use reyalpcisum_core::player::model::{PlaybackState, TrackInfo};

/// 设置页的的主题偏好。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeChoice {
    Light,
    Dark,
    #[default]
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SearchFilter {
    #[default]
    All,
    Songs,
    Albums,
}

pub const SEARCH_PAGE_SONGS: usize = 8;
pub const SEARCH_PAGE_ALBUMS: usize = 10;

/// 登录页的三种方式，布局参考 YesPlayMusic 的账号/二维码页面。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LoginTab {
    Email,
    Phone,
    #[default]
    Qr,
}

/// 会话状态：区分“本地有 cookie/缓存”和“服务端已确认登录”。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AuthState {
    #[default]
    SignedOut,
    /// 有 cookie 但没有缓存资料，等待服务端确认；此时不按已登录渲染。
    Restoring,
    /// 已由缓存或服务端确认，可以展示账号界面。
    SignedIn,
}

impl AuthState {
    pub fn is_signed_in(self) -> bool {
        matches!(self, Self::SignedIn)
    }
}

/// 二维码登录的真实轮询状态。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum QrStatus {
    #[default]
    Idle,
    Loading,
    Refreshing,
    Waiting,
    Scanned,
    Expired,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavPage {
    Home,
    Songs,
    Albums,
    Favorites,
    Discover,
    Search,
    Profile,
    Playlist,
    Login,
}

/// One browser-like history entry for the main window's views.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewState {
    pub(super) nav: NavPage,
    pub(super) playlist: Option<String>,
    pub(super) query: String,
    pub(super) filter: SearchFilter,
}

impl NavPage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Songs => "Songs",
            Self::Albums => "Albums",
            Self::Favorites => "My Likes",
            Self::Discover => "Discover",
            Self::Search => "Search",
            Self::Profile => "Account",
            Self::Playlist => "Playlist",
            Self::Login => "Sign in",
        }
    }
}

#[derive(Clone, Debug)]
pub struct PlayerSnapshot {
    state: PlaybackState,
    song_id: Option<u64>,
    track: Option<TrackInfo>,
    position: Duration,
    duration: Duration,
    volume: u32,
    repeat: RepeatMode,
    shuffle: bool,
    lyric: Lyric,
    error: Option<String>,
}

impl PlayerSnapshot {
    pub fn new() -> Self {
        Self {
            state: PlaybackState::Idle,
            song_id: None,
            track: None,
            position: Duration::ZERO,
            duration: Duration::ZERO,
            volume: 100,
            repeat: RepeatMode::All,
            shuffle: false,
            lyric: Lyric::default(),
            error: None,
        }
    }

    pub fn state(&self) -> &PlaybackState {
        &self.state
    }

    pub fn song_id(&self) -> Option<u64> {
        self.song_id
    }

    pub fn track(&self) -> Option<&TrackInfo> {
        self.track.as_ref()
    }

    pub fn position(&self) -> Duration {
        self.position
    }

    pub fn duration(&self) -> Duration {
        self.duration
    }

    pub fn volume(&self) -> u32 {
        self.volume
    }

    pub fn repeat(&self) -> RepeatMode {
        self.repeat
    }

    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    pub fn lyric(&self) -> &Lyric {
        &self.lyric
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// 播放控制器的唯一事件入口。
    pub fn apply(&mut self, event: PlayerControllerEvent) {
        match event {
            PlayerControllerEvent::StateChanged { state } => self.state = state,
            PlayerControllerEvent::CurrentSongChanged { song_id } => {
                self.song_id = song_id;
            }
            PlayerControllerEvent::TrackInfoChanged { track } => self.track = track,
            PlayerControllerEvent::LyricChanged { lyric } => self.lyric = lyric,
            PlayerControllerEvent::PositionChanged { position } => self.position = position,
            PlayerControllerEvent::DurationChanged { duration } => self.duration = duration,
            PlayerControllerEvent::VolumeChanged { volume } => self.volume = volume,
            PlayerControllerEvent::RepeatModeChanged { mode } => self.repeat = mode,
            PlayerControllerEvent::ShuffleChanged { enabled } => self.shuffle = enabled,
            PlayerControllerEvent::EndOfQueue => {}
            PlayerControllerEvent::Failed { message } => self.error = Some(message),
        }
    }
}

#[derive(Clone, Debug)]
pub struct SharedState {
    player: PlayerSnapshot,
    show_lyrics: bool,
    osd_enabled: bool,
    favorite: bool,
    volume_expanded: bool,
    display_volume: u32,
    volume_dragging: bool,
    immersive_volume_open: bool,
    /// 进度条拖动预览：（0..1 的比例，目标位置）。拖动时优先于播放器位置展示。
    scrub_preview: Option<(f32, Duration)>,
    scrub_dragging: bool,
}

impl SharedState {
    pub fn new() -> Self {
        Self {
            player: PlayerSnapshot::new(),
            show_lyrics: false,
            osd_enabled: false,
            favorite: true,
            volume_expanded: false,
            display_volume: 72,
            volume_dragging: false,
            immersive_volume_open: false,
            scrub_preview: None,
            scrub_dragging: false,
        }
    }

    pub fn player(&self) -> &PlayerSnapshot {
        &self.player
    }

    pub fn player_mut(&mut self) -> &mut PlayerSnapshot {
        &mut self.player
    }

    pub fn show_lyrics(&self) -> bool {
        self.show_lyrics
    }

    pub fn set_show_lyrics(&mut self, value: bool) {
        self.show_lyrics = value;
    }

    pub fn osd_enabled(&self) -> bool {
        self.osd_enabled
    }

    pub fn toggle_osd(&mut self) -> bool {
        self.osd_enabled = !self.osd_enabled;
        self.osd_enabled
    }

    pub fn volume_expanded(&self) -> bool {
        self.volume_expanded
    }

    pub fn set_volume_expanded(&mut self, value: bool) {
        self.volume_expanded = value;
    }

    pub fn toggle_volume_expanded(&mut self) -> bool {
        self.volume_expanded = !self.volume_expanded;
        self.volume_expanded
    }

    pub fn volume_dragging(&self) -> bool {
        self.volume_dragging
    }

    pub fn set_volume_dragging(&mut self, value: bool) {
        self.volume_dragging = value;
    }

    pub fn immersive_volume_open(&self) -> bool {
        self.immersive_volume_open
    }

    pub fn set_immersive_volume_open(&mut self, value: bool) {
        self.immersive_volume_open = value;
    }

    /// 进度条拖动预览；拖动/松手后先显示目标值，等播放内核回报新位置再清掉。
    pub fn scrub_preview(&self) -> Option<(f32, Duration)> {
        self.scrub_preview
    }

    pub fn set_scrub_preview(&mut self, value: Option<(f32, Duration)>) {
        self.scrub_preview = value;
    }

    pub fn scrub_dragging(&self) -> bool {
        self.scrub_dragging
    }

    pub fn set_scrub_dragging(&mut self, value: bool) {
        self.scrub_dragging = value;
    }

    pub fn display_volume(&self) -> u32 {
        self.display_volume
    }

    pub fn set_display_volume(&mut self, value: u32) {
        self.display_volume = value.min(100);
    }

    pub fn favorite(&self) -> bool {
        self.favorite
    }

    pub fn toggle_favorite(&mut self) -> bool {
        self.favorite = !self.favorite;
        self.favorite
    }
}

/// 按进度把当前歌词行拆成「已点亮」与「未点亮」两段。
///
/// 减少动态效果时整行同时点亮。OSD 歌词与全屏歌词页共用同一份计算，
/// 保证两个窗口的显示进度一致。
pub struct LyricSegment {
    pub current: String,
    pub pending: String,
    pub upcoming: Option<String>,
    pub line: Option<LyricLine>,
}

pub fn lyric_segments(player: &PlayerSnapshot, reduce_motion: bool) -> LyricSegment {
    let lines = player.lyric().lines();
    let Some(index) = player.lyric().line_index_at(player.position()) else {
        return LyricSegment {
            current: String::new(),
            pending: String::new(),
            upcoming: None,
            line: None,
        };
    };
    let line = &lines[index];
    let chars: Vec<char> = line.text().chars().collect();
    let next_time = lines
        .get(index + 1)
        .map(|next| next.time())
        .unwrap_or_else(|| line.time() + Duration::from_secs(2));
    let span = next_time.saturating_sub(line.time());
    let filled = if reduce_motion || span.is_zero() {
        chars.len()
    } else {
        let elapsed = player.position().saturating_sub(line.time());
        ((elapsed.as_secs_f64() / span.as_secs_f64()) * chars.len() as f64) as usize
    }
    .min(chars.len());

    LyricSegment {
        current: chars[..filled].iter().collect(),
        pending: chars[filled..].iter().collect(),
        upcoming: lines.get(index + 1).map(|line| line.text().to_string()),
        line: Some(line.clone()),
    }
}

pub fn format_duration(duration: Duration) -> String {
    let total = duration.as_secs();
    format!("{:02}:{:02}", total / 60, total % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restoring_session_is_not_reported_as_signed_in() {
        assert!(!AuthState::Restoring.is_signed_in());
        assert!(!AuthState::SignedOut.is_signed_in());
        assert!(AuthState::SignedIn.is_signed_in());
    }
}
