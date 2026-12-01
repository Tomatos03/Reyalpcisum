//! 主窗口与 OSD 歌词窗口共享的展示状态。
//!
//! `SharedState` 保存低频播放状态，两个窗口只读它；
//! 高频进度单独放在 `ProgressState`，避免每帧失效整个窗口。

use std::sync::Arc;
use std::time::{Duration, Instant};

use reyalpcisum_core::library::model::Lyric;
use reyalpcisum_core::library::queue::RepeatMode;
use reyalpcisum_core::player::controller::PlayerControllerEvent;
use reyalpcisum_core::player::model::{LyricState, PlaybackState, TrackInfo};
use reyalpcisum_desktop_lyrics::{project, OsdFrame, OsdMode, TimelineLine};
use rust_i18n::t;

/// 高频播放进度：播放中每秒变化约 20 次。
///
/// 单独放在一个 Entity 里，让进度只失效真正显示进度的视图，
/// 避免 `SharedState` 的变更连带整棵 AppView 每帧重建。
#[derive(Clone, Copy, Debug)]
pub struct ProgressState {
    position: Duration,
    duration: Duration,
    /// 最近一次进度事件到达的时刻，用于帧间插值。
    updated_at: Instant,
}

impl Default for ProgressState {
    fn default() -> Self {
        Self {
            position: Duration::ZERO,
            duration: Duration::ZERO,
            updated_at: Instant::now(),
        }
    }
}

impl ProgressState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn position(&self) -> Duration {
        self.position
    }

    /// 在两次 50ms 轮询之间用本地时钟估计当前位置，避免展示跳变。
    pub fn estimated_position(&self) -> Duration {
        self.position.saturating_add(self.updated_at.elapsed())
    }

    pub fn duration(&self) -> Duration {
        self.duration
    }

    /// 返回本次事件是否真的改变了进度；调用方据此决定是否 notify。
    pub fn apply(&mut self, event: &PlayerControllerEvent) -> bool {
        match event {
            PlayerControllerEvent::PositionChanged { position } if self.position != *position => {
                self.position = *position;
                self.updated_at = Instant::now();
                true
            }
            PlayerControllerEvent::DurationChanged { duration } if self.duration != *duration => {
                self.duration = *duration;
                true
            }
            _ => false,
        }
    }
}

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
/// 歌单曲目一次只展开一页，避免长歌单一次性生成上千行。
pub const PLAYLIST_PAGE_SONGS: usize = 20;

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
    Queue,
    RecentlyPlayed,
    Albums,
    Favorites,
    Discover,
    Search,
    Profile,
    Playlist,
    Login,
}

/// 详情页的数据源：歌单与专辑共用同一套曲目视图，只是取详情的接口不同。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionKind {
    Playlist,
    Album,
}

/// 历史记录里保存的歌单/专辑身份，用 ID 而不是名字定位。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectionRef {
    pub id: u64,
    pub name: String,
    pub cover_url: String,
    pub kind: CollectionKind,
}

impl CollectionRef {
    pub fn playlist(id: u64, name: impl Into<String>, cover_url: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            cover_url: cover_url.into(),
            kind: CollectionKind::Playlist,
        }
    }

    pub fn album(id: u64, name: impl Into<String>, cover_url: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            cover_url: cover_url.into(),
            kind: CollectionKind::Album,
        }
    }
}

/// One browser-like history entry for the main window's views.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewState {
    pub(super) nav: NavPage,
    pub(super) playlist: Option<CollectionRef>,
    pub(super) query: String,
    pub(super) filter: SearchFilter,
}

impl NavPage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Songs => "Songs",
            Self::Queue => "Playing Queue",
            Self::RecentlyPlayed => "Recently Played",
            Self::Albums => "Albums",
            Self::Favorites => "My Likes",
            Self::Discover => "Discover",
            Self::Search => "Search",
            Self::Profile => "Account",
            Self::Playlist => "Playlists",
            Self::Login => "Login",
        }
    }
}

/// 曲目页筛选：All / Recent / Liked 三档都来自真实接口数据。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LibraryFilter {
    #[default]
    All,
    Recent,
    Liked,
}

/// 发现页当前选中的栏目。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiscoverTab {
    #[default]
    ForYou,
    NewReleases,
    Essentials,
}

#[derive(Clone, Debug)]
pub struct PlayerSnapshot {
    state: PlaybackState,
    song_id: Option<u64>,
    track: Option<TrackInfo>,
    repeat: RepeatMode,
    shuffle: bool,
    /// 控制器的唯一队列顺序（随机播放时为实际播放顺序）。
    queue_ids: Arc<Vec<u64>>,
    /// 歌词用 Arc 持有，视图克隆快照时不复制整份歌词表。
    lyric: Arc<Lyric>,
    /// 歌词生命周期；`lyric` 是它在 `Ready` 时的快照。
    lyric_state: LyricState,
    error: Option<String>,
}

impl PlayerSnapshot {
    pub fn new() -> Self {
        Self {
            state: PlaybackState::Idle,
            song_id: None,
            track: None,
            repeat: RepeatMode::All,
            shuffle: false,
            queue_ids: Arc::new(Vec::new()),
            lyric: Arc::new(Lyric::default()),
            lyric_state: LyricState::Empty,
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

    pub fn repeat(&self) -> RepeatMode {
        self.repeat
    }

    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    pub fn queue_ids(&self) -> &[u64] {
        &self.queue_ids
    }

    pub fn lyric(&self) -> &Lyric {
        &self.lyric
    }

    pub fn lyric_state(&self) -> &LyricState {
        &self.lyric_state
    }

    /// 给渲染子实体一份廉价句柄，避免持有整个 SharedState 的借用跨越动画。
    pub fn lyric_arc(&self) -> Arc<Lyric> {
        self.lyric.clone()
    }

    /// 播放控制器的唯一事件入口；返回快照是否真正发生变化。
    /// 高频进度由 ProgressState 承担，音量由 VolumeState 承担，都不写入低频快照。
    pub fn apply(&mut self, event: PlayerControllerEvent) -> bool {
        match event {
            PlayerControllerEvent::StateChanged { state } => {
                if self.state == state {
                    return false;
                }
                self.state = state;
            }
            PlayerControllerEvent::CurrentSongChanged { song_id } => {
                if self.song_id == song_id {
                    // 已经有歌词时仍然要响应“切到无歌曲”的清理。
                    let no_visible_change = song_id.is_some()
                        || (self.lyric.lines().is_empty() && self.lyric_state == LyricState::Empty);
                    if no_visible_change {
                        return false;
                    }
                }
                self.song_id = song_id;
                if song_id.is_none() {
                    self.lyric = Arc::new(Lyric::default());
                    self.lyric_state = LyricState::Empty;
                }
            }
            PlayerControllerEvent::TrackInfoChanged { track } => {
                if self.track == track {
                    return false;
                }
                self.track = track;
            }
            PlayerControllerEvent::LyricChanged { state } => {
                if self.lyric_state == state {
                    return false;
                }
                self.lyric = match &state {
                    LyricState::Ready(lyric) => lyric.clone(),
                    LyricState::Loading | LyricState::Empty | LyricState::Failed(_) => {
                        Arc::new(Lyric::default())
                    }
                };
                self.lyric_state = state;
            }
            // 高频进度由 ProgressState 承载，音量由 VolumeState 承载。
            PlayerControllerEvent::PositionChanged { .. }
            | PlayerControllerEvent::DurationChanged { .. }
            | PlayerControllerEvent::VolumeChanged { .. } => return false,
            PlayerControllerEvent::RepeatModeChanged { mode } => {
                if self.repeat == mode {
                    return false;
                }
                self.repeat = mode;
            }
            PlayerControllerEvent::ShuffleChanged { enabled } => {
                if self.shuffle == enabled {
                    return false;
                }
                self.shuffle = enabled;
            }
            PlayerControllerEvent::QueueChanged { song_ids } => {
                if Arc::ptr_eq(&self.queue_ids, &song_ids) {
                    return false;
                }
                self.queue_ids = song_ids;
            }
            // 队列末尾只是通知播放循环是否切歌，本身不改变展示状态。
            PlayerControllerEvent::EndOfQueue => return false,
            PlayerControllerEvent::Failed { message } => {
                if self.error.as_ref() == Some(&message) {
                    return false;
                }
                self.error = Some(message);
            }
        }
        true
    }
}

#[derive(Clone, Debug)]
pub struct SharedState {
    player: PlayerSnapshot,
    show_lyrics: bool,
    osd_enabled: bool,
    favorite: bool,
    volume_expanded: bool,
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
            favorite: false,
            volume_expanded: false,
            immersive_volume_open: false,
            scrub_preview: None,
            scrub_dragging: false,
        }
    }

    pub fn player(&self) -> &PlayerSnapshot {
        &self.player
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

    pub fn set_osd_enabled(&mut self, value: bool) {
        self.osd_enabled = value;
    }

    /// 低频播放事件的写入口；返回是否需要让展示层刷新。
    /// 高频进度不在这里 notify，`publish` 会单独处理 ProgressState；
    /// 音量由 `VolumeState` 独立处理，不经过共享状态。
    pub fn apply_playback_event(&mut self, event: &PlayerControllerEvent) -> bool {
        let mut changed = false;
        if matches!(event, PlayerControllerEvent::CurrentSongChanged { .. })
            && self.scrub_preview().is_some()
        {
            // 换曲时旧的拖动预览已经无意义。
            self.set_scrub_preview(None);
            self.set_scrub_dragging(false);
            changed = true;
        }
        if let PlayerControllerEvent::PositionChanged { position } = event {
            // 松手后等播放位置落到目标附近再清预览，避免进度条回跳。
            if let Some((_, target)) = self.scrub_preview() {
                if !self.scrub_dragging()
                    && position.abs_diff(target) <= Duration::from_millis(2000)
                {
                    self.set_scrub_preview(None);
                    changed = true;
                }
            }
        }
        changed | self.player.apply(event.clone())
    }

    pub fn volume_expanded(&self) -> bool {
        self.volume_expanded
    }

    pub fn set_volume_expanded(&mut self, value: bool) {
        self.volume_expanded = value;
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

    pub fn favorite(&self) -> bool {
        self.favorite
    }

    pub fn set_favorite(&mut self, value: bool) {
        self.favorite = value;
    }
}

/// 按进度把当前歌词行拆成「已点亮」与「未点亮」两段。
///
/// 减少动态效果时整行同时点亮。OSD 歌词与全屏歌词页共用同一份计算，
/// 保证两个窗口的显示进度一致。
pub struct LyricSegment {
    pub current: String,
    pub pending: String,
}

pub fn lyric_segments(
    player: &PlayerSnapshot,
    position: Duration,
    reduce_motion: bool,
) -> LyricSegment {
    let lines = player.lyric().lines();
    let Some(index) = player.lyric().line_index_at(position) else {
        return LyricSegment {
            current: String::new(),
            pending: String::new(),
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
        let elapsed = position.saturating_sub(line.time());
        ((elapsed.as_secs_f64() / span.as_secs_f64()) * chars.len() as f64) as usize
    }
    .min(chars.len());

    LyricSegment {
        current: chars[..filled].iter().collect(),
        pending: chars[filled..].iter().collect(),
    }
}

/// 播放快照到 OSD 模式的唯一映射。
///
/// `osd_frame` 与播放循环的 `sync_osd` 共用这份计算，避免两处分叉。
pub(super) fn osd_mode(player: &PlayerSnapshot) -> OsdMode {
    // 没有歌曲或已停止：Idle。注意这里不再用「歌词为空」推断。
    if player.song_id().is_none() || matches!(player.state(), PlaybackState::Idle) {
        return OsdMode::Idle;
    }
    match player.state() {
        PlaybackState::Loading => OsdMode::Loading,
        PlaybackState::Failed(_) => OsdMode::Error,
        _ => match player.lyric_state() {
            LyricState::Loading => OsdMode::LyricsLoading,
            LyricState::Empty | LyricState::Failed(_) => OsdMode::NoLyrics,
            LyricState::Ready(lyric) if !lyric.lines().is_empty() => OsdMode::Lyrics,
            LyricState::Ready(_) => OsdMode::NoLyrics,
        },
    }
}

/// 把共享状态投影成 OSD 的初始快照；与 OSD 线程共用同一份投影函数。
pub fn osd_frame(shared: &SharedState, progress: &ProgressState) -> OsdFrame {
    let position = shared
        .scrub_preview()
        .map(|(_, target)| target)
        .unwrap_or_else(|| {
            if shared.player().state().is_playing() {
                progress.estimated_position()
            } else {
                progress.position()
            }
        });
    let player = shared.player();
    let placeholder = |text: String| OsdFrame::placeholder(text);

    match osd_mode(player) {
        OsdMode::Idle => placeholder(t!("lyrics.idle").to_string()),
        OsdMode::Loading => placeholder(t!("lyrics.song_loading").to_string()),
        OsdMode::LyricsLoading => placeholder(t!("lyrics.lyrics_loading").to_string()),
        OsdMode::NoLyrics => placeholder(t!("lyrics.no_lyrics").to_string()),
        OsdMode::Error => placeholder(t!("lyrics.playback_failed").to_string()),
        OsdMode::Lyrics => {
            let timeline: Vec<TimelineLine> = player
                .lyric()
                .lines()
                .iter()
                .map(|line| TimelineLine {
                    time: line.time(),
                    text: line.text().to_string(),
                })
                .collect();
            let projection = project(&timeline, position);
            if projection.is_empty() {
                return placeholder(t!("lyrics.no_lyrics").to_string());
            }
            OsdFrame {
                first: projection.first,
                second: projection.second,
                active_slot: projection.active_slot,
                playing: player.state().is_playing(),
                centered_hint: false,
                scroll_two_line: projection.scroll_two_line,
            }
        }
    }
}

pub fn format_duration(duration: Duration) -> String {
    let total = duration.as_secs();
    format!("{:02}:{:02}", total / 60, total % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reyalpcisum_core::library::model::LyricLine;

    #[test]
    fn restoring_session_is_not_reported_as_signed_in() {
        assert!(!AuthState::Restoring.is_signed_in());
        assert!(!AuthState::SignedOut.is_signed_in());
        assert!(AuthState::SignedIn.is_signed_in());
    }

    fn lyric_arc(text: &str) -> Arc<Lyric> {
        Arc::new(Lyric::new(vec![LyricLine::new(Duration::ZERO, text)]))
    }

    fn playing_with_lyric() -> PlayerSnapshot {
        let mut player = PlayerSnapshot::new();
        player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: Some(1) });
        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Playing,
        });
        player
    }

    #[test]
    fn osd_mode_follows_the_fixed_priority() {
        // 无歌曲 -> Idle
        assert_eq!(osd_mode(&PlayerSnapshot::new()), OsdMode::Idle);

        // Loading -> Loading（即使歌词已就绪也优先加载态）
        let mut player = playing_with_lyric();
        player.apply(PlayerControllerEvent::LyricChanged {
            state: LyricState::Ready(lyric_arc("歌词")),
        });
        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Loading,
        });
        assert_eq!(osd_mode(&player), OsdMode::Loading);

        // Failed -> Error
        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Failed("boom".to_string()),
        });
        assert_eq!(osd_mode(&player), OsdMode::Error);

        // 歌词加载中 -> LyricsLoading
        let mut player = playing_with_lyric();
        player.apply(PlayerControllerEvent::LyricChanged {
            state: LyricState::Loading,
        });
        assert_eq!(osd_mode(&player), OsdMode::LyricsLoading);

        // Empty / Failed -> NoLyrics
        player.apply(PlayerControllerEvent::LyricChanged {
            state: LyricState::Empty,
        });
        assert_eq!(osd_mode(&player), OsdMode::NoLyrics);
        player.apply(PlayerControllerEvent::LyricChanged {
            state: LyricState::Failed("lyric".to_string()),
        });
        assert_eq!(osd_mode(&player), OsdMode::NoLyrics);

        // Ready 且非空 -> Lyrics
        player.apply(PlayerControllerEvent::LyricChanged {
            state: LyricState::Ready(lyric_arc("歌词")),
        });
        assert_eq!(osd_mode(&player), OsdMode::Lyrics);
    }

    #[test]
    fn non_ready_lyric_states_expose_empty_lyrics() {
        let mut player = playing_with_lyric();
        for state in [
            LyricState::Loading,
            LyricState::Empty,
            LyricState::Failed("x".to_string()),
        ] {
            player.apply(PlayerControllerEvent::LyricChanged { state });
            assert!(player.lyric().lines().is_empty());
        }

        player.apply(PlayerControllerEvent::LyricChanged {
            state: LyricState::Ready(lyric_arc("歌词")),
        });
        assert_eq!(player.lyric().lines().len(), 1);
    }

    #[test]
    fn queue_changed_updates_queue_ids_in_order() {
        let mut player = PlayerSnapshot::new();
        player.apply(PlayerControllerEvent::QueueChanged {
            song_ids: Arc::new(vec![4, 2, 9]),
        });
        assert_eq!(player.queue_ids(), &[4, 2, 9]);
    }

    #[test]
    fn volume_events_never_change_shared_state() {
        // 音量已经不在 SharedState 里：拖动/回传都不得让共享状态发生变化，
        // 因此 publish 不会 notify SharedState，也就不会重建根视图。
        let mut shared = SharedState::new();
        for volume in [0, 33, 100, 33] {
            assert!(!shared.apply_playback_event(&PlayerControllerEvent::VolumeChanged {
                volume,
            }));
        }
        assert_eq!(shared.player().song_id(), None);
        assert_eq!(shared.player().track(), None);
    }

    #[test]
    fn repeated_low_frequency_events_report_no_change() {
        let mut shared = SharedState::new();
        assert!(shared.apply_playback_event(&PlayerControllerEvent::StateChanged {
            state: PlaybackState::Paused,
        }));
        assert!(!shared.apply_playback_event(&PlayerControllerEvent::StateChanged {
            state: PlaybackState::Paused,
        }));
        assert!(shared.apply_playback_event(&PlayerControllerEvent::CurrentSongChanged {
            song_id: Some(7),
        }));
        assert!(!shared.apply_playback_event(&PlayerControllerEvent::CurrentSongChanged {
            song_id: Some(7),
        }));
    }

    #[test]
    fn current_song_none_clears_lyrics_and_state() {
        let mut player = playing_with_lyric();
        player.apply(PlayerControllerEvent::LyricChanged {
            state: LyricState::Ready(lyric_arc("歌词")),
        });
        assert!(!player.lyric().lines().is_empty());

        player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: None });
        assert!(player.lyric().lines().is_empty());
        assert_eq!(player.lyric_state(), &LyricState::Empty);
        assert_eq!(osd_mode(&player), OsdMode::Idle);
    }
}
