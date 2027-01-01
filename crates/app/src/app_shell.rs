//! 主窗口：标题栏、侧边栏、内容页、播放条与沉浸式播放页。
//!
//! 布局、尺寸与配色以 `linux_music_desktop.html` 为基准；网络与播放仍由
//! core 的服务层和播放控制器负责。

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::app_root::{RegionDirtyMask, RegionHandles, RegionLayout};
use crate::{
    close_action, component, dialog, format, host, i18n, image_cache, immersive, metrics, mv,
    player, presentation, settings_store, sidebar, smooth_scroll, state, theme, update,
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
    div, ease_out_quint, img, point, size, Animation, AnimationExt as _, AnyElement, App,
    AppContext as _, Bounds, Context, CursorStyle, Decorations, ElementId, Entity, EntityId,
    FocusHandle, Focusable as _, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    MouseButton, ObjectFit, ParentElement as _, ResizeEdge, Rgba, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, StyleRefinement, Styled as _, StyledImage as _, Subscription,
    Task, Tiling, Window, WindowAppearance, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions,
};
use reyalpcisum_core::library::model::{PlaylistMeta, Song};
use reyalpcisum_core::library::queue::RepeatMode;

use reyalpcisum_core::player::controller::{
    track_info_from_song, EndOfQueueReason, PlayerControllerCommand, PlayerControllerEvent,
};
use reyalpcisum_core::player::model::{PlaybackFailureKind, PlaybackState};
use reyalpcisum_core::service::catalog::{
    AlbumDetail, AlbumRequest, ArtistAlbumRequest, CatalogAlbum, CatalogPlaylist, SimiSongRequest,
    SongLookup, UserPlaylistRequest, UserRequest,
};
use reyalpcisum_core::service::cookie::CookieStore;
use reyalpcisum_core::service::dto::{
    AudioQuality, LikeRequest, PlaylistDetailRequest, ResolvedSongUrl, SearchRequest, SearchType,
};
use reyalpcisum_core::service::music::{MusicService, ServiceError};
use reyalpcisum_core::service::profile::ProfileStore;
use rust_i18n::t;

use self::image_cache::BoundedImageCache;
// 尺寸使用固定逻辑像素；响应式布局按断点和可用宽度调整。
use self::presentation::SongRowCache;
use gpui::px;

use crate::detail_cache;
use crate::load::{
    near_bottom, offload_request, should_auto_load, LOAD_MORE_THRESHOLD, LOAD_MORE_THROTTLE,
};
use crate::navigation::Router;
use crate::process::protocol::service_ui::HeartbeatFailureKind;
use close_action::CloseAction;
use host::AppHost;
use settings_store::{
    theme_index, DesktopLyricsStartup, ImmersiveViewMode, SongListStyle, StoredSettings,
};
use state::{
    AlbumDetailState, ArtistDetailState, ArtistRef, ArtistSearchState, ArtistTab, AuthSession,
    AuthState, CatalogState, ChartDetailState, ChartsState, CollectionIdentity, CollectionKind,
    CollectionRef, DiscoverState, FollowTarget, HeartbeatSession, HeartbeatState, HomeLoadState,
    HomeState, LazySection, LibraryState, LikedState, LoginInputs, LoginTab, NavPage,
    NewReleasesState, PlaylistDetailState, ProgressState, QrStatus, ScrollHandles, SearchFilter,
    SearchState, SearchStatus, SettingsPageControls, SettingsUiState, SharedState, SquareState,
    Tasks, ThemeChoice, ToastState, UpdateNotice, UserDetailState, UserRef, UserTab, View,
    LIBRARY_SONG_LIMIT, LIST_PAGE_STEP,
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
mod lazy_controls_tests {
    use super::*;

    #[test]
    fn lazy_control_initial_indexes_follow_saved_values() {
        // 设置页控件延迟创建时，下拉选中项必须与启动时保存的纯数据字段一致。
        assert_eq!(theme_index(ThemeChoice::Light), 0);
        assert_eq!(theme_index(ThemeChoice::Dark), 1);
        assert_eq!(theme_index(ThemeChoice::System), 2);
        assert_eq!(load_more_index(true), 0);
        assert_eq!(load_more_index(false), 1);
        assert_eq!(CloseAction::Ask.index(), 0);
        assert_eq!(CloseAction::Quit.index(), 1);
        assert_eq!(CloseAction::Minimize.index(), 2);
        assert_eq!(DesktopLyricsStartup::Off.index(), 0);
        assert_eq!(DesktopLyricsStartup::On.index(), 1);
        assert_eq!(DesktopLyricsStartup::Remember.index(), 2);
        assert_eq!(ImmersiveViewMode::Both.index(), 0);
        assert_eq!(ImmersiveViewMode::Lyrics.index(), 1);
        assert_eq!(ImmersiveViewMode::Details.index(), 2);
        assert_eq!(i18n::LocaleChoice::En.index(), 0);
        assert_eq!(i18n::LocaleChoice::ZhCn.index(), 1);
        for (value, choice) in [
            (0u8, ThemeChoice::System),
            (1, ThemeChoice::Light),
            (2, ThemeChoice::Dark),
        ] {
            assert_eq!(lyrics_theme_choice(value), choice);
            assert_eq!(lyrics_theme_value(choice), value);
        }
    }

    #[test]
    fn song_list_style_follows_compact_setting() {
        assert_eq!(song_list_style_for_compact(true), SongListStyle::Index);
        assert_eq!(song_list_style_for_compact(false), SongListStyle::Cover);
    }
}

#[cfg(test)]
mod toast_tests {
    use super::truncate_toast_title;

    #[test]
    fn short_title_is_unchanged() {
        assert_eq!(truncate_toast_title("晴天", 24), "晴天");
    }

    #[test]
    fn title_at_the_limit_has_no_ellipsis() {
        let title = "歌".repeat(24);
        assert_eq!(truncate_toast_title(&title, 24), title);
    }

    #[test]
    fn long_title_is_truncated_by_chars_with_ellipsis() {
        let title = "歌".repeat(25);
        assert_eq!(
            truncate_toast_title(&title, 24),
            format!("{}…", "歌".repeat(24))
        );

        // 按字符而不是字节计数，多字节字符不会被切坏。
        assert_eq!(truncate_toast_title("一二三四五", 3), "一二三…");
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

/// 失败 Toast 的标题最大字符数；超出时截断，避免单行 pill 撑破窗口。
const TOAST_TITLE_MAX_CHARS: usize = 24;
/// 失败 Toast 单行 pill 的最大宽度；固定逻辑像素，不随窗口缩放。
const TOAST_MAX_WIDTH: f32 = 560.0;

/// 按字符数截断歌名；超出时以省略号收尾。
fn truncate_toast_title(title: &str, max_chars: usize) -> String {
    let mut chars = title.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

/// 失败类别到本地化原因的映射；不在 UI 侧解析原始错误文本。
fn playback_failure_reason(kind: PlaybackFailureKind) -> String {
    match kind {
        PlaybackFailureKind::Unavailable => t!("player.failure_unavailable"),
        PlaybackFailureKind::AuthRequired => t!("player.failure_auth"),
        PlaybackFailureKind::RateLimited => t!("player.failure_rate_limited"),
        PlaybackFailureKind::Network => t!("player.failure_network"),
        PlaybackFailureKind::Player => t!("player.failure_player"),
        PlaybackFailureKind::Other => t!("player.failure_other"),
    }
    .to_string()
}

fn desktop_lyrics_startup_items() -> Vec<i18n::ChoiceItem<DesktopLyricsStartup>> {
    vec![
        i18n::ChoiceItem::key(
            DesktopLyricsStartup::Off,
            "settings.desktop_lyrics_on_start.off",
        ),
        i18n::ChoiceItem::key(
            DesktopLyricsStartup::On,
            "settings.desktop_lyrics_on_start.on",
        ),
        i18n::ChoiceItem::key(
            DesktopLyricsStartup::Remember,
            "settings.desktop_lyrics_on_start.remember",
        ),
    ]
}

fn immersive_view_mode_items() -> Vec<i18n::ChoiceItem<ImmersiveViewMode>> {
    vec![
        i18n::ChoiceItem::key(ImmersiveViewMode::Both, "settings.immersive_view_mode.both"),
        i18n::ChoiceItem::key(
            ImmersiveViewMode::Lyrics,
            "settings.immersive_view_mode.lyrics",
        ),
        i18n::ChoiceItem::key(
            ImmersiveViewMode::Details,
            "settings.immersive_view_mode.details",
        ),
    ]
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

/// 加载方式对应的下拉选项下标：滚动加载在前，按钮加载在后。
fn load_more_index(load_more_on_scroll: bool) -> usize {
    if load_more_on_scroll {
        0
    } else {
        1
    }
}

/// 「紧凑列表」开启时歌曲列表显示序号，关闭时始终显示封面。
fn song_list_style_for_compact(compact: bool) -> SongListStyle {
    if compact {
        SongListStyle::Index
    } else {
        SongListStyle::Cover
    }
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

/// 歌单详情「相似歌曲」最多保留几首。
const SIMILAR_SONG_LIMIT: usize = 8;
/// 搜索队列后台补页每页请求的歌曲数。
const SEARCH_QUEUE_BACKFILL_PAGE: u32 = 50;
/// 搜索队列后台补页最多补到多少首，防止极端结果数把请求打到限流。
const SEARCH_QUEUE_BACKFILL_MAX: u32 = 300;
/// 搜索队列后台补页每页之间的间隔，逐页请求而非瞬间打满。
const SEARCH_QUEUE_BACKFILL_INTERVAL: Duration = Duration::from_millis(1200);
/// 歌单编辑弹窗的固定尺寸（逻辑像素）。
const PLAYLIST_EDIT_DIALOG_WIDTH: f32 = 460.0;
const PLAYLIST_EDIT_DESCRIPTION_HEIGHT: f32 = 96.0;
/// 添加到歌单弹窗的固定尺寸与列表可视高度（逻辑像素）。
const ADD_TO_PLAYLIST_DIALOG_WIDTH: f32 = 420.0;
const ADD_TO_PLAYLIST_LIST_MAX_HEIGHT: f32 = 300.0;
/// 主窗口边缘缩放的命中带厚度（参考稿像素，随窗口缩放）。
pub(super) const RESIZE_EDGE: f32 = 8.0;
/// 四角缩放命中区的边长；角落优先于相邻的边。
const RESIZE_CORNER: f32 = 16.0;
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

/// 详情页 View 的身份键；非详情页返回 None。
fn detail_key_for_view(view: &View) -> Option<detail_cache::DetailKey> {
    match view {
        View::Playlist(collection) => Some(match collection.kind {
            CollectionKind::Playlist => detail_cache::DetailKey::Playlist(collection.id),
            CollectionKind::Album => detail_cache::DetailKey::Album(collection.id),
        }),
        View::Artist(artist) => Some(detail_cache::DetailKey::Artist(artist.id)),
        View::User(user) => Some(detail_cache::DetailKey::User(user.uid)),
        _ => None,
    }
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
        .on_hover(component::page_hover(key, window))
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
    /// 艺人详情页三个 tab 各自独立的搜索框。
    pub(crate) artist_search_songs: Entity<InputState>,
    pub(crate) artist_search_albums: Entity<InputState>,
    pub(crate) artist_search_mvs: Entity<InputState>,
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
    /// 沉浸页「添加到歌单」弹窗；打开时捕获歌曲与账号，加载/提交任务各自持有 token。
    pub(crate) add_to_playlist: Option<AddToPlaylistDialog>,
    pub(crate) add_to_playlist_load_task: Task<()>,
    pub(crate) add_to_playlist_submit_task: Task<()>,
    pub(crate) add_to_playlist_token: u64,
    /// 简介/艺人资料全文弹窗的来源；歌单、专辑与艺人共用同一个弹窗。
    pub(crate) description_dialog: DescriptionDialog,

    /// 登录会话与登录页表单。
    pub(crate) auth: AuthSession,
    /// 从列表开始一次新播放时递增；旧搜索补页任务据此停止。
    pub(crate) playback_generation: u64,
    /// 正在加载详情的合集，防止同一合集加载中重复点击。
    pub(crate) collection_play_pending: Option<CollectionIdentity>,
    /// 合集播放请求序号；过期回调据此丢弃。
    pub(crate) collection_play_request: u64,
    /// 首页最近歌曲点击后等待完整最近列表的请求序号；新点击会让旧请求失效。
    pub(crate) home_recent_request: u64,
    /// 播放队列页按需加载的歌曲详情缓存。
    pub(crate) queue_songs: HashMap<u64, Song>,
    pub(crate) queue_song_pending: HashSet<u64>,
    pub(crate) queue_song_attempted: HashSet<u64>,
    /// 队列页详情补全失败后的按 ID 重试冷却截止时间；到期前不重复请求这些 ID。
    pub(crate) queue_song_retry_after: HashMap<u64, Instant>,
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
    /// Discover 页：Hero、为你精选、排行榜与曲风。
    pub(crate) discover: DiscoverState,
    /// 排行榜页：按分类分组的榜单列表。
    pub(crate) charts: ChartsState,
    /// 榜单详情页：完整曲目与列表元信息。
    pub(crate) chart_detail: ChartDetailState,
    /// 新发行页：新碟、新歌与新 MV。
    pub(crate) new_releases: NewReleasesState,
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
    /// 侧栏导航项宽度缓存；只保存宽度值与文本指纹，不保存名称副本。
    pub(crate) sidebar_measure_cache: RefCell<sidebar::SidebarMeasureCache>,
    /// 当前播放条标题与艺人宽度单条记忆。
    pub(crate) player_text_widths: RefCell<player::PlayerTextWidths>,
    /// 标题栏用户名宽度单条记忆。
    pub(crate) titlebar_user_name_width: RefCell<component::text::TextWidthMemo>,
    /// 沉浸页封面主色的候选缩略图 URL；按原图 URL 缓存，避免每帧重新解析。
    pub(crate) cover_tint_urls: RefCell<Option<(String, [SharedString; 3])>>,
    /// 沉浸页封面主色结果；键为原图 URL 与当前明暗主题。
    pub(crate) cover_tint_cache: RefCell<Option<(String, bool, Option<Hsla>)>>,
    /// 沉浸页曲目信息与按钮文案缓存，避免每帧重建 String。
    pub(crate) immersive_copy: RefCell<immersive::ImmersiveCopyCache>,
    /// 导航位置、历史栈与详情页身份。
    /// 列表里当前选中的歌曲；只影响行高亮，不属于导航路由。
    pub(crate) selected_song_id: Option<u64>,
    /// 浏览历史与当前页面；页面负载本身就是详情页身份。
    pub(crate) router: Router,
    /// 详情页返回缓存（有界 LRU）与当前正在展示的详情页身份。
    pub(crate) detail_cache: detail_cache::DetailCache,
    pub(crate) active_detail: Option<detail_cache::DetailKey>,
    /// 返回详情页后下一帧校正滚动位置；token 防止过期回调作用到新页面。
    pub(crate) pending_scroll_restore: Option<PendingScrollRestore>,
    pub(crate) scroll_restore_token: u64,
    /// 设置页与外观偏好，含各跨帧控件状态。
    pub(crate) settings_ui: SettingsUiState,
    /// 侧栏动画结束后的稳定宽度；动画期间页面布局使用更窄的内容宽度。
    pub(crate) sidebar_settled_width: f32,
    /// 侧栏是否处于过渡分支：紧凑档、手动折叠，或刚离开它们尚未播完的 320ms 过渡。
    /// 仅决定是否经过动画；实际宽度仍唯一由 `layout.sidebar_width` 提供。
    pub(crate) sidebar_motion_active: bool,
    /// 根视图每帧写入、区域视图读取的派生布局与过渡值。
    pub(crate) frame_region_layout: Option<RegionLayout>,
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

    /// 沉浸页紧凑过渡由父子视图共享采样；歌词列与进度条独立渲染。
    pub(crate) immersive_transition: Entity<immersive::ImmersiveTransition>,
    pub(crate) immersive_lyrics: Entity<immersive::ImmersiveLyricsView>,
    pub(crate) immersive_progress: Entity<immersive::ImmersiveProgressView>,
    /// 沉浸页音量浮层：音量变化只重绘这一小块。
    pub(crate) immersive_volume: Entity<immersive::ImmersiveVolumeView>,
    /// 窄窗紧凑模式当前展示的互斥视图；仅内存态，不持久化。
    pub(crate) immersive_compact_view: immersive::ImmersiveCompactView,
    /// 上一帧是否处于紧凑模式，用于跨断点或切歌时重置视图。
    pub(crate) immersive_compact_mode: bool,
    /// 进入紧凑模式或重新打开沉浸页时递增，重置切换过渡状态。
    pub(crate) immersive_compact_transition_epoch: usize,
    /// 本次沉浸页打开会话是否已初始化，确保重新打开默认歌词。
    pub(crate) immersive_compact_session_open: bool,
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
    /// 本 UI 进程内已自动强制重拉过歌词的歌曲 ID。
    pub(crate) auto_reload_lyric_attempted: HashSet<u64>,
    pub(crate) images: Entity<BoundedImageCache>,
    /// 长寿命宿主保存播放/托盘命令；窗口重建不中断播放。
    pub(crate) host: AppHost,
    pub(crate) _subscriptions: Vec<Subscription>,
}

/// 待下一帧执行的详情页滚动恢复。
#[derive(Clone, Copy, Debug)]
pub(crate) struct PendingScrollRestore {
    pub(crate) y: f32,
    pub(crate) token: u64,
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

/// 添加到歌单弹窗：`song_id` 与 `uid` 在打开时捕获，提交不随播放变化。
pub(crate) struct AddToPlaylistDialog {
    song_id: u64,
    uid: u64,
    playlists: Vec<CatalogPlaylist>,
    state: HomeLoadState,
    selected: Option<u64>,
    submitting: bool,
    /// 当前在飞的加载/提交请求 token；旧回调 token 不匹配即丢弃。
    load_token: Option<u64>,
    submit_token: Option<u64>,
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

/// 艺人页搜索框变更写回对应 tab 的规范关键词；清空由 render 同步回输入框。
fn artist_search_subscription(
    input: &Entity<InputState>,
    tab: ArtistTab,
    window: &mut Window,
    cx: &mut Context<AppShell>,
) -> Subscription {
    cx.subscribe_in(
        input,
        window,
        move |this, state, event: &InputEvent, _, cx| match event {
            InputEvent::Change => {
                let value = state.read(cx).value().to_string();
                this.artist.set_search_keyword(tab, value);
                cx.notify();
            }
            InputEvent::Focus | InputEvent::Blur => cx.notify(),
            _ => {}
        },
    )
}

impl AppShell {
    /// 托盘/第二实例激活时由 `process::ui` 聚焦主窗口。
    pub(crate) fn focus_handle(&self) -> &gpui::FocusHandle {
        &self.focus_handle
    }

    /// 重置紧凑视图为默认歌词，并更换过渡 epoch 避免旧进度回落动画。
    pub(crate) fn reset_immersive_compact_view(&mut self) {
        self.immersive_compact_view = immersive::ImmersiveCompactView::Lyrics;
        self.immersive_compact_transition_epoch =
            self.immersive_compact_transition_epoch.wrapping_add(1);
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
        let immersive_transition = cx.new(|_| immersive::ImmersiveTransition::default());
        let immersive_lyrics = cx.new(|cx| {
            immersive::ImmersiveLyricsView::new(
                window,
                cx,
                shared.clone(),
                progress.clone(),
                smooth_scroll.clone(),
                immersive_transition.clone(),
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
        // 主窗口应用保存的窗口圆角；关闭确认窗不设置 override，继续使用 16px。
        window.set_window_corner_radius(Some(px(stored.window_radius as f32)));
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
                    this.push_view(View::Search, cx);
                    this.start_search(text, cx);
                }
                InputEvent::Change | InputEvent::Focus | InputEvent::Blur => cx.notify(),
            });

        let artist_search_songs = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("artist.search_songs_placeholder"))
                .clean_on_escape()
        });
        let artist_search_albums = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("artist.search_albums_placeholder"))
                .clean_on_escape()
        });
        let artist_search_mvs = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("artist.search_mvs_placeholder"))
                .clean_on_escape()
        });
        let artist_songs_subscription =
            artist_search_subscription(&artist_search_songs, ArtistTab::Songs, window, cx);
        let artist_albums_subscription =
            artist_search_subscription(&artist_search_albums, ArtistTab::Albums, window, cx);
        let artist_mvs_subscription =
            artist_search_subscription(&artist_search_mvs, ArtistTab::Mvs, window, cx);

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
        let locale_choice = stored.locale;
        let desktop_lyrics_startup = stored.desktop_lyrics_startup;
        let immersive_view_mode = stored.immersive_view_mode;
        let theme_choice = stored.theme;
        let tray_theme_choice = stored.tray_theme;
        let load_more_on_scroll = stored.load_more_on_scroll;
        let audio_quality = stored.audio_quality;
        let window_radius = stored.window_radius;
        let saved_booleans = stored.booleans;
        let output_device = stored.output_device;
        let close_preference = CloseAction::load();

        let create_playlist_subscription =
            cx.subscribe_in(&new_playlist_input, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_new_playlist(cx);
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
            let size = metrics::window_content_size(window);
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
        host.send_command(PlayerControllerCommand::SetOutputDevice {
            device: (!output_device.is_empty()).then(|| output_device.clone()),
        });

        let mut view = Self {
            query,
            artist_search_songs,
            artist_search_albums,
            artist_search_mvs,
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
            add_to_playlist: None,
            add_to_playlist_load_task: Task::ready(()),
            add_to_playlist_submit_task: Task::ready(()),
            add_to_playlist_token: 0,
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
                login_inputs: None,
                user_menu_open: false,
                logout_confirm_open: false,
                qr_task: Task::ready(()),
                login_task: Task::ready(()),
                captcha_task: Task::ready(()),
                restore_task: Task::ready(()),
            },
            playback_generation: 0,
            collection_play_pending: None,
            collection_play_request: 0,
            home_recent_request: 0,
            queue_songs: HashMap::new(),
            queue_song_pending: HashSet::new(),
            queue_song_attempted: HashSet::new(),
            queue_song_retry_after: HashMap::new(),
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
                current_favorite: false,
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
            charts: ChartsState::default(),
            chart_detail: ChartDetailState::default(),
            new_releases: NewReleasesState::default(),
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
            sidebar_measure_cache: RefCell::new(sidebar::SidebarMeasureCache::default()),
            player_text_widths: RefCell::new(player::PlayerTextWidths::default()),
            titlebar_user_name_width: RefCell::new(component::text::TextWidthMemo::default()),
            cover_tint_urls: RefCell::new(None),
            cover_tint_cache: RefCell::new(None),
            immersive_copy: RefCell::new(immersive::ImmersiveCopyCache::default()),
            selected_song_id: None,
            router: Router::new(),
            detail_cache: detail_cache::DetailCache::new(),
            active_detail: None,
            pending_scroll_restore: None,
            scroll_restore_token: 0,
            settings_ui: SettingsUiState {
                settings: saved_booleans,
                desktop_lyrics_startup,
                immersive_view_mode,
                theme_choice,
                locale_choice,
                tray_theme_choice,
                applied_dark: None,
                applied_system_dark: None,
                controls: None,
                audio_devices: Vec::new(),
                audio_devices_loaded: false,
                audio_devices_loading: false,
                audio_devices_pending_apply: false,
                audio_devices_task: gpui::Task::ready(()),
                output_device,
                load_more_on_scroll,
                audio_quality,
                window_radius,
                close_preference,
                update_checking: false,
                update_latest: None,
            },
            sidebar_settled_width: 0.0,
            sidebar_motion_active: false,
            frame_region_layout: None,
            observed_viewport: metrics::window_content_size(window),
            smooth_scroll,
            shared,
            service,
            focus_handle,
            progress,
            player_progress,
            volume_control,
            immersive_transition,
            immersive_lyrics,
            immersive_progress,
            immersive_volume,
            immersive_compact_view: immersive::ImmersiveCompactView::Lyrics,
            immersive_compact_mode: false,
            immersive_compact_transition_epoch: 0,
            immersive_compact_session_open: false,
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
            auto_reload_lyric_attempted: HashSet::new(),
            _subscriptions: vec![
                subscription,
                artist_songs_subscription,
                artist_albums_subscription,
                artist_mvs_subscription,
                create_playlist_subscription,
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

    /// 首次进入设置页时创建设置控件与订阅；之后只在 `Option` 上做一次检查。
    ///
    /// 所有初始选中值都从 `SettingsUiState` 的纯数据字段派生（这些字段启动时
    /// 仍从 `StoredSettings` 加载并负责持久化），因此延迟创建不会丢失已保存偏好。
    pub(super) fn ensure_settings_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_ui.controls.is_some() {
            return;
        }
        let theme_choice = self.settings_ui.theme_choice;
        let tray_theme_choice = self.settings_ui.tray_theme_choice;
        let locale_choice = self.settings_ui.locale_choice;
        let desktop_lyrics_startup = self.settings_ui.desktop_lyrics_startup;
        let immersive_view_mode = self.settings_ui.immersive_view_mode;
        let load_more_on_scroll = self.settings_ui.load_more_on_scroll;
        let audio_quality = self.settings_ui.audio_quality;
        let window_radius = self.settings_ui.window_radius;
        let close_preference = self.settings_ui.close_preference;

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
        let desktop_lyrics_startup_select = select_choices(
            desktop_lyrics_startup_items(),
            desktop_lyrics_startup.index(),
            window,
            cx,
        );
        let immersive_view_mode_select = select_choices(
            immersive_view_mode_items(),
            immersive_view_mode.index(),
            window,
            cx,
        );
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
        let load_more_select = select_choices(
            load_more_items(),
            load_more_index(load_more_on_scroll),
            window,
            cx,
        );
        let audio_quality_select =
            select_choices(audio_quality_items(), audio_quality.index(), window, cx);
        let transparency_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(100.0)
                .step(1.0)
                .default_value(100.0 - reyalpcisum_desktop_lyrics::opacity() as f32)
        });
        let window_radius_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(window_rounding::MAX_WINDOW_RADIUS as f32)
                .step(1.0)
                .default_value(window_radius as f32)
        });
        let base_color_picker = cx.new(|cx| {
            ColorPickerState::new(window, cx)
                .default_value(rgba_to_hsla(reyalpcisum_desktop_lyrics::base_color()))
        });
        let active_color_picker = cx.new(|cx| {
            ColorPickerState::new(window, cx)
                .default_value(rgba_to_hsla(reyalpcisum_desktop_lyrics::active_color()))
        });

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
        let tray_theme_subscription = cx.subscribe(
            &tray_theme_select,
            |this, _, event: &SelectEvent<SearchableVec<i18n::ChoiceItem<ThemeChoice>>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    let choice = *value;
                    this.settings_ui.tray_theme_choice = choice;
                    this.save_settings();
                    this.host.tray_set_theme(choice);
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
        let desktop_lyrics_startup_subscription = cx.subscribe(
            &desktop_lyrics_startup_select,
            |this,
             _,
             event: &SelectEvent<SearchableVec<i18n::ChoiceItem<DesktopLyricsStartup>>>,
             cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    this.settings_ui.desktop_lyrics_startup = *value;
                    this.save_settings();
                    cx.notify();
                }
            },
        );
        let immersive_view_mode_subscription = cx.subscribe(
            &immersive_view_mode_select,
            |this,
             _,
             event: &SelectEvent<SearchableVec<i18n::ChoiceItem<ImmersiveViewMode>>>,
             cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    this.settings_ui.immersive_view_mode = *value;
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
                    this.sidebar_measure_cache.borrow_mut().invalidate_fixed();
                    this.search.song_views = RefCell::new(None);
                    this.search.album_views = RefCell::new(None);
                    this.search.playlist_views = RefCell::new(None);
                    i18n::switch(choice, cx);
                    this.sync_locale_placeholders(window, cx);
                    this.host.tray_refresh_labels();
                }
            },
        );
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
        let window_radius_subscription = cx.subscribe_in(
            &window_radius_slider,
            window,
            |this, _, event: &SliderEvent, window, cx| {
                let radius = match event {
                    SliderEvent::Change(value) | SliderEvent::Release(value) => value
                        .end()
                        .round()
                        .clamp(0.0, window_rounding::MAX_WINDOW_RADIUS as f32)
                        as u16,
                };
                this.settings_ui.window_radius = radius;
                this.save_settings();
                window.set_window_corner_radius(Some(px(radius as f32)));
                cx.notify();
            },
        );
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
                    this.host
                        .send_command(PlayerControllerCommand::SetOutputDevice { device });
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

        self.settings_ui.controls = Some(SettingsPageControls {
            theme_select,
            tray_theme_select,
            lyrics_theme_select,
            close_action_select,
            desktop_lyrics_startup_select,
            immersive_view_mode_select,
            output_device_select,
            locale_select,
            load_more_select,
            audio_quality_select,
            transparency_slider,
            window_radius_slider,
            base_color_picker,
            active_color_picker,
            _subscriptions: vec![
                theme_subscription,
                tray_theme_subscription,
                lyrics_theme_subscription,
                close_action_subscription,
                desktop_lyrics_startup_subscription,
                immersive_view_mode_subscription,
                locale_subscription,
                transparency_subscription,
                window_radius_subscription,
                base_color_subscription,
                active_color_subscription,
                output_device_subscription,
                load_more_subscription,
                audio_quality_subscription,
            ],
        });
    }

    /// 首次进入登录页时创建输入框与回车订阅；创建时使用当前语言占位符。
    pub(super) fn ensure_login_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.auth.login_inputs.is_some() {
            return;
        }
        let account =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("login.account_placeholder")));
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("login.password"))
                .masked(true)
        });
        let code =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("login.verification_code")));
        let login_subscription = cx.subscribe_in(&password, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit_login(cx);
            }
        });
        let login_code_subscription = cx.subscribe_in(&code, window, |this, _, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && this.auth.phone_code_mode {
                this.submit_login(cx);
            }
        });
        self.auth.login_inputs = Some(LoginInputs {
            account,
            password,
            code,
            _subscriptions: vec![login_subscription, login_code_subscription],
        });
    }

    /// 关闭询问框返回的“记住选择”也写回设置页下拉框；控件未创建时只更新数据，
    /// 首次进入设置页会按该数据设置初始选中项。
    pub(crate) fn apply_close_preference(
        &mut self,
        preference: CloseAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_ui.close_preference = preference;
        if let Some(controls) = self.settings_ui.controls.as_ref() {
            controls.close_action_select.update(cx, |state, cx| {
                state.set_selected_value(&preference, window, cx)
            });
        }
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
        self.host.send_command(PlayerControllerCommand::Stop);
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
                self.router.current().playlist_kind() == CollectionKind::Playlist
                    && matches!(self.playlist_detail.similar_state, HomeLoadState::Idle)
            }
            LazySection::AlbumRelated => {
                self.router.current().playlist_kind() == CollectionKind::Album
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
                if self.router.current().playlist_kind() != CollectionKind::Playlist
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
                if self.router.current().playlist_kind() != CollectionKind::Album
                    || !matches!(self.playlist_detail.detail_state, HomeLoadState::Ready)
                {
                    return;
                }
                let artist_id = self.album_detail.meta.artist_id;
                let album_id = self.router.current().playlist_id().unwrap_or(0);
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
        if self.router.current().playlist_kind() != CollectionKind::Album
            || !self.auth.auth_state.is_signed_in()
        {
            self.show_preview_toast(t!("album.sign_in_save").to_string(), cx);
            return;
        }
        let Some(id) = self.router.current().playlist_id() else {
            return;
        };
        let subscribe = !self.is_album_saved(id);
        let service = self.service.clone();
        self.tasks.album_favorite_task = cx.spawn(async move |view, cx| {
            let result =
                offload_request(async move { service.subscribe_album(id, subscribe).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.router.current().playlist_id() != Some(id)
                    || this.router.current().playlist_kind() != CollectionKind::Album
                {
                    return;
                }
                match result {
                    Ok(()) => {
                        this.invalidate_detail_cache(detail_cache::DetailKey::Album(id));
                        if subscribe {
                            let album = CatalogAlbum {
                                id,
                                name: if this.album_detail.meta.name.is_empty() {
                                    this.router.current().playlist_name().to_string()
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
                                    this.router.current().playlist_cover().to_string()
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
        let Some(id) = self.router.current().playlist_id() else {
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
                    || this.router.current().playlist_id() != Some(id)
                    || this.router.current().playlist_kind() != CollectionKind::Playlist
                {
                    return;
                }
                match result {
                    Ok(()) => {
                        this.invalidate_detail_cache(detail_cache::DetailKey::Playlist(id));
                        if let Some(uid) = this.home.user.as_ref().map(|user| user.uid) {
                            this.invalidate_detail_cache(detail_cache::DetailKey::User(uid));
                        }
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
                                let name = this.router.current().playlist_name().to_string();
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
                        match target {
                            FollowTarget::Artist(id) => {
                                this.invalidate_detail_cache(detail_cache::DetailKey::Artist(id));
                            }
                            FollowTarget::User(uid) => {
                                this.detail_cache.invalidate_user_relationship(uid);
                                if let Some(viewer) = this.home.user.as_ref().map(|user| user.uid) {
                                    if viewer != uid {
                                        this.invalidate_detail_cache(
                                            detail_cache::DetailKey::User(viewer),
                                        );
                                    }
                                }
                            }
                        }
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

    /// 封面卡播放徽标：返回正在播放或即将开始播放的合集身份。
    ///
    /// 详情请求还没返回时优先返回 pending，让用户点击后立刻看到暂停图标；
    /// 加载阶段也保持暂停，避免从旧状态切到新队列时图标闪回三角。
    pub(super) fn playing_collection(&self, cx: &App) -> Option<CollectionIdentity> {
        if let Some(pending) = self.collection_play_pending {
            return Some(pending);
        }
        self.shared.read(cx).player().active_playing_collection()
    }

    pub(super) fn is_collection_playing(&self, kind: CollectionKind, id: u64, cx: &App) -> bool {
        self.playing_collection(cx) == Some(CollectionIdentity { kind, id })
    }

    /// 封面卡播放徽标：载入合集完整曲目，并按详情页的方式从第一首开始播放。
    pub(super) fn play_collection_from_card(
        &mut self,
        collection: CollectionRef,
        cx: &mut Context<Self>,
    ) {
        let (kind, id) = (collection.kind, collection.id);
        let key = CollectionIdentity { kind, id };
        // 同一合集加载中：忽略重复点击，避免重复请求详情。
        if self.collection_play_pending == Some(key) {
            return;
        }
        // 同一合集已在播放：只切换暂停/恢复，不重载详情、不从头播放。
        // Loading 阶段忽略重复点击；Ended/Idle/Failed 则继续走下面的重新载入，
        // 保证专辑播完后再次点击从第一首开始，而不是续播最后一首。
        let same_collection_action = {
            let player = self.shared.read(cx).player();
            let same = player.playing_collection() == Some(key);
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
                        let shuffle = this.shared.read(cx).player().shuffle();
                        this.play_ids_from_with_shuffle_and_collection(
                            ids,
                            first_id,
                            Vec::new(),
                            shuffle,
                            Some(key),
                            Some(RepeatMode::All),
                            cx,
                        );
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

    /// 从列表的完整 ID 顺序开始播放；保留整张列表并自动切换为列表循环。
    fn play_ids_from(
        &mut self,
        ids: Vec<u64>,
        start_song_id: u64,
        known: Vec<Song>,
        cx: &mut Context<Self>,
    ) {
        let shuffle = self.shared.read(cx).player().shuffle();
        self.play_ids_from_with_shuffle_and_collection(
            ids,
            start_song_id,
            known,
            shuffle,
            None,
            Some(RepeatMode::All),
            cx,
        );
    }

    /// 显式随机播放按钮的入口：保留完整列表与随机顺序，但不覆盖当前循环模式。
    /// 点击曲不在列表中时退回只播放它自己。
    fn play_ids_from_with_shuffle(
        &mut self,
        ids: Vec<u64>,
        start_song_id: u64,
        known: Vec<Song>,
        shuffle: bool,
        cx: &mut Context<Self>,
    ) {
        self.play_ids_from_with_shuffle_and_collection(
            ids,
            start_song_id,
            known,
            shuffle,
            None,
            None,
            cx,
        );
    }

    /// 从列表开始播放并同步合集身份；`None` 表示其他入口开始新播放，必须清除旧合集。
    #[allow(clippy::too_many_arguments)]
    fn play_ids_from_with_shuffle_and_collection(
        &mut self,
        ids: Vec<u64>,
        start_song_id: u64,
        known: Vec<Song>,
        shuffle: bool,
        collection: Option<CollectionIdentity>,
        repeat: Option<RepeatMode>,
        cx: &mut Context<Self>,
    ) {
        // UI 先本地投影，避免等待 service 回推的一帧内徽标闪回；service 仍是权威来源。
        self.shared.update(cx, |shared, _| {
            shared.set_playing_collection(collection);
        });
        // 随机与非随机都保留完整列表；随机时由控制器把起点排到播放顺序首位。
        let song_ids = if ids.contains(&start_song_id) {
            ids
        } else {
            vec![start_song_id]
        };
        self.selected_song_id = Some(start_song_id);
        self.sync_favorite(Some(start_song_id));
        let queue_ids: HashSet<u64> = song_ids.iter().copied().collect();
        for song in known {
            if queue_ids.contains(&song.id()) {
                self.queue_songs.insert(song.id(), song);
            }
        }
        // 队列详情可能补全专辑/封面，队列行的展示缓存必须失效。
        self.song_row_cache.clear();
        // 新一轮列表播放允许重新尝试上一轮失败的详情请求。
        self.queue_song_attempted
            .retain(|id| !queue_ids.contains(id));
        self.queue_song_retry_after.clear();
        self.tasks.queue_song_retry_task = None;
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
        let command = PlayerControllerCommand::PlayQueueAt {
            song_ids,
            start_song_id,
            start_source,
            start_track,
            shuffle,
            repeat,
        };
        if let Some(collection) = collection {
            self.host.play_collection(collection, command);
        } else {
            self.send_command(command);
        }
        cx.notify();
    }

    /// 把当前曲的喜欢状态同步给桌面歌词与系统托盘；播放条与沉浸页直接读取缓存字段。
    pub(crate) fn sync_favorite(&mut self, song_id: Option<u64>) {
        let liked = self.liked.refresh_current_favorite(song_id);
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

    /// 当前播放队列是否由 Discover Hero 列表启动。
    ///
    /// Hero 不是歌单/专辑合集，没有 `CollectionIdentity`；这里用权威队列集合
    /// 与当前 Hero 曲目集合比对，刷新 Hero 或队列被改动后会自动失效。
    pub(super) fn is_discover_hero_active(&self, cx: &App) -> bool {
        if self.discover.hero_id_set.is_empty() || self.collection_play_pending.is_some() {
            return false;
        }
        discover_hero_queue_matches(self.shared.read(cx).player(), &self.discover.hero_id_set)
    }

    pub(super) fn is_discover_hero_playing(&self, cx: &App) -> bool {
        self.is_discover_hero_active(cx) && {
            let state = self.shared.read(cx).player().state();
            state.is_playing() || matches!(state, PlaybackState::Loading)
        }
    }

    pub(crate) fn toggle_discover_hero_playback(&mut self, cx: &mut Context<Self>) {
        enum Action {
            Toggle,
            Ignore,
            Start,
        }

        if self.discover.hero_songs.is_empty() {
            return;
        }
        let active = self.is_discover_hero_active(cx);
        let action = {
            let player = self.shared.read(cx).player();
            if active && player.song_id().is_some() {
                match player.state() {
                    PlaybackState::Playing | PlaybackState::Paused => Action::Toggle,
                    PlaybackState::Loading => Action::Ignore,
                    _ => Action::Start,
                }
            } else {
                Action::Start
            }
        };
        match action {
            Action::Toggle => self.toggle_playback(cx),
            Action::Ignore => {}
            Action::Start => self.play_all_discover(cx),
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

    /// 喜欢列表「随机播放」：从完整喜欢 ID 列表取起点，整份列表洗牌入队。
    pub(crate) fn play_liked_shuffled(&mut self, cx: &mut Context<Self>) {
        let ids = if self.liked.song_ids.is_empty() {
            self.liked.songs.iter().map(Song::id).collect::<Vec<u64>>()
        } else {
            self.liked.song_ids.clone()
        };
        if ids.is_empty() {
            return;
        }
        let elapsed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let start = ids[(elapsed % ids.len() as u128) as usize];
        let known = self.liked.songs.clone();
        self.play_ids_from_with_shuffle(ids, start, known, true, cx);
    }

    pub(crate) fn play_playlist_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let ids = self.playlist_detail.song_ids.clone();
        let known = self.playlist_detail.songs.clone();
        self.play_ids_from(ids, song_id, known, cx);
    }

    /// 榜单详情点击行：队列为完整榜单 ID 列表，从点击曲开始。
    pub(crate) fn play_chart_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let ids = if self.chart_detail.song_ids.is_empty() {
            self.chart_detail.songs.iter().map(Song::id).collect()
        } else {
            self.chart_detail.song_ids.clone()
        };
        let known = self.chart_detail.songs.clone();
        self.play_ids_from(ids, song_id, known, cx);
    }

    /// 榜单详情「播放全部」：从完整榜单曲目的第一首开始播放。
    pub(crate) fn play_all_chart(&mut self, cx: &mut Context<Self>) {
        let Some(first) = self
            .chart_detail
            .song_ids
            .first()
            .copied()
            .or_else(|| self.chart_detail.songs.first().map(Song::id))
        else {
            return;
        };
        let ids = if self.chart_detail.song_ids.is_empty() {
            self.chart_detail.songs.iter().map(Song::id).collect()
        } else {
            self.chart_detail.song_ids.clone()
        };
        let known = self.chart_detail.songs.clone();
        self.play_ids_from(ids, first, known, cx);
    }

    /// 艺人页点击行：队列为已加载的热门歌曲顺序。
    pub(crate) fn play_artist_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.artist.songs.iter().map(Song::id).collect();
        let known = self.artist.songs.clone();
        self.play_ids_from(ids, song_id, known, cx);
    }

    /// 新发行页点击新歌行：队列为已加载的新歌顺序。
    pub(crate) fn play_new_releases_song(&mut self, song_id: u64, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.new_releases.songs.iter().map(Song::id).collect();
        let known = self.new_releases.songs.clone();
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
        // 综合搜索首屏只有已加载条数与 `more`（`count == cursor`）：还有更多时
        // 补页上限按既有 300 条目标走；已通过单分类补页拿到真实总数时沿用该总数。
        let song_count = if self.search.song_has_more
            && (self.search.song_cursor as u64) >= self.search.song_count
        {
            SEARCH_QUEUE_BACKFILL_MAX as u64
        } else {
            self.search.song_count
        };
        self.play_ids_from(ids, song_id, known, cx);
        let generation = self.playback_generation;
        self.spawn_search_queue_backfill(query, offset, song_count, generation, cx);
    }

    /// 把首屏之后的搜索结果逐页追加到队列；新列表播放会让旧任务因代际不符停止。
    fn spawn_search_queue_backfill(
        &mut self,
        query: String,
        mut offset: u32,
        mut song_count: u64,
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
                            let total = result.song_count;
                            let has_more = result.song_has_more;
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
                            // 单分类响应带真实总数：收紧补页上限，避免到末尾后再发一次空页请求。
                            if total > 0 {
                                song_count = song_count.min(total);
                            }
                            let next = offset.saturating_add(added);
                            next_offset = (has_more != Some(false)
                                && (next as u64)
                                    < song_count.min(SEARCH_QUEUE_BACKFILL_MAX as u64))
                            .then_some(next);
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
                        if let Some(favorite_id) = this.catalog.favorite_playlist_id {
                            this.invalidate_detail_cache(detail_cache::DetailKey::Playlist(
                                favorite_id,
                            ));
                            this.detail_cache.invalidate_user_playlist_refs(favorite_id);
                            if let Some(uid) = this.home.user.as_ref().map(|user| user.uid) {
                                this.invalidate_detail_cache(detail_cache::DetailKey::User(uid));
                            }
                        }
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
                            && this.router.page() == NavPage::Playlist
                            && this.router.current().playlist_id()
                                == this.catalog.favorite_playlist_id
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

    /// 心动模式：会话内开启/关闭，不改变随机与循环模式。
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
            self.host.set_heartbeat(None);
            self.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
            return;
        }
        let Some(uid) = self.home.user.as_ref().map(|user| user.uid) else {
            self.host.set_heartbeat(None);
            self.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
            return;
        };
        let (song_id, saved_queue, was_shuffled) = {
            let player = self.shared.read(cx).player();
            let Some(song_id) = player.song_id() else {
                self.host.set_heartbeat(None);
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
                    this.host.set_heartbeat(None);
                    this.show_preview_toast(t!("player.heartbeat_interrupted").to_string(), cx);
                    cx.notify();
                    return;
                }
                match result {
                    Ok((playlist_id, songs)) => {
                        if songs.is_empty() {
                            this.heartbeat.state = HeartbeatState::Off;
                            this.host.set_heartbeat(None);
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
                        this.shared.update(cx, |shared, _| {
                            shared.set_playing_collection(None);
                        });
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
                        // 续拉状态必须在 ReorderQueue 之后同步，service 才能看到新队列。
                        this.host.set_heartbeat(Some(playlist_id));
                        this.show_preview_toast(t!("player.heartbeat_on").to_string(), cx);
                    }
                    Err(HeartbeatFailure::NoFavoritePlaylist) => {
                        this.heartbeat.state = HeartbeatState::Off;
                        this.host.set_heartbeat(None);
                        this.show_preview_toast(
                            t!("player.heartbeat_no_favorite_playlist").to_string(),
                            cx,
                        );
                    }
                    Err(HeartbeatFailure::Service(ServiceError::AuthRequired(_))) => {
                        this.heartbeat.state = HeartbeatState::Off;
                        this.host.set_heartbeat(None);
                        this.invalidate_session();
                        this.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
                    }
                    Err(HeartbeatFailure::Service(ServiceError::Api { code: 301, .. })) => {
                        this.heartbeat.state = HeartbeatState::Off;
                        this.host.set_heartbeat(None);
                        this.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
                    }
                    Err(HeartbeatFailure::Service(error)) => {
                        this.heartbeat.state = HeartbeatState::Off;
                        this.host.set_heartbeat(None);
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

    /// service 续拉成功：更新追踪队列，不改动 saved_queue 与开关状态。
    pub(super) fn apply_heartbeat_queue(&mut self, song_ids: Vec<u64>, cx: &mut Context<Self>) {
        if self.heartbeat.state != HeartbeatState::On {
            return;
        }
        self.heartbeat.queue = Some(song_ids);
        cx.notify();
    }

    /// service 续拉失败：关闭心动模式，复用既有提示与鉴权失效逻辑。
    pub(super) fn apply_heartbeat_failed(
        &mut self,
        kind: HeartbeatFailureKind,
        message: String,
        cx: &mut Context<Self>,
    ) {
        if self.heartbeat.state != HeartbeatState::On {
            return;
        }
        self.heartbeat.revision = self.heartbeat.revision.wrapping_add(1);
        self.heartbeat.state = HeartbeatState::Off;
        self.heartbeat.saved_queue = None;
        self.heartbeat.queue = None;
        match kind {
            HeartbeatFailureKind::Empty => {
                self.show_preview_toast(t!("player.heartbeat_empty").to_string(), cx);
            }
            HeartbeatFailureKind::AuthRequired => {
                self.invalidate_session();
                self.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
            }
            HeartbeatFailureKind::Api301 => {
                self.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
            }
            HeartbeatFailureKind::Other => {
                eprintln!("Heartbeat extension failed: {message}");
                self.show_preview_toast(
                    t!("player.heartbeat_failed", error = message).to_string(),
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// 关闭心动模式：队列仍属于本次心动会话时恢复开启前的快照；
    /// 被其他播放操作整条替换过则放弃恢复，避免旧队列覆盖新队列。
    fn disable_heartbeat(&mut self, cx: &mut Context<Self>) {
        let expected = self.heartbeat.queue.take();
        let saved = self.heartbeat.saved_queue.take();
        self.heartbeat.revision = self.heartbeat.revision.wrapping_add(1);
        self.heartbeat.state = HeartbeatState::Off;
        self.host.set_heartbeat(None);
        // 关闭心动模式会恢复或替换整条队列，封面卡合集身份不能跨会话保留。
        self.shared.update(cx, |shared, _| {
            shared.set_playing_collection(None);
        });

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
                        self.send_command(PlayerControllerCommand::PlayQueueAt {
                            song_ids: saved,
                            start_song_id: current,
                            start_source: None,
                            start_track: None,
                            shuffle: false,
                            repeat: None,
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

    /// 清空所有账号相关数据，并让进行中的请求因 revision 失效。
    pub(crate) fn clear_account_data(&mut self) {
        // 让仍在飞行的首页/搜索结果失效，否则旧响应会把已退出的账号状态带回来。
        self.home.reset();
        self.search.reset();
        self.library.reset();
        self.liked.reset();
        // 账号切换后立即清掉桌面歌词喜欢态；UI 从已清空的集合派生。
        self.host.set_liked(false);
        self.albums_revision += 1;
        self.discover.reset();
        self.new_releases.reset();
        self.catalog.reset();
        self.heartbeat.reset();
        self.host.set_heartbeat(None);
        // 退出账号后不再需要推荐结果，取消仍在飞行的请求。
        self.tasks.playlist_similar_task = Task::ready(());
        self.tasks.album_related_task = Task::ready(());
        self.library_albums.clear();
        self.library_albums_state = HomeLoadState::Idle;
        self.router.reset(View::Home);
        // 账号切换/退出：清掉详情返回缓存与滚动恢复，避免带回旧账号页面。
        self.detail_cache.clear();
        self.active_detail = None;
        self.clear_scroll_restore();
        self.playlist_detail.reset();
        self.album_detail.reset();
        self.playlist_edit = None;
        self.playlist_edit_loading = false;
        self.playlist_edit_task = Task::ready(());
        self.playlist_delete = None;
        self.playlist_delete_task = Task::ready(());
        self.add_to_playlist = None;
        self.add_to_playlist_load_task = Task::ready(());
        self.add_to_playlist_submit_task = Task::ready(());
        self.add_to_playlist_token = self.add_to_playlist_token.wrapping_add(1);
        self.description_dialog = DescriptionDialog::Closed;
        // 艺人公开资料可以保留，但关注状态与搜索关键词必须清空，并让旧请求失效。
        self.artist.revision = self.artist.revision.wrapping_add(1);
        self.artist.meta.followed = false;
        self.artist.clear_search();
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
    /// 账号相关 mutation 成功后让受影响详情缓存失效；推进代数可取消在飞刷新。
    fn invalidate_detail_cache(&mut self, key: detail_cache::DetailKey) {
        self.detail_cache.invalidate(key);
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

    /// 所有页面跳转共用：历史入栈后应用路由并触发首屏加载。
    pub(crate) fn push_view(&mut self, next: View, cx: &mut Context<Self>) {
        if !self.router.push(next) {
            return;
        }
        let current = self.router.current().clone();
        self.enter_view(&current, cx);
    }

    /// 进入艺人详情页；头像为空时由详情接口补齐。
    pub(super) fn go_to_artist(&mut self, artist: ArtistRef, cx: &mut Context<Self>) {
        self.push_view(View::Artist(artist), cx);
    }

    /// 进入普通用户详情页；昵称与头像只用于跳转瞬间占位。
    pub(super) fn go_to_user(&mut self, user: UserRef, cx: &mut Context<Self>) {
        self.push_view(View::User(user), cx);
    }

    /// 应用路由并触发该页面的首屏加载；普通跳转与历史前进/后退共用。
    ///
    /// 离开详情页前先写入有界返回缓存；再次进入命中时立即恢复快照并后台刷新。
    fn enter_view(&mut self, view: &View, cx: &mut Context<Self>) {
        self.reset_load_more_notices();
        self.clear_scroll_restore();
        // 页面切换后旧页面的程序化滚动不能继续作用到新页面。
        self.smooth_scroll.update(cx, |smooth, _| {
            smooth.cancel_animation("app-content");
        });
        let next_key = detail_key_for_view(view);
        if let Some(active) = self.active_detail {
            if Some(active) != next_key {
                self.save_detail_snapshot(active);
                self.active_detail = None;
            }
        }
        match view {
            View::Playlist(_) | View::Artist(_) | View::User(_) => {
                let key = next_key.expect("detail view always has a detail key");
                self.active_detail = Some(key);
                if let Some(snapshot) = self.detail_cache.take(key) {
                    self.restore_detail_snapshot(key, snapshot, cx);
                    match key {
                        detail_cache::DetailKey::Playlist(_)
                        | detail_cache::DetailKey::Album(_) => self.refresh_playlist_cached(cx),
                        detail_cache::DetailKey::Artist(_) => self.refresh_artist_cached(cx),
                        detail_cache::DetailKey::User(_) => self.refresh_user_cached(cx),
                    }
                } else {
                    match key {
                        detail_cache::DetailKey::Playlist(_)
                        | detail_cache::DetailKey::Album(_) => self.load_playlist(cx),
                        detail_cache::DetailKey::Artist(_) => self.load_artist(cx),
                        detail_cache::DetailKey::User(_) => self.load_user(cx),
                    }
                }
            }
            View::Discover if matches!(self.discover.hero_state, HomeLoadState::Idle) => {
                self.load_discover(cx);
            }
            View::Charts if matches!(self.charts.state, HomeLoadState::Idle) => {
                self.load_charts(cx);
            }
            View::Chart(_) => {
                self.load_chart_detail(cx);
            }
            View::NewReleases => self.ensure_new_releases_tab(cx),
            View::PlaylistSquare => {
                self.square.reset_filter();
                self.load_square(cx);
            }
            View::RecentlyPlayed if matches!(self.library.songs_state, HomeLoadState::Idle) => {
                self.load_library(cx);
            }
            _ => {}
        }
        cx.notify();
    }

    /// 取消尚未执行的滚动恢复（切页或账号清理时避免旧回调作用到新页面）。
    fn clear_scroll_restore(&mut self) {
        self.scroll_restore_token = self.scroll_restore_token.wrapping_add(1);
        self.pending_scroll_restore = None;
    }

    /// 命中缓存后立即恢复到底部布局，再在下一帧按真实最大偏移夹取并同步锚点。
    fn request_detail_scroll_restore(&mut self, y: f32, cx: &mut Context<Self>) {
        let y = if y.is_finite() { y } else { 0.0 };
        self.scroll_restore_token = self.scroll_restore_token.wrapping_add(1);
        let token = self.scroll_restore_token;
        self.pending_scroll_restore = Some(PendingScrollRestore { y, token });
        self.scroll.content_scroll.set_offset(point(px(0.0), px(y)));
        self.smooth_scroll.update(cx, |smooth, _| {
            smooth.cancel_animation("app-content");
            smooth.anchor_page_scroll(px(y));
        });
    }

    fn settled_state(state: HomeLoadState) -> HomeLoadState {
        match state {
            HomeLoadState::Loading => HomeLoadState::Idle,
            other => other,
        }
    }

    /// 离开详情页时把就绪状态移入快照（不额外克隆），并释放原状态内存。
    /// 未就绪或超过单页上限时不缓存，下次仍按普通加载处理。
    fn save_detail_snapshot(&mut self, key: detail_cache::DetailKey) {
        let scroll_y = self.scroll.content_scroll.offset().y.as_f32();
        match key {
            detail_cache::DetailKey::Playlist(_) | detail_cache::DetailKey::Album(_) => {
                if !matches!(self.playlist_detail.detail_state, HomeLoadState::Ready) {
                    return;
                }
                let weight = detail_cache::collection_weight(
                    self.playlist_detail.songs.len(),
                    self.playlist_detail.similar_songs.len(),
                    self.album_detail.similar.len(),
                    self.playlist_detail.song_ids.len(),
                    self.album_detail.meta.song_ids.len(),
                );
                if weight > detail_cache::MAX_DETAIL_SNAPSHOT_ITEMS {
                    // 超大详情页跳过完整快照，并清掉隐藏状态避免常驻内存。
                    self.tasks.playlist_task = Task::ready(());
                    self.tasks.playlist_similar_task = Task::ready(());
                    self.tasks.album_related_task = Task::ready(());
                    self.playlist_detail.reset();
                    self.album_detail.reset();
                    return;
                }
                let similar_state = Self::settled_state(std::mem::replace(
                    &mut self.playlist_detail.similar_state,
                    HomeLoadState::Idle,
                ));
                let album_similar_state = Self::settled_state(std::mem::replace(
                    &mut self.album_detail.similar_state,
                    HomeLoadState::Idle,
                ));
                let snapshot = detail_cache::CollectionSnapshot {
                    meta: std::mem::take(&mut self.playlist_detail.meta),
                    album_meta: std::mem::take(&mut self.album_detail.meta),
                    album_dynamic: self.album_detail.dynamic.take(),
                    songs: std::mem::take(&mut self.playlist_detail.songs),
                    song_ids: std::mem::take(&mut self.playlist_detail.song_ids),
                    similar_songs: std::mem::take(&mut self.playlist_detail.similar_songs),
                    similar_state,
                    album_similar: std::mem::take(&mut self.album_detail.similar),
                    album_similar_state,
                    song_cursor: self.playlist_detail.song_cursor,
                    more_error: self.playlist_detail.more_error.take(),
                    end_notice: self.playlist_detail.end_notice,
                    visible: self.playlist_detail.visible,
                    scroll_y,
                };
                self.tasks.playlist_task = Task::ready(());
                self.tasks.playlist_similar_task = Task::ready(());
                self.tasks.album_related_task = Task::ready(());
                self.playlist_detail.reset();
                self.album_detail.reset();
                self.detail_cache
                    .insert(key, detail_cache::DetailSnapshot::Collection(snapshot));
            }
            detail_cache::DetailKey::Artist(_) => {
                if !matches!(self.artist.meta_state, HomeLoadState::Ready) {
                    return;
                }
                // 保留轻量公开资料与 tab，维持现有“返回同一艺人保留 tab”与账号清理语义。
                let retained_meta = self.artist.meta.clone();
                let retained_tab = self.artist.tab;
                let weight = detail_cache::artist_weight(
                    self.artist.songs.len(),
                    self.artist.albums.len(),
                    self.artist.mvs.len(),
                );
                if weight > detail_cache::MAX_DETAIL_SNAPSHOT_ITEMS {
                    self.tasks.artist_detail_task = Task::ready(());
                    self.tasks.artist_songs_task = Task::ready(());
                    self.tasks.artist_albums_task = Task::ready(());
                    self.tasks.artist_mvs_task = Task::ready(());
                    self.artist.reset();
                    self.artist.meta = retained_meta;
                    self.artist.tab = retained_tab;
                    return;
                }
                let songs_state = Self::settled_state(std::mem::replace(
                    &mut self.artist.songs_state,
                    HomeLoadState::Idle,
                ));
                let albums_state = Self::settled_state(std::mem::replace(
                    &mut self.artist.albums_state,
                    HomeLoadState::Idle,
                ));
                let mvs_state = Self::settled_state(std::mem::replace(
                    &mut self.artist.mvs_state,
                    HomeLoadState::Idle,
                ));
                let snapshot = detail_cache::ArtistSnapshot {
                    meta: retained_meta.clone(),
                    songs: std::mem::take(&mut self.artist.songs),
                    songs_state,
                    song_offset: self.artist.song_offset,
                    song_has_more: self.artist.song_has_more,
                    albums: std::mem::take(&mut self.artist.albums),
                    albums_state,
                    album_offset: self.artist.album_offset,
                    album_has_more: self.artist.album_has_more,
                    mvs: std::mem::take(&mut self.artist.mvs),
                    mvs_state,
                    mv_offset: self.artist.mv_offset,
                    mv_has_more: self.artist.mv_has_more,
                    tab: retained_tab,
                    scroll_y,
                };
                self.tasks.artist_detail_task = Task::ready(());
                self.tasks.artist_songs_task = Task::ready(());
                self.tasks.artist_albums_task = Task::ready(());
                self.tasks.artist_mvs_task = Task::ready(());
                self.artist.reset();
                self.artist.meta = retained_meta;
                self.artist.tab = retained_tab;
                self.detail_cache
                    .insert(key, detail_cache::DetailSnapshot::Artist(snapshot));
            }
            detail_cache::DetailKey::User(_) => {
                if !matches!(self.user.meta_state, HomeLoadState::Ready) {
                    return;
                }
                // 保留轻量公开资料与 tab；列表数据移入快照释放内存。
                let retained_meta = self.user.meta.clone();
                let retained_tab = self.user.tab;
                let weight = detail_cache::user_weight(
                    self.user.playlists.len(),
                    self.user.following.len(),
                    self.user.followers.len(),
                );
                if weight > detail_cache::MAX_DETAIL_SNAPSHOT_ITEMS {
                    self.tasks.user_detail_task = Task::ready(());
                    self.tasks.user_playlists_task = Task::ready(());
                    self.tasks.user_following_task = Task::ready(());
                    self.tasks.user_followers_task = Task::ready(());
                    self.user.reset();
                    self.user.meta = retained_meta;
                    self.user.tab = retained_tab;
                    return;
                }
                let playlists_state = Self::settled_state(std::mem::replace(
                    &mut self.user.playlists_state,
                    HomeLoadState::Idle,
                ));
                let following_state = Self::settled_state(std::mem::replace(
                    &mut self.user.following_state,
                    HomeLoadState::Idle,
                ));
                let followers_state = Self::settled_state(std::mem::replace(
                    &mut self.user.followers_state,
                    HomeLoadState::Idle,
                ));
                let snapshot = detail_cache::UserSnapshot {
                    meta: retained_meta.clone(),
                    playlists: std::mem::take(&mut self.user.playlists),
                    playlists_state,
                    playlist_offset: self.user.playlist_offset,
                    playlist_has_more: self.user.playlist_has_more,
                    following: std::mem::take(&mut self.user.following),
                    following_state,
                    following_private: self.user.following_private,
                    following_offset: self.user.following_offset,
                    following_has_more: self.user.following_has_more,
                    followers: std::mem::take(&mut self.user.followers),
                    followers_state,
                    followers_private: self.user.followers_private,
                    followers_offset: self.user.followers_offset,
                    followers_has_more: self.user.followers_has_more,
                    tab: retained_tab,
                    scroll_y,
                };
                self.tasks.user_detail_task = Task::ready(());
                self.tasks.user_playlists_task = Task::ready(());
                self.tasks.user_following_task = Task::ready(());
                self.tasks.user_followers_task = Task::ready(());
                self.user.reset();
                self.user.meta = retained_meta;
                self.user.tab = retained_tab;
                self.detail_cache
                    .insert(key, detail_cache::DetailSnapshot::User(snapshot));
            }
        }
    }

    /// 命中缓存：直接填充视图状态并恢复滚动；不触发 loading 态。
    fn restore_detail_snapshot(
        &mut self,
        key: detail_cache::DetailKey,
        snapshot: detail_cache::DetailSnapshot,
        cx: &mut Context<Self>,
    ) {
        match snapshot {
            detail_cache::DetailSnapshot::Collection(data) => {
                self.tasks.playlist_task = Task::ready(());
                self.tasks.playlist_similar_task = Task::ready(());
                self.tasks.album_related_task = Task::ready(());
                self.song_row_cache.clear();
                let revision = self.playlist_detail.revision.wrapping_add(1);
                self.playlist_detail = PlaylistDetailState {
                    songs: data.songs,
                    song_ids: data.song_ids,
                    similar_songs: data.similar_songs,
                    similar_state: data.similar_state,
                    meta: data.meta,
                    song_cursor: data.song_cursor,
                    more_loading: false,
                    more_error: data.more_error,
                    end_notice: data.end_notice,
                    last_scroll_load: None,
                    visible: data.visible,
                    detail_state: HomeLoadState::Ready,
                    revision,
                };
                self.album_detail = AlbumDetailState {
                    meta: data.album_meta,
                    dynamic: data.album_dynamic,
                    similar: data.album_similar,
                    similar_state: data.album_similar_state,
                };
                self.request_detail_scroll_restore(data.scroll_y, cx);
            }
            detail_cache::DetailSnapshot::Artist(data) => {
                self.tasks.artist_detail_task = Task::ready(());
                self.tasks.artist_songs_task = Task::ready(());
                self.tasks.artist_albums_task = Task::ready(());
                self.tasks.artist_mvs_task = Task::ready(());
                self.song_row_cache.clear();
                let revision = self.artist.revision.wrapping_add(1);
                self.artist = ArtistDetailState {
                    meta: data.meta,
                    meta_state: HomeLoadState::Ready,
                    songs: data.songs,
                    songs_state: data.songs_state,
                    song_offset: data.song_offset,
                    song_has_more: data.song_has_more,
                    songs_more_loading: false,
                    albums: data.albums,
                    albums_state: data.albums_state,
                    album_offset: data.album_offset,
                    album_has_more: data.album_has_more,
                    albums_more_loading: false,
                    mvs: data.mvs,
                    mvs_state: data.mvs_state,
                    mv_offset: data.mv_offset,
                    mv_has_more: data.mv_has_more,
                    mvs_more_loading: false,
                    tab: data.tab,
                    revision,
                    search: ArtistSearchState::new(),
                };
                self.request_detail_scroll_restore(data.scroll_y, cx);
            }
            detail_cache::DetailSnapshot::User(data) => {
                self.tasks.user_detail_task = Task::ready(());
                self.tasks.user_playlists_task = Task::ready(());
                self.tasks.user_following_task = Task::ready(());
                self.tasks.user_followers_task = Task::ready(());
                self.song_row_cache.clear();
                let revision = self.user.revision.wrapping_add(1);
                self.user = UserDetailState {
                    meta: data.meta,
                    meta_state: HomeLoadState::Ready,
                    playlists: data.playlists,
                    playlists_state: data.playlists_state,
                    playlist_offset: data.playlist_offset,
                    playlist_has_more: data.playlist_has_more,
                    playlists_more_loading: false,
                    following: data.following,
                    following_state: data.following_state,
                    following_private: data.following_private,
                    following_offset: data.following_offset,
                    following_has_more: data.following_has_more,
                    following_more_loading: false,
                    followers: data.followers,
                    followers_state: data.followers_state,
                    followers_private: data.followers_private,
                    followers_offset: data.followers_offset,
                    followers_has_more: data.followers_has_more,
                    followers_more_loading: false,
                    tab: data.tab,
                    revision,
                };
                self.request_detail_scroll_restore(data.scroll_y, cx);
            }
        }
        // 以 key 的类型为准恢复对应状态；快照类型与 key 始终同源。
        let _ = key;
    }

    pub(super) fn step_history(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(view) = self.router.step(delta).cloned() else {
            return;
        };
        self.enter_view(&view, cx);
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
                        if let Some(uid) = this.home.user.as_ref().map(|user| user.uid) {
                            this.invalidate_detail_cache(detail_cache::DetailKey::User(uid));
                        }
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
                        this.push_view(
                            View::Playlist(CollectionRef::playlist(
                                id,
                                name.clone(),
                                String::new(),
                            )),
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
        let detail_own = self.router.current().playlist_id() == Some(id)
            && self.router.current().playlist_kind() == CollectionKind::Playlist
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
        let Some(id) = self.router.current().playlist_id() else {
            return;
        };
        if self.router.current().playlist_kind() != CollectionKind::Playlist
            || !matches!(self.playlist_detail.detail_state, HomeLoadState::Ready)
            || !self.is_own_playlist(id)
        {
            return;
        }
        let name = self.router.current().playlist_name().to_string();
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
        if self.router.page() == NavPage::Playlist
            && self.router.current().playlist_kind() == CollectionKind::Playlist
            && self.router.current().playlist_id() == Some(id)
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
        self.invalidate_detail_cache(detail_cache::DetailKey::Playlist(id));
        match field {
            PlaylistEditField::Name => {
                if let Some(item) = self.catalog.playlists.iter_mut().find(|item| item.id == id) {
                    item.name = value.to_string();
                }
                // 其他用户页快照里也可能缓存了旧歌单名。
                self.detail_cache.invalidate_user_playlist_refs(id);
                // 历史栈里的标题也要更新，回退时不会先闪一下旧名字。
                self.router.rename_playlist(id, value);
            }
            PlaylistEditField::Description => {
                if self.router.current().playlist_kind() == CollectionKind::Playlist
                    && self.router.current().playlist_id() == Some(id)
                {
                    self.playlist_detail.meta.description = value.to_string();
                }
            }
            PlaylistEditField::Tags => {
                if self.router.current().playlist_kind() == CollectionKind::Playlist
                    && self.router.current().playlist_id() == Some(id)
                {
                    self.playlist_detail.meta.tags = playlist_tag_list(value);
                }
            }
        }
    }

    pub(super) fn open_delete_current_playlist(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.router.current().playlist_id() else {
            return;
        };
        if self.router.current().playlist_kind() != CollectionKind::Playlist
            || !self.is_own_playlist(id)
        {
            return;
        }
        let name = self.router.current().playlist_name().to_string();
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
                        this.invalidate_detail_cache(detail_cache::DetailKey::Playlist(id));
                        this.detail_cache.invalidate_user_playlist_refs(id);
                        let is_current = this.router.page() == NavPage::Playlist
                            && this.router.current().playlist_kind() == CollectionKind::Playlist
                            && this.router.current().playlist_id() == Some(id);
                        this.playlist_delete = None;
                        if is_current {
                            // revision 递增让仍在飞行的详情请求失效，同时清空曲目与 meta。
                            this.active_detail = None;
                            this.playlist_detail.reset();
                        }
                        // 无论删除的是否当前歌单，都从历史栈移除该歌单的所有条目，
                        // 避免回退或前进重新打开已删除的详情页。
                        this.router.remove_playlist(id);
                        if is_current {
                            this.push_view(View::Home, cx);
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

    fn next_add_to_playlist_token(&mut self) -> u64 {
        self.add_to_playlist_token = self.add_to_playlist_token.wrapping_add(1);
        self.add_to_playlist_token
    }

    /// 沉浸页「添加到歌单」入口：捕获当前歌曲并重新拉取本人创建的歌单。
    pub(super) fn open_add_to_playlist_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(song_id) = self.shared.read(cx).player().song_id() else {
            self.show_preview_toast(t!("immersive.no_song").to_string(), cx);
            return;
        };
        let signed_in = self.auth.auth_state.is_signed_in();
        let uid = self.home.user.as_ref().map(|user| user.uid);
        let Some(uid) = uid.filter(|_| signed_in) else {
            self.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
            if self.shared.read(cx).show_lyrics() {
                self.shared.update(cx, |shared, cx| {
                    shared.set_show_lyrics(false);
                    cx.notify();
                });
            }
            self.open_sign_in(cx);
            cx.notify();
            return;
        };
        self.add_to_playlist_submit_task = Task::ready(());
        self.add_to_playlist = Some(AddToPlaylistDialog {
            song_id,
            uid,
            playlists: Vec::new(),
            state: HomeLoadState::Loading,
            selected: None,
            submitting: false,
            load_token: None,
            submit_token: None,
        });
        self.start_add_to_playlist_load(cx);
    }

    fn start_add_to_playlist_load(&mut self, cx: &mut Context<Self>) {
        let Some(uid) = self.add_to_playlist.as_ref().map(|dialog| dialog.uid) else {
            return;
        };
        let token = self.next_add_to_playlist_token();
        if let Some(dialog) = self.add_to_playlist.as_mut() {
            dialog.state = HomeLoadState::Loading;
            dialog.playlists.clear();
            dialog.selected = None;
            dialog.submitting = false;
            dialog.load_token = Some(token);
            dialog.submit_token = None;
        }
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.add_to_playlist_load_task = cx.spawn(async move |_, cx| {
            let request = UserPlaylistRequest::new(uid).with_page(1000, 0);
            let result =
                offload_request(async move { service.created_playlists(&request).await }).await;
            let _ = view.update(cx, |this, cx| match result {
                Ok(playlists) => {
                    let Some(dialog) = this.add_to_playlist.as_mut() else {
                        return;
                    };
                    if dialog.load_token != Some(token) {
                        return;
                    }
                    dialog.playlists = playlists;
                    dialog.state = HomeLoadState::Ready;
                    dialog.load_token = None;
                    cx.notify();
                }
                Err(ServiceError::AuthRequired(_)) => {
                    if this
                        .add_to_playlist
                        .as_ref()
                        .is_some_and(|dialog| dialog.load_token == Some(token))
                    {
                        this.invalidate_session();
                        cx.notify();
                    }
                }
                Err(ServiceError::Api { code: 301, .. }) => {
                    let handled = match this.add_to_playlist.as_mut() {
                        Some(dialog) if dialog.load_token == Some(token) => {
                            dialog.state =
                                HomeLoadState::Failed(t!("auth.sign_in_first").to_string());
                            dialog.load_token = None;
                            true
                        }
                        _ => false,
                    };
                    if handled {
                        this.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
                        cx.notify();
                    }
                }
                Err(error) => {
                    let message =
                        t!("immersive.add_to_playlist_load_failed", error = error).to_string();
                    let Some(dialog) = this.add_to_playlist.as_mut() else {
                        return;
                    };
                    if dialog.load_token != Some(token) {
                        return;
                    }
                    eprintln!("Loading created playlists failed: {error}");
                    dialog.state = HomeLoadState::Failed(message);
                    dialog.load_token = None;
                    cx.notify();
                }
            });
        });
        cx.notify();
    }

    fn retry_add_to_playlist(&mut self, cx: &mut Context<Self>) {
        if self
            .add_to_playlist
            .as_ref()
            .is_some_and(|dialog| !dialog.submitting)
        {
            self.start_add_to_playlist_load(cx);
        }
    }

    fn close_add_to_playlist_dialog(&mut self, cx: &mut Context<Self>) {
        if self
            .add_to_playlist
            .as_ref()
            .is_some_and(|dialog| dialog.submitting)
        {
            return;
        }
        self.add_to_playlist = None;
        self.add_to_playlist_load_task = Task::ready(());
        self.add_to_playlist_submit_task = Task::ready(());
        cx.notify();
    }

    fn select_add_to_playlist(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(dialog) = self.add_to_playlist.as_mut() else {
            return;
        };
        if dialog.submitting || !matches!(dialog.state, HomeLoadState::Ready) {
            return;
        }
        if dialog.selected != Some(id) {
            dialog.selected = Some(id);
            cx.notify();
        }
    }

    fn submit_add_to_playlist(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.add_to_playlist.as_ref() else {
            return;
        };
        if dialog.submitting || !matches!(dialog.state, HomeLoadState::Ready) {
            return;
        }
        let Some(playlist_id) = dialog.selected else {
            return;
        };
        let Some(name) = dialog
            .playlists
            .iter()
            .find(|playlist| playlist.id == playlist_id)
            .map(|playlist| playlist.name.clone())
        else {
            return;
        };
        let song_id = dialog.song_id;
        let token = self.next_add_to_playlist_token();
        if let Some(dialog) = self.add_to_playlist.as_mut() {
            dialog.submitting = true;
            dialog.submit_token = Some(token);
        }
        cx.notify();

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.add_to_playlist_submit_task = cx.spawn(async move |_, cx| {
            let result =
                offload_request(
                    async move { service.add_song_to_playlist(playlist_id, song_id).await },
                )
                .await;
            let _ = view.update(cx, |this, cx| {
                if !this
                    .add_to_playlist
                    .as_ref()
                    .is_some_and(|dialog| dialog.submit_token == Some(token))
                {
                    return;
                }
                match result {
                    Ok(()) => {
                        this.add_to_playlist = None;
                        this.add_to_playlist_load_task = Task::ready(());
                        this.invalidate_detail_cache(detail_cache::DetailKey::Playlist(
                            playlist_id,
                        ));
                        this.detail_cache.invalidate_user_playlist_refs(playlist_id);
                        let viewing = this.router.page() == NavPage::Playlist
                            && this.router.current().playlist_kind() == CollectionKind::Playlist
                            && this.router.current().playlist_id() == Some(playlist_id);
                        if viewing {
                            this.load_playlist(cx);
                        }
                        this.show_preview_toast(
                            t!("immersive.add_to_playlist_added", name = name).to_string(),
                            cx,
                        );
                    }
                    Err(ServiceError::AuthRequired(_)) => {
                        this.invalidate_session();
                    }
                    Err(ServiceError::Api { code: 301, .. }) => {
                        if let Some(dialog) = this.add_to_playlist.as_mut() {
                            dialog.submitting = false;
                            dialog.submit_token = None;
                        }
                        this.show_preview_toast(t!("auth.sign_in_first").to_string(), cx);
                    }
                    Err(error) => {
                        if let Some(dialog) = this.add_to_playlist.as_mut() {
                            dialog.submitting = false;
                            dialog.submit_token = None;
                        }
                        eprintln!("Adding song to playlist failed: {error}");
                        this.show_preview_toast(
                            t!("immersive.add_to_playlist_failed", error = error).to_string(),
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

    fn render_playlist_edit_dialog(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.playlist_edit.is_none() {
            return div().into_any_element();
        }
        let close_hover_target = window.current_view();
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
            .on_hover(move |hovered, _, cx| {
                crate::motion::set_hovered_and_notify(
                    cx,
                    close_hover_target,
                    "playlist-edit-close-icon",
                    *hovered,
                );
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

    fn render_add_to_playlist_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(dialog) = self.add_to_playlist.as_ref() else {
            return div().into_any_element();
        };
        let submitting = dialog.submitting;
        let ready = matches!(dialog.state, HomeLoadState::Ready);
        let selected = dialog.selected;
        let cancel = dialog::dialog_button(
            cx,
            "add-to-playlist-cancel",
            t!("common.cancel"),
            dialog::DialogAction::Cancel,
        )
        .disabled(submitting)
        .on_click(cx.listener(|this, _, _, cx| this.close_add_to_playlist_dialog(cx)));
        let confirm_label = if submitting {
            t!("immersive.add_to_playlist_adding")
        } else {
            t!("immersive.add_to_playlist_add")
        };
        let confirm = dialog::dialog_button(
            cx,
            "add-to-playlist-confirm",
            confirm_label,
            dialog::DialogAction::Primary,
        )
        .disabled(submitting || !ready || selected.is_none())
        .on_click(cx.listener(|this, _, _, cx| this.submit_add_to_playlist(cx)));

        let body: AnyElement = match &dialog.state {
            HomeLoadState::Idle | HomeLoadState::Loading => div()
                .w_full()
                .py(px(28.0))
                .flex()
                .justify_center()
                .text_size(metrics::text_px(12.0))
                .text_color(metrics::secondary())
                .child(t!("immersive.add_to_playlist_loading").to_string())
                .into_any_element(),
            HomeLoadState::Failed(message) => div()
                .w_full()
                .v_flex()
                .items_center()
                .gap(px(12.0))
                .py(px(12.0))
                .child(
                    div()
                        .w_full()
                        .text_center()
                        .text_size(metrics::text_px(12.0))
                        .line_height(metrics::line_px(12.0))
                        .text_color(metrics::secondary())
                        .child(message.clone()),
                )
                .child(
                    dialog::dialog_button(
                        cx,
                        "add-to-playlist-retry",
                        t!("common.retry"),
                        dialog::DialogAction::Cancel,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.retry_add_to_playlist(cx))),
                )
                .into_any_element(),
            HomeLoadState::Ready if dialog.playlists.is_empty() => div()
                .w_full()
                .py(px(28.0))
                .flex()
                .justify_center()
                .text_size(metrics::text_px(12.0))
                .text_color(metrics::secondary())
                .child(t!("immersive.add_to_playlist_empty").to_string())
                .into_any_element(),
            HomeLoadState::Ready => {
                let rows = dialog.playlists.iter().map(|playlist| {
                    let is_selected = selected == Some(playlist.id);
                    let row_id = format!("add-to-playlist-row-{}", playlist.id);
                    let cover: AnyElement = if playlist.cover_url.is_empty() {
                        div()
                            .w(px(40.0))
                            .h(px(40.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(metrics::radius_sm())
                            .bg(metrics::surface_soft())
                            .child(
                                Icon::new(IconName::ListMusic)
                                    .w(px(18.0))
                                    .h(px(18.0))
                                    .text_color(metrics::secondary()),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .w(px(40.0))
                            .h(px(40.0))
                            .flex_shrink_0()
                            .overflow_hidden()
                            .rounded(metrics::radius_sm())
                            .child(
                                img(crate::image_url::row(&playlist.cover_url))
                                    .image_cache(&self.images)
                                    .id(("add-to-playlist-cover", playlist.id))
                                    .w_full()
                                    .h_full()
                                    .rounded(metrics::radius_sm())
                                    .object_fit(ObjectFit::Cover),
                            )
                            .into_any_element()
                    };
                    let row_id_for_click = playlist.id;
                    div()
                        .id(row_id)
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(metrics::radius_sm())
                        .when(is_selected, |el| el.bg(metrics::blue_soft()))
                        .when(!is_selected && !submitting, |el| {
                            el.hover(|style| style.bg(metrics::hover_black()))
                        })
                        .when(!submitting, |el| el.cursor_pointer())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_add_to_playlist(row_id_for_click, cx);
                        }))
                        .child(cover)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(metrics::text_px(13.0))
                                .font_weight(FontWeight(if is_selected { 600.0 } else { 500.0 }))
                                .text_color(if is_selected {
                                    metrics::blue()
                                } else {
                                    metrics::text()
                                })
                                .child(playlist.name.clone()),
                        )
                });
                div()
                    .id("add-to-playlist-list")
                    .w_full()
                    .max_h(px(ADD_TO_PLAYLIST_LIST_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .child(div().w_full().v_flex().gap(px(2.0)).children(rows))
                    .into_any_element()
            }
        };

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
                    .w(px(ADD_TO_PLAYLIST_DIALOG_WIDTH))
                    .max_w(px(ADD_TO_PLAYLIST_DIALOG_WIDTH))
                    .child(
                        div()
                            .w_full()
                            .text_center()
                            .text_size(metrics::text_px(17.0))
                            .font_weight(FontWeight(650.0))
                            .text_color(metrics::text())
                            .child(t!("immersive.add_to_playlist_title")),
                    )
                    .child(body)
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
            .into_any_element()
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
                let title = self.router.current().playlist_name().to_string();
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
                    self.router.current().artist_name().to_string()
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
                    self.router.current().user_name().to_string()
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
        self.description_dialog = match self.router.page() {
            NavPage::Artist => DescriptionDialog::Artist,
            NavPage::User => DescriptionDialog::User,
            _ if self.router.current().playlist_kind() == CollectionKind::Album => {
                DescriptionDialog::Album
            }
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
        if self.router.page() != NavPage::Login {
            self.push_view(View::Login, cx);
        }
        if self.auth.login_tab == LoginTab::Qr {
            self.qr_login(cx);
        }
    }

    pub(super) fn show_preview_toast(
        &mut self,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.show_toast(message, Duration::from_secs(2), cx);
    }

    /// 播放失败提示；停留时间比普通预览更长，便于看清原因。
    pub(super) fn show_playback_failure(
        &mut self,
        kind: PlaybackFailureKind,
        cx: &mut Context<Self>,
    ) {
        let (song_id, track) = {
            let player = self.shared.read(cx).player();
            (
                player.song_id(),
                player
                    .track()
                    .map(|track| (track.id(), track.title().to_string())),
            )
        };
        let reason = playback_failure_reason(kind);
        // URL 失败可能早于详情到达，此时 track 仍是上一首：不能把旧标题当成当前歌曲。
        let message = match track {
            Some((track_id, title)) if Some(track_id) == song_id => t!(
                "player.playback_failed",
                title = truncate_toast_title(&title, TOAST_TITLE_MAX_CHARS),
                reason = reason
            )
            .to_string(),
            _ => t!("player.playback_failed_unknown", reason = reason).to_string(),
        };
        self.show_toast(message, Duration::from_secs(4), cx);
    }

    fn show_toast(&mut self, message: impl Into<String>, hold: Duration, cx: &mut Context<Self>) {
        self.toast.message = Some(message.into());
        self.toast.visible = true;
        self.toast.task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(hold).await;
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

    pub(super) fn show_playback_boundary(
        &mut self,
        reason: EndOfQueueReason,
        cx: &mut Context<Self>,
    ) {
        let message = match reason {
            EndOfQueueReason::ManualNext => t!("player.no_next_track"),
            EndOfQueueReason::ManualPrevious => t!("player.no_previous_track"),
            EndOfQueueReason::Finished => return,
        };
        self.show_preview_toast(message.to_string(), cx);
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
                if self.selected_song_id != Some(id) {
                    self.selected_song_id = Some(id);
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
            + self.queue_song_attempted.len()
            + self.queue_song_retry_after.len();
        self.queue_songs.retain(|id, _| keep(id));
        self.queue_song_pending.retain(|id| keep(id));
        self.queue_song_attempted.retain(|id| keep(id));
        self.queue_song_retry_after.retain(|id, _| keep(id));
        before
            != self.queue_songs.len()
                + self.queue_song_pending.len()
                + self.queue_song_attempted.len()
                + self.queue_song_retry_after.len()
    }

    /// 为队列页可见但缺少详情的 ID 按批流水线补全；失败后进入冷却再重试。
    pub(crate) fn ensure_queue_song_details(
        &mut self,
        visible_ids: &[u64],
        cx: &mut Context<Self>,
    ) {
        self.tasks.queue_song_tasks.retain(|task| !task.is_ready());

        let now = Instant::now();
        if let Some(deadline) = queue_detail_prune_retries(&mut self.queue_song_retry_after, now) {
            self.schedule_queue_song_retry(deadline, cx);
        }

        while queue_detail_can_request(self.tasks.queue_song_tasks.len()) {
            let requested = queue_detail_candidates(
                visible_ids,
                &self.queue_songs,
                &self.queue_song_pending,
                &self.queue_song_attempted,
                &self.queue_song_retry_after,
                now,
                QUEUE_DETAIL_BATCH,
            );
            if requested.is_empty() {
                break;
            }
            self.queue_song_pending.extend(requested.iter().copied());
            let service = self.service.clone();
            let task = cx.spawn(async move |this, cx| {
                let request_ids = requested.clone();
                let result =
                    offload_request(async move { service.songs_by_ids_report(&request_ids).await })
                        .await;
                let _ = this.update(cx, |view, cx| {
                    view.apply_queue_song_batch(&requested, result, cx);
                });
            });
            self.tasks.queue_song_tasks.push(task);
        }
    }

    /// 应用一个队列详情批次的结果：成功后写入缓存/确认缺失，失败保留重试资格。
    fn apply_queue_song_batch(
        &mut self,
        requested: &[u64],
        result: Result<SongLookup, ServiceError>,
        cx: &mut Context<Self>,
    ) {
        let queue_set = Arc::clone(self.shared.read(cx).player().queue_id_set());
        let classification = classify_queue_detail_result(requested, &result);
        let mut changed = false;
        match result {
            Ok(report) => {
                if !report.failed_ids.is_empty() {
                    let detail = report
                        .error
                        .as_ref()
                        .map(ToString::to_string)
                        .unwrap_or_default();
                    eprintln!(
                        "Queue song details partially failed ({} of {} ids): {detail}",
                        report.failed_ids.len(),
                        requested.len()
                    );
                }
                for song in report.songs {
                    if queue_set.contains(&song.id()) {
                        self.queue_songs.insert(song.id(), song);
                        changed = true;
                    }
                }
            }
            Err(error) => {
                eprintln!("Queue song details failed: {error}");
            }
        }
        let attempted_before = self.queue_song_attempted.len();
        let next_retry = queue_detail_apply_tracking(
            requested,
            &classification,
            &queue_set,
            Instant::now(),
            &mut self.queue_song_pending,
            &mut self.queue_song_attempted,
            &mut self.queue_song_retry_after,
        );
        if self.queue_song_attempted.len() != attempted_before {
            changed = true;
        }
        if let Some(deadline) = next_retry {
            self.schedule_queue_song_retry(deadline, cx);
        }
        if changed {
            self.song_row_cache.clear();
        }
        cx.notify();
    }

    /// 冷却到期前只保留一个一次性定时任务，到点通知视图重新渲染以触发重试。
    fn schedule_queue_song_retry(&mut self, deadline: Instant, cx: &mut Context<Self>) {
        if self
            .tasks
            .queue_song_retry_task
            .as_ref()
            .is_some_and(|task| !task.is_ready())
        {
            return;
        }
        let delay = deadline.saturating_duration_since(Instant::now());
        let task = cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let _ = this.update(cx, |_, cx| {
                cx.notify();
            });
        });
        self.tasks.queue_song_retry_task = Some(task);
    }

    /// 多区块页面无法用滚动表达“加载哪一个”，固定使用按钮。
    pub(crate) fn page_forces_button_load(&self) -> bool {
        match self.router.page() {
            // 多分类结果（单曲/专辑/歌手/歌单/用户）各自独立分页，滚动无法表达加载哪一个。
            NavPage::Search => matches!(self.search.filter, SearchFilter::All),
            // 这些页面由多个区块/网格组成；若未来加入分页，统一走按钮。
            NavPage::Home | NavPage::Discover | NavPage::NewReleases => true,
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
        match self.router.page() {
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
    pub(crate) fn content_near_bottom(&self) -> bool {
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
        let library = self.router.page() == NavPage::RecentlyPlayed;
        let liked = self.router.page() == NavPage::Favorites;
        let (current, total) = if library {
            (self.library.visible, self.library.songs.len())
        } else if liked {
            (self.liked.visible, self.liked.songs.len())
        } else if self.router.page() == NavPage::Playlist {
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
        if self.router.page() == NavPage::Artist {
            return match self.artist.tab {
                ArtistTab::Songs => self.artist.songs_more_loading,
                ArtistTab::Albums => self.artist.albums_more_loading,
                ArtistTab::Mvs => self.artist.mvs_more_loading,
            };
        }
        if self.router.page() == NavPage::User {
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
        if self.router.page() == NavPage::Artist {
            match self.artist.tab {
                ArtistTab::Songs => self.load_more_artist_songs(cx),
                ArtistTab::Albums => self.load_more_artist_albums(cx),
                ArtistTab::Mvs => self.load_more_artist_mvs(cx),
            }
            return;
        }
        if self.router.page() == NavPage::User {
            match self.user.tab {
                UserTab::Playlists => self.load_more_user_playlists(cx),
                UserTab::Following => self.load_more_user_following(cx),
                UserTab::Followers => self.load_more_user_followers(cx),
            }
            return;
        }
        let expanded = self.expand_visible_rows(true, cx);
        let viewing_liked = self.router.page() == NavPage::Favorites;
        if viewing_liked {
            self.liked.more_error = None;
            let advanced = self.liked_can_advance() && self.advance_liked_cursor(cx);
            if !expanded && !advanced {
                self.liked.end_notice = true;
            }
        } else if self.router.page() == NavPage::Playlist {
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
        self.host.send_command(command);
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
        self.artist_search_songs.update(cx, |state, cx| {
            state.set_placeholder(t!("artist.search_songs_placeholder"), window, cx);
        });
        self.artist_search_albums.update(cx, |state, cx| {
            state.set_placeholder(t!("artist.search_albums_placeholder"), window, cx);
        });
        self.artist_search_mvs.update(cx, |state, cx| {
            state.set_placeholder(t!("artist.search_mvs_placeholder"), window, cx);
        });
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
        // 登录页输入框可能尚未创建；未创建时首次进入登录页会按当前语言生成占位符。
        if let Some(inputs) = self.auth.login_inputs.as_ref() {
            inputs.account.update(cx, |state, cx| {
                state.set_placeholder(t!("login.account_placeholder"), window, cx);
            });
            inputs.password.update(cx, |state, cx| {
                state.set_placeholder(t!("login.password"), window, cx);
            });
            inputs.code.update(cx, |state, cx| {
                state.set_placeholder(t!("login.verification_code"), window, cx);
            });
        }
    }

    pub(crate) fn setting_enabled(&self, key: &'static str) -> bool {
        self.settings_ui.settings.get(key).copied().unwrap_or(false)
    }

    /// 歌曲列表样式由「紧凑列表」派生：开启用序号，关闭始终用封面。
    pub(crate) fn song_list_style(&self) -> SongListStyle {
        song_list_style_for_compact(self.setting_enabled("settings-compact"))
    }

    pub(crate) fn immersive_view_mode(&self) -> ImmersiveViewMode {
        self.settings_ui.immersive_view_mode
    }

    /// 任何设置变更后立即落盘，避免重启后丢失。
    pub(crate) fn save_settings(&self) {
        StoredSettings {
            booleans: self.settings_ui.settings.clone(),
            desktop_lyrics_startup: self.settings_ui.desktop_lyrics_startup,
            immersive_view_mode: self.settings_ui.immersive_view_mode,
            theme: self.settings_ui.theme_choice,
            locale: self.settings_ui.locale_choice,
            tray_theme: self.settings_ui.tray_theme_choice,
            load_more_on_scroll: self.settings_ui.load_more_on_scroll,
            output_device: self.settings_ui.output_device.clone(),
            audio_quality: self.settings_ui.audio_quality,
            window_radius: self.settings_ui.window_radius,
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

    /// 每帧重建根视图持有的可滚动区域；内容区虚拟列表由其自身渲染登记并保留。
    fn register_scroll_areas(
        &self,
        regions: &RegionHandles,
        root_id: EntityId,
        cx: &mut Context<Self>,
    ) {
        let content = self.scroll.content_scroll.clone();
        let dialog = self.scroll.description_scroll.clone();
        let overlay = self.scroll.fullscreen_overlay_scroll.clone();
        let show_lyrics = self.shared.read(cx).show_lyrics();
        let lyrics = show_lyrics.then(|| self.immersive_lyrics.read(cx).scroll_handle());
        let content_target = regions.content.entity_id();
        let immersive_target = regions.immersive.entity_id();
        let lyrics_target = self.immersive_lyrics.entity_id();
        let mv_owner = self.mv_player.entity_id();
        let mv_open = self.mv_open;
        self.smooth_scroll.update(cx, |smooth, _| {
            smooth.clear_areas_owned_by(root_id);
            if !mv_open {
                smooth.clear_areas_owned_by(mv_owner);
            }
            smooth.register_area("app-content", content, content_target, root_id);
            smooth.register_area("description", dialog, root_id, root_id);
            smooth.register_area("immersive-overlay", overlay, immersive_target, root_id);
            if let Some(lyrics) = lyrics {
                smooth.register_area("immersive-lyrics-lines", lyrics, lyrics_target, root_id);
            }
        });
    }

    /// 根视图外壳：铺满窗口、横向两列布局，并挂上全局按键与点击处理器。
    ///
    /// 左列是贯穿到底的侧栏（顶部为 brand），右列是标题栏 + 内容区；
    /// 播放条与各覆盖层是根节点上的绝对定位子元素。
    /// 各区域与覆盖层由 `Render::render` 继续用 `.child(...)` 挂载。
    fn root_surface(&self, background: Hsla, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_row()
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
            .bg(background)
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
    }

    /// 内容区：可滚动页面 + 独立滚动条。
    ///
    /// `layout` 提供窗口级留白与全屏状态；`page_layout` 使用实际生效的侧栏宽度，
    /// 页面内部的响应式断点按它计算。
    pub(super) fn render_content(
        &mut self,
        layout: &metrics::Layout,
        page_layout: &metrics::Layout,
        immersive: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // 队列定位按钮固定在内容区右下角，不随页面滚动；沉浸页打开时不渲染。
        let queue_locate = (!immersive && self.router.page() == NavPage::Queue)
            .then(|| self.render_queue_locate_button(layout, page_layout, cx));
        div()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .when(immersive, |el| el.opacity(0.0))
            .child(
                div()
                    .id("app-content-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll.content_scroll)
                    .px(px(layout.content_padding_x))
                    .pt(px(layout.content_padding_top))
                    .pb(px(layout.content_padding_bottom))
                    .child(
                        div()
                            .w_full()
                            .child(self.render_page(page_layout, window, cx))
                            // 对齐 HTML `.page`：320ms 淡入 + 5px 上移。
                            .with_animation(
                                ElementId::Name(crate::motion::page_animation_key(
                                    self.router.page().label(),
                                    self.router.current().playlist_name(),
                                )),
                                Animation::new(Duration::from_millis(320))
                                    .with_easing(ease_out_quint()),
                                |el, delta| {
                                    el.opacity(0.65 + 0.35 * delta).top(px(5.0 * (1.0 - delta)))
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
            )
            .when_some(queue_locate, |el, button| el.child(button))
    }
}

/// 队列页详情每批最多请求的歌曲数。
const QUEUE_DETAIL_BATCH: usize = 50;
/// 队列页详情同时在途的最大批次数。
const QUEUE_DETAIL_MAX_IN_FLIGHT: usize = 2;
/// 队列页详情失败后的重试冷却时长。
const QUEUE_SONG_RETRY_COOLDOWN: Duration = Duration::from_secs(5);

/// 从可见 ID 中挑选尚未缓存、未在途、未确认缺失且不在失败冷却中的 ID，最多 `limit` 个。
fn queue_detail_candidates(
    visible_ids: &[u64],
    cached: &HashMap<u64, Song>,
    pending: &HashSet<u64>,
    attempted: &HashSet<u64>,
    retry_after: &HashMap<u64, Instant>,
    now: Instant,
    limit: usize,
) -> Vec<u64> {
    let mut requested = Vec::new();
    let mut selected = HashSet::new();
    for &id in visible_ids {
        if cached.contains_key(&id)
            || pending.contains(&id)
            || attempted.contains(&id)
            || retry_after.get(&id).is_some_and(|deadline| now < *deadline)
            || !selected.insert(id)
        {
            continue;
        }
        requested.push(id);
        if requested.len() >= limit {
            break;
        }
    }
    requested
}

/// 清理已到期的按 ID 冷却并返回下一个待重试截止时间。
fn queue_detail_prune_retries(
    retry_after: &mut HashMap<u64, Instant>,
    now: Instant,
) -> Option<Instant> {
    retry_after.retain(|_, deadline| now < *deadline);
    retry_after.values().copied().min()
}

/// 是否还有并发槽位；冷却按 ID 生效，不再阻塞其它 ID 的批次。
fn queue_detail_can_request(in_flight: usize) -> bool {
    in_flight < QUEUE_DETAIL_MAX_IN_FLIGHT
}

/// 应用一个批次的跟踪状态：清 pending、记录确认缺失、只给失败 ID 设置冷却。
///
/// 返回仍在冷却中的最早截止时间，供调用方安排单次重试唤醒。
#[allow(clippy::too_many_arguments)]
fn queue_detail_apply_tracking(
    requested: &[u64],
    classification: &QueueDetailClassification,
    queue_set: &HashSet<u64>,
    now: Instant,
    pending: &mut HashSet<u64>,
    attempted: &mut HashSet<u64>,
    retry_after: &mut HashMap<u64, Instant>,
) -> Option<Instant> {
    for id in requested {
        pending.remove(id);
    }
    for &id in &classification.attempted {
        if queue_set.contains(&id) {
            attempted.insert(id);
        }
    }
    if !classification.failed_ids.is_empty() {
        let deadline = now + QUEUE_SONG_RETRY_COOLDOWN;
        for &id in &classification.failed_ids {
            if queue_set.contains(&id) {
                retry_after.insert(id, deadline);
            }
        }
    }
    queue_detail_prune_retries(retry_after, now)
}

/// 一次队列详情批次的结果归类：哪些 ID 确认缺失、哪些失败可重试。
#[derive(Debug, PartialEq, Eq)]
struct QueueDetailClassification {
    attempted: Vec<u64>,
    failed_ids: Vec<u64>,
    all_failed: bool,
}

fn classify_queue_detail_result(
    requested: &[u64],
    result: &Result<SongLookup, ServiceError>,
) -> QueueDetailClassification {
    match result {
        Err(_) => QueueDetailClassification {
            attempted: Vec::new(),
            failed_ids: requested.to_vec(),
            all_failed: true,
        },
        Ok(report) => {
            let returned: HashSet<u64> = report.songs.iter().map(Song::id).collect();
            let failed: HashSet<u64> = report.failed_ids.iter().copied().collect();
            let attempted = requested
                .iter()
                .copied()
                .filter(|id| !returned.contains(id) && !failed.contains(id))
                .collect();
            let failed_ids = requested
                .iter()
                .copied()
                .filter(|id| failed.contains(id))
                .collect();
            QueueDetailClassification {
                attempted,
                failed_ids,
                all_failed: false,
            }
        }
    }
}

/// Discover Hero 没有合集身份，用权威队列集合与当前 Hero 曲目集合判断。
fn discover_hero_queue_matches(player: &state::PlayerSnapshot, hero_ids: &HashSet<u64>) -> bool {
    let Some(song_id) = player.song_id() else {
        return false;
    };
    player.playing_collection().is_none()
        && hero_ids.contains(&song_id)
        && player.queue_id_set().as_ref() == hero_ids
}

impl AppShell {
    /// 根视图：窗口级主题/layout/过渡、覆盖层与整体 flex 结构。
    pub(crate) fn render_root(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        regions: &RegionHandles,
        root_id: EntityId,
    ) -> gpui::Div {
        if let Some(pending) = self.pending_scroll_restore.take() {
            let view = cx.entity().downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = view.update(cx, |this, cx| {
                    if this.scroll_restore_token != pending.token {
                        return;
                    }
                    let max = this.scroll.content_scroll.max_offset().y.as_f32().max(0.0);
                    let y = pending.y.clamp(-max, 0.0);
                    if !y.is_finite() {
                        return;
                    }
                    this.scroll.content_scroll.set_offset(point(px(0.0), px(y)));
                    this.smooth_scroll.update(cx, |smooth, _| {
                        smooth.cancel_animation("app-content");
                        smooth.anchor_page_scroll(px(y));
                    });
                    cx.notify();
                });
            });
        }
        self.sync_smooth_scroll(cx);
        self.register_scroll_areas(regions, root_id, cx);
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
        if self.settings_ui.applied_dark != Some(dark) {
            self.settings_ui.applied_dark = Some(dark);
            theme::apply_mode(dark, cx);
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
        let compact_sidebar = layout.viewport_width <= metrics::BREAKPOINT_COMPACT_SIDEBAR;
        let sidebar_base_width = layout.sidebar_width;
        let sidebar_target_width = if sidebar_collapsed {
            metrics::SIDEBAR_COLLAPSED_WIDTH
        } else {
            sidebar_base_width
        };
        // 紧凑档、手动折叠，以及从紧凑/折叠状态退出的 320ms 过渡继续走动画；
        // 中档未折叠时直接跟随窗口线性宽度，不做时间动画。
        let (sidebar_width, sidebar_animating) =
            if sidebar_collapsed || compact_sidebar || self.sidebar_motion_active {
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
                let animating = matches!(
                    sidebar_motion.status,
                    MotionStatus::Running | MotionStatus::Delayed
                );
                // 停留在紧凑档或手动折叠时保持过渡分支，以便离开/展开时继续动画；
                // 退出到非紧凑且过渡结束后切回直接线性路径。
                if sidebar_collapsed || compact_sidebar {
                    self.sidebar_motion_active = true;
                } else if !animating {
                    self.sidebar_motion_active = false;
                }
                (sidebar_motion.value, animating)
            } else {
                // 将过渡状态同步到当前实际宽度（零时长，不产生动画），
                // 确保之后进入紧凑档或手动折叠时从该宽度开始过渡。
                let _ = transition_with_status(
                    ("sidebar-width", "value"),
                    sidebar_target_width,
                    Transition::new(Duration::ZERO),
                    window,
                    cx,
                );
                (sidebar_target_width, false)
            };
        layout.sidebar_width = sidebar_width;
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
        // 沉浸式播放页：对齐 HTML 的 480ms 上滑/下滑。
        let immersive_requested = self.shared.read(cx).show_lyrics();
        if immersive_requested {
            if !self.immersive_compact_session_open {
                self.immersive_compact_session_open = true;
                self.reset_immersive_compact_view();
            }
        } else {
            self.immersive_compact_session_open = false;
        }
        let lyrics_open = transition(
            ("immersive-lyrics", "open"),
            if immersive_requested {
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
                        .max_w(px(TOAST_MAX_WIDTH))
                        .overflow_hidden()
                        .text_size(metrics::text_px(11.0))
                        .child(
                            div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(message.to_string()),
                        ),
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
        let region_layout = RegionLayout {
            layout: layout.clone(),
            page_layout: page_layout.clone(),
            sidebar_expanded,
            lyrics_open,
            immersive_open,
            immersive_background,
            dark,
            window_radius: self.settings_ui.window_radius,
        };
        if let Some(previous) = self.frame_region_layout.as_ref() {
            RegionDirtyMask::between(previous, &region_layout).notify(regions, window);
        }
        self.frame_region_layout = Some(region_layout);
        if immersive_open {
            let content_id = regions.content.entity_id();
            self.smooth_scroll
                .update(cx, |smooth, _| smooth.clear_areas_owned_by(content_id));
        }
        let root = self.root_surface(root_background, cx);
        // 根表面本身已经位于客户端装饰阴影 padding 之内（真实内容区），
        // 各区域使用相对尺寸/约束贴合父容器，避免再次按含阴影的 viewport 显式定宽高而溢出。
        // 沉浸页完全铺满时跳过被遮挡的主界面；过渡期间 lyrics_open < 0.999 仍需底层。
        let root = if immersive_open {
            root
        } else {
            root
                // 左列：brand + 侧栏，贯穿整个内容区高度。
                .child(
                    regions.sidebar.clone().cached(
                        StyleRefinement::default()
                            .w(px(layout.sidebar_width))
                            .h_full()
                            .flex_shrink_0(),
                    ),
                )
                // 右列：标题栏只覆盖这一列，内容区在其下方。
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .v_flex()
                        .child(
                            regions.titlebar.clone().cached(
                                StyleRefinement::default()
                                    .w_full()
                                    .h(px(layout.titlebar_height))
                                    .flex_shrink_0(),
                            ),
                        )
                        .child(
                            regions
                                .content
                                .clone()
                                .cached(StyleRefinement::default().w_full().flex_1().min_h_0()),
                        ),
                )
                .child(
                    regions.player_bar.clone().cached(
                        StyleRefinement::default()
                            .absolute()
                            .left(px(0.0))
                            .right(px(0.0))
                            .bottom(px(0.0))
                            .h(px(layout.player_bar_height)),
                    ),
                )
        };
        let root = root
            // 菜单放在内容之后渲染，避免被滚动内容/播放条盖住。
            .when(self.auth.user_menu_open, |el| {
                el.child(self.render_user_menu(&layout, cx))
            })
            .when(lyrics_open > 0.0, |el| {
                el.child(
                    regions
                        .immersive
                        .clone()
                        .cached(StyleRefinement::default().absolute().inset_0()),
                )
            })
            .when(self.add_to_playlist.is_some(), |el| {
                el.child(self.render_add_to_playlist_dialog(cx))
            })
            .when(self.mv_open, |el| {
                el.child(
                    self.mv_player
                        .clone()
                        .cached(StyleRefinement::default().absolute().inset_0()),
                )
            })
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
        root.child(Self::render_resize_handles(window))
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
) -> Task<anyhow::Result<(gpui::WindowHandle<gpui::base::Root>, gpui::Entity<AppShell>)>> {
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
    // 窗口根视图由 AppRoot 承载区域缓存视图，AppShell 只作为状态实体。
    let open = gpui::open_window(options, cx, move |window, cx| {
        if let Some(token) = token {
            window.set_activation_token(token);
        }
        let shell = cx.new(|cx| AppShell::new(window, cx, shared, host_for_view.clone(), service));
        cx.new(|cx| crate::app_root::AppRoot::new(cx, shell))
    });
    let host_for_close = host;
    cx.spawn(async move |cx| {
        let (handle, root_view) = open.await?;
        let view = cx.update(|cx| root_view.read(cx).shell().clone());
        let main_id = handle.window_id();
        let subscription = cx.update(|cx| {
            cx.on_window_closed(move |cx, id| {
                if id == main_id {
                    host_for_close.close_dialog_window(cx);
                }
            })
        });
        std::mem::forget(subscription);
        let handle = handle
            .downcast::<gpui::base::Root>()
            .expect("gpui::open_window must create a Base Root window");
        Ok((handle, view))
    })
}

#[cfg(test)]
mod playlist_dialog_tests {
    use super::*;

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
}

#[cfg(test)]
mod discover_hero_tests {
    use std::collections::HashSet;
    use std::sync::Arc;

    use reyalpcisum_core::player::controller::PlayerControllerEvent;
    use reyalpcisum_core::player::model::PlaybackState;

    use super::discover_hero_queue_matches;
    use crate::state::{CollectionIdentity, CollectionKind, PlayerSnapshot};

    #[test]
    fn hero_queue_matches_only_the_current_hero_song_set() {
        let hero: HashSet<u64> = [10, 20, 30].into_iter().collect();
        let mut player = PlayerSnapshot::new();
        assert!(!discover_hero_queue_matches(&player, &hero));

        player.apply(PlayerControllerEvent::QueueChanged {
            song_ids: Arc::new(vec![30, 10, 20]),
        });
        player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: Some(10) });
        player.apply(PlayerControllerEvent::StateChanged {
            state: PlaybackState::Playing,
        });
        assert!(discover_hero_queue_matches(&player, &hero));

        player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: Some(99) });
        assert!(!discover_hero_queue_matches(&player, &hero));

        player.apply(PlayerControllerEvent::CurrentSongChanged { song_id: Some(20) });
        player.apply(PlayerControllerEvent::QueueChanged {
            song_ids: Arc::new(vec![30, 20]),
        });
        assert!(!discover_hero_queue_matches(&player, &hero));

        player.apply(PlayerControllerEvent::QueueChanged {
            song_ids: Arc::new(vec![30, 10, 20]),
        });
        player.set_playing_collection(Some(CollectionIdentity {
            kind: CollectionKind::Playlist,
            id: 7,
        }));
        assert!(!discover_hero_queue_matches(&player, &hero));
    }
}

pub(crate) fn restored_service() -> MusicService {
    let Ok(store) = CookieStore::new("reyalpcisum") else {
        return MusicService::new(None);
    };
    MusicService::from_cookie_store(store).unwrap_or_else(|_| MusicService::new(None))
}

/// UI 进程使用的服务：启用歌曲元数据缓存的独立磁盘文件。
pub(crate) fn restored_ui_service() -> MusicService {
    let song_meta_path = song_meta_cache_path();
    let Ok(store) = CookieStore::new("reyalpcisum") else {
        return MusicService::new_with_song_meta(None, song_meta_path);
    };
    match MusicService::from_cookie_store_with_song_meta(store, song_meta_path.clone()) {
        Ok(service) => service,
        Err(_) => MusicService::new_with_song_meta(None, song_meta_path),
    }
}

fn song_meta_cache_path() -> Option<std::path::PathBuf> {
    resolve_song_meta_cache_path(std::env::var_os("XDG_CACHE_HOME"), std::env::var_os("HOME"))
}

/// `$XDG_CACHE_HOME/reyalpcisum/song-meta.json`，回退 `~/.cache`。
fn resolve_song_meta_cache_path(
    xdg_cache_home: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<std::path::PathBuf> {
    let base = xdg_cache_home
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            home.filter(|value| !value.is_empty())
                .map(|home| std::path::PathBuf::from(home).join(".cache"))
        })?;
    Some(base.join("reyalpcisum").join("song-meta.json"))
}

#[cfg(test)]
mod queue_detail_tests {
    use std::ffi::OsString;

    use super::*;

    fn song(id: u64) -> Song {
        Song::new(id, "title", "artist", Duration::ZERO)
    }

    fn report(
        songs: &[u64],
        failed: &[u64],
        error: Option<ServiceError>,
    ) -> Result<SongLookup, ServiceError> {
        Ok(SongLookup {
            songs: songs.iter().map(|id| song(*id)).collect(),
            failed_ids: failed.to_vec(),
            error,
        })
    }

    #[test]
    fn queue_detail_candidates_skip_cached_pending_and_attempted() {
        let cached: HashMap<u64, Song> = [(1, song(1))].into_iter().collect();
        let pending: HashSet<u64> = [2].into_iter().collect();
        let attempted: HashSet<u64> = [3].into_iter().collect();
        let retry_after = HashMap::new();
        let visible = [1, 2, 3, 4, 5, 4, 2];
        assert_eq!(
            queue_detail_candidates(
                &visible,
                &cached,
                &pending,
                &attempted,
                &retry_after,
                Instant::now(),
                50
            ),
            vec![4, 5]
        );
        assert_eq!(
            queue_detail_candidates(
                &visible,
                &cached,
                &pending,
                &attempted,
                &retry_after,
                Instant::now(),
                1
            ),
            vec![4]
        );
    }

    #[test]
    fn queue_detail_retries_stay_isolated_per_id_until_deadline() {
        let start = Instant::now();
        let deadline = start + QUEUE_SONG_RETRY_COOLDOWN;
        let mut retry_after: HashMap<u64, Instant> = [(2, deadline)].into_iter().collect();
        let cached: HashMap<u64, Song> = [(1, song(1))].into_iter().collect();
        let pending = HashSet::new();
        let attempted: HashSet<u64> = [3].into_iter().collect();

        // 失败 ID 2 处于冷却中，但新可见的 4/5 不被阻塞；已缓存/已确认缺失照常跳过。
        assert_eq!(
            queue_detail_candidates(
                &[1, 2, 3, 4, 5],
                &cached,
                &pending,
                &attempted,
                &retry_after,
                start + Duration::from_millis(1),
                50
            ),
            vec![4, 5]
        );
        assert!(!queue_detail_can_request(2));
        assert!(queue_detail_can_request(1));
        assert!(queue_detail_can_request(0));

        assert_eq!(
            queue_detail_prune_retries(&mut retry_after, deadline - Duration::from_millis(1)),
            Some(deadline)
        );
        assert_eq!(queue_detail_prune_retries(&mut retry_after, deadline), None);
        assert!(retry_after.is_empty());
        // 冷却到期后失败 ID 重新进入候选。
        assert_eq!(
            queue_detail_candidates(
                &[1, 2, 3, 4, 5],
                &cached,
                &pending,
                &attempted,
                &retry_after,
                deadline,
                50
            ),
            vec![2, 4, 5]
        );
    }

    #[test]
    fn queue_detail_tracking_marks_only_omitted_ids_attempted() {
        let start = Instant::now();
        let queue_set: HashSet<u64> = [1, 2, 3, 4, 5].into_iter().collect();
        let mut pending: HashSet<u64> = [1, 2, 3, 4, 5].into_iter().collect();
        let mut attempted = HashSet::new();
        let mut retry_after = HashMap::new();
        let result = report(
            &[2],
            &[3],
            Some(ServiceError::Api {
                code: 500,
                message: "blocked".into(),
            }),
        );
        let classification = classify_queue_detail_result(&[1, 2, 3, 4, 5], &result);
        let next_retry = queue_detail_apply_tracking(
            &[1, 2, 3, 4, 5],
            &classification,
            &queue_set,
            start,
            &mut pending,
            &mut attempted,
            &mut retry_after,
        );

        assert!(pending.is_empty());
        // 2 已成功返回，1/4/5 被服务端确认缺失，3 失败只进入冷却。
        assert_eq!(attempted, [1, 4, 5].into_iter().collect::<HashSet<u64>>());
        assert_eq!(
            retry_after,
            [(3, start + QUEUE_SONG_RETRY_COOLDOWN)]
                .into_iter()
                .collect::<HashMap<u64, Instant>>()
        );
        assert_eq!(next_retry, Some(start + QUEUE_SONG_RETRY_COOLDOWN));
    }

    #[test]
    fn queue_detail_tracking_does_not_blacklist_full_failure() {
        let start = Instant::now();
        let queue_set: HashSet<u64> = [1, 2, 3].into_iter().collect();
        let mut pending: HashSet<u64> = [1, 2, 3].into_iter().collect();
        let mut attempted = HashSet::new();
        let mut retry_after = HashMap::new();
        let result = Err(ServiceError::Request("offline".into()));
        let classification = classify_queue_detail_result(&[1, 2, 3], &result);
        let next_retry = queue_detail_apply_tracking(
            &[1, 2, 3],
            &classification,
            &queue_set,
            start,
            &mut pending,
            &mut attempted,
            &mut retry_after,
        );

        assert!(pending.is_empty());
        assert!(attempted.is_empty());
        assert_eq!(retry_after.len(), 3);
        assert_eq!(next_retry, Some(start + QUEUE_SONG_RETRY_COOLDOWN));
    }

    #[test]
    fn classify_partial_failure_keeps_failed_ids_retryable() {
        let result = report(
            &[2],
            &[3],
            Some(ServiceError::Api {
                code: 500,
                message: "blocked".into(),
            }),
        );
        let classification = classify_queue_detail_result(&[1, 2, 3, 4, 5], &result);
        assert_eq!(classification.attempted, vec![1, 4, 5]);
        assert_eq!(classification.failed_ids, vec![3]);
        assert!(!classification.all_failed);
        assert!(!classification.attempted.contains(&2));
        assert!(!classification.attempted.contains(&3));
    }

    #[test]
    fn classify_all_failed_or_missing_only_sets_expected_ids() {
        let failed_batch =
            classify_queue_detail_result(&[1, 2, 3], &Err(ServiceError::Request("offline".into())));
        assert!(failed_batch.attempted.is_empty());
        assert_eq!(failed_batch.failed_ids, vec![1, 2, 3]);
        assert!(failed_batch.all_failed);

        let all_failed_chunks = classify_queue_detail_result(
            &[1, 2, 3],
            &report(
                &[],
                &[1, 2, 3],
                Some(ServiceError::Request("offline".into())),
            ),
        );
        assert!(all_failed_chunks.attempted.is_empty());
        assert_eq!(all_failed_chunks.failed_ids, vec![1, 2, 3]);
        assert!(!all_failed_chunks.all_failed);

        let all_missing = classify_queue_detail_result(&[1, 2], &report(&[], &[], None));
        assert_eq!(all_missing.attempted, vec![1, 2]);
        assert!(all_missing.failed_ids.is_empty());
        assert!(!all_missing.all_failed);
    }

    #[test]
    fn ui_song_meta_path_follows_xdg_then_home_cache() {
        assert_eq!(
            resolve_song_meta_cache_path(Some("/tmp/xdg-cache".into()), Some("/home/user".into())),
            Some(std::path::PathBuf::from(
                "/tmp/xdg-cache/reyalpcisum/song-meta.json"
            ))
        );
        assert_eq!(
            resolve_song_meta_cache_path(Some(OsString::new()), Some("/home/user".into())),
            Some(std::path::PathBuf::from(
                "/home/user/.cache/reyalpcisum/song-meta.json"
            ))
        );
        assert_eq!(
            resolve_song_meta_cache_path(None, Some("/home/user".into())),
            Some(std::path::PathBuf::from(
                "/home/user/.cache/reyalpcisum/song-meta.json"
            ))
        );
        assert_eq!(
            resolve_song_meta_cache_path(Some(OsString::new()), Some(OsString::new())),
            None
        );
    }
}
