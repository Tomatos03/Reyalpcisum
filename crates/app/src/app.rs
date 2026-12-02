//! 主窗口：标题栏、侧边栏、内容页、播放条与沉浸式播放页。
//!
//! 布局、尺寸与配色以 `linux_music_desktop.html` 为基准；网络与播放仍由
//! core 的服务层和播放控制器负责。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

mod auth;
mod close_action;
mod close_dialog;
mod dialog;

pub mod host;
pub mod http;
pub(crate) mod i18n;
pub(crate) mod image_cache;
pub(crate) mod image_url;
mod immersive;
mod metrics;
mod motion;
mod playback;
mod player;
mod presentation;
pub mod runtime;
mod settings_store;
mod sidebar;
mod smooth_scroll;
pub mod state;
pub mod theme;
mod titlebar;
mod tray;
mod views;
mod volume;
pub(crate) mod window_rounding;

use gpui::base::{transition, Easing, Transition, VirtualListScrollHandle};
use gpui::component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::scroll::{Scrollbar, ScrollbarAxis};

use gpui::component::select::{SearchableVec, SelectEvent, SelectState};
use gpui::component::slider::{SliderEvent, SliderState};
use gpui::component::{ActiveTheme, IndexPath};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, ease_out_quint, size, Animation, AnimationExt as _, AnyElement, App, AppContext as _,
    Bounds, Context, CursorStyle, Decorations, ElementId, Entity, FocusHandle, Focusable as _,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Render, ResizeEdge, Rgba, ScrollHandle, StatefulInteractiveElement as _, Styled as _,
    Subscription, Task, Tiling, Window, WindowAppearance, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions,
};
use reyalpcisum_core::library::model::Song;

use reyalpcisum_core::player::controller::{PlayerControllerCommand, PlayerControllerEvent};
use reyalpcisum_core::player::engine::list_audio_devices;
use reyalpcisum_core::player::model::AudioDevice;
use reyalpcisum_core::service::catalog::{
    AlbumDetail, AlbumDynamic, AlbumRequest, ArtistAlbumRequest, CatalogAlbum, CatalogPlaylist,
    PageRequest, UserPlaylistRequest, UserProfile, UserRequest,
};
use reyalpcisum_core::service::cookie::CookieStore;
use reyalpcisum_core::service::dto::{
    LikeRequest, PlaylistDetailRequest, SearchAlbum, SearchRequest, SearchType,
};
use reyalpcisum_core::service::music::{MusicService, ServiceError};
use reyalpcisum_core::service::profile::{CachedSession, ProfileStore};
use rust_i18n::t;

use self::image_cache::BoundedImageCache;
use self::views::search::{SearchAlbum as SearchAlbumView, SearchSong};
// 所有参考稿像素都经过窗口缩放，窗口全屏/缩小时整体等比变化。
use self::metrics::sp as px;
use self::presentation::SongRowCache;

use close_action::CloseAction;
use host::AppHost;
use settings_store::{theme_index, StoredSettings};
use state::{
    AuthState, CollectionKind, CollectionRef, DiscoverTab, LibraryFilter, LoginTab, NavPage,
    ProgressState, QrStatus, SearchFilter, SharedState, ThemeChoice, ViewState,
    PLAYLIST_PAGE_SONGS, SEARCH_PAGE_ALBUMS, SEARCH_PAGE_SONGS,
};

/// 启动时读取持久化语言；在创建组件与窗口前应用到全局 locale。
pub(crate) fn initial_locale() -> i18n::LocaleChoice {
    StoredSettings::load().locale
}

fn select_choices<V: Clone + PartialEq + 'static>(
    items: Vec<i18n::ChoiceItem<V>>,
    selected: usize,
    window: &mut Window,
    cx: &mut App,
) -> Entity<SelectState<SearchableVec<i18n::ChoiceItem<V>>>> {
    cx.new(|cx| {
        SelectState::new(
            SearchableVec::new(items),
            Some(IndexPath::new(selected)),
            window,
            cx,
        )
    })
}

fn theme_items() -> Vec<i18n::ChoiceItem<ThemeChoice>> {
    vec![
        i18n::ChoiceItem::key(ThemeChoice::Light, "theme.light"),
        i18n::ChoiceItem::key(ThemeChoice::Dark, "theme.dark"),
        i18n::ChoiceItem::key(ThemeChoice::System, "theme.system"),
    ]
}

/// 桌面歌词主题的持久化值（0=auto，1=light，2=dark）映射为下拉选项。
fn lyrics_theme_choice(value: u8) -> ThemeChoice {
    match value {
        1 => ThemeChoice::Light,
        2 => ThemeChoice::Dark,
        _ => ThemeChoice::System,
    }
}

/// 下拉选项映射回桌面歌词主题的持久化值。
fn lyrics_theme_value(choice: ThemeChoice) -> u8 {
    match choice {
        ThemeChoice::System => 0,
        ThemeChoice::Light => 1,
        ThemeChoice::Dark => 2,
    }
}

/// 桌面歌词文字颜色在配置里以 RGBA 字节保存，颜色选择器使用 `Hsla`。
fn rgba_to_hsla((r, g, b, a): (u8, u8, u8, u8)) -> Hsla {
    Hsla::from(gpui::rgba(
        ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | a as u32,
    ))
}

fn hsla_to_rgba(color: Hsla) -> (u8, u8, u8, u8) {
    let rgba = Rgba::from(color);
    let channel = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    (
        channel(rgba.r),
        channel(rgba.g),
        channel(rgba.b),
        channel(rgba.a),
    )
}

#[cfg(test)]
mod color_conversion_tests {
    use super::{hsla_to_rgba, rgba_to_hsla};

    #[test]
    fn rgba_round_trips_through_hsla() {
        // 设置页初始值与默认配置必须一一对应，含 Alpha。
        for color in [
            (0xFF, 0xFF, 0xFF, 0xFF),
            (0x00, 0x71, 0xE3, 0xFF),
            (0x00, 0x71, 0xE3, 0x80),
            (0x1D, 0x1D, 0x1F, 0x00),
        ] {
            assert_eq!(hsla_to_rgba(rgba_to_hsla(color)), color);
        }
    }
}

#[cfg(test)]
mod heartbeat_tests {
    use super::{build_heartbeat_queue, same_song_set};

    #[test]
    fn heartbeat_queue_keeps_seed_first_and_dedups() {
        assert_eq!(
            build_heartbeat_queue(7, [7, 8, 9, 8, 10, 7]),
            vec![7, 8, 9, 10]
        );
        assert_eq!(build_heartbeat_queue(7, []), vec![7]);
    }

    #[test]
    fn same_song_set_ignores_order_but_not_members() {
        assert!(same_song_set(&[1, 2, 3], &[3, 1, 2]));
        assert!(!same_song_set(&[1, 2, 3], &[1, 2]));
        assert!(!same_song_set(&[1, 2, 3], &[1, 2, 4]));
    }
}

fn close_action_items() -> Vec<i18n::ChoiceItem<CloseAction>> {
    vec![
        i18n::ChoiceItem::key(CloseAction::Ask, "close.ask"),
        i18n::ChoiceItem::key(CloseAction::Quit, "close.quit"),
        i18n::ChoiceItem::key(CloseAction::Minimize, "close.tray"),
    ]
}

fn load_more_items() -> Vec<i18n::ChoiceItem<bool>> {
    vec![
        i18n::ChoiceItem::key(true, "load_more.scroll"),
        i18n::ChoiceItem::key(false, "load_more.button"),
    ]
}

/// 首页各区块一次取几条。
const HOME_RECENT_LIMIT: u32 = 6;
const HOME_ALBUM_LIMIT: u32 = 6;
/// 列表页一次取几条，避免一次请求把整个音乐库拉进内存。
const LIBRARY_SONG_LIMIT: u32 = 200;
const LIBRARY_ALBUM_LIMIT: u32 = 200;
const PLAYLIST_LIMIT: u32 = 60;
const DISCOVER_LIMIT: u32 = 30;
const LIKED_DETAIL_LIMIT: usize = 200;
/// 搜索队列后台补页每页请求的歌曲数。
const SEARCH_QUEUE_BACKFILL_PAGE: u32 = 50;
/// 曲目列表首屏行数，也是滚动到底时一次展开的行数。
const LIST_PAGE_STEP: usize = 40;
/// 喜欢列表详情按页补齐的后续页大小。
const LIKED_DETAIL_PAGE: usize = 100;
/// 前进/后退历史的最大条目数，避免长会话无限增长。
const MAX_VIEW_HISTORY: usize = 50;
/// 主窗口边缘缩放的命中带厚度（参考稿像素，随窗口缩放）。
const RESIZE_EDGE: f32 = 8.0;
/// 四角缩放命中区的边长；角落优先于相邻的边。
const RESIZE_CORNER: f32 = 16.0;
/// 距底部多少像素内视为“接近底部”，沿用参考稿的 160px 预加载距离。
const LOAD_MORE_THRESHOLD: f32 = 160.0;
/// 滚动加载的最小间隔，避免逐帧重复请求。
const LOAD_MORE_THROTTLE: Duration = Duration::from_millis(250);

/// 页面滚动偏移是负值：`max + offset` 即离底部还剩多少像素。
fn near_bottom(max_offset: f32, offset: f32, threshold: f32) -> bool {
    max_offset.is_finite() && offset.is_finite() && max_offset + offset <= threshold
}

/// 自动加载的统一门槛：滚动模式、非多区块强制按钮页、接近底部、未加载中、未在节流期。
fn should_auto_load(
    load_more_on_scroll: bool,
    forced_button: bool,
    near_bottom: bool,
    loading: bool,
    throttled: bool,
) -> bool {
    load_more_on_scroll && !forced_button && near_bottom && !loading && !throttled
}

/// 追加数据后是否应立即把可见范围扩到新长度。
fn visible_after_append(immediate: bool, visible: usize, total: usize) -> usize {
    if immediate {
        visible.max(total)
    } else {
        visible
    }
}

/// 一次“加载更多”成功后的结束提示：新增 0 条或服务端明确没有下一页。
fn end_notice_for_result(added: usize, has_more: bool) -> bool {
    added == 0 || !has_more
}

/// 心动队列：当前歌曲固定在队首，推荐按原顺序去重并排除当前歌曲。
fn build_heartbeat_queue(
    seed_song_id: u64,
    recommendation_ids: impl IntoIterator<Item = u64>,
) -> Vec<u64> {
    let mut queue = Vec::new();
    let mut seen = HashSet::from([seed_song_id]);
    queue.push(seed_song_id);
    for id in recommendation_ids {
        if seen.insert(id) {
            queue.push(id);
        }
    }
    queue
}

/// 整条队列是否仍是同一组歌曲；随机播放或拖动排序不算整条替换。
fn same_song_set(left: &[u64], right: &[u64]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let right: HashSet<u64> = right.iter().copied().collect();
    left.iter().all(|id| right.contains(id))
}

pub struct AppView {
    query: Entity<InputState>,
    new_playlist_input: Entity<InputState>,
    /// 侧边栏歌单来自账号接口，ID 用于打开真实歌单详情。
    playlists: Vec<CatalogPlaylist>,
    playlists_state: HomeLoadState,
    playlists_revision: u64,
    /// 当前账号红心歌单 ID，用于让 Playlists 入口复用喜欢列表的服务端顺序。
    favorite_playlist_id: Option<u64>,
    /// 当前打开的歌单内容；曲目详情按游标逐页展开。
    playlist_songs: Vec<Song>,
    playlist_song_ids: Vec<u64>,
    playlist_song_cursor: usize,
    playlist_more_loading: bool,
    playlist_more_error: Option<String>,
    /// 详情页曲目已到底或上次加载没有新增。
    playlist_end_notice: bool,
    last_playlist_scroll_load: Option<Instant>,
    playlist_detail_state: HomeLoadState,
    playlist_revision: u64,
    create_playlist_open: bool,
    /// 专辑简介被截断时打开的全文阅读弹窗。
    album_description_open: bool,
    /// 退出登录的二次确认弹窗。
    logout_confirm_open: bool,

    /// 标题栏用户区的下拉菜单。
    user_menu_open: bool,
    /// 会话状态：有 cookie 与服务端已确认登录是两件事。
    auth_state: AuthState,
    /// 当前 cookie 是否来自可刷新的账号登录（二维码 cookie 不可刷新）。
    session_refreshable: bool,
    /// 最小用户资料缓存；与 cookie 一起生效、一起清除。
    profile_store: Option<ProfileStore>,
    /// 登录页当前选中的方式、真实二维码会话和表单状态。
    login_tab: LoginTab,
    qr_status: QrStatus,
    qr_key: String,
    qr_image: Option<std::sync::Arc<gpui::Image>>,
    phone_code_mode: bool,
    login_busy: bool,
    captcha_sending: bool,
    captcha_sent: bool,
    login_error: Option<String>,
    login_revision: u64,
    captcha_revision: u64,
    login_account: Entity<InputState>,
    login_password: Entity<InputState>,
    login_code: Entity<InputState>,
    /// 搜索页当前已加载的歌曲；播放队列由控制器权威持有。
    search_songs: Vec<Song>,
    /// 从列表开始一次新播放时递增；旧搜索补页任务据此停止。
    playback_generation: u64,
    /// 首页最近歌曲点击后等待完整最近列表的请求序号；新点击会让旧请求失效。
    home_recent_request: u64,
    /// 播放队列页按需加载的歌曲详情缓存。
    queue_songs: HashMap<u64, Song>,
    queue_song_pending: HashSet<u64>,
    queue_song_attempted: HashSet<u64>,
    queue_song_loading: bool,
    /// 心动模式仅会话内有效：关闭 / 待切换 / 已开启。
    heartbeat_state: HeartbeatState,
    /// 每次开关或账号切换递增；旧请求回来时据此丢弃。
    heartbeat_revision: u64,
    /// 开启前的队列快照；关闭时用于恢复。
    heartbeat_saved_queue: Option<Vec<u64>>,
    /// 本次写入控制器的队列；用于识别队列是否被外部整条替换。
    heartbeat_queue: Option<Vec<u64>>,
    /// 当前账号「我喜欢的音乐」歌单 ID，首次成功获取后在会话内缓存。
    heartbeat_playlist_id: Option<u64>,
    /// 曲目页：最近播放的歌曲。
    library_songs: Vec<Song>,
    library_songs_state: HomeLoadState,
    library_revision: u64,
    library_filter: LibraryFilter,
    /// 列表渐进渲染：限制一次构建的曲目行数，页面滚动到底再展开。
    library_visible: usize,
    liked_visible: usize,
    playlist_visible: usize,
    /// 本地已加载列表是否已经没有更多行可展开。
    library_end_notice: bool,
    liked_end_notice: bool,
    last_list_scroll_load: Option<Instant>,
    /// 收藏页：完整喜欢列表 ID 与按游标展开的详情。
    liked_song_ids: Vec<u64>,
    liked_songs: Vec<Song>,
    liked_song_cursor: usize,
    liked_more_loading: bool,
    liked_more_error: Option<String>,
    liked_last_load: Option<Instant>,
    liked_state: HomeLoadState,
    likes_revision: u64,
    /// 专辑页：已收藏专辑。
    library_albums: Vec<CatalogAlbum>,
    library_albums_state: HomeLoadState,
    albums_revision: u64,
    /// 专辑详情末尾的同艺人推荐，来自 `artist_album` 接口。
    album_similar: Vec<CatalogAlbum>,
    /// 专辑详情头部的发行信息、简介与动态计数，全部来自专辑接口。
    album_meta: AlbumDetail,
    album_dynamic: Option<AlbumDynamic>,
    /// 发现页：推荐歌单、新碟与分类。
    discover_playlists: Vec<CatalogPlaylist>,
    discover_albums: Vec<CatalogAlbum>,
    discover_categories: Vec<String>,
    discover_state: HomeLoadState,
    discover_revision: u64,
    discover_tab: DiscoverTab,
    /// 首页三块数据各自持有加载状态，避免一处失败拖垮整页。
    home_user: Option<UserProfile>,
    home_user_state: HomeLoadState,
    home_recent: Vec<Song>,
    home_recent_state: HomeLoadState,
    home_albums: Vec<CatalogAlbum>,
    home_albums_state: HomeLoadState,
    home_revision: u64,
    search_albums: Vec<SearchAlbum>,
    song_count: u64,
    album_count: u64,
    song_has_more: bool,
    album_has_more: bool,
    search_song_more_loading: bool,
    search_album_more_loading: bool,
    search_song_end_notice: bool,
    search_album_end_notice: bool,
    search_status: SearchStatus,
    search_query: String,
    search_filter: SearchFilter,
    search_song_cursor: usize,
    search_album_cursor: usize,
    last_search_scroll_load: Option<Instant>,
    search_revision: u64,
    /// 搜索歌曲的视图模型缓存：按 revision + 已加载数量失效，避免每次 render 全量转换。
    search_song_views: RefCell<Option<(u64, usize, Rc<Vec<SearchSong>>)>>,
    /// 搜索专辑的视图模型缓存：按 revision + 展示数量 + 已加载数量失效，
    /// 只保存当前游标截断后的卡片数据。
    search_album_views: RefCell<Option<(u64, usize, usize, Rc<Vec<SearchAlbumView>>)>>,
    /// 曲目行展示缓存；账号/语言/列表替换时清空。
    song_row_cache: SongRowCache,
    selected_song_id: Option<u64>,
    nav: NavPage,
    playlist_name: String,
    /// 详情页按 ID 取数据；歌单与专辑共用这一页面。
    playlist_id: Option<u64>,
    playlist_kind: CollectionKind,
    playlist_cover: String,
    view_history: Vec<ViewState>,
    history_index: usize,
    settings: HashMap<&'static str, bool>,
    /// 加载更多的方式：滚轮接近底部自动加载，或点击列表下方的按钮。
    load_more_on_scroll: bool,
    /// 滚轮补间状态，由独立 Entity 驱动，不触发主视图重建。
    smooth_scroll: Entity<smooth_scroll::SmoothScroll>,
    /// 记住的关窗行为；为 Ask 时每次询问。
    close_preference: CloseAction,

    /// 主题偏好与已应用到组件主题的模式（避免每帧重复切换）。
    theme_choice: ThemeChoice,
    /// 应用文案语言偏好；切换时同步全局 locale 并重绘所有窗口。
    locale_choice: i18n::LocaleChoice,
    locale_select: Entity<SelectState<SearchableVec<i18n::ChoiceItem<i18n::LocaleChoice>>>>,
    /// 托盘图标主题；跟随系统时与窗口外观一致。
    tray_theme_choice: ThemeChoice,
    applied_dark: Option<bool>,
    /// 已推送给桌面歌词的系统明暗（auto 主题的来源），与应用主题互不影响。
    applied_system_dark: Option<bool>,
    /// 设置页的下拉选择状态（跨帧持有，避免每帧重建菜单）。
    theme_select: Entity<SelectState<SearchableVec<i18n::ChoiceItem<ThemeChoice>>>>,
    tray_theme_select: Entity<SelectState<SearchableVec<i18n::ChoiceItem<ThemeChoice>>>>,
    /// 桌面歌词主题，与程序主题共用同一组选项。
    lyrics_theme_select: Entity<SelectState<SearchableVec<i18n::ChoiceItem<ThemeChoice>>>>,
    close_action_select: Entity<SelectState<SearchableVec<i18n::ChoiceItem<CloseAction>>>>,
    output_device_select: Entity<SelectState<SearchableVec<i18n::ChoiceItem<String>>>>,
    /// 真实系统音频输出设备；下拉框显示 display_name，保存/应用使用 id。
    audio_devices: Vec<AudioDevice>,
    output_device: String,
    load_more_select: Entity<SelectState<SearchableVec<i18n::ChoiceItem<bool>>>>,
    /// 桌面歌词背景透明程度滑块（0–100%），拖动时换算为 opacity 写入 lyrics 配置。
    transparency_slider: Entity<SliderState>,
    /// 两个歌词文字颜色选择器：未演唱 / 已演唱，彼此独立于歌词主题。
    base_color_picker: Entity<ColorPickerState>,
    active_color_picker: Entity<ColorPickerState>,
    shared: Entity<SharedState>,
    /// 高频进度独立实体；进度刷新时不应连带整个 AppView。
    progress: Entity<ProgressState>,
    /// 播放条里的进度条/时间由独立 Entity 渲染，隔离 20Hz 的失效范围。
    player_progress: Entity<player::PlayerProgressView>,
    /// 音量交互与渲染也在独立 Entity 里：拖动时只重绘音量簇。
    volume_control: Entity<player::VolumeControlView>,
    service: MusicService,
    /// 托盘“显示主面板”需要把焦点交回根视图。
    focus_handle: FocusHandle,

    /// 沉浸页实时区（歌词列与进度条）独立渲染，避免 20Hz 进度重绘整棵树。
    immersive_lyrics: Entity<immersive::ImmersiveLyricsView>,
    immersive_progress: Entity<immersive::ImmersiveProgressView>,
    /// 沉浸页音量浮层：音量变化只重绘这一小块。
    immersive_volume: Entity<immersive::ImmersiveVolumeView>,
    /// 内容区滚动位置：搜索结果接近底部时自动加载下一页。
    content_scroll: ScrollHandle,
    album_description_scroll: ScrollHandle,
    fullscreen_overlay_scroll: ScrollHandle,
    /// 虚拟列表各自的滚动位置；数据分页更新时不应把用户滚回顶部。
    home_recent_scroll: VirtualListScrollHandle,
    home_album_scroll: VirtualListScrollHandle,
    discover_playlist_scroll: VirtualListScrollHandle,
    discover_album_scroll: VirtualListScrollHandle,
    library_album_scroll: VirtualListScrollHandle,
    library_song_scroll: VirtualListScrollHandle,
    liked_song_scroll: VirtualListScrollHandle,
    playlist_song_scroll: VirtualListScrollHandle,
    queue_song_scroll: VirtualListScrollHandle,
    search_song_scroll: VirtualListScrollHandle,
    search_album_scroll: VirtualListScrollHandle,
    images: Entity<BoundedImageCache>,
    /// 长寿命宿主保存播放/托盘命令；窗口重建不中断播放。
    host: AppHost,
    search_task: Task<()>,
    /// 搜索结果两个区块各自持有补页任务，All 过滤下互不取消。
    search_song_more_task: Task<()>,
    search_album_more_task: Task<()>,
    search_queue_task: Task<()>,
    queue_song_task: Task<()>,
    home_recent_task: Task<()>,
    home_task: Task<()>,
    library_task: Task<()>,
    likes_task: Task<()>,
    albums_task: Task<()>,
    discover_task: Task<()>,
    playlists_task: Task<()>,
    playlist_task: Task<()>,
    favorite_task: Task<()>,
    heartbeat_task: Task<()>,
    album_favorite_task: Task<()>,
    qr_task: Task<()>,
    login_task: Task<()>,
    captcha_task: Task<()>,
    restore_task: Task<()>,
    toast_message: Option<String>,
    toast_visible: bool,
    toast_task: Task<()>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Debug)]
enum SearchStatus {
    Idle,
    Loading,
    Failed(String),
}

/// 首页区块统一的加载状态。
#[derive(Clone, Debug)]
enum HomeLoadState {
    Idle,
    Loading,
    Ready,
    Failed(String),
}

/// 播放条心动模式的会话状态；不是 `PlaybackMode` 的第四种模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum HeartbeatState {
    #[default]
    Off,
    Pending,
    On,
}

/// 心动模式准备阶段的两类失败：找不到红心歌单，或服务请求失败。
enum HeartbeatFailure {
    NoFavoritePlaylist,
    Service(ServiceError),
}

/// 长列表的数据源：虚拟列表按可见区间触发对应数据源的分页加载。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SongListSource {
    Library,
    Liked,
    Playlist,
}

impl AppView {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        shared: Entity<SharedState>,
        host: AppHost,
        service: MusicService,
    ) -> Self {
        let query = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("search.input_placeholder"))
                .clean_on_escape()
        });
        host.bind_view(cx.entity().downgrade());
        // 封面缓存按 LRU 淘汰，限制解码图片与 GPU 纹理的内存占用。
        let images = BoundedImageCache::new(cx);
        let focus_handle = cx.focus_handle().tab_stop(true);
        focus_handle.focus(window, cx);
        let progress = host.progress.clone();
        let smooth_scroll = cx.new(|_| smooth_scroll::SmoothScroll::new(true));
        let player_progress = cx.new(|cx| {
            player::PlayerProgressView::new(cx, shared.clone(), progress.clone())
        });
        let volume_control = cx.new(|cx| {
            player::VolumeControlView::new(cx, shared.clone(), host.volume.clone())
        });
        let immersive_volume = cx.new(|cx| {
            immersive::ImmersiveVolumeView::new(cx, shared.clone(), host.volume.clone())
        });
        let immersive_lyrics = cx.new(|cx| {
            immersive::ImmersiveLyricsView::new(
                cx,
                shared.clone(),
                progress.clone(),
                smooth_scroll.clone(),
                host.commands.clone(),
            )
        });
        let immersive_progress = cx.new(|cx| {
            immersive::ImmersiveProgressView::new(
                cx,
                shared.clone(),
                progress.clone(),
                host.active_view.clone(),
            )
        });

        let subscription =
            cx.subscribe_in(&query, window, |this, state, event, _, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let text = state.read(cx).value().to_string();
                    this.search_query = text.clone();
                    this.search_filter = SearchFilter::All;
                    this.go_to_view(NavPage::Search, None, cx);
                    this.start_search(text, cx);
                }
                InputEvent::Change | InputEvent::Focus | InputEvent::Blur => cx.notify(),
            });

        let new_playlist_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("playlist.name_placeholder"))
                .default_value(t!("playlist.new_default"))
        });
        let login_account =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("login.account_placeholder")));
        let login_password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("login.password"))
                .masked(true)
        });
        let login_code =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("login.verification_code")));
        let stored = StoredSettings::load();
        let locale_choice = stored.locale;
        // 语言选项是稳定值 + 运行时文案，切换语言后无需重建下拉框。
        let locale_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(vec![
                    i18n::ChoiceItem::key(i18n::LocaleChoice::En, "language.en"),
                    i18n::ChoiceItem::key(i18n::LocaleChoice::ZhCn, "language.zh_cn"),
                ]),
                Some(IndexPath::new(locale_choice.index())),
                window,
                cx,
            )
        });
        let theme_choice = stored.theme;
        let tray_theme_choice = stored.tray_theme;
        let load_more_on_scroll = stored.load_more_on_scroll;
        let saved_booleans = stored.booleans;
        let output_device = stored.output_device;
        let audio_devices = list_audio_devices();
        // 下拉项的值是稳定的设备 ID；显示文案单独查词库，系统默认可随语言切换。
        let device_items =
            std::iter::once(i18n::ChoiceItem::key(
                String::new(),
                "device.system_default",
            ))
            .chain(audio_devices.iter().map(|device| {
                i18n::ChoiceItem::text(device.id.clone(), device.display_name.clone())
            }))
            .collect::<Vec<_>>();
        let selected_device = if output_device.is_empty() {
            None
        } else {
            audio_devices
                .iter()
                .find(|device| device.id == output_device || device.display_name == output_device)
        };
        let selected_device_id = selected_device
            .map(|device| device.id.clone())
            .unwrap_or_default();
        let selected_device_index = selected_device.map(|device| device).map_or(0, |device| {
            audio_devices
                .iter()
                .position(|item| item.id == device.id)
                .map_or(0, |index| index + 1)
        });
        let close_preference = CloseAction::load();
        let theme_select = select_choices(theme_items(), theme_index(theme_choice), window, cx);
        let tray_theme_select =
            select_choices(theme_items(), theme_index(tray_theme_choice), window, cx);
        let lyrics_theme_select = select_choices(
            theme_items(),
            theme_index(lyrics_theme_choice(reyalpcisum_desktop_lyrics::theme())),
            window,
            cx,
        );
        let close_action_select =
            select_choices(close_action_items(), close_preference.index(), window, cx);
        let load_more_select = select_choices(
            load_more_items(),
            if load_more_on_scroll { 0 } else { 1 },
            window,
            cx,
        );
        let output_device_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(device_items),
                Some(IndexPath::new(selected_device_index)),
                window,
                cx,
            )
        });
        let theme_subscription = cx.subscribe(
            &theme_select,
            |this, _, event: &SelectEvent<SearchableVec<i18n::ChoiceItem<ThemeChoice>>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    this.theme_choice = *value;
                    this.save_settings();
                    cx.notify();
                }
            },
        );

        let locale_subscription = cx.subscribe_in(
            &locale_select,
            window,
            |this,
             _,
             event: &SelectEvent<SearchableVec<i18n::ChoiceItem<i18n::LocaleChoice>>>,
             window,
             cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    let choice = *value;
                    this.locale_choice = choice;
                    this.save_settings();
                    // fallback 文案与搜索文本均已缓存，切换语言必须一起失效。
                    this.song_row_cache.clear();
                    this.search_song_views = RefCell::new(None);
                    this.search_album_views = RefCell::new(None);
                    i18n::switch(choice, cx);
                    this.sync_locale_placeholders(window, cx);
                    this.host.tray_refresh_labels();
                }
            },
        );

        let tray_theme_subscription = cx.subscribe(
            &tray_theme_select,
            |this, _, event: &SelectEvent<SearchableVec<i18n::ChoiceItem<ThemeChoice>>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    this.tray_theme_choice = *value;
                    this.save_settings();
                    cx.notify();
                }
            },
        );

        let lyrics_theme_subscription = cx.subscribe(
            &lyrics_theme_select,
            |_, _, event: &SelectEvent<SearchableVec<i18n::ChoiceItem<ThemeChoice>>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    reyalpcisum_desktop_lyrics::set_theme(lyrics_theme_value(*value));
                    cx.notify();
                }
            },
        );

        let close_action_subscription = cx.subscribe(
            &close_action_select,
            |this, _, event: &SelectEvent<SearchableVec<i18n::ChoiceItem<CloseAction>>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    let action = *value;
                    this.close_preference = action;
                    action.save();
                    cx.notify();
                }
            },
        );

        let transparency_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(100.0)
                .step(1.0)
                .default_value(100.0 - reyalpcisum_desktop_lyrics::opacity() as f32)
        });
        let transparency_subscription =
            cx.subscribe(&transparency_slider, |_, _, event: &SliderEvent, cx| {
                let transparency = match event {
                    SliderEvent::Change(value) | SliderEvent::Release(value) => {
                        value.end().round().clamp(0.0, 100.0) as u8
                    }
                };
                reyalpcisum_desktop_lyrics::set_opacity(100u8.saturating_sub(transparency));
                cx.notify();
            });

        let base_color_picker = cx.new(|cx| {
            ColorPickerState::new(window, cx)
                .default_value(rgba_to_hsla(reyalpcisum_desktop_lyrics::base_color()))
        });
        let active_color_picker = cx.new(|cx| {
            ColorPickerState::new(window, cx)
                .default_value(rgba_to_hsla(reyalpcisum_desktop_lyrics::active_color()))
        });
        // Change(None) 表示清空，忽略即可：两个颜色始终有值，不做自动回退。
        let base_color_subscription =
            cx.subscribe(&base_color_picker, |_, _, event: &ColorPickerEvent, cx| {
                if let ColorPickerEvent::Change(Some(color)) = event {
                    reyalpcisum_desktop_lyrics::set_base_color(hsla_to_rgba(*color));
                    cx.notify();
                }
            });
        let active_color_subscription = cx.subscribe(
            &active_color_picker,
            |_, _, event: &ColorPickerEvent, cx| {
                if let ColorPickerEvent::Change(Some(color)) = event {
                    reyalpcisum_desktop_lyrics::set_active_color(hsla_to_rgba(*color));
                    cx.notify();
                }
            },
        );

        let output_device_subscription = cx.subscribe(
            &output_device_select,
            |this, _, event: &SelectEvent<SearchableVec<i18n::ChoiceItem<String>>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    let device = if value.is_empty() {
                        None
                    } else {
                        Some(value.clone())
                    };
                    this.output_device = device.clone().unwrap_or_default();
                    this.save_settings();
                    let _ = this
                        .host
                        .commands
                        .send(PlayerControllerCommand::SetOutputDevice { device });
                    cx.notify();
                }
            },
        );

        let load_more_subscription = cx.subscribe(
            &load_more_select,
            |this, _, event: &SelectEvent<SearchableVec<i18n::ChoiceItem<bool>>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    this.load_more_on_scroll = *value;
                    // 运行中切换模式不能让旧模式的“已到底”提示残留。
                    this.reset_load_more_notices();
                    this.last_list_scroll_load = None;
                    this.last_playlist_scroll_load = None;
                    this.last_search_scroll_load = None;
                    this.liked_last_load = None;
                    this.save_settings();
                    cx.notify();
                }
            },
        );

        let create_playlist_subscription =
            cx.subscribe_in(&new_playlist_input, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_new_playlist(cx);
                }
            });

        let login_subscription =
            cx.subscribe_in(&login_password, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_login(cx);
                }
            });
        let login_code_subscription =
            cx.subscribe_in(&login_code, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && this.phone_code_mode {
                    this.submit_login(cx);
                }
            });

        // 系统级关窗（Alt+F4 / 窗口管理器）也走同一份确认流程。
        let weak_view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = weak_view.update(cx, |this, cx| this.request_close(window, cx));
            false
        });

        // 窗口失活（点击应用外部 / Alt-Tab）时关闭标题栏语境菜单。
        let activation_subscription = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.close_user_menu(cx);
            }
        });

        let profile_store = ProfileStore::new(crate::APP_ID).ok();
        let has_cookie = service.has_cookie();
        let cached_session = profile_store
            .as_ref()
            .and_then(|store| store.load().ok())
            .flatten();
        let (auth_state, cached_profile, session_refreshable) = if !has_cookie {
            if let Some(store) = &profile_store {
                if let Err(error) = store.clear() {
                    eprintln!("Clearing orphaned session cache failed: {error}");
                }
            }
            (AuthState::SignedOut, None, false)
        } else if let Some(session) = cached_session {
            (
                AuthState::SignedIn,
                Some(session.profile),
                session.refreshable,
            )
        } else {
            (AuthState::Restoring, None, false)
        };
        let cached_home_state = if cached_profile.is_some() {
            HomeLoadState::Ready
        } else {
            HomeLoadState::Idle
        };

        // 控制器在播放任务里创建，启动时把已保存的输出设备排入命令队列，
        // 队列会在播放器就绪后按序消费。
        let _ = host
            .commands
            .send(PlayerControllerCommand::SetOutputDevice {
                device: if selected_device_id.is_empty() {
                    None
                } else {
                    Some(selected_device_id.clone())
                },
            });

        let mut view = Self {
            query,
            new_playlist_input,
            playlists: Vec::new(),
            playlists_state: HomeLoadState::Idle,
            playlists_revision: 0,
            playlist_songs: Vec::new(),
            playlist_song_ids: Vec::new(),
            playlist_song_cursor: 0,
            playlist_more_loading: false,
            playlist_more_error: None,
            playlist_end_notice: false,
            last_playlist_scroll_load: None,
            playlist_detail_state: HomeLoadState::Idle,
            playlist_revision: 0,
            create_playlist_open: false,
            album_description_open: false,
            logout_confirm_open: false,
            user_menu_open: false,
            auth_state,
            session_refreshable,
            profile_store,
            login_tab: LoginTab::Qr,
            qr_status: QrStatus::Idle,
            qr_key: String::new(),
            qr_image: None,
            phone_code_mode: false,
            login_busy: false,
            captcha_sending: false,
            captcha_sent: false,
            login_error: None,
            login_revision: 0,
            captcha_revision: 0,
            login_account,
            login_password,
            login_code,
            search_status: SearchStatus::Idle,
            search_query: String::new(),
            home_user: cached_profile,
            home_user_state: cached_home_state,
            home_recent: Vec::new(),
            home_recent_state: HomeLoadState::Idle,
            home_albums: Vec::new(),
            home_albums_state: HomeLoadState::Idle,
            home_revision: 0,
            search_songs: Vec::new(),
            playback_generation: 0,
            home_recent_request: 0,
            queue_songs: HashMap::new(),
            queue_song_pending: HashSet::new(),
            queue_song_attempted: HashSet::new(),
            queue_song_loading: false,
            heartbeat_state: HeartbeatState::Off,
            heartbeat_revision: 0,
            heartbeat_saved_queue: None,
            heartbeat_queue: None,
            heartbeat_playlist_id: None,
            favorite_playlist_id: None,
            library_songs: Vec::new(),
            library_songs_state: HomeLoadState::Idle,
            library_revision: 0,
            library_filter: LibraryFilter::All,
            library_visible: LIST_PAGE_STEP,
            liked_visible: LIST_PAGE_STEP,
            playlist_visible: LIST_PAGE_STEP,
            library_end_notice: false,
            liked_end_notice: false,
            last_list_scroll_load: None,
            liked_song_ids: Vec::new(),
            liked_songs: Vec::new(),
            liked_song_cursor: 0,
            liked_more_loading: false,
            liked_more_error: None,
            liked_last_load: None,
            liked_state: HomeLoadState::Idle,
            likes_revision: 0,
            library_albums: Vec::new(),
            library_albums_state: HomeLoadState::Idle,
            albums_revision: 0,
            album_similar: Vec::new(),
            album_meta: AlbumDetail::default(),
            album_dynamic: None,
            discover_playlists: Vec::new(),
            discover_albums: Vec::new(),
            discover_categories: Vec::new(),
            discover_state: HomeLoadState::Idle,
            discover_revision: 0,
            discover_tab: DiscoverTab::ForYou,
            search_albums: Vec::new(),
            song_count: 0,
            album_count: 0,
            song_has_more: false,
            album_has_more: false,
            search_song_more_loading: false,
            search_album_more_loading: false,
            search_song_end_notice: false,
            search_album_end_notice: false,
            search_filter: SearchFilter::All,
            search_song_cursor: 0,
            search_album_cursor: 0,
            last_search_scroll_load: None,
            search_revision: 0,
            search_song_views: RefCell::new(None),
            search_album_views: RefCell::new(None),
            song_row_cache: SongRowCache::default(),
            selected_song_id: None,
            nav: NavPage::Home,
            playlist_name: t!("nav.recent").to_string(),
            playlist_id: None,
            playlist_kind: CollectionKind::Playlist,
            playlist_cover: String::new(),
            view_history: vec![ViewState {
                nav: NavPage::Home,
                playlist: None,
                query: String::new(),
                filter: SearchFilter::All,
            }],
            history_index: 0,
            settings: saved_booleans,
            load_more_on_scroll,
            smooth_scroll,
            close_preference,
            theme_select,
            tray_theme_select,
            lyrics_theme_select,
            close_action_select,
            locale_select,
            output_device_select,
            audio_devices,
            output_device: selected_device_id,
            load_more_select,
            transparency_slider,
            base_color_picker,
            active_color_picker,
            theme_choice,
            locale_choice,
            tray_theme_choice,
            applied_dark: None,
            applied_system_dark: None,
            shared,
            service,
            focus_handle,
            progress,
            player_progress,
            volume_control,
            immersive_lyrics,
            immersive_progress,
            immersive_volume,
            content_scroll: ScrollHandle::new(),
            album_description_scroll: ScrollHandle::new(),
            fullscreen_overlay_scroll: ScrollHandle::new(),
            home_recent_scroll: VirtualListScrollHandle::new(),
            home_album_scroll: VirtualListScrollHandle::new(),
            discover_playlist_scroll: VirtualListScrollHandle::new(),
            discover_album_scroll: VirtualListScrollHandle::new(),
            library_album_scroll: VirtualListScrollHandle::new(),
            library_song_scroll: VirtualListScrollHandle::new(),
            liked_song_scroll: VirtualListScrollHandle::new(),
            playlist_song_scroll: VirtualListScrollHandle::new(),
            queue_song_scroll: VirtualListScrollHandle::new(),
            search_song_scroll: VirtualListScrollHandle::new(),
            search_album_scroll: VirtualListScrollHandle::new(),
            images,
            host,
            search_task: Task::ready(()),
            search_song_more_task: Task::ready(()),
            search_album_more_task: Task::ready(()),
            search_queue_task: Task::ready(()),
            queue_song_task: Task::ready(()),
            home_recent_task: Task::ready(()),
            home_task: Task::ready(()),
            library_task: Task::ready(()),
            likes_task: Task::ready(()),
            albums_task: Task::ready(()),
            discover_task: Task::ready(()),
            playlists_task: Task::ready(()),
            playlist_task: Task::ready(()),
            favorite_task: Task::ready(()),
            heartbeat_task: Task::ready(()),
            album_favorite_task: Task::ready(()),
            qr_task: Task::ready(()),
            login_task: Task::ready(()),
            captcha_task: Task::ready(()),
            restore_task: Task::ready(()),
            toast_message: None,
            toast_visible: false,
            toast_task: Task::ready(()),
            _subscriptions: vec![
                subscription,
                create_playlist_subscription,
                login_subscription,
                login_code_subscription,
                theme_subscription,
                locale_subscription,
                tray_theme_subscription,
                lyrics_theme_subscription,
                close_action_subscription,
                output_device_subscription,
                transparency_subscription,
                base_color_subscription,
                active_color_subscription,
                load_more_subscription,
                activation_subscription,
            ],
        };
        view.restore_session(cx);
        // 发现页依赖的 catalog 接口不需要登录，启动即加载，与账号状态解耦。
        view.load_discover(cx);
        view
    }

    /// 首页三个区块在 tokio 运行时并发请求，结果回到主线程视图各自更新。
    /// 已缓存的头像与昵称会保留到服务端确认，避免启动时闪烁。
    fn load_home(&mut self, cx: &mut Context<Self>) {
        self.song_row_cache.clear();
        self.home_revision += 1;
        let revision = self.home_revision;
        self.home_recent.clear();
        self.home_albums.clear();
        // Restoring 也需要发起校验请求，只有明确的 SignedOut 才跳过。
        if self.auth_state == AuthState::SignedOut {
            self.clear_account_data();
            // 发现页不依赖登录：游客也能看到推荐歌单与新碟。
            self.load_discover(cx);
            cx.notify();
            return;
        }
        self.home_user_state = HomeLoadState::Loading;
        self.home_recent_state = HomeLoadState::Loading;
        self.home_albums_state = HomeLoadState::Loading;
        // 列表页与首页并行取数；侧边栏计数等它们回来后统一刷新。
        self.load_library(cx);
        self.load_library_albums(cx);
        self.load_discover(cx);
        cx.notify();

        let service = self.service.clone();
        let (user_tx, user_rx) = tokio::sync::oneshot::channel();
        let (recent_tx, recent_rx) = tokio::sync::oneshot::channel();
        let (albums_tx, albums_rx) = tokio::sync::oneshot::channel();

        let user_service = service.clone();
        runtime::handle().spawn(async move {
            let result = user_service.login_status().await;
            let _ = user_tx.send(result);
        });
        let recent_service = service.clone();
        runtime::handle().spawn(async move {
            let result = recent_service
                .recently_played_songs(HOME_RECENT_LIMIT)
                .await;
            let _ = recent_tx.send(result);
        });
        runtime::handle().spawn(async move {
            let request = PageRequest::new(HOME_ALBUM_LIMIT, 0);
            let result = service.favorited_albums(&request).await;
            let _ = albums_tx.send(result);
        });

        self.home_task = cx.spawn(async move |this, cx| {
            let user = match user_rx.await {
                Ok(result) => result,
                Err(_) => Err(ServiceError::Request(
                    t!("auth.login_status_cancelled").to_string(),
                )),
            };
            let recent = match recent_rx.await {
                Ok(result) => result,
                Err(_) => Err(ServiceError::Request(
                    t!("auth.recent_cancelled").to_string(),
                )),
            };
            let albums = match albums_rx.await {
                Ok(result) => result,
                Err(_) => Err(ServiceError::Request(
                    t!("auth.albums_cancelled").to_string(),
                )),
            };
            let _ = this.update(cx, |view, cx| {
                if view.home_revision != revision {
                    return;
                }
                let mut invalid_session = false;
                match user {
                    Ok(Some(profile)) => {
                        let session = CachedSession::new(profile.clone(), view.session_refreshable);
                        if let Some(store) = &view.profile_store {
                            if let Err(error) = store.save(&session) {
                                eprintln!("Saving session cache failed: {error}");
                            }
                        }
                        view.home_user = Some(profile);
                        view.home_user_state = HomeLoadState::Ready;
                        view.auth_state = AuthState::SignedIn;
                        // 喜欢列表与用户歌单需要 uid，只有登录态确认后才能请求。
                        view.load_likes(cx);
                        view.load_playlists(cx);
                        if view.nav == NavPage::Playlist {
                            view.load_playlist(cx);
                        }
                    }
                    Ok(None) => invalid_session = true,
                    Err(error) => {
                        if matches!(error, ServiceError::AuthRequired(_)) {
                            invalid_session = true;
                        } else {
                            eprintln!("Home profile failed: {error}");
                            view.home_user_state = HomeLoadState::Failed(error.to_string());
                        }
                    }
                }
                match recent {
                    Ok(songs) => {
                        // API 的 limit 参数并非总能生效，首页只保留一屏能展示的数量。
                        view.home_recent =
                            songs.into_iter().take(HOME_RECENT_LIMIT as usize).collect();
                        view.home_recent_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        if matches!(error, ServiceError::AuthRequired(_)) {
                            invalid_session = true;
                        } else {
                            eprintln!("Recent plays failed: {error}");
                            view.home_recent_state = HomeLoadState::Failed(error.to_string());
                        }
                    }
                }
                match albums {
                    Ok(albums) => {
                        view.home_albums =
                            albums.into_iter().take(HOME_ALBUM_LIMIT as usize).collect();
                        view.home_albums_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        if matches!(error, ServiceError::AuthRequired(_)) {
                            invalid_session = true;
                        } else {
                            eprintln!("Saved albums failed: {error}");
                            view.home_albums_state = HomeLoadState::Failed(error.to_string());
                        }
                    }
                }
                if invalid_session {
                    view.invalidate_session();
                }
                cx.notify();
            });
        });
    }

    /// 清空所有账号相关数据，并让进行中的请求因 revision 失效。
    fn clear_account_data(&mut self) {
        // 让仍在飞行的首页/搜索结果失效，否则旧响应会把已退出的账号状态带回来。
        self.home_revision += 1;
        self.search_revision += 1;
        self.library_revision += 1;
        self.likes_revision += 1;
        self.albums_revision += 1;
        self.discover_revision += 1;
        self.playlists_revision += 1;
        self.playlist_revision += 1;
        self.home_user = None;
        self.home_user_state = HomeLoadState::Idle;
        self.home_recent.clear();
        self.home_recent_state = HomeLoadState::Idle;
        self.home_albums.clear();
        self.home_albums_state = HomeLoadState::Idle;
        self.library_songs.clear();
        self.library_songs_state = HomeLoadState::Idle;
        self.library_visible = LIST_PAGE_STEP;
        self.library_end_notice = false;
        self.liked_song_ids.clear();
        self.liked_songs.clear();
        self.liked_song_cursor = 0;
        self.liked_more_loading = false;
        self.liked_more_error = None;
        self.liked_last_load = None;
        self.liked_state = HomeLoadState::Idle;
        self.liked_visible = LIST_PAGE_STEP;
        self.liked_end_notice = false;
        self.reset_heartbeat();
        self.library_albums.clear();
        self.library_albums_state = HomeLoadState::Idle;
        self.discover_playlists.clear();
        self.discover_albums.clear();
        self.discover_categories.clear();
        self.discover_state = HomeLoadState::Idle;
        self.playlists.clear();
        self.playlists_state = HomeLoadState::Idle;
        self.favorite_playlist_id = None;
        self.playlist_id = None;
        self.playlist_kind = CollectionKind::Playlist;
        self.playlist_cover.clear();
        self.playlist_songs.clear();
        self.playlist_song_ids.clear();
        self.album_meta = AlbumDetail::default();
        self.album_dynamic = None;
        self.playlist_visible = LIST_PAGE_STEP;
        self.last_list_scroll_load = None;
        self.playlist_song_cursor = 0;
        self.playlist_more_loading = false;
        self.playlist_more_error = None;
        self.playlist_end_notice = false;
        self.last_playlist_scroll_load = None;
        self.playlist_detail_state = HomeLoadState::Idle;
        self.album_description_open = false;
        self.song_row_cache.clear();
    }

    /// 心动模式只在当前会话与当前账号内有效；退出或换号时不恢复旧队列。
    fn reset_heartbeat(&mut self) {
        self.heartbeat_revision = self.heartbeat_revision.wrapping_add(1);
        self.heartbeat_state = HeartbeatState::Off;
        self.heartbeat_saved_queue = None;
        self.heartbeat_queue = None;
        self.heartbeat_playlist_id = None;
    }

    /// 曲目页数据：最近播放来自真实接口，未登录时保持空状态。
    fn load_library(&mut self, cx: &mut Context<Self>) {
        self.song_row_cache.clear();
        self.library_revision += 1;
        let revision = self.library_revision;
        self.library_songs.clear();
        self.library_visible = LIST_PAGE_STEP;
        self.library_end_notice = false;
        self.last_list_scroll_load = None;
        if self.auth_state == AuthState::SignedOut {
            self.library_songs_state = HomeLoadState::Idle;
            return;
        }
        self.library_songs_state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.library_task = cx.spawn(async move |_, cx| {
            let result = runtime::scope(service.recently_played_songs(LIBRARY_SONG_LIMIT)).await;
            let _ = view.update(cx, |this, cx| {
                if this.library_revision != revision {
                    return;
                }
                match result {
                    Ok(songs) => {
                        this.library_songs = songs;
                        this.library_songs_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Library songs failed: {error}");
                        this.library_songs_state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 收藏页数据：先取喜欢的 ID，再按 ID 批量补歌名/艺人/封面。
    fn load_likes(&mut self, cx: &mut Context<Self>) {
        self.song_row_cache.clear();
        self.likes_revision += 1;
        let revision = self.likes_revision;
        self.liked_song_ids.clear();
        self.liked_songs.clear();
        self.liked_song_cursor = 0;
        self.liked_more_loading = false;
        self.liked_more_error = None;
        self.liked_last_load = None;
        self.liked_visible = LIST_PAGE_STEP;
        self.liked_end_notice = false;
        self.last_list_scroll_load = None;
        let Some(uid) = self.home_user.as_ref().map(|user| user.uid) else {
            self.liked_state = HomeLoadState::Idle;
            return;
        };
        self.liked_state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.likes_task = cx.spawn(async move |_, cx| {
            let result: Result<(Vec<u64>, Vec<Song>), ServiceError> = runtime::scope(async move {
                let ids = service
                    .ordered_liked_song_ids(&UserRequest::new(uid))
                    .await?;
                let shown: Vec<u64> = ids.iter().take(LIKED_DETAIL_LIMIT).copied().collect();
                let songs = service.songs_by_ids(&shown).await?;
                Ok((ids, songs))
            })
            .await;
            let _ = view.update(cx, |this, cx| {
                if this.likes_revision != revision {
                    return;
                }
                match result {
                    Ok((ids, songs)) => {
                        this.liked_song_ids = ids;
                        this.liked_songs = songs;
                        // 游标按 ID 推进：接口返回的详情可能缺项，不能用歌曲数当游标。
                        this.liked_song_cursor = this.liked_song_ids.len().min(LIKED_DETAIL_LIMIT);
                        this.liked_more_loading = false;
                        this.liked_more_error = None;
                        this.liked_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Liked songs failed: {error}");
                        this.liked_state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 喜欢列表还有未展开详情的 ID 时可以继续补页。
    fn liked_can_advance(&self) -> bool {
        !self.liked_more_loading
            && !self.liked_end_notice
            && self.liked_more_error.is_none()
            && self.liked_song_cursor < self.liked_song_ids.len()
    }

    /// 把下一页喜欢的歌曲 ID 补成详情；虚拟列表滚到接近末尾时自动调用。
    fn advance_liked_cursor(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.liked_can_advance() {
            return false;
        }
        let start = self.liked_song_cursor;
        let end = (start + LIKED_DETAIL_PAGE).min(self.liked_song_ids.len());
        let ids = self.liked_song_ids[start..end].to_vec();
        self.liked_more_loading = true;
        self.liked_more_error = None;
        self.liked_last_load = Some(Instant::now());
        let revision = self.likes_revision;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.likes_task = cx.spawn(async move |_, cx| {
            let result = runtime::scope(service.songs_by_ids(&ids)).await;
            let _ = view.update(cx, |this, cx| {
                this.liked_more_loading = false;
                if this.likes_revision != revision {
                    return;
                }
                match result {
                    Ok(songs) => {
                        let added = songs.len();
                        this.liked_song_cursor = end;
                        this.liked_songs.extend(songs);
                        // 按钮模式一次点击就应看到新行；滚动模式在底部同样立即补显，
                        // 避免“数据已到但界面还停在旧长度”的空窗。
                        let immediate = this.use_button_load() || this.content_near_bottom();
                        this.liked_visible = visible_after_append(
                            immediate,
                            this.liked_visible,
                            this.liked_songs.len(),
                        );
                        this.liked_end_notice = end_notice_for_result(
                            added,
                            this.liked_song_cursor < this.liked_song_ids.len(),
                        );
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("More liked songs failed: {error}");
                        this.liked_more_error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        });
        true
    }

    /// 列表复用页面滚动条：滚到阈值就推进喜欢列表的下一页。
    fn maybe_load_liked_more(&mut self, cx: &mut Context<Self>) {
        let viewing_liked = self.nav == NavPage::Favorites
            || (self.nav == NavPage::Songs && self.library_filter == LibraryFilter::Liked);
        if !should_auto_load(
            self.load_more_on_scroll,
            self.page_forces_button_load(),
            viewing_liked && self.content_near_bottom(),
            self.liked_more_loading,
            self.liked_last_load
                .is_some_and(|at| at.elapsed() < LOAD_MORE_THROTTLE),
        ) {
            return;
        }
        // 失败后允许继续滚动重试，但要留出冷却时间避免逐帧重发。
        if self.liked_more_error.is_some()
            && self
                .liked_last_load
                .is_some_and(|at| at.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        self.liked_more_error = None;
        self.advance_liked_cursor(cx);
    }

    /// 专辑页数据：已收藏专辑的完整列表。
    fn load_library_albums(&mut self, cx: &mut Context<Self>) {
        self.albums_revision += 1;
        let revision = self.albums_revision;
        self.library_albums.clear();
        if self.auth_state == AuthState::SignedOut {
            self.library_albums_state = HomeLoadState::Idle;
            return;
        }
        self.library_albums_state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.albums_task = cx.spawn(async move |_, cx| {
            let request = PageRequest::new(LIBRARY_ALBUM_LIMIT, 0);
            let result = runtime::scope(service.favorited_albums(&request)).await;
            let _ = view.update(cx, |this, cx| {
                if this.albums_revision != revision {
                    return;
                }
                match result {
                    Ok(albums) => {
                        this.library_albums = albums;
                        this.library_albums_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Saved albums failed: {error}");
                        this.library_albums_state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 发现页数据：推荐歌单、新碟与曲风分类互不依赖，一起刷新。
    fn load_discover(&mut self, cx: &mut Context<Self>) {
        self.discover_revision += 1;
        let revision = self.discover_revision;
        self.discover_playlists.clear();
        self.discover_albums.clear();
        self.discover_categories.clear();
        self.discover_state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.discover_task = cx.spawn(async move |_, cx| {
            let (playlists, albums, categories) = runtime::scope(async move {
                let request = PageRequest::new(DISCOVER_LIMIT, 0);
                // 网络卡住时也要给骨架屏一个明确结局，而不是无限 Loading。
                tokio::time::timeout(Duration::from_secs(15), async {
                    (
                        service.recommended_playlists(&request).await,
                        service.newest_albums().await,
                        service.playlist_categories().await,
                    )
                })
                .await
                .unwrap_or_else(|_| {
                    let error = || ServiceError::Request(t!("common.timeout").to_string());
                    (
                        Err::<Vec<CatalogPlaylist>, _>(error()),
                        Err::<Vec<CatalogAlbum>, _>(error()),
                        Err::<Vec<String>, _>(error()),
                    )
                })
            })
            .await;
            let _ = view.update(cx, |this, cx| {
                if this.discover_revision != revision {
                    return;
                }
                let auth_failed = matches!(&playlists, Err(ServiceError::AuthRequired(_)))
                    || matches!(&albums, Err(ServiceError::AuthRequired(_)))
                    || matches!(&categories, Err(ServiceError::AuthRequired(_)));
                if auth_failed {
                    if this.auth_state.is_signed_in() {
                        this.invalidate_session();
                    } else {
                        // 游客访问需要登录的推荐接口时只是提示登录，不把游客态当成会话失效。
                        this.discover_state =
                            HomeLoadState::Failed(t!("discover.sign_in_hint").to_string());
                    }
                    cx.notify();
                    return;
                }
                let failure = if let Err(error) = &playlists {
                    Some(error.to_string())
                } else if let Err(error) = &albums {
                    Some(error.to_string())
                } else {
                    categories.as_ref().err().map(ToString::to_string)
                };
                if let Ok(items) = playlists {
                    this.discover_playlists = items;
                }
                if let Ok(items) = albums {
                    this.discover_albums = items;
                }
                if let Ok(items) = categories {
                    this.discover_categories = items;
                }
                this.discover_state = match failure {
                    Some(message) => {
                        eprintln!("Discover failed: {message}");
                        HomeLoadState::Failed(message)
                    }
                    None => HomeLoadState::Ready,
                };
                cx.notify();
            });
        });
    }

    /// 侧边栏歌单；需要在登录资料拿到 uid 之后调用。
    fn load_playlists(&mut self, cx: &mut Context<Self>) {
        self.playlists_revision += 1;
        let revision = self.playlists_revision;
        self.playlists.clear();
        let Some(uid) = self.home_user.as_ref().map(|user| user.uid) else {
            self.playlists_state = HomeLoadState::Idle;
            return;
        };
        self.playlists_state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.playlists_task = cx.spawn(async move |_, cx| {
            let request = UserPlaylistRequest::new(uid).with_page(PLAYLIST_LIMIT, 0);
            let result = runtime::scope(service.user_playlists(&request)).await;
            let _ = view.update(cx, |this, cx| {
                if this.playlists_revision != revision {
                    return;
                }
                match result {
                    Ok(playlists) => {
                        let favorite_id = playlists
                            .iter()
                            .find(|item| item.is_liked)
                            .map(|item| item.id);
                        let favorite_changed = this.favorite_playlist_id != favorite_id;
                        this.favorite_playlist_id = favorite_id;
                        this.playlists = playlists;
                        this.playlists_state = HomeLoadState::Ready;
                        // 冷启动时详情可能先于歌单列表加载，此时要用刚解析出的红心 ID 重拉，
                        // 否则该入口会停留在未重排的 trackIds 之外的顺序。
                        let showing_favorite =
                            favorite_id.is_some() && this.playlist_id == favorite_id;
                        if this.nav == NavPage::Playlist
                            && ((favorite_changed && showing_favorite)
                                || matches!(this.playlist_detail_state, HomeLoadState::Idle))
                        {
                            this.load_playlist(cx);
                        }
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("User playlists failed: {error}");
                        this.playlists_state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 打开歌单或专辑：两者共用同一个详情页，只是取曲目 ID 的接口不同。
    /// 详情按 ID 请求，不依赖它是否出现在侧边栏列表里。
    fn load_playlist(&mut self, cx: &mut Context<Self>) {
        self.song_row_cache.clear();
        self.playlist_revision += 1;
        let revision = self.playlist_revision;
        self.playlist_songs.clear();
        self.playlist_song_ids.clear();
        self.album_similar.clear();
        self.album_meta = AlbumDetail::default();
        self.album_dynamic = None;
        self.playlist_visible = LIST_PAGE_STEP;
        self.playlist_song_cursor = 0;
        self.playlist_more_loading = false;
        self.playlist_more_error = None;
        self.playlist_end_notice = false;
        self.last_playlist_scroll_load = None;
        let Some(id) = self.playlist_id else {
            self.playlist_detail_state = HomeLoadState::Idle;
            return;
        };
        let kind = self.playlist_kind;
        // 只有红心歌单详情页改用喜欢列表的服务端顺序；普通歌单与专辑保持原接口顺序。
        let favorite_order_uid =
            if matches!(kind, CollectionKind::Playlist) && Some(id) == self.favorite_playlist_id {
                self.home_user.as_ref().map(|user| user.uid)
            } else {
                None
            };
        self.playlist_detail_state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.playlist_task = cx.spawn(async move |_, cx| {
            let result: Result<
                (
                    AlbumDetail,
                    Vec<Song>,
                    Vec<CatalogAlbum>,
                    Option<AlbumDynamic>,
                ),
                ServiceError,
            > = runtime::scope(async move {
                let detail = match kind {
                    CollectionKind::Album => service.album_detail(&AlbumRequest::new(id)).await?,
                    CollectionKind::Playlist => {
                        let playlist = service
                            .playlist_detail(&PlaylistDetailRequest::new(id))
                            .await?;
                        // 详情请求仍保留歌单标题；曲目顺序由唯一来源覆盖。
                        let song_ids = match favorite_order_uid {
                            Some(uid) => {
                                service
                                    .ordered_liked_song_ids(&UserRequest::new(uid))
                                    .await?
                            }
                            None => playlist.song_ids().to_vec(),
                        };
                        AlbumDetail {
                            name: playlist.name().to_string(),
                            song_ids,
                            ..Default::default()
                        }
                    }
                };
                let first_ids: Vec<u64> = detail
                    .song_ids
                    .iter()
                    .take(PLAYLIST_PAGE_SONGS)
                    .copied()
                    .collect();
                let songs = if first_ids.is_empty() {
                    Vec::new()
                } else {
                    service.songs_by_ids(&first_ids).await?
                };
                // 推荐与动态信息是附加信息，失败不应让曲目详情一起失败。
                let is_album = kind == CollectionKind::Album;
                let similar = if is_album && detail.artist_id != 0 {
                    service
                        .artist_albums(&ArtistAlbumRequest::new(detail.artist_id))
                        .await
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let dynamic = if is_album {
                    let request = AlbumRequest::new(id);
                    service.album_dynamic(&request).await.ok()
                } else {
                    None
                };
                Ok((detail, songs, similar, dynamic))
            })
            .await;
            let _ = view.update(cx, |this, cx| {
                if this.playlist_revision != revision {
                    return;
                }
                match result {
                    Ok((detail, songs, similar, dynamic)) => {
                        this.playlist_name = detail.name.clone();
                        this.playlist_song_ids = detail.song_ids.clone();
                        this.playlist_songs = songs;
                        this.album_similar = similar;
                        this.album_meta = detail;
                        this.album_dynamic = dynamic;
                        // 游标按 ID 推进：详情可能缺项，不能用歌曲数当游标。
                        this.playlist_song_cursor =
                            this.playlist_song_ids.len().min(PLAYLIST_PAGE_SONGS);
                        this.playlist_more_loading = false;
                        this.playlist_more_error = None;
                        this.playlist_detail_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Collection detail failed: {error}");
                        this.playlist_detail_state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 收藏状态优先用专辑动态接口，接口缺失时回退到本地已收藏列表。
    pub(crate) fn is_album_saved(&self, id: u64) -> bool {
        self.album_dynamic
            .map(|dynamic| dynamic.liked)
            .unwrap_or_else(|| self.library_albums.iter().any(|album| album.id == id))
    }

    /// 详情页的“In your library”：写操作走 `album_sub`，成功后同步两处状态。
    pub(super) fn toggle_album_favorite(&mut self, cx: &mut Context<Self>) {
        if self.playlist_kind != CollectionKind::Album || !self.auth_state.is_signed_in() {
            self.show_preview_toast(t!("album.sign_in_save").to_string(), cx);
            return;
        }
        let Some(id) = self.playlist_id else {
            return;
        };
        let subscribe = !self.is_album_saved(id);
        let service = self.service.clone();
        self.album_favorite_task = cx.spawn(async move |view, cx| {
            let result = runtime::scope(service.subscribe_album(id, subscribe)).await;
            let _ = view.update(cx, |this, cx| {
                if this.playlist_id != Some(id) || this.playlist_kind != CollectionKind::Album {
                    return;
                }
                match result {
                    Ok(()) => {
                        if subscribe {
                            let album = CatalogAlbum {
                                id,
                                name: if this.album_meta.name.is_empty() {
                                    this.playlist_name.clone()
                                } else {
                                    this.album_meta.name.clone()
                                },
                                artist: if this.album_meta.artist.is_empty() {
                                    this.album_artist(id, &this.playlist_songs)
                                } else {
                                    this.album_meta.artist.clone()
                                },
                                cover_url: if this.album_meta.cover_url.is_empty() {
                                    this.playlist_cover.clone()
                                } else {
                                    this.album_meta.cover_url.clone()
                                },
                            };
                            if !this.library_albums.iter().any(|item| item.id == id) {
                                this.library_albums.push(album);
                            }
                        } else {
                            this.library_albums.retain(|album| album.id != id);
                        }
                        if let Some(dynamic) = &mut this.album_dynamic {
                            dynamic.liked = subscribe;
                            if subscribe {
                                dynamic.liked_count = dynamic.liked_count.saturating_add(1);
                            } else {
                                dynamic.liked_count = dynamic.liked_count.saturating_sub(1);
                            }
                        }
                        this.show_preview_toast(
                            if subscribe {
                                t!("album.added")
                            } else {
                                t!("album.removed")
                            },
                            cx,
                        );
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Save album failed: {error}");
                        this.show_preview_toast(t!("album.update_failed").to_string(), cx);
                    }
                }
                cx.notify();
            });
        });
    }

    /// 还有未展开的曲目且没有并发请求时才允许推进游标。
    fn playlist_can_advance(&self) -> bool {
        self.nav == NavPage::Playlist
            && !self.playlist_more_loading
            && !self.playlist_end_notice
            && self.playlist_more_error.is_none()
            && !matches!(self.playlist_detail_state, HomeLoadState::Failed(_))
            && self.playlist_song_cursor < self.playlist_song_ids.len()
    }

    /// 把下一页曲目 ID 补成歌曲详情并追加到列表。
    fn advance_playlist_cursor(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.playlist_can_advance() {
            return false;
        }
        let start = self.playlist_song_cursor;
        let end = (start + PLAYLIST_PAGE_SONGS).min(self.playlist_song_ids.len());
        let ids = self.playlist_song_ids[start..end].to_vec();
        let first_page = start == 0;
        self.playlist_more_loading = true;
        self.playlist_more_error = None;
        self.last_playlist_scroll_load = Some(Instant::now());
        let revision = self.playlist_revision;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.playlist_task = cx.spawn(async move |_, cx| {
            let result = runtime::scope(service.songs_by_ids(&ids)).await;
            let _ = view.update(cx, |this, cx| {
                this.playlist_more_loading = false;
                if this.playlist_revision != revision {
                    return;
                }
                match result {
                    Ok(songs) => {
                        let added = songs.len();
                        // 缺失详情的 ID 也跳过，避免失败时游标停在同一页反复请求。
                        this.playlist_song_cursor = end;
                        this.playlist_songs.extend(songs);
                        let immediate = this.use_button_load() || this.content_near_bottom();
                        this.playlist_visible = visible_after_append(
                            immediate,
                            this.playlist_visible,
                            this.playlist_songs.len(),
                        );
                        this.playlist_end_notice = end_notice_for_result(
                            added,
                            this.playlist_song_cursor < this.playlist_song_ids.len(),
                        );
                        this.playlist_detail_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Playlist songs failed: {error}");
                        let message = error.to_string();
                        if first_page {
                            this.playlist_detail_state = HomeLoadState::Failed(message);
                        } else {
                            this.playlist_more_error = Some(message);
                        }
                    }
                }
                cx.notify();
            });
        });
        true
    }

    /// 滚动到底部附近时推进一页；短间隔内只触发一次。
    fn maybe_load_playlist_more(&mut self, cx: &mut Context<Self>) {
        if !should_auto_load(
            self.load_more_on_scroll,
            self.page_forces_button_load(),
            self.content_near_bottom(),
            self.playlist_more_loading,
            self.last_playlist_scroll_load
                .is_some_and(|at| at.elapsed() < LOAD_MORE_THROTTLE),
        ) {
            return;
        }
        if self.playlist_more_error.is_some()
            && self
                .last_playlist_scroll_load
                .is_some_and(|at| at.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        self.playlist_more_error = None;
        self.advance_playlist_cursor(cx);
    }

    /// 从列表的完整 ID 顺序中取出「点击曲 + 其后所有歌曲」，作为新的播放队列。
    /// 点击曲不在列表中时退回只播放它自己。
    fn play_ids_from(
        &mut self,
        ids: Vec<u64>,
        start_song_id: u64,
        known: Vec<Song>,
        cx: &mut Context<Self>,
    ) {
        let song_ids = match ids.iter().position(|&id| id == start_song_id) {
            Some(index) => ids[index..].to_vec(),
            None => vec![start_song_id],
        };
        self.selected_song_id = Some(start_song_id);
        self.sync_favorite(start_song_id, cx);
        let queue_ids: HashSet<u64> = song_ids.iter().copied().collect();
        for song in known {
            if queue_ids.contains(&song.id()) {
                self.queue_songs.insert(song.id(), song);
            }
        }
        // 队列详情可能补全专辑/封面，队列前缀的行展示缓存必须失效。
        self.song_row_cache.clear();
        // 新一轮列表播放允许重新尝试上一轮失败的详情请求。
        self.queue_song_attempted
            .retain(|id| !queue_ids.contains(id));
        let start_url = self
            .queue_songs
            .get(&start_song_id)
            .and_then(|song| song.audio_url().map(str::to_string));
        self.playback_generation = self.playback_generation.wrapping_add(1);
        self.send_command(PlayerControllerCommand::PlayQueueAt {
            song_ids,
            start_song_id,
            start_url,
        });
    }

    /// 播放新曲目时立即对齐收藏按钮，不等接口回填。
    fn sync_favorite(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let liked = self.liked_song_ids.contains(&song_id);
        reyalpcisum_desktop_lyrics::set_liked(liked);
        self.shared.update(cx, |shared, cx| {
            shared.set_favorite(liked);
            cx.notify();
        });
    }

    fn play_library_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let ids = self.library_songs.iter().map(Song::id).collect();
        let known = self.library_songs.clone();
        self.play_ids_from(ids, song_id, known, cx);
    }

    fn play_liked_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let ids = if self.liked_song_ids.contains(&song_id) {
            self.liked_song_ids.clone()
        } else {
            self.liked_songs.iter().map(Song::id).collect()
        };
        let known = self.liked_songs.clone();
        self.play_ids_from(ids, song_id, known, cx);
    }

    fn play_playlist_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let ids = self.playlist_song_ids.clone();
        let known = self.playlist_songs.clone();
        self.play_ids_from(ids, song_id, known, cx);
    }

    /// 首页最近歌曲卡片借用「最近播放」完整列表，而不是首页只展示的几首。
    fn play_home_recent_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        if self.library_songs.iter().any(|song| song.id() == song_id) {
            let ids = self.library_songs.iter().map(Song::id).collect();
            let known = self.library_songs.clone();
            self.play_ids_from(ids, song_id, known, cx);
            return;
        }

        // 首页最近列表与完整最近列表并行加载；完整列表还没到时就等它，
        // 避免把首页展示的少量歌曲误当成整个最近播放队列。
        // 先把这次点击视为新的播放意图，让旧搜索补页立即失效。
        self.playback_generation = self.playback_generation.wrapping_add(1);
        let generation = self.playback_generation;
        self.home_recent_request = self.home_recent_request.wrapping_add(1);
        let request = self.home_recent_request;
        let initial_song = self.shared.read(cx).player().song_id();
        let service = self.service.clone();
        self.home_recent_task = cx.spawn(async move |this, cx| {
            let result = runtime::scope(service.recently_played_songs(LIBRARY_SONG_LIMIT)).await;
            let _ = this.update(cx, |view, cx| {
                let current_song = view.shared.read(cx).player().song_id();
                if view.home_recent_request != request
                    || view.playback_generation != generation
                    || current_song != initial_song
                {
                    return;
                }
                let songs = result.unwrap_or_else(|error| {
                    eprintln!("Home recent playback failed: {error}");
                    Vec::new()
                });
                let source = if songs.iter().any(|song| song.id() == song_id) {
                    songs
                } else {
                    // 完整列表请求失败或已变化时，退回首页首屏，至少保证点击有响应。
                    view.home_recent.clone()
                };
                let ids = source.iter().map(Song::id).collect();
                view.play_ids_from(ids, song_id, source, cx);
            });
        });
    }

    fn play_search_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let ids = self.search_songs.iter().map(Song::id).collect();
        let known = self.search_songs.clone();
        let query = self.search_query.clone();
        let offset = self.search_song_cursor as u32;
        let song_count = self.song_count;
        self.play_ids_from(ids, song_id, known, cx);
        let generation = self.playback_generation;
        self.spawn_search_queue_backfill(query, offset, song_count, generation, cx);
    }

    /// 把首屏之后的搜索结果逐页追加到队列；新列表播放会让旧任务因代际不符停止。
    fn spawn_search_queue_backfill(
        &mut self,
        query: String,
        mut offset: u32,
        song_count: u64,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        if query.is_empty() {
            return;
        }
        let service = self.service.clone();
        self.search_queue_task = cx.spawn(async move |this, cx| {
            while (offset as u64) < song_count {
                let request = SearchRequest::new(query.clone())
                    .with_limit(SEARCH_QUEUE_BACKFILL_PAGE)
                    .with_offset(offset)
                    .with_kind(SearchType::Single);
                let result = runtime::scope(service.search(&request)).await;
                let mut next_offset = None;
                let alive = this.update(cx, |view, cx| {
                    if view.playback_generation != generation {
                        return false;
                    }
                    match result {
                        Ok(result) => {
                            let songs = result.songs;
                            if songs.is_empty() {
                                return false;
                            }
                            let added = songs.len() as u32;
                            let ids = songs.iter().map(Song::id).collect::<Vec<_>>();
                            for song in songs {
                                view.queue_songs.insert(song.id(), song);
                            }
                            view.song_row_cache.clear();
                            view.send_command(PlayerControllerCommand::Enqueue { song_ids: ids });
                            next_offset = Some(offset.saturating_add(added));
                            cx.notify();
                            true
                        }
                        Err(error) => {
                            eprintln!("Search queue backfill failed: {error}");
                            false
                        }
                    }
                });
                let Ok(alive) = alive else {
                    break;
                };
                if !alive {
                    break;
                }
                match next_offset {
                    Some(next) => offset = next,
                    None => break,
                }
            }
        });
    }

    /// 收藏按钮：真实写入「我喜欢的音乐」，成功后更新列表与播放条状态。
    pub(super) fn toggle_like(&mut self, cx: &mut Context<Self>) {
        let Some(song_id) = self.shared.read(cx).player().song_id() else {
            self.show_preview_toast(t!("immersive.no_song").to_string(), cx);
            return;
        };
        let liked = !self.liked_song_ids.contains(&song_id);
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.favorite_task = cx.spawn(async move |_, cx| {
            let result =
                runtime::scope(service.like_song(&LikeRequest::new(song_id).with_liked(liked)))
                    .await;
            let _ = view.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        if liked {
                            if !this.liked_song_ids.contains(&song_id) {
                                this.liked_song_ids.push(song_id);
                            }
                            this.load_likes(cx);
                        } else {
                            this.liked_song_ids.retain(|id| *id != song_id);
                            this.liked_songs.retain(|song| song.id() != song_id);
                        }
                        if this.favorite_playlist_id.is_some()
                            && this.nav == NavPage::Playlist
                            && this.playlist_id == this.favorite_playlist_id
                        {
                            this.load_playlist(cx);
                        }
                        reyalpcisum_desktop_lyrics::set_liked(liked);
                        this.shared.update(cx, |shared, cx| {
                            shared.set_favorite(liked);
                            cx.notify();
                        });
                        this.show_preview_toast(
                            if liked {
                                t!("player.add_liked")
                            } else {
                                t!("player.remove_liked")
                            },
                            cx,
                        );
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(ServiceError::Api { code: 301, .. }) => {
                        this.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
                    }
                    Err(error) => {
                        eprintln!("Like song failed: {error}");
                        this.show_preview_toast(
                            t!("player.liked_update_failed", error = error).to_string(),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        });
    }

    /// 心动模式：会话内开启/关闭，不改变 `PlaybackMode` 的三态循环。
    pub(super) fn toggle_heartbeat(&mut self, cx: &mut Context<Self>) {
        match self.heartbeat_state {
            HeartbeatState::Pending => return,
            HeartbeatState::On => {
                self.disable_heartbeat(cx);
                return;
            }
            HeartbeatState::Off => {}
        }

        if !self.auth_state.is_signed_in() {
            self.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
            return;
        }
        let Some(uid) = self.home_user.as_ref().map(|user| user.uid) else {
            self.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
            return;
        };
        let (song_id, saved_queue, was_shuffled) = {
            let player = self.shared.read(cx).player();
            let Some(song_id) = player.song_id() else {
                self.show_preview_toast(t!("immersive.no_song").to_string(), cx);
                return;
            };
            (song_id, player.queue_ids().to_vec(), player.shuffle())
        };

        // 进入待切换态后，期间点击会被忽略，不支持取消。
        self.heartbeat_revision = self.heartbeat_revision.wrapping_add(1);
        let revision = self.heartbeat_revision;
        self.heartbeat_state = HeartbeatState::Pending;
        self.heartbeat_saved_queue = None;
        self.heartbeat_queue = None;
        cx.notify();

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        let cached_playlist = self.heartbeat_playlist_id;
        self.heartbeat_task = cx.spawn(async move |_, cx| {
            let playlist_id = match cached_playlist {
                Some(id) => Ok(id),
                None => {
                    // 红心歌单通常排在第一页，取大页一次找全。
                    let request = UserPlaylistRequest::new(uid).with_page(1000, 0);
                    match runtime::scope(service.favorite_playlist_id(&request)).await {
                        Ok(Some(id)) => Ok(id),
                        Ok(None) => Err(HeartbeatFailure::NoFavoritePlaylist),
                        Err(error) => Err(HeartbeatFailure::Service(error)),
                    }
                }
            };
            let result = match playlist_id {
                Ok(playlist_id) => runtime::scope(service.heartbeat_songs(song_id, playlist_id))
                    .await
                    .map(|songs| (playlist_id, songs))
                    .map_err(HeartbeatFailure::Service),
                Err(error) => Err(error),
            };

            let _ = view.update(cx, |this, cx| {
                if this.heartbeat_state != HeartbeatState::Pending
                    || this.heartbeat_revision != revision
                {
                    return;
                }
                let (current_song, current_queue) = {
                    let player = this.shared.read(cx).player();
                    (player.song_id(), player.queue_ids().to_vec())
                };
                // 请求期间切歌或整条换队列：放弃本次结果，不覆盖用户的新选择。
                if current_song != Some(song_id) || current_queue != saved_queue {
                    this.heartbeat_state = HeartbeatState::Off;
                    this.show_preview_toast(t!("player.heartbeat_interrupted").to_string(), cx);
                    cx.notify();
                    return;
                }
                match result {
                    Ok((playlist_id, songs)) => {
                        if songs.is_empty() {
                            this.heartbeat_state = HeartbeatState::Off;
                            this.show_preview_toast(t!("player.heartbeat_empty").to_string(), cx);
                            cx.notify();
                            return;
                        }
                        let queue = build_heartbeat_queue(song_id, songs.iter().map(Song::id));
                        this.heartbeat_playlist_id = Some(playlist_id);
                        this.heartbeat_saved_queue = Some(saved_queue);
                        this.heartbeat_queue = Some(queue.clone());
                        this.heartbeat_state = HeartbeatState::On;
                        this.send_command(PlayerControllerCommand::ReorderQueue {
                            song_ids: queue,
                        });
                        // `ReorderQueue` 会关闭随机播放；用户原本开着就恢复模式，
                        // 不把心动模式做成第四种播放模式。
                        if was_shuffled {
                            this.send_command(PlayerControllerCommand::SetShuffle {
                                enabled: true,
                            });
                        }
                        this.show_preview_toast(t!("player.heartbeat_on").to_string(), cx);
                    }
                    Err(HeartbeatFailure::NoFavoritePlaylist) => {
                        this.heartbeat_state = HeartbeatState::Off;
                        this.show_preview_toast(
                            t!("player.heartbeat_no_favorite_playlist").to_string(),
                            cx,
                        );
                    }
                    Err(HeartbeatFailure::Service(ServiceError::AuthRequired(_))) => {
                        this.heartbeat_state = HeartbeatState::Off;
                        this.invalidate_session();
                        this.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
                    }
                    Err(HeartbeatFailure::Service(ServiceError::Api { code: 301, .. })) => {
                        this.heartbeat_state = HeartbeatState::Off;
                        this.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
                    }
                    Err(HeartbeatFailure::Service(error)) => {
                        this.heartbeat_state = HeartbeatState::Off;
                        eprintln!("Heartbeat mode failed: {error}");
                        this.show_preview_toast(
                            t!("player.heartbeat_failed", error = error).to_string(),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        });
    }

    /// 关闭心动模式：队列仍属于本次心动会话时恢复开启前的快照；
    /// 被其他播放操作整条替换过则放弃恢复，避免旧队列覆盖新队列。
    fn disable_heartbeat(&mut self, cx: &mut Context<Self>) {
        let expected = self.heartbeat_queue.take();
        let saved = self.heartbeat_saved_queue.take();
        self.heartbeat_revision = self.heartbeat_revision.wrapping_add(1);
        self.heartbeat_state = HeartbeatState::Off;

        let (current_song, current_queue, was_shuffled) = {
            let player = self.shared.read(cx).player();
            (player.song_id(), player.queue_ids().to_vec(), player.shuffle())
        };

        if let (Some(expected), Some(saved)) = (expected, saved) {
            if same_song_set(&current_queue, &expected) {
                let shuffle_order = was_shuffled.then(|| saved.clone());
                match current_song {
                    Some(current) if !saved.is_empty() && !saved.contains(&current) => {
                        // 当前歌不在旧队列里：恢复旧队列并从它的队首继续。
                        self.send_command(PlayerControllerCommand::PlayQueueAt {
                            song_ids: saved,
                            start_song_id: current,
                            start_url: None,
                        });
                    }
                    _ => {
                        self.send_command(PlayerControllerCommand::ReorderQueue {
                            song_ids: saved,
                        });
                    }
                }
                if let Some(order) = shuffle_order {
                    // 用保存的顺序重新开启随机，既保留模式也还原可见顺序。
                    self.send_command(PlayerControllerCommand::Shuffle { order });
                }
            }
        }
        self.show_preview_toast(t!("player.heartbeat_off").to_string(), cx);
        cx.notify();
    }

    /// cookie 失效或用户退出：清掉内存状态、cookie 与资料缓存。
    fn invalidate_session(&mut self) {
        self.auth_state = AuthState::SignedOut;
        self.session_refreshable = false;
        self.clear_account_data();
        if let Some(store) = &self.profile_store {
            if let Err(error) = store.clear() {
                eprintln!("Clearing session cache failed: {error}");
            }
        }
        if let Err(error) = self.service.clear_cookie() {
            eprintln!("Clearing expired session failed: {error}");
        }
    }

    pub(super) fn go_to_view(
        &mut self,
        nav: NavPage,
        playlist: Option<CollectionRef>,
        cx: &mut Context<Self>,
    ) {
        let (query, filter) = if nav == NavPage::Search && !self.search_query.is_empty() {
            (self.search_query.clone(), self.search_filter)
        } else {
            (String::new(), SearchFilter::All)
        };
        // “See all” 没有指定歌单时，退到侧边栏第一份歌单，避免停在无名空页。
        let playlist = if nav == NavPage::Playlist && playlist.is_none() {
            self.playlists.first().map(|item| {
                CollectionRef::playlist(item.id, item.name.clone(), item.cover_url.clone())
            })
        } else {
            playlist
        };
        let next = ViewState {
            nav,
            playlist,
            query,
            filter,
        };
        if next == self.view_history[self.history_index] {
            return;
        }

        self.view_history.truncate(self.history_index + 1);
        self.view_history.push(next);
        if self.view_history.len() > MAX_VIEW_HISTORY {
            let overflow = self.view_history.len() - MAX_VIEW_HISTORY;
            self.view_history.drain(..overflow);
        }
        self.history_index = self.view_history.len() - 1;
        let current = self.view_history[self.history_index].clone();
        self.apply_view(&current);
        if current.nav == NavPage::Playlist {
            self.load_playlist(cx);
        }
        if current.nav == NavPage::Discover && matches!(self.discover_state, HomeLoadState::Idle) {
            self.load_discover(cx);
        }
        if current.nav == NavPage::RecentlyPlayed
            && matches!(self.library_songs_state, HomeLoadState::Idle)
        {
            self.load_library(cx);
        }
        cx.notify();
    }

    fn apply_view(&mut self, view: &ViewState) {
        self.nav = view.nav;
        let collection = view.playlist.clone();
        self.playlist_id = collection.as_ref().map(|item| item.id);
        self.playlist_kind = collection
            .as_ref()
            .map_or(CollectionKind::Playlist, |item| item.kind);
        self.playlist_cover = collection
            .as_ref()
            .map(|item| item.cover_url.clone())
            .unwrap_or_default();
        self.playlist_name = collection
            .map(|item| item.name)
            .unwrap_or_else(|| t!("nav.recent").to_string());
        self.search_query = view.query.clone();
        self.search_filter = view.filter;
        self.reset_load_more_notices();
    }

    pub(super) fn step_history(&mut self, delta: isize, cx: &mut Context<Self>) {
        let target = self.history_index as isize + delta;
        if target < 0 || target >= self.view_history.len() as isize {
            return;
        }
        self.history_index = target as usize;
        let view = self.view_history[self.history_index].clone();
        self.apply_view(&view);
        if view.nav == NavPage::Playlist {
            self.load_playlist(cx);
        }
        if view.nav == NavPage::RecentlyPlayed
            && matches!(self.library_songs_state, HomeLoadState::Idle)
        {
            self.load_library(cx);
        }
        cx.notify();
    }

    pub(super) fn history_back_available(&self) -> bool {
        self.history_index > 0
    }

    pub(super) fn history_forward_available(&self) -> bool {
        self.history_index + 1 < self.view_history.len()
    }

    pub(super) fn open_create_playlist(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.auth_state.is_signed_in() {
            self.show_preview_toast(t!("playlist.sign_in_create").to_string(), cx);
            self.open_sign_in(cx);
            return;
        }
        self.new_playlist_input.update(cx, |state, cx| {
            state.set_value(t!("playlist.new_default"), window, cx);
            state.focus(window, cx);
        });
        self.create_playlist_open = true;
        cx.notify();
    }

    fn submit_new_playlist(&mut self, cx: &mut Context<Self>) {
        let name = self.new_playlist_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        if !self.auth_state.is_signed_in() {
            self.create_playlist_open = false;
            self.show_preview_toast(t!("playlist.sign_in_create").to_string(), cx);
            self.open_sign_in(cx);
            return;
        }
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.create_playlist_open = false;
        self.playlists_task = cx.spawn(async move |_, cx| {
            let result = runtime::scope(service.create_playlist(&name)).await;
            let _ = view.update(cx, |this, cx| {
                match result {
                    Ok(id) => {
                        if !this.playlists.iter().any(|item| item.id == id) {
                            this.playlists.push(CatalogPlaylist {
                                id,
                                name: name.clone(),
                                cover_url: String::new(),
                                track_count: 0,
                                is_liked: false,
                            });
                        }
                        this.playlists_state = HomeLoadState::Ready;
                        this.go_to_view(
                            NavPage::Playlist,
                            Some(CollectionRef::playlist(id, name.clone(), String::new())),
                            cx,
                        );
                        this.show_preview_toast(
                            t!("playlist.created", name = name).to_string(),
                            cx,
                        );
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Creating playlist failed: {error}");
                        this.show_preview_toast(
                            t!("playlist.create_failed", error = error).to_string(),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        });
    }

    fn render_create_playlist_dialog(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let cancel = dialog::dialog_button(
            cx,
            "create-playlist-cancel",
            "Cancel",
            dialog::DialogAction::Cancel,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.create_playlist_open = false;
            cx.notify();
        }));
        let confirm = dialog::dialog_button(
            cx,
            "create-playlist-confirm",
            "Create",
            dialog::DialogAction::Primary,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.submit_new_playlist(cx);
        }));

        div()
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .right(px(0.0))
            .bottom(px(0.0))
            .flex()
            .items_center()
            .justify_center()
            .bg(metrics::alpha(0x00000033))
            .occlude()
            .child(
                dialog::dialog_surface(1.0)
                    .child(
                        div()
                            .text_size(metrics::text_px(17.0))
                            .font_weight(FontWeight(650.0))
                            .text_color(metrics::text())
                            .child(t!("playlist.new_default")),
                    )
                    .child(
                        Input::new(&self.new_playlist_input)
                            .w_full()
                            .text_size(metrics::text_px(13.0)),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(12.0))
                            .child(cancel)
                            .child(confirm),
                    ),
            )
    }

    /// 专辑简介全文：独立的阅读窗口，不复用确认对话框的双按钮布局。
    fn render_album_description_dialog(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let close = dialog::dialog_button(
            cx,
            "album-description-close",
            "Close",
            dialog::DialogAction::Cancel,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.album_description_open = false;
            cx.notify();
        }));

        div()
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .right(px(0.0))
            .bottom(px(0.0))
            .flex()
            .items_center()
            .justify_center()
            .bg(metrics::alpha(0x00000033))
            .occlude()
            .child(
                dialog::dialog_surface(1.0)
                    .w(px(460.0))
                    .max_w(px(460.0))
                    .child(
                        div()
                            .w_full()
                            .text_size(metrics::text_px(17.0))
                            .font_weight(FontWeight(650.0))
                            .text_color(metrics::text())
                            .child(self.album_meta.name.clone()),
                    )
                    .child({
                        let scroll = self.album_description_scroll.clone();
                        div()
                            .relative()
                            .max_h(px(360.0))
                            .w_full()
                            .child(
                                div()
                                    .id("album-description-scroll")
                                    .max_h(px(360.0))
                                    .w_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&scroll)
                                    .child(
                                        div()
                                            .w_full()
                                            .text_size(metrics::text_px(13.0))
                                            .line_height(metrics::line_px(20.0))
                                            .text_color(metrics::secondary())
                                            .child(self.album_meta.description.clone()),
                                    ),
                            )
                            .child(
                                div().absolute().inset_0().child(
                                    Scrollbar::new(&self.album_description_scroll)
                                        .id("album-description-scrollbar")
                                        .axis(ScrollbarAxis::Vertical)
                                        .viewport_from_layout(),
                                ),
                            )
                    })
                    .child(close),
            )
    }

    pub(super) fn open_album_description(&mut self, cx: &mut Context<Self>) {
        self.album_description_open = true;
        cx.notify();
    }

    fn render_logout_confirm_dialog(
        &self,
        progress: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cancel =
            dialog::dialog_button(cx, "logout-cancel", "Cancel", dialog::DialogAction::Cancel)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.logout_confirm_open = false;
                    cx.notify();
                }));
        let confirm = dialog::dialog_button(
            cx,
            "logout-confirm",
            t!("auth.sign_out"),
            dialog::DialogAction::Destructive,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.confirm_logout(cx);
        }));

        dialog::confirm_dialog(
            t!("logout.title"),
            t!("logout.message"),
            cancel,
            confirm,
            progress,
        )
    }

    pub(super) fn open_logout_confirm(&mut self, cx: &mut Context<Self>) {
        self.user_menu_open = false;
        self.logout_confirm_open = true;
        cx.notify();
    }

    pub(super) fn toggle_user_menu(&mut self, cx: &mut Context<Self>) {
        self.user_menu_open = !self.user_menu_open;
        cx.notify();
    }

    pub(super) fn close_user_menu(&mut self, cx: &mut Context<Self>) {
        if self.user_menu_open {
            self.user_menu_open = false;
            cx.notify();
        }
    }

    fn confirm_logout(&mut self, cx: &mut Context<Self>) {
        self.perform_logout(cx);
    }

    /// 关窗入口：询问框已打开时直接关主窗口，否则按偏好执行。
    pub(super) fn request_close(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.host.close_dialog_is_open() {
            self.host.close_main_window(cx);
            return;
        }
        match self.close_preference {
            CloseAction::Ask => self.host.open_close_dialog(cx),
            CloseAction::Quit => self.host.quit(cx),
            CloseAction::Minimize => self.host.close_main_window(cx),
        }
    }

    pub(super) fn open_sign_in(&mut self, cx: &mut Context<Self>) {
        self.close_user_menu(cx);
        if self.nav != NavPage::Login {
            self.go_to_view(NavPage::Login, None, cx);
        }
        if self.login_tab == LoginTab::Qr {
            self.start_qr_login(cx);
        }
    }

    pub(super) fn show_preview_toast(
        &mut self,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.toast_message = Some(message.into());
        self.toast_visible = true;
        self.toast_task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |view, cx| {
                view.toast_visible = false;
                cx.notify();
            });
            // 等淡出动画结束后再移除文本。
            cx.background_executor()
                .timer(Duration::from_millis(220))
                .await;
            let _ = this.update(cx, |view, cx| {
                view.toast_message = None;
                cx.notify();
            });
        });
        cx.notify();
    }

    /// 共享快照已由播放任务写入；这里只同步当前主窗口自己的选择状态。
    /// 返回本地状态是否变化；调用方还需在 SharedState 变化时重绘根视图，
    /// 因为播放条/沉浸页在 render 中直接读取共享快照。
    pub(super) fn apply_playback_event(
        &mut self,
        event: &PlayerControllerEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut changed = false;
        if let PlayerControllerEvent::CurrentSongChanged {
            song_id: Some(song_id),
        } = event
        {
            if self.selected_song_id != Some(*song_id) {
                self.selected_song_id = Some(*song_id);
                changed = true;
            }
        }
        if matches!(
            event,
            PlayerControllerEvent::QueueChanged { .. }
                | PlayerControllerEvent::CurrentSongChanged { .. }
        ) {
            changed |= self.prune_queue_song_cache(cx);
        }
        changed
    }

    /// 队列或当前曲变化后，丢弃不再属于队列、也不是当前曲的详情缓存。
    /// 返回是否真的丢弃了缓存项。
    fn prune_queue_song_cache(&mut self, cx: &mut Context<Self>) -> bool {
        let (queue_ids, current) = {
            let player = self.shared.read(cx).player();
            (player.queue_ids().to_vec(), player.song_id())
        };
        let queue_set: HashSet<u64> = queue_ids.into_iter().collect();
        let keep = |id: &u64| queue_set.contains(id) || Some(*id) == current;
        let before = self.queue_songs.len()
            + self.queue_song_pending.len()
            + self.queue_song_attempted.len();
        self.queue_songs.retain(|id, _| keep(id));
        self.queue_song_pending.retain(|id| keep(id));
        self.queue_song_attempted.retain(|id| keep(id));
        before
            != self.queue_songs.len()
                + self.queue_song_pending.len()
                + self.queue_song_attempted.len()
    }

    /// 为队列页可见但缺少详情的 ID 按批请求；失败/缺项只记录，不重复请求。
    fn ensure_queue_song_details(&mut self, visible_ids: &[u64], cx: &mut Context<Self>) {
        const QUEUE_DETAIL_BATCH: usize = 50;
        if self.queue_song_loading {
            return;
        }
        let mut requested = Vec::new();
        for id in visible_ids {
            if self.queue_songs.contains_key(id)
                || self.queue_song_pending.contains(id)
                || self.queue_song_attempted.contains(id)
            {
                continue;
            }
            requested.push(*id);
            if requested.len() >= QUEUE_DETAIL_BATCH {
                break;
            }
        }
        if requested.is_empty() {
            return;
        }
        self.queue_song_pending.extend(requested.iter().copied());
        self.queue_song_loading = true;
        let service = self.service.clone();
        self.queue_song_task = cx.spawn(async move |this, cx| {
            let result = runtime::scope(service.songs_by_ids(&requested)).await;
            let _ = this.update(cx, |view, cx| {
                view.queue_song_loading = false;
                for id in &requested {
                    view.queue_song_pending.remove(id);
                }
                let queue_ids = view.shared.read(cx).player().queue_ids().to_vec();
                let queue_set: HashSet<u64> = queue_ids.into_iter().collect();
                match result {
                    Ok(songs) => {
                        let returned: HashSet<u64> = songs.iter().map(Song::id).collect();
                        for song in songs {
                            if queue_set.contains(&song.id()) {
                                view.queue_songs.insert(song.id(), song);
                            }
                        }
                        view.song_row_cache.clear();
                        for id in &requested {
                            if !returned.contains(id) && queue_set.contains(id) {
                                view.queue_song_attempted.insert(*id);
                            }
                        }
                    }
                    Err(error) => {
                        eprintln!("Queue song details failed: {error}");
                        view.queue_song_attempted
                            .extend(requested.iter().filter(|id| queue_set.contains(id)));
                    }
                }
                cx.notify();
            });
        });
    }

    fn start_search(&mut self, query: String, cx: &mut Context<Self>) {
        let keywords = query.trim().to_string();
        if keywords.is_empty() {
            return;
        }

        self.search_query = keywords.clone();
        self.search_filter = SearchFilter::All;
        self.search_song_cursor = 0;
        self.search_album_cursor = 0;
        self.search_songs.clear();
        self.search_albums.clear();
        self.song_count = 0;
        self.album_count = 0;
        self.song_has_more = false;
        self.album_has_more = false;
        self.search_song_more_loading = false;
        self.search_album_more_loading = false;
        self.search_song_end_notice = false;
        self.search_album_end_notice = false;
        self.last_search_scroll_load = None;
        self.search_song_more_task = Task::ready(());
        self.search_album_more_task = Task::ready(());
        self.search_revision += 1;
        let revision = self.search_revision;
        self.search_status = SearchStatus::Loading;
        cx.notify();

        let service = self.service.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let song_request =
            SearchRequest::new(keywords.clone()).with_limit(SEARCH_PAGE_SONGS as u32);
        let album_request = SearchRequest::new(keywords)
            .with_limit(SEARCH_PAGE_ALBUMS as u32)
            .with_kind(SearchType::Album);
        runtime::handle().spawn(async move {
            let songs = service.search(&song_request).await;
            let albums = service.search(&album_request).await;
            let _ = sender.send((songs, albums));
        });

        self.search_task = cx.spawn(async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(_) => (
                    Err(ServiceError::Request(t!("search.cancelled").to_string())),
                    Err(ServiceError::Request(t!("search.cancelled").to_string())),
                ),
            };
            let _ = this.update(cx, |view, cx| {
                if view.search_revision != revision {
                    return;
                }
                match result {
                    (Ok(songs), Ok(albums)) => {
                        view.song_count = songs.song_count;
                        view.album_count = albums.album_count;
                        view.song_has_more = songs
                            .has_more
                            .unwrap_or(view.song_count > songs.songs.len() as u64);
                        view.album_has_more = albums
                            .has_more
                            .unwrap_or(view.album_count > albums.albums.len() as u64);
                        view.search_song_cursor = songs.songs.len();
                        view.search_album_cursor = albums.albums.len();
                        view.search_songs = songs.songs;
                        view.search_albums = albums.albums;
                        view.search_status = SearchStatus::Idle;
                    }
                    (Err(error), _) | (_, Err(error)) => {
                        eprintln!("Search failed: {error}");
                        view.search_status = SearchStatus::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 多区块页面无法用滚动表达“加载哪一个”，固定使用按钮。
    fn page_forces_button_load(&self) -> bool {
        match self.nav {
            // 单曲列表与专辑网格各自独立分页，滚动无法表达加载哪一个。
            NavPage::Search => matches!(self.search_filter, SearchFilter::All),
            // 这些页面由多个区块/网格组成；若未来加入分页，统一走按钮。
            NavPage::Home | NavPage::Discover => true,
            _ => false,
        }
    }

    fn use_button_load(&self) -> bool {
        !self.load_more_on_scroll || self.page_forces_button_load()
    }

    /// 当前页面真正参与分页的滚动区域。
    /// 页面内容高度不够时，内部虚拟列表/网格也可能先于页面到底。
    fn active_scroll_handles(&self) -> Vec<&ScrollHandle> {
        match self.nav {
            NavPage::Search => match self.search_filter {
                SearchFilter::All => vec![
                    self.search_song_scroll.base_handle(),
                    self.search_album_scroll.base_handle(),
                ],
                SearchFilter::Songs => vec![self.search_song_scroll.base_handle()],
                SearchFilter::Albums => vec![self.search_album_scroll.base_handle()],
            },
            NavPage::Favorites => vec![self.liked_song_scroll.base_handle()],
            NavPage::Playlist => vec![self.playlist_song_scroll.base_handle()],
            NavPage::Songs if self.library_filter == LibraryFilter::Liked => {
                vec![self.liked_song_scroll.base_handle()]
            }
            NavPage::Songs | NavPage::RecentlyPlayed => {
                vec![self.library_song_scroll.base_handle()]
            }
            _ => Vec::new(),
        }
    }

    /// 页面内容或当前页面的内部列表是否已接近底部。
    ///
    /// 页面自身可滚动时用页面判底；内部列表只有确实可滚动（`max > 0`）
    /// 且接近底部才算数。页面与内部列表都不可滚动时，说明内容不足一屏，
    /// 允许补页，直到出现滚动或没有下一页。
    fn content_near_bottom(&self) -> bool {
        // 阈值与参考稿一样随窗口缩放，偏移和 max 都是实际像素。
        let threshold = metrics::scaled(LOAD_MORE_THRESHOLD);
        let page_max = self.content_scroll.max_offset().y.as_f32().max(0.0);
        let page_offset = self.content_scroll.offset().y.as_f32();
        if page_max > 0.0 && near_bottom(page_max, page_offset, threshold) {
            return true;
        }

        let mut any_scrollable = false;
        for handle in self.active_scroll_handles() {
            let max = handle.max_offset().y.as_f32().max(0.0);
            if max <= 0.0 {
                continue;
            }
            any_scrollable = true;
            if near_bottom(max, handle.offset().y.as_f32(), threshold) {
                return true;
            }
        }
        page_max <= 0.0 && !any_scrollable
    }

    fn reset_load_more_notices(&mut self) {
        self.library_end_notice = false;
        self.liked_end_notice = false;
        self.playlist_end_notice = false;
        self.search_song_end_notice = false;
        self.search_album_end_notice = false;
    }

    /// 平滑滚动在捕获阶段接管事件后，分页仍需在冒泡 listener 之外触发。
    fn maybe_load_more_on_scroll(&mut self, cx: &mut Context<Self>) {
        if self.use_button_load() {
            return;
        }
        self.maybe_load_search_more(cx);
        self.maybe_load_playlist_more(cx);
        self.maybe_load_liked_more(cx);
        self.maybe_expand_visible_list(cx);
    }

    /// 页面滚到底部时多行展开：列表只构建当前可见的一段，避免进场卡顿。
    fn maybe_expand_visible_list(&mut self, cx: &mut Context<Self>) {
        if !should_auto_load(
            self.load_more_on_scroll,
            self.page_forces_button_load(),
            self.content_near_bottom(),
            false,
            self.last_list_scroll_load
                .is_some_and(|at| at.elapsed() < LOAD_MORE_THROTTLE),
        ) {
            return;
        }
        self.expand_visible_rows(false, cx);
    }

    /// 渐进列表展开下一页；按钮模式一次展开当前已加载的全部行。
    /// 返回是否真的展开过，避免按钮点击重复通知。
    fn expand_visible_rows(&mut self, to_end: bool, cx: &mut Context<Self>) -> bool {
        let library = self.nav == NavPage::RecentlyPlayed
            || (self.nav == NavPage::Songs && self.library_filter != LibraryFilter::Liked);
        let liked = self.nav == NavPage::Favorites
            || (self.nav == NavPage::Songs && self.library_filter == LibraryFilter::Liked);
        let (current, total) = if library {
            (self.library_visible, self.library_songs.len())
        } else if liked {
            (self.liked_visible, self.liked_songs.len())
        } else if self.nav == NavPage::Playlist {
            (self.playlist_visible, self.playlist_songs.len())
        } else {
            return false;
        };
        if current >= total {
            return false;
        }
        let next = if to_end {
            total
        } else {
            (current + LIST_PAGE_STEP).min(total)
        };
        if library {
            self.library_visible = next;
        } else if liked {
            self.liked_visible = next;
        } else {
            self.playlist_visible = next;
        }
        self.last_list_scroll_load = Some(Instant::now());
        cx.notify();
        true
    }

    fn load_more_busy(&self) -> bool {
        self.liked_more_loading || self.playlist_more_loading
    }

    /// 按钮模式：一次点击 = 展开本地行 + 推进服务端游标。
    fn load_more_current(&mut self, cx: &mut Context<Self>) {
        if self.load_more_busy() {
            return;
        }
        let expanded = self.expand_visible_rows(true, cx);
        let viewing_liked = self.nav == NavPage::Favorites
            || (self.nav == NavPage::Songs && self.library_filter == LibraryFilter::Liked);
        if viewing_liked {
            self.liked_more_error = None;
            let advanced = self.liked_can_advance() && self.advance_liked_cursor(cx);
            if !expanded && !advanced {
                self.liked_end_notice = true;
            }
        } else if self.nav == NavPage::Playlist {
            self.playlist_more_error = None;
            let advanced = self.playlist_can_advance() && self.advance_playlist_cursor(cx);
            if !expanded && !advanced {
                self.playlist_end_notice = true;
            }
        } else if !expanded {
            self.library_end_notice = true;
        }
        cx.notify();
    }

    fn search_more_loading(&self, filter: SearchFilter) -> bool {
        match filter {
            SearchFilter::Songs => self.search_song_more_loading,
            SearchFilter::Albums => self.search_album_more_loading,
            SearchFilter::All => false,
        }
    }

    fn set_search_end_notice(&mut self, filter: SearchFilter, value: bool) {
        match filter {
            SearchFilter::Songs => self.search_song_end_notice = value,
            SearchFilter::Albums => self.search_album_end_notice = value,
            SearchFilter::All => {}
        }
    }

    /// 搜索页的单个结果区（单曲列表或专辑网格）按按钮补下一页。
    fn load_more_search(&mut self, filter: SearchFilter, cx: &mut Context<Self>) {
        if self.search_more_loading(filter) {
            return;
        }
        if !self.advance_search_cursor(Some(filter), cx) {
            self.set_search_end_notice(filter, true);
        }
        cx.notify();
    }

    /// 单曲/专辑 tab 的搜索结果是滚动加载的，这里推进一页游标。
    /// 返回是否真的前进了（到底后返回 false，避免自动填充死循环）。
    fn advance_search_cursor(
        &mut self,
        filter: Option<SearchFilter>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.nav != NavPage::Search {
            return false;
        }
        let filter = filter.unwrap_or(self.search_filter);
        if self.search_more_loading(filter) || !self.search_can_advance(Some(filter)) {
            return false;
        }

        let (kind, limit, offset, total) = match filter {
            SearchFilter::Songs => (
                SearchType::Single,
                SEARCH_PAGE_SONGS as u32,
                self.search_song_cursor as u32,
                self.song_count,
            ),
            SearchFilter::Albums => (
                SearchType::Album,
                SEARCH_PAGE_ALBUMS as u32,
                self.search_album_cursor as u32,
                self.album_count,
            ),
            SearchFilter::All => return false,
        };
        if offset as u64 >= total {
            return false;
        }

        match filter {
            SearchFilter::Songs => self.search_song_more_loading = true,
            SearchFilter::Albums => self.search_album_more_loading = true,
            SearchFilter::All => {}
        }
        self.last_search_scroll_load = Some(Instant::now());
        let revision = self.search_revision;
        let request = SearchRequest::new(self.search_query.clone())
            .with_limit(limit)
            .with_offset(offset)
            .with_kind(kind);
        let service = self.service.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        runtime::handle().spawn(async move {
            let result = service.search(&request).await;
            let _ = sender.send((kind, result));
        });

        let task = cx.spawn(async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(_) => (
                    kind,
                    Err(ServiceError::Request(t!("search.cancelled").to_string())),
                ),
            };
            let _ = this.update(cx, |view, cx| {
                match kind {
                    SearchType::Single => view.search_song_more_loading = false,
                    SearchType::Album => view.search_album_more_loading = false,
                    _ => {}
                }
                if view.search_revision != revision {
                    return;
                }
                match result {
                    (SearchType::Single, Ok(result)) => {
                        let added = result.songs.len();
                        let total = result.song_count;
                        let cursor = view.search_song_cursor + added;
                        let has_more =
                            added > 0 && result.has_more.unwrap_or(total > cursor as u64);
                        view.song_has_more = has_more;
                        view.song_count = total;
                        view.search_songs.extend(result.songs);
                        view.search_song_cursor = cursor;
                        view.search_song_end_notice = end_notice_for_result(added, has_more);
                        view.search_status = SearchStatus::Idle;
                    }
                    (SearchType::Album, Ok(result)) => {
                        let added = result.albums.len();
                        let total = result.album_count;
                        let cursor = view.search_album_cursor + added;
                        let has_more =
                            added > 0 && result.has_more.unwrap_or(total > cursor as u64);
                        view.album_has_more = has_more;
                        view.album_count = total;
                        view.search_albums.extend(result.albums);
                        view.search_album_cursor = cursor;
                        view.search_album_end_notice = end_notice_for_result(added, has_more);
                        view.search_status = SearchStatus::Idle;
                    }
                    (_, Err(error)) => {
                        // 补页失败只保留现有结果并恢复按钮，不能把另一区块也变成错误页。
                        eprintln!("Search more failed: {error}");
                    }
                    _ => {}
                }
                cx.notify();
            });
        });
        match kind {
            SearchType::Single => self.search_song_more_task = task,
            SearchType::Album => self.search_album_more_task = task,
            _ => {}
        }
        true
    }

    /// 滚动监听：位置到阈值就推进一页（不看滚动方向，向上滚也允许多加载）。
    fn maybe_load_search_more(&mut self, cx: &mut Context<Self>) {
        let filter = match self.search_filter {
            SearchFilter::Songs => SearchFilter::Songs,
            SearchFilter::Albums => SearchFilter::Albums,
            SearchFilter::All => return,
        };
        if !should_auto_load(
            self.load_more_on_scroll,
            self.page_forces_button_load(),
            self.content_near_bottom(),
            self.search_more_loading(filter),
            self.last_search_scroll_load
                .is_some_and(|at| at.elapsed() < LOAD_MORE_THROTTLE),
        ) {
            return;
        }
        self.advance_search_cursor(Some(filter), cx);
    }

    /// 当前 tab 是否还有下一页可加载。
    fn search_can_advance(&self, filter: Option<SearchFilter>) -> bool {
        match filter.unwrap_or(self.search_filter) {
            SearchFilter::Songs => {
                !self.search_song_end_notice
                    && self.song_has_more
                    && (self.search_song_cursor as u64) < self.song_count
            }
            SearchFilter::Albums => {
                !self.search_album_end_notice
                    && self.album_has_more
                    && (self.search_album_cursor as u64) < self.album_count
            }
            SearchFilter::All => false,
        }
    }

    /// 点击搜索框以外的位置时让它失焦（参考稿依赖浏览器原生焦点行为）。
    fn blur_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.query.read(cx).focus_handle(cx).is_focused(window);
        if !focused {
            return;
        }
        window.blur(cx);
        cx.notify();
    }

    fn send_command(&self, command: PlayerControllerCommand) {
        let _ = self.host.commands.send(command);
    }

    /// 不在 UI 侧判断该发 Pause 还是 Resume；交给控制器按权威状态决定。
    fn toggle_playback(&mut self, cx: &mut Context<Self>) {
        let has_track = self.shared.read(cx).player().track().is_some();
        if !has_track {
            return;
        }
        self.send_command(PlayerControllerCommand::TogglePlayPause);
    }

    /// 托盘“加入喜欢”：没有当前歌曲时给出明确提示。
    fn add_favorite(&mut self, cx: &mut Context<Self>) {
        self.toggle_like(cx);
    }

    /// 语言切换后输入框占位符不会随 render 重算，必须显式同步。
    fn sync_locale_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_playlist_input.update(cx, |state, cx| {
            state.set_placeholder(t!("playlist.name_placeholder"), window, cx);
        });
        self.login_account.update(cx, |state, cx| {
            state.set_placeholder(t!("login.account_placeholder"), window, cx);
        });
        self.login_password.update(cx, |state, cx| {
            state.set_placeholder(t!("login.password"), window, cx);
        });
        self.login_code.update(cx, |state, cx| {
            state.set_placeholder(t!("login.verification_code"), window, cx);
        });
    }

    fn setting_enabled(&self, key: &'static str) -> bool {
        self.settings.get(key).copied().unwrap_or(false)
    }

    /// 任何设置变更后立即落盘，避免重启后丢失。
    fn save_settings(&self) {
        StoredSettings {
            booleans: self.settings.clone(),
            theme: self.theme_choice,
            locale: self.locale_choice,
            tray_theme: self.tray_theme_choice,
            load_more_on_scroll: self.load_more_on_scroll,
            output_device: self.output_device.clone(),
        }
        .save();
    }

    /// 设置页切换后同步到唯一的滚动补间状态。
    fn sync_smooth_scroll(&mut self, cx: &mut Context<Self>) {
        let enabled = self.setting_enabled("settings-smooth-scroll");
        let view = cx.entity().downgrade();
        self.smooth_scroll.update(cx, |smooth, _| {
            smooth.set_enabled(enabled);
            smooth.set_view(view);
        });
    }

    /// 主视图内的缩放命中区：透明覆盖层，只在主窗口可缩放时生成。
    ///
    /// 先四边、后四角，四角因此命中优先；命中带全部朝窗口内侧展开，
    /// 避免被父级裁剪。按下时先 `stop_propagation`，事件不会继续冒泡到
    /// `window_border` 的 backdrop 再次触发 resize。最大化、全屏，以及
    /// `Decorations::Client { tiling }` 中已经贴边的方向都不生成。
    fn render_resize_handles(window: &mut Window) -> AnyElement {
        let edge = px(RESIZE_EDGE);
        let corner = px(RESIZE_CORNER);
        let mut handles: Vec<AnyElement> = Vec::new();

        if let Some(tiling) = resize_tiling(window) {
            let zone = |edge: ResizeEdge, cursor: CursorStyle| {
                div()
                    .cursor(cursor)
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        if window.is_resizable() {
                            window.start_window_resize(edge);
                        }
                    })
            };

            if !tiling.top {
                handles.push(
                    zone(ResizeEdge::Top, CursorStyle::ResizeUpDown)
                        .absolute()
                        .top(px(0.0))
                        .left(corner)
                        .right(corner)
                        .h(edge)
                        .into_any_element(),
                );
            }
            if !tiling.bottom {
                handles.push(
                    zone(ResizeEdge::Bottom, CursorStyle::ResizeUpDown)
                        .absolute()
                        .bottom(px(0.0))
                        .left(corner)
                        .right(corner)
                        .h(edge)
                        .into_any_element(),
                );
            }
            if !tiling.left {
                handles.push(
                    zone(ResizeEdge::Left, CursorStyle::ResizeLeftRight)
                        .absolute()
                        .left(px(0.0))
                        .top(corner)
                        .bottom(corner)
                        .w(edge)
                        .into_any_element(),
                );
            }
            if !tiling.right {
                handles.push(
                    zone(ResizeEdge::Right, CursorStyle::ResizeLeftRight)
                        .absolute()
                        .right(px(0.0))
                        .top(corner)
                        .bottom(corner)
                        .w(edge)
                        .into_any_element(),
                );
            }
            if !tiling.top && !tiling.left {
                handles.push(
                    zone(ResizeEdge::TopLeft, CursorStyle::ResizeUpLeftDownRight)
                        .absolute()
                        .top(px(0.0))
                        .left(px(0.0))
                        .w(corner)
                        .h(corner)
                        .into_any_element(),
                );
            }
            if !tiling.top && !tiling.right {
                handles.push(
                    zone(ResizeEdge::TopRight, CursorStyle::ResizeUpRightDownLeft)
                        .absolute()
                        .top(px(0.0))
                        .right(px(0.0))
                        .w(corner)
                        .h(corner)
                        .into_any_element(),
                );
            }
            if !tiling.bottom && !tiling.left {
                handles.push(
                    zone(ResizeEdge::BottomLeft, CursorStyle::ResizeUpRightDownLeft)
                        .absolute()
                        .bottom(px(0.0))
                        .left(px(0.0))
                        .w(corner)
                        .h(corner)
                        .into_any_element(),
                );
            }
            if !tiling.bottom && !tiling.right {
                handles.push(
                    zone(ResizeEdge::BottomRight, CursorStyle::ResizeUpLeftDownRight)
                        .absolute()
                        .bottom(px(0.0))
                        .right(px(0.0))
                        .w(corner)
                        .h(corner)
                        .into_any_element(),
                );
            }
        }

        div()
            .absolute()
            .inset_0()
            .children(handles)
            .into_any_element()
    }

    /// 每帧重建当前可滚动区域列表；虚拟列表在各自渲染时补充注册。
    fn register_scroll_areas(&self, cx: &mut Context<Self>) {
        let content = self.content_scroll.clone();
        let dialog = self.album_description_scroll.clone();
        let overlay = self.fullscreen_overlay_scroll.clone();
        self.smooth_scroll.update(cx, |smooth, _| {
            smooth.clear_areas();
            smooth.register_area("app-content", content);
            smooth.register_area("album-description", dialog);
            smooth.register_area("immersive-overlay", overlay);
        });
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_smooth_scroll(cx);
        self.register_scroll_areas(cx);
        let page_scroll_y = self.content_scroll.offset().y;
        let smooth = self.smooth_scroll.clone();
        smooth.update(cx, |this, _| this.begin_frame(page_scroll_y));
        // 主题：下拉选择即时生效；"跟随系统" 跟随窗口的明暗外观。
        let dark = match self.theme_choice {
            ThemeChoice::Light => false,
            ThemeChoice::Dark => true,
            ThemeChoice::System => window.appearance() == WindowAppearance::Dark,
        };
        metrics::set_dark(dark);
        // 托盘主题独立选择；"跟随系统" 与窗口外观保持一致。
        let tray_dark = match self.tray_theme_choice {
            ThemeChoice::Light => false,
            ThemeChoice::Dark => true,
            ThemeChoice::System => window.appearance() == WindowAppearance::Dark,
        };
        self.host.tray_set_theme(tray_dark);
        if self.applied_dark != Some(dark) {
            self.applied_dark = Some(dark);
            theme::apply_mode(dark, cx);
            self.host.tray_set_theme(dark);
        }
        // 桌面歌词 auto 主题只跟随操作系统外观，不随应用/托盘主题变化。
        let system_dark = window.appearance() == WindowAppearance::Dark;
        if self.applied_system_dark != Some(system_dark) {
            self.applied_system_dark = Some(system_dark);
            reyalpcisum_desktop_lyrics::set_system_dark(system_dark);
        }

        // 本帧整体等比缩放：窗口全屏/变大时字号、间距与控件一起放大。
        metrics::set_window_scale(metrics::window_scale(window));
        let mut layout = metrics::Layout::from_window(window);
        // 窄窗口自动紧凑仍保留；窗口足够大时由设置项决定。
        // 自动触发只作用于本帧 layout，不写回 settings，因此不会被持久化。
        layout.small = layout.small || self.setting_enabled("settings-compact");
        // 侧边栏折叠同理：窄窗口本来就折叠，宽窗口由设置项决定；
        // 自动折叠不写回设置。宽度按参考稿曲线平滑过渡，文字与徽标同步淡入淡出。
        let sidebar_collapsed = self.setting_enabled("settings-sidebar-collapsed");
        let sidebar_expanded = transition(
            ("sidebar-expanded", "value"),
            if sidebar_collapsed { 0.0_f32 } else { 1.0_f32 },
            Transition::new(Duration::from_millis(320)).easing(Easing::CubicBezier {
                x1: 0.25,
                y1: 0.1,
                x2: 0.25,
                y2: 1.0,
            }),
            window,
            cx,
        );
        let sidebar_base_width = layout.sidebar_width;
        layout.sidebar_width = 76.0 + (sidebar_base_width - 76.0) * sidebar_expanded;

        // 长列表用「虚拟列表 + 游标」组合：内容不足一屏时的补页由列表的可见
        // 区间驱动，不再在外层滚动容器上逐帧填满，否则大歌单会一次拉完。

        // 沉浸式播放页：对齐 HTML 的 480ms 上滑/下滑。
        let lyrics_open = transition(
            ("immersive-lyrics", "open"),
            if self.shared.read(cx).show_lyrics() {
                1.0_f32
            } else {
                0.0_f32
            },
            Transition::new(Duration::from_millis(480)).easing(Easing::CubicBezier {
                x1: 0.25,
                y1: 0.1,
                x2: 0.25,
                y2: 1.0,
            }),
            window,
            cx,
        );
        // Toast：对齐 HTML 的 220ms 淡入/淡出 + 8px 上浮。
        let toast_open = transition(
            ("app-toast", "open"),
            if self.toast_visible { 1.0_f32 } else { 0.0_f32 },
            Transition::new(Duration::from_millis(220)).easing(Easing::CubicBezier {
                x1: 0.25,
                y1: 0.1,
                x2: 0.25,
                y2: 1.0,
            }),
            window,
            cx,
        );
        let toast = self.toast_message.as_deref().map(|message| {
            div()
                .absolute()
                .bottom(px(32.0 + (1.0 - toast_open) * 8.0))
                .left(px(0.0))
                .right(px(0.0))
                .flex()
                .justify_center()
                .opacity(toast_open)
                .child(
                    div()
                        .rounded_full()
                        .bg(metrics::dark_surface())
                        .text_color(metrics::cover_white())
                        .shadow_xs()
                        .px(px(14.0))
                        .py(px(8.0))
                        .text_size(metrics::text_px(11.0))
                        .child(message.to_string()),
                )
        });
        // 确认对话框：220ms 淡入 + 10px 上浮，统一丝滑减速曲线。
        let confirm_dialog_open = transition(
            ("dialog-confirm", "open"),
            if self.logout_confirm_open {
                1.0_f32
            } else {
                0.0_f32
            },
            Transition::new(Duration::from_millis(220)).easing(Easing::CubicBezier {
                x1: 0.25,
                y1: 0.1,
                x2: 0.25,
                y2: 1.0,
            }),
            window,
            cx,
        );

        // 沉浸页完全展开后，把背后的常规界面透明化：覆盖层圆角的抗锯齿
        // 不再叠在浅色标题栏/播放条上，四角就不会出现白边。
        let immersive_open = lyrics_open >= 0.999;
        let root_background = if immersive_open {
            presentation::immersive_tint(self.shared.read(cx).player().track())
        } else {
            metrics::surface()
        };
        let root = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .track_focus(&self.focus_handle)
            .bg(root_background)
            .text_color(cx.theme().foreground)
            // 参考稿的搜索框靠浏览器原生焦点失焦；GPUI 需要手动处理：
            // 点击任意非搜索框位置时让输入框失焦（搜索框自身会 stop_propagation）。
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.blur_search(window, cx);
                    this.close_user_menu(cx);
                }),
            )
            .child(self.render_titlebar(&layout, immersive_open, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .when(immersive_open, |el| el.opacity(0.0))
                    .child(self.render_sidebar(&layout, sidebar_expanded, window, cx))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(
                                div()
                                    .id("app-content-scroll")
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.content_scroll)
                                    .when(!layout.fullscreen, |el| {
                                        el.rounded_br(window_rounding::radius())
                                    })
                                    .px(px(layout.content_padding_x))
                                    .pt(px(layout.content_padding_top))
                                    .pb(px(layout.content_padding_bottom))
                                    .child(
                                        div()
                                            .w_full()
                                            .child(self.render_page(window, cx))
                                            // 对齐 HTML `.page`：320ms 淡入 + 5px 上移。
                                            .with_animation(
                                                ElementId::Name(
                                                    format!(
                                                        "page-{}-{}",
                                                        self.nav.label(),
                                                        self.playlist_name
                                                    )
                                                    .into(),
                                                ),
                                                Animation::new(Duration::from_millis(320))
                                                    .with_easing(ease_out_quint()),
                                                |el, delta| {
                                                    el.opacity(0.65 + 0.35 * delta)
                                                        .top(px(5.0 * (1.0 - delta)))
                                                },
                                            ),
                                    ),
                            )
                            // 滚动条必须放在滚动容器外面：放到里面会跟着内容一起滚走。
                            // 右侧 8px 让给缩放手柄：滚动条的滑块/轨道整体向内收，
                            // 避免按下时被透明命中区抢走事件（滚轮不受影响）。
                            .child(
                                div()
                                    .absolute()
                                    .top(px(0.0))
                                    .bottom(px(0.0))
                                    .left(px(0.0))
                                    .right(px(RESIZE_EDGE))
                                    .child(
                                        Scrollbar::new(&self.content_scroll)
                                            .id("app-content-scrollbar")
                                            .axis(ScrollbarAxis::Vertical)
                                            .viewport_from_layout(),
                                    ),
                            ),
                    ),
            )
            .child(self.render_player_bar(&layout, immersive_open, window, cx))
            // 菜单放在内容之后渲染，避免被滚动内容/播放条盖住。
            .when(self.user_menu_open, |el| {
                el.child(self.render_user_menu(&layout, cx))
            })
            .when(lyrics_open > 0.0, |el| {
                el.child(self.render_fullscreen_lyrics(window, cx, lyrics_open))
            })
            .when(self.create_playlist_open, |el| {
                el.child(self.render_create_playlist_dialog(cx))
            })
            .when(self.album_description_open, |el| {
                el.child(self.render_album_description_dialog(cx))
            })
            .when(confirm_dialog_open > 0.0, |el| {
                el.child(self.render_logout_confirm_dialog(confirm_dialog_open, cx))
            })
            .when_some(toast, |el, toast| el.child(toast))
            .child(smooth_scroll::capture_layer(
                &self.smooth_scroll,
                &cx.entity(),
            ));
        // 缩放手柄最后追加：盖在内容与捕获层之上，命中时先于任何内容处理。
        let root = root.child(Self::render_resize_handles(window));
        window_rounding::round_untiled(root, window)
    }
}

/// 当前允许手动缩放的边。
///
/// 全屏、最大化或不可缩放时返回 `None`，不生成任何命中区；`Decorations::Client`
/// 报告为贴边的方向会被调用方逐边跳过。Server 装饰没有 tiling 信息，按未贴边处理。
fn resize_tiling(window: &Window) -> Option<Tiling> {
    if !window.is_resizable() || window.is_fullscreen() || window.is_maximized() {
        return None;
    }
    match window.window_decorations() {
        Decorations::Client { tiling } => Some(tiling),
        Decorations::Server => Some(Tiling::default()),
    }
}

/// 打开主窗口。托盘激活 token 由 `Window::set_activation_token` 运行时注入。
pub(crate) fn open_main_window(
    cx: &mut App,
    host: AppHost,
    token: Option<String>,
) -> anyhow::Result<(gpui::WindowHandle<gpui::base::Root>, gpui::Entity<AppView>)> {
    let shared = host.shared.clone();
    let service = host.service.clone();
    let bounds = Bounds::centered(None, size(px(1480.0), px(940.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(800.0), px(600.0))),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("reyalpcisum".to_string()),
        ..Default::default()
    };

    let host_for_view = host.clone();
    // gpui-component 的 tooltip / dialog / notification 图层挂在 gpui-base::Root 上；
    // 直接 cx.open_window 会让 AppView 成为窗口根视图，这些图层不存在。
    let (handle, view) = gpui::open_window(options, cx, move |window, cx| {
        if let Some(token) = token.clone() {
            window.set_activation_token(token);
        }
        cx.new(|cx| AppView::new(window, cx, shared, host_for_view.clone(), service))
    })?;
    let main_id = handle.window_id();
    let host_for_close = host;
    std::mem::forget(cx.on_window_closed(move |cx, id| {
        if id == main_id {
            host_for_close.close_dialog_window(cx);
        }
    }));
    let handle = handle
        .downcast::<gpui::base::Root>()
        .expect("gpui::open_window must create a Base Root window");
    Ok((handle, view))
}

#[cfg(test)]
mod load_more_tests {
    use super::*;

    #[test]
    fn near_bottom_matches_threshold_boundary() {
        assert!(near_bottom(1000.0, -900.0, LOAD_MORE_THRESHOLD));
        assert!(near_bottom(1000.0, -840.0, LOAD_MORE_THRESHOLD));
        assert!(!near_bottom(1000.0, -839.0, LOAD_MORE_THRESHOLD));
        assert!(near_bottom(0.0, 0.0, LOAD_MORE_THRESHOLD));
        assert!(!near_bottom(f32::NAN, 0.0, LOAD_MORE_THRESHOLD));
    }

    #[test]
    fn should_auto_load_requires_scroll_mode_and_idle_state() {
        assert!(should_auto_load(true, false, true, false, false));
        assert!(!should_auto_load(false, false, true, false, false));
        assert!(!should_auto_load(true, true, true, false, false));
        assert!(!should_auto_load(true, false, false, false, false));
        assert!(!should_auto_load(true, false, true, true, false));
        assert!(!should_auto_load(true, false, true, false, true));
    }

    #[test]
    fn end_notice_triggers_on_empty_or_exhausted_page() {
        assert!(end_notice_for_result(0, true));
        assert!(end_notice_for_result(5, false));
        assert!(!end_notice_for_result(5, true));
    }

    #[test]
    fn button_mode_reveals_all_appended_rows() {
        // 按钮模式一次点击后新行必须同帧可见；滚动模式保持渐进。
        assert_eq!(visible_after_append(true, 40, 300), 300);
        assert_eq!(visible_after_append(false, 40, 300), 40);
        assert_eq!(visible_after_append(true, 120, 90), 120);
    }
}

pub(crate) fn restored_service() -> MusicService {
    let Ok(store) = CookieStore::new("reyalpcisum") else {
        return MusicService::new(None);
    };
    MusicService::from_cookie_store(store).unwrap_or_else(|_| MusicService::new(None))
}
