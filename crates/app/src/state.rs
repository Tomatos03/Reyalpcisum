//! 主窗口与 OSD 歌词窗口共享的展示状态。
//!
//! `SharedState` 保存低频播放状态，两个窗口只读它；
//! 高频进度单独放在 `ProgressState`：service 低频推送锚点，UI 播放中用本地
//! 单调时钟插值刷新，避免每帧失效整个窗口。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::component::color_picker::ColorPickerState;
use gpui::component::input::InputState;
use gpui::component::select::{SearchableVec, SelectState};
use gpui::component::slider::SliderState;
use gpui::{Entity, Subscription};
use reyalpcisum_core::library::model::{Lyric, PlaylistMeta, Song};
use reyalpcisum_core::library::queue::RepeatMode;
use reyalpcisum_core::player::controller::PlayerControllerEvent;
use reyalpcisum_core::player::model::{
    AudioDevice, LyricState, PlaybackFailureKind, PlaybackState, TrackInfo,
};
use reyalpcisum_core::service::catalog::{
    AlbumDetail, AlbumDynamic, ArtistDetail, ArtistMv, CatalogAlbum, CatalogChartGroup,
    CatalogPlaylist, PlaylistCategory, UserDetail, UserProfile, UserSummary,
};
use reyalpcisum_core::service::dto::{
    Artist, AudioQuality, SearchAlbum, SearchPlaylist, SearchUser,
};
use reyalpcisum_core::service::profile::ProfileStore;
use reyalpcisum_desktop_lyrics::{project, OsdFrame, OsdMode};
use rust_i18n::t;
use serde::{Deserialize, Serialize};

use super::close_action::CloseAction;
use super::i18n;
use super::settings_store::{DesktopLyricsStartup, ImmersiveViewMode};
use super::views::search::SearchSong;

/// 高频播放进度：service 低频推送锚点，UI 播放中用本地单调时钟外推。
///
/// 锚点只由 service 的进度帧更新；外推值只用于展示与交互，不会写回锚点。
/// 单独放在一个 Entity 里，让进度只失效真正显示进度的视图，
/// 避免 `SharedState` 的变更连带整棵 AppShell 每帧重建。
#[derive(Clone, Copy, Debug)]
pub struct ProgressState {
    /// service 上报的锚点位置；只由进度帧更新，不会被本地外推改写。
    position: Duration,
    /// 本地展示/交互时钟的基准位置：平时跟随锚点，进入暂停时冻结为最后外推值，
    /// 这样暂停不依赖状态帧与锚点帧的到达顺序，也不会把旧锚点闪回一帧。
    display_base: Duration,
    duration: Duration,
    /// 最近一次锚点更新或外推基准重置的单调时刻。
    updated_at: Instant,
    /// 上一次同步的“可本地外推”门控；用于识别恢复播放边界并重置基准。
    extrapolating: bool,
}

impl Default for ProgressState {
    fn default() -> Self {
        Self {
            position: Duration::ZERO,
            display_base: Duration::ZERO,
            duration: Duration::ZERO,
            updated_at: Instant::now(),
            extrapolating: false,
        }
    }
}

impl ProgressState {
    pub fn new() -> Self {
        Self::default()
    }

    /// service 上报的锚点位置；只由进度帧更新，不会被本地外推改写。
    pub fn anchor_position(&self) -> Duration {
        self.position
    }

    pub fn duration(&self) -> Duration {
        self.duration
    }

    /// 同步“当前是否应本地外推”（播放中且未处于恢复显示态）。
    ///
    /// 从非外推态进入外推态（恢复播放 / 恢复显示结束）时，把时间基准重置到
    /// `now`，避免用暂停前的旧锚点时间戳把位置一下子外推很远。
    /// 从外推态进入非外推态时，把最后的本地外推值冻结为展示基准：暂停瞬间
    /// 即使 `StateChanged(Paused)` 先于进度锚点到达，也显示真实暂停位置，
    /// 随后的锚点帧会再校正 `display_base`。
    /// 返回门控是否发生变化。
    pub fn set_extrapolating(&mut self, extrapolating: bool, now: Instant) -> bool {
        if self.extrapolating == extrapolating {
            return false;
        }
        if extrapolating {
            self.updated_at = now;
        } else {
            self.display_base = self.extrapolated_position(now);
            self.updated_at = now;
        }
        self.extrapolating = extrapolating;
        true
    }

    /// 纯位置计算：恢复显示优先；播放中按本地时钟外推并夹取 duration；
    /// 其余状态冻结在最近展示基准。
    pub fn position_at(&self, playing: bool, restored: Option<Duration>, now: Instant) -> Duration {
        if let Some(restored) = restored {
            return restored;
        }
        if playing {
            self.extrapolated_position(now)
        } else {
            self.display_base
        }
    }

    /// 播放中的本地外推位置：展示基准 + 距基准更新的经过时间，夹取到非零 duration。
    pub fn extrapolated_position(&self, now: Instant) -> Duration {
        let elapsed = now.saturating_duration_since(self.updated_at);
        let estimated = self.display_base.saturating_add(elapsed);
        if self.duration.is_zero() {
            estimated
        } else {
            estimated.min(self.duration)
        }
    }

    /// 展示/交互用当前位置：拖动预览 > 恢复位置 > 播放中本地外推 > 锚点。
    pub fn display_position(&self, shared: &SharedState) -> Duration {
        self.display_position_at(shared, Instant::now())
    }

    /// 带显式时钟的展示/交互位置计算，便于单元测试。
    pub fn display_position_at(&self, shared: &SharedState, now: Instant) -> Duration {
        if let Some((_, target)) = shared.scrub_preview() {
            return target;
        }
        let player = shared.player();
        self.position_at(player.progress_running(), player.restored_progress(), now)
    }

    /// 返回本次事件是否真的改变了进度值；调用方据此决定是否 notify。
    /// 锚点事件即使位置值相同也会重置外推基准。
    pub fn apply(&mut self, event: &PlayerControllerEvent) -> bool {
        self.apply_at(event, Instant::now())
    }

    fn apply_at(&mut self, event: &PlayerControllerEvent, now: Instant) -> bool {
        match event {
            PlayerControllerEvent::PositionChanged { position } => {
                let changed = self.position != *position;
                self.position = *position;
                // 新锚点是权威位置：覆盖暂停时冻结的本地外推基准（含暂停期间 seek）。
                self.display_base = *position;
                self.updated_at = now;
                changed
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    Artists,
    Playlists,
    Users,
}

pub const SEARCH_PAGE_SONGS: usize = 8;
pub const SEARCH_PAGE_ALBUMS: usize = 10;
pub const SEARCH_PAGE_ARTISTS: usize = 12;
pub const SEARCH_PAGE_PLAYLISTS: usize = 12;
pub const SEARCH_PAGE_USERS: usize = 12;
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
    Queue,
    RecentlyPlayed,
    Albums,
    Favorites,
    Discover,
    Charts,
    Chart,
    NewReleases,
    PlaylistSquare,
    Search,
    Profile,
    Playlist,
    Artist,
    User,
    Login,
}

/// 艺人页的历史身份：名字与头像只用于跳转瞬间占位，真实资料仍由详情接口给出。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtistRef {
    pub id: u64,
    pub name: String,
    pub avatar_url: String,
}

/// 艺人页的三个区块；切换不进入全局导航历史。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArtistTab {
    #[default]
    Songs,
    Albums,
    Mvs,
}

impl ArtistTab {
    pub fn index(self) -> usize {
        match self {
            Self::Songs => 0,
            Self::Albums => 1,
            Self::Mvs => 2,
        }
    }

    pub fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Albums,
            2 => Self::Mvs,
            _ => Self::Songs,
        }
    }
}

/// 用户页的历史身份：昵称与头像只用于跳转瞬间占位，真实资料仍由详情接口给出。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserRef {
    pub uid: u64,
    pub nickname: String,
    pub avatar_url: String,
}

/// 用户页的三个区块；切换不进入全局导航历史。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UserTab {
    #[default]
    Playlists,
    Following,
    Followers,
}

impl UserTab {
    pub fn index(self) -> usize {
        match self {
            Self::Playlists => 0,
            Self::Following => 1,
            Self::Followers => 2,
        }
    }

    pub fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Following,
            2 => Self::Followers,
            _ => Self::Playlists,
        }
    }
}

/// 详情页的数据源：歌单与专辑共用同一套曲目视图，只是取详情的接口不同。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CollectionKind {
    Playlist,
    Album,
}

/// 封面卡触发的当前播放合集身份；只在 service 进程存活期间保存。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionIdentity {
    pub kind: CollectionKind,
    pub id: u64,
}

/// 详情页底部按可见性懒加载的区块。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LazySection {
    PlaylistSimilarSongs,
    AlbumRelated,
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

/// 榜单详情页的历史身份：榜单 ID 与列表接口给出的展示字段。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChartRef {
    pub id: u64,
    pub name: String,
    pub cover_url: String,
    pub update_frequency: String,
}

/// 主窗口的导航目标：每个页面只携带自己需要的数据，非法组合无法构造。
#[derive(Clone, Debug, PartialEq)]
pub(super) enum View {
    Home,
    Queue,
    RecentlyPlayed,
    Albums,
    Favorites,
    Discover,
    Charts,
    Chart(ChartRef),
    NewReleases,
    PlaylistSquare,
    Search,
    Profile,
    Playlist(CollectionRef),
    Artist(ArtistRef),
    User(UserRef),
    Login,
}

impl View {
    /// 渲染分派与首屏加载使用的页面标签。
    pub(super) fn page(&self) -> NavPage {
        match self {
            Self::Home => NavPage::Home,
            Self::Queue => NavPage::Queue,
            Self::RecentlyPlayed => NavPage::RecentlyPlayed,
            Self::Albums => NavPage::Albums,
            Self::Favorites => NavPage::Favorites,
            Self::Discover => NavPage::Discover,
            Self::Charts => NavPage::Charts,
            Self::Chart(_) => NavPage::Chart,
            Self::NewReleases => NavPage::NewReleases,
            Self::PlaylistSquare => NavPage::PlaylistSquare,
            Self::Search => NavPage::Search,
            Self::Profile => NavPage::Profile,
            Self::Playlist(_) => NavPage::Playlist,
            Self::Artist(_) => NavPage::Artist,
            Self::User(_) => NavPage::User,
            Self::Login => NavPage::Login,
        }
    }

    pub(super) fn chart(&self) -> Option<&ChartRef> {
        match self {
            Self::Chart(chart) => Some(chart),
            _ => None,
        }
    }

    pub(super) fn playlist(&self) -> Option<&CollectionRef> {
        match self {
            Self::Playlist(collection) => Some(collection),
            _ => None,
        }
    }

    pub(super) fn playlist_id(&self) -> Option<u64> {
        self.playlist().map(|collection| collection.id)
    }

    pub(super) fn playlist_kind(&self) -> CollectionKind {
        self.playlist()
            .map_or(CollectionKind::Playlist, |collection| collection.kind)
    }

    pub(super) fn playlist_cover(&self) -> &str {
        self.playlist()
            .map_or("", |collection| collection.cover_url.as_str())
    }

    pub(super) fn playlist_name(&self) -> &str {
        self.playlist()
            .map_or("", |collection| collection.name.as_str())
    }

    pub(super) fn artist(&self) -> Option<&ArtistRef> {
        match self {
            Self::Artist(artist) => Some(artist),
            _ => None,
        }
    }

    pub(super) fn artist_id(&self) -> Option<u64> {
        self.artist().map(|artist| artist.id)
    }

    pub(super) fn artist_name(&self) -> &str {
        self.artist().map_or("", |artist| artist.name.as_str())
    }

    pub(super) fn artist_avatar(&self) -> &str {
        self.artist()
            .map_or("", |artist| artist.avatar_url.as_str())
    }

    pub(super) fn user(&self) -> Option<&UserRef> {
        match self {
            Self::User(user) => Some(user),
            _ => None,
        }
    }

    pub(super) fn user_id(&self) -> Option<u64> {
        self.user().map(|user| user.uid)
    }

    pub(super) fn user_name(&self) -> &str {
        self.user().map_or("", |user| user.nickname.as_str())
    }

    pub(super) fn user_avatar(&self) -> &str {
        self.user().map_or("", |user| user.avatar_url.as_str())
    }
}

impl NavPage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Queue => "Playing Queue",
            Self::RecentlyPlayed => "Recently Played",
            Self::Albums => "Albums",
            Self::Favorites => "My Likes",
            Self::Discover => "Discover",
            Self::Charts => "Charts",
            Self::Chart => "Chart",
            Self::NewReleases => "New Releases",
            Self::PlaylistSquare => "Playlist Square",
            Self::Search => "Search",
            Self::Profile => "Account",
            Self::Playlist => "Playlists",
            Self::Artist => "Artist",
            Self::User => "User",
            Self::Login => "Login",
        }
    }
}

/// Discover 页当前选中的场景：每日推荐或某个真实曲风。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DiscoverTab {
    #[default]
    Daily,
    Style {
        tag_id: u64,
        name: String,
    },
}

/// 最近一次播放失败：消息只用于日志与调试，类别供 UI 本地化提示。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaybackFailure {
    message: String,
    kind: PlaybackFailureKind,
}

impl PlaybackFailure {
    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn kind(&self) -> PlaybackFailureKind {
        self.kind
    }
}

#[derive(Clone, Debug)]
pub struct PlayerSnapshot {
    state: PlaybackState,
    song_id: Option<u64>,
    track: Option<TrackInfo>,
    repeat: RepeatMode,
    shuffle: bool,
    /// 当前播放地址是否为试听片段。
    trial: bool,
    /// 通过封面卡启动的当前合集；与播放状态分开保存，暂停/结束后仍可用于同一合集交互。
    playing_collection: Option<CollectionIdentity>,
    /// 控制器的唯一队列顺序（随机播放时为实际播放顺序）。
    queue_ids: Arc<Vec<u64>>,
    /// 与 `queue_ids` 同步的成员集合，供队列详情裁剪复用。
    queue_id_set: Arc<HashSet<u64>>,
    /// 歌词用 Arc 持有，视图克隆快照时不复制整份歌词表。
    lyric: Arc<Lyric>,
    /// 歌词生命周期；`lyric` 是它在 `Ready` 时的快照。
    lyric_state: LyricState,
    /// 最近一次播放失败；新的非失败 `StateChanged` 会清除它。
    failure: Option<PlaybackFailure>,
    /// 启动恢复出的桌面歌词播放位置：上次关闭前正在播放且恢复点仍有效时为
    /// `Some(position)`，仅 service 侧 OSD 使用，不投影到 IPC。
    restored_progress: Option<Duration>,
    /// 低频状态的单调版本号；IPC 用它跳过重复快照。
    revision: u64,
}

impl PlayerSnapshot {
    pub fn new() -> Self {
        Self {
            state: PlaybackState::Idle,
            song_id: None,
            track: None,
            repeat: RepeatMode::All,
            shuffle: false,
            trial: false,
            playing_collection: None,
            queue_ids: Arc::new(Vec::new()),
            queue_id_set: Arc::new(HashSet::new()),
            lyric: Arc::new(Lyric::default()),
            lyric_state: LyricState::Empty,
            failure: None,
            restored_progress: None,
            revision: 0,
        }
    }

    pub fn state(&self) -> &PlaybackState {
        &self.state
    }

    /// 播放中且未被恢复显示覆盖：进度应随本地单调时钟推进。
    pub fn progress_running(&self) -> bool {
        self.state.is_playing() && self.restored_progress.is_none()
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

    pub fn trial(&self) -> bool {
        self.trial
    }

    /// 最近一次从封面卡启动的合集身份；不判断当前是否仍处于播放态。
    pub fn playing_collection(&self) -> Option<CollectionIdentity> {
        self.playing_collection
    }

    /// 仅当当前歌曲处于播放或加载状态时，才把合集身份报告为“正在播放合集”。
    pub fn active_playing_collection(&self) -> Option<CollectionIdentity> {
        let active = self.song_id.is_some()
            && (self.state.is_playing() || matches!(self.state, PlaybackState::Loading));
        active.then_some(self.playing_collection).flatten()
    }

    /// 写入合集身份；返回快照是否真正变化，供 IPC 版本号推进。
    pub(crate) fn set_playing_collection(
        &mut self,
        collection: Option<CollectionIdentity>,
    ) -> bool {
        if self.playing_collection == collection {
            return false;
        }
        self.playing_collection = collection;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn queue_ids(&self) -> &[u64] {
        &self.queue_ids
    }

    /// 廉价共享当前队列顺序，供 IPC 快照复用同一个 Arc。
    pub fn queue_ids_arc(&self) -> Arc<Vec<u64>> {
        Arc::clone(&self.queue_ids)
    }

    pub fn queue_id_set(&self) -> &Arc<HashSet<u64>> {
        &self.queue_id_set
    }

    pub fn lyric(&self) -> &Lyric {
        &self.lyric
    }

    pub fn lyric_state(&self) -> &LyricState {
        &self.lyric_state
    }

    /// 最近一次播放失败；没有失败或已被后续状态清除时为 `None`。
    pub fn failure(&self) -> Option<&PlaybackFailure> {
        self.failure.as_ref()
    }

    /// 恢复显示用的播放位置；仅在上次关闭前正在播放且恢复点仍有效时为 `Some`。
    pub fn restored_progress(&self) -> Option<Duration> {
        self.restored_progress
    }

    /// 给渲染子实体一份廉价句柄，避免持有整个 SharedState 的借用跨越动画。
    pub fn lyric_arc(&self) -> Arc<Lyric> {
        self.lyric.clone()
    }

    /// 应用 IPC 快照里的显式歌词状态，作为事件重放之后的最终真值。
    pub(crate) fn apply_lyric_snapshot(
        &mut self,
        song_id: Option<u64>,
        lyric_state: LyricState,
    ) -> bool {
        if self.song_id == song_id && self.lyric_state == lyric_state {
            return false;
        }
        self.song_id = song_id;
        self.lyric = match &lyric_state {
            LyricState::Ready(lyric) => lyric.clone(),
            LyricState::Loading | LyricState::Empty | LyricState::Failed(_) => {
                Arc::new(Lyric::default())
            }
        };
        self.lyric_state = lyric_state;
        if song_id.is_none() {
            self.trial = false;
        }
        self.revision = self.revision.wrapping_add(1);
        true
    }

    /// 低频状态的单调版本号；只在 `apply` 真正改动快照时自增。
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// 播放控制器的唯一事件入口；返回快照是否真正发生变化。
    /// 高频进度由 ProgressState 承担，音量由 VolumeState 承担，都不写入低频快照。
    pub fn apply(&mut self, event: PlayerControllerEvent) -> bool {
        match event {
            PlayerControllerEvent::StateChanged { state } => {
                // 状态变化本身不清除失败：GStreamer 报错后还会发 Idle/Loading 等收尾状态，
                // 若在这里清除，失败提示可能在状态桥采样前就消失。新一次播放尝试由
                // `CurrentSongChanged` 负责清除。
                if self.state == state {
                    return false;
                }
                self.state = state;
            }
            PlayerControllerEvent::CurrentSongChanged { song_id } => {
                // 新的播放尝试会取代上一次失败，即使重复播放同一首歌也要允许再次提示。
                let failure_cleared = self.failure.take().is_some();
                let song_changed = self.song_id != song_id;
                if !song_changed && !failure_cleared {
                    // 已经有歌词时仍然要响应“切到无歌曲”的清理。
                    let no_visible_change = song_id.is_some()
                        || (self.lyric.lines().is_empty() && self.lyric_state == LyricState::Empty);
                    if no_visible_change {
                        return false;
                    }
                }
                self.song_id = song_id;
                // 新 URL 回来之前不能保留上一首的试听标记。
                if song_changed || song_id.is_none() {
                    self.trial = false;
                }
                if song_id.is_none() {
                    self.lyric = Arc::new(Lyric::default());
                    self.lyric_state = LyricState::Empty;
                }
            }
            PlayerControllerEvent::TrialChanged { is_trial } => {
                if self.trial == is_trial {
                    return false;
                }
                self.trial = is_trial;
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
            PlayerControllerEvent::RestoredProgressChanged { position } => {
                if self.restored_progress == position {
                    return false;
                }
                self.restored_progress = position;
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
                self.queue_id_set = Arc::new(song_ids.iter().copied().collect());
                self.queue_ids = song_ids;
            }
            // 队列末尾只是通知播放循环是否切歌，本身不改变展示状态。
            PlayerControllerEvent::EndOfQueue { .. } => return false,
            PlayerControllerEvent::Failed { message, kind } => {
                if self
                    .failure
                    .as_ref()
                    .is_some_and(|failure| failure.message == message && failure.kind == kind)
                {
                    return false;
                }
                self.failure = Some(PlaybackFailure { message, kind });
            }
        }
        self.revision = self.revision.wrapping_add(1);
        true
    }
}

/// 主窗口全部滚动位置。
///
/// 这些句柄只承载布局偏移，不参与账号失效；分组后让 AppShell 的根字段只保留
/// 页面级状态，滚动与分页任务各自归位。
pub(super) struct ScrollHandles {
    pub(super) content_scroll: gpui::ScrollHandle,
    pub(super) description_scroll: gpui::ScrollHandle,
    pub(super) fullscreen_overlay_scroll: gpui::ScrollHandle,
    pub(super) home_recent_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) home_album_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) discover_playlist_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) new_releases_album_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) new_releases_song_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) square_playlist_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) library_album_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) library_song_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) liked_song_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) playlist_song_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) chart_song_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) playlist_similar_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) album_related_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) queue_song_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) search_song_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) search_album_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) search_artist_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) search_playlist_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) search_user_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) artist_song_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) artist_album_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) user_playlist_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) user_following_scroll: gpui::base::VirtualListScrollHandle,
    pub(super) user_followers_scroll: gpui::base::VirtualListScrollHandle,
}

impl ScrollHandles {
    pub(super) fn new() -> Self {
        Self {
            content_scroll: gpui::ScrollHandle::new(),
            description_scroll: gpui::ScrollHandle::new(),
            fullscreen_overlay_scroll: gpui::ScrollHandle::new(),
            home_recent_scroll: gpui::base::VirtualListScrollHandle::new(),
            home_album_scroll: gpui::base::VirtualListScrollHandle::new(),
            discover_playlist_scroll: gpui::base::VirtualListScrollHandle::new(),
            new_releases_album_scroll: gpui::base::VirtualListScrollHandle::new(),
            new_releases_song_scroll: gpui::base::VirtualListScrollHandle::new(),
            square_playlist_scroll: gpui::base::VirtualListScrollHandle::new(),
            library_album_scroll: gpui::base::VirtualListScrollHandle::new(),
            library_song_scroll: gpui::base::VirtualListScrollHandle::new(),
            liked_song_scroll: gpui::base::VirtualListScrollHandle::new(),
            playlist_song_scroll: gpui::base::VirtualListScrollHandle::new(),
            chart_song_scroll: gpui::base::VirtualListScrollHandle::new(),
            playlist_similar_scroll: gpui::base::VirtualListScrollHandle::new(),
            album_related_scroll: gpui::base::VirtualListScrollHandle::new(),
            queue_song_scroll: gpui::base::VirtualListScrollHandle::new(),
            search_song_scroll: gpui::base::VirtualListScrollHandle::new(),
            search_album_scroll: gpui::base::VirtualListScrollHandle::new(),
            search_artist_scroll: gpui::base::VirtualListScrollHandle::new(),
            search_playlist_scroll: gpui::base::VirtualListScrollHandle::new(),
            search_user_scroll: gpui::base::VirtualListScrollHandle::new(),
            artist_song_scroll: gpui::base::VirtualListScrollHandle::new(),
            artist_album_scroll: gpui::base::VirtualListScrollHandle::new(),
            user_playlist_scroll: gpui::base::VirtualListScrollHandle::new(),
            user_following_scroll: gpui::base::VirtualListScrollHandle::new(),
            user_followers_scroll: gpui::base::VirtualListScrollHandle::new(),
        }
    }
}

/// 主窗口发起的后台请求句柄。
///
/// 保持“新的赋值即取消旧任务”的现状语义；这里只做字段归拢，
/// 不改变每个任务自身的 revision/代际判断。
pub(super) struct Tasks {
    /// 队列页歌曲详情在途批次；完成后由调用方按 `is_ready` 清理。
    pub(super) queue_song_tasks: Vec<gpui::Task<()>>,
    /// 队列页详情失败冷却到期后的单次重绘任务。
    pub(super) queue_song_retry_task: Option<gpui::Task<()>>,
    pub(super) home_recent_task: gpui::Task<()>,
    pub(super) home_task: gpui::Task<()>,
    pub(super) library_task: gpui::Task<()>,
    /// 喜欢成员快照（`likelist`）。
    pub(super) liked_members_task: gpui::Task<()>,
    /// 收藏页首屏排序与详情。
    pub(super) liked_details_task: gpui::Task<()>,
    /// 收藏页滚动补页。
    pub(super) likes_task: gpui::Task<()>,
    pub(super) albums_task: gpui::Task<()>,
    pub(super) discover_task: gpui::Task<()>,
    pub(super) discover_tab_task: gpui::Task<()>,
    pub(super) discover_more_task: gpui::Task<()>,
    pub(super) charts_task: gpui::Task<()>,
    pub(super) chart_detail_task: gpui::Task<()>,
    pub(super) new_releases_albums_task: gpui::Task<()>,
    pub(super) new_releases_album_more_task: gpui::Task<()>,
    pub(super) new_releases_songs_task: gpui::Task<()>,
    pub(super) new_releases_mvs_task: gpui::Task<()>,
    pub(super) new_releases_mv_more_task: gpui::Task<()>,
    pub(super) square_task: gpui::Task<()>,
    pub(super) square_more_task: gpui::Task<()>,
    pub(super) playlists_task: gpui::Task<()>,
    pub(super) playlist_task: gpui::Task<()>,
    pub(super) playlist_similar_task: gpui::Task<()>,
    pub(super) album_related_task: gpui::Task<()>,
    /// 封面卡载入合集队列；独立于 `playlist_task`，不取消详情页加载。
    pub(super) collection_play_task: gpui::Task<()>,
    pub(super) favorite_task: gpui::Task<()>,
    pub(super) playlist_favorite_task: gpui::Task<()>,
    pub(super) album_favorite_task: gpui::Task<()>,
    pub(super) artist_detail_task: gpui::Task<()>,
    pub(super) artist_songs_task: gpui::Task<()>,
    pub(super) artist_albums_task: gpui::Task<()>,
    pub(super) artist_mvs_task: gpui::Task<()>,
    pub(super) user_detail_task: gpui::Task<()>,
    pub(super) user_playlists_task: gpui::Task<()>,
    pub(super) user_following_task: gpui::Task<()>,
    pub(super) user_followers_task: gpui::Task<()>,
}

impl Tasks {
    pub(super) fn new() -> Self {
        Self {
            queue_song_tasks: Vec::new(),
            queue_song_retry_task: None,
            home_recent_task: gpui::Task::ready(()),
            home_task: gpui::Task::ready(()),
            library_task: gpui::Task::ready(()),
            liked_members_task: gpui::Task::ready(()),
            liked_details_task: gpui::Task::ready(()),
            likes_task: gpui::Task::ready(()),
            albums_task: gpui::Task::ready(()),
            discover_task: gpui::Task::ready(()),
            discover_tab_task: gpui::Task::ready(()),
            discover_more_task: gpui::Task::ready(()),
            charts_task: gpui::Task::ready(()),
            chart_detail_task: gpui::Task::ready(()),
            new_releases_albums_task: gpui::Task::ready(()),
            new_releases_album_more_task: gpui::Task::ready(()),
            new_releases_songs_task: gpui::Task::ready(()),
            new_releases_mvs_task: gpui::Task::ready(()),
            new_releases_mv_more_task: gpui::Task::ready(()),
            square_task: gpui::Task::ready(()),
            square_more_task: gpui::Task::ready(()),
            playlists_task: gpui::Task::ready(()),
            playlist_task: gpui::Task::ready(()),
            playlist_similar_task: gpui::Task::ready(()),
            album_related_task: gpui::Task::ready(()),
            collection_play_task: gpui::Task::ready(()),
            favorite_task: gpui::Task::ready(()),
            playlist_favorite_task: gpui::Task::ready(()),
            album_favorite_task: gpui::Task::ready(()),
            artist_detail_task: gpui::Task::ready(()),
            artist_songs_task: gpui::Task::ready(()),
            artist_albums_task: gpui::Task::ready(()),
            artist_mvs_task: gpui::Task::ready(()),
            user_detail_task: gpui::Task::ready(()),
            user_playlists_task: gpui::Task::ready(()),
            user_following_task: gpui::Task::ready(()),
            user_followers_task: gpui::Task::ready(()),
        }
    }
}

/// 预览提示（Toast）的文本、可见性与自动隐藏任务。
pub(super) struct ToastState {
    pub(super) message: Option<String>,
    pub(super) visible: bool,
    pub(super) task: gpui::Task<()>,
}

impl ToastState {
    pub(super) fn new() -> Self {
        Self {
            message: None,
            visible: false,
            task: gpui::Task::ready(()),
        }
    }
}

/// 已知的新版本；设置页版本行与“查看更新”入口共用。
#[derive(Clone, Debug)]
pub(super) struct UpdateNotice {
    pub(super) version: String,
    pub(super) url: String,
}

/// 首次打开设置页时才创建的控件与订阅。
///
/// 这些控件只在 Profile 页使用，却需要在启动时创建大量 `SelectState` /
/// `SliderState` / 颜色选择器；延迟到首次进入设置页可减少首帧耗时与常驻内存。
/// 订阅随控件一起保存，保证首次创建后的交互与常驻控件完全一致。
pub(super) struct SettingsPageControls {
    pub(super) theme_select: Entity<SelectState<SearchableVec<i18n::ChoiceItem<ThemeChoice>>>>,
    pub(super) tray_theme_select: Entity<SelectState<SearchableVec<i18n::ChoiceItem<ThemeChoice>>>>,
    pub(super) lyrics_theme_select:
        Entity<SelectState<SearchableVec<i18n::ChoiceItem<ThemeChoice>>>>,
    pub(super) close_action_select:
        Entity<SelectState<SearchableVec<i18n::ChoiceItem<CloseAction>>>>,
    pub(super) desktop_lyrics_startup_select:
        Entity<SelectState<SearchableVec<i18n::ChoiceItem<DesktopLyricsStartup>>>>,
    pub(super) immersive_view_mode_select:
        Entity<SelectState<SearchableVec<i18n::ChoiceItem<ImmersiveViewMode>>>>,
    pub(super) output_device_select: Entity<SelectState<SearchableVec<i18n::ChoiceItem<String>>>>,
    pub(super) locale_select:
        Entity<SelectState<SearchableVec<i18n::ChoiceItem<i18n::LocaleChoice>>>>,
    pub(super) load_more_select: Entity<SelectState<SearchableVec<i18n::ChoiceItem<bool>>>>,
    pub(super) audio_quality_select:
        Entity<SelectState<SearchableVec<i18n::ChoiceItem<AudioQuality>>>>,
    pub(super) transparency_slider: Entity<SliderState>,
    pub(super) window_radius_slider: Entity<SliderState>,
    pub(super) base_color_picker: Entity<ColorPickerState>,
    pub(super) active_color_picker: Entity<ColorPickerState>,
    pub(super) _subscriptions: Vec<Subscription>,
}

/// 设置页跨帧持有的全部交互状态与已应用的偏好。
pub(super) struct SettingsUiState {
    pub(super) settings: HashMap<&'static str, bool>,
    pub(super) desktop_lyrics_startup: DesktopLyricsStartup,
    pub(super) immersive_view_mode: ImmersiveViewMode,
    pub(super) theme_choice: ThemeChoice,
    pub(super) locale_choice: i18n::LocaleChoice,
    pub(super) tray_theme_choice: ThemeChoice,
    pub(super) applied_dark: Option<bool>,
    /// 已推送给桌面歌词的系统明暗（auto 主题的来源）。
    pub(super) applied_system_dark: Option<bool>,
    /// 设置页控件；`None` 表示用户尚未打开过设置页。
    pub(super) controls: Option<SettingsPageControls>,
    pub(super) audio_devices: Vec<AudioDevice>,
    /// 设备枚举推迟到首次打开设置页，并在后台线程执行，避免阻塞首帧渲染。
    pub(super) audio_devices_loaded: bool,
    /// 后台枚举进行中，用于避免重复发起。
    pub(super) audio_devices_loading: bool,
    /// 设备已返回，但下拉框选项要等下一次带 `Window` 的渲染才能填充。
    pub(super) audio_devices_pending_apply: bool,
    /// 后台枚举任务句柄；丢弃会取消任务。
    pub(super) audio_devices_task: gpui::Task<()>,
    pub(super) output_device: String,
    pub(super) load_more_on_scroll: bool,
    /// 播放音质；影响后续单曲播放地址请求。
    pub(super) audio_quality: AudioQuality,
    /// 主窗口圆角（逻辑像素，0..=20）；仅主窗口应用，关闭确认窗固定 16px。
    pub(super) window_radius: u16,
    pub(super) close_preference: CloseAction,
    /// 手动检查进行中：按钮显示“正在检查…”并禁用，防止重复点击。
    pub(super) update_checking: bool,
    /// 已知可用更新；None 表示当前没有可提示的新版本。
    pub(super) update_latest: Option<UpdateNotice>,
}

/// 首次打开登录页时才创建的输入控件与回车订阅。
///
/// 登录页默认展示二维码，邮箱/手机号输入框多数用户不会立即使用；延迟创建
/// 可避免主窗口启动时初始化这些 `InputState`。创建时使用当前语言占位符，
/// 后续语言切换由 `sync_locale_placeholders` 同步已存在的控件。
pub(super) struct LoginInputs {
    pub(super) account: Entity<InputState>,
    pub(super) password: Entity<InputState>,
    pub(super) code: Entity<InputState>,
    pub(super) _subscriptions: Vec<Subscription>,
}

/// 登录会话与登录页表单的全部状态。
///
/// 登录/登出/换号是同一失效边界；`reset()` 只恢复会话身份，
/// 缓存与页面数据的清理仍由 `clear_account_data` 负责。
pub(super) struct AuthSession {
    pub(super) auth_state: AuthState,
    /// 当前 cookie 是否来自可刷新的账号登录（二维码 cookie 不可刷新）。
    pub(super) session_refreshable: bool,
    /// 最小用户资料缓存；与 cookie 一起生效、一起清除。
    pub(super) profile_store: Option<ProfileStore>,
    pub(super) login_tab: LoginTab,
    pub(super) qr_status: QrStatus,
    pub(super) qr_key: String,
    pub(super) qr_image: Option<Arc<gpui::Image>>,
    pub(super) phone_code_mode: bool,
    pub(super) login_busy: bool,
    pub(super) captcha_sending: bool,
    pub(super) captcha_sent: bool,
    pub(super) login_error: Option<String>,
    pub(super) login_revision: u64,
    pub(super) captcha_revision: u64,
    /// 登录页输入框；`None` 表示用户尚未进入过登录页。
    pub(super) login_inputs: Option<LoginInputs>,
    /// 标题栏用户区的下拉菜单。
    pub(super) user_menu_open: bool,
    /// 退出登录的二次确认弹窗。
    pub(super) logout_confirm_open: bool,
    pub(super) qr_task: gpui::Task<()>,
    pub(super) login_task: gpui::Task<()>,
    pub(super) captcha_task: gpui::Task<()>,
    pub(super) restore_task: gpui::Task<()>,
}

impl AuthSession {
    /// 会话身份失效；不清登录页表单，与现有登出行为保持一致。
    pub(super) fn reset(&mut self) {
        self.auth_state = AuthState::SignedOut;
        self.session_refreshable = false;
    }
}

/// 首页三个区块与当前账号资料。
///
/// 三块数据各自持有加载状态，避免一处失败拖垮整页；
/// `revision` 用于丢弃账号切换前发出的旧响应。
pub(super) struct HomeState {
    pub(super) user: Option<UserProfile>,
    pub(super) user_state: HomeLoadState,
    pub(super) recent: Vec<Song>,
    pub(super) recent_state: HomeLoadState,
    pub(super) albums: Vec<CatalogAlbum>,
    pub(super) albums_state: HomeLoadState,
    pub(super) revision: u64,
}

impl HomeState {
    pub(super) fn reset(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.user = None;
        self.user_state = HomeLoadState::Idle;
        self.recent.clear();
        self.recent_state = HomeLoadState::Idle;
        self.albums.clear();
        self.albums_state = HomeLoadState::Idle;
    }
}

/// 曲目页（最近播放）数据与渐进渲染位置。
///
/// `last_list_scroll_load` 同时为图书馆/喜欢/详情列表的滚动展开提供节流，
/// 保持现有单一时钟的节流语义。
pub(super) struct LibraryState {
    pub(super) songs: Vec<Song>,
    pub(super) songs_state: HomeLoadState,
    pub(super) revision: u64,
    pub(super) visible: usize,
    pub(super) end_notice: bool,
    pub(super) last_list_scroll_load: Option<Instant>,
}

impl LibraryState {
    pub(super) fn reset(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.songs.clear();
        self.songs_state = HomeLoadState::Idle;
        self.visible = LIST_PAGE_STEP;
        self.end_notice = false;
        self.last_list_scroll_load = None;
    }
}

/// 收藏页：完整喜欢 ID 顺序与按游标展开的详情。
pub(super) struct LikedState {
    pub(super) song_ids: Vec<u64>,
    pub(super) songs: Vec<Song>,
    pub(super) song_cursor: usize,
    pub(super) more_loading: bool,
    pub(super) more_error: Option<String>,
    pub(super) last_load: Option<Instant>,
    pub(super) visible: usize,
    pub(super) end_notice: bool,
    /// 收藏页详情状态；心形与侧栏计数不依赖它。
    pub(super) state: HomeLoadState,
    /// 喜欢成员 ID 快照状态；心形、托盘与收藏计数只依赖这一份快照。
    pub(super) members_state: HomeLoadState,
    /// 每次详情加载/失效递增：丢弃该轮列表请求的旧回包。
    pub(super) revision: u64,
    /// 每次成员快照加载递增：丢弃该轮 `likelist` 的旧回包。
    pub(super) members_revision: u64,
    /// 收藏页详情是否在飞行中；成员快照与详情加载互不作废。
    pub(super) details_loading: bool,
    /// 只在账号切换时递增：旧账号的点赞回包据此丢弃。
    pub(super) epoch: u64,
    /// 本地点赞写入递增：早于它的列表快照不得覆盖新写入。
    pub(super) mutation_seq: u64,
    /// 当前播放曲目是否已收藏；仅在收藏同步点刷新，渲染期直接读取。
    pub(super) current_favorite: bool,
}

impl LikedState {
    pub(super) fn reset(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.members_revision = self.members_revision.wrapping_add(1);
        self.epoch = self.epoch.wrapping_add(1);
        self.song_ids.clear();
        self.current_favorite = false;
        self.songs.clear();
        self.song_cursor = 0;
        self.more_loading = false;
        self.more_error = None;
        self.last_load = None;
        self.visible = LIST_PAGE_STEP;
        self.end_notice = false;
        self.state = HomeLoadState::Idle;
        self.members_state = HomeLoadState::Idle;
        self.details_loading = false;
    }

    /// 本地记录一次点赞。
    ///
    /// 列表已就绪且能构造展示数据时，按服务端“最新在前”的顺序直接插入，
    /// 返回 `false` 表示无需重拉列表。列表未就绪或缺少展示数据时只记录 ID，
    /// 返回 `true` 让调用方按成员/详情状态补一次加载。
    pub(super) fn insert_local(&mut self, song_id: u64, song: Option<Song>) -> bool {
        if self.song_ids.contains(&song_id) {
            return false;
        }
        match song {
            Some(song) => {
                self.song_ids.insert(0, song_id);
                self.songs.insert(0, song);
                // 已展开前缀整体后移一位；游标与可见行同步 +1。
                self.song_cursor = (self.song_cursor + 1).min(self.song_ids.len());
                self.visible = self.visible.saturating_add(1);
                false
            }
            None => {
                // 只记录成员；游标不动，下一次补页会展开这首歌。
                self.song_ids.push(song_id);
                true
            }
        }
    }

    /// 本地移除一首喜欢的歌；移除已展开前缀里的 ID 时同步回退游标。
    pub(super) fn remove_local(&mut self, song_id: u64) {
        if let Some(index) = self.song_ids.iter().position(|id| *id == song_id) {
            self.song_ids.remove(index);
            if index < self.song_cursor {
                self.song_cursor = self.song_cursor.saturating_sub(1);
            }
        }
        self.songs.retain(|song| song.id() != song_id);
    }

    /// 依据当前喜欢集合重算并保存 `song_id` 的收藏态，返回结果。
    pub(super) fn refresh_current_favorite(&mut self, song_id: Option<u64>) -> bool {
        let favorite = favorite_for(song_id, &self.song_ids);
        self.current_favorite = favorite;
        favorite
    }

    /// 当前播放曲目的收藏态；供渲染路径 O(1) 读取。
    pub(super) fn current_favorite(&self) -> bool {
        self.current_favorite
    }
}

/// 歌单/专辑详情页的曲目分页状态。
///
/// `meta` 只属于歌单详情；专辑详情使用同页的 `album_detail.meta`。
pub(super) struct PlaylistDetailState {
    pub(super) songs: Vec<Song>,
    pub(super) song_ids: Vec<u64>,
    pub(super) similar_songs: Vec<Song>,
    pub(super) similar_state: HomeLoadState,
    pub(super) meta: PlaylistMeta,
    pub(super) song_cursor: usize,
    pub(super) more_loading: bool,
    pub(super) more_error: Option<String>,
    pub(super) end_notice: bool,
    pub(super) last_scroll_load: Option<Instant>,
    pub(super) visible: usize,
    pub(super) detail_state: HomeLoadState,
    pub(super) revision: u64,
}

impl PlaylistDetailState {
    pub(super) fn reset(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.songs.clear();
        self.song_ids.clear();
        self.similar_songs.clear();
        self.similar_state = HomeLoadState::Idle;
        self.meta = PlaylistMeta::default();
        self.song_cursor = 0;
        self.more_loading = false;
        self.more_error = None;
        self.end_notice = false;
        self.last_scroll_load = None;
        self.visible = LIST_PAGE_STEP;
        self.detail_state = HomeLoadState::Idle;
    }
}

/// Discover 页：Hero 曲目、场景曲风、推荐歌单与各自的加载/错误状态。
pub(super) struct DiscoverState {
    pub(super) hero_songs: Vec<Song>,
    /// 当前 Hero 曲目 ID 集合；Hero 数据变更时同步更新，避免每次渲染重新构建。
    pub(super) hero_id_set: HashSet<u64>,
    pub(super) playlists: Vec<CatalogPlaylist>,
    pub(super) style_tags: Rc<Vec<(u64, String)>>,
    pub(super) hero_state: HomeLoadState,
    pub(super) playlists_state: HomeLoadState,
    pub(super) revision: u64,
    /// 曲风标签的代际；切换场景不递增，避免取消仍在加载的辅助区块。
    pub(super) aux_revision: u64,
    pub(super) tab: DiscoverTab,
    pub(super) hero_cursor: u64,
    pub(super) hero_has_more: bool,
    pub(super) playlist_cursor: u64,
    pub(super) playlist_before: u64,
    pub(super) playlists_has_more: bool,
    pub(super) playlists_loading: bool,
    pub(super) playlists_notice: Option<String>,
}

impl Default for DiscoverState {
    fn default() -> Self {
        Self {
            hero_songs: Vec::new(),
            hero_id_set: HashSet::new(),
            playlists: Vec::new(),
            style_tags: Rc::new(Vec::new()),
            hero_state: HomeLoadState::Idle,
            playlists_state: HomeLoadState::Idle,
            revision: 0,
            aux_revision: 0,
            tab: DiscoverTab::Daily,
            hero_cursor: 0,
            hero_has_more: false,
            playlist_cursor: 0,
            playlist_before: 0,
            playlists_has_more: false,
            playlists_loading: false,
            playlists_notice: None,
        }
    }
}

/// 排行榜页：按接口分类分组的榜单列表与加载状态。
pub(super) struct ChartsState {
    pub(super) groups: Vec<CatalogChartGroup>,
    pub(super) state: HomeLoadState,
    pub(super) revision: u64,
}

impl Default for ChartsState {
    fn default() -> Self {
        Self {
            groups: Vec::new(),
            state: HomeLoadState::Idle,
            revision: 0,
        }
    }
}

/// 榜单详情页：当前榜单身份、歌单元信息与完整曲目。
pub(super) struct ChartDetailState {
    pub(super) chart: Option<ChartRef>,
    pub(super) meta: PlaylistMeta,
    pub(super) song_ids: Vec<u64>,
    pub(super) songs: Vec<Song>,
    pub(super) state: HomeLoadState,
    pub(super) revision: u64,
}

impl Default for ChartDetailState {
    fn default() -> Self {
        Self {
            chart: None,
            meta: PlaylistMeta::default(),
            song_ids: Vec::new(),
            songs: Vec::new(),
            state: HomeLoadState::Idle,
            revision: 0,
        }
    }
}

/// 新发行页的三个内容 tab；切换不进入全局导航历史。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NewReleasesTab {
    #[default]
    Albums,
    Songs,
    Mvs,
}

impl NewReleasesTab {
    pub fn index(self) -> usize {
        match self {
            Self::Albums => 0,
            Self::Songs => 1,
            Self::Mvs => 2,
        }
    }

    pub fn from_index(index: usize) -> Self {
        match index {
            1 => Self::Songs,
            2 => Self::Mvs,
            _ => Self::Albums,
        }
    }
}

/// 新发行页的地区选项；新碟/新歌使用华语等，MV 使用内地/港台等。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NewReleaseRegion {
    #[default]
    All,
    Chinese,
    Mainland,
    Gangtai,
    Western,
    Korean,
    Japanese,
}

/// 新碟 tab 的排序周期。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NewReleasePeriod {
    #[default]
    Latest,
    WeekHot,
    MonthHot,
}

/// 新发行页：新碟、新歌、新 MV 三块各自保留数据、地区、分页与加载状态。
pub(super) struct NewReleasesState {
    pub(super) tab: NewReleasesTab,
    pub(super) album_region: NewReleaseRegion,
    pub(super) song_region: NewReleaseRegion,
    pub(super) mv_region: NewReleaseRegion,
    pub(super) album_period: NewReleasePeriod,
    pub(super) albums: Vec<CatalogAlbum>,
    pub(super) albums_state: HomeLoadState,
    pub(super) album_offset: u32,
    pub(super) albums_has_more: bool,
    pub(super) albums_loading_more: bool,
    pub(super) albums_notice: Option<String>,
    pub(super) albums_revision: u64,
    pub(super) songs: Vec<Song>,
    pub(super) songs_state: HomeLoadState,
    pub(super) songs_revision: u64,
    pub(super) mvs: Vec<ArtistMv>,
    pub(super) mvs_state: HomeLoadState,
    pub(super) mv_offset: u32,
    pub(super) mvs_has_more: bool,
    pub(super) mvs_loading_more: bool,
    pub(super) mvs_notice: Option<String>,
    pub(super) mvs_revision: u64,
}

impl Default for NewReleasesState {
    fn default() -> Self {
        Self {
            tab: NewReleasesTab::Albums,
            album_region: NewReleaseRegion::All,
            song_region: NewReleaseRegion::All,
            mv_region: NewReleaseRegion::All,
            album_period: NewReleasePeriod::Latest,
            albums: Vec::new(),
            albums_state: HomeLoadState::Idle,
            album_offset: 0,
            albums_has_more: false,
            albums_loading_more: false,
            albums_notice: None,
            albums_revision: 0,
            songs: Vec::new(),
            songs_state: HomeLoadState::Idle,
            songs_revision: 0,
            mvs: Vec::new(),
            mvs_state: HomeLoadState::Idle,
            mv_offset: 0,
            mvs_has_more: false,
            mvs_loading_more: false,
            mvs_notice: None,
            mvs_revision: 0,
        }
    }
}

impl NewReleasesState {
    pub(super) fn region_for_tab(&self, tab: NewReleasesTab) -> NewReleaseRegion {
        match tab {
            NewReleasesTab::Albums => self.album_region,
            NewReleasesTab::Songs => self.song_region,
            NewReleasesTab::Mvs => self.mv_region,
        }
    }

    pub(super) fn set_region_for_tab(&mut self, tab: NewReleasesTab, region: NewReleaseRegion) {
        match tab {
            NewReleasesTab::Albums => self.album_region = region,
            NewReleasesTab::Songs => self.song_region = region,
            NewReleasesTab::Mvs => self.mv_region = region,
        }
    }

    pub(super) fn reset(&mut self) {
        let albums_revision = self.albums_revision.wrapping_add(1);
        let songs_revision = self.songs_revision.wrapping_add(1);
        let mvs_revision = self.mvs_revision.wrapping_add(1);
        *self = Self {
            albums_revision,
            songs_revision,
            mvs_revision,
            ..Self::default()
        };
    }
}

/// 歌单广场：分类树、当前筛选与首屏/分页数据。
pub(super) struct SquareState {
    pub(super) categories: Vec<PlaylistCategory>,
    pub(super) categories_state: HomeLoadState,
    /// 选中的一级分类组名；为空表示选中「全部」。
    pub(super) category: Option<String>,
    /// 选中的二级标签。
    pub(super) tag: Option<String>,
    pub(super) playlists: Vec<CatalogPlaylist>,
    pub(super) state: HomeLoadState,
    pub(super) cursor: u64,
    pub(super) has_more: bool,
    pub(super) loading_more: bool,
    pub(super) notice: Option<String>,
    pub(super) revision: u64,
}

impl Default for SquareState {
    fn default() -> Self {
        Self {
            categories: Vec::new(),
            categories_state: HomeLoadState::Idle,
            category: None,
            tag: None,
            playlists: Vec::new(),
            state: HomeLoadState::Idle,
            cursor: 0,
            has_more: false,
            loading_more: false,
            notice: None,
            revision: 0,
        }
    }
}

impl SquareState {
    /// 回到「全部」筛选并清空列表与分页状态，保留已加载的分类树缓存。
    pub(super) fn reset_filter(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.category = None;
        self.tag = None;
        self.playlists.clear();
        self.state = HomeLoadState::Idle;
        self.cursor = 0;
        self.has_more = false;
        self.loading_more = false;
        self.notice = None;
    }

    /// 选中一级分类：只清空旧歌单并等待选择二级标签，不发起请求。
    pub(super) fn select_category(&mut self, name: String) {
        self.reset_filter();
        self.category = Some(name);
        self.state = HomeLoadState::Ready;
    }

    /// 选中二级标签：保留一级分类选中态。
    pub(super) fn select_tag(&mut self, tag: String) {
        self.revision = self.revision.wrapping_add(1);
        self.tag = Some(tag);
    }
}

impl DiscoverState {
    pub(super) fn set_hero_songs(&mut self, songs: Vec<Song>) {
        self.hero_id_set = songs.iter().map(Song::id).collect();
        self.hero_songs = songs;
    }

    pub(super) fn clear_hero_songs(&mut self) {
        self.hero_songs.clear();
        self.hero_id_set.clear();
    }

    pub(super) fn reset(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.aux_revision = self.aux_revision.wrapping_add(1);
        self.clear_hero_songs();
        self.playlists.clear();
        self.style_tags = Rc::new(Vec::new());
        self.hero_state = HomeLoadState::Idle;
        self.playlists_state = HomeLoadState::Idle;
        self.tab = DiscoverTab::Daily;
        self.hero_cursor = 0;
        self.hero_has_more = false;
        self.playlist_cursor = 0;
        self.playlist_before = 0;
        self.playlists_has_more = false;
        self.playlists_loading = false;
        self.playlists_notice = None;
    }
}

/// 专辑详情头部的发行信息、简介与动态计数。
pub(super) struct AlbumDetailState {
    pub(super) meta: AlbumDetail,
    pub(super) dynamic: Option<AlbumDynamic>,
    /// 专辑详情末尾的同艺人推荐；优先来自 `artist_album` 接口，失败时可由本地缓存兜底。
    pub(super) similar: Vec<CatalogAlbum>,
    pub(super) similar_state: HomeLoadState,
}

impl AlbumDetailState {
    pub(super) fn reset(&mut self) {
        self.meta = AlbumDetail::default();
        self.dynamic = None;
        self.similar.clear();
        self.similar_state = HomeLoadState::Idle;
    }
}

/// 单个 tab 的过滤结果缓存；关键词、列表版本或长度变化时失效。
struct ArtistFilterCache<T> {
    keyword: String,
    revision: u64,
    len: usize,
    items: Rc<Vec<T>>,
}

/// 艺人详情页三个 tab 独立的关键词与过滤结果缓存。
pub(super) struct ArtistSearchState {
    keywords: [String; 3],
    songs: RefCell<Option<ArtistFilterCache<Song>>>,
    albums: RefCell<Option<ArtistFilterCache<CatalogAlbum>>>,
    mvs: RefCell<Option<ArtistFilterCache<ArtistMv>>>,
}

impl ArtistSearchState {
    pub(super) fn new() -> Self {
        Self {
            keywords: std::array::from_fn(|_| String::new()),
            songs: RefCell::new(None),
            albums: RefCell::new(None),
            mvs: RefCell::new(None),
        }
    }

    fn keyword(&self, tab: ArtistTab) -> &str {
        self.keywords[tab.index()].as_str()
    }

    fn set_keyword(&mut self, tab: ArtistTab, keyword: String) {
        self.keywords[tab.index()] = keyword;
    }

    fn is_filtering(&self, tab: ArtistTab) -> bool {
        !self.keywords[tab.index()].trim().is_empty()
    }

    fn clear(&mut self) {
        for keyword in &mut self.keywords {
            keyword.clear();
        }
        *self.songs.get_mut() = None;
        *self.albums.get_mut() = None;
        *self.mvs.get_mut() = None;
    }

    fn invalidate(&mut self, tab: ArtistTab) {
        match tab {
            ArtistTab::Songs => *self.songs.get_mut() = None,
            ArtistTab::Albums => *self.albums.get_mut() = None,
            ArtistTab::Mvs => *self.mvs.get_mut() = None,
        }
    }
}

/// 关键词非空时按 `(keyword, revision, len)` 复用缓存，避免每帧克隆整张列表。
fn cached_filter<T, F>(
    cache: &RefCell<Option<ArtistFilterCache<T>>>,
    keyword: &str,
    revision: u64,
    len: usize,
    filter: F,
) -> Option<Rc<Vec<T>>>
where
    F: FnOnce(&str) -> Vec<T>,
{
    if keyword.trim().is_empty() {
        return None;
    }
    let mut slot = cache.borrow_mut();
    let fresh = slot.as_ref().is_some_and(|cached| {
        cached.keyword == keyword && cached.revision == revision && cached.len == len
    });
    if !fresh {
        *slot = Some(ArtistFilterCache {
            keyword: keyword.to_string(),
            revision,
            len,
            items: Rc::new(filter(keyword)),
        });
    }
    slot.as_ref().map(|cached| Rc::clone(&cached.items))
}

/// 规范化关键词：去掉首尾空白并转小写；纯空白视为不过滤。
fn normalized_filter_query(query: &str) -> Option<String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_lowercase())
    }
}

fn contains_ignoring_case(haystack: &str, needle_lower: &str) -> bool {
    haystack.to_lowercase().contains(needle_lower)
}

/// 过滤艺人热门单曲：匹配标题、艺人或专辑名；空白关键词返回全部。
pub(super) fn filter_artist_songs(songs: &[Song], query: &str) -> Vec<Song> {
    let Some(query) = normalized_filter_query(query) else {
        return songs.to_vec();
    };
    songs
        .iter()
        .filter(|song| {
            contains_ignoring_case(song.title(), &query)
                || contains_ignoring_case(song.artist(), &query)
                || contains_ignoring_case(song.album(), &query)
        })
        .cloned()
        .collect()
}

/// 过滤艺人专辑：匹配专辑名或艺人名；空白关键词返回全部。
pub(super) fn filter_artist_albums(albums: &[CatalogAlbum], query: &str) -> Vec<CatalogAlbum> {
    let Some(query) = normalized_filter_query(query) else {
        return albums.to_vec();
    };
    albums
        .iter()
        .filter(|album| {
            contains_ignoring_case(&album.name, &query)
                || contains_ignoring_case(&album.artist, &query)
        })
        .cloned()
        .collect()
}

/// 过滤艺人 MV：匹配 MV 名或艺人名；空白关键词返回全部。
pub(super) fn filter_artist_mvs(mvs: &[ArtistMv], query: &str) -> Vec<ArtistMv> {
    let Some(query) = normalized_filter_query(query) else {
        return mvs.to_vec();
    };
    mvs.iter()
        .filter(|mv| {
            contains_ignoring_case(&mv.name, &query)
                || contains_ignoring_case(&mv.artist_name, &query)
        })
        .cloned()
        .collect()
}

/// 艺人详情页：资料、三个可切换区块与各自的游标。
///
/// 每个区块独立保存加载状态，MV 失败不会影响单曲与专辑。
pub(super) struct ArtistDetailState {
    pub(super) meta: ArtistDetail,
    pub(super) meta_state: HomeLoadState,
    pub(super) songs: Vec<Song>,
    pub(super) songs_state: HomeLoadState,
    pub(super) song_offset: u32,
    pub(super) song_has_more: bool,
    pub(super) songs_more_loading: bool,
    pub(super) albums: Vec<CatalogAlbum>,
    pub(super) albums_state: HomeLoadState,
    pub(super) album_offset: u32,
    pub(super) album_has_more: bool,
    pub(super) albums_more_loading: bool,
    pub(super) mvs: Vec<ArtistMv>,
    pub(super) mvs_state: HomeLoadState,
    pub(super) mv_offset: u32,
    pub(super) mv_has_more: bool,
    pub(super) mvs_more_loading: bool,
    pub(super) tab: ArtistTab,
    pub(super) revision: u64,
    pub(super) search: ArtistSearchState,
}

impl ArtistDetailState {
    pub(super) fn new() -> Self {
        Self {
            meta: ArtistDetail::default(),
            meta_state: HomeLoadState::Idle,
            songs: Vec::new(),
            songs_state: HomeLoadState::Idle,
            song_offset: 0,
            song_has_more: false,
            songs_more_loading: false,
            albums: Vec::new(),
            albums_state: HomeLoadState::Idle,
            album_offset: 0,
            album_has_more: false,
            albums_more_loading: false,
            mvs: Vec::new(),
            mvs_state: HomeLoadState::Idle,
            mv_offset: 0,
            mv_has_more: false,
            mvs_more_loading: false,
            tab: ArtistTab::Songs,
            revision: 0,
            search: ArtistSearchState::new(),
        }
    }

    pub(super) fn reset(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.meta = ArtistDetail::default();
        self.meta_state = HomeLoadState::Idle;
        self.songs.clear();
        self.songs_state = HomeLoadState::Idle;
        self.song_offset = 0;
        self.song_has_more = false;
        self.songs_more_loading = false;
        self.albums.clear();
        self.albums_state = HomeLoadState::Idle;
        self.album_offset = 0;
        self.album_has_more = false;
        self.albums_more_loading = false;
        self.mvs.clear();
        self.mvs_state = HomeLoadState::Idle;
        self.mv_offset = 0;
        self.mv_has_more = false;
        self.mvs_more_loading = false;
        self.tab = ArtistTab::Songs;
        self.search.clear();
    }

    pub(super) fn clear_search(&mut self) {
        self.search.clear();
    }

    pub(super) fn search_keyword(&self, tab: ArtistTab) -> &str {
        self.search.keyword(tab)
    }

    pub(super) fn set_search_keyword(&mut self, tab: ArtistTab, keyword: String) {
        self.search.set_keyword(tab, keyword);
    }

    pub(super) fn is_search_filtering(&self, tab: ArtistTab) -> bool {
        self.search.is_filtering(tab)
    }

    pub(super) fn invalidate_search_cache(&mut self, tab: ArtistTab) {
        self.search.invalidate(tab);
    }

    pub(super) fn filtered_songs(&self) -> Option<Rc<Vec<Song>>> {
        let keyword = self.search.keyword(ArtistTab::Songs);
        cached_filter(
            &self.search.songs,
            keyword,
            self.revision,
            self.songs.len(),
            |query| filter_artist_songs(&self.songs, query),
        )
    }

    pub(super) fn filtered_albums(&self) -> Option<Rc<Vec<CatalogAlbum>>> {
        let keyword = self.search.keyword(ArtistTab::Albums);
        cached_filter(
            &self.search.albums,
            keyword,
            self.revision,
            self.albums.len(),
            |query| filter_artist_albums(&self.albums, query),
        )
    }

    pub(super) fn filtered_mvs(&self) -> Option<Rc<Vec<ArtistMv>>> {
        let keyword = self.search.keyword(ArtistTab::Mvs);
        cached_filter(
            &self.search.mvs,
            keyword,
            self.revision,
            self.mvs.len(),
            |query| filter_artist_mvs(&self.mvs, query),
        )
    }
}

/// 用户详情页：资料与歌单/关注/粉丝三个区块。
///
/// 每个区块独立保存加载状态，关注列表失败不影响歌单与粉丝。
pub(super) struct UserDetailState {
    pub(super) meta: UserDetail,
    pub(super) meta_state: HomeLoadState,
    pub(super) playlists: Vec<CatalogPlaylist>,
    pub(super) playlists_state: HomeLoadState,
    pub(super) playlist_offset: u32,
    pub(super) playlist_has_more: bool,
    pub(super) playlists_more_loading: bool,
    pub(super) following: Vec<UserSummary>,
    pub(super) following_state: HomeLoadState,
    pub(super) following_private: bool,
    pub(super) following_offset: u32,
    pub(super) following_has_more: bool,
    pub(super) following_more_loading: bool,
    pub(super) followers: Vec<UserSummary>,
    pub(super) followers_state: HomeLoadState,
    pub(super) followers_private: bool,
    pub(super) followers_offset: u32,
    pub(super) followers_has_more: bool,
    pub(super) followers_more_loading: bool,
    pub(super) tab: UserTab,
    pub(super) revision: u64,
}

impl UserDetailState {
    pub(super) fn new() -> Self {
        Self {
            meta: UserDetail::default(),
            meta_state: HomeLoadState::Idle,
            playlists: Vec::new(),
            playlists_state: HomeLoadState::Idle,
            playlist_offset: 0,
            playlist_has_more: false,
            playlists_more_loading: false,
            following: Vec::new(),
            following_state: HomeLoadState::Idle,
            following_private: false,
            following_offset: 0,
            following_has_more: false,
            following_more_loading: false,
            followers: Vec::new(),
            followers_state: HomeLoadState::Idle,
            followers_private: false,
            followers_offset: 0,
            followers_has_more: false,
            followers_more_loading: false,
            tab: UserTab::Playlists,
            revision: 0,
        }
    }

    pub(super) fn reset(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.meta = UserDetail::default();
        self.meta_state = HomeLoadState::Idle;
        self.playlists.clear();
        self.playlists_state = HomeLoadState::Idle;
        self.playlist_offset = 0;
        self.playlist_has_more = false;
        self.playlists_more_loading = false;
        self.following.clear();
        self.following_state = HomeLoadState::Idle;
        self.following_private = false;
        self.following_offset = 0;
        self.following_has_more = false;
        self.following_more_loading = false;
        self.followers.clear();
        self.followers_state = HomeLoadState::Idle;
        self.followers_private = false;
        self.followers_offset = 0;
        self.followers_has_more = false;
        self.followers_more_loading = false;
        self.tab = UserTab::Playlists;
    }
}

/// 侧边栏歌单与当前账号红心歌单 ID。
pub(super) struct CatalogState {
    pub(super) playlists: Vec<CatalogPlaylist>,
    pub(super) state: HomeLoadState,
    pub(super) revision: u64,
    /// 当前账号红心歌单 ID，用于让 Playlists 入口复用喜欢列表的服务端顺序。
    pub(super) favorite_playlist_id: Option<u64>,
    /// 是否已从歌单列表成功解析出红心歌单 ID。为真时喜欢列表直接复用该
    /// ID，不再额外请求全量歌单做探测。
    pub(super) favorite_playlist_known: bool,
}

impl CatalogState {
    pub(super) fn reset(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.playlists.clear();
        self.state = HomeLoadState::Idle;
        self.favorite_playlist_id = None;
        self.favorite_playlist_known = false;
    }
}

/// 搜索结果中可关注的目标：歌手与用户共用一套 pending/hover 状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum FollowTarget {
    Artist(u64),
    User(u64),
}

/// 搜索结果区的加载状态。
#[derive(Clone, Debug)]
pub(crate) enum SearchStatus {
    Idle,
    Loading,
    Failed(String),
}

/// 页面区块统一的加载状态。
#[derive(Clone, Debug)]
pub(crate) enum HomeLoadState {
    Idle,
    Loading,
    Ready,
    Failed(String),
}

/// 播放条心动模式的会话状态；与随机开关、循环模式相互独立。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum HeartbeatState {
    #[default]
    Off,
    Pending,
    On,
}

/// 曲目列表首屏行数，也是滚动到底时一次展开的行数。
pub(crate) const LIST_PAGE_STEP: usize = 40;

/// 首页各区块一次取几条：足够铺满两行（最宽 8 列时两行 16 条）。
pub(crate) const HOME_RECENT_LIMIT: u32 = 16;
pub(crate) const HOME_ALBUM_LIMIT: u32 = 16;
/// 列表页一次取几条，避免一次请求把整个音乐库拉进内存。
pub(crate) const LIBRARY_SONG_LIMIT: u32 = 200;
pub(crate) const LIBRARY_ALBUM_LIMIT: u32 = 200;
pub(crate) const PLAYLIST_LIMIT: u32 = 60;
pub(crate) const LIKED_DETAIL_LIMIT: usize = 200;
/// 喜欢列表详情按页补齐的后续页大小。
pub(crate) const LIKED_DETAIL_PAGE: usize = 100;

/// 搜索页：查询、多区块结果、分页游标与视图缓存。
///
/// 单曲、专辑、歌手、歌单、用户五类结果各自持有补页状态与任务，
/// All 过滤下互不取消；视图缓存按 `revision` + 已加载数量失效。
pub(super) struct SearchState {
    pub(super) query: String,
    pub(super) songs: Vec<Song>,
    pub(super) albums: Vec<SearchAlbum>,
    pub(super) artists: Vec<Artist>,
    pub(super) playlists: Vec<SearchPlaylist>,
    pub(super) users: Vec<SearchUser>,
    pub(super) song_count: u64,
    pub(super) album_count: u64,
    pub(super) artist_count: u64,
    pub(super) playlist_count: u64,
    pub(super) user_count: u64,
    pub(super) song_has_more: bool,
    pub(super) album_has_more: bool,
    pub(super) artist_has_more: bool,
    pub(super) playlist_has_more: bool,
    pub(super) user_has_more: bool,
    pub(super) song_more_loading: bool,
    pub(super) album_more_loading: bool,
    pub(super) artist_more_loading: bool,
    pub(super) playlist_more_loading: bool,
    pub(super) user_more_loading: bool,
    pub(super) song_end_notice: bool,
    pub(super) album_end_notice: bool,
    pub(super) artist_end_notice: bool,
    pub(super) playlist_end_notice: bool,
    pub(super) user_end_notice: bool,
    pub(super) status: SearchStatus,
    pub(super) filter: SearchFilter,
    pub(super) song_cursor: usize,
    pub(super) album_cursor: usize,
    pub(super) artist_cursor: usize,
    pub(super) playlist_cursor: usize,
    pub(super) user_cursor: usize,
    pub(super) last_scroll_load: Option<Instant>,
    /// 搜索限流冷却的截止时间；在此之前不再自动补页。
    pub(super) rate_limit_until: Option<Instant>,
    /// 连续被限流的次数，用于递增冷却时长。
    pub(super) rate_limit_strikes: u32,
    pub(super) revision: u64,
    pub(super) follow_pending: HashSet<FollowTarget>,
    pub(super) follow_tasks: HashMap<FollowTarget, gpui::Task<()>>,
    pub(super) song_views: RefCell<Option<(u64, usize, Rc<Vec<SearchSong>>)>>,
    pub(super) album_views: RefCell<Option<(u64, usize, usize, Rc<Vec<CatalogAlbum>>)>>,
    pub(super) playlist_views: RefCell<Option<(u64, usize, usize, Rc<Vec<CatalogPlaylist>>)>>,
    pub(super) search_task: gpui::Task<()>,
    pub(super) song_more_task: gpui::Task<()>,
    pub(super) album_more_task: gpui::Task<()>,
    pub(super) artist_more_task: gpui::Task<()>,
    pub(super) playlist_more_task: gpui::Task<()>,
    pub(super) user_more_task: gpui::Task<()>,
    pub(super) queue_task: gpui::Task<()>,
}

impl SearchState {
    /// 账号切换：只推进 revision，让旧响应失效；不清当前结果与查询词。
    pub(super) fn reset(&mut self) {
        self.follow_pending.clear();
        // drop 任务即取消尚未返回的关注请求。
        self.follow_tasks.clear();
        self.revision = self.revision.wrapping_add(1);
    }
}

/// 心动模式会话：开关状态、队列快照与换号失效标记。
pub(super) struct HeartbeatSession {
    /// 关闭 / 待切换 / 已开启。
    pub(super) state: HeartbeatState,
    /// 每次开关或账号切换递增；旧请求回来时据此丢弃。
    pub(super) revision: u64,
    /// 开启前的队列快照；关闭时用于恢复。
    pub(super) saved_queue: Option<Vec<u64>>,
    /// 本次写入控制器的队列；用于识别队列是否被外部整条替换。
    pub(super) queue: Option<Vec<u64>>,
    /// 当前账号「我喜欢的音乐」歌单 ID，首次成功获取后在会话内缓存。
    pub(super) playlist_id: Option<u64>,
    pub(super) task: gpui::Task<()>,
}

impl HeartbeatSession {
    pub(super) fn reset(&mut self) {
        self.revision = self.revision.wrapping_add(1);
        self.state = HeartbeatState::Off;
        self.saved_queue = None;
        self.queue = None;
        self.playlist_id = None;
    }
}

/// 从当前 song_id 与已喜欢集合派生「喜欢」状态，是 UI 与桌面歌词的唯一真值来源。
pub(super) fn favorite_for(song_id: Option<u64>, liked_ids: &[u64]) -> bool {
    match song_id {
        Some(id) => liked_ids.contains(&id),
        None => false,
    }
}

#[derive(Clone, Debug)]
pub struct SharedState {
    player: PlayerSnapshot,
    show_lyrics: bool,
    osd_enabled: bool,
    volume_expanded: bool,
    immersive_volume_open: bool,
    /// 进度条拖动预览：（0..1 的比例，目标位置）。拖动时优先于播放器位置展示。
    scrub_preview: Option<(f32, Duration)>,
    scrub_dragging: bool,
    /// 沉浸页歌曲信息块当前帧使用的等比缩放系数；仅渲染期读取，不触发状态通知。
    immersive_details_scale: Cell<f32>,
}

impl SharedState {
    pub fn new() -> Self {
        Self {
            player: PlayerSnapshot::new(),
            show_lyrics: false,
            osd_enabled: false,
            volume_expanded: false,
            immersive_volume_open: false,
            scrub_preview: None,
            scrub_dragging: false,
            immersive_details_scale: Cell::new(1.0),
        }
    }

    pub fn player(&self) -> &PlayerSnapshot {
        &self.player
    }

    /// service 侧快照版本；UI 子进程据此跳过重复状态。
    pub fn player_revision(&self) -> u64 {
        self.player.revision()
    }

    /// service 侧合集身份的唯一写入口；会推进播放快照 revision，触发状态桥重推。
    pub(crate) fn set_playing_collection(
        &mut self,
        collection: Option<CollectionIdentity>,
    ) -> bool {
        self.player.set_playing_collection(collection)
    }

    /// 统一入口：在事件重放之后写入快照的显式歌曲与歌词状态。
    pub(crate) fn apply_lyric_snapshot(
        &mut self,
        song_id: Option<u64>,
        lyric_state: LyricState,
    ) -> bool {
        self.player.apply_lyric_snapshot(song_id, lyric_state)
    }

    pub fn show_lyrics(&self) -> bool {
        self.show_lyrics
    }

    pub fn set_show_lyrics(&mut self, value: bool) {
        self.show_lyrics = value;
    }

    /// 沉浸页左栏当前帧的等比缩放系数；由父视图写入，供进度/音量子视图同步缩放。
    pub(crate) fn immersive_details_scale(&self) -> f32 {
        self.immersive_details_scale.get()
    }

    pub(crate) fn set_immersive_details_scale(&self, scale: f32) {
        self.immersive_details_scale.set(scale);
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
}

/// 播放快照到 OSD 模式的唯一映射。
///
/// `osd_frame` 与播放循环的 `sync_osd` 共用这份计算，避免两处分叉。
pub(super) fn osd_mode(player: &PlayerSnapshot) -> OsdMode {
    // 没有歌曲：Idle。注意这里不再用「歌词为空」推断。
    if player.song_id().is_none() {
        return OsdMode::Idle;
    }
    // 恢复显示有效时，未自动播放的 Idle 与刚开始加载的 Loading 都直接按歌词
    // 状态展示恢复位置，而不是占位文案；失败态仍优先报错。
    let restored = player.restored_progress().is_some();
    match player.state() {
        PlaybackState::Failed(_) => OsdMode::Error,
        PlaybackState::Idle if !restored => OsdMode::Idle,
        PlaybackState::Loading if !restored => OsdMode::Loading,
        _ => lyric_osd_mode(player.lyric_state()),
    }
}

/// 按歌词生命周期映射 OSD 模式，供播放态与恢复显示共用。
fn lyric_osd_mode(lyric_state: &LyricState) -> OsdMode {
    match lyric_state {
        LyricState::Loading => OsdMode::LyricsLoading,
        LyricState::Empty | LyricState::Failed(_) => OsdMode::NoLyrics,
        LyricState::Ready(lyric) if !lyric.lines().is_empty() => OsdMode::Lyrics,
        LyricState::Ready(_) => OsdMode::NoLyrics,
    }
}

/// 把共享状态投影成 OSD 的初始快照；与 OSD 线程共用同一份投影函数。
pub fn osd_frame(shared: &SharedState, progress: &ProgressState) -> OsdFrame {
    let player = shared.player();
    let restored = player.restored_progress();
    // 拖动预览优先；恢复显示优先于加载期间引擎可能上报的 0 进度；
    // 播放中用本地外推，其余状态冻结在锚点。
    let position = progress.display_position(shared);
    let placeholder = |text: String| OsdFrame::placeholder(text);

    match osd_mode(player) {
        OsdMode::Idle => placeholder(t!("lyrics.idle").to_string()),
        OsdMode::Loading => placeholder(t!("lyrics.song_loading").to_string()),
        OsdMode::LyricsLoading => placeholder(t!("lyrics.lyrics_loading").to_string()),
        OsdMode::NoLyrics => placeholder(t!("lyrics.no_lyrics").to_string()),
        OsdMode::Error => placeholder(t!("lyrics.playback_failed").to_string()),
        OsdMode::Lyrics => {
            let timeline = super::playback::timeline_from_lyric(player.lyric());
            let projection = project(&timeline, position);
            if projection.is_empty() {
                return placeholder(t!("lyrics.no_lyrics").to_string());
            }
            OsdFrame {
                first: projection.first,
                second: projection.second,
                active_slot: projection.active_slot,
                playing: restored.is_none() && player.state().is_playing(),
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

    fn restored_idle_with_lyric(state: LyricState) -> PlayerSnapshot {
        let mut player = PlayerSnapshot::new();
        player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: Some(1) });
        player.apply(PlayerControllerEvent::RestoredProgressChanged {
            position: Some(Duration::from_secs(42)),
        });
        player.apply(PlayerControllerEvent::LyricChanged { state });
        player
    }

    #[test]
    fn restored_playback_shows_lyric_modes_while_idle_or_loading() {
        for state in [PlaybackState::Idle, PlaybackState::Loading] {
            let mut player = restored_idle_with_lyric(LyricState::Loading);
            player.apply(PlayerControllerEvent::StateChanged {
                state: state.clone(),
            });
            assert_eq!(osd_mode(&player), OsdMode::LyricsLoading);

            player.apply(PlayerControllerEvent::LyricChanged {
                state: LyricState::Ready(lyric_arc("歌词")),
            });
            assert_eq!(osd_mode(&player), OsdMode::Lyrics);

            player.apply(PlayerControllerEvent::LyricChanged {
                state: LyricState::Empty,
            });
            assert_eq!(osd_mode(&player), OsdMode::NoLyrics);

            player.apply(PlayerControllerEvent::LyricChanged {
                state: LyricState::Failed("lyric".to_string()),
            });
            assert_eq!(osd_mode(&player), OsdMode::NoLyrics);

            player.apply(PlayerControllerEvent::LyricChanged {
                state: LyricState::Ready(Arc::new(Lyric::default())),
            });
            assert_eq!(osd_mode(&player), OsdMode::NoLyrics);
        }
    }

    #[test]
    fn restored_playback_still_reports_failure_as_error() {
        let mut player = restored_idle_with_lyric(LyricState::Ready(lyric_arc("歌词")));
        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Failed("boom".to_string()),
        });
        assert_eq!(osd_mode(&player), OsdMode::Error);
    }

    #[test]
    fn invalid_restored_state_keeps_existing_osd_placeholders() {
        let mut player = PlayerSnapshot::new();
        player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: Some(1) });
        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Idle,
        });
        assert_eq!(osd_mode(&player), OsdMode::Idle);

        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Loading,
        });
        player.apply(PlayerControllerEvent::LyricChanged {
            state: LyricState::Ready(lyric_arc("歌词")),
        });
        assert_eq!(osd_mode(&player), OsdMode::Loading);

        // 恢复显示出现后再清除：Idle 回到占位，Loading 恢复加载占位。
        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Idle,
        });
        player.apply(PlayerControllerEvent::RestoredProgressChanged {
            position: Some(Duration::from_secs(10)),
        });
        assert_eq!(osd_mode(&player), OsdMode::Lyrics);
        player.apply(PlayerControllerEvent::RestoredProgressChanged { position: None });
        assert_eq!(osd_mode(&player), OsdMode::Idle);

        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Loading,
        });
        assert_eq!(osd_mode(&player), OsdMode::Loading);
    }

    #[test]
    fn osd_frame_projects_restored_position_and_pauses_animation() {
        let mut shared = SharedState::new();
        shared
            .apply_playback_event(&PlayerControllerEvent::CurrentSongChanged { song_id: Some(1) });
        shared.apply_playback_event(&PlayerControllerEvent::StateChanged {
            state: PlaybackState::Idle,
        });
        shared.apply_playback_event(&PlayerControllerEvent::RestoredProgressChanged {
            position: Some(Duration::from_secs(12)),
        });
        let lyric = Lyric::new(vec![
            LyricLine::new(Duration::ZERO, "first"),
            LyricLine::new(Duration::from_secs(10), "second"),
            LyricLine::new(Duration::from_secs(20), "third"),
        ]);
        shared.apply_playback_event(&PlayerControllerEvent::LyricChanged {
            state: LyricState::Ready(Arc::new(lyric)),
        });
        assert_eq!(
            shared.player().restored_progress(),
            Some(Duration::from_secs(12))
        );

        // 加载期间引擎可能上报 0 进度，不得覆盖恢复位置。
        let mut progress = ProgressState::new();
        progress.apply(&PlayerControllerEvent::PositionChanged {
            position: Duration::ZERO,
        });
        let frame = osd_frame(&shared, &progress);
        assert!(!frame.playing);
        assert!(!frame.centered_hint);
        let active = frame.active_line();
        assert_eq!(format!("{}{}", active.current, active.pending), "second");

        // scrub 拖动预览仍优先于恢复位置。
        shared.set_scrub_preview(Some((0.9, Duration::from_secs(22))));
        let frame = osd_frame(&shared, &progress);
        assert!(!frame.playing);
        let active = frame.active_line();
        assert_eq!(format!("{}{}", active.current, active.pending), "third");
    }

    #[test]
    fn progress_position_extrapolates_only_while_playing_and_clamps_to_duration() {
        let start = Instant::now();
        let mut progress = ProgressState::new();
        progress.apply_at(
            &PlayerControllerEvent::PositionChanged {
                position: Duration::from_secs(10),
            },
            start,
        );
        progress.apply_at(
            &PlayerControllerEvent::DurationChanged {
                duration: Duration::from_secs(30),
            },
            start,
        );

        let later = start + Duration::from_millis(1_500);
        // 播放中：锚点 + 距锚点更新的经过时间。
        assert_eq!(
            progress.position_at(true, None, later),
            Duration::from_millis(11_500)
        );
        // 暂停 / Idle / Loading / Ended / Failed：冻结在锚点。
        assert_eq!(
            progress.position_at(false, None, later),
            Duration::from_secs(10)
        );
        // 恢复显示优先，不外推。
        assert_eq!(
            progress.position_at(true, Some(Duration::from_secs(4)), later),
            Duration::from_secs(4)
        );
        // 非零 duration 夹取外推位置。
        let far = start + Duration::from_secs(100);
        assert_eq!(
            progress.position_at(true, None, far),
            Duration::from_secs(30)
        );
        // 外推不写回锚点。
        assert_eq!(progress.anchor_position(), Duration::from_secs(10));

        // duration 为 0 时不夹取。
        let mut no_duration = ProgressState::new();
        no_duration.apply_at(
            &PlayerControllerEvent::PositionChanged {
                position: Duration::from_secs(5),
            },
            start,
        );
        assert_eq!(
            no_duration.position_at(true, None, start + Duration::from_secs(2)),
            Duration::from_secs(7)
        );
    }

    #[test]
    fn progress_display_position_prioritizes_scrub_then_restored_then_local_clock() {
        let start = Instant::now();
        let mut progress = ProgressState::new();
        progress.apply_at(
            &PlayerControllerEvent::PositionChanged {
                position: Duration::from_secs(10),
            },
            start,
        );
        progress.apply_at(
            &PlayerControllerEvent::DurationChanged {
                duration: Duration::from_secs(60),
            },
            start,
        );
        let mut shared = SharedState::new();
        let later = start + Duration::from_secs(1);

        // 非播放态冻结在锚点。
        assert_eq!(
            progress.display_position_at(&shared, later),
            Duration::from_secs(10)
        );
        // 播放中本地外推。
        shared.apply_playback_event(&PlayerControllerEvent::StateChanged {
            state: PlaybackState::Playing,
        });
        assert_eq!(
            progress.display_position_at(&shared, later),
            Duration::from_secs(11)
        );
        // 暂停冻结。
        shared.apply_playback_event(&PlayerControllerEvent::StateChanged {
            state: PlaybackState::Paused,
        });
        assert_eq!(
            progress.display_position_at(&shared, later),
            Duration::from_secs(10)
        );
        // 恢复显示优先于锚点。
        shared.apply_playback_event(&PlayerControllerEvent::RestoredProgressChanged {
            position: Some(Duration::from_secs(7)),
        });
        assert_eq!(
            progress.display_position_at(&shared, later),
            Duration::from_secs(7)
        );
        // 拖动 scrub 预览优先于恢复显示与插值。
        shared.set_scrub_preview(Some((0.5, Duration::from_secs(22))));
        assert_eq!(
            progress.display_position_at(&shared, later),
            Duration::from_secs(22)
        );
    }

    #[test]
    fn progress_resume_resets_baseline_instead_of_extrapolating_from_paused_timestamp() {
        let start = Instant::now();
        let mut progress = ProgressState::new();
        progress.apply_at(
            &PlayerControllerEvent::PositionChanged {
                position: Duration::from_secs(10),
            },
            start,
        );
        progress.apply_at(
            &PlayerControllerEvent::DurationChanged {
                duration: Duration::from_secs(30),
            },
            start,
        );

        assert!(progress.set_extrapolating(true, start));
        assert_eq!(
            progress.position_at(true, None, start + Duration::from_secs(1)),
            Duration::from_secs(11)
        );

        // 暂停：冻结在暂停瞬间的本地外推位置；即使恢复时位置未变化而没有新锚点，
        // 也不能把暂停时长算进去，也不能退回旧锚点。
        let paused_at = start + Duration::from_secs(2);
        assert!(progress.set_extrapolating(false, paused_at));
        assert_eq!(
            progress.position_at(false, None, paused_at + Duration::from_secs(5)),
            Duration::from_secs(12)
        );
        assert_eq!(progress.anchor_position(), Duration::from_secs(10));

        // 恢复：从冻结的展示位置继续，基准重置到恢复时刻。
        let resumed_at = paused_at + Duration::from_secs(5);
        assert!(progress.set_extrapolating(true, resumed_at));
        assert_eq!(
            progress.position_at(true, None, resumed_at),
            Duration::from_secs(12)
        );
        assert_eq!(
            progress.position_at(true, None, resumed_at + Duration::from_millis(500)),
            Duration::from_millis(12_500)
        );
        // 重复同步外推态不会反复重置基准。
        assert!(!progress.set_extrapolating(true, resumed_at + Duration::from_secs(1)));
        assert_eq!(
            progress.position_at(true, None, resumed_at + Duration::from_secs(1)),
            Duration::from_secs(13)
        );
    }

    #[test]
    fn progress_pause_freezes_local_position_before_anchor_frame_arrives() {
        let start = Instant::now();
        let mut progress = ProgressState::new();
        progress.apply_at(
            &PlayerControllerEvent::PositionChanged {
                position: Duration::from_secs(10),
            },
            start,
        );
        progress.apply_at(
            &PlayerControllerEvent::DurationChanged {
                duration: Duration::from_secs(30),
            },
            start,
        );
        let mut shared = SharedState::new();
        shared.apply_playback_event(&PlayerControllerEvent::StateChanged {
            state: PlaybackState::Playing,
        });
        assert!(progress.set_extrapolating(true, start));

        // 模拟 StateChanged(Paused) 先于暂停位置的进度锚点到达：
        // 暂停瞬间仍应停在本地外推出来的真实位置，而不是闪回上一个 1s 锚点。
        let paused_at = start + Duration::from_millis(1_400);
        shared.apply_playback_event(&PlayerControllerEvent::StateChanged {
            state: PlaybackState::Paused,
        });
        assert!(progress.set_extrapolating(false, paused_at));
        assert_eq!(
            progress.display_position_at(&shared, paused_at + Duration::from_secs(3)),
            Duration::from_millis(11_400)
        );
        assert_eq!(progress.anchor_position(), Duration::from_secs(10));

        // 稍后到达的权威锚点覆盖冻结值（暂停期间 seek 同样走锚点更新）。
        progress.apply_at(
            &PlayerControllerEvent::PositionChanged {
                position: Duration::from_millis(11_380),
            },
            paused_at + Duration::from_millis(20),
        );
        assert_eq!(
            progress.display_position_at(&shared, paused_at + Duration::from_secs(3)),
            Duration::from_millis(11_380)
        );
        assert_eq!(progress.anchor_position(), Duration::from_millis(11_380));
    }

    #[test]
    fn progress_anchor_update_replaces_the_baseline_without_drift() {
        let start = Instant::now();
        let mut progress = ProgressState::new();
        progress.apply_at(
            &PlayerControllerEvent::PositionChanged {
                position: Duration::from_secs(10),
            },
            start,
        );
        progress.apply_at(
            &PlayerControllerEvent::DurationChanged {
                duration: Duration::from_secs(30),
            },
            start,
        );
        assert!(progress.set_extrapolating(true, start));
        assert_eq!(
            progress.position_at(true, None, start + Duration::from_millis(900)),
            Duration::from_millis(10_900)
        );

        // 新锚点到达：从新锚点和新时刻重新起算，不累积上一段经过时间。
        let anchor_at = start + Duration::from_secs(1);
        assert!(progress.apply_at(
            &PlayerControllerEvent::PositionChanged {
                position: Duration::from_millis(10_800),
            },
            anchor_at,
        ));
        assert_eq!(
            progress.position_at(true, None, anchor_at + Duration::from_millis(200)),
            Duration::from_millis(11_000)
        );

        // 相同位置的锚点事件也重置基准（例如恢复播放时强制补发）。
        let resync_at = start + Duration::from_secs(5);
        assert!(!progress.apply_at(
            &PlayerControllerEvent::PositionChanged {
                position: Duration::from_millis(10_800),
            },
            resync_at,
        ));
        assert_eq!(
            progress.position_at(true, None, resync_at + Duration::from_millis(100)),
            Duration::from_millis(10_900)
        );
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
        assert_eq!(player.queue_id_set().len(), 3);
        assert!(player.queue_id_set().contains(&2));
    }

    #[test]
    fn identical_queue_arc_keeps_the_same_membership_cache() {
        let mut player = PlayerSnapshot::new();
        let queue = Arc::new(vec![1, 2, 3]);
        assert!(player.apply(PlayerControllerEvent::QueueChanged {
            song_ids: Arc::clone(&queue),
        }));
        let cached = Arc::clone(player.queue_id_set());
        assert!(!player.apply(PlayerControllerEvent::QueueChanged { song_ids: queue }));
        assert!(Arc::ptr_eq(&cached, player.queue_id_set()));
    }

    #[test]
    fn volume_events_never_change_shared_state() {
        // 音量已经不在 SharedState 里：拖动/回传都不得让共享状态发生变化，
        // 因此 publish 不会 notify SharedState，也就不会重建根视图。
        let mut shared = SharedState::new();
        for volume in [0, 33, 100, 33] {
            assert!(!shared.apply_playback_event(&PlayerControllerEvent::VolumeChanged { volume }));
        }
        assert_eq!(shared.player().song_id(), None);
        assert_eq!(shared.player().track(), None);
    }

    #[test]
    fn player_revision_advances_only_on_real_changes() {
        let mut player = PlayerSnapshot::new();
        let start = player.revision();
        // 高频事件不进入快照，也不应让 IPC 重发整份状态。
        assert!(!player.apply(PlayerControllerEvent::PositionChanged {
            position: Duration::from_secs(1),
        }));
        assert_eq!(player.revision(), start);

        assert!(player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Playing,
        }));
        assert_eq!(player.revision(), start + 1);
        // 重复值不算变化。
        assert!(!player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Playing,
        }));
        assert_eq!(player.revision(), start + 1);
    }

    #[test]
    fn playing_collection_is_only_active_while_playing_or_loading() {
        let album = CollectionIdentity {
            kind: CollectionKind::Album,
            id: 42,
        };
        let mut player = PlayerSnapshot::new();
        player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: Some(7) });
        assert!(player.set_playing_collection(Some(album)));
        assert_eq!(player.playing_collection(), Some(album));
        assert_eq!(player.active_playing_collection(), None);

        for state in [PlaybackState::Loading, PlaybackState::Playing] {
            player.apply(PlayerControllerEvent::StateChanged {
                state: state.clone(),
            });
            assert_eq!(player.active_playing_collection(), Some(album));
        }

        for state in [
            PlaybackState::Paused,
            PlaybackState::Ended,
            PlaybackState::Idle,
            PlaybackState::Failed("boom".to_string()),
        ] {
            player.apply(PlayerControllerEvent::StateChanged {
                state: state.clone(),
            });
            assert_eq!(player.playing_collection(), Some(album));
            assert_eq!(
                player.active_playing_collection(),
                None,
                "state {state:?} must not keep the collection badge active"
            );
        }

        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Playing,
        });
        player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: None });
        assert_eq!(player.active_playing_collection(), None);
    }

    #[test]
    fn playing_collection_changes_advance_the_snapshot_revision() {
        let mut player = PlayerSnapshot::new();
        let start = player.revision();
        let playlist = CollectionIdentity {
            kind: CollectionKind::Playlist,
            id: 9,
        };

        assert!(player.set_playing_collection(Some(playlist)));
        assert_eq!(player.revision(), start + 1);
        assert!(!player.set_playing_collection(Some(playlist)));
        assert_eq!(player.revision(), start + 1);
        assert!(player.set_playing_collection(None));
        assert_eq!(player.revision(), start + 2);
    }

    #[test]
    fn repeated_low_frequency_events_report_no_change() {
        let mut shared = SharedState::new();
        assert!(
            shared.apply_playback_event(&PlayerControllerEvent::StateChanged {
                state: PlaybackState::Paused,
            })
        );
        assert!(
            !shared.apply_playback_event(&PlayerControllerEvent::StateChanged {
                state: PlaybackState::Paused,
            })
        );
        assert!(shared
            .apply_playback_event(&PlayerControllerEvent::CurrentSongChanged { song_id: Some(7) }));
        assert!(!shared
            .apply_playback_event(&PlayerControllerEvent::CurrentSongChanged { song_id: Some(7) }));
    }

    #[test]
    fn switching_songs_clears_trial_until_the_next_result() {
        let mut player = PlayerSnapshot::new();
        player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: Some(1) });
        assert!(player.apply(PlayerControllerEvent::TrialChanged { is_trial: true }));
        assert!(player.trial());

        assert!(player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: Some(2) }));
        assert!(!player.trial());

        player.apply(PlayerControllerEvent::TrialChanged { is_trial: true });
        assert!(player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: None }));
        assert!(!player.trial());
    }

    #[test]
    fn failed_event_records_message_and_kind() {
        let mut player = PlayerSnapshot::new();
        assert!(player.apply(PlayerControllerEvent::Failed {
            message: "boom".to_string(),
            kind: PlaybackFailureKind::Unavailable,
        }));

        let failure = player.failure().expect("失败应写入快照");
        assert_eq!(failure.message(), "boom");
        assert_eq!(failure.kind(), PlaybackFailureKind::Unavailable);
    }

    #[test]
    fn identical_failure_is_deduplicated() {
        let mut player = PlayerSnapshot::new();
        assert!(player.apply(PlayerControllerEvent::Failed {
            message: "boom".to_string(),
            kind: PlaybackFailureKind::Network,
        }));
        let revision = player.revision();

        assert!(!player.apply(PlayerControllerEvent::Failed {
            message: "boom".to_string(),
            kind: PlaybackFailureKind::Network,
        }));
        assert_eq!(player.revision(), revision);

        // 同消息但类别不同（例如重试后换成限流）仍是新的失败，不应被吞掉。
        assert!(player.apply(PlayerControllerEvent::Failed {
            message: "boom".to_string(),
            kind: PlaybackFailureKind::RateLimited,
        }));
    }

    #[test]
    fn failure_survives_follow_up_state_changes() {
        let mut player = PlayerSnapshot::new();
        player.apply(PlayerControllerEvent::Failed {
            message: "boom".to_string(),
            kind: PlaybackFailureKind::Network,
        });
        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Failed("boom".to_string()),
        });
        assert!(player.failure().is_some());

        // 引擎报错后总线还会发收尾状态；失败提示不能被这些状态清掉。
        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Idle,
        });
        assert!(player.failure().is_some());
    }

    #[test]
    fn new_playback_attempt_clears_failure() {
        let mut player = PlayerSnapshot::new();
        player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: Some(1) });
        player.apply(PlayerControllerEvent::Failed {
            message: "boom".to_string(),
            kind: PlaybackFailureKind::Player,
        });
        assert!(player.failure().is_some());

        // 重复播放同一首歌也算新的尝试：清除旧失败后，同样的错误可以再次提示。
        assert!(player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: Some(1) }));
        assert!(player.failure().is_none());

        // 没有失败时的重复切歌仍然是不可见变化。
        assert!(!player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: Some(1) }));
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

    #[test]
    fn favorite_for_matches_a_liked_song_id() {
        assert!(favorite_for(Some(42), &[42]));
    }

    #[test]
    fn favorite_for_rejects_an_unliked_song_id() {
        assert!(!favorite_for(Some(7), &[42]));
    }

    #[test]
    fn favorite_for_is_false_without_a_current_song() {
        assert!(!favorite_for(None, &[42]));
    }

    #[test]
    fn favorite_for_is_false_with_an_empty_liked_set() {
        assert!(!favorite_for(Some(42), &[]));
        assert!(!favorite_for(None, &[]));
    }

    #[test]
    fn favorite_for_finds_target_among_multiple_liked_ids() {
        assert_eq!(favorite_for(Some(3), &[1, 2, 3, 4]), true);
        assert_eq!(favorite_for(Some(5), &[1, 2, 3, 4]), false);
    }

    fn liked_song(id: u64) -> Song {
        Song::new(id, format!("song {id}"), "artist", Duration::from_secs(60))
    }

    /// 已完整展开的喜欢列表；`visible` 与游标都与行数一致。
    fn ready_liked(ids: &[u64]) -> LikedState {
        LikedState {
            song_ids: ids.to_vec(),
            songs: ids.iter().copied().map(liked_song).collect(),
            song_cursor: ids.len(),
            more_loading: false,
            more_error: None,
            last_load: None,
            visible: ids.len(),
            end_notice: false,
            state: HomeLoadState::Ready,
            members_state: HomeLoadState::Ready,
            revision: 0,
            members_revision: 0,
            details_loading: false,
            epoch: 0,
            mutation_seq: 0,
            current_favorite: false,
        }
    }

    #[test]
    fn refresh_current_favorite_tracks_liked_and_unliked_songs() {
        let mut liked = ready_liked(&[1, 2, 3]);
        assert!(liked.refresh_current_favorite(Some(2)));
        assert!(liked.current_favorite());
        assert!(!liked.refresh_current_favorite(Some(9)));
        assert!(!liked.current_favorite());
        assert!(!liked.refresh_current_favorite(None));
        assert!(!liked.current_favorite());
    }

    #[test]
    fn refresh_current_favorite_updates_after_song_ids_change() {
        let mut liked = ready_liked(&[1]);
        assert!(!liked.refresh_current_favorite(Some(2)));
        liked.song_ids.push(2);
        assert!(liked.refresh_current_favorite(Some(2)));
        assert!(liked.current_favorite());
        liked.remove_local(2);
        assert!(!liked.refresh_current_favorite(Some(2)));
        assert!(!liked.current_favorite());
    }

    #[test]
    fn reset_clears_current_favorite() {
        let mut liked = ready_liked(&[1]);
        assert!(liked.refresh_current_favorite(Some(1)));
        liked.reset();
        assert!(!liked.current_favorite());
    }

    #[test]
    fn local_like_inserts_at_front_and_moves_cursor() {
        let mut liked = ready_liked(&[1, 2]);
        let reload = liked.insert_local(3, Some(liked_song(3)));
        assert!(!reload, "已就绪的列表不需要重拉");
        assert_eq!(liked.song_ids, vec![3, 1, 2]);
        assert_eq!(
            liked.songs.iter().map(Song::id).collect::<Vec<_>>(),
            vec![3, 1, 2]
        );
        assert_eq!(liked.song_cursor, 3);
        assert_eq!(liked.visible, 3);
    }

    #[test]
    fn local_like_without_detail_requests_reload() {
        let mut liked = ready_liked(&[1, 2]);
        let reload = liked.insert_local(3, None);
        assert!(reload, "缺少展示数据时交给完整加载补齐");
        assert_eq!(liked.song_ids, vec![1, 2, 3]);
        assert_eq!(liked.song_cursor, 2);
        assert_eq!(liked.songs.len(), 2);
    }

    #[test]
    fn duplicate_local_like_is_a_no_op() {
        let mut liked = ready_liked(&[1, 2]);
        assert!(!liked.insert_local(2, Some(liked_song(2))));
        assert_eq!(liked.song_ids, vec![1, 2]);
        assert_eq!(liked.song_cursor, 2);
    }

    #[test]
    fn local_unlike_rolls_back_cursor_only_for_expanded_ids() {
        let mut liked = ready_liked(&[1, 2]);
        liked.song_cursor = 1;
        liked.remove_local(1);
        assert_eq!(liked.song_ids, vec![2]);
        assert_eq!(liked.song_cursor, 0);
        assert_eq!(
            liked.songs.iter().map(Song::id).collect::<Vec<_>>(),
            vec![2]
        );

        let mut liked = ready_liked(&[1, 2]);
        liked.song_cursor = 1;
        liked.remove_local(2);
        assert_eq!(liked.song_ids, vec![1]);
        assert_eq!(liked.song_cursor, 1, "未展开的 ID 不影响游标");
    }

    #[test]
    fn artist_tab_index_round_trips() {
        for tab in [ArtistTab::Songs, ArtistTab::Albums, ArtistTab::Mvs] {
            assert_eq!(ArtistTab::from_index(tab.index()), tab);
        }
        assert_eq!(ArtistTab::default(), ArtistTab::Songs);
    }

    fn artist_filter_song(id: u64, title: &str, artist: &str, album: &str) -> Song {
        Song::new(id, title, artist, Duration::ZERO).with_meta(album, None, None)
    }

    fn artist_filter_album(id: u64, name: &str, artist: &str) -> CatalogAlbum {
        CatalogAlbum {
            id,
            name: name.to_string(),
            artist: artist.to_string(),
            artist_id: 0,
            cover_url: String::new(),
            track_count: 0,
        }
    }

    fn artist_filter_mv(id: u64, name: &str, artist_name: &str) -> ArtistMv {
        ArtistMv {
            id,
            name: name.to_string(),
            artist_name: artist_name.to_string(),
            cover_url: String::new(),
            play_count: 0,
            duration_ms: 0,
        }
    }

    #[test]
    fn artist_filter_blank_keyword_returns_everything() {
        let songs = vec![
            artist_filter_song(1, "晴天", "周杰伦", "叶惠美"),
            artist_filter_song(2, "Mojito", "周杰伦", "最伟大的作品"),
        ];
        assert_eq!(filter_artist_songs(&songs, "").len(), 2);
        assert_eq!(filter_artist_songs(&songs, "   \t\n ").len(), 2);

        let albums = vec![artist_filter_album(10, "叶惠美", "周杰伦")];
        assert_eq!(filter_artist_albums(&albums, "   ").len(), 1);

        let mvs = vec![artist_filter_mv(20, "告白气球 MV", "周杰伦")];
        assert_eq!(filter_artist_mvs(&mvs, "").len(), 1);
    }

    #[test]
    fn artist_filter_is_case_insensitive_trims_and_handles_unicode() {
        let songs = vec![
            artist_filter_song(1, "Café del Mar", "Édith Piaf", "Été"),
            artist_filter_song(2, "以父之名", "周杰伦", "叶惠美"),
        ];
        assert_eq!(filter_artist_songs(&songs, "  CAFÉ ")[0].id(), 1);
        assert_eq!(filter_artist_songs(&songs, "édith")[0].id(), 1);
        assert_eq!(filter_artist_songs(&songs, "父之")[0].id(), 2);
    }

    #[test]
    fn artist_filter_songs_matches_title_artist_and_album() {
        let songs = vec![
            artist_filter_song(1, "晴天", "周杰伦", "叶惠美"),
            artist_filter_song(2, "夜曲", "周杰伦", "十一月的萧邦"),
            artist_filter_song(3, "Mojito", "周杰伦", "最伟大的作品"),
        ];
        let ids = |list: Vec<Song>| list.into_iter().map(|song| song.id()).collect::<Vec<_>>();
        assert_eq!(ids(filter_artist_songs(&songs, "晴天")), vec![1]);
        assert_eq!(ids(filter_artist_songs(&songs, "周杰伦")), vec![1, 2, 3]);
        assert_eq!(ids(filter_artist_songs(&songs, "萧邦")), vec![2]);
        assert!(filter_artist_songs(&songs, "不存在的关键词").is_empty());
    }

    #[test]
    fn artist_filter_albums_matches_name_and_artist() {
        let albums = vec![
            artist_filter_album(10, "叶惠美", "周杰伦"),
            artist_filter_album(11, "范特西", "周杰伦"),
        ];
        assert_eq!(
            filter_artist_albums(&albums, "范特")
                .into_iter()
                .map(|album| album.id)
                .collect::<Vec<_>>(),
            vec![11]
        );
        assert_eq!(filter_artist_albums(&albums, " 周杰伦 ").len(), 2);
        assert!(filter_artist_albums(&albums, "不存在").is_empty());
    }

    #[test]
    fn artist_filter_mvs_matches_name_and_artist_name() {
        let mvs = vec![
            artist_filter_mv(20, "告白气球 MV", "周杰伦"),
            artist_filter_mv(21, "Mojito", "周杰伦"),
        ];
        assert_eq!(
            filter_artist_mvs(&mvs, "mojito")
                .into_iter()
                .map(|mv| mv.id)
                .collect::<Vec<_>>(),
            vec![21]
        );
        assert_eq!(filter_artist_mvs(&mvs, "告白").len(), 1);
        assert_eq!(filter_artist_mvs(&mvs, "周杰伦").len(), 2);
        assert!(filter_artist_mvs(&mvs, "zzz").is_empty());
    }

    #[test]
    fn artist_search_keywords_are_per_tab_cached_and_cleared_on_reset() {
        let mut artist = ArtistDetailState::new();
        artist
            .songs
            .push(artist_filter_song(1, "晴天", "周杰伦", "叶惠美"));
        artist.set_search_keyword(ArtistTab::Songs, "晴".to_string());
        artist.set_search_keyword(ArtistTab::Albums, "叶".to_string());
        assert_eq!(artist.search_keyword(ArtistTab::Songs), "晴");
        assert_eq!(artist.search_keyword(ArtistTab::Albums), "叶");
        assert!(artist.is_search_filtering(ArtistTab::Songs));
        assert_eq!(artist.filtered_songs().unwrap().len(), 1);

        // 新加载的数据自动套用当前关键词，缓存按长度失效。
        artist
            .songs
            .push(artist_filter_song(2, "晴天娃娃", "周杰伦", "叶惠美"));
        assert_eq!(artist.filtered_songs().unwrap().len(), 2);
        artist.set_search_keyword(ArtistTab::Songs, "不存在".to_string());
        assert!(artist.filtered_songs().unwrap().is_empty());

        artist.reset();
        assert_eq!(artist.search_keyword(ArtistTab::Songs), "");
        assert_eq!(artist.search_keyword(ArtistTab::Albums), "");
        assert!(!artist.is_search_filtering(ArtistTab::Songs));
        assert!(artist.filtered_songs().is_none());
    }

    #[test]
    fn user_tab_index_round_trips() {
        for tab in [UserTab::Playlists, UserTab::Following, UserTab::Followers] {
            assert_eq!(UserTab::from_index(tab.index()), tab);
        }
        assert_eq!(UserTab::default(), UserTab::Playlists);
    }

    #[test]
    fn new_releases_tab_index_round_trips() {
        for tab in [
            NewReleasesTab::Albums,
            NewReleasesTab::Songs,
            NewReleasesTab::Mvs,
        ] {
            assert_eq!(NewReleasesTab::from_index(tab.index()), tab);
        }
        assert_eq!(NewReleasesTab::default(), NewReleasesTab::Albums);
    }

    #[test]
    fn new_releases_regions_are_independent_per_tab() {
        let mut state = NewReleasesState::default();
        assert_eq!(
            state.region_for_tab(NewReleasesTab::Albums),
            NewReleaseRegion::All
        );
        state.set_region_for_tab(NewReleasesTab::Albums, NewReleaseRegion::Chinese);
        state.set_region_for_tab(NewReleasesTab::Mvs, NewReleaseRegion::Gangtai);
        assert_eq!(
            state.region_for_tab(NewReleasesTab::Albums),
            NewReleaseRegion::Chinese
        );
        assert_eq!(
            state.region_for_tab(NewReleasesTab::Songs),
            NewReleaseRegion::All
        );
        assert_eq!(
            state.region_for_tab(NewReleasesTab::Mvs),
            NewReleaseRegion::Gangtai
        );
    }

    #[test]
    fn new_releases_reset_advances_all_tab_revisions() {
        let mut state = NewReleasesState::default();
        state.albums_revision = 3;
        state.songs_revision = 4;
        state.mvs_revision = 5;
        state.tab = NewReleasesTab::Songs;
        state.album_region = NewReleaseRegion::Western;
        let mut albums = Vec::new();
        albums.push(CatalogAlbum {
            id: 1,
            name: "Album".to_string(),
            artist: String::new(),
            artist_id: 0,
            cover_url: String::new(),
            track_count: 0,
        });
        state.albums = albums;
        state.reset();
        assert_eq!(state.albums_revision, 4);
        assert_eq!(state.songs_revision, 5);
        assert_eq!(state.mvs_revision, 6);
        assert_eq!(state.tab, NewReleasesTab::Albums);
        assert_eq!(state.album_region, NewReleaseRegion::All);
        assert!(state.albums.is_empty());
        assert!(matches!(state.albums_state, HomeLoadState::Idle));
    }

    #[test]
    fn discover_hero_id_set_stays_in_sync_with_songs() {
        let mut discover = DiscoverState::default();
        discover.set_hero_songs(vec![liked_song(7), liked_song(8)]);
        assert_eq!(discover.hero_id_set, HashSet::from([7, 8]));

        discover.clear_hero_songs();
        assert!(discover.hero_songs.is_empty());
        assert!(discover.hero_id_set.is_empty());
    }

    fn catalog_playlist(id: u64) -> CatalogPlaylist {
        CatalogPlaylist {
            id,
            name: format!("playlist {id}"),
            cover_url: String::new(),
            track_count: 0,
            update_time: 0,
            is_liked: false,
            creator_id: 0,
        }
    }

    #[test]
    fn square_state_defaults_to_all() {
        let square = SquareState::default();
        assert!(square.category.is_none());
        assert!(square.tag.is_none());
    }

    #[test]
    fn square_state_reset_clears_filters_and_pagination() {
        let mut square = SquareState::default();
        square.categories = vec![PlaylistCategory {
            name: "语种".to_string(),
            tags: vec!["华语".to_string()],
        }];
        square.category = Some("语种".to_string());
        square.tag = Some("华语".to_string());
        square.playlists = vec![catalog_playlist(1)];
        square.state = HomeLoadState::Ready;
        square.cursor = 30;
        square.has_more = true;
        square.loading_more = true;
        square.notice = Some("notice".to_string());
        let revision = square.revision;

        square.reset_filter();

        assert!(square.revision > revision);
        assert!(square.category.is_none());
        assert!(square.tag.is_none());
        assert!(square.playlists.is_empty());
        assert_eq!(square.cursor, 0);
        assert!(!square.has_more);
        assert!(!square.loading_more);
        assert!(square.notice.is_none());
        assert_eq!(square.categories.len(), 1);
    }

    #[test]
    fn square_state_category_clears_tag_and_tag_selection_sets_tag() {
        let mut square = SquareState::default();
        square.playlists = vec![catalog_playlist(1)];

        square.select_category("风格".to_string());
        assert_eq!(square.category.as_deref(), Some("风格"));
        assert!(square.tag.is_none());
        assert!(square.playlists.is_empty());

        square.select_tag("流行".to_string());
        assert_eq!(square.category.as_deref(), Some("风格"));
        assert_eq!(square.tag.as_deref(), Some("流行"));
    }
}
