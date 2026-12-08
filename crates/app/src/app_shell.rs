//! 主窗口：标题栏、侧边栏、内容页、播放条与沉浸式播放页。
//!
//! 布局、尺寸与配色以 `linux_music_desktop.html` 为基准；网络与播放仍由
//! core 的服务层和播放控制器负责。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::{
    close_action, component, dialog, format, host, i18n, image_cache, immersive, metrics, mv, perf,
    player, presentation, runtime, settings_store, smooth_scroll, state, theme, update,
    window_rounding,
};

use gpui::base::{
    h_flex, transition, transition_with_status, Easing, MotionStatus, StyledExt as _, Transition,
};
use gpui::component::color_picker::{ColorPickerEvent, ColorPickerState};
use gpui::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui::component::scroll::{Scrollbar, ScrollbarAxis};

use gpui::assets::IconName;
use gpui::component::select::{SearchableVec, SelectEvent, SelectState};
use gpui::component::slider::{SliderEvent, SliderState};
use gpui::component::{ActiveTheme, Icon, IndexPath};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, ease_out_quint, size, Animation, AnimationExt as _, AnyElement, App, AppContext as _,
    Bounds, Context, CursorStyle, Decorations, ElementId, Entity, FocusHandle, Focusable as _,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Render, ResizeEdge, Rgba, ScrollHandle, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, Task, Tiling, Window, WindowAppearance, WindowBackgroundAppearance,
    WindowBounds, WindowDecorations, WindowOptions,
};
use reyalpcisum_core::library::model::{PlaylistMeta, Song};

use reyalpcisum_core::player::controller::{
    track_info_from_song, PlayerControllerCommand, PlayerControllerEvent,
};
use reyalpcisum_core::player::model::PlaybackState;
use reyalpcisum_core::service::catalog::{
    ordered_liked_song_ids_from, AlbumDetail, AlbumDynamic, AlbumRequest, ArtistAlbumRequest,
    ArtistMvRequest, ArtistRequest, ArtistSongRequest, CatalogAlbum, CatalogPage, CatalogPlaylist,
    PageRequest, SimiSongRequest, UserFollowRequest, UserPlaylistRequest, UserRequest,
};
use reyalpcisum_core::service::cookie::CookieStore;
use reyalpcisum_core::service::dto::{
    AudioQuality, LikeRequest, PlaylistDetailRequest, ResolvedSongUrl, SearchRequest, SearchType,
};
use reyalpcisum_core::service::music::{MusicService, ServiceError};
use reyalpcisum_core::service::profile::{CachedSession, ProfileStore};
use rust_i18n::t;

use self::image_cache::BoundedImageCache;
// 尺寸使用固定逻辑像素；响应式布局按断点和可用宽度调整。
use self::presentation::SongRowCache;
use gpui::px;

use close_action::CloseAction;
use host::AppHost;
use settings_store::{theme_index, StoredSettings};
use state::{
    favorite_for, AlbumDetailState, ArtistDetailState, ArtistRef, ArtistTab, AuthSession,
    AuthState, CatalogState, CollectionKind, CollectionRef, DiscoverState, DiscoverTab,
    FollowTarget, HeartbeatSession, HomeState, LazySection, LibraryState, LikedState, LoginTab,
    NavPage, NavigationState, PlaylistDetailState, ProgressState, QrStatus, ScrollHandles,
    SearchFilter, SearchState, SettingsUiState, SharedState, SquareState, SquareTab, Tasks,
    ThemeChoice, ToastState, UpdateNotice, UserDetailState, UserRef, UserTab, ViewState,
    PLAYLIST_PAGE_SONGS, SEARCH_PAGE_ALBUMS, SEARCH_PAGE_ARTISTS, SEARCH_PAGE_PLAYLISTS,
    SEARCH_PAGE_SONGS, SEARCH_PAGE_USERS,
};
use update::UpdateStatus;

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

fn audio_quality_items() -> Vec<i18n::ChoiceItem<AudioQuality>> {
    vec![
        i18n::ChoiceItem::key(AudioQuality::Standard, "audio_quality.standard"),
        i18n::ChoiceItem::key(AudioQuality::Higher, "audio_quality.higher"),
        i18n::ChoiceItem::key(AudioQuality::Exhigh, "audio_quality.exhigh"),
        i18n::ChoiceItem::key(AudioQuality::Lossless, "audio_quality.lossless"),
        i18n::ChoiceItem::key(AudioQuality::Hires, "audio_quality.hires"),
        i18n::ChoiceItem::key(AudioQuality::Jyeffect, "audio_quality.jyeffect"),
        i18n::ChoiceItem::key(AudioQuality::Sky, "audio_quality.sky"),
        i18n::ChoiceItem::key(AudioQuality::Dolby, "audio_quality.dolby"),
        i18n::ChoiceItem::key(AudioQuality::Jymaster, "audio_quality.jymaster"),
    ]
}

/// 首页各区块一次取几条：足够铺满两行（最宽 8 列时两行 16 条）。
const HOME_RECENT_LIMIT: u32 = 16;
const HOME_ALBUM_LIMIT: u32 = 16;
/// 列表页一次取几条，避免一次请求把整个音乐库拉进内存。
const LIBRARY_SONG_LIMIT: u32 = 200;
const LIBRARY_ALBUM_LIMIT: u32 = 200;
const PLAYLIST_LIMIT: u32 = 60;
/// 歌单详情「相似歌曲」最多保留几首。
const SIMILAR_SONG_LIMIT: usize = 8;
/// Discover Hero 一次展示的曲目数。
const DISCOVER_HERO_LIMIT: u32 = 20;
/// Discover「为你精选」与「换一批」每页的歌单数。
const DISCOVER_PLAYLIST_LIMIT: u32 = 9;
/// Discover「查看全部」每页的新碟数。
const DISCOVER_ALBUM_PAGE: u32 = 12;
/// 歌单广场首屏/分页每页的歌单数。
const SQUARE_PLAYLIST_LIMIT: u32 = 24;
const LIKED_DETAIL_LIMIT: usize = 200;
/// 搜索队列后台补页每页请求的歌曲数。
const SEARCH_QUEUE_BACKFILL_PAGE: u32 = 50;
/// 搜索命中的首次冷却时长，连续命中按 2 的幂递增。
const SEARCH_RATE_LIMIT_BASE_COOLDOWN: Duration = Duration::from_secs(10);
/// 搜索冷却上限，避免连续命中后无限等待。
const SEARCH_RATE_LIMIT_MAX_COOLDOWN: Duration = Duration::from_secs(300);
/// 搜索队列后台补页最多补到多少首，防止极端结果数把请求打到限流。
const SEARCH_QUEUE_BACKFILL_MAX: u32 = 300;
/// 搜索队列后台补页每页之间的间隔，逐页请求而非瞬间打满。
const SEARCH_QUEUE_BACKFILL_INTERVAL: Duration = Duration::from_millis(1200);
/// 曲目列表首屏行数，也是滚动到底时一次展开的行数。
pub(crate) const LIST_PAGE_STEP: usize = 40;
/// 喜欢列表详情按页补齐的后续页大小。
const LIKED_DETAIL_PAGE: usize = 100;
/// 艺人热门歌曲首次与后续每页数量。
const ARTIST_SONG_PAGE: u32 = 50;
/// 艺人专辑与 MV 的分页大小。
const ARTIST_ALBUM_PAGE: u32 = 30;
const ARTIST_MV_PAGE: u32 = 30;
/// 用户页歌单、关注与粉丝每页数量。
const USER_PAGE: u32 = 30;
/// 前进/后退历史的最大条目数，避免长会话无限增长。
const MAX_VIEW_HISTORY: usize = 50;

/// 歌单编辑弹窗的固定尺寸（逻辑像素）。
const PLAYLIST_EDIT_DIALOG_WIDTH: f32 = 460.0;
const PLAYLIST_EDIT_DESCRIPTION_HEIGHT: f32 = 96.0;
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

/// 连续被限流的搜索请求需要等待多久；命中次数越多等待越久，并封顶。
fn search_cooldown(strikes: u32) -> Duration {
    let factor = 1u32 << strikes.saturating_sub(1).min(5);
    (SEARCH_RATE_LIMIT_BASE_COOLDOWN * factor).min(SEARCH_RATE_LIMIT_MAX_COOLDOWN)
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

/// 详情页一次请求拿到的曲目、元数据与附加区块。
///
/// 歌单与专辑共用同一套加载流程，用具名结构体代替长元组。
struct CollectionDetailLoad {
    detail: AlbumDetail,
    playlist_meta: Option<PlaylistMeta>,
    songs: Vec<Song>,
    dynamic: Option<AlbumDynamic>,
}

/// 整条队列是否仍是同一组歌曲；随机播放或拖动排序不算整条替换。
fn same_song_set(left: &[u64], right: &[u64]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let right: HashSet<u64> = right.iter().copied().collect();
    left.iter().all(|id| right.contains(id))
}

/// 弹窗标题：与既有简介弹窗保持同一字号与字重。
fn description_title(title: String) -> AnyElement {
    div()
        .w_full()
        .pr(px(34.0))
        .truncate()
        .text_size(metrics::text_px(17.0))
        .font_weight(FontWeight(650.0))
        .text_color(metrics::text())
        .child(title)
        .into_any_element()
}

/// 弹窗右上角的关闭按钮：无文字，悬停时才浮出浅灰底盘。
fn description_close_button(cx: &mut Context<AppShell>, window: &mut Window) -> AnyElement {
    let key = "description-close";
    let t = component::page_hover_t(key, window, cx, 200);
    div()
        .id(key)
        .w(px(28.0))
        .h(px(28.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .bg(metrics::mix(
            metrics::alpha(0x00000000),
            metrics::hover_black(),
            t,
        ))
        .active(|style| style.bg(metrics::hover_black()).opacity(0.85))
        .child(
            Icon::new(IconName::X)
                .w(px(14.0))
                .h(px(14.0))
                .text_color(metrics::mix(metrics::muted(), metrics::text(), t)),
        )
        .on_hover(component::page_hover(key))
        .on_click(cx.listener(|this, _, _, cx| {
            this.description_dialog = DescriptionDialog::Closed;
            cx.notify();
        }))
        .into_any_element()
}

/// 弹窗遮罩层：居中、克制的半透明黑底。
fn overlay_surface(surface: gpui::Div) -> AnyElement {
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
        .child(surface)
        .into_any_element()
}

pub struct AppShell {
    pub(crate) query: Entity<InputState>,
    pub(crate) new_playlist_input: Entity<InputState>,
    /// 侧边栏歌单与当前账号红心歌单 ID。
    pub(crate) catalog: CatalogState,
    /// 歌单/专辑详情页的曲目分页。
    pub(crate) playlist_detail: PlaylistDetailState,
    pub(crate) create_playlist_open: bool,
    /// 正在编辑的歌单；输入控件常驻，打开时用当前值预填。
    pub(crate) playlist_edit: Option<PlaylistEditDialog>,
    /// 侧边栏编辑前的详情预取（带 `playlist_detail` 请求）。
    pub(crate) playlist_edit_loading: bool,
    pub(crate) playlist_edit_name: Entity<InputState>,
    pub(crate) playlist_edit_tags: Entity<InputState>,
    pub(crate) playlist_edit_description: Entity<TextareaState>,
    pub(crate) playlist_edit_task: Task<()>,
    /// 删除歌单的确认弹窗。
    pub(crate) playlist_delete: Option<PlaylistDeleteDialog>,
    pub(crate) playlist_delete_task: Task<()>,
    /// 简介/艺人资料全文弹窗的来源；歌单、专辑与艺人共用同一个弹窗。
    pub(crate) description_dialog: DescriptionDialog,

    /// 登录会话与登录页表单。
    pub(crate) auth: AuthSession,
    /// 从列表开始一次新播放时递增；旧搜索补页任务据此停止。
    pub(crate) playback_generation: u64,
    /// 从封面卡启动的当前合集；仅在当前歌曲与播放状态仍有效时对外报告。
    pub(crate) playing_collection: Option<(CollectionKind, u64)>,
    /// 正在加载详情的合集，防止同一合集加载中重复点击。
    pub(crate) collection_play_pending: Option<(CollectionKind, u64)>,
    /// 合集播放请求序号；过期回调据此丢弃。
    pub(crate) collection_play_request: u64,
    /// 首页最近歌曲点击后等待完整最近列表的请求序号；新点击会让旧请求失效。
    pub(crate) home_recent_request: u64,
    /// 播放队列页按需加载的歌曲详情缓存。
    pub(crate) queue_songs: HashMap<u64, Song>,
    pub(crate) queue_song_pending: HashSet<u64>,
    pub(crate) queue_song_attempted: HashSet<u64>,
    pub(crate) queue_song_loading: bool,
    /// 心动模式会话。
    pub(crate) heartbeat: HeartbeatSession,
    /// 曲目页（最近播放）与列表渐进渲染。
    pub(crate) library: LibraryState,
    /// 收藏页：完整喜欢列表 ID 与按游标展开的详情。
    pub(crate) liked: LikedState,
    /// 专辑页：已收藏专辑。
    pub(crate) library_albums: Vec<CatalogAlbum>,
    pub(crate) library_albums_state: HomeLoadState,
    pub(crate) albums_revision: u64,
    /// 专辑详情头部的元数据与末尾推荐。
    pub(crate) album_detail: AlbumDetailState,
    /// Discover 页：Hero、为你精选、新碟与曲风。
    pub(crate) discover: DiscoverState,
    /// 歌单广场：分类树、筛选与真实歌单网格。
    pub(crate) square: SquareState,
    /// 首页三块数据各自持有加载状态，避免一处失败拖垮整页。
    pub(crate) home: HomeState,
    /// 搜索页查询、双区块结果与分页。
    pub(crate) search: SearchState,
    /// 艺人详情页：资料与单曲/专辑/MV 三个区块。
    pub(crate) artist: ArtistDetailState,
    /// 普通用户详情页：资料与歌单/关注/粉丝三个区块。
    pub(crate) user: UserDetailState,
    /// 曲目行展示缓存；账号/语言/列表替换时清空。
    pub(crate) song_row_cache: SongRowCache,
    /// 沉浸页封面主色的候选缩略图 URL；按原图 URL 缓存，避免每帧重新解析。
    pub(crate) cover_tint_urls: RefCell<Option<(String, [SharedString; 3])>>,
    /// 导航位置、历史栈与详情页身份。
    pub(crate) navigation: NavigationState,
    /// 设置页与外观偏好，含各跨帧控件状态。
    pub(crate) settings_ui: SettingsUiState,
    /// 侧栏动画结束后的稳定宽度；动画期间页面布局使用更窄的内容宽度。
    pub(crate) sidebar_settled_width: f32,
    /// 上一次触发重新布局的窗口尺寸；仅移动窗口时 bounds 事件不应重建整个视图。
    pub(crate) observed_viewport: gpui::Size<gpui::Pixels>,
    /// 滚轮补间状态，由独立 Entity 驱动，不触发主视图重建。
    pub(crate) smooth_scroll: Entity<smooth_scroll::SmoothScroll>,

    pub(crate) shared: Entity<SharedState>,
    /// 高频进度独立实体；进度刷新时不应连带整个 AppShell。
    pub(crate) progress: Entity<ProgressState>,
    /// 播放条里的进度条/时间由独立 Entity 渲染，隔离 20Hz 的失效范围。
    pub(crate) player_progress: Entity<player::PlayerProgressView>,
    /// 音量交互与渲染也在独立 Entity 里：拖动时只重绘音量簇。
    pub(crate) volume_control: Entity<player::VolumeControlView>,
    pub(crate) service: MusicService,
    /// 托盘“显示主面板”需要把焦点交回根视图。
    pub(crate) focus_handle: FocusHandle,

    /// 沉浸页实时区（歌词列与进度条）独立渲染，避免 20Hz 进度重绘整棵树。
    pub(crate) immersive_lyrics: Entity<immersive::ImmersiveLyricsView>,
    pub(crate) immersive_progress: Entity<immersive::ImmersiveProgressView>,
    /// 沉浸页音量浮层：音量变化只重绘这一小块。
    pub(crate) immersive_volume: Entity<immersive::ImmersiveVolumeView>,
    /// 应用内 MV 播放层；生命周期跟随主窗口。
    pub(crate) mv_player: Entity<mv::MvPlayerView>,
    pub(crate) mv_open: bool,
    /// 内容区与虚拟列表的滚动位置。
    pub(crate) scroll: ScrollHandles,
    /// 所有后台抓取任务。
    pub(crate) tasks: Tasks,
    /// 预览提示。
    pub(crate) toast: ToastState,
    /// 新版本弹窗；淡出期间保留，避免版本号提前变空。
    pub(crate) update_dialog: Option<UpdateNotice>,
    pub(crate) update_dialog_open: bool,
    /// 同一次 UI 连接内自动提示只出现一次；手动检查仍可再次弹窗。
    pub(crate) update_auto_prompted: bool,
    pub(crate) images: Entity<BoundedImageCache>,
    /// 长寿命宿主保存播放/托盘命令；窗口重建不中断播放。
    pub(crate) host: AppHost,
    pub(crate) _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Debug)]
pub(crate) enum SearchStatus {
    Idle,
    Loading,
    Failed(String),
}

/// 首页区块统一的加载状态。
#[derive(Clone, Debug)]
pub(crate) enum HomeLoadState {
    Idle,
    Loading,
    Ready,
    Failed(String),
}

/// 简介阅读弹窗的数据源。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DescriptionDialog {
    #[default]
    Closed,
    Album,
    Playlist,
    Artist,
    User,
    Mv,
}

/// 可独立保存的歌单字段。一次只提交一个字段，避免跨字段部分成功。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlaylistEditField {
    Name,
    Description,
    Tags,
}

/// 正在编辑的歌单。输入内容存放在常驻的 `InputState` / `TextareaState` 里，
/// 这里只保留身份与当前正在保存的字段。
pub(crate) struct PlaylistEditDialog {
    id: u64,
    saving: Option<PlaylistEditField>,
}

/// 删除歌单的确认弹窗；`name` 只用于正文展示。
#[derive(Clone, Debug)]
pub(crate) struct PlaylistDeleteDialog {
    id: u64,
    name: String,
    deleting: bool,
}

/// Discover 的每次网络请求都单独套 15 秒超时，避免某个接口卡住骨架屏。
async fn discover_request<T>(
    future: impl Future<Output = Result<T, ServiceError>>,
) -> Result<T, ServiceError> {
    tokio::time::timeout(Duration::from_secs(15), future)
        .await
        .unwrap_or_else(|_| Err(ServiceError::Request(t!("common.timeout").to_string())))
}

/// 把页面数据请求（含 JSON 解析与 DTO 转换）交给 tokio worker。
///
/// 返回 `Result` 的加载器统一走这里：既避免在主线程解析大响应，也把 worker
/// 被取消 / panic 的极端情况折算成普通业务错误，调用方无需单独处理。
async fn offload_request<T, F>(future: F) -> Result<T, ServiceError>
where
    F: Future<Output = Result<T, ServiceError>> + Send + 'static,
    T: Send + 'static,
{
    runtime::offload(future)
        .await
        .unwrap_or_else(|| Err(ServiceError::Request("后台请求异常终止".to_string())))
}

/// 日推 Hero 没有 offset，包装成不可继续翻页的分页结果。
fn daily_page(items: Vec<Song>) -> CatalogPage<Song> {
    CatalogPage {
        items,
        next_cursor: 0,
        has_more: false,
    }
}

/// 把单个区块的结果转成独立状态；游客的 301 只提示登录，不视为会话失效。
fn apply_discover_section<T>(
    result: Result<T, ServiceError>,
    signed_in: bool,
    apply: impl FnOnce(T),
) -> HomeLoadState {
    match result {
        Ok(value) => {
            apply(value);
            HomeLoadState::Ready
        }
        Err(ServiceError::AuthRequired(_)) if !signed_in => {
            HomeLoadState::Failed(t!("discover.sign_in_hint").to_string())
        }
        Err(error) => {
            eprintln!("Discover section failed: {error}");
            HomeLoadState::Failed(error.to_string())
        }
    }
}

fn same_songs(old: &[Song], new: &[Song]) -> bool {
    !old.is_empty() && old.len() == new.len() && old.iter().zip(new).all(|(a, b)| a.id() == b.id())
}

fn same_playlists(old: &[CatalogPlaylist], new: &[CatalogPlaylist]) -> bool {
    !old.is_empty() && old.len() == new.len() && old.iter().zip(new).all(|(a, b)| a.id == b.id)
}

/// 编辑弹窗里的字段标题；与占位符文案共用，保持中英文切换一致。
fn playlist_field_label(label: impl Into<SharedString>) -> impl IntoElement {
    div()
        .text_size(metrics::text_px(11.0))
        .font_weight(FontWeight(600.0))
        .text_color(metrics::secondary())
        .child(label.into())
}

/// 标签在服务端以 `;` 分隔：逐项 trim、丢弃空项，再统一用 `;` 连接。
fn normalize_playlist_tags(raw: &str) -> String {
    raw.split(';')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .collect::<Vec<_>>()
        .join(";")
}

/// 把规范化后的标签串还原为详情页展示用的列表。
fn playlist_tag_list(tags: &str) -> Vec<String> {
    tags.split(';')
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// 从历史栈过滤掉某个歌单，并重新计算当前下标。
///
/// - 当前条目未被删除：新下标等于它前面保留下来的条目数，当前页面不变；
/// - 当前条目被删除：退到前面最近的保留条目，前面没有则取第一条；
/// - 全部条目都被删除：补一个首页条目。
///
/// 返回的新下标始终落在 `0..filtered.len()` 内。
fn filter_playlist_history(
    history: &[ViewState],
    index: usize,
    id: u64,
) -> (Vec<ViewState>, usize) {
    let mut filtered = Vec::with_capacity(history.len());
    let mut kept_before_current = 0usize;
    let mut current_removed = false;
    for (position, view) in history.iter().enumerate() {
        let deleted = view.nav == NavPage::Playlist
            && view.playlist.as_ref().is_some_and(|playlist| {
                playlist.id == id && playlist.kind == CollectionKind::Playlist
            });
        if deleted {
            if position == index {
                current_removed = true;
            }
            continue;
        }
        if position < index {
            kept_before_current += 1;
        }
        filtered.push(view.clone());
    }
    if filtered.is_empty() {
        filtered.push(ViewState {
            nav: NavPage::Home,
            playlist: None,
            artist: None,
            user: None,
            query: String::new(),
            filter: SearchFilter::All,
        });
        return (filtered, 0);
    }
    let last = filtered.len() - 1;
    let new_index = if current_removed {
        kept_before_current.saturating_sub(1).min(last)
    } else {
        kept_before_current.min(last)
    };
    (filtered, new_index)
}

/// 播放条心动模式的会话状态；不是 `PlaybackMode` 的第四种模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum HeartbeatState {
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
}

impl AppShell {
    /// 托盘/第二实例激活时由 `process::ui` 聚焦主窗口。
    pub(crate) fn focus_handle(&self) -> &gpui::FocusHandle {
        &self.focus_handle
    }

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
        let player_progress =
            cx.new(|cx| player::PlayerProgressView::new(cx, shared.clone(), progress.clone()));
        let volume_control =
            cx.new(|cx| player::VolumeControlView::new(cx, shared.clone(), host.volume.clone()));
        let immersive_volume = cx
            .new(|cx| immersive::ImmersiveVolumeView::new(cx, shared.clone(), host.volume.clone()));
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
        let stored = StoredSettings::load();
        // 播放请求由 core 服务发起，音质在服务层统一生效。
        host.set_audio_quality(stored.audio_quality);
        let mv_output_device =
            Some(stored.output_device.clone()).filter(|device| !device.is_empty());
        let mv_player = cx.new(|cx| {
            mv::MvPlayerView::new(
                cx,
                service.clone(),
                images.clone(),
                host.volume.clone(),
                smooth_scroll.clone(),
                host.commands.clone(),
                mv_output_device,
            )
        });
        let mv_subscription = cx.subscribe_in(
            &mv_player,
            window,
            |this, _, event: &mv::MvPlayerEvent, window, cx| match event {
                mv::MvPlayerEvent::CloseRequested => this.close_mv(window, cx),
                mv::MvPlayerEvent::OpenDescription => {
                    this.description_dialog = DescriptionDialog::Mv;
                    cx.notify();
                }
            },
        );
        let mv_release_host = host.clone();
        let mv_release_subscription = cx.on_release(move |_, _| {
            mv_release_host.set_mv_active(false);
        });

        let subscription =
            cx.subscribe_in(&query, window, |this, state, event, _, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let text = state.read(cx).value().trim().to_string();
                    if text.is_empty() {
                        return;
                    }
                    this.search.query = text.clone();
                    this.search.filter = SearchFilter::All;
                    this.go_to_view(NavPage::Search, None, None, cx);
                    this.start_search(text, cx);
                }
                InputEvent::Change | InputEvent::Focus | InputEvent::Blur => cx.notify(),
            });

        let new_playlist_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("playlist.name_placeholder"))
                .default_value(t!("playlist.new_default"))
        });
        let playlist_edit_name =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("playlist.name_placeholder")));
        let playlist_edit_tags =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("playlist.tags_placeholder")));
        let playlist_edit_description = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(t!("playlist.description_placeholder"))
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
        let audio_quality = stored.audio_quality;
        let saved_booleans = stored.booleans;
        let output_device = stored.output_device;
        // 设备列表在首次打开设置页时才枚举，避免启动时加载 GStreamer 设备监视器。
        let output_device_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(vec![i18n::ChoiceItem::key(
                    String::new(),
                    "device.system_default",
                )]),
                Some(IndexPath::new(0)),
                window,
                cx,
            )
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
        let audio_quality_select =
            select_choices(audio_quality_items(), audio_quality.index(), window, cx);
        let theme_subscription = cx.subscribe(
            &theme_select,
            |this, _, event: &SelectEvent<SearchableVec<i18n::ChoiceItem<ThemeChoice>>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    this.settings_ui.theme_choice = *value;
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
                    this.settings_ui.locale_choice = choice;
                    this.save_settings();
                    // fallback 文案与搜索文本均已缓存，切换语言必须一起失效。
                    this.song_row_cache.clear();
                    this.search.song_views = RefCell::new(None);
                    this.search.album_views = RefCell::new(None);
                    this.search.playlist_views = RefCell::new(None);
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
                    this.settings_ui.tray_theme_choice = *value;
                    this.save_settings();
                    cx.notify();
                }
            },
        );

        let lyrics_theme_subscription = cx.subscribe(
            &lyrics_theme_select,
            |this, _, event: &SelectEvent<SearchableVec<i18n::ChoiceItem<ThemeChoice>>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    reyalpcisum_desktop_lyrics::set_theme(lyrics_theme_value(*value));
                    this.host.sync_lyrics_config();
                    cx.notify();
                }
            },
        );

        let close_action_subscription = cx.subscribe(
            &close_action_select,
            |this, _, event: &SelectEvent<SearchableVec<i18n::ChoiceItem<CloseAction>>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    let action = *value;
                    this.settings_ui.close_preference = action;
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
            cx.subscribe(&transparency_slider, |this, _, event: &SliderEvent, cx| {
                let transparency = match event {
                    SliderEvent::Change(value) | SliderEvent::Release(value) => {
                        value.end().round().clamp(0.0, 100.0) as u8
                    }
                };
                reyalpcisum_desktop_lyrics::set_opacity(100u8.saturating_sub(transparency));
                this.host.sync_lyrics_config();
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
        let base_color_subscription = cx.subscribe(
            &base_color_picker,
            |this, _, event: &ColorPickerEvent, cx| {
                if let ColorPickerEvent::Change(Some(color)) = event {
                    reyalpcisum_desktop_lyrics::set_base_color(hsla_to_rgba(*color));
                    this.host.sync_lyrics_config();
                    cx.notify();
                }
            },
        );
        let active_color_subscription = cx.subscribe(
            &active_color_picker,
            |this, _, event: &ColorPickerEvent, cx| {
                if let ColorPickerEvent::Change(Some(color)) = event {
                    reyalpcisum_desktop_lyrics::set_active_color(hsla_to_rgba(*color));
                    this.host.sync_lyrics_config();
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
                    this.settings_ui.output_device = device.clone().unwrap_or_default();
                    this.save_settings();
                    this.mv_player
                        .update(cx, |view, _| view.set_output_device(device.clone()));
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
                    this.settings_ui.load_more_on_scroll = *value;
                    // 运行中切换模式不能让旧模式的“已到底”提示残留。
                    this.reset_load_more_notices();
                    this.library.last_list_scroll_load = None;
                    this.playlist_detail.last_scroll_load = None;
                    this.search.last_scroll_load = None;
                    this.liked.last_load = None;
                    this.save_settings();
                    cx.notify();
                }
            },
        );

        let audio_quality_subscription = cx.subscribe(
            &audio_quality_select,
            |this, _, event: &SelectEvent<SearchableVec<i18n::ChoiceItem<AudioQuality>>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    this.settings_ui.audio_quality = *value;
                    // 新音质对后续播放地址请求生效，正在播放的曲目不受影响。
                    this.host.set_audio_quality(*value);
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
                if matches!(event, InputEvent::PressEnter { .. }) && this.auth.phone_code_mode {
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

        // 窗口尺寸变化后必须重新渲染：断点、网格列数、绝对定位的搜索框都在
        // render 里读取 viewport。只触发重绘会让元素树沿用旧宽度，窗口变窄后
        // 右侧网格被裁切，窗口变宽则留下一条空白。仅移动窗口时尺寸不变，
        // 不重建整棵视图。
        let bounds_subscription = cx.observe_window_bounds(window, |this, window, cx| {
            let size = window.viewport_size();
            if this.observed_viewport != size {
                this.observed_viewport = size;
                cx.notify();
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

        // 控制器在播放任务里创建。这里只把保存的设备值排入命令队列；引擎先记录，
        // 首次 Load 时才枚举设备，避免启动阶段扫描 GStreamer device monitor。
        let _ = host
            .commands
            .send(PlayerControllerCommand::SetOutputDevice {
                device: (!output_device.is_empty()).then(|| output_device.clone()),
            });

        let mut view = Self {
            query,
            new_playlist_input,
            catalog: CatalogState {
                playlists: Vec::new(),
                state: HomeLoadState::Idle,
                revision: 0,
                favorite_playlist_id: None,
                favorite_playlist_known: false,
            },
            playlist_detail: PlaylistDetailState {
                songs: Vec::new(),
                song_ids: Vec::new(),
                similar_songs: Vec::new(),
                meta: PlaylistMeta::default(),
                song_cursor: 0,
                more_loading: false,
                more_error: None,
                end_notice: false,
                last_scroll_load: None,
                visible: LIST_PAGE_STEP,
                detail_state: HomeLoadState::Idle,
                similar_state: HomeLoadState::Idle,
                revision: 0,
            },
            create_playlist_open: false,
            playlist_edit: None,
            playlist_edit_loading: false,
            playlist_edit_name,
            playlist_edit_tags,
            playlist_edit_description,
            playlist_edit_task: Task::ready(()),
            playlist_delete: None,
            playlist_delete_task: Task::ready(()),
            description_dialog: DescriptionDialog::Closed,
            auth: AuthSession {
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
                user_menu_open: false,
                logout_confirm_open: false,
                qr_task: Task::ready(()),
                login_task: Task::ready(()),
                captcha_task: Task::ready(()),
                restore_task: Task::ready(()),
            },
            playback_generation: 0,
            playing_collection: None,
            collection_play_pending: None,
            collection_play_request: 0,
            home_recent_request: 0,
            queue_songs: HashMap::new(),
            queue_song_pending: HashSet::new(),
            queue_song_attempted: HashSet::new(),
            queue_song_loading: false,
            heartbeat: HeartbeatSession {
                state: HeartbeatState::Off,
                revision: 0,
                saved_queue: None,
                queue: None,
                playlist_id: None,
                task: Task::ready(()),
            },
            library: LibraryState {
                songs: Vec::new(),
                songs_state: HomeLoadState::Idle,
                revision: 0,
                visible: LIST_PAGE_STEP,
                end_notice: false,
                last_list_scroll_load: None,
            },
            liked: LikedState {
                song_ids: Vec::new(),
                songs: Vec::new(),
                song_cursor: 0,
                more_loading: false,
                more_error: None,
                last_load: None,
                visible: LIST_PAGE_STEP,
                end_notice: false,
                state: HomeLoadState::Idle,
                members_state: HomeLoadState::Idle,
                revision: 0,
                members_revision: 0,
                details_loading: false,
                epoch: 0,
                mutation_seq: 0,
            },
            library_albums: Vec::new(),
            library_albums_state: HomeLoadState::Idle,
            albums_revision: 0,
            album_detail: AlbumDetailState {
                meta: AlbumDetail::default(),
                dynamic: None,
                similar: Vec::new(),
                similar_state: HomeLoadState::Idle,
            },
            discover: DiscoverState::default(),
            square: SquareState::default(),
            home: HomeState {
                user: cached_profile,
                user_state: cached_home_state,
                recent: Vec::new(),
                recent_state: HomeLoadState::Idle,
                albums: Vec::new(),
                albums_state: HomeLoadState::Idle,
                revision: 0,
            },
            search: SearchState {
                query: String::new(),
                songs: Vec::new(),
                albums: Vec::new(),
                artists: Vec::new(),
                playlists: Vec::new(),
                users: Vec::new(),
                song_count: 0,
                album_count: 0,
                artist_count: 0,
                playlist_count: 0,
                user_count: 0,
                song_has_more: false,
                album_has_more: false,
                artist_has_more: false,
                playlist_has_more: false,
                user_has_more: false,
                song_more_loading: false,
                album_more_loading: false,
                artist_more_loading: false,
                playlist_more_loading: false,
                user_more_loading: false,
                song_end_notice: false,
                album_end_notice: false,
                artist_end_notice: false,
                playlist_end_notice: false,
                user_end_notice: false,
                status: SearchStatus::Idle,
                filter: SearchFilter::All,
                song_cursor: 0,
                album_cursor: 0,
                artist_cursor: 0,
                playlist_cursor: 0,
                user_cursor: 0,
                last_scroll_load: None,
                rate_limit_until: None,
                rate_limit_strikes: 0,
                revision: 0,
                follow_pending: HashSet::new(),
                follow_hovered: HashSet::new(),
                follow_tasks: HashMap::new(),
                song_views: RefCell::new(None),
                album_views: RefCell::new(None),
                playlist_views: RefCell::new(None),
                search_task: Task::ready(()),
                song_more_task: Task::ready(()),
                album_more_task: Task::ready(()),
                artist_more_task: Task::ready(()),
                playlist_more_task: Task::ready(()),
                user_more_task: Task::ready(()),
                queue_task: Task::ready(()),
            },
            artist: ArtistDetailState::new(),
            user: UserDetailState::new(),
            song_row_cache: SongRowCache::default(),
            cover_tint_urls: RefCell::new(None),
            navigation: NavigationState {
                nav: NavPage::Home,
                selected_song_id: None,
                playlist_name: t!("nav.recent").to_string(),
                playlist_id: None,
                playlist_kind: CollectionKind::Playlist,
                playlist_cover: String::new(),
                artist_id: None,
                artist_name: String::new(),
                artist_avatar: String::new(),
                user_id: None,
                user_name: String::new(),
                user_avatar: String::new(),
                view_history: vec![ViewState {
                    nav: NavPage::Home,
                    playlist: None,
                    artist: None,
                    user: None,
                    query: String::new(),
                    filter: SearchFilter::All,
                }],
                history_index: 0,
            },
            settings_ui: SettingsUiState {
                settings: saved_booleans,
                theme_choice,
                locale_choice,
                tray_theme_choice,
                applied_dark: None,
                applied_system_dark: None,
                theme_select,
                tray_theme_select,
                lyrics_theme_select,
                close_action_select,
                output_device_select,
                locale_select,
                load_more_select,
                audio_quality_select,
                transparency_slider,
                base_color_picker,
                active_color_picker,
                audio_devices: Vec::new(),
                audio_devices_loaded: false,
                audio_devices_loading: false,
                audio_devices_pending_apply: false,
                audio_devices_task: gpui::Task::ready(()),
                output_device,
                load_more_on_scroll,
                audio_quality,
                close_preference,
                update_checking: false,
                update_latest: None,
            },
            sidebar_settled_width: 0.0,
            observed_viewport: window.viewport_size(),
            smooth_scroll,
            shared,
            service,
            focus_handle,
            progress,
            player_progress,
            volume_control,
            immersive_lyrics,
            immersive_progress,
            immersive_volume,
            mv_player,
            mv_open: false,
            scroll: ScrollHandles::new(),
            images,
            host,
            tasks: Tasks::new(),
            toast: ToastState::new(),
            update_dialog: None,
            update_dialog_open: false,
            update_auto_prompted: false,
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
                audio_quality_subscription,
                activation_subscription,
                bounds_subscription,
                mv_subscription,
                mv_release_subscription,
            ],
        };
        view.restore_session(cx);
        // restore_session 可能已经通过 load_home 预载 Discover（每日推荐）；
        // 已确认登录的会话等 refresh 完成后的 load_home 统一加载，避免重复。
        if matches!(view.discover.hero_state, HomeLoadState::Idle)
            && !view.auth.auth_state.is_signed_in()
        {
            view.load_discover(cx);
        }
        view
    }

    /// 从艺人页 MV 卡片进入应用内播放层。
    pub(super) fn open_mv(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        // 沉浸歌词覆盖层与 MV 不能黑盒叠加：先收起歌词。
        if self.shared.read(cx).show_lyrics() {
            self.shared.update(cx, |shared, cx| {
                shared.set_show_lyrics(false);
                cx.notify();
            });
        }
        // MV 与音乐不能同时出声；音乐保持停止，关闭 MV 后也不自动恢复。
        let _ = self.host.commands.send(PlayerControllerCommand::Stop);
        self.host.set_mv_active(true);
        self.mv_open = true;
        self.mv_player
            .update(cx, |view, cx| view.open(id, window, cx));
        cx.notify();
    }

    pub(super) fn close_mv(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.mv_open {
            return;
        }
        self.host.set_mv_active(false);
        self.mv_player.update(cx, |view, cx| view.close(window, cx));
        self.mv_open = false;
        if matches!(self.description_dialog, DescriptionDialog::Mv) {
            self.description_dialog = DescriptionDialog::Closed;
        }
        cx.notify();
    }

    /// 首页用户资料在 tokio 运行时请求；最近播放与收藏专辑复用列表页的
    /// 200 条结果（首页只截取前几条），避免同一接口在启动时请求两遍。
    /// 已缓存的头像与昵称会保留到服务端确认，避免启动时闪烁。
    pub(crate) fn load_home(&mut self, cx: &mut Context<Self>) {
        self.song_row_cache.clear();
        self.home.revision += 1;
        let revision = self.home.revision;
        self.home.recent.clear();
        self.home.albums.clear();
        // Restoring 也需要发起校验请求，只有明确的 SignedOut 才跳过。
        if self.auth.auth_state == AuthState::SignedOut {
            self.clear_account_data();
            // Discover 页不依赖登录：游客也能看到推荐歌单与新碟。
            self.load_discover(cx);
            cx.notify();
            return;
        }
        self.home.user_state = HomeLoadState::Loading;
        self.home.recent_state = HomeLoadState::Loading;
        self.home.albums_state = HomeLoadState::Loading;
        // 列表页与首页并行取数；侧边栏计数等它们回来后统一刷新。
        self.load_library(cx);
        self.load_library_albums(cx);
        self.load_discover(cx);
        cx.notify();

        let service = self.service.clone();
        let (user_tx, user_rx) = tokio::sync::oneshot::channel();
        runtime::handle().spawn(async move {
            let result = service.login_status().await;
            let _ = user_tx.send(result);
        });

        self.tasks.home_task = cx.spawn(async move |this, cx| {
            let user = match user_rx.await {
                Ok(result) => result,
                Err(_) => Err(ServiceError::Request(
                    t!("auth.login_status_cancelled").to_string(),
                )),
            };
            let _ = this.update(cx, |view, cx| {
                if view.home.revision != revision {
                    return;
                }
                let mut invalid_session = false;
                match user {
                    Ok(Some(profile)) => {
                        let session =
                            CachedSession::new(profile.clone(), view.auth.session_refreshable);
                        if let Some(store) = &view.auth.profile_store {
                            if let Err(error) = store.save(&session) {
                                eprintln!("Saving session cache failed: {error}");
                            }
                        }
                        view.home.user = Some(profile);
                        view.home.user_state = HomeLoadState::Ready;
                        view.auth.auth_state = AuthState::SignedIn;
                        // 喜欢成员集合只依赖 uid，与歌单列表并行加载；
                        // 心形不必等收藏页排序与详情。
                        view.load_liked_members(cx);
                        view.load_playlists(cx);
                        if view.navigation.nav == NavPage::Playlist {
                            view.load_playlist(cx);
                        }
                    }
                    Ok(None) => invalid_session = true,
                    Err(error) => {
                        if matches!(error, ServiceError::AuthRequired(_)) {
                            invalid_session = true;
                        } else {
                            eprintln!("Home profile failed: {error}");
                            view.home.user_state = HomeLoadState::Failed(error.to_string());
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
        self.home.reset();
        self.search.reset();
        self.library.reset();
        self.liked.reset();
        // 账号切换后立即清掉桌面歌词喜欢态；UI 从已清空的集合派生。
        self.host.set_liked(false);
        self.albums_revision += 1;
        self.discover.reset();
        self.catalog.reset();
        self.heartbeat.reset();
        // 退出账号后不再需要推荐结果，取消仍在飞行的请求。
        self.tasks.playlist_similar_task = Task::ready(());
        self.tasks.album_related_task = Task::ready(());
        self.library_albums.clear();
        self.library_albums_state = HomeLoadState::Idle;
        self.navigation.clear_collection();
        self.playlist_detail.reset();
        self.album_detail.reset();
        self.playlist_edit = None;
        self.playlist_edit_loading = false;
        self.playlist_edit_task = Task::ready(());
        self.playlist_delete = None;
        self.playlist_delete_task = Task::ready(());
        self.description_dialog = DescriptionDialog::Closed;
        // 艺人公开资料可以保留，但关注状态必须回到未关注，并让旧请求失效。
        self.artist.revision = self.artist.revision.wrapping_add(1);
        self.artist.meta.followed = false;
        // 用户公开资料同样保留；自己/他人在列表里的已关注状态必须失效。
        self.user.revision = self.user.revision.wrapping_add(1);
        self.user.meta.followed = false;
        for user in &mut self.user.following {
            user.followed = false;
        }
        for user in &mut self.user.followers {
            user.followed = false;
        }
        self.song_row_cache.clear();
        self.send_command(PlayerControllerCommand::ClearAccountCaches);
    }

    /// 曲目页数据：最近播放来自真实接口，未登录时保持空状态。
    pub(crate) fn load_library(&mut self, cx: &mut Context<Self>) {
        self.song_row_cache.clear();
        self.library.revision += 1;
        let revision = self.library.revision;
        self.library.songs.clear();
        self.library.visible = LIST_PAGE_STEP;
        self.library.end_notice = false;
        self.library.last_list_scroll_load = None;
        if self.auth.auth_state == AuthState::SignedOut {
            self.library.songs_state = HomeLoadState::Idle;
            return;
        }
        self.library.songs_state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.library_task = cx.spawn(async move |_, cx| {
            let result =
                offload_request(
                    async move { service.recently_played_songs(LIBRARY_SONG_LIMIT).await },
                )
                .await;
            let _ = view.update(cx, |this, cx| {
                if this.library.revision != revision {
                    return;
                }
                match result {
                    Ok(songs) => {
                        this.library.songs = songs;
                        this.library.songs_state = HomeLoadState::Ready;
                        // 首页只展示前几条，直接复用列表页结果，避免重复请求。
                        let recent: Vec<Song> = this
                            .library
                            .songs
                            .iter()
                            .take(HOME_RECENT_LIMIT as usize)
                            .cloned()
                            .collect();
                        this.home.recent = recent;
                        this.home.recent_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Library songs failed: {error}");
                        let message = error.to_string();
                        this.library.songs_state = HomeLoadState::Failed(message.clone());
                        this.home.recent_state = HomeLoadState::Failed(message);
                    }
                }
                cx.notify();
            });
        });
    }

    /// 喜欢成员集合：只取 `likelist` 的 ID，心形、托盘与收藏计数只依赖它。
    /// 与歌单列表并行加载，不等待收藏页排序与详情。
    fn load_liked_members(&mut self, cx: &mut Context<Self>) {
        let Some(uid) = self.home.user.as_ref().map(|user| user.uid) else {
            self.liked.members_state = HomeLoadState::Idle;
            self.liked.state = HomeLoadState::Idle;
            return;
        };
        self.song_row_cache.clear();
        self.liked.members_revision = self.liked.members_revision.wrapping_add(1);
        let revision = self.liked.members_revision;
        let epoch = self.liked.epoch;
        let mutation_seq = self.liked.mutation_seq;
        // 新的成员快照会让旧详情使用的 ID 集合过期。
        self.liked.revision = self.liked.revision.wrapping_add(1);
        self.liked.details_loading = false;
        self.liked.members_state = HomeLoadState::Loading;
        self.liked.state = HomeLoadState::Loading;
        // 刷新期间保留旧 `song_ids`：切歌仍要从已喜欢的权威集合派生按钮状态。
        self.liked.song_cursor = 0;
        self.liked.more_loading = false;
        self.liked.more_error = None;
        self.liked.last_load = None;
        self.liked.visible = LIST_PAGE_STEP;
        self.liked.end_notice = false;
        self.library.last_list_scroll_load = None;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.liked_members_task = cx.spawn(async move |_, cx| {
            let result =
                offload_request(
                    async move { service.liked_song_ids(&UserRequest::new(uid)).await },
                )
                .await;
            let _ = view.update(cx, |this, cx| {
                if this.liked.epoch != epoch || this.liked.members_revision != revision {
                    return;
                }
                match result {
                    Ok(ids) => {
                        if this.liked.mutation_seq != mutation_seq {
                            // 拉取期间有点赞写入：本次快照可能已过期，
                            // 由写回路径触发的新一轮成员加载接管。
                            return;
                        }
                        this.liked.song_ids = ids;
                        this.liked.members_state = HomeLoadState::Ready;
                        let current_song_id = this.shared.read(cx).player().song_id();
                        this.sync_favorite(current_song_id);
                        this.maybe_load_liked_details(cx);
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Liked song ids failed: {error}");
                        let message = error.to_string();
                        this.liked.members_state = HomeLoadState::Failed(message.clone());
                        this.liked.state = HomeLoadState::Failed(message);
                    }
                }
                cx.notify();
            });
        });
    }

    /// 收藏页详情：红心歌单排序 + 前 200 首详情。依赖成员快照与歌单列表，
    /// 但成员快照本身不等这一步，心形不会被详情请求拖慢。
    fn maybe_load_liked_details(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.liked.members_state, HomeLoadState::Ready) || self.liked.details_loading {
            return;
        }
        // 歌单列表仍在解析红心 ID 时先等一轮，避免收藏页退回未排序顺序。
        if matches!(self.catalog.state, HomeLoadState::Loading) {
            return;
        }
        let Some(uid) = self.home.user.as_ref().map(|user| user.uid) else {
            return;
        };
        self.song_row_cache.clear();
        self.liked.details_loading = true;
        let revision = self.liked.revision;
        let epoch = self.liked.epoch;
        let mutation_seq = self.liked.mutation_seq;
        let liked_ids = self.liked.song_ids.clone();
        // `Some(None)` 表示已确认没有红心歌单；`None` 表示前 60 个歌单里没找到，
        // 详情阶段再全量探测一次，保持与旧加载路径一致的排序回退。
        let favorite_playlist: Option<Option<u64>> = self
            .catalog
            .favorite_playlist_known
            .then_some(self.catalog.favorite_playlist_id);
        self.liked.state = HomeLoadState::Loading;
        self.liked.song_cursor = 0;
        self.liked.more_loading = false;
        self.liked.more_error = None;
        self.liked.last_load = None;
        self.liked.visible = LIST_PAGE_STEP;
        self.liked.end_notice = false;
        self.library.last_list_scroll_load = None;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.liked_details_task = cx.spawn(async move |_, cx| {
            let result: Result<(Vec<u64>, Vec<Song>), ServiceError> = offload_request(async move {
                let favorite_id = match favorite_playlist {
                    Some(known) => known,
                    None => {
                        let request = UserPlaylistRequest::new(uid).with_page(1000, 0);
                        match service.favorite_playlist_id(&request).await {
                            Ok(id) => id,
                            Err(error)
                                if matches!(
                                    &error,
                                    ServiceError::AuthRequired(_)
                                        | ServiceError::Api { code: 301, .. }
                                ) =>
                            {
                                return Err(error);
                            }
                            Err(error) => {
                                eprintln!("Favorite playlist lookup failed: {error}");
                                None
                            }
                        }
                    }
                };
                let ids = match favorite_id {
                    Some(playlist_id) if !liked_ids.is_empty() => {
                        match service
                            .playlist_detail(&PlaylistDetailRequest::new(playlist_id))
                            .await
                        {
                            Ok(detail) => ordered_liked_song_ids_from(&liked_ids, &detail),
                            Err(error)
                                if matches!(
                                    &error,
                                    ServiceError::AuthRequired(_)
                                        | ServiceError::Api { code: 301, .. }
                                ) =>
                            {
                                return Err(error);
                            }
                            Err(error) => {
                                eprintln!("Favorite playlist detail failed: {error}");
                                liked_ids
                            }
                        }
                    }
                    _ => liked_ids,
                };
                let shown: Vec<u64> = ids.iter().take(LIKED_DETAIL_LIMIT).copied().collect();
                let songs = service.songs_by_ids(&shown).await?;
                Ok((ids, songs))
            })
            .await;
            let _ = view.update(cx, |this, cx| {
                if this.liked.epoch != epoch || this.liked.revision != revision {
                    return;
                }
                this.liked.details_loading = false;
                if this.liked.mutation_seq != mutation_seq {
                    // 已有更新的本地点赞写入，旧快照不能把它们覆盖回去。
                    this.liked.state = HomeLoadState::Ready;
                    let current = this.shared.read(cx).player().song_id();
                    this.sync_favorite(current);
                    cx.notify();
                    return;
                }
                match result {
                    Ok((ids, songs)) => {
                        this.liked.song_ids = ids;
                        this.liked.songs = songs;
                        // 游标按 ID 推进：接口返回的详情可能缺项，不能用歌曲数当游标。
                        this.liked.song_cursor = this.liked.song_ids.len().min(LIKED_DETAIL_LIMIT);
                        this.liked.more_loading = false;
                        this.liked.more_error = None;
                        this.liked.state = HomeLoadState::Ready;
                        let current_song_id = this.shared.read(cx).player().song_id();
                        this.sync_favorite(current_song_id);
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Liked songs failed: {error}");
                        this.liked.state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 收藏页失败重试：成员快照失败时先重拉成员，只有详情失败时只重拉详情。
    pub(crate) fn retry_liked_songs(&mut self, cx: &mut Context<Self>) {
        if matches!(self.liked.members_state, HomeLoadState::Ready) {
            self.reload_liked_details(cx);
        } else {
            self.load_liked_members(cx);
        }
    }

    /// 成员快照已就绪但详情未跟上时，作废旧详情并重新拉取。
    fn reload_liked_details(&mut self, cx: &mut Context<Self>) {
        self.liked.revision = self.liked.revision.wrapping_add(1);
        self.liked.details_loading = false;
        self.liked.state = HomeLoadState::Loading;
        self.liked.song_cursor = 0;
        self.liked.more_loading = false;
        self.liked.more_error = None;
        self.liked.last_load = None;
        self.liked.visible = LIST_PAGE_STEP;
        self.liked.end_notice = false;
        self.maybe_load_liked_details(cx);
    }

    /// 喜欢列表还有未展开详情的 ID 时可以继续补页。
    /// 首次详情未就绪时不能补页：首屏行还没建立，游标推进会让两者互相覆盖。
    fn liked_can_advance(&self) -> bool {
        matches!(self.liked.state, HomeLoadState::Ready)
            && !self.liked.details_loading
            && !self.liked.more_loading
            && !self.liked.end_notice
            && self.liked.more_error.is_none()
            && self.liked.song_cursor < self.liked.song_ids.len()
    }

    /// 把下一页喜欢的歌曲 ID 补成详情；虚拟列表滚到接近末尾时自动调用。
    fn advance_liked_cursor(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.liked_can_advance() {
            return false;
        }
        let start = self.liked.song_cursor;
        let end = (start + LIKED_DETAIL_PAGE).min(self.liked.song_ids.len());
        let ids = self.liked.song_ids[start..end].to_vec();
        self.liked.more_loading = true;
        self.liked.more_error = None;
        self.liked.last_load = Some(Instant::now());
        let revision = self.liked.revision;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.likes_task = cx.spawn(async move |_, cx| {
            let result = offload_request(async move { service.songs_by_ids(&ids).await }).await;
            let _ = view.update(cx, |this, cx| {
                this.liked.more_loading = false;
                if this.liked.revision != revision {
                    return;
                }
                match result {
                    Ok(songs) => {
                        let added = songs.len();
                        this.liked.song_cursor = end;
                        this.liked.songs.extend(songs);
                        // 按钮模式一次点击就应看到新行；滚动模式在底部同样立即补显，
                        // 避免“数据已到但界面还停在旧长度”的空窗。
                        let immediate = this.use_button_load() || this.content_near_bottom();
                        this.liked.visible = visible_after_append(
                            immediate,
                            this.liked.visible,
                            this.liked.songs.len(),
                        );
                        this.liked.end_notice = end_notice_for_result(
                            added,
                            this.liked.song_cursor < this.liked.song_ids.len(),
                        );
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("More liked songs failed: {error}");
                        this.liked.more_error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        });
        true
    }

    /// 列表复用页面滚动条：滚到阈值就推进喜欢列表的下一页。
    fn maybe_load_liked_more(&mut self, cx: &mut Context<Self>) {
        let viewing_liked = self.navigation.nav == NavPage::Favorites;
        if !should_auto_load(
            self.settings_ui.load_more_on_scroll,
            self.page_forces_button_load(),
            viewing_liked && self.content_near_bottom(),
            self.liked.more_loading,
            self.liked
                .last_load
                .is_some_and(|at| at.elapsed() < LOAD_MORE_THROTTLE),
        ) {
            return;
        }
        // 失败后允许继续滚动重试，但要留出冷却时间避免逐帧重发。
        if self.liked.more_error.is_some()
            && self
                .liked
                .last_load
                .is_some_and(|at| at.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        self.liked.more_error = None;
        self.advance_liked_cursor(cx);
    }

    /// 专辑页数据：已收藏专辑的完整列表。
    pub(crate) fn load_library_albums(&mut self, cx: &mut Context<Self>) {
        self.albums_revision += 1;
        let revision = self.albums_revision;
        self.library_albums.clear();
        if self.auth.auth_state == AuthState::SignedOut {
            self.library_albums_state = HomeLoadState::Idle;
            return;
        }
        self.library_albums_state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.albums_task = cx.spawn(async move |_, cx| {
            let request = PageRequest::new(LIBRARY_ALBUM_LIMIT, 0);
            let result =
                offload_request(async move { service.favorited_albums(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.albums_revision != revision {
                    return;
                }
                match result {
                    Ok(albums) => {
                        this.library_albums = albums;
                        this.library_albums_state = HomeLoadState::Ready;
                        // 首页只展示前几张，直接复用专辑页结果，避免重复请求。
                        let home_albums: Vec<CatalogAlbum> = this
                            .library_albums
                            .iter()
                            .take(HOME_ALBUM_LIMIT as usize)
                            .cloned()
                            .collect();
                        this.home.albums = home_albums;
                        this.home.albums_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Saved albums failed: {error}");
                        let message = error.to_string();
                        this.library_albums_state = HomeLoadState::Failed(message.clone());
                        this.home.albums_state = HomeLoadState::Failed(message);
                    }
                }
                cx.notify();
            });
        });
    }

    /// Discover 完整刷新：曲风标签、Hero、为你精选与新碟互不阻塞。
    pub(crate) fn load_discover(&mut self, cx: &mut Context<Self>) {
        self.discover.revision = self.discover.revision.wrapping_add(1);
        self.discover.aux_revision = self.discover.aux_revision.wrapping_add(1);
        let revision = self.discover.revision;
        let aux_revision = self.discover.aux_revision;
        let signed_in = self.auth.auth_state.is_signed_in();
        let tab = self.discover.tab.clone();

        self.discover.hero_songs.clear();
        self.discover.playlists.clear();
        self.discover.albums.clear();
        self.discover.charts.clear();
        self.discover.style_tags.clear();
        self.discover.hero_state = HomeLoadState::Loading;
        self.discover.playlists_state = HomeLoadState::Loading;
        self.discover.albums_state = HomeLoadState::Loading;
        self.discover.charts_state = HomeLoadState::Loading;
        self.discover.hero_cursor = 0;
        self.discover.hero_has_more = false;
        self.discover.playlist_cursor = 0;
        self.discover.playlist_before = 0;
        self.discover.playlists_has_more = false;
        self.discover.playlists_loading = false;
        self.discover.playlists_notice = None;
        self.discover.album_offset = 0;
        self.discover.albums_expanded = false;
        self.discover.albums_has_more = false;
        self.discover.albums_loading = false;
        self.discover.albums_notice = None;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        let task_tab = tab.clone();
        self.tasks.discover_task = cx.spawn(async move |_, cx| {
            let (tags, hero, playlists, albums, charts) = match runtime::offload(async move {
                let hero = async {
                    match &task_tab {
                        DiscoverTab::Daily if signed_in => {
                            discover_request(service.recommended_songs())
                                .await
                                .map(daily_page)
                        }
                        DiscoverTab::Daily => {
                            discover_request(service.recommended_new_songs(DISCOVER_HERO_LIMIT))
                                .await
                                .map(daily_page)
                        }
                        DiscoverTab::Style { tag_id, .. } => {
                            discover_request(service.style_songs(*tag_id, DISCOVER_HERO_LIMIT, 0))
                                .await
                        }
                    }
                };
                let playlists =
                    async {
                        match &task_tab {
                            DiscoverTab::Daily => discover_request(service.recommended_playlists(
                                &PageRequest::new(DISCOVER_PLAYLIST_LIMIT, 0),
                            ))
                            .await
                            .map(|items| CatalogPage {
                                items,
                                next_cursor: 0,
                                has_more: true,
                            }),
                            DiscoverTab::Style { tag_id, .. } => {
                                discover_request(service.style_playlists(
                                    *tag_id,
                                    DISCOVER_PLAYLIST_LIMIT,
                                    0,
                                ))
                                .await
                            }
                        }
                    };
                futures::join!(
                    discover_request(service.style_tags()),
                    hero,
                    playlists,
                    discover_request(service.newest_albums()),
                    discover_request(service.chart_overview()),
                )
            })
            .await
            {
                Some(results) => results,
                None => {
                    // worker 被取消 / panic：五个区块都按失败处理，避免半截状态。
                    let error = || ServiceError::Request("后台请求异常终止".to_string());
                    (
                        Err(error()),
                        Err(error()),
                        Err(error()),
                        Err(error()),
                        Err(error()),
                    )
                }
            };

            let _ = view.update(cx, |this, cx| {
                let hero_current = this.discover.revision == revision;
                let aux_current = this.discover.aux_revision == aux_revision;
                if !hero_current && !aux_current {
                    return;
                }
                // 只有当前代际的鉴权失败才清理会话，避免切换场景后的旧响应误伤账号。
                let auth_failed = hero_current
                    && (matches!(&hero, Err(ServiceError::AuthRequired(_)))
                        || matches!(&playlists, Err(ServiceError::AuthRequired(_))))
                    || aux_current
                        && (matches!(&tags, Err(ServiceError::AuthRequired(_)))
                            || matches!(&albums, Err(ServiceError::AuthRequired(_))));
                if auth_failed && signed_in && this.auth.auth_state.is_signed_in() {
                    this.invalidate_session();
                    this.load_discover(cx);
                    cx.notify();
                    return;
                }

                if hero_current {
                    let daily = matches!(tab, DiscoverTab::Daily);
                    let hero_state = apply_discover_section(hero, signed_in, |page| {
                        this.discover.hero_songs = page.items;
                        this.discover.hero_cursor = page.next_cursor;
                        this.discover.hero_has_more = page.has_more;
                    });
                    this.discover.hero_state = hero_state;

                    let playlists_state = apply_discover_section(playlists, signed_in, |page| {
                        this.discover.playlists = page.items;
                        if daily {
                            // 日推歌单来自无 offset 的 personalized；「换一批」改走精品歌单。
                            this.discover.playlist_before = 0;
                            this.discover.playlist_cursor = 0;
                            this.discover.playlists_has_more = true;
                        } else {
                            this.discover.playlist_cursor = page.next_cursor;
                            this.discover.playlists_has_more = page.has_more;
                        }
                    });
                    this.discover.playlists_state = playlists_state;
                }

                if aux_current {
                    let albums_state = apply_discover_section(albums, signed_in, |items| {
                        this.discover.album_offset = items.len() as u32;
                        this.discover.albums_has_more = true;
                        this.discover.albums = items;
                    });
                    this.discover.albums_state = albums_state;
                    if !matches!(this.discover.albums_state, HomeLoadState::Ready) {
                        // 首屏新碟失败时仍允许「查看全部」直接尝试 `album_new`。
                        this.discover.albums_has_more = true;
                    }

                    apply_discover_section(tags, signed_in, |tags| {
                        this.discover.style_tags = tags;
                    });

                    // 榜单是只读速览：失败不参与鉴权失效判定，也不提示登录。
                    this.discover.charts_state = match charts {
                        Ok(charts) => {
                            this.discover.charts = charts;
                            HomeLoadState::Ready
                        }
                        Err(error) => {
                            eprintln!("Discover charts failed: {error}");
                            HomeLoadState::Failed(error.to_string())
                        }
                    };
                }
                cx.notify();
            });
        });
    }

    /// 歌单广场完整刷新：分类树按需加载一次，首屏歌单按当前 tab 与标签重载。
    pub(crate) fn load_square(&mut self, cx: &mut Context<Self>) {
        self.square.revision = self.square.revision.wrapping_add(1);
        let revision = self.square.revision;
        let tab = self.square.tab;
        let cat = self
            .square
            .tag
            .clone()
            .unwrap_or_else(|| "全部".to_string());
        // 分类树与网格互不阻塞：分类失败只影响 chip 行。
        let load_categories = self.square.categories.is_empty()
            && !matches!(self.square.categories_state, HomeLoadState::Loading);

        self.square.playlists.clear();
        self.square.state = HomeLoadState::Loading;
        self.square.cursor = 0;
        self.square.has_more = false;
        self.square.loading_more = false;
        self.square.notice = None;
        if load_categories {
            self.square.categories_state = HomeLoadState::Loading;
        }

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.square_task = cx.spawn(async move |_, cx| {
            let (categories, page) = match runtime::offload(async move {
                let categories = async {
                    if load_categories {
                        Some(discover_request(service.playlist_categories()).await)
                    } else {
                        None
                    }
                };
                let page = async {
                    match tab {
                        SquareTab::Hot => {
                            discover_request(service.top_playlists(
                                &cat,
                                "hot",
                                SQUARE_PLAYLIST_LIMIT,
                                0,
                            ))
                            .await
                        }
                        SquareTab::HighQuality => {
                            discover_request(service.highquality_playlists(
                                &cat,
                                0,
                                SQUARE_PLAYLIST_LIMIT,
                            ))
                            .await
                        }
                    }
                };
                futures::join!(categories, page)
            })
            .await
            {
                Some(results) => results,
                None => {
                    let error = || ServiceError::Request("后台请求异常终止".to_string());
                    (load_categories.then(|| Err(error())), Err(error()))
                }
            };

            let _ = view.update(cx, |this, cx| {
                if this.square.revision != revision {
                    return;
                }
                if let Some(result) = categories {
                    match result {
                        Ok(categories) => {
                            this.square.categories = categories;
                            this.square.categories_state = HomeLoadState::Ready;
                        }
                        Err(error) => {
                            // 分类只是辅助筛选：失败后网格仍可继续使用「全部」。
                            eprintln!("Playlist categories failed: {error}");
                            this.square.categories_state = HomeLoadState::Failed(error.to_string());
                        }
                    }
                }
                match page {
                    Ok(page) => {
                        this.square.playlists = page.items;
                        this.square.cursor = page.next_cursor;
                        this.square.has_more = page.has_more;
                        this.square.state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("Playlist square load failed: {error}");
                        this.square.state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 切换热门/精品：清空二级筛选并重载首屏。
    pub(crate) fn select_square_tab(&mut self, tab: SquareTab, cx: &mut Context<Self>) {
        self.square.tab = tab;
        self.square.category = None;
        self.square.tag = None;
        self.load_square(cx);
    }

    /// 选中一级分类：自动落到该组第一个标签；无标签时退回「全部」。
    pub(crate) fn select_square_category(&mut self, name: String, cx: &mut Context<Self>) {
        let tag = self
            .square
            .categories
            .iter()
            .find(|category| category.name == name)
            .and_then(|category| category.tags.first().cloned());
        self.square.category = Some(name);
        self.square.tag = tag;
        self.load_square(cx);
    }

    /// 选中二级标签：只重载网格的首屏。
    pub(crate) fn select_square_tag(&mut self, tag: String, cx: &mut Context<Self>) {
        self.square.tag = Some(tag);
        self.load_square(cx);
    }

    /// 歌单广场追加一页；按 ID 去重，返回空页时终止分页。
    pub(crate) fn load_more_square(&mut self, cx: &mut Context<Self>) {
        if self.square.loading_more || !self.square.has_more {
            return;
        }
        let revision = self.square.revision;
        let tab = self.square.tab;
        let cat = self
            .square
            .tag
            .clone()
            .unwrap_or_else(|| "全部".to_string());
        let cursor = self.square.cursor;
        self.square.loading_more = true;
        self.square.notice = None;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.square_more_task = cx.spawn(async move |_, cx| {
            let result = offload_request(async move {
                match tab {
                    SquareTab::Hot => {
                        discover_request(service.top_playlists(
                            &cat,
                            "hot",
                            SQUARE_PLAYLIST_LIMIT,
                            cursor as u32,
                        ))
                        .await
                    }
                    SquareTab::HighQuality => {
                        discover_request(service.highquality_playlists(
                            &cat,
                            cursor,
                            SQUARE_PLAYLIST_LIMIT,
                        ))
                        .await
                    }
                }
            })
            .await;

            let _ = view.update(cx, |this, cx| {
                if this.square.revision != revision {
                    return;
                }
                this.square.loading_more = false;
                match result {
                    Ok(page) => {
                        let incoming = page.items.len();
                        for playlist in page.items {
                            if !this
                                .square
                                .playlists
                                .iter()
                                .any(|existing| existing.id == playlist.id)
                            {
                                this.square.playlists.push(playlist);
                            }
                        }
                        this.square.cursor = page.next_cursor;
                        this.square.has_more = page.has_more;
                        if incoming == 0 {
                            this.square.has_more = false;
                            this.square.notice = Some(t!("load_more.end_hint").to_string());
                        }
                    }
                    Err(error) => {
                        eprintln!("Playlist square more failed: {error}");
                        this.square.notice = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 切换 Discover 场景：只重载 Hero 与「为你精选」，新碟与曲风标签保持不动。
    pub(crate) fn select_discover_tab(&mut self, tab: DiscoverTab, cx: &mut Context<Self>) {
        if self.discover.tab == tab {
            return;
        }
        self.discover.tab = tab.clone();
        self.discover.revision = self.discover.revision.wrapping_add(1);
        let revision = self.discover.revision;
        let signed_in = self.auth.auth_state.is_signed_in();

        self.discover.hero_songs.clear();
        self.discover.playlists.clear();
        self.discover.hero_state = HomeLoadState::Loading;
        self.discover.playlists_state = HomeLoadState::Loading;
        self.discover.hero_cursor = 0;
        self.discover.hero_has_more = false;
        self.discover.playlist_cursor = 0;
        self.discover.playlist_before = 0;
        self.discover.playlists_has_more = false;
        self.discover.playlists_loading = false;
        self.discover.playlists_notice = None;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        let task_tab = tab.clone();
        self.tasks.discover_tab_task = cx.spawn(async move |_, cx| {
            let (hero, playlists) = match runtime::offload(async move {
                let hero = async {
                    match &task_tab {
                        DiscoverTab::Daily if signed_in => {
                            discover_request(service.recommended_songs())
                                .await
                                .map(daily_page)
                        }
                        DiscoverTab::Daily => {
                            discover_request(service.recommended_new_songs(DISCOVER_HERO_LIMIT))
                                .await
                                .map(daily_page)
                        }
                        DiscoverTab::Style { tag_id, .. } => {
                            discover_request(service.style_songs(*tag_id, DISCOVER_HERO_LIMIT, 0))
                                .await
                        }
                    }
                };
                let playlists =
                    async {
                        match &task_tab {
                            DiscoverTab::Daily => discover_request(service.recommended_playlists(
                                &PageRequest::new(DISCOVER_PLAYLIST_LIMIT, 0),
                            ))
                            .await
                            .map(|items| CatalogPage {
                                items,
                                next_cursor: 0,
                                has_more: true,
                            }),
                            DiscoverTab::Style { tag_id, .. } => {
                                discover_request(service.style_playlists(
                                    *tag_id,
                                    DISCOVER_PLAYLIST_LIMIT,
                                    0,
                                ))
                                .await
                            }
                        }
                    };
                futures::join!(hero, playlists)
            })
            .await
            {
                Some(results) => results,
                None => {
                    let error = || ServiceError::Request("后台请求异常终止".to_string());
                    (Err(error()), Err(error()))
                }
            };

            let _ = view.update(cx, |this, cx| {
                if this.discover.revision != revision {
                    return;
                }
                let auth_failed = matches!(&hero, Err(ServiceError::AuthRequired(_)))
                    || matches!(&playlists, Err(ServiceError::AuthRequired(_)));
                if auth_failed && signed_in {
                    this.invalidate_session();
                    this.load_discover(cx);
                    cx.notify();
                    return;
                }
                let daily = matches!(tab, DiscoverTab::Daily);
                this.discover.hero_state = apply_discover_section(hero, signed_in, |page| {
                    this.discover.hero_songs = page.items;
                    this.discover.hero_cursor = page.next_cursor;
                    this.discover.hero_has_more = page.has_more;
                });
                this.discover.playlists_state =
                    apply_discover_section(playlists, signed_in, |page| {
                        this.discover.playlists = page.items;
                        if daily {
                            this.discover.playlist_before = 0;
                            this.discover.playlist_cursor = 0;
                            this.discover.playlists_has_more = true;
                        } else {
                            this.discover.playlist_cursor = page.next_cursor;
                            this.discover.playlists_has_more = page.has_more;
                        }
                    });
                cx.notify();
            });
        });
    }

    /// 「换一批」：日推场景轮换精品歌单；曲风场景推进歌曲与歌单游标。
    pub(crate) fn refresh_discover_playlists(&mut self, cx: &mut Context<Self>) {
        if self.discover.playlists_loading {
            return;
        }
        let tab = self.discover.tab.clone();
        if matches!(tab, DiscoverTab::Daily) {
            if !self.discover.playlists_has_more && !self.discover.playlists.is_empty() {
                self.discover.playlists_notice = Some(t!("load_more.end_hint").to_string());
                cx.notify();
                return;
            }
        } else if !self.discover.playlists_has_more && !self.discover.hero_has_more {
            self.discover.playlists_notice = Some(t!("load_more.end_hint").to_string());
            cx.notify();
            return;
        }

        let revision = self.discover.revision;
        let signed_in = self.auth.auth_state.is_signed_in();
        let before = self.discover.playlist_before;
        let playlist_cursor = self.discover.playlist_cursor;
        let hero_cursor = self.discover.hero_cursor;
        let hero_has_more = self.discover.hero_has_more;
        let playlists_has_more = self.discover.playlists_has_more;
        self.discover.playlists_loading = true;
        self.discover.playlists_notice = None;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        let task_tab = tab.clone();
        self.tasks.discover_more_task = cx.spawn(async move |_, cx| {
            let daily = matches!(task_tab, DiscoverTab::Daily);
            let (hero, playlists) = match runtime::offload(async move {
                match task_tab {
                    DiscoverTab::Daily => {
                        let page = discover_request(service.highquality_playlists(
                            "全部",
                            before,
                            DISCOVER_PLAYLIST_LIMIT,
                        ))
                        .await;
                        (None::<Result<CatalogPage<Song>, ServiceError>>, Some(page))
                    }
                    DiscoverTab::Style { tag_id, .. } => {
                        let hero = async {
                            if hero_has_more {
                                Some(
                                    discover_request(service.style_songs(
                                        tag_id,
                                        DISCOVER_HERO_LIMIT,
                                        hero_cursor,
                                    ))
                                    .await,
                                )
                            } else {
                                None
                            }
                        };
                        let playlists = async {
                            if playlists_has_more {
                                Some(
                                    discover_request(service.style_playlists(
                                        tag_id,
                                        DISCOVER_PLAYLIST_LIMIT,
                                        playlist_cursor,
                                    ))
                                    .await,
                                )
                            } else {
                                None
                            }
                        };
                        futures::join!(hero, playlists)
                    }
                }
            })
            .await
            {
                Some(results) => results,
                None => {
                    let error = || ServiceError::Request("后台请求异常终止".to_string());
                    if daily {
                        (None, Some(Err(error())))
                    } else {
                        (
                            hero_has_more.then(|| Err(error())),
                            playlists_has_more.then(|| Err(error())),
                        )
                    }
                }
            };
            let _ = view.update(cx, |this, cx| {
                if this.discover.revision != revision {
                    return;
                }
                this.discover.playlists_loading = false;
                let auth_failed = matches!(&hero, Some(Err(ServiceError::AuthRequired(_))))
                    || matches!(&playlists, Some(Err(ServiceError::AuthRequired(_))));
                if auth_failed && signed_in {
                    this.invalidate_session();
                    this.load_discover(cx);
                    cx.notify();
                    return;
                }

                let mut notice = None;
                if let Some(result) = hero {
                    match result {
                        Ok(page) => {
                            let same = same_songs(&this.discover.hero_songs, &page.items);
                            this.discover.hero_songs = page.items;
                            this.discover.hero_cursor = page.next_cursor;
                            this.discover.hero_has_more = page.has_more;
                            this.discover.hero_state = HomeLoadState::Ready;
                            if same {
                                notice = Some(t!("discover.no_new_batch").to_string());
                            }
                        }
                        Err(ServiceError::AuthRequired(_)) if !signed_in => {
                            notice = Some(t!("discover.sign_in_hint").to_string());
                        }
                        Err(error) => {
                            eprintln!("Discover hero refresh failed: {error}");
                            notice = Some(error.to_string());
                        }
                    }
                }
                if let Some(result) = playlists {
                    match result {
                        Ok(page) => {
                            let same = same_playlists(&this.discover.playlists, &page.items);
                            let next = page.next_cursor;
                            this.discover.playlists = page.items;
                            this.discover.playlists_has_more = page.has_more;
                            if matches!(tab, DiscoverTab::Daily) {
                                this.discover.playlist_before = next;
                            } else {
                                this.discover.playlist_cursor = next;
                            }
                            this.discover.playlists_state = HomeLoadState::Ready;
                            if same {
                                notice = Some(t!("discover.no_new_batch").to_string());
                            }
                        }
                        Err(ServiceError::AuthRequired(_)) if !signed_in => {
                            notice = Some(t!("discover.sign_in_hint").to_string());
                        }
                        Err(error) => {
                            eprintln!("Discover playlists refresh failed: {error}");
                            notice = Some(error.to_string());
                        }
                    }
                }
                if notice.is_none()
                    && !this.discover.playlists_has_more
                    && !this.discover.hero_has_more
                {
                    notice = Some(t!("load_more.end_hint").to_string());
                }
                this.discover.playlists_notice = notice;
                cx.notify();
            });
        });
    }

    /// 「查看全部」：通过 `album_new` 继续加载真实专辑，并按 ID 去重。
    pub(crate) fn load_more_discover_albums(&mut self, cx: &mut Context<Self>) {
        if self.discover.albums_loading {
            return;
        }
        if !self.discover.albums_has_more {
            if !self.discover.albums.is_empty() {
                self.discover.albums_notice = Some(t!("load_more.end_hint").to_string());
                cx.notify();
            }
            return;
        }
        let aux_revision = self.discover.aux_revision;
        let signed_in = self.auth.auth_state.is_signed_in();
        let offset = self.discover.album_offset;
        self.discover.albums_loading = true;
        self.discover.albums_notice = None;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.discover_album_more_task = cx.spawn(async move |_, cx| {
            let result = offload_request(async move {
                discover_request(service.new_albums("ALL", DISCOVER_ALBUM_PAGE, offset)).await
            })
            .await;
            let _ = view.update(cx, |this, cx| {
                if this.discover.aux_revision != aux_revision {
                    return;
                }
                this.discover.albums_loading = false;
                if matches!(&result, Err(ServiceError::AuthRequired(_))) && signed_in {
                    this.invalidate_session();
                    this.load_discover(cx);
                    cx.notify();
                    return;
                }
                match result {
                    Ok(items) => {
                        let returned = items.len() as u32;
                        let mut seen: HashSet<u64> =
                            this.discover.albums.iter().map(|album| album.id).collect();
                        let mut added = 0usize;
                        for album in items {
                            if seen.insert(album.id) {
                                this.discover.albums.push(album);
                                added += 1;
                            }
                        }
                        this.discover.album_offset =
                            this.discover.album_offset.saturating_add(returned);
                        if added > 0 {
                            this.discover.albums_expanded = true;
                        }
                        this.discover.albums_has_more = returned >= DISCOVER_ALBUM_PAGE;
                        this.discover.albums_state = HomeLoadState::Ready;
                        if returned == 0 {
                            this.discover.albums_notice =
                                Some(t!("load_more.end_hint").to_string());
                        } else if added == 0 {
                            this.discover.albums_notice =
                                Some(t!("discover.no_new_batch").to_string());
                        }
                    }
                    Err(ServiceError::AuthRequired(_)) if !signed_in => {
                        this.discover.albums_notice = Some(t!("discover.sign_in_hint").to_string());
                    }
                    Err(error) => {
                        eprintln!("Discover albums load more failed: {error}");
                        this.discover.albums_notice = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 侧边栏歌单；需要在登录资料拿到 uid 之后调用。
    fn load_playlists(&mut self, cx: &mut Context<Self>) {
        self.catalog.revision += 1;
        let revision = self.catalog.revision;
        self.catalog.playlists.clear();
        let Some(uid) = self.home.user.as_ref().map(|user| user.uid) else {
            self.catalog.state = HomeLoadState::Idle;
            return;
        };
        self.catalog.state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.playlists_task = cx.spawn(async move |_, cx| {
            let request = UserPlaylistRequest::new(uid).with_page(PLAYLIST_LIMIT, 0);
            let result =
                offload_request(async move { service.user_playlists(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.catalog.revision != revision {
                    return;
                }
                match result {
                    Ok(playlists) => {
                        let favorite_id = playlists
                            .iter()
                            .find(|item| item.is_liked)
                            .map(|item| item.id);
                        let favorite_changed = this.catalog.favorite_playlist_id != favorite_id;
                        this.catalog.favorite_playlist_id = favorite_id;
                        this.catalog.favorite_playlist_known = favorite_id.is_some();
                        this.catalog.playlists = playlists;
                        this.catalog.state = HomeLoadState::Ready;
                        // 红心歌单 ID 已解析，可以给成员快照补排序与详情。
                        this.maybe_load_liked_details(cx);
                        // 冷启动时详情可能先于歌单列表加载，此时要用刚解析出的红心 ID 重拉，
                        // 否则该入口会停留在未重排的 trackIds 之外的顺序。
                        let showing_favorite =
                            favorite_id.is_some() && this.navigation.playlist_id == favorite_id;
                        if this.navigation.nav == NavPage::Playlist
                            && ((favorite_changed && showing_favorite)
                                || matches!(this.playlist_detail.detail_state, HomeLoadState::Idle))
                        {
                            this.load_playlist(cx);
                        }
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("User playlists failed: {error}");
                        this.catalog.state = HomeLoadState::Failed(error.to_string());
                        // 歌单列表失败时成员快照照常可用；详情退回 `likelist` 顺序。
                        this.maybe_load_liked_details(cx);
                    }
                }
                cx.notify();
            });
        });
    }

    /// 打开歌单或专辑：两者共用同一个详情页，只是取曲目 ID 的接口不同。
    /// 详情按 ID 请求，不依赖它是否出现在侧边栏列表里。
    pub(crate) fn load_playlist(&mut self, cx: &mut Context<Self>) {
        self.song_row_cache.clear();
        // 新详情页会让旧推荐结果失效；同时取消仍在飞行的推荐请求，避免无谓网络开销。
        self.tasks.playlist_similar_task = Task::ready(());
        self.tasks.album_related_task = Task::ready(());
        self.playlist_detail.revision += 1;
        let revision = self.playlist_detail.revision;
        self.playlist_detail.songs.clear();
        self.playlist_detail.song_ids.clear();
        self.playlist_detail.similar_songs.clear();
        self.playlist_detail.similar_state = HomeLoadState::Idle;
        self.playlist_detail.meta = PlaylistMeta::default();
        self.album_detail.similar.clear();
        self.album_detail.similar_state = HomeLoadState::Idle;
        self.album_detail.meta = AlbumDetail::default();
        self.album_detail.dynamic = None;
        self.playlist_detail.visible = LIST_PAGE_STEP;
        self.playlist_detail.song_cursor = 0;
        self.playlist_detail.more_loading = false;
        self.playlist_detail.more_error = None;
        self.playlist_detail.end_notice = false;
        self.playlist_detail.last_scroll_load = None;
        let Some(id) = self.navigation.playlist_id else {
            self.playlist_detail.detail_state = HomeLoadState::Idle;
            return;
        };
        let kind = self.navigation.playlist_kind;
        // 只有红心歌单详情页改用喜欢列表的服务端顺序；普通歌单与专辑保持原接口顺序。
        let favorite_order_uid = if matches!(kind, CollectionKind::Playlist)
            && Some(id) == self.catalog.favorite_playlist_id
        {
            self.home.user.as_ref().map(|user| user.uid)
        } else {
            None
        };
        self.playlist_detail.detail_state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.playlist_task = cx.spawn(async move |_, cx| {
            let result: Result<CollectionDetailLoad, ServiceError> = offload_request(async move {
                let (detail, playlist_meta) = match kind {
                    CollectionKind::Album => {
                        (service.album_detail(&AlbumRequest::new(id)).await?, None)
                    }
                    CollectionKind::Playlist => {
                        let playlist = service
                            .playlist_detail(&PlaylistDetailRequest::new(id))
                            .await?;
                        // 详情请求仍保留歌单标题与头部元数据；曲目顺序由唯一来源覆盖。
                        let song_ids = match favorite_order_uid {
                            Some(uid) => {
                                let liked = service.liked_song_ids(&UserRequest::new(uid)).await?;
                                ordered_liked_song_ids_from(&liked, &playlist)
                            }
                            None => playlist.song_ids().to_vec(),
                        };
                        (
                            AlbumDetail {
                                name: playlist.name().to_string(),
                                song_ids,
                                ..Default::default()
                            },
                            Some(playlist.meta().clone()),
                        )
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
                // 动态信息是附加字段，失败不应让曲目详情一起失败。
                let dynamic = if kind == CollectionKind::Album {
                    let request = AlbumRequest::new(id);
                    service.album_dynamic(&request).await.ok()
                } else {
                    None
                };
                Ok(CollectionDetailLoad {
                    detail,
                    playlist_meta,
                    songs,
                    dynamic,
                })
            })
            .await;
            let _ = view.update(cx, |this, cx| {
                if this.playlist_detail.revision != revision {
                    return;
                }
                match result {
                    Ok(CollectionDetailLoad {
                        detail,
                        playlist_meta,
                        songs,
                        dynamic,
                    }) => {
                        this.navigation.playlist_name = detail.name.clone();
                        this.playlist_detail.song_ids = detail.song_ids.clone();
                        this.playlist_detail.meta = playlist_meta.unwrap_or_default();
                        this.playlist_detail.songs = songs;
                        this.album_detail.meta = detail;
                        this.album_detail.dynamic = dynamic;
                        // 游标按 ID 推进：详情可能缺项，不能用歌曲数当游标。
                        this.playlist_detail.song_cursor =
                            this.playlist_detail.song_ids.len().min(PLAYLIST_PAGE_SONGS);
                        this.playlist_detail.more_loading = false;
                        this.playlist_detail.more_error = None;
                        this.playlist_detail.detail_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => {
                        this.invalidate_session();
                    }
                    Err(error) => {
                        eprintln!("Collection detail failed: {error}");
                        this.playlist_detail.detail_state =
                            HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    // ------------------------------------------------------------------
    // 艺人详情页
    // ------------------------------------------------------------------

    /// 加载当前艺人资料。三个区块互不依赖：资料成功后只加载当前 tab。
    pub(crate) fn load_artist(&mut self, cx: &mut Context<Self>) {
        self.song_row_cache.clear();
        let Some(id) = self.navigation.artist_id else {
            return;
        };
        // 从专辑详情返回同一个艺人时保留之前停留的 tab；切换艺人则回到单曲。
        let previous_tab = (self.artist.meta.id == id).then_some(self.artist.tab);
        self.artist.reset();
        if let Some(tab) = previous_tab {
            self.artist.tab = tab;
        }
        let revision = self.artist.revision;
        self.artist.meta_state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.artist_detail_task = cx.spawn(async move |_, cx| {
            let result =
                offload_request(
                    async move { service.artist_detail(&ArtistRequest::new(id)).await },
                )
                .await;
            let _ = view.update(cx, |this, cx| {
                if this.artist.revision != revision {
                    return;
                }
                match result {
                    Ok(mut detail) => {
                        // 跳转瞬间带来的头像与名字只用于补全详情缺失的字段。
                        if detail.name.is_empty() {
                            detail.name = this.navigation.artist_name.clone();
                        }
                        if detail.avatar_url.as_deref().unwrap_or_default().is_empty() {
                            detail.avatar_url = Some(this.navigation.artist_avatar.clone())
                                .filter(|url| !url.is_empty());
                        }
                        this.artist.meta = detail;
                        this.artist.meta_state = HomeLoadState::Ready;
                        this.ensure_artist_tab(cx);
                    }
                    Err(error) => {
                        eprintln!("Artist detail failed: {error}");
                        this.artist.meta_state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 切到某个 tab；仅首次进入时请求数据，不进入全局导航历史。
    pub(crate) fn select_artist_tab(&mut self, tab: ArtistTab, cx: &mut Context<Self>) {
        if self.artist.tab == tab {
            return;
        }
        self.artist.tab = tab;
        self.ensure_artist_tab(cx);
        cx.notify();
    }

    /// 当前 tab 尚未加载时发起首屏请求。
    fn ensure_artist_tab(&mut self, cx: &mut Context<Self>) {
        match self.artist.tab {
            ArtistTab::Songs if matches!(self.artist.songs_state, HomeLoadState::Idle) => {
                self.load_artist_songs(cx);
            }
            ArtistTab::Albums if matches!(self.artist.albums_state, HomeLoadState::Idle) => {
                self.load_artist_albums(cx);
            }
            ArtistTab::Mvs if matches!(self.artist.mvs_state, HomeLoadState::Idle) => {
                self.load_artist_mvs(cx);
            }
            _ => {}
        }
    }

    /// 艺人热门单曲首页（重试同样走这里）。
    pub(crate) fn load_artist_songs(&mut self, cx: &mut Context<Self>) {
        self.load_artist_songs_page(false, cx);
    }

    pub(crate) fn load_more_artist_songs(&mut self, cx: &mut Context<Self>) {
        self.load_artist_songs_page(true, cx);
    }

    fn load_artist_songs_page(&mut self, more: bool, cx: &mut Context<Self>) {
        if more && (self.artist.songs_more_loading || !self.artist.song_has_more) {
            return;
        }
        let Some(id) = self.navigation.artist_id else {
            return;
        };
        let offset = if more { self.artist.song_offset } else { 0 };
        if !more {
            self.artist.songs.clear();
            self.artist.song_offset = 0;
            self.artist.song_has_more = false;
            self.artist.songs_state = HomeLoadState::Loading;
        } else {
            self.artist.songs_more_loading = true;
        }
        let revision = self.artist.revision;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.artist_songs_task = cx.spawn(async move |_, cx| {
            let request = ArtistSongRequest::new(id).with_page(ARTIST_SONG_PAGE, offset);
            let result = offload_request(async move { service.artist_songs(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.artist.revision != revision {
                    return;
                }
                this.artist.songs_more_loading = false;
                match result {
                    Ok(page) => {
                        let known: HashSet<u64> = this.artist.songs.iter().map(Song::id).collect();
                        this.artist.songs.extend(
                            page.items
                                .into_iter()
                                .filter(|song| !known.contains(&song.id())),
                        );
                        this.artist.song_offset = page.next_cursor.min(u32::MAX as u64) as u32;
                        this.artist.song_has_more = page.has_more;
                        this.artist.songs_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("Artist songs failed: {error}");
                        if this.artist.songs.is_empty() {
                            this.artist.songs_state = HomeLoadState::Failed(error.to_string());
                        } else {
                            this.show_preview_toast(t!("artist.load_failed").to_string(), cx);
                        }
                    }
                }
                cx.notify();
            });
        });
    }

    /// 艺人专辑首页（重试同样走这里）。
    pub(crate) fn load_artist_albums(&mut self, cx: &mut Context<Self>) {
        self.load_artist_albums_page(false, cx);
    }

    pub(crate) fn load_more_artist_albums(&mut self, cx: &mut Context<Self>) {
        self.load_artist_albums_page(true, cx);
    }

    fn load_artist_albums_page(&mut self, more: bool, cx: &mut Context<Self>) {
        if more && (self.artist.albums_more_loading || !self.artist.album_has_more) {
            return;
        }
        let Some(id) = self.navigation.artist_id else {
            return;
        };
        let offset = if more { self.artist.album_offset } else { 0 };
        if !more {
            self.artist.albums.clear();
            self.artist.album_offset = 0;
            self.artist.album_has_more = false;
            self.artist.albums_state = HomeLoadState::Loading;
        } else {
            self.artist.albums_more_loading = true;
        }
        let revision = self.artist.revision;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.artist_albums_task = cx.spawn(async move |_, cx| {
            let request = ArtistAlbumRequest::new(id).with_page(ARTIST_ALBUM_PAGE, offset);
            let result =
                offload_request(async move { service.artist_albums(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.artist.revision != revision {
                    return;
                }
                this.artist.albums_more_loading = false;
                match result {
                    Ok(albums) => {
                        let returned = albums.len();
                        let known: HashSet<u64> =
                            this.artist.albums.iter().map(|album| album.id).collect();
                        this.artist.albums.extend(
                            albums
                                .into_iter()
                                .filter(|album| !known.contains(&album.id)),
                        );
                        this.artist.album_offset = offset.saturating_add(returned as u32);
                        this.artist.album_has_more =
                            returned > 0 && returned as u32 >= ARTIST_ALBUM_PAGE;
                        this.artist.albums_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("Artist albums failed: {error}");
                        if this.artist.albums.is_empty() {
                            this.artist.albums_state = HomeLoadState::Failed(error.to_string());
                        } else {
                            this.show_preview_toast(t!("artist.load_failed").to_string(), cx);
                        }
                    }
                }
                cx.notify();
            });
        });
    }

    /// 艺人 MV 首页（重试同样走这里）。
    pub(crate) fn load_artist_mvs(&mut self, cx: &mut Context<Self>) {
        self.load_artist_mvs_page(false, cx);
    }

    pub(crate) fn load_more_artist_mvs(&mut self, cx: &mut Context<Self>) {
        self.load_artist_mvs_page(true, cx);
    }

    fn load_artist_mvs_page(&mut self, more: bool, cx: &mut Context<Self>) {
        if more && (self.artist.mvs_more_loading || !self.artist.mv_has_more) {
            return;
        }
        let Some(id) = self.navigation.artist_id else {
            return;
        };
        let offset = if more { self.artist.mv_offset } else { 0 };
        if !more {
            self.artist.mvs.clear();
            self.artist.mv_offset = 0;
            self.artist.mv_has_more = false;
            self.artist.mvs_state = HomeLoadState::Loading;
        } else {
            self.artist.mvs_more_loading = true;
        }
        let revision = self.artist.revision;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.artist_mvs_task = cx.spawn(async move |_, cx| {
            let request = ArtistMvRequest::new(id).with_page(ARTIST_MV_PAGE, offset);
            let result = offload_request(async move { service.artist_mvs(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.artist.revision != revision {
                    return;
                }
                this.artist.mvs_more_loading = false;
                match result {
                    Ok(page) => {
                        let known: HashSet<u64> = this.artist.mvs.iter().map(|mv| mv.id).collect();
                        this.artist
                            .mvs
                            .extend(page.items.into_iter().filter(|mv| !known.contains(&mv.id)));
                        this.artist.mv_offset = page.next_cursor.min(u32::MAX as u64) as u32;
                        this.artist.mv_has_more = page.has_more;
                        this.artist.mvs_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("Artist MVs failed: {error}");
                        if this.artist.mvs.is_empty() {
                            this.artist.mvs_state = HomeLoadState::Failed(error.to_string());
                        } else {
                            this.show_preview_toast(t!("artist.load_failed").to_string(), cx);
                        }
                    }
                }
                cx.notify();
            });
        });
    }

    // ------------------------------------------------------------------
    // 普通用户详情页
    // ------------------------------------------------------------------

    /// 加载当前用户公开资料；成功后只加载当前 tab。
    pub(crate) fn load_user(&mut self, cx: &mut Context<Self>) {
        let Some(uid) = self.navigation.user_id else {
            return;
        };
        // 返回同一个用户时保留之前停留的 tab；切换用户则回到歌单。
        let previous_tab = (self.user.meta.uid == uid).then_some(self.user.tab);
        self.user.reset();
        if let Some(tab) = previous_tab {
            self.user.tab = tab;
        }
        let revision = self.user.revision;
        self.user.meta_state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.user_detail_task = cx.spawn(async move |_, cx| {
            let result =
                offload_request(async move { service.user_profile(&UserRequest::new(uid)).await })
                    .await;
            let _ = view.update(cx, |this, cx| {
                if this.user.revision != revision {
                    return;
                }
                match result {
                    Ok(mut detail) => {
                        // 跳转瞬间带来的昵称与头像只用于补全详情缺失的字段。
                        if detail.nickname.is_empty() {
                            detail.nickname = this.navigation.user_name.clone();
                        }
                        if detail.avatar_url.is_empty() {
                            detail.avatar_url = this.navigation.user_avatar.clone();
                        }
                        this.user.meta = detail;
                        this.user.meta_state = HomeLoadState::Ready;
                        this.ensure_user_tab(cx);
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("User profile failed: {error}");
                        this.user.meta_state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 切到某个 tab；仅首次进入时请求数据，不进入全局导航历史。
    pub(crate) fn select_user_tab(&mut self, tab: UserTab, cx: &mut Context<Self>) {
        if self.user.tab == tab {
            return;
        }
        self.user.tab = tab;
        self.ensure_user_tab(cx);
        cx.notify();
    }

    /// 当前 tab 尚未加载时发起首屏请求。
    fn ensure_user_tab(&mut self, cx: &mut Context<Self>) {
        match self.user.tab {
            UserTab::Playlists if matches!(self.user.playlists_state, HomeLoadState::Idle) => {
                self.load_user_playlists(cx);
            }
            UserTab::Following if matches!(self.user.following_state, HomeLoadState::Idle) => {
                self.load_user_following(cx);
            }
            UserTab::Followers if matches!(self.user.followers_state, HomeLoadState::Idle) => {
                self.load_user_followers(cx);
            }
            _ => {}
        }
    }

    pub(crate) fn load_user_playlists(&mut self, cx: &mut Context<Self>) {
        self.load_user_playlists_page(false, cx);
    }

    pub(crate) fn load_more_user_playlists(&mut self, cx: &mut Context<Self>) {
        self.load_user_playlists_page(true, cx);
    }

    fn load_user_playlists_page(&mut self, more: bool, cx: &mut Context<Self>) {
        if more && (self.user.playlists_more_loading || !self.user.playlist_has_more) {
            return;
        }
        let Some(uid) = self.navigation.user_id else {
            return;
        };
        let offset = if more { self.user.playlist_offset } else { 0 };
        if !more {
            self.user.playlists.clear();
            self.user.playlist_offset = 0;
            self.user.playlist_has_more = false;
            self.user.playlists_state = HomeLoadState::Loading;
        } else {
            self.user.playlists_more_loading = true;
        }
        let revision = self.user.revision;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.user_playlists_task = cx.spawn(async move |_, cx| {
            let request = UserPlaylistRequest::new(uid).with_page(USER_PAGE, offset);
            let result =
                offload_request(async move { service.user_playlists_page(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.user.revision != revision {
                    return;
                }
                this.user.playlists_more_loading = false;
                match result {
                    Ok(page) => {
                        let known: HashSet<u64> = this
                            .user
                            .playlists
                            .iter()
                            .map(|playlist| playlist.id)
                            .collect();
                        this.user.playlists.extend(
                            page.items
                                .into_iter()
                                .filter(|playlist| !known.contains(&playlist.id)),
                        );
                        this.user.playlist_offset = page.next_cursor.min(u32::MAX as u64) as u32;
                        this.user.playlist_has_more = page.has_more;
                        // 已到末页时用实际返回的歌单数校正资料计数：接口的
                        // playlistCount 可能包含对当前查看者不可见的歌单。
                        if !page.has_more && !this.user.playlists.is_empty() {
                            this.user.meta.playlist_count = this.user.playlists.len() as u64;
                        }
                        this.user.playlists_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("User playlists failed: {error}");
                        if this.user.playlists.is_empty() {
                            this.user.playlists_state = HomeLoadState::Failed(error.to_string());
                        } else {
                            this.show_preview_toast(t!("user.load_failed").to_string(), cx);
                        }
                    }
                }
                cx.notify();
            });
        });
    }

    pub(crate) fn load_user_following(&mut self, cx: &mut Context<Self>) {
        self.load_user_following_page(false, cx);
    }

    pub(crate) fn load_more_user_following(&mut self, cx: &mut Context<Self>) {
        self.load_user_following_page(true, cx);
    }

    fn load_user_following_page(&mut self, more: bool, cx: &mut Context<Self>) {
        if more && (self.user.following_more_loading || !self.user.following_has_more) {
            return;
        }
        let Some(uid) = self.navigation.user_id else {
            return;
        };
        let offset = if more { self.user.following_offset } else { 0 };
        if !more {
            self.user.following.clear();
            self.user.following_offset = 0;
            self.user.following_has_more = false;
            self.user.following_private = false;
            self.user.following_state = HomeLoadState::Loading;
        } else {
            self.user.following_more_loading = true;
        }
        let revision = self.user.revision;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.user_following_task = cx.spawn(async move |_, cx| {
            let request = UserFollowRequest::new(uid).with_page(USER_PAGE, offset);
            let result =
                offload_request(async move { service.user_following(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.user.revision != revision {
                    return;
                }
                this.user.following_more_loading = false;
                match result {
                    Ok(page) => {
                        let known: HashSet<u64> =
                            this.user.following.iter().map(|user| user.uid).collect();
                        this.user.following.extend(
                            page.items
                                .into_iter()
                                .filter(|user| !known.contains(&user.uid)),
                        );
                        this.user.following_offset = page.next_cursor.min(u32::MAX as u64) as u32;
                        this.user.following_has_more = page.has_more;
                        this.user.following_private = false;
                        if !page.has_more && !this.user.following.is_empty() {
                            this.user.meta.follows = this.user.following.len() as u64;
                        }
                        this.user.following_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::PrivateContent(_)) => {
                        // 用户设置了隐私权限：按空列表展示，不弹错误提示。
                        this.user.following.clear();
                        this.user.following_offset = 0;
                        this.user.following_has_more = false;
                        this.user.following_private = true;
                        this.user.following_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("User following failed: {error}");
                        if this.user.following.is_empty() {
                            this.user.following_state = HomeLoadState::Failed(error.to_string());
                        } else {
                            this.show_preview_toast(t!("user.load_failed").to_string(), cx);
                        }
                    }
                }
                cx.notify();
            });
        });
    }

    pub(crate) fn load_user_followers(&mut self, cx: &mut Context<Self>) {
        self.load_user_followers_page(false, cx);
    }

    pub(crate) fn load_more_user_followers(&mut self, cx: &mut Context<Self>) {
        self.load_user_followers_page(true, cx);
    }

    fn load_user_followers_page(&mut self, more: bool, cx: &mut Context<Self>) {
        if more && (self.user.followers_more_loading || !self.user.followers_has_more) {
            return;
        }
        let Some(uid) = self.navigation.user_id else {
            return;
        };
        let offset = if more { self.user.followers_offset } else { 0 };
        if !more {
            self.user.followers.clear();
            self.user.followers_offset = 0;
            self.user.followers_has_more = false;
            self.user.followers_private = false;
            self.user.followers_state = HomeLoadState::Loading;
        } else {
            self.user.followers_more_loading = true;
        }
        let revision = self.user.revision;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.user_followers_task = cx.spawn(async move |_, cx| {
            let request = UserFollowRequest::new(uid).with_page(USER_PAGE, offset);
            let result =
                offload_request(async move { service.user_followers(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.user.revision != revision {
                    return;
                }
                this.user.followers_more_loading = false;
                match result {
                    Ok(page) => {
                        let known: HashSet<u64> =
                            this.user.followers.iter().map(|user| user.uid).collect();
                        this.user.followers.extend(
                            page.items
                                .into_iter()
                                .filter(|user| !known.contains(&user.uid)),
                        );
                        this.user.followers_offset = page.next_cursor.min(u32::MAX as u64) as u32;
                        this.user.followers_has_more = page.has_more;
                        this.user.followers_private = false;
                        if !page.has_more && !this.user.followers.is_empty() {
                            this.user.meta.followeds = this.user.followers.len() as u64;
                        }
                        this.user.followers_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::PrivateContent(_)) => {
                        // 用户设置了隐私权限：按空列表展示，不弹错误提示。
                        this.user.followers.clear();
                        this.user.followers_offset = 0;
                        this.user.followers_has_more = false;
                        this.user.followers_private = true;
                        this.user.followers_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("User followers failed: {error}");
                        if this.user.followers.is_empty() {
                            this.user.followers_state = HomeLoadState::Failed(error.to_string());
                        } else {
                            this.show_preview_toast(t!("user.load_failed").to_string(), cx);
                        }
                    }
                }
                cx.notify();
            });
        });
    }

    /// 底部区块是否仍处于「可见才请求」的待触发状态。
    ///
    /// 失败不返回 true：失败后只能由视图的重试按钮调用
    /// `trigger_lazy_section` 重新发起。
    pub(crate) fn lazy_section_pending(&self, section: LazySection) -> bool {
        if !matches!(self.playlist_detail.detail_state, HomeLoadState::Ready) {
            return false;
        }
        match section {
            LazySection::PlaylistSimilarSongs => {
                self.navigation.playlist_kind == CollectionKind::Playlist
                    && matches!(self.playlist_detail.similar_state, HomeLoadState::Idle)
            }
            LazySection::AlbumRelated => {
                self.navigation.playlist_kind == CollectionKind::Album
                    && matches!(self.album_detail.similar_state, HomeLoadState::Idle)
            }
        }
    }

    /// 首次进入区块可见区域或点击重试时触发懒加载。
    ///
    /// 只接受 Idle/Failed；Loading/Ready 直接返回，避免重复请求。
    pub(crate) fn trigger_lazy_section(&mut self, section: LazySection, cx: &mut Context<Self>) {
        match section {
            LazySection::PlaylistSimilarSongs => {
                if !matches!(
                    self.playlist_detail.similar_state,
                    HomeLoadState::Idle | HomeLoadState::Failed(_)
                ) {
                    return;
                }
                if self.navigation.playlist_kind != CollectionKind::Playlist
                    || !matches!(self.playlist_detail.detail_state, HomeLoadState::Ready)
                {
                    return;
                }
                let Some(seed) = self.playlist_detail.song_ids.first().copied() else {
                    self.playlist_detail.similar_state = HomeLoadState::Ready;
                    self.playlist_detail.similar_songs.clear();
                    cx.notify();
                    return;
                };
                self.playlist_detail.similar_state = HomeLoadState::Loading;
                self.playlist_detail.similar_songs.clear();
                cx.notify();
                let revision = self.playlist_detail.revision;
                let existing_ids: HashSet<u64> =
                    self.playlist_detail.song_ids.iter().copied().collect();
                let service = self.service.clone();
                let view = cx.entity().downgrade();
                self.tasks.playlist_similar_task = cx.spawn(async move |_, cx| {
                    let result = offload_request(async move {
                        service.similar_songs(&SimiSongRequest::new(seed)).await
                    })
                    .await;
                    let _ = view.update(cx, |this, cx| {
                        if this.playlist_detail.revision != revision {
                            return;
                        }
                        match result {
                            Ok(songs) => {
                                let mut seen = existing_ids;
                                let mut similar = Vec::new();
                                for song in songs {
                                    if similar.len() >= SIMILAR_SONG_LIMIT {
                                        break;
                                    }
                                    if seen.insert(song.id()) {
                                        similar.push(song);
                                    }
                                }
                                this.playlist_detail.similar_songs = similar;
                                this.playlist_detail.similar_state = HomeLoadState::Ready;
                            }
                            Err(error) => {
                                eprintln!("Similar songs failed: {error}");
                                this.playlist_detail.similar_state =
                                    HomeLoadState::Failed(error.to_string());
                            }
                        }
                        cx.notify();
                    });
                });
            }
            LazySection::AlbumRelated => {
                if !matches!(
                    self.album_detail.similar_state,
                    HomeLoadState::Idle | HomeLoadState::Failed(_)
                ) {
                    return;
                }
                if self.navigation.playlist_kind != CollectionKind::Album
                    || !matches!(self.playlist_detail.detail_state, HomeLoadState::Ready)
                {
                    return;
                }
                let artist_id = self.album_detail.meta.artist_id;
                let album_id = self.navigation.playlist_id.unwrap_or(0);
                let artist = self.album_artist(album_id, &self.playlist_detail.songs);
                if artist_id == 0 {
                    self.album_detail.similar = self.related_albums(album_id, &artist);
                    self.album_detail.similar_state = HomeLoadState::Ready;
                    cx.notify();
                    return;
                }
                self.album_detail.similar_state = HomeLoadState::Loading;
                self.album_detail.similar.clear();
                cx.notify();
                let revision = self.playlist_detail.revision;
                let service = self.service.clone();
                let view = cx.entity().downgrade();
                self.tasks.album_related_task = cx.spawn(async move |_, cx| {
                    let result = offload_request(async move {
                        service
                            .artist_albums(&ArtistAlbumRequest::new(artist_id))
                            .await
                    })
                    .await;
                    let _ = view.update(cx, |this, cx| {
                        if this.playlist_detail.revision != revision {
                            return;
                        }
                        match result {
                            Ok(albums) => {
                                let mut albums: Vec<CatalogAlbum> = albums
                                    .into_iter()
                                    .filter(|album| album.id != album_id)
                                    .collect();
                                if albums.is_empty() {
                                    albums = this.related_albums(album_id, &artist);
                                }
                                this.album_detail.similar = albums;
                                this.album_detail.similar_state = HomeLoadState::Ready;
                            }
                            Err(error) => {
                                eprintln!("Album related failed: {error}");
                                // 请求失败时退回本地缓存；没有缓存才展示错误与重试。
                                let fallback = this.related_albums(album_id, &artist);
                                if fallback.is_empty() {
                                    this.album_detail.similar_state =
                                        HomeLoadState::Failed(error.to_string());
                                } else {
                                    this.album_detail.similar = fallback;
                                    this.album_detail.similar_state = HomeLoadState::Ready;
                                }
                            }
                        }
                        cx.notify();
                    });
                });
            }
        }
    }

    /// 收藏状态优先用专辑动态接口，接口缺失时回退到本地已收藏列表。
    pub(crate) fn is_album_saved(&self, id: u64) -> bool {
        self.album_detail
            .dynamic
            .map(|dynamic| dynamic.liked)
            .unwrap_or_else(|| self.library_albums.iter().any(|album| album.id == id))
    }

    /// 详情页的“In your library”：写操作走 `album_sub`，成功后同步两处状态。
    pub(super) fn toggle_album_favorite(&mut self, cx: &mut Context<Self>) {
        if self.navigation.playlist_kind != CollectionKind::Album
            || !self.auth.auth_state.is_signed_in()
        {
            self.show_preview_toast(t!("album.sign_in_save").to_string(), cx);
            return;
        }
        let Some(id) = self.navigation.playlist_id else {
            return;
        };
        let subscribe = !self.is_album_saved(id);
        let service = self.service.clone();
        self.tasks.album_favorite_task = cx.spawn(async move |view, cx| {
            let result =
                offload_request(async move { service.subscribe_album(id, subscribe).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.navigation.playlist_id != Some(id)
                    || this.navigation.playlist_kind != CollectionKind::Album
                {
                    return;
                }
                match result {
                    Ok(()) => {
                        if subscribe {
                            let album = CatalogAlbum {
                                id,
                                name: if this.album_detail.meta.name.is_empty() {
                                    this.navigation.playlist_name.clone()
                                } else {
                                    this.album_detail.meta.name.clone()
                                },
                                artist: if this.album_detail.meta.artist.is_empty() {
                                    this.album_artist(id, &this.playlist_detail.songs)
                                } else {
                                    this.album_detail.meta.artist.clone()
                                },
                                artist_id: this.album_detail.meta.artist_id,
                                cover_url: if this.album_detail.meta.cover_url.is_empty() {
                                    this.navigation.playlist_cover.clone()
                                } else {
                                    this.album_detail.meta.cover_url.clone()
                                },
                                track_count: this.playlist_detail.song_ids.len() as u64,
                            };
                            if !this.library_albums.iter().any(|item| item.id == id) {
                                this.library_albums.push(album);
                            }
                        } else {
                            this.library_albums.retain(|album| album.id != id);
                        }
                        if let Some(dynamic) = &mut this.album_detail.dynamic {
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

    /// 歌单详情页的收藏切换：写操作走 `subscribe_playlist`，
    /// 成功后同步详情页计数与侧边栏歌单列表。
    pub(super) fn toggle_playlist_favorite(&mut self, cx: &mut Context<Self>) {
        if !self.auth.auth_state.is_signed_in() {
            self.show_preview_toast(t!("playlist.sign_in_save").to_string(), cx);
            return;
        }
        let Some(id) = self.navigation.playlist_id else {
            return;
        };
        let subscribe = !self.playlist_detail.meta.subscribed;
        let revision = self.playlist_detail.revision;
        let service = self.service.clone();
        self.tasks.playlist_favorite_task = cx.spawn(async move |view, cx| {
            let result =
                offload_request(async move { service.subscribe_playlist(id, subscribe).await })
                    .await;
            let _ = view.update(cx, |this, cx| {
                if this.playlist_detail.revision != revision
                    || this.navigation.playlist_id != Some(id)
                    || this.navigation.playlist_kind != CollectionKind::Playlist
                {
                    return;
                }
                match result {
                    Ok(()) => {
                        this.playlist_detail.meta.subscribed = subscribe;
                        if subscribe {
                            this.playlist_detail.meta.subscribed_count =
                                this.playlist_detail.meta.subscribed_count.saturating_add(1);
                        } else {
                            this.playlist_detail.meta.subscribed_count =
                                this.playlist_detail.meta.subscribed_count.saturating_sub(1);
                        }
                        if subscribe {
                            if !this.catalog.playlists.iter().any(|item| item.id == id) {
                                let name = this.navigation.playlist_name.clone();
                                let cover_url = this
                                    .playlist_detail
                                    .meta
                                    .cover_url
                                    .clone()
                                    .unwrap_or_default();
                                let track_count = this.playlist_detail.meta.track_count;
                                let update_time = this.playlist_detail.meta.update_time_ms;
                                this.catalog.playlists.push(CatalogPlaylist {
                                    id,
                                    name,
                                    cover_url,
                                    track_count,
                                    update_time,
                                    is_liked: false,
                                    creator_id: 0,
                                });
                            }
                        } else {
                            let favorite = this.catalog.favorite_playlist_id;
                            this.catalog
                                .playlists
                                .retain(|item| item.id != id || Some(item.id) == favorite);
                        }
                        this.show_preview_toast(
                            if subscribe {
                                t!("playlist.favorite_added")
                            } else {
                                t!("playlist.favorite_removed")
                            },
                            cx,
                        );
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Save playlist failed: {error}");
                        this.show_preview_toast(
                            t!("playlist.favorite_failed", error = &error).to_string(),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        });
    }

    /// 搜索结果里的歌手关注按钮：走 `subscribe_artist`，按 target 独立保存任务。
    pub(super) fn toggle_follow_artist(&mut self, artist_id: u64, cx: &mut Context<Self>) {
        self.toggle_follow(FollowTarget::Artist(artist_id), cx);
    }

    /// 搜索结果里的用户关注按钮：走 `follow_user`，按 target 独立保存任务。
    pub(super) fn toggle_follow_user(&mut self, uid: u64, cx: &mut Context<Self>) {
        self.toggle_follow(FollowTarget::User(uid), cx);
    }

    /// 关注状态机：先置 pending 再发请求；成功后写回对应结果项，
    /// 失败只清 pending，绝不伪造 followed。旧 revision 的响应只清理自身。
    fn toggle_follow(&mut self, target: FollowTarget, cx: &mut Context<Self>) {
        if !self.auth.auth_state.is_signed_in() {
            self.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
            return;
        }
        // 自己不能关注自己；UI 也会隐藏按钮。
        if let FollowTarget::User(uid) = target {
            if self.home.user.as_ref().map(|user| user.uid) == Some(uid) {
                return;
            }
        }
        // 同一 target 的请求还在路上：忽略重复点击。
        if self.search.follow_pending.contains(&target) {
            return;
        }
        // 目标已不在当前结果中（被新搜索替换）时放弃。
        let Some(followed) = self.followed_state(target) else {
            return;
        };
        let desired = !followed;
        self.search.follow_pending.insert(target);
        cx.notify();

        let revision = self.search.revision;
        let service = self.service.clone();
        let task = cx.spawn(async move |view, cx| {
            let result = match target {
                FollowTarget::Artist(id) => {
                    offload_request(async move { service.subscribe_artist(id, desired).await })
                        .await
                }
                FollowTarget::User(uid) => {
                    offload_request(async move { service.follow_user(uid, desired).await }).await
                }
            };
            let _ = view.update(cx, |this, cx| {
                // 艺人的关注结果不能因为搜索结果换代就被丢弃：只要搜索结果或
                // 当前艺人详情仍能找到该 target，就应当写回。
                let target_available = match target {
                    FollowTarget::Artist(id) => {
                        this.search.artists.iter().any(|artist| artist.id == id)
                            || this.artist.meta.id == id
                    }
                    FollowTarget::User(uid) => {
                        // 用户页不依赖搜索 revision：当前页或任一份列表仍能找到 uid 就写回。
                        (this.search.revision == revision
                            && this.search.users.iter().any(|user| user.uid == uid))
                            || this.user.meta.uid == uid
                            || this.user.following.iter().any(|user| user.uid == uid)
                            || this.user.followers.iter().any(|user| user.uid == uid)
                    }
                };
                if !target_available {
                    this.search.follow_pending.remove(&target);
                    cx.notify();
                    return;
                }
                match result {
                    Ok(()) => {
                        this.apply_followed(target, desired);
                        this.show_preview_toast(
                            if desired {
                                t!("search.follow_success").to_string()
                            } else {
                                t!("search.unfollow_success").to_string()
                            },
                            cx,
                        );
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(ServiceError::Api { code: 301, .. }) => {
                        this.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
                    }
                    Err(error) => {
                        eprintln!("Follow target failed: {error}");
                        this.show_preview_toast(t!("search.follow_failed").to_string(), cx);
                    }
                }
                // 只清理 pending；task 句柄保留到下一次同 target 请求或新搜索时替换，
                // 避免在任务自身回调里 drop 自己。
                this.search.follow_pending.remove(&target);
                cx.notify();
            });
        });
        // 先 spawn 再插入；drop 会取消请求，因此必须由 map 持有句柄。
        self.search.follow_tasks.insert(target, task);
    }

    /// 读取当前结果里该 target 的关注状态；已不在结果中返回 None。
    pub(crate) fn followed_state(&self, target: FollowTarget) -> Option<bool> {
        match target {
            FollowTarget::Artist(id) => self
                .search
                .artists
                .iter()
                .find(|artist| artist.id == id)
                .map(|artist| artist.followed)
                .or_else(|| {
                    // 从专辑或直达链接进入时搜索结果里没有该歌手，只能看详情。
                    (self.artist.meta.id == id).then_some(self.artist.meta.followed)
                }),
            FollowTarget::User(uid) => self
                .search
                .users
                .iter()
                .find(|user| user.uid == uid)
                .map(|user| user.followed)
                .or_else(|| {
                    // 用户页可能从搜索、歌单创建者或关注列表进入，搜索结果里不一定有该用户。
                    (self.user.meta.uid == uid).then_some(self.user.meta.followed)
                })
                .or_else(|| {
                    self.user
                        .following
                        .iter()
                        .find(|user| user.uid == uid)
                        .map(|user| user.followed)
                })
                .or_else(|| {
                    self.user
                        .followers
                        .iter()
                        .find(|user| user.uid == uid)
                        .map(|user| user.followed)
                }),
        }
    }

    /// 成功后把新的关注状态写回对应结果项；艺人页与搜索页共享同一份状态。
    fn apply_followed(&mut self, target: FollowTarget, followed: bool) {
        match target {
            FollowTarget::Artist(id) => {
                if let Some(artist) = self
                    .search
                    .artists
                    .iter_mut()
                    .find(|artist| artist.id == id)
                {
                    artist.followed = followed;
                }
                if self.artist.meta.id == id {
                    self.artist.meta.followed = followed;
                }
            }
            FollowTarget::User(uid) => {
                if let Some(user) = self.search.users.iter_mut().find(|user| user.uid == uid) {
                    user.followed = followed;
                }
                if self.user.meta.uid == uid {
                    self.user.meta.followed = followed;
                }
                if let Some(user) = self.user.following.iter_mut().find(|user| user.uid == uid) {
                    user.followed = followed;
                }
                if let Some(user) = self.user.followers.iter_mut().find(|user| user.uid == uid) {
                    user.followed = followed;
                }
            }
        }
    }

    /// 还有未展开的曲目且没有并发请求时才允许推进游标。
    fn playlist_can_advance(&self) -> bool {
        self.navigation.nav == NavPage::Playlist
            && !self.playlist_detail.more_loading
            && !self.playlist_detail.end_notice
            && self.playlist_detail.more_error.is_none()
            && !matches!(self.playlist_detail.detail_state, HomeLoadState::Failed(_))
            && self.playlist_detail.song_cursor < self.playlist_detail.song_ids.len()
    }

    /// 把下一页曲目 ID 补成歌曲详情并追加到列表。
    fn advance_playlist_cursor(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.playlist_can_advance() {
            return false;
        }
        let start = self.playlist_detail.song_cursor;
        let end = (start + PLAYLIST_PAGE_SONGS).min(self.playlist_detail.song_ids.len());
        let ids = self.playlist_detail.song_ids[start..end].to_vec();
        let first_page = start == 0;
        self.playlist_detail.more_loading = true;
        self.playlist_detail.more_error = None;
        self.playlist_detail.last_scroll_load = Some(Instant::now());
        let revision = self.playlist_detail.revision;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.playlist_task = cx.spawn(async move |_, cx| {
            let result = offload_request(async move { service.songs_by_ids(&ids).await }).await;
            let _ = view.update(cx, |this, cx| {
                this.playlist_detail.more_loading = false;
                if this.playlist_detail.revision != revision {
                    return;
                }
                match result {
                    Ok(songs) => {
                        let added = songs.len();
                        // 缺失详情的 ID 也跳过，避免失败时游标停在同一页反复请求。
                        this.playlist_detail.song_cursor = end;
                        this.playlist_detail.songs.extend(songs);
                        let immediate = this.use_button_load() || this.content_near_bottom();
                        this.playlist_detail.visible = visible_after_append(
                            immediate,
                            this.playlist_detail.visible,
                            this.playlist_detail.songs.len(),
                        );
                        this.playlist_detail.end_notice = end_notice_for_result(
                            added,
                            this.playlist_detail.song_cursor < this.playlist_detail.song_ids.len(),
                        );
                        this.playlist_detail.detail_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Playlist songs failed: {error}");
                        let message = error.to_string();
                        if first_page {
                            this.playlist_detail.detail_state = HomeLoadState::Failed(message);
                        } else {
                            this.playlist_detail.more_error = Some(message);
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
            self.settings_ui.load_more_on_scroll,
            self.page_forces_button_load(),
            self.content_near_bottom(),
            self.playlist_detail.more_loading,
            self.playlist_detail
                .last_scroll_load
                .is_some_and(|at| at.elapsed() < LOAD_MORE_THROTTLE),
        ) {
            return;
        }
        if self.playlist_detail.more_error.is_some()
            && self
                .playlist_detail
                .last_scroll_load
                .is_some_and(|at| at.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        self.playlist_detail.more_error = None;
        self.advance_playlist_cursor(cx);
    }

    /// 封面卡播放徽标：返回正在播放或即将开始播放的合集身份。
    ///
    /// 详情请求还没返回时优先返回 pending，让用户点击后立刻看到暂停图标；
    /// 加载阶段也保持暂停，避免从旧状态切到新队列时图标闪回三角。
    pub(super) fn playing_collection(&self, cx: &App) -> Option<(CollectionKind, u64)> {
        if let Some(pending) = self.collection_play_pending {
            return Some(pending);
        }
        let player = self.shared.read(cx).player();
        if player.song_id().is_some()
            && (player.state().is_playing() || matches!(player.state(), PlaybackState::Loading))
        {
            self.playing_collection
        } else {
            None
        }
    }

    pub(super) fn is_collection_playing(&self, kind: CollectionKind, id: u64, cx: &App) -> bool {
        self.playing_collection(cx) == Some((kind, id))
    }

    /// 封面卡播放徽标：载入合集完整曲目，并按详情页的方式从第一首开始播放。
    pub(super) fn play_collection_from_card(
        &mut self,
        collection: CollectionRef,
        cx: &mut Context<Self>,
    ) {
        let (kind, id) = (collection.kind, collection.id);
        let key = (kind, id);
        // 同一合集加载中：忽略重复点击，避免重复请求详情。
        if self.collection_play_pending == Some(key) {
            return;
        }
        // 同一合集已在播放：只切换暂停/恢复，不重载详情、不从头播放。
        // Loading 阶段忽略重复点击；Ended/Idle/Failed 则继续走下面的重新载入，
        // 保证专辑播完后再次点击从第一首开始，而不是续播最后一首。
        let same_collection_action = {
            let player = self.shared.read(cx).player();
            let same = self.playing_collection == Some(key);
            if same && player.song_id().is_some() {
                if player.state().is_playing() || player.state().is_paused() {
                    Some(true)
                } else if matches!(player.state(), PlaybackState::Loading) {
                    Some(false)
                } else {
                    None
                }
            } else {
                None
            }
        };
        match same_collection_action {
            Some(true) => {
                self.toggle_playback(cx);
                return;
            }
            Some(false) => return,
            None => {}
        }

        self.collection_play_request = self.collection_play_request.wrapping_add(1);
        let request = self.collection_play_request;
        // 详情请求期间用户可能从歌曲列表等其他入口开始新播放；
        // 那次播放会递增 generation，本回调必须据此放弃，不能覆盖新队列。
        let generation = self.playback_generation;
        self.collection_play_pending = Some(key);
        // 红心歌单与详情页一致：改用喜欢列表的服务端顺序。
        let favorite_order_uid = if matches!(kind, CollectionKind::Playlist)
            && Some(id) == self.catalog.favorite_playlist_id
        {
            self.home.user.as_ref().map(|user| user.uid)
        } else {
            None
        };
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.collection_play_task = cx.spawn(async move |_, cx| {
            let result: Result<Vec<u64>, ServiceError> = offload_request(async move {
                match kind {
                    CollectionKind::Album => {
                        Ok(service.album_detail(&AlbumRequest::new(id)).await?.song_ids)
                    }
                    CollectionKind::Playlist => match favorite_order_uid {
                        Some(uid) => {
                            service
                                .ordered_liked_song_ids_with_playlist(&UserRequest::new(uid), id)
                                .await
                        }
                        None => Ok(service
                            .playlist_detail(&PlaylistDetailRequest::new(id))
                            .await?
                            .song_ids()
                            .to_vec()),
                    },
                }
            })
            .await;
            let _ = view.update(cx, |this, cx| {
                if this.collection_play_request != request {
                    return;
                }
                if this.playback_generation != generation {
                    // 等待期间已开始新播放：丢弃旧回调，并释放本卡片的加载锁，
                    // 让用户之后仍能再次点击这张卡。
                    if this.collection_play_pending == Some(key) {
                        this.collection_play_pending = None;
                    }
                    cx.notify();
                    return;
                }
                this.collection_play_pending = None;
                match result {
                    Ok(ids) if !ids.is_empty() => {
                        let first_id = ids[0];
                        // `play_ids_from` 会先清空旧合集，返回后再记录新合集。
                        this.play_ids_from(ids, first_id, Vec::new(), cx);
                        this.playing_collection = Some(key);
                    }
                    Ok(_) => {
                        let message = match kind {
                            CollectionKind::Album => t!("album.no_tracks"),
                            CollectionKind::Playlist => t!("playlist.nothing_to_play"),
                        };
                        this.show_preview_toast(message.to_string(), cx);
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Collection playback failed: {error}");
                        this.show_preview_toast(t!("lyrics.playback_failed").to_string(), cx);
                    }
                }
                cx.notify();
            });
        });
    }

    /// 从列表的完整 ID 顺序开始播放；随机开启时保留整张列表，关闭时从点击曲播放到末尾。
    fn play_ids_from(
        &mut self,
        ids: Vec<u64>,
        start_song_id: u64,
        known: Vec<Song>,
        cx: &mut Context<Self>,
    ) {
        let shuffle = self.shared.read(cx).player().shuffle();
        self.play_ids_from_with_shuffle(ids, start_song_id, known, shuffle, cx);
    }

    /// 从列表开始播放的实现：随机开启时队列是全集且起点在队首；
    /// 随机关闭时只取「点击曲 + 其后所有歌曲」。
    /// 点击曲不在列表中时退回只播放它自己。
    fn play_ids_from_with_shuffle(
        &mut self,
        ids: Vec<u64>,
        start_song_id: u64,
        known: Vec<Song>,
        shuffle: bool,
        cx: &mut Context<Self>,
    ) {
        // 任何入口开始新播放都意味着旧封面卡合集已结束。
        self.playing_collection = None;
        let song_ids = if shuffle {
            if ids.contains(&start_song_id) {
                ids
            } else {
                vec![start_song_id]
            }
        } else {
            match ids.iter().position(|&id| id == start_song_id) {
                Some(index) => ids[index..].to_vec(),
                None => vec![start_song_id],
            }
        };
        self.navigation.selected_song_id = Some(start_song_id);
        self.sync_favorite(Some(start_song_id));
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
        let start_source = self.queue_songs.get(&start_song_id).and_then(|song| {
            song.audio_url().map(|url| ResolvedSongUrl {
                url: url.to_string(),
                trial: song.audio_trial(),
            })
        });
        let start_track = self
            .queue_songs
            .get(&start_song_id)
            .and_then(track_info_from_song);
        self.playback_generation = self.playback_generation.wrapping_add(1);
        self.send_command(PlayerControllerCommand::PlayQueueAt {
            song_ids,
            start_song_id,
            start_source,
            start_track,
            shuffle,
        });
        cx.notify();
    }

    /// 把当前曲的喜欢状态同步给桌面歌词与系统托盘；播放条与沉浸页直接派生自同一集合。
    fn sync_favorite(&mut self, song_id: Option<u64>) {
        let liked = favorite_for(song_id, &self.liked.song_ids);
        if reyalpcisum_desktop_lyrics::liked() != liked {
            // 托盘“加入喜欢”在已收藏时置灰；窗口关闭时托盘保留最后一次状态。
            self.host.set_liked(liked);
        }
    }

    pub(crate) fn play_library_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let ids = self.library.songs.iter().map(Song::id).collect();
        let known = self.library.songs.clone();
        self.play_ids_from(ids, song_id, known, cx);
    }

    /// 播放 Discover Hero 曲目；队列顺序与 Hero 列表一致。
    fn play_discover_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let ids = self.discover.hero_songs.iter().map(Song::id).collect();
        let known = self.discover.hero_songs.clone();
        self.play_ids_from(ids, song_id, known, cx);
    }

    pub(crate) fn play_all_discover(&mut self, cx: &mut Context<Self>) {
        if let Some(song_id) = self.discover.hero_songs.first().map(Song::id) {
            self.play_discover_song(song_id, cx);
        }
    }

    pub(crate) fn play_liked_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let ids = if self.liked.song_ids.contains(&song_id) {
            self.liked.song_ids.clone()
        } else {
            self.liked.songs.iter().map(Song::id).collect()
        };
        let known = self.liked.songs.clone();
        self.play_ids_from(ids, song_id, known, cx);
    }

    pub(crate) fn play_playlist_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let ids = self.playlist_detail.song_ids.clone();
        let known = self.playlist_detail.songs.clone();
        self.play_ids_from(ids, song_id, known, cx);
    }

    /// 艺人页点击行：队列为已加载的热门歌曲顺序。
    pub(crate) fn play_artist_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.artist.songs.iter().map(Song::id).collect();
        let known = self.artist.songs.clone();
        self.play_ids_from(ids, song_id, known, cx);
    }

    /// 艺人页「播放」：从第一首开始。
    pub(crate) fn play_all_artist(&mut self, cx: &mut Context<Self>) {
        let Some(first) = self.artist.songs.first().map(Song::id) else {
            return;
        };
        let ids: Vec<u64> = self.artist.songs.iter().map(Song::id).collect();
        let known = self.artist.songs.clone();
        self.play_ids_from(ids, first, known, cx);
    }

    /// 艺人页「随机播放」：队列为已加载歌曲，起点随机。
    pub(crate) fn play_all_artist_shuffled(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.artist.songs.iter().map(Song::id).collect();
        if ids.is_empty() {
            return;
        }
        let elapsed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let start = ids[(elapsed % ids.len() as u128) as usize];
        let known = self.artist.songs.clone();
        self.play_ids_from_with_shuffle(ids, start, known, true, cx);
    }

    /// 专辑/歌单的随机播放：从完整曲目列表取起点，整张列表洗牌入队。
    pub(crate) fn play_playlist_shuffled(&mut self, start_song_id: u64, cx: &mut Context<Self>) {
        let ids = if self.playlist_detail.song_ids.is_empty() {
            self.playlist_detail
                .songs
                .iter()
                .map(Song::id)
                .collect::<Vec<u64>>()
        } else {
            self.playlist_detail.song_ids.clone()
        };
        let known = self.playlist_detail.songs.clone();
        self.play_ids_from_with_shuffle(ids, start_song_id, known, true, cx);
    }

    /// 相似歌曲的播放队列按列表展示顺序，从点击曲一直播到末尾。
    pub(crate) fn play_similar_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let ids = self
            .playlist_detail
            .similar_songs
            .iter()
            .map(Song::id)
            .collect();
        let known = self.playlist_detail.similar_songs.clone();
        self.play_ids_from(ids, song_id, known, cx);
    }

    /// 首页最近歌曲卡片借用「最近播放」完整列表，而不是首页只展示的几首。
    pub(crate) fn play_home_recent_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        if self.library.songs.iter().any(|song| song.id() == song_id) {
            let ids = self.library.songs.iter().map(Song::id).collect();
            let known = self.library.songs.clone();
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
        self.tasks.home_recent_task = cx.spawn(async move |this, cx| {
            let result =
                offload_request(
                    async move { service.recently_played_songs(LIBRARY_SONG_LIMIT).await },
                )
                .await;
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
                    view.home.recent.clone()
                };
                let ids = source.iter().map(Song::id).collect();
                view.play_ids_from(ids, song_id, source, cx);
            });
        });
    }

    pub(crate) fn play_search_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let ids = self.search.songs.iter().map(Song::id).collect();
        let known = self.search.songs.clone();
        let query = self.search.query.clone();
        let offset = self.search.song_cursor as u32;
        let song_count = self.search.song_count;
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
        self.search.queue_task = cx.spawn(async move |this, cx| {
            while (offset as u64) < song_count.min(SEARCH_QUEUE_BACKFILL_MAX as u64) {
                // 每页之间留出间隔，避免瞬间把搜索接口打到限流。
                cx.background_executor()
                    .timer(SEARCH_QUEUE_BACKFILL_INTERVAL)
                    .await;
                // 睡眠期间可能已切新队列，先确认代际再发请求。
                let alive = this.update(cx, |view, _| view.playback_generation == generation);
                if !matches!(alive, Ok(true)) {
                    break;
                }
                let request = SearchRequest::new(query.clone())
                    .with_limit(SEARCH_QUEUE_BACKFILL_PAGE)
                    .with_offset(offset)
                    .with_kind(SearchType::Single);
                let search_service = service.clone();
                let result =
                    offload_request(async move { search_service.search(&request).await }).await;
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
                            if error.is_rate_limited() {
                                // 补页被限流：进入冷却并停掉本次后台补齐。
                                view.note_search_rate_limited();
                                eprintln!("Search queue backfill rate limited: {error}");
                            } else {
                                eprintln!("Search queue backfill failed: {error}");
                            }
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

    /// 点赞成功后的本地歌曲快照：优先用队列详情，其次当前播放快照。
    /// 专辑等缺失字段会在下一次列表刷新时补全。
    fn liked_song_snapshot(&self, song_id: u64, cx: &App) -> Option<Song> {
        if let Some(song) = self.queue_songs.get(&song_id) {
            return Some(song.clone());
        }
        let track = self.shared.read(cx).player().track()?;
        (track.id() == song_id).then(|| {
            Song::new(track.id(), track.title(), track.artist(), track.duration())
                .with_artist_id(track.artist_id())
                .with_meta("", track.art_url().map(str::to_owned), None)
        })
    }

    /// 收藏按钮：真实写入「我喜欢的音乐」，成功后更新列表与播放条状态。
    pub(super) fn toggle_like(&mut self, cx: &mut Context<Self>) {
        let Some(song_id) = self.shared.read(cx).player().song_id() else {
            self.show_preview_toast(t!("immersive.no_song").to_string(), cx);
            return;
        };
        let liked = !self.liked.song_ids.contains(&song_id);
        // 账号切换会推进 epoch，旧账号的点赞回包据此丢弃；列表刷新不影响它。
        let epoch = self.liked.epoch;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.favorite_task = cx.spawn(async move |_, cx| {
            let result = offload_request(async move {
                service
                    .like_song(&LikeRequest::new(song_id).with_liked(liked))
                    .await
            })
            .await;
            let _ = view.update(cx, |this, cx| {
                if this.liked.epoch != epoch {
                    return;
                }
                match result {
                    Ok(()) => {
                        this.liked.mutation_seq = this.liked.mutation_seq.wrapping_add(1);
                        let members_ready =
                            matches!(this.liked.members_state, HomeLoadState::Ready);
                        if liked {
                            // 列表已就绪时本地增量插入（服务端顺序也是最新在前），
                            // 不再为一首歌重拉整份喜欢列表。
                            let snapshot = matches!(this.liked.state, HomeLoadState::Ready)
                                .then(|| this.liked_song_snapshot(song_id, cx))
                                .flatten();
                            let needs_more = this.liked.insert_local(song_id, snapshot);
                            if !members_ready {
                                // 成员快照未就绪：本地只记 ID，重拉一次权威集合。
                                this.load_liked_members(cx);
                            } else if needs_more {
                                // 成员已更新，只作废并重拉收藏页详情。
                                this.reload_liked_details(cx);
                            }
                        } else {
                            this.liked.remove_local(song_id);
                            if !members_ready {
                                this.load_liked_members(cx);
                            } else if this.liked.details_loading {
                                // 飞行中的旧详情可能还包含刚移除的曲目。
                                this.reload_liked_details(cx);
                            }
                        }
                        if this.catalog.favorite_playlist_id.is_some()
                            && this.navigation.nav == NavPage::Playlist
                            && this.navigation.playlist_id == this.catalog.favorite_playlist_id
                        {
                            this.load_playlist(cx);
                        }
                        // 旧歌回包不能覆盖切歌后新歌的收藏状态。
                        if this.shared.read(cx).player().song_id() == Some(song_id) {
                            this.sync_favorite(Some(song_id));
                        }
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
        match self.heartbeat.state {
            HeartbeatState::Pending => return,
            HeartbeatState::On => {
                self.disable_heartbeat(cx);
                return;
            }
            HeartbeatState::Off => {}
        }

        if !self.auth.auth_state.is_signed_in() {
            self.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
            return;
        }
        let Some(uid) = self.home.user.as_ref().map(|user| user.uid) else {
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
        self.heartbeat.revision = self.heartbeat.revision.wrapping_add(1);
        let revision = self.heartbeat.revision;
        self.heartbeat.state = HeartbeatState::Pending;
        self.heartbeat.saved_queue = None;
        self.heartbeat.queue = None;
        cx.notify();

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        let cached_playlist = self.heartbeat.playlist_id;
        self.heartbeat.task = cx.spawn(async move |_, cx| {
            let playlist_id = match cached_playlist {
                Some(id) => Ok(id),
                None => {
                    // 红心歌单通常排在第一页，取大页一次找全。
                    let request = UserPlaylistRequest::new(uid).with_page(1000, 0);
                    let request_service = service.clone();
                    match offload_request(async move {
                        request_service.favorite_playlist_id(&request).await
                    })
                    .await
                    {
                        Ok(Some(id)) => Ok(id),
                        Ok(None) => Err(HeartbeatFailure::NoFavoritePlaylist),
                        Err(error) => Err(HeartbeatFailure::Service(error)),
                    }
                }
            };
            let result =
                match playlist_id {
                    Ok(playlist_id) => offload_request(async move {
                        service.heartbeat_songs(song_id, playlist_id).await
                    })
                    .await
                    .map(|songs| (playlist_id, songs))
                    .map_err(HeartbeatFailure::Service),
                    Err(error) => Err(error),
                };

            let _ = view.update(cx, |this, cx| {
                if this.heartbeat.state != HeartbeatState::Pending
                    || this.heartbeat.revision != revision
                {
                    return;
                }
                let (current_song, current_queue) = {
                    let player = this.shared.read(cx).player();
                    (player.song_id(), player.queue_ids().to_vec())
                };
                // 请求期间切歌或整条换队列：放弃本次结果，不覆盖用户的新选择。
                if current_song != Some(song_id) || current_queue != saved_queue {
                    this.heartbeat.state = HeartbeatState::Off;
                    this.show_preview_toast(t!("player.heartbeat_interrupted").to_string(), cx);
                    cx.notify();
                    return;
                }
                match result {
                    Ok((playlist_id, songs)) => {
                        if songs.is_empty() {
                            this.heartbeat.state = HeartbeatState::Off;
                            this.show_preview_toast(t!("player.heartbeat_empty").to_string(), cx);
                            cx.notify();
                            return;
                        }
                        let queue = build_heartbeat_queue(song_id, songs.iter().map(Song::id));
                        this.heartbeat.playlist_id = Some(playlist_id);
                        this.heartbeat.saved_queue = Some(saved_queue);
                        this.heartbeat.queue = Some(queue.clone());
                        this.heartbeat.state = HeartbeatState::On;
                        // 心动模式用红心歌单整条替换队列，原先的封面卡合集已不成立。
                        this.playing_collection = None;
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
                        this.heartbeat.state = HeartbeatState::Off;
                        this.show_preview_toast(
                            t!("player.heartbeat_no_favorite_playlist").to_string(),
                            cx,
                        );
                    }
                    Err(HeartbeatFailure::Service(ServiceError::AuthRequired(_))) => {
                        this.heartbeat.state = HeartbeatState::Off;
                        this.invalidate_session();
                        this.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
                    }
                    Err(HeartbeatFailure::Service(ServiceError::Api { code: 301, .. })) => {
                        this.heartbeat.state = HeartbeatState::Off;
                        this.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
                    }
                    Err(HeartbeatFailure::Service(error)) => {
                        this.heartbeat.state = HeartbeatState::Off;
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
        let expected = self.heartbeat.queue.take();
        let saved = self.heartbeat.saved_queue.take();
        self.heartbeat.revision = self.heartbeat.revision.wrapping_add(1);
        self.heartbeat.state = HeartbeatState::Off;

        let (current_song, current_queue, was_shuffled) = {
            let player = self.shared.read(cx).player();
            (
                player.song_id(),
                player.queue_ids().to_vec(),
                player.shuffle(),
            )
        };

        if let (Some(expected), Some(saved)) = (expected, saved) {
            if same_song_set(&current_queue, &expected) {
                let shuffle_order = was_shuffled.then(|| saved.clone());
                match current_song {
                    Some(current) if !saved.is_empty() && !saved.contains(&current) => {
                        // 当前歌不在旧队列里：恢复旧队列并从它的队首继续。
                        // 整条队列被替换，封面卡合集不再成立。
                        self.playing_collection = None;
                        self.send_command(PlayerControllerCommand::PlayQueueAt {
                            song_ids: saved,
                            start_song_id: current,
                            start_source: None,
                            start_track: None,
                            shuffle: false,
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
    pub(crate) fn invalidate_session(&mut self) {
        self.auth.reset();
        self.clear_account_data();
        if let Some(store) = &self.auth.profile_store {
            if let Err(error) = store.clear() {
                eprintln!("Clearing session cache failed: {error}");
            }
        }
        if let Err(error) = self.service.clear_cookie() {
            eprintln!("Clearing expired session failed: {error}");
        }
        // service 持有自己的 MusicService；播放地址与歌词请求必须同步失效。
        self.host.sync_session();
    }

    pub(super) fn go_to_view(
        &mut self,
        nav: NavPage,
        playlist: Option<CollectionRef>,
        artist: Option<ArtistRef>,
        cx: &mut Context<Self>,
    ) {
        let (query, filter) = if nav == NavPage::Search && !self.search.query.is_empty() {
            (self.search.query.clone(), self.search.filter)
        } else {
            (String::new(), SearchFilter::All)
        };
        // “See all” 没有指定歌单时，退到侧边栏第一份歌单，避免停在无名空页。
        let playlist = if nav == NavPage::Playlist && playlist.is_none() {
            self.catalog.playlists.first().map(|item| {
                CollectionRef::playlist(item.id, item.name.clone(), item.cover_url.clone())
            })
        } else {
            playlist
        };
        let next = ViewState {
            nav,
            playlist,
            artist,
            user: None,
            query,
            filter,
        };
        self.push_view(next, cx);
    }

    /// 所有页面跳转共用的历史入栈与首屏加载。
    fn push_view(&mut self, next: ViewState, cx: &mut Context<Self>) {
        if next == self.navigation.view_history[self.navigation.history_index] {
            return;
        }

        self.navigation
            .view_history
            .truncate(self.navigation.history_index + 1);
        self.navigation.view_history.push(next);
        if self.navigation.view_history.len() > MAX_VIEW_HISTORY {
            let overflow = self.navigation.view_history.len() - MAX_VIEW_HISTORY;
            self.navigation.view_history.drain(..overflow);
        }
        self.navigation.history_index = self.navigation.view_history.len() - 1;
        let current = self.navigation.view_history[self.navigation.history_index].clone();
        self.apply_view(&current);
        if current.nav == NavPage::Playlist {
            self.load_playlist(cx);
        }
        if current.nav == NavPage::Artist {
            self.load_artist(cx);
        }
        if current.nav == NavPage::User {
            self.load_user(cx);
        }
        if current.nav == NavPage::Discover
            && matches!(self.discover.hero_state, HomeLoadState::Idle)
        {
            self.load_discover(cx);
        }
        if current.nav == NavPage::PlaylistSquare
            && matches!(self.square.state, HomeLoadState::Idle)
        {
            self.load_square(cx);
        }
        if current.nav == NavPage::RecentlyPlayed
            && matches!(self.library.songs_state, HomeLoadState::Idle)
        {
            self.load_library(cx);
        }
        cx.notify();
    }

    /// 进入艺人详情页；头像为空时由详情接口补齐。
    pub(super) fn go_to_artist(&mut self, artist: ArtistRef, cx: &mut Context<Self>) {
        self.go_to_view(NavPage::Artist, None, Some(artist), cx);
    }

    /// 进入普通用户详情页；昵称与头像只用于跳转瞬间占位。
    pub(super) fn go_to_user(&mut self, user: UserRef, cx: &mut Context<Self>) {
        self.push_view(
            ViewState {
                nav: NavPage::User,
                playlist: None,
                artist: None,
                user: Some(user),
                query: String::new(),
                filter: SearchFilter::All,
            },
            cx,
        );
    }

    fn apply_view(&mut self, view: &ViewState) {
        self.navigation.nav = view.nav;
        let collection = view.playlist.clone();
        self.navigation.playlist_id = collection.as_ref().map(|item| item.id);
        self.navigation.playlist_kind = collection
            .as_ref()
            .map_or(CollectionKind::Playlist, |item| item.kind);
        self.navigation.playlist_cover = collection
            .as_ref()
            .map(|item| item.cover_url.clone())
            .unwrap_or_default();
        self.navigation.playlist_name = collection
            .map(|item| item.name)
            .unwrap_or_else(|| t!("nav.recent").to_string());
        // 艺人身份只在艺人页有效；其它页面显式清空，避免返回时残留。
        match view.artist.as_ref() {
            Some(artist) => {
                self.navigation.artist_id = Some(artist.id);
                self.navigation.artist_name = artist.name.clone();
                self.navigation.artist_avatar = artist.avatar_url.clone();
            }
            None => {
                self.navigation.artist_id = None;
                self.navigation.artist_name.clear();
                self.navigation.artist_avatar.clear();
            }
        }
        // 用户身份同理；只有用户页保留 uid 与占位资料。
        match view.user.as_ref() {
            Some(user) => {
                self.navigation.user_id = Some(user.uid);
                self.navigation.user_name = user.nickname.clone();
                self.navigation.user_avatar = user.avatar_url.clone();
            }
            None => {
                self.navigation.user_id = None;
                self.navigation.user_name.clear();
                self.navigation.user_avatar.clear();
            }
        }
        self.search.query = view.query.clone();
        self.search.filter = view.filter;
        self.reset_load_more_notices();
    }

    pub(super) fn step_history(&mut self, delta: isize, cx: &mut Context<Self>) {
        let target = self.navigation.history_index as isize + delta;
        if target < 0 || target >= self.navigation.view_history.len() as isize {
            return;
        }
        self.navigation.history_index = target as usize;
        let view = self.navigation.view_history[self.navigation.history_index].clone();
        self.apply_view(&view);
        if view.nav == NavPage::Playlist {
            self.load_playlist(cx);
        }
        if view.nav == NavPage::Artist {
            self.load_artist(cx);
        }
        if view.nav == NavPage::User {
            self.load_user(cx);
        }
        if view.nav == NavPage::RecentlyPlayed
            && matches!(self.library.songs_state, HomeLoadState::Idle)
        {
            self.load_library(cx);
        }
        cx.notify();
    }

    pub(super) fn history_back_available(&self) -> bool {
        self.navigation.history_index > 0
    }

    pub(super) fn history_forward_available(&self) -> bool {
        self.navigation.history_index + 1 < self.navigation.view_history.len()
    }

    pub(super) fn open_create_playlist(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.auth.auth_state.is_signed_in() {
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
        if !self.auth.auth_state.is_signed_in() {
            self.create_playlist_open = false;
            self.show_preview_toast(t!("playlist.sign_in_create").to_string(), cx);
            self.open_sign_in(cx);
            return;
        }
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.create_playlist_open = false;
        self.tasks.playlists_task = cx.spawn(async move |_, cx| {
            let request_name = name.clone();
            let result =
                offload_request(async move { service.create_playlist(&request_name).await }).await;
            let _ = view.update(cx, |this, cx| {
                match result {
                    Ok(id) => {
                        if !this.catalog.playlists.iter().any(|item| item.id == id) {
                            let creator_id = this.home.user.as_ref().map(|u| u.uid).unwrap_or(0);
                            this.catalog.playlists.push(CatalogPlaylist {
                                id,
                                name: name.clone(),
                                cover_url: String::new(),
                                track_count: 0,
                                update_time: 0,
                                is_liked: false,
                                creator_id,
                            });
                        }
                        this.catalog.state = HomeLoadState::Ready;
                        this.go_to_view(
                            NavPage::Playlist,
                            Some(CollectionRef::playlist(id, name.clone(), String::new())),
                            None,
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

    /// 当前账号拥有、且不是「我喜欢的音乐」时才允许编辑/删除。
    fn is_own_playlist(&self, id: u64) -> bool {
        let Some(uid) = self.home.user.as_ref().map(|user| user.uid) else {
            return false;
        };
        if self.catalog.favorite_playlist_id == Some(id) {
            return false;
        }
        let catalog_item = self.catalog.playlists.iter().find(|item| item.id == id);
        if catalog_item.is_some_and(|item| item.is_liked) {
            return false;
        }
        let catalog_own = catalog_item.is_some_and(|item| item.creator_id == uid);
        let detail_own = self.navigation.playlist_id == Some(id)
            && self.navigation.playlist_kind == CollectionKind::Playlist
            && self
                .playlist_detail
                .meta
                .creator
                .as_ref()
                .is_some_and(|creator| creator.id() == uid);
        catalog_own || detail_own
    }

    /// 从详情页打开编辑弹窗：此时 meta 已就绪，直接用内存值预填。
    pub(super) fn open_edit_current_playlist(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.navigation.playlist_id else {
            return;
        };
        if self.navigation.playlist_kind != CollectionKind::Playlist
            || !matches!(self.playlist_detail.detail_state, HomeLoadState::Ready)
            || !self.is_own_playlist(id)
        {
            return;
        }
        let name = self.navigation.playlist_name.clone();
        let description = self.playlist_detail.meta.description.clone();
        let tags = self.playlist_detail.meta.tags.join(";");
        self.open_playlist_edit_dialog(id, name, description, tags, window, cx);
    }

    /// 侧栏右键编辑：当前详情已就绪时直接用内存值，否则先请求服务端详情，
    /// 避免用空简介/空标签覆盖已有数据。
    pub(super) fn open_edit_playlist_from_sidebar(
        &mut self,
        id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.playlist_edit_loading || !self.is_own_playlist(id) {
            return;
        }
        if self.navigation.nav == NavPage::Playlist
            && self.navigation.playlist_kind == CollectionKind::Playlist
            && self.navigation.playlist_id == Some(id)
            && matches!(self.playlist_detail.detail_state, HomeLoadState::Ready)
        {
            self.open_edit_current_playlist(window, cx);
            return;
        }

        self.playlist_edit_loading = true;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.playlist_edit_task = cx.spawn_in(window, async move |_, cx| {
            let result = offload_request(async move {
                service
                    .playlist_detail(&PlaylistDetailRequest::new(id))
                    .await
            })
            .await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.playlist_edit_loading = false;
                    match result {
                        Ok(playlist) => {
                            let name = playlist.name().to_string();
                            let meta = playlist.meta();
                            this.open_playlist_edit_dialog(
                                id,
                                name,
                                meta.description.clone(),
                                meta.tags.join(";"),
                                window,
                                cx,
                            );
                        }
                        Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                        Err(error) => {
                            eprintln!("Loading playlist for edit failed: {error}");
                            this.show_preview_toast(
                                t!("playlist.edit_load_failed", error = error).to_string(),
                                cx,
                            );
                        }
                    }
                    cx.notify();
                });
            });
        });
        cx.notify();
    }

    fn open_playlist_edit_dialog(
        &mut self,
        id: u64,
        name: String,
        description: String,
        tags: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.playlist_edit_name
            .update(cx, |state, cx| state.set_value(name, window, cx));
        self.playlist_edit_description
            .update(cx, |state, cx| state.set_value(description, window, cx));
        self.playlist_edit_tags
            .update(cx, |state, cx| state.set_value(tags, window, cx));
        self.playlist_edit_name
            .update(cx, |state, cx| state.focus(window, cx));
        self.playlist_edit = Some(PlaylistEditDialog { id, saving: None });
        cx.notify();
    }

    fn close_playlist_edit_dialog(&mut self, cx: &mut Context<Self>) {
        if self
            .playlist_edit
            .as_ref()
            .is_some_and(|dialog| dialog.saving.is_some())
        {
            return;
        }
        self.playlist_edit = None;
        self.playlist_edit_task = Task::ready(());
        cx.notify();
    }

    /// 保存单个字段。一个请求只改一个字段，失败不会影响其他字段。
    fn submit_playlist_field(&mut self, field: PlaylistEditField, cx: &mut Context<Self>) {
        let Some(dialog) = self.playlist_edit.as_ref() else {
            return;
        };
        if dialog.saving.is_some() {
            return;
        }
        let id = dialog.id;
        let value = match field {
            PlaylistEditField::Name => {
                let name = self.playlist_edit_name.read(cx).value().trim().to_string();
                if name.is_empty() {
                    return;
                }
                name
            }
            PlaylistEditField::Description => {
                self.playlist_edit_description.read(cx).value().to_string()
            }
            PlaylistEditField::Tags => {
                normalize_playlist_tags(self.playlist_edit_tags.read(cx).value().as_ref())
            }
        };
        if let Some(dialog) = self.playlist_edit.as_mut() {
            dialog.saving = Some(field);
        }
        cx.notify();

        let request_value = value.clone();
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.playlist_edit_task = cx.spawn(async move |_, cx| {
            let result = offload_request(async move {
                match field {
                    PlaylistEditField::Name => {
                        service.update_playlist_name(id, &request_value).await
                    }
                    PlaylistEditField::Description => {
                        service
                            .update_playlist_description(id, &request_value)
                            .await
                    }
                    PlaylistEditField::Tags => {
                        service.update_playlist_tags(id, &request_value).await
                    }
                }
            })
            .await;
            let _ = view.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.apply_playlist_field_saved(field, id, &value);
                        if let Some(dialog) = this.playlist_edit.as_mut() {
                            dialog.saving = None;
                        }
                        this.show_preview_toast(t!("playlist.updated").to_string(), cx);
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        if let Some(dialog) = this.playlist_edit.as_mut() {
                            dialog.saving = None;
                        }
                        eprintln!("Updating playlist field failed: {error}");
                        this.show_preview_toast(
                            t!("playlist.update_failed", error = error).to_string(),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        });
    }

    /// 单字段保存成功后只同步该字段，不覆盖用户尚未保存的其他编辑。
    fn apply_playlist_field_saved(&mut self, field: PlaylistEditField, id: u64, value: &str) {
        match field {
            PlaylistEditField::Name => {
                if let Some(item) = self.catalog.playlists.iter_mut().find(|item| item.id == id) {
                    item.name = value.to_string();
                }
                // 历史栈里的标题也要更新，回退时不会先闪一下旧名字。
                for view in &mut self.navigation.view_history {
                    if let Some(playlist) = view.playlist.as_mut() {
                        if playlist.id == id && playlist.kind == CollectionKind::Playlist {
                            playlist.name = value.to_string();
                        }
                    }
                }
                if self.navigation.playlist_kind == CollectionKind::Playlist
                    && self.navigation.playlist_id == Some(id)
                {
                    self.navigation.playlist_name = value.to_string();
                }
            }
            PlaylistEditField::Description => {
                if self.navigation.playlist_kind == CollectionKind::Playlist
                    && self.navigation.playlist_id == Some(id)
                {
                    self.playlist_detail.meta.description = value.to_string();
                }
            }
            PlaylistEditField::Tags => {
                if self.navigation.playlist_kind == CollectionKind::Playlist
                    && self.navigation.playlist_id == Some(id)
                {
                    self.playlist_detail.meta.tags = playlist_tag_list(value);
                }
            }
        }
    }

    pub(super) fn open_delete_current_playlist(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.navigation.playlist_id else {
            return;
        };
        if self.navigation.playlist_kind != CollectionKind::Playlist || !self.is_own_playlist(id) {
            return;
        }
        let name = self.navigation.playlist_name.clone();
        self.open_delete_playlist_confirm(id, name, cx);
    }

    pub(super) fn open_delete_playlist_confirm(
        &mut self,
        id: u64,
        name: String,
        cx: &mut Context<Self>,
    ) {
        if !self.is_own_playlist(id) {
            return;
        }
        self.playlist_delete = Some(PlaylistDeleteDialog {
            id,
            name,
            deleting: false,
        });
        cx.notify();
    }

    fn close_playlist_delete_dialog(&mut self, cx: &mut Context<Self>) {
        if self
            .playlist_delete
            .as_ref()
            .is_some_and(|dialog| dialog.deleting)
        {
            return;
        }
        self.playlist_delete = None;
        cx.notify();
    }

    fn submit_playlist_delete(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.playlist_delete.as_ref() else {
            return;
        };
        if dialog.deleting {
            return;
        }
        let id = dialog.id;
        let name = dialog.name.clone();
        if let Some(dialog) = self.playlist_delete.as_mut() {
            dialog.deleting = true;
        }
        cx.notify();

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.playlist_delete_task = cx.spawn(async move |_, cx| {
            let result = offload_request(async move { service.delete_playlist(id).await }).await;
            let _ = view.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.catalog.playlists.retain(|item| item.id != id);
                        let is_current = this.navigation.nav == NavPage::Playlist
                            && this.navigation.playlist_kind == CollectionKind::Playlist
                            && this.navigation.playlist_id == Some(id);
                        this.playlist_delete = None;
                        if is_current {
                            // revision 递增让仍在飞行的详情请求失效，同时清空曲目与 meta。
                            this.playlist_detail.reset();
                        }
                        // 无论删除的是否当前歌单，都从历史栈移除该歌单的所有条目，
                        // 避免回退或前进重新打开已删除的详情页。
                        let current_is_home = this.remove_playlist_from_history(id);
                        if is_current {
                            this.go_to_view(NavPage::Home, None, None, cx);
                            // 历史里当前项已经是首页时 go_to_view 会提前返回，
                            // 需要手动应用一次，避免导航状态仍停在已删除歌单。
                            if current_is_home {
                                let current = this.navigation.view_history
                                    [this.navigation.history_index]
                                    .clone();
                                this.apply_view(&current);
                            }
                        }
                        this.show_preview_toast(
                            t!("playlist.deleted", name = name).to_string(),
                            cx,
                        );
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        if let Some(dialog) = this.playlist_delete.as_mut() {
                            dialog.deleting = false;
                        }
                        eprintln!("Deleting playlist failed: {error}");
                        this.show_preview_toast(
                            t!("playlist.delete_failed", error = error).to_string(),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        });
    }

    /// 从历史栈移除某个歌单的所有记录，尽量保持当前页面不变。
    /// 返回过滤后当前条目是否为首页。
    fn remove_playlist_from_history(&mut self, id: u64) -> bool {
        let (history, index) = filter_playlist_history(
            &self.navigation.view_history,
            self.navigation.history_index,
            id,
        );
        self.navigation.view_history = history;
        self.navigation.history_index = index;
        self.navigation.view_history[index].nav == NavPage::Home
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

    fn render_playlist_edit_dialog(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.playlist_edit.is_none() {
            return div().into_any_element();
        }
        let close_hover_t = transition(
            "playlist-edit-close-icon-hover",
            if crate::motion::hovered_page("playlist-edit-close-icon") {
                1.0_f32
            } else {
                0.0
            },
            crate::motion::motion(180),
            window,
            cx,
        );
        let close_bg = metrics::mix(
            metrics::alpha(0x00000000),
            metrics::hover_black(),
            close_hover_t,
        );
        let close_fg = metrics::mix(metrics::secondary(), metrics::text(), close_hover_t);
        let close = div()
            .id("playlist-edit-close-icon")
            .cursor_pointer()
            .w(px(28.0))
            .h(px(28.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::radius_sm())
            .bg(close_bg)
            .active(|style| style.opacity(0.9))
            .on_hover(move |hovered, window, cx| {
                crate::motion::set_hovered(cx, "playlist-edit-close-icon", *hovered);
                window.refresh();
            })
            .on_click(cx.listener(|this, _, _, cx| this.close_playlist_edit_dialog(cx)))
            .child(
                Icon::new(IconName::X)
                    .w(px(16.0))
                    .h(px(16.0))
                    .text_color(close_fg),
            );

        let name_save = self.playlist_field_save_button(
            window,
            cx,
            PlaylistEditField::Name,
            "playlist-edit-name-save",
        );
        let description_save = self.playlist_field_save_button(
            window,
            cx,
            PlaylistEditField::Description,
            "playlist-edit-description-save",
        );
        let tags_save = self.playlist_field_save_button(
            window,
            cx,
            PlaylistEditField::Tags,
            "playlist-edit-tags-save",
        );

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
                    .w(px(PLAYLIST_EDIT_DIALOG_WIDTH))
                    .max_w(px(PLAYLIST_EDIT_DIALOG_WIDTH))
                    .items_start()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(metrics::text_px(17.0))
                                    .font_weight(FontWeight(650.0))
                                    .text_color(metrics::text())
                                    .child(t!("playlist.edit_title")),
                            )
                            .child(close),
                    )
                    .child(
                        div()
                            .w_full()
                            .v_flex()
                            .gap(px(6.0))
                            .child(playlist_field_label(t!("playlist.name_placeholder")))
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        Input::new(&self.playlist_edit_name)
                                            .flex_1()
                                            .text_size(metrics::text_px(13.0)),
                                    )
                                    .child(name_save),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .v_flex()
                            .gap(px(6.0))
                            .child(playlist_field_label(t!("playlist.description_placeholder")))
                            .child(
                                Textarea::new(&self.playlist_edit_description)
                                    .w_full()
                                    .h(px(PLAYLIST_EDIT_DESCRIPTION_HEIGHT))
                                    .text_size(metrics::text_px(13.0)),
                            )
                            .child(div().w_full().flex().justify_end().child(description_save)),
                    )
                    .child(
                        div()
                            .w_full()
                            .v_flex()
                            .gap(px(6.0))
                            .child(playlist_field_label(t!("playlist.tags_placeholder")))
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        Input::new(&self.playlist_edit_tags)
                                            .flex_1()
                                            .text_size(metrics::text_px(13.0)),
                                    )
                                    .child(tags_save),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_size(metrics::text_px(10.0))
                                    .line_height(metrics::line_px(10.0))
                                    .text_color(metrics::secondary())
                                    .child(t!("playlist.tags_hint")),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// 每个字段一个独立保存按钮；一次只允许一个保存请求在飞行中。
    fn playlist_field_save_button(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        field: PlaylistEditField,
        id: &'static str,
    ) -> impl IntoElement {
        let busy = self
            .playlist_edit
            .as_ref()
            .is_some_and(|dialog| dialog.saving.is_some());
        let label = if busy {
            t!("playlist.saving").to_string()
        } else {
            t!("playlist.save").to_string()
        };
        component::detail_button(cx, window, id, &label, false)
            .h(px(34.0))
            .px(px(14.0))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.submit_playlist_field(field, cx);
            }))
    }

    fn render_playlist_delete_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(dialog) = self.playlist_delete.as_ref() else {
            return div().into_any_element();
        };
        let deleting = dialog.deleting;
        let name = dialog.name.clone();
        let cancel = dialog::dialog_button(
            cx,
            "playlist-delete-cancel",
            t!("common.cancel"),
            dialog::DialogAction::Cancel,
        )
        .on_click(cx.listener(|this, _, _, cx| this.close_playlist_delete_dialog(cx)));
        let confirm_label = if deleting {
            t!("playlist.deleting")
        } else {
            t!("playlist.delete")
        };
        let confirm = dialog::dialog_button(
            cx,
            "playlist-delete-confirm",
            confirm_label,
            dialog::DialogAction::Destructive,
        )
        .on_click(cx.listener(|this, _, _, cx| this.submit_playlist_delete(cx)));
        dialog::confirm_dialog(
            t!("playlist.delete_title"),
            t!("playlist.delete_confirm", name = name),
            cancel,
            confirm,
            1.0,
        )
    }

    /// 歌单/专辑简介与艺人资料的全文阅读弹窗。
    fn render_description_dialog(
        &self,
        layout: &metrics::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let small = layout.small;

        let surface = match self.description_dialog {
            DescriptionDialog::Album => {
                let title = self.album_detail.meta.name.clone();
                let description = self.album_detail.meta.description.clone();
                dialog::dialog_surface(1.0)
                    .w(px(460.0))
                    .max_w(px(460.0))
                    .child(description_title(title))
                    .child(
                        div()
                            .w_full()
                            .child(self.description_scroll_block(description)),
                    )
            }
            DescriptionDialog::Playlist => {
                let title = self.navigation.playlist_name.clone();
                let description = self.playlist_detail.meta.description.clone();
                dialog::dialog_surface(1.0)
                    .w(px(460.0))
                    .max_w(px(460.0))
                    .child(description_title(title))
                    .child(
                        div()
                            .w_full()
                            .child(self.description_scroll_block(description)),
                    )
            }
            DescriptionDialog::Artist => {
                let meta = &self.artist.meta;
                let title = if meta.name.is_empty() {
                    self.navigation.artist_name.clone()
                } else {
                    meta.name.clone()
                };
                let description = if !meta.description.is_empty() {
                    meta.description.clone()
                } else if !meta.brief_desc.is_empty() {
                    meta.brief_desc.clone()
                } else {
                    t!("artist.no_bio").to_string()
                };

                // 只渲染接口真实提供的行；不补国籍、职业、公司等虚构字段。
                let followed = self
                    .followed_state(FollowTarget::Artist(meta.id))
                    .unwrap_or(meta.followed);
                let mut rows: Vec<(String, String)> = Vec::new();
                if !meta.translated_name.is_empty() {
                    rows.push((
                        t!("artist.translated_name").to_string(),
                        meta.translated_name.clone(),
                    ));
                }
                if !meta.alias.is_empty() {
                    rows.push((t!("artist.alias").to_string(), meta.alias.join(" / ")));
                }
                if meta.music_count > 0 {
                    rows.push((
                        t!("artist.songs_label").to_string(),
                        format::format_count(meta.music_count),
                    ));
                }
                if meta.album_count > 0 {
                    rows.push((
                        t!("artist.albums_label").to_string(),
                        format::format_count(meta.album_count),
                    ));
                }
                if meta.mv_count > 0 {
                    rows.push((
                        t!("artist.mvs_label").to_string(),
                        format::format_count(meta.mv_count),
                    ));
                }
                rows.push((
                    t!("artist.follow_status").to_string(),
                    if followed {
                        t!("artist.followed").to_string()
                    } else {
                        t!("artist.not_followed").to_string()
                    },
                ));

                let info = div()
                    .v_flex()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_size(metrics::text_px(10.0))
                            .font_weight(FontWeight(650.0))
                            .text_color(metrics::text())
                            .child(t!("artist.basic_info").to_string()),
                    )
                    .children(rows.into_iter().map(|(label, value)| {
                        div()
                            .v_flex()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(metrics::text_px(9.0))
                                    .text_color(metrics::muted())
                                    .child(label),
                            )
                            .child(
                                div()
                                    .line_clamp(3)
                                    .text_ellipsis()
                                    .text_size(metrics::text_px(11.0))
                                    .line_height(metrics::line_px(17.0))
                                    .text_color(metrics::text())
                                    .child(value),
                            )
                    }));

                let body = if small {
                    div()
                        .w_full()
                        .v_flex()
                        .gap(px(20.0))
                        .child(self.description_scroll_block(description))
                        .child(info)
                        .into_any_element()
                } else {
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap(px(24.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(self.description_scroll_block(description)),
                        )
                        .child(div().w(px(180.0)).flex_shrink_0().child(info))
                        .into_any_element()
                };

                dialog::dialog_surface(1.0)
                    .w(px(640.0))
                    .max_w(px(640.0))
                    .child(description_title(title))
                    .child(body)
            }
            DescriptionDialog::Mv => {
                let (title, description) = self
                    .mv_player
                    .read(cx)
                    .description()
                    .unwrap_or_else(|| (t!("mv.title").to_string(), String::new()));
                dialog::dialog_surface(1.0)
                    .w(px(640.0))
                    .max_w(px(640.0))
                    .child(description_title(title))
                    .child(
                        div()
                            .w_full()
                            .child(self.description_scroll_block(description)),
                    )
            }
            DescriptionDialog::User => {
                let meta = &self.user.meta;
                let title = if meta.nickname.is_empty() {
                    self.navigation.user_name.clone()
                } else {
                    meta.nickname.clone()
                };
                let description = if !meta.signature.is_empty() {
                    meta.signature.clone()
                } else {
                    t!("user.no_bio").to_string()
                };

                // 只渲染接口真实提供的字段；不补国籍、职业、唱片公司等虚构资料。
                let is_self = self.home.user.as_ref().map(|user| user.uid) == Some(meta.uid);
                let followed = self
                    .followed_state(FollowTarget::User(meta.uid))
                    .unwrap_or(meta.followed);
                let mut rows: Vec<(String, String)> = Vec::new();
                rows.push((t!("user.uid").to_string(), meta.uid.to_string()));
                if meta.playlist_count > 0 {
                    rows.push((
                        t!("user.playlists_label").to_string(),
                        format::format_count(meta.playlist_count),
                    ));
                }
                if meta.follows > 0 {
                    rows.push((
                        t!("user.following_label").to_string(),
                        format::format_count(meta.follows),
                    ));
                }
                if meta.followeds > 0 {
                    rows.push((
                        t!("user.followers_label").to_string(),
                        format::format_count(meta.followeds),
                    ));
                }
                if meta.level > 0 {
                    rows.push((
                        t!("user.level").to_string(),
                        format::format_count(meta.level),
                    ));
                }
                rows.push((
                    t!("user.follow_status").to_string(),
                    if is_self {
                        t!("user.self").to_string()
                    } else if followed {
                        t!("user.followed").to_string()
                    } else {
                        t!("user.not_followed").to_string()
                    },
                ));

                let info = div()
                    .v_flex()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_size(metrics::text_px(10.0))
                            .font_weight(FontWeight(650.0))
                            .text_color(metrics::text())
                            .child(t!("user.basic_info").to_string()),
                    )
                    .children(rows.into_iter().map(|(label, value)| {
                        div()
                            .v_flex()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(metrics::text_px(9.0))
                                    .text_color(metrics::muted())
                                    .child(label),
                            )
                            .child(
                                div()
                                    .line_clamp(3)
                                    .text_ellipsis()
                                    .text_size(metrics::text_px(11.0))
                                    .line_height(metrics::line_px(17.0))
                                    .text_color(metrics::text())
                                    .child(value),
                            )
                    }));

                let body = if small {
                    div()
                        .w_full()
                        .v_flex()
                        .gap(px(20.0))
                        .child(self.description_scroll_block(description))
                        .child(info)
                        .into_any_element()
                } else {
                    h_flex()
                        .w_full()
                        .items_start()
                        .gap(px(24.0))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(self.description_scroll_block(description)),
                        )
                        .child(div().w(px(180.0)).flex_shrink_0().child(info))
                        .into_any_element()
                };

                dialog::dialog_surface(1.0)
                    .w(px(640.0))
                    .max_w(px(640.0))
                    .child(description_title(title))
                    .child(body)
            }
            DescriptionDialog::Closed => return div().into_any_element(),
        };

        // 关闭入口固定在右上角，弹窗底部不再保留动作按钮。
        let surface = surface.relative().child(
            div()
                .absolute()
                .top(px(14.0))
                .right(px(14.0))
                .child(description_close_button(cx, window)),
        );

        overlay_surface(surface)
    }

    /// 简介正文：单列滚动区，专辑/歌单/艺人弹窗共用。
    fn description_scroll_block(&self, description: String) -> AnyElement {
        let scroll = self.scroll.description_scroll.clone();
        div()
            .relative()
            .w_full()
            .min_w_0()
            .max_h(px(360.0))
            .child(
                div()
                    .id("description-scroll")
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
                            .child(description),
                    ),
            )
            .child(
                div().absolute().inset_0().child(
                    Scrollbar::new(&self.scroll.description_scroll)
                        .id("description-scrollbar")
                        .axis(ScrollbarAxis::Vertical)
                        .viewport_from_layout(),
                ),
            )
            .into_any_element()
    }

    /// 打开简介/艺人资料弹窗；来源由当前页面决定。
    pub(super) fn open_description(&mut self, cx: &mut Context<Self>) {
        self.description_dialog = match self.navigation.nav {
            NavPage::Artist => DescriptionDialog::Artist,
            NavPage::User => DescriptionDialog::User,
            _ if self.navigation.playlist_kind == CollectionKind::Album => DescriptionDialog::Album,
            _ => DescriptionDialog::Playlist,
        };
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
                    this.auth.logout_confirm_open = false;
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
        self.auth.user_menu_open = false;
        self.auth.logout_confirm_open = true;
        cx.notify();
    }

    /// 新版本弹窗：复用确认对话框的排版与淡入淡出。
    fn render_update_dialog(&self, progress: f32, cx: &mut Context<Self>) -> AnyElement {
        let Some(notice) = self.update_dialog.clone() else {
            return div().into_any_element();
        };
        let later = dialog::dialog_button(
            cx,
            "update-remind-later",
            t!("settings.remind_later"),
            dialog::DialogAction::Cancel,
        )
        .on_click(cx.listener(|this, _, _, cx| this.dismiss_update_dialog(cx)));
        let url = notice.url.clone();
        let view_update = dialog::dialog_button(
            cx,
            "update-view-release",
            t!("settings.view_update"),
            dialog::DialogAction::Primary,
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.open_url(&url);
            this.dismiss_update_dialog(cx);
        }));
        let latest = format!("v{}", notice.version);
        dialog::confirm_dialog(
            t!("settings.update_dialog_title"),
            t!("settings.update_dialog_message", version = latest),
            later,
            view_update,
            progress,
        )
    }

    /// 关闭弹窗但保留 `update_dialog`，让淡出期间仍能读到版本号。
    fn dismiss_update_dialog(&mut self, cx: &mut Context<Self>) {
        self.update_dialog_open = false;
        cx.notify();
    }

    /// 设置页“检查更新”：只向 service 发命令，不在 UI 进程发网络请求。
    pub(super) fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if self.settings_ui.update_checking {
            return;
        }
        if !self.host.check_updates() {
            self.show_preview_toast(t!("settings.update_failed").to_string(), cx);
            return;
        }
        self.settings_ui.update_checking = true;
        cx.notify();
    }

    /// service 回传的检查结果；手动结果必须给用户反馈，自动结果保持静默。
    pub(super) fn apply_update_status(
        &mut self,
        manual: bool,
        status: UpdateStatus,
        cx: &mut Context<Self>,
    ) {
        match status {
            UpdateStatus::Available { latest, url, .. } => {
                let notice = UpdateNotice {
                    version: latest,
                    url,
                };
                self.settings_ui.update_latest = Some(notice.clone());
                if manual {
                    self.settings_ui.update_checking = false;
                    self.update_dialog = Some(notice);
                    self.update_dialog_open = true;
                    self.update_auto_prompted = true;
                } else if !self.update_auto_prompted {
                    // 同一次 UI 连接内自动提示只出现一次；设置页入口继续保留。
                    self.update_auto_prompted = true;
                    self.update_dialog = Some(notice);
                    self.update_dialog_open = true;
                }
            }
            UpdateStatus::UpToDate { .. } => {
                if manual {
                    self.settings_ui.update_checking = false;
                    self.settings_ui.update_latest = None;
                    self.update_dialog_open = false;
                    self.show_preview_toast(t!("settings.up_to_date").to_string(), cx);
                }
            }
            UpdateStatus::NoRelease { .. } => {
                if manual {
                    self.settings_ui.update_checking = false;
                    self.show_preview_toast(t!("settings.no_release").to_string(), cx);
                }
            }
            UpdateStatus::Failed { message, .. } => {
                if manual {
                    self.settings_ui.update_checking = false;
                    // 网络错误可能带很长的 URL；toast 只保留一小段原因。
                    let detail: String = message.chars().take(80).collect();
                    let truncated = detail.chars().count() < message.chars().count();
                    let text = if detail.is_empty() {
                        t!("settings.update_failed").to_string()
                    } else if truncated {
                        format!("{}: {detail}…", t!("settings.update_failed"))
                    } else {
                        format!("{}: {detail}", t!("settings.update_failed"))
                    };
                    self.show_preview_toast(text, cx);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn toggle_user_menu(&mut self, cx: &mut Context<Self>) {
        self.auth.user_menu_open = !self.auth.user_menu_open;
        cx.notify();
    }

    pub(super) fn close_user_menu(&mut self, cx: &mut Context<Self>) {
        if self.auth.user_menu_open {
            self.auth.user_menu_open = false;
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
        match self.settings_ui.close_preference {
            CloseAction::Ask => self.host.open_close_dialog(cx),
            CloseAction::Quit => self.host.quit(cx),
            CloseAction::Minimize => self.host.close_main_window(cx),
        }
    }

    pub(super) fn open_sign_in(&mut self, cx: &mut Context<Self>) {
        self.close_user_menu(cx);
        if self.navigation.nav != NavPage::Login {
            self.go_to_view(NavPage::Login, None, None, cx);
        }
        if self.auth.login_tab == LoginTab::Qr {
            self.start_qr_login(cx);
        }
    }

    pub(super) fn show_preview_toast(
        &mut self,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.toast.message = Some(message.into());
        self.toast.visible = true;
        self.toast.task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |view, cx| {
                view.toast.visible = false;
                cx.notify();
            });
            // 等淡出动画结束后再移除文本。
            cx.background_executor()
                .timer(Duration::from_millis(220))
                .await;
            let _ = this.update(cx, |view, cx| {
                view.toast.message = None;
                cx.notify();
            });
        });
        cx.notify();
    }

    pub(super) fn show_no_track_hint(&mut self, cx: &mut Context<Self>) {
        self.show_preview_toast(t!("player.select_song_first").to_string(), cx);
    }

    /// 共享快照已由播放任务写入；这里同步当前主窗口自己的选择状态与收藏状态。
    /// 返回本地状态是否变化；调用方还需在 SharedState 变化时重绘根视图，
    /// 因为播放条/沉浸页在 render 中直接读取共享快照。
    pub(super) fn apply_playback_event(
        &mut self,
        event: &PlayerControllerEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut changed = false;
        if let PlayerControllerEvent::CurrentSongChanged { song_id } = event {
            let song_id = *song_id;
            if let Some(id) = song_id {
                if self.navigation.selected_song_id != Some(id) {
                    self.navigation.selected_song_id = Some(id);
                    changed = true;
                }
            }
            self.sync_favorite(song_id);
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
        let (queue_set, current) = {
            let player = self.shared.read(cx).player();
            (Arc::clone(player.queue_id_set()), player.song_id())
        };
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
    pub(crate) fn ensure_queue_song_details(
        &mut self,
        visible_ids: &[u64],
        cx: &mut Context<Self>,
    ) {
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
        self.tasks.queue_song_task = cx.spawn(async move |this, cx| {
            let request_ids = requested.clone();
            let result =
                offload_request(async move { service.songs_by_ids(&request_ids).await }).await;
            let _ = this.update(cx, |view, cx| {
                view.queue_song_loading = false;
                for id in &requested {
                    view.queue_song_pending.remove(id);
                }
                let queue_set = Arc::clone(view.shared.read(cx).player().queue_id_set());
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

    /// 搜索是否仍在限流冷却中。
    fn search_rate_limited(&self) -> bool {
        self.search
            .rate_limit_until
            .is_some_and(|until| until > Instant::now())
    }

    /// 记录一次限流：连续命中次数递增，并按次数拉长冷却时长。
    fn note_search_rate_limited(&mut self) {
        self.search.rate_limit_strikes = self.search.rate_limit_strikes.saturating_add(1);
        let cooldown = search_cooldown(self.search.rate_limit_strikes);
        self.search.rate_limit_until = Some(Instant::now() + cooldown);
    }

    /// 冷却结束或有完整成功响应后清除限流状态。
    fn clear_search_rate_limit(&mut self) {
        self.search.rate_limit_until = None;
        self.search.rate_limit_strikes = 0;
    }

    pub(crate) fn start_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.clear_search_rate_limit();
        let keywords = query.trim().to_string();
        if keywords.is_empty() {
            return;
        }

        self.search.query = keywords.clone();
        self.search.filter = SearchFilter::All;
        self.search.song_cursor = 0;
        self.search.album_cursor = 0;
        self.search.artist_cursor = 0;
        self.search.playlist_cursor = 0;
        self.search.user_cursor = 0;
        self.search.songs.clear();
        self.search.albums.clear();
        self.search.artists.clear();
        self.search.playlists.clear();
        self.search.users.clear();
        self.search.song_count = 0;
        self.search.album_count = 0;
        self.search.artist_count = 0;
        self.search.playlist_count = 0;
        self.search.user_count = 0;
        self.search.song_has_more = false;
        self.search.album_has_more = false;
        self.search.artist_has_more = false;
        self.search.playlist_has_more = false;
        self.search.user_has_more = false;
        self.search.song_more_loading = false;
        self.search.album_more_loading = false;
        self.search.artist_more_loading = false;
        self.search.playlist_more_loading = false;
        self.search.user_more_loading = false;
        self.search.song_end_notice = false;
        self.search.album_end_notice = false;
        self.search.artist_end_notice = false;
        self.search.playlist_end_notice = false;
        self.search.user_end_notice = false;
        self.search.last_scroll_load = None;
        self.search.song_more_task = Task::ready(());
        self.search.album_more_task = Task::ready(());
        self.search.artist_more_task = Task::ready(());
        self.search.playlist_more_task = Task::ready(());
        self.search.user_more_task = Task::ready(());
        // 新搜索开始：旧关注请求不得再回写结果。
        self.search.follow_pending.clear();
        self.search.follow_hovered.clear();
        self.search.follow_tasks.clear();
        self.search.revision += 1;
        let revision = self.search.revision;
        self.search.status = SearchStatus::Loading;
        cx.notify();

        let service = self.service.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let song_request =
            SearchRequest::new(keywords.clone()).with_limit(SEARCH_PAGE_SONGS as u32);
        let album_request = SearchRequest::new(keywords.clone())
            .with_limit(SEARCH_PAGE_ALBUMS as u32)
            .with_kind(SearchType::Album);
        let artist_request = SearchRequest::new(keywords.clone())
            .with_limit(SEARCH_PAGE_ARTISTS as u32)
            .with_kind(SearchType::Artist);
        let playlist_request = SearchRequest::new(keywords.clone())
            .with_limit(SEARCH_PAGE_PLAYLISTS as u32)
            .with_kind(SearchType::Playlist);
        let user_request = SearchRequest::new(keywords)
            .with_limit(SEARCH_PAGE_USERS as u32)
            .with_kind(SearchType::User);
        runtime::handle().spawn(async move {
            let (songs, albums, artists, playlists, users) = tokio::join!(
                service.search(&song_request),
                service.search(&album_request),
                service.search(&artist_request),
                service.search(&playlist_request),
                service.search(&user_request),
            );
            let _ = sender.send((songs, albums, artists, playlists, users));
        });

        self.search.search_task = cx.spawn(async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(_) => {
                    let cancelled =
                        || Err(ServiceError::Request(t!("search.cancelled").to_string()));
                    (
                        cancelled(),
                        cancelled(),
                        cancelled(),
                        cancelled(),
                        cancelled(),
                    )
                }
            };
            let _ = this.update(cx, |view, cx| {
                if view.search.revision != revision {
                    return;
                }
                match result {
                    (Ok(songs), Ok(albums), Ok(artists), Ok(playlists), Ok(users)) => {
                        view.search.song_count = songs.song_count;
                        view.search.album_count = albums.album_count;
                        view.search.artist_count = artists.artist_count;
                        view.search.playlist_count = playlists.playlist_count;
                        view.search.user_count = users.user_count;
                        view.search.song_has_more = songs
                            .has_more
                            .unwrap_or(songs.song_count > songs.songs.len() as u64);
                        view.search.album_has_more = albums
                            .has_more
                            .unwrap_or(albums.album_count > albums.albums.len() as u64);
                        view.search.artist_has_more = artists
                            .has_more
                            .unwrap_or(artists.artist_count > artists.artists.len() as u64);
                        view.search.playlist_has_more = playlists
                            .has_more
                            .unwrap_or(playlists.playlist_count > playlists.playlists.len() as u64);
                        view.search.user_has_more = users
                            .has_more
                            .unwrap_or(users.user_count > users.users.len() as u64);
                        view.search.song_cursor = songs.songs.len();
                        view.search.album_cursor = albums.albums.len();
                        view.search.artist_cursor = artists.artists.len();
                        view.search.playlist_cursor = playlists.playlists.len();
                        view.search.user_cursor = users.users.len();
                        view.search.songs = songs.songs;
                        view.search.albums = albums.albums;
                        view.search.artists = artists.artists;
                        view.search.playlists = playlists.playlists;
                        view.search.users = users.users;
                        view.search.status = SearchStatus::Idle;
                    }
                    (Err(error), _, _, _, _)
                    | (_, Err(error), _, _, _)
                    | (_, _, Err(error), _, _)
                    | (_, _, _, Err(error), _)
                    | (_, _, _, _, Err(error)) => {
                        eprintln!("Search failed: {error}");
                        if error.is_rate_limited() {
                            view.note_search_rate_limited();
                        }
                        view.search.status = SearchStatus::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 多区块页面无法用滚动表达“加载哪一个”，固定使用按钮。
    fn page_forces_button_load(&self) -> bool {
        match self.navigation.nav {
            // 多分类结果（单曲/专辑/歌手/歌单/用户）各自独立分页，滚动无法表达加载哪一个。
            NavPage::Search => matches!(self.search.filter, SearchFilter::All),
            // 这些页面由多个区块/网格组成；若未来加入分页，统一走按钮。
            NavPage::Home | NavPage::Discover => true,
            // 歌单广场由分类 chip 与网格组成，分页统一走按钮。
            NavPage::PlaylistSquare => true,
            // 艺人页有三个可切换区块，滚动时无法确定该加载哪个 tab。
            NavPage::Artist => true,
            // 用户页同样有三个可切换区块。
            NavPage::User => true,
            _ => false,
        }
    }

    pub(crate) fn use_button_load(&self) -> bool {
        !self.settings_ui.load_more_on_scroll || self.page_forces_button_load()
    }

    /// 当前页面真正参与分页的滚动区域。
    /// 页面内容高度不够时，内部虚拟列表/网格也可能先于页面到底。
    fn active_scroll_handles(&self) -> Vec<&ScrollHandle> {
        match self.navigation.nav {
            // 搜索页各分组跟随页面滚动，没有内部滚动区，统一由页面判底。
            NavPage::Search => Vec::new(),
            NavPage::Favorites => vec![self.scroll.liked_song_scroll.base_handle()],
            NavPage::Playlist => vec![self.scroll.playlist_song_scroll.base_handle()],
            NavPage::RecentlyPlayed => {
                vec![self.scroll.library_song_scroll.base_handle()]
            }
            NavPage::Artist => match self.artist.tab {
                ArtistTab::Songs => vec![self.scroll.artist_song_scroll.base_handle()],
                ArtistTab::Albums => vec![self.scroll.artist_album_scroll.base_handle()],
                // MV 网格跟随页面滚动，没有内部滚动区。
                ArtistTab::Mvs => Vec::new(),
            },
            NavPage::User => match self.user.tab {
                UserTab::Playlists => vec![self.scroll.user_playlist_scroll.base_handle()],
                UserTab::Following => vec![self.scroll.user_following_scroll.base_handle()],
                UserTab::Followers => vec![self.scroll.user_followers_scroll.base_handle()],
            },
            _ => Vec::new(),
        }
    }

    /// 页面内容或当前页面的内部列表是否已接近底部。
    ///
    /// 页面自身可滚动时用页面判底；内部列表只有确实可滚动（`max > 0`）
    /// 且接近底部才算数。页面与内部列表都不可滚动时，说明内容不足一屏，
    /// 允许补页，直到出现滚动或没有下一页。
    fn content_near_bottom(&self) -> bool {
        // 阈值、偏移和 max 都是逻辑像素。
        let threshold = LOAD_MORE_THRESHOLD;
        let page_max = self.scroll.content_scroll.max_offset().y.as_f32().max(0.0);
        let page_offset = self.scroll.content_scroll.offset().y.as_f32();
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
        self.library.end_notice = false;
        self.liked.end_notice = false;
        self.playlist_detail.end_notice = false;
        self.search.song_end_notice = false;
        self.search.album_end_notice = false;
        self.search.artist_end_notice = false;
        self.search.playlist_end_notice = false;
        self.search.user_end_notice = false;
    }

    /// 平滑滚动在捕获阶段接管事件后，分页仍需在冒泡 listener 之外触发。
    pub(crate) fn maybe_load_more_on_scroll(&mut self, cx: &mut Context<Self>) {
        if self.use_button_load() {
            return;
        }
        self.maybe_load_search_more(cx);
        self.maybe_load_playlist_more(cx);
        self.maybe_load_liked_more(cx);
        self.maybe_expand_visible_list(cx);
        self.maybe_load_more_artist(cx);
        self.maybe_load_more_user(cx);
    }

    /// 用户页虽然固定用按钮，这里仍按当前 tab 保留滚动补页入口。
    fn maybe_load_more_user(&mut self, cx: &mut Context<Self>) {
        if self.navigation.nav != NavPage::User || !self.content_near_bottom() {
            return;
        }
        match self.user.tab {
            UserTab::Playlists => self.load_more_user_playlists(cx),
            UserTab::Following => self.load_more_user_following(cx),
            UserTab::Followers => self.load_more_user_followers(cx),
        }
    }

    /// 艺人页虽然固定用按钮，这里仍按当前 tab 保留滚动补页入口。
    fn maybe_load_more_artist(&mut self, cx: &mut Context<Self>) {
        if self.navigation.nav != NavPage::Artist || !self.content_near_bottom() {
            return;
        }
        match self.artist.tab {
            ArtistTab::Songs => self.load_more_artist_songs(cx),
            ArtistTab::Albums => self.load_more_artist_albums(cx),
            ArtistTab::Mvs => self.load_more_artist_mvs(cx),
        }
    }

    /// 页面滚到底部时多行展开：列表只构建当前可见的一段，避免进场卡顿。
    fn maybe_expand_visible_list(&mut self, cx: &mut Context<Self>) {
        if !should_auto_load(
            self.settings_ui.load_more_on_scroll,
            self.page_forces_button_load(),
            self.content_near_bottom(),
            false,
            self.library
                .last_list_scroll_load
                .is_some_and(|at| at.elapsed() < LOAD_MORE_THROTTLE),
        ) {
            return;
        }
        self.expand_visible_rows(false, cx);
    }

    /// 渐进列表展开下一页；按钮模式一次展开当前已加载的全部行。
    /// 返回是否真的展开过，避免按钮点击重复通知。
    fn expand_visible_rows(&mut self, to_end: bool, cx: &mut Context<Self>) -> bool {
        let library = self.navigation.nav == NavPage::RecentlyPlayed;
        let liked = self.navigation.nav == NavPage::Favorites;
        let (current, total) = if library {
            (self.library.visible, self.library.songs.len())
        } else if liked {
            (self.liked.visible, self.liked.songs.len())
        } else if self.navigation.nav == NavPage::Playlist {
            (
                self.playlist_detail.visible,
                self.playlist_detail.songs.len(),
            )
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
            self.library.visible = next;
        } else if liked {
            self.liked.visible = next;
        } else {
            self.playlist_detail.visible = next;
        }
        self.library.last_list_scroll_load = Some(Instant::now());
        cx.notify();
        true
    }

    fn load_more_busy(&self) -> bool {
        if self.navigation.nav == NavPage::Artist {
            return match self.artist.tab {
                ArtistTab::Songs => self.artist.songs_more_loading,
                ArtistTab::Albums => self.artist.albums_more_loading,
                ArtistTab::Mvs => self.artist.mvs_more_loading,
            };
        }
        if self.navigation.nav == NavPage::User {
            return match self.user.tab {
                UserTab::Playlists => self.user.playlists_more_loading,
                UserTab::Following => self.user.following_more_loading,
                UserTab::Followers => self.user.followers_more_loading,
            };
        }
        self.liked.more_loading || self.playlist_detail.more_loading
    }

    /// 按钮模式：一次点击 = 展开本地行 + 推进服务端游标。
    pub(crate) fn load_more_current(&mut self, cx: &mut Context<Self>) {
        if self.load_more_busy() {
            return;
        }
        if self.navigation.nav == NavPage::Artist {
            match self.artist.tab {
                ArtistTab::Songs => self.load_more_artist_songs(cx),
                ArtistTab::Albums => self.load_more_artist_albums(cx),
                ArtistTab::Mvs => self.load_more_artist_mvs(cx),
            }
            return;
        }
        if self.navigation.nav == NavPage::User {
            match self.user.tab {
                UserTab::Playlists => self.load_more_user_playlists(cx),
                UserTab::Following => self.load_more_user_following(cx),
                UserTab::Followers => self.load_more_user_followers(cx),
            }
            return;
        }
        let expanded = self.expand_visible_rows(true, cx);
        let viewing_liked = self.navigation.nav == NavPage::Favorites;
        if viewing_liked {
            self.liked.more_error = None;
            let advanced = self.liked_can_advance() && self.advance_liked_cursor(cx);
            if !expanded && !advanced {
                self.liked.end_notice = true;
            }
        } else if self.navigation.nav == NavPage::Playlist {
            self.playlist_detail.more_error = None;
            let advanced = self.playlist_can_advance() && self.advance_playlist_cursor(cx);
            if !expanded && !advanced {
                self.playlist_detail.end_notice = true;
            }
        } else if !expanded {
            self.library.end_notice = true;
        }
        cx.notify();
    }

    fn search_more_loading(&self, filter: SearchFilter) -> bool {
        match filter {
            SearchFilter::Songs => self.search.song_more_loading,
            SearchFilter::Albums => self.search.album_more_loading,
            SearchFilter::Artists => self.search.artist_more_loading,
            SearchFilter::Playlists => self.search.playlist_more_loading,
            SearchFilter::Users => self.search.user_more_loading,
            SearchFilter::All => false,
        }
    }

    fn set_search_end_notice(&mut self, filter: SearchFilter, value: bool) {
        match filter {
            SearchFilter::Songs => self.search.song_end_notice = value,
            SearchFilter::Albums => self.search.album_end_notice = value,
            SearchFilter::Artists => self.search.artist_end_notice = value,
            SearchFilter::Playlists => self.search.playlist_end_notice = value,
            SearchFilter::Users => self.search.user_end_notice = value,
            SearchFilter::All => {}
        }
    }

    /// 搜索页的单个结果区按按钮补下一页。
    pub(crate) fn load_more_search(&mut self, filter: SearchFilter, cx: &mut Context<Self>) {
        if self.search_more_loading(filter) {
            return;
        }
        if self.search_rate_limited() {
            self.show_preview_toast(t!("search.rate_limited").to_string(), cx);
            return;
        }
        if !self.advance_search_cursor(Some(filter), cx) {
            self.set_search_end_notice(filter, true);
        }
        cx.notify();
    }

    /// 单分类 tab 的搜索结果是滚动加载的，这里推进一页游标。
    /// 返回是否真的前进了（到底后返回 false，避免自动填充死循环）。
    fn advance_search_cursor(
        &mut self,
        filter: Option<SearchFilter>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.navigation.nav != NavPage::Search {
            return false;
        }
        let filter = filter.unwrap_or(self.search.filter);
        if self.search_more_loading(filter) || !self.search_can_advance(Some(filter)) {
            return false;
        }

        let (kind, limit, offset, total) = match filter {
            SearchFilter::Songs => (
                SearchType::Single,
                SEARCH_PAGE_SONGS as u32,
                self.search.song_cursor as u32,
                self.search.song_count,
            ),
            SearchFilter::Albums => (
                SearchType::Album,
                SEARCH_PAGE_ALBUMS as u32,
                self.search.album_cursor as u32,
                self.search.album_count,
            ),
            SearchFilter::Artists => (
                SearchType::Artist,
                SEARCH_PAGE_ARTISTS as u32,
                self.search.artist_cursor as u32,
                self.search.artist_count,
            ),
            SearchFilter::Playlists => (
                SearchType::Playlist,
                SEARCH_PAGE_PLAYLISTS as u32,
                self.search.playlist_cursor as u32,
                self.search.playlist_count,
            ),
            SearchFilter::Users => (
                SearchType::User,
                SEARCH_PAGE_USERS as u32,
                self.search.user_cursor as u32,
                self.search.user_count,
            ),
            SearchFilter::All => return false,
        };
        if offset as u64 >= total {
            return false;
        }

        match filter {
            SearchFilter::Songs => self.search.song_more_loading = true,
            SearchFilter::Albums => self.search.album_more_loading = true,
            SearchFilter::Artists => self.search.artist_more_loading = true,
            SearchFilter::Playlists => self.search.playlist_more_loading = true,
            SearchFilter::Users => self.search.user_more_loading = true,
            SearchFilter::All => {}
        }
        self.search.last_scroll_load = Some(Instant::now());
        let revision = self.search.revision;
        let request = SearchRequest::new(self.search.query.clone())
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
                    SearchType::Single => view.search.song_more_loading = false,
                    SearchType::Album => view.search.album_more_loading = false,
                    SearchType::Artist => view.search.artist_more_loading = false,
                    SearchType::Playlist => view.search.playlist_more_loading = false,
                    SearchType::User => view.search.user_more_loading = false,
                    _ => {}
                }
                if view.search.revision != revision {
                    return;
                }
                // 任意分类补页成功说明限流已解除；失败分支自己处理限流计数。
                if matches!(&result, (_, Ok(_))) {
                    view.clear_search_rate_limit();
                }
                match result {
                    (SearchType::Single, Ok(result)) => {
                        let added = result.songs.len();
                        let total = result.song_count;
                        let cursor = view.search.song_cursor + added;
                        let has_more =
                            added > 0 && result.has_more.unwrap_or(total > cursor as u64);
                        view.search.song_has_more = has_more;
                        view.search.song_count = total;
                        view.search.songs.extend(result.songs);
                        view.search.song_cursor = cursor;
                        view.search.song_end_notice = end_notice_for_result(added, has_more);
                        view.search.status = SearchStatus::Idle;
                    }
                    (SearchType::Album, Ok(result)) => {
                        let added = result.albums.len();
                        let total = result.album_count;
                        let cursor = view.search.album_cursor + added;
                        let has_more =
                            added > 0 && result.has_more.unwrap_or(total > cursor as u64);
                        view.search.album_has_more = has_more;
                        view.search.album_count = total;
                        view.search.albums.extend(result.albums);
                        view.search.album_cursor = cursor;
                        view.search.album_end_notice = end_notice_for_result(added, has_more);
                        view.search.status = SearchStatus::Idle;
                    }
                    (SearchType::Artist, Ok(result)) => {
                        let added = result.artists.len();
                        let total = result.artist_count;
                        let cursor = view.search.artist_cursor + added;
                        let has_more =
                            added > 0 && result.has_more.unwrap_or(total > cursor as u64);
                        view.search.artist_has_more = has_more;
                        view.search.artist_count = total;
                        view.search.artists.extend(result.artists);
                        view.search.artist_cursor = cursor;
                        view.search.artist_end_notice = end_notice_for_result(added, has_more);
                        view.search.status = SearchStatus::Idle;
                    }
                    (SearchType::Playlist, Ok(result)) => {
                        let added = result.playlists.len();
                        let total = result.playlist_count;
                        let cursor = view.search.playlist_cursor + added;
                        let has_more =
                            added > 0 && result.has_more.unwrap_or(total > cursor as u64);
                        view.search.playlist_has_more = has_more;
                        view.search.playlist_count = total;
                        view.search.playlists.extend(result.playlists);
                        view.search.playlist_cursor = cursor;
                        view.search.playlist_end_notice = end_notice_for_result(added, has_more);
                        view.search.status = SearchStatus::Idle;
                    }
                    (SearchType::User, Ok(result)) => {
                        let added = result.users.len();
                        let total = result.user_count;
                        let cursor = view.search.user_cursor + added;
                        let has_more =
                            added > 0 && result.has_more.unwrap_or(total > cursor as u64);
                        view.search.user_has_more = has_more;
                        view.search.user_count = total;
                        view.search.users.extend(result.users);
                        view.search.user_cursor = cursor;
                        view.search.user_end_notice = end_notice_for_result(added, has_more);
                        view.search.status = SearchStatus::Idle;
                    }
                    (_, Err(error)) => {
                        // 补页失败只保留现有结果并恢复按钮，不能把另一区块也变成错误页。
                        if error.is_rate_limited() {
                            // 限流：游标与 end_notice 都不动，等冷却结束后可重试。
                            eprintln!("Search more rate limited: {error}");
                            view.note_search_rate_limited();
                        } else {
                            eprintln!("Search more failed: {error}");
                        }
                    }
                    _ => {}
                }
                cx.notify();
            });
        });
        match kind {
            SearchType::Single => self.search.song_more_task = task,
            SearchType::Album => self.search.album_more_task = task,
            SearchType::Artist => self.search.artist_more_task = task,
            SearchType::Playlist => self.search.playlist_more_task = task,
            SearchType::User => self.search.user_more_task = task,
            _ => {}
        }
        true
    }

    /// 滚动监听：位置到阈值就推进一页（不看滚动方向，向上滚也允许多加载）。
    fn maybe_load_search_more(&mut self, cx: &mut Context<Self>) {
        let filter = match self.search.filter {
            SearchFilter::Songs => SearchFilter::Songs,
            SearchFilter::Albums => SearchFilter::Albums,
            SearchFilter::Artists => SearchFilter::Artists,
            SearchFilter::Playlists => SearchFilter::Playlists,
            SearchFilter::Users => SearchFilter::Users,
            SearchFilter::All => return,
        };
        if self.search_rate_limited() {
            return;
        }
        if !should_auto_load(
            self.settings_ui.load_more_on_scroll,
            self.page_forces_button_load(),
            self.content_near_bottom(),
            self.search_more_loading(filter),
            self.search
                .last_scroll_load
                .is_some_and(|at| at.elapsed() < LOAD_MORE_THROTTLE),
        ) {
            return;
        }
        self.advance_search_cursor(Some(filter), cx);
    }

    /// 当前 tab 是否还有下一页可加载。
    pub(crate) fn search_can_advance(&self, filter: Option<SearchFilter>) -> bool {
        match filter.unwrap_or(self.search.filter) {
            SearchFilter::Songs => {
                !self.search.song_end_notice
                    && self.search.song_has_more
                    && (self.search.song_cursor as u64) < self.search.song_count
            }
            SearchFilter::Albums => {
                !self.search.album_end_notice
                    && self.search.album_has_more
                    && (self.search.album_cursor as u64) < self.search.album_count
            }
            SearchFilter::Artists => {
                !self.search.artist_end_notice
                    && self.search.artist_has_more
                    && (self.search.artist_cursor as u64) < self.search.artist_count
            }
            SearchFilter::Playlists => {
                !self.search.playlist_end_notice
                    && self.search.playlist_has_more
                    && (self.search.playlist_cursor as u64) < self.search.playlist_count
            }
            SearchFilter::Users => {
                !self.search.user_end_notice
                    && self.search.user_has_more
                    && (self.search.user_cursor as u64) < self.search.user_count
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

    pub(crate) fn send_command(&self, command: PlayerControllerCommand) {
        let _ = self.host.commands.send(command);
    }

    /// 不在 UI 侧判断该发 Pause 还是 Resume；交给控制器按权威状态决定。
    pub(crate) fn toggle_playback(&mut self, cx: &mut Context<Self>) {
        let has_song = self.shared.read(cx).player().song_id().is_some();
        if !has_song {
            return;
        }
        self.send_command(PlayerControllerCommand::TogglePlayPause);
    }

    /// 语言切换后输入框占位符不会随 render 重算，必须显式同步。
    fn sync_locale_placeholders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_playlist_input.update(cx, |state, cx| {
            state.set_placeholder(t!("playlist.name_placeholder"), window, cx);
        });
        self.playlist_edit_name.update(cx, |state, cx| {
            state.set_placeholder(t!("playlist.name_placeholder"), window, cx);
        });
        self.playlist_edit_tags.update(cx, |state, cx| {
            state.set_placeholder(t!("playlist.tags_placeholder"), window, cx);
        });
        self.playlist_edit_description.update(cx, |state, cx| {
            state.set_placeholder(t!("playlist.description_placeholder"), window, cx);
        });
        self.auth.login_account.update(cx, |state, cx| {
            state.set_placeholder(t!("login.account_placeholder"), window, cx);
        });
        self.auth.login_password.update(cx, |state, cx| {
            state.set_placeholder(t!("login.password"), window, cx);
        });
        self.auth.login_code.update(cx, |state, cx| {
            state.set_placeholder(t!("login.verification_code"), window, cx);
        });
    }

    pub(crate) fn setting_enabled(&self, key: &'static str) -> bool {
        self.settings_ui.settings.get(key).copied().unwrap_or(false)
    }

    /// 任何设置变更后立即落盘，避免重启后丢失。
    pub(crate) fn save_settings(&self) {
        StoredSettings {
            booleans: self.settings_ui.settings.clone(),
            theme: self.settings_ui.theme_choice,
            locale: self.settings_ui.locale_choice,
            tray_theme: self.settings_ui.tray_theme_choice,
            load_more_on_scroll: self.settings_ui.load_more_on_scroll,
            output_device: self.settings_ui.output_device.clone(),
            audio_quality: self.settings_ui.audio_quality,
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
        let content = self.scroll.content_scroll.clone();
        let dialog = self.scroll.description_scroll.clone();
        let overlay = self.scroll.fullscreen_overlay_scroll.clone();
        self.smooth_scroll.update(cx, |smooth, _| {
            smooth.clear_areas();
            smooth.register_area("app-content", content);
            smooth.register_area("description", dialog);
            smooth.register_area("immersive-overlay", overlay);
        });
    }
}

impl Render for AppShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let perf_frame = perf::begin_frame();
        self.sync_smooth_scroll(cx);
        self.register_scroll_areas(cx);
        let page_scroll_y = self.scroll.content_scroll.offset().y;
        let smooth = self.smooth_scroll.clone();
        smooth.update(cx, |this, _| this.begin_frame(page_scroll_y));
        // 主题：下拉选择即时生效；"跟随系统" 跟随窗口的明暗外观。
        let dark = match self.settings_ui.theme_choice {
            ThemeChoice::Light => false,
            ThemeChoice::Dark => true,
            ThemeChoice::System => window.appearance() == WindowAppearance::Dark,
        };
        metrics::set_dark(dark);
        // 托盘主题独立选择；"跟随系统" 与窗口外观保持一致。
        let tray_dark = match self.settings_ui.tray_theme_choice {
            ThemeChoice::Light => false,
            ThemeChoice::Dark => true,
            ThemeChoice::System => window.appearance() == WindowAppearance::Dark,
        };
        self.host.tray_set_theme(tray_dark);
        if self.settings_ui.applied_dark != Some(dark) {
            self.settings_ui.applied_dark = Some(dark);
            theme::apply_mode(dark, cx);
            self.host.tray_set_theme(dark);
        }
        // 桌面歌词 auto 主题只跟随操作系统外观，不随应用/托盘主题变化。
        let system_dark = window.appearance() == WindowAppearance::Dark;
        if self.settings_ui.applied_system_dark != Some(system_dark) {
            self.settings_ui.applied_system_dark = Some(system_dark);
            self.host.set_system_dark(system_dark);
        }

        // 尺寸全部使用逻辑像素；窗口变大时通过响应式布局适配。
        let mut layout = metrics::Layout::from_window(window);
        // 「紧凑列表」只影响曲目行高，不缩放标题栏/hero 等版式。
        layout.compact_list = self.setting_enabled("settings-compact");
        // 侧边栏折叠：窄窗口自动紧凑，宽窗口由设置项决定；自动折叠不写回设置。
        let sidebar_collapsed = self.setting_enabled("settings-sidebar-collapsed");
        let sidebar_base_width = layout.sidebar_width;
        let sidebar_target_width = if sidebar_collapsed {
            metrics::SIDEBAR_COLLAPSED_WIDTH
        } else {
            sidebar_base_width
        };
        // 直接对侧栏宽度做过渡：窗口跨过断点触发自动紧凑时也走同一条 320ms
        // 动画，而不是瞬间从 205 跳到 81。
        let sidebar_motion = transition_with_status(
            ("sidebar-width", "value"),
            sidebar_target_width,
            Transition::new(Duration::from_millis(320)).easing(Easing::CubicBezier {
                x1: 0.25,
                y1: 0.1,
                x2: 0.25,
                y2: 1.0,
            }),
            window,
            cx,
        );
        layout.sidebar_width = sidebar_motion.value;
        let sidebar_animating = matches!(
            sidebar_motion.status,
            MotionStatus::Running | MotionStatus::Delayed
        );
        // 动画期间页面使用“更窄的内容宽度”（即更大的侧栏），避免实际内容区
        // 还没展开时网格先按最终宽度计算而溢出；动画结束后再切到目标宽度。
        let previous_settled_width = if self.sidebar_settled_width > 0.0 {
            self.sidebar_settled_width
        } else {
            sidebar_base_width
        };
        let page_sidebar_width = if sidebar_animating {
            previous_settled_width.max(sidebar_base_width)
        } else {
            sidebar_target_width
        };
        if !sidebar_animating {
            self.sidebar_settled_width = sidebar_target_width;
        }
        let mut page_layout = layout.clone();
        page_layout.sidebar_width = page_sidebar_width;
        // 折叠后内容区会变宽，页面的紧凑断点要按实际生效的侧栏宽度重算。
        page_layout.small = page_layout.content_width() < metrics::PAGE_SMALL_MAX_WIDTH;
        // 文字/徽标透明度：紧凑档 81 为 0，中档 205 及以上为 1。
        let sidebar_expanded = ((layout.sidebar_width - metrics::SIDEBAR_COMPACT_WIDTH)
            / (metrics::SIDEBAR_MEDIUM_WIDTH - metrics::SIDEBAR_COMPACT_WIDTH))
            .clamp(0.0, 1.0);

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
            if self.toast.visible { 1.0_f32 } else { 0.0_f32 },
            Transition::new(Duration::from_millis(220)).easing(Easing::CubicBezier {
                x1: 0.25,
                y1: 0.1,
                x2: 0.25,
                y2: 1.0,
            }),
            window,
            cx,
        );
        let toast = self.toast.message.as_deref().map(|message| {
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
            if self.auth.logout_confirm_open {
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
        // 新版本弹窗与确认弹窗使用同一动效；淡出期间保留 notice。
        let update_dialog_open = transition(
            ("dialog-update", "open"),
            if self.update_dialog_open {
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
        // 背景取当前封面主色，并按明暗主题收敛到对应的暗部；展开、收起过渡
        // 期间保持同一颜色，避免覆盖层与背后根视图出现色差。
        let immersive_background = if lyrics_open > 0.0 {
            presentation::immersive_tint(self.cover_tint(cx))
        } else {
            metrics::immersive_background()
        };
        let root_background = if immersive_open {
            immersive_background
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
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if this.mv_open && event.keystroke.key == "escape" {
                    let video_fullscreen = this.mv_player.read(cx).is_video_fullscreen();
                    if video_fullscreen {
                        this.mv_player
                            .update(cx, |view, cx| view.exit_video_fullscreen(cx));
                    } else {
                        this.close_mv(window, cx);
                    }
                    cx.stop_propagation();
                }
            }))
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
                                    .track_scroll(&self.scroll.content_scroll)
                                    .when(!layout.fullscreen, |el| {
                                        el.rounded_br(window_rounding::radius())
                                    })
                                    .px(px(layout.content_padding_x))
                                    .pt(px(layout.content_padding_top))
                                    .pb(px(layout.content_padding_bottom))
                                    .child(
                                        div()
                                            .w_full()
                                            .child(self.render_page(&page_layout, window, cx))
                                            // 对齐 HTML `.page`：320ms 淡入 + 5px 上移。
                                            .with_animation(
                                                ElementId::Name(
                                                    format!(
                                                        "page-{}-{}",
                                                        self.navigation.nav.label(),
                                                        self.navigation.playlist_name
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
                                        Scrollbar::new(&self.scroll.content_scroll)
                                            .id("app-content-scrollbar")
                                            .axis(ScrollbarAxis::Vertical)
                                            .viewport_from_layout(),
                                    ),
                            ),
                    ),
            )
            .child(self.render_player_bar(&layout, immersive_open, window, cx))
            // 菜单放在内容之后渲染，避免被滚动内容/播放条盖住。
            .when(self.auth.user_menu_open, |el| {
                el.child(self.render_user_menu(&layout, cx))
            })
            .when(lyrics_open > 0.0, |el| {
                el.child(self.render_fullscreen_lyrics(
                    window,
                    cx,
                    lyrics_open,
                    immersive_background,
                ))
            })
            .when(self.mv_open, |el| el.child(self.mv_player.clone()))
            .when(self.create_playlist_open, |el| {
                el.child(self.render_create_playlist_dialog(cx))
            })
            .when(self.playlist_edit.is_some(), |el| {
                el.child(self.render_playlist_edit_dialog(window, cx))
            })
            .when(self.playlist_delete.is_some(), |el| {
                el.child(self.render_playlist_delete_dialog(cx))
            })
            .when(self.description_dialog != DescriptionDialog::Closed, |el| {
                el.child(self.render_description_dialog(&page_layout, window, cx))
            })
            .when(confirm_dialog_open > 0.0, |el| {
                el.child(self.render_logout_confirm_dialog(confirm_dialog_open, cx))
            })
            .when(update_dialog_open > 0.0, |el| {
                el.child(self.render_update_dialog(update_dialog_open, cx))
            })
            .when_some(toast, |el, toast| el.child(toast))
            .child(smooth_scroll::capture_layer(
                &self.smooth_scroll,
                &cx.entity(),
            ));
        // 缩放手柄最后追加：盖在内容与捕获层之上，命中时先于任何内容处理。
        let root = root.child(Self::render_resize_handles(window));
        perf::end_frame(perf_frame);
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
) -> anyhow::Result<(gpui::WindowHandle<gpui::base::Root>, gpui::Entity<AppShell>)> {
    let shared = host.shared.clone();
    let service = host.service.clone();
    let bounds = Bounds::centered(None, size(gpui::px(1480.0), gpui::px(940.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(gpui::px(800.0), gpui::px(600.0))),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("reyalpcisum".to_string()),
        ..Default::default()
    };

    let host_for_view = host.clone();
    // gpui-component 的 tooltip / dialog / notification 图层挂在 gpui-base::Root 上；
    // 直接 cx.open_window 会让 AppShell 成为窗口根视图，这些图层不存在。
    let (handle, view) = gpui::open_window(options, cx, move |window, cx| {
        if let Some(token) = token.clone() {
            window.set_activation_token(token);
        }
        cx.new(|cx| AppShell::new(window, cx, shared, host_for_view.clone(), service))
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

    #[test]
    fn playlist_tags_are_trimmed_and_empties_dropped() {
        assert_eq!(
            normalize_playlist_tags("  chill ;; focus;  ;; 夜间 "),
            "chill;focus;夜间"
        );
        assert_eq!(normalize_playlist_tags(";;;   ;"), "");
        assert_eq!(
            playlist_tag_list("chill;focus;夜间"),
            vec!["chill", "focus", "夜间"]
        );
        assert!(playlist_tag_list("").is_empty());
    }

    #[test]
    fn search_cooldown_grows_and_caps() {
        assert_eq!(search_cooldown(1), SEARCH_RATE_LIMIT_BASE_COOLDOWN);
        assert_eq!(search_cooldown(2), SEARCH_RATE_LIMIT_BASE_COOLDOWN * 2);
        assert_eq!(search_cooldown(3), SEARCH_RATE_LIMIT_BASE_COOLDOWN * 4);
        assert!(search_cooldown(4) > search_cooldown(3));
        assert!(search_cooldown(5) > search_cooldown(4));
        // 继续命中也只能封顶在最大冷却时长。
        assert_eq!(search_cooldown(6), SEARCH_RATE_LIMIT_MAX_COOLDOWN);
        assert_eq!(search_cooldown(64), SEARCH_RATE_LIMIT_MAX_COOLDOWN);
        assert_eq!(search_cooldown(u32::MAX), SEARCH_RATE_LIMIT_MAX_COOLDOWN);
    }
}

#[cfg(test)]
mod history_filter_tests {
    use super::*;

    fn view(nav: NavPage) -> ViewState {
        ViewState {
            nav,
            playlist: None,
            artist: None,
            user: None,
            query: String::new(),
            filter: SearchFilter::All,
        }
    }

    fn collection(id: u64, kind: CollectionKind) -> ViewState {
        ViewState {
            nav: NavPage::Playlist,
            playlist: Some(CollectionRef {
                id,
                name: format!("p{id}"),
                cover_url: String::new(),
                kind,
            }),
            artist: None,
            user: None,
            query: String::new(),
            filter: SearchFilter::All,
        }
    }

    #[test]
    fn deleting_an_earlier_entry_keeps_the_current_page() {
        let history = vec![collection(1, CollectionKind::Playlist), view(NavPage::Home)];
        let (filtered, index) = filter_playlist_history(&history, 1, 1);
        assert_eq!(filtered.len(), 1);
        assert_eq!(index, 0);
        assert_eq!(filtered[index].nav, NavPage::Home);
    }

    #[test]
    fn deleting_the_current_entry_steps_back() {
        let history = vec![
            view(NavPage::Artist),
            collection(1, CollectionKind::Playlist),
        ];
        let (filtered, index) = filter_playlist_history(&history, 1, 1);
        assert_eq!(filtered.len(), 1);
        assert_eq!(index, 0);
        assert_eq!(filtered[index].nav, NavPage::Artist);
    }

    #[test]
    fn deleting_every_entry_falls_back_to_home() {
        let history = vec![
            collection(1, CollectionKind::Playlist),
            collection(1, CollectionKind::Playlist),
        ];
        let (filtered, index) = filter_playlist_history(&history, 1, 1);
        assert_eq!(filtered.len(), 1);
        assert_eq!(index, 0);
        assert_eq!(filtered[index].nav, NavPage::Home);
    }

    #[test]
    fn album_with_the_same_id_is_never_removed() {
        let history = vec![
            collection(7, CollectionKind::Album),
            collection(7, CollectionKind::Playlist),
        ];
        let (filtered, index) = filter_playlist_history(&history, 0, 7);
        assert_eq!(filtered.len(), 1);
        assert_eq!(index, 0);
        assert_eq!(
            filtered[index].playlist.as_ref().map(|item| item.kind),
            Some(CollectionKind::Album)
        );
    }

    #[test]
    fn forward_entries_of_the_deleted_playlist_are_removed() {
        let history = vec![
            collection(1, CollectionKind::Playlist),
            view(NavPage::Home),
            collection(1, CollectionKind::Playlist),
        ];
        let (filtered, index) = filter_playlist_history(&history, 1, 1);
        assert_eq!(filtered.len(), 1);
        assert_eq!(index, 0);
        assert_eq!(filtered[index].nav, NavPage::Home);
    }
}

pub(crate) fn restored_service() -> MusicService {
    let Ok(store) = CookieStore::new("reyalpcisum") else {
        return MusicService::new(None);
    };
    MusicService::from_cookie_store(store).unwrap_or_else(|_| MusicService::new(None))
}
