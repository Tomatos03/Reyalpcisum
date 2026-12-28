//! 曲目表控件：共享曲目行、两种列表样式与页面滚动窗口化。
//!
//! 行内只使用黑白灰、蓝色当前播放标识与悬停播放符号；数据来自调用方
//! 预先算好的展示结构，组件本身不依赖 `AppShell`（行回调由调用方预绑定）。

use rust_i18n::t;

use std::ops::Range;

use gpui::base::{h_flex, transition, StyledExt as _, VirtualListScrollHandle};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, img, AnyElement, App, ClickEvent, Context, ElementId, Entity, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, ObjectFit, ParentElement as _, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};
use reyalpcisum_core::library::model::Song;

use crate::image_cache::BoundedImageCache;
use crate::presentation::{cover_mark, SongRowView};
use crate::settings_store::SongListStyle;

use super::super::metrics as m;
use super::super::motion::{hovered_page, motion};
use super::super::smooth_scroll::SmoothScroll;
use super::super::state::ArtistRef;
use super::super::{AppShell, SongListSource};
use super::hover::{page_hover, page_hover_t};
use super::text::two_digit_label;
use super::virtual_list::{windowed_rows, RowGeometry, WindowedListSpec};
use gpui::px;

/// now-playing 过渡与艺人链接触发 id 的命名通道号，配合 `ElementId::NamedInteger`
/// 复用共享 key，避免每行每帧 `format!`。
const NOW_PLAYING_TRANSITION_CHANNEL: u64 = 0x4E4F_5750_4C41_5949;
const ARTIST_LINK_ELEMENT_CHANNEL: u64 = 0x534F_4E47_4152_5453;

/// 曲目行与骨架行共用的常规高度，虚拟列表按它构造尺寸表。
const SONG_ROW_HEIGHT: f32 = 58.0;
/// 紧凑模式下的行高：更矮的行让同一屏显示更多曲目。
const COMPACT_SONG_ROW_HEIGHT: f32 = 44.0;

/// 行首播放指示槽的固定宽度；所有行都保留，切换播放状态时文字与封面不位移。
const SONG_ROW_INDICATOR_WIDTH: f32 = 16.0;
/// 序号模式的序号列宽度（与 `index_song_head` 对齐）。
const INDEX_COLUMN_WIDTH: f32 = 40.0;
const COMPACT_INDEX_COLUMN_WIDTH: f32 = 28.0;
/// 序号模式的时长列宽度（与 `index_song_head` 对齐）。
const INDEX_TIME_WIDTH: f32 = 66.0;
const COMPACT_INDEX_TIME_WIDTH: f32 = 44.0;
/// 详情页封面曲目表左右向外溢出的距离：让封面/时长贴齐上方 tab 与搜索框，
/// 同时行/表头容器左右边界仍与内容保持一段内边距。
const COVER_ROW_HORIZONTAL_BLEED: f32 = 12.0;
/// 序号模式的左右内边距与列间距。
const INDEX_ROW_PADDING_X: f32 = 14.0;
const COMPACT_INDEX_ROW_PADDING_X: f32 = 8.0;
const INDEX_ROW_GAP: f32 = 12.0;
const COMPACT_INDEX_ROW_GAP: f32 = 8.0;

/// 当前播放均衡器：三根静态竖条，固定逻辑像素，不参与任何动画。
const NOW_PLAYING_BAR_WIDTH: f32 = 2.0;
const NOW_PLAYING_BAR_GAP: f32 = 2.0;
const NOW_PLAYING_BAR_HEIGHTS: [f32; 3] = [6.0, 11.0, 4.0];
/// 悬停序号行时显示的播放标记；静态 `SharedString` 避免逐行逐帧分配。
const HOVER_PLAY_MARKER: SharedString = SharedString::new_static("▶");
/// 指示槽高度略高于最高一根竖条，保证 44px 紧凑行也放得下。
pub(crate) const NOW_PLAYING_BARS_HEIGHT: f32 = 12.0;
/// 暂停时均衡器整体变淡，但仍保留蓝色标识。
const NOW_PLAYING_BARS_PAUSED_OPACITY: f32 = 0.45;
/// 低于该值视为过渡起点，不为不可见状态构建子元素。
pub(crate) const NOW_PLAYING_EPSILON: f32 = 0.001;

/// 三根静态均衡器条；`opacity` 由外层过渡叠加，暂停时整体降低不透明度。
pub(crate) fn now_playing_bars(playing: bool, opacity: f32) -> impl IntoElement {
    let base_opacity = if playing {
        1.0
    } else {
        NOW_PLAYING_BARS_PAUSED_OPACITY
    };
    h_flex()
        .items_center()
        .gap(px(NOW_PLAYING_BAR_GAP))
        .opacity(base_opacity * opacity)
        .children(NOW_PLAYING_BAR_HEIGHTS.into_iter().map(|height| {
            div()
                .w(px(NOW_PLAYING_BAR_WIDTH))
                .h(px(height))
                .flex_shrink_0()
                .rounded_full()
                .bg(m::blue())
        }))
}

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

pub(crate) fn song_row_height(small: bool) -> f32 {
    if small {
        COMPACT_SONG_ROW_HEIGHT
    } else {
        SONG_ROW_HEIGHT
    }
}

pub(crate) fn song_cover_size(small: bool) -> f32 {
    if small {
        32.0
    } else {
        39.0
    }
}

/// 序号模式行首的序号/播放状态槽：默认显示绝对序号，悬停替换为播放标记，
/// 当前播放时序号淡出、均衡器淡入。
pub(crate) fn song_index_slot(
    width: f32,
    number: usize,
    hovered: bool,
    active_t: f32,
    playing: bool,
) -> AnyElement {
    let marker: SharedString = if hovered {
        HOVER_PLAY_MARKER.clone()
    } else {
        two_digit_label(number)
    };
    let marker_color = if hovered { m::text() } else { m::muted() };
    div()
        .relative()
        .w(px(width))
        .h(px(NOW_PLAYING_BARS_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .text_size(m::text_px(10.0))
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .opacity(1.0 - active_t)
                .text_color(marker_color)
                .child(marker),
        )
        .when(active_t > NOW_PLAYING_EPSILON, |el| {
            el.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(active_t)
                    .child(now_playing_bars(playing, 1.0)),
            )
        })
        .into_any_element()
}

pub(crate) struct VirtualSongTable {
    pub id: &'static str,
    pub id_prefix: &'static str,
    pub small: bool,
    pub source: SongListSource,
    pub limit: usize,
    pub play: fn(&mut AppShell, u64, &mut Context<AppShell>),
    pub scroll: VirtualListScrollHandle,
    /// 本帧可见的曲目数，调用方按筛选/游标算好后传入。
    pub rows: usize,
    /// 当前播放曲目 ID；不在本列表时不标记任何行。
    pub current: Option<u64>,
    /// 当前曲目是否处于播放中；暂停只影响指示条不透明度。
    pub playing: bool,
    /// 是否显示添加日期列。
    pub show_date: bool,
    /// 封面模式是否让行容器左右溢出以贴齐页面内容边界。
    pub flush_cover: bool,
}

/// 封面模式曲目行：指示槽、封面、歌名/艺人、专辑、可选日期与时长。
///
/// `RenderOnce` 在真正绘制时才拿到 `Window`，260ms 的悬停底色与当前曲目
/// 过渡才能交给 `transition` 逐帧求值；播放/艺人回调由调用方预绑定。
#[derive(IntoElement)]
pub(crate) struct CoverSongRow {
    view: SongRowView,
    song_id: u64,
    id_prefix: &'static str,
    images: Entity<BoundedImageCache>,
    small: bool,
    current: bool,
    playing: bool,
    show_artist: bool,
    date: Option<SharedString>,
    on_play: Option<ClickHandler>,
    on_artist: Option<ClickHandler>,
    /// 详情页曲目表让行容器左右溢出以贴齐封面与上方 tab，播放柱形图叠加在封面右下角。
    flush_cover: bool,
}

impl CoverSongRow {
    pub(crate) fn new(
        view: SongRowView,
        song_id: u64,
        id_prefix: &'static str,
        images: Entity<BoundedImageCache>,
        small: bool,
        current: bool,
        playing: bool,
    ) -> Self {
        Self {
            view,
            song_id,
            id_prefix,
            images,
            small,
            current,
            playing,
            show_artist: true,
            date: None,
            on_play: None,
            on_artist: None,
            flush_cover: false,
        }
    }

    pub(crate) fn flush_cover(mut self, flush: bool) -> Self {
        self.flush_cover = flush;
        self
    }

    pub(crate) fn show_artist(mut self, show: bool) -> Self {
        self.show_artist = show;
        self
    }

    pub(crate) fn date(mut self, date: Option<SharedString>) -> Self {
        self.date = date;
        self
    }

    /// 保留调用方原有的 `.on_click(cx.listener(...))` 写法。
    pub(crate) fn on_play(
        mut self,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_play = Some(Box::new(listener));
        self
    }

    /// 艺人点击回调由调用方预绑定，因为本组件在 `&mut App` 上渲染，
    /// 无法直接调用需要 `Context<AppShell>` 的 `go_to_artist`。
    pub(crate) fn on_artist(
        mut self,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_artist = Some(Box::new(listener));
        self
    }
}

impl RenderOnce for CoverSongRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let CoverSongRow {
            view,
            song_id,
            id_prefix,
            images,
            small,
            current,
            playing,
            show_artist,
            date,
            on_play,
            on_artist,
            flush_cover,
        } = self;

        let key = view.key.clone();
        let hover_t = page_hover_t(key.clone(), window, cx, 260);
        // 一次性过渡：切歌时旧行淡出、新行淡入；首帧直接采用目标值。
        let active_t = transition(
            ElementId::NamedInteger(key.clone(), NOW_PLAYING_TRANSITION_CHANNEL),
            if current { 1.0_f32 } else { 0.0 },
            motion(240),
            window,
            cx,
        );
        let hover_bg = m::mix(cx.theme().transparent, m::hover_black(), hover_t);
        let current_bg = m::mix(m::blue_soft(), m::blue_soft_active(), hover_t);
        let bg = m::mix(hover_bg, current_bg, active_t);
        let variant = ButtonCustomVariant::new(cx)
            .color(bg)
            .foreground(m::button_neutral_foreground_hover())
            .hover(bg)
            .active(m::active_black())
            .shadow(false);

        // 翻译后的 fallback 仍在渲染时解析，不写进缓存。
        let title: SharedString = if view.title.is_empty() {
            t!("common.unknown_title").into()
        } else {
            view.title.clone()
        };
        let artist: SharedString = if view.artist.is_empty() {
            t!("common.unknown_artist").into()
        } else {
            view.artist.clone()
        };
        let album: SharedString = if view.album.is_empty() {
            "—".into()
        } else {
            view.album.clone()
        };
        let title_color = m::mix(m::button_neutral_foreground_hover(), m::blue(), active_t);
        let color = view.color;
        let artist_element: AnyElement = match on_artist {
            Some(on_artist) if !view.artist.is_empty() => div()
                .id(ElementId::NamedInteger(
                    view.key.clone(),
                    ARTIST_LINK_ELEMENT_CHANNEL,
                ))
                .mt(px(4.0))
                .max_w_full()
                .truncate()
                .text_size(m::text_px(10.0))
                .text_color(m::muted())
                .cursor_pointer()
                .hover(|style| style.text_color(m::blue()))
                .active(|style| style.opacity(0.7))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    on_artist(event, window, cx);
                })
                .child(artist)
                .into_any_element(),
            _ => div()
                .mt(px(4.0))
                .w_full()
                .truncate()
                .text_size(m::text_px(10.0))
                .text_color(m::muted())
                .child(artist)
                .into_any_element(),
        };
        let mark: SharedString = if view.title.is_empty() {
            cover_mark(title.as_ref(), '♪')
        } else {
            view.mark.clone()
        };
        let cover_size = song_cover_size(small);
        let fallback = {
            let mark = mark.clone();
            move || {
                div()
                    .w(px(cover_size))
                    .h(px(cover_size))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(m::radius_sm())
                    .bg(color)
                    .text_size(m::text_px(11.0))
                    .font_weight(FontWeight(700.0))
                    .text_color(m::cover_white())
                    .child(mark.clone())
                    .into_any_element()
            }
        };
        let cover: AnyElement = match view.thumbnail_url.clone() {
            Some(url) => img(url)
                .image_cache(&images)
                .id(("content-song-cover", song_id))
                .w(px(cover_size))
                .h(px(cover_size))
                .flex_shrink_0()
                .rounded(m::radius_sm())
                .object_fit(ObjectFit::Cover)
                .with_fallback(fallback)
                .into_any_element(),
            None => fallback(),
        };

        // 详情页封面模式把播放柱形图叠在封面右下角，复用首页最近播放的设计。
        let cover: AnyElement = if flush_cover {
            div()
                .relative()
                .flex_shrink_0()
                .child(cover)
                .when(active_t > NOW_PLAYING_EPSILON, |el| {
                    el.child(
                        div()
                            .absolute()
                            .right(px(2.0))
                            .bottom(px(2.0))
                            .p(px(3.0))
                            .rounded(m::radius_xs())
                            .bg(m::alpha(0x1D1D1FB8))
                            .flex()
                            .items_center()
                            .justify_center()
                            .opacity(active_t)
                            .child(now_playing_bars(playing, 1.0)),
                    )
                })
                .into_any_element()
        } else {
            cover
        };

        // 固定宽度的指示槽：非当前行留空，保证切换状态时封面与文字不位移。
        let indicator = || {
            div()
                .w(px(SONG_ROW_INDICATOR_WIDTH))
                .h(px(NOW_PLAYING_BARS_HEIGHT))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .when(active_t > NOW_PLAYING_EPSILON, |el| {
                    el.child(now_playing_bars(playing, active_t))
                })
                .into_any_element()
        };

        let mut first_column = h_flex()
            .min_w(px(if small { 0.0 } else { 190.0 }))
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(11.0));
        first_column = if flush_cover {
            first_column.child(cover)
        } else {
            first_column.child(indicator()).child(cover)
        };
        let mut row = h_flex().w_full().items_center().gap(px(15.0)).child(
            first_column.child(
                div()
                    .min_w_0()
                    .flex_1()
                    .v_flex()
                    .items_start()
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(m::text_px(11.0))
                            .font_weight(FontWeight(650.0))
                            .text_color(title_color)
                            .child(title.clone()),
                    )
                    .when(show_artist, |el| el.child(artist_element)),
            ),
        );
        if !small {
            row = row.child(
                div()
                    .w(px(180.0))
                    .min_w(px(120.0))
                    .truncate()
                    .text_size(m::text_px(10.0))
                    .text_color(m::muted())
                    .child(album),
            );
            if let Some(date) = date.as_ref() {
                row = row.child(
                    div()
                        .w(px(170.0))
                        .min_w(px(110.0))
                        .text_size(m::text_px(10.0))
                        .text_color(m::muted())
                        .child(date.clone()),
                );
            }
        }
        row = row.child(
            div()
                .w(px(if small { 50.0 } else { 54.0 }))
                .flex_shrink_0()
                .text_right()
                .text_size(m::text_px(10.0))
                .text_color(cx.theme().muted_foreground)
                .child(view.duration.clone()),
        );

        let accessibility_label = if current {
            t!("common.now_playing_title", title = title.as_ref())
        } else {
            t!("common.play_title", title = title.as_ref())
        };
        let mut button = Button::new(ElementId::NamedInteger(id_prefix.into(), song_id))
            .custom(variant)
            .accessibility_label(accessibility_label)
            .h(px(song_row_height(small)))
            .pl(px(12.0))
            .pr(px(12.0))
            .py(px(if small { 3.0 } else { 5.0 }))
            .rounded(m::radius_md())
            .when(!flush_cover, |el| el.w_full())
            .when(flush_cover, |el| {
                el.ml(px(-COVER_ROW_HORIZONTAL_BLEED))
                    .mr(px(-COVER_ROW_HORIZONTAL_BLEED))
            })
            .on_hover(page_hover(key, window))
            .child(row);
        if let Some(on_play) = on_play {
            button = button.on_click(on_play);
        }
        button
    }
}

/// 序号模式曲目行：绝对序号/播放状态、单行标题与时长。
#[derive(IntoElement)]
pub(crate) struct IndexSongRow {
    key: SharedString,
    id_prefix: &'static str,
    song_id: u64,
    small: bool,
    /// 列表中的绝对序号（从 1 开始），跨虚拟化窗口保持全局序号。
    index: usize,
    title: SharedString,
    duration: SharedString,
    current: bool,
    playing: bool,
    on_play: Option<ClickHandler>,
}

impl IndexSongRow {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        key: SharedString,
        id_prefix: &'static str,
        song_id: u64,
        small: bool,
        index: usize,
        title: SharedString,
        duration: SharedString,
        current: bool,
        playing: bool,
    ) -> Self {
        Self {
            key,
            id_prefix,
            song_id,
            small,
            index,
            title,
            duration,
            current,
            playing,
            on_play: None,
        }
    }

    pub(crate) fn on_play(
        mut self,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_play = Some(Box::new(listener));
        self
    }
}

impl RenderOnce for IndexSongRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let IndexSongRow {
            key,
            id_prefix,
            song_id,
            small,
            index,
            title,
            duration,
            current,
            playing,
            on_play,
        } = self;
        let title: SharedString = if title.is_empty() {
            t!("common.unknown_title").into()
        } else {
            title
        };
        let hover_t = page_hover_t(key.clone(), window, cx, 240);
        // 一次性过渡：切歌时旧行淡出、新行淡入；首帧直接采用目标值。
        let active_t = transition(
            ElementId::NamedInteger(key.clone(), NOW_PLAYING_TRANSITION_CHANNEL),
            if current { 1.0_f32 } else { 0.0 },
            motion(240),
            window,
            cx,
        );
        let hovered = hovered_page(key.as_ref());
        let hover_bg = m::mix(cx.theme().transparent, m::hover_black(), hover_t);
        let current_bg = m::mix(m::blue_soft(), m::blue_soft_active(), hover_t);
        let bg = m::mix(hover_bg, current_bg, active_t);
        let variant = ButtonCustomVariant::new(cx)
            .color(bg)
            .foreground(m::button_neutral_foreground_hover())
            .hover(bg)
            .active(m::active_black())
            .shadow(false);
        let title_color = m::mix(m::button_neutral_foreground_hover(), m::blue(), active_t);
        let accessibility_label = if current {
            t!("common.now_playing_title", title = title.as_ref())
        } else {
            t!("common.play_title", title = title.as_ref())
        };
        let row = h_flex()
            .w_full()
            .items_center()
            .gap(px(if small {
                COMPACT_INDEX_ROW_GAP
            } else {
                INDEX_ROW_GAP
            }))
            .child(song_index_slot(
                if small {
                    COMPACT_INDEX_COLUMN_WIDTH
                } else {
                    INDEX_COLUMN_WIDTH
                },
                index,
                hovered,
                active_t,
                playing,
            ))
            .child(
                div().min_w_0().flex_1().child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(m::text_px(11.0))
                        .font_weight(FontWeight(620.0))
                        .text_color(title_color)
                        .child(title),
                ),
            )
            .child(
                div()
                    .w(px(if small {
                        COMPACT_INDEX_TIME_WIDTH
                    } else {
                        INDEX_TIME_WIDTH
                    }))
                    .flex_shrink_0()
                    .text_right()
                    .text_size(m::text_px(10.0))
                    .text_color(m::muted())
                    .child(duration),
            );
        let mut button = Button::new(ElementId::NamedInteger(id_prefix.into(), song_id))
            .custom(variant)
            .accessibility_label(accessibility_label)
            .w_full()
            .h(px(song_row_height(small)))
            .px(px(if small {
                COMPACT_INDEX_ROW_PADDING_X
            } else {
                INDEX_ROW_PADDING_X
            }))
            .rounded(m::radius_md())
            .on_hover(page_hover(key, window))
            .child(row);
        if let Some(on_play) = on_play {
            button = button.on_click(on_play);
        }
        button
    }
}

/// 曲目列表跟随页面滚动窗口化；仅构建可见行，行内数据来自展示缓存。
pub(crate) fn song_virtual_table(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: VirtualSongTable,
) -> AnyElement {
    let style = view.song_list_style();
    let len = spec.rows.min(spec.limit);
    let (source, limit, small, id_prefix, play, id, scroll, current, playing, show_date, flush_cover) = (
        spec.source,
        spec.limit,
        spec.small,
        spec.id_prefix,
        spec.play,
        spec.id,
        spec.scroll,
        spec.current,
        spec.playing,
        spec.show_date,
        spec.flush_cover,
    );

    windowed_rows(
        view,
        cx,
        smooth,
        window,
        WindowedListSpec {
            id,
            scroll,
            geometry: RowGeometry::uniform(px(song_row_height(small)), len),
            columns: 1,
        },
        move |this, visible_range: Range<usize>, _window, cx| {
            let songs = match source {
                SongListSource::Library => &this.library.songs,
                SongListSource::Liked => &this.liked.songs,
            };
            visible_range
                .filter_map(|index| songs.get(index).map(|song| (index, song)))
                .take(limit)
                .map(|(index, song)| {
                    let song_id = song.id();
                    let row_view = this.song_row_cache.get_or_insert(id_prefix, song);
                    let is_current = current == Some(song_id);
                    let play_listener = cx.listener(move |this, _, _, cx| {
                        play(this, song_id, cx);
                        cx.notify();
                    });
                    match style {
                        SongListStyle::Cover => {
                            let images = this.images.clone();
                            let artist_click = row_view
                                .artist_id
                                .filter(|_| !row_view.artist.is_empty())
                                .map(|artist_id| {
                                    let artist_name = row_view.artist.to_string();
                                    cx.listener(move |this, _, _, cx| {
                                        this.go_to_artist(
                                            ArtistRef {
                                                id: artist_id,
                                                name: artist_name.clone(),
                                                avatar_url: String::new(),
                                            },
                                            cx,
                                        );
                                    })
                                });
                            let mut row = CoverSongRow::new(
                                row_view, song_id, id_prefix, images, small, is_current, playing,
                            )
                            .date(show_date.then(|| "—".into()))
                            .flush_cover(flush_cover)
                            .on_play(play_listener);
                            if let Some(artist_click) = artist_click {
                                row = row.on_artist(artist_click);
                            }
                            row.into_any_element()
                        }
                        SongListStyle::Index => IndexSongRow::new(
                            row_view.key,
                            id_prefix,
                            song_id,
                            small,
                            index + 1,
                            row_view.title,
                            row_view.duration,
                            is_current,
                            playing,
                        )
                        .on_play(play_listener)
                        .into_any_element(),
                    }
                })
                .collect()
        },
    )
}

/// 现有序号表头：`# | 标题 | 时长`。
fn index_song_head(small: bool) -> AnyElement {
    h_flex()
        .w_full()
        .items_center()
        .gap(px(if small {
            COMPACT_INDEX_ROW_GAP
        } else {
            INDEX_ROW_GAP
        }))
        .px(px(if small {
            COMPACT_INDEX_ROW_PADDING_X
        } else {
            INDEX_ROW_PADDING_X
        }))
        .pb(px(8.0))
        .text_size(m::text_px(10.0))
        .text_color(m::muted())
        .child(
            div()
                .w(px(if small {
                    COMPACT_INDEX_COLUMN_WIDTH
                } else {
                    INDEX_COLUMN_WIDTH
                }))
                .text_center()
                .child("#"),
        )
        .child(div().min_w_0().flex_1().child(t!("table.title")))
        .child(
            div()
                .w(px(if small {
                    COMPACT_INDEX_TIME_WIDTH
                } else {
                    INDEX_TIME_WIDTH
                }))
                .flex_shrink_0()
                .text_right()
                .child(t!("table.time")),
        )
        .into_any_element()
}

/// 封面模式表头：可选指示槽、标题、专辑（!small）、可选日期（show_date && !small）与时长。
fn cover_song_head(small: bool, show_date: bool, flush_cover: bool) -> AnyElement {
    let title = t!("table.title").to_string();
    let album = t!("table.album").to_string();
    let date = t!("table.date_added").to_string();
    let time = t!("table.time").to_string();
    let mut head = h_flex()
        .items_center()
        .gap(px(15.0))
        .pl(px(12.0))
        .pr(px(12.0))
        .pb(px(8.0))
        .text_size(m::text_px(10.0))
        .text_color(m::muted())
        .when(!flush_cover, |el| el.w_full())
        .when(flush_cover, |el| {
            el.ml(px(-COVER_ROW_HORIZONTAL_BLEED))
                .mr(px(-COVER_ROW_HORIZONTAL_BLEED))
        })
        .child(
            h_flex()
                .min_w(px(if small { 0.0 } else { 190.0 }))
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(11.0))
                .when(!flush_cover, |el| {
                    el.child(div().w(px(SONG_ROW_INDICATOR_WIDTH)).flex_shrink_0())
                })
                .child(title),
        );
    // 窄窗口隐藏专辑/日期两列，只保留标题与时长（参考稿 650px 断点）。
    if !small {
        head = head.child(div().w(px(180.0)).min_w(px(120.0)).child(album));
        if show_date {
            head = head.child(div().w(px(170.0)).min_w(px(110.0)).child(date));
        }
    }
    head.child(
        div()
            .w(px(if small { 50.0 } else { 54.0 }))
            .flex_shrink_0()
            .text_right()
            .child(time),
    )
    .into_any_element()
}

/// 曲目列表表头；按用户选择的列表样式渲染封面列或序号列。
pub(crate) fn song_head(
    style: SongListStyle,
    small: bool,
    show_date: bool,
    flush_cover: bool,
) -> AnyElement {
    match style {
        SongListStyle::Cover => cover_song_head(small, show_date, flush_cover),
        SongListStyle::Index => index_song_head(small),
    }
}

/// 详情页曲目表头：封面模式无日期列且封面贴齐左边界，序号模式沿用 `# | 标题 | 时长`。
pub(crate) fn numbered_song_head(style: SongListStyle, small: bool) -> AnyElement {
    match style {
        SongListStyle::Cover => cover_song_head(small, false, true),
        SongListStyle::Index => index_song_head(small),
    }
}

pub(crate) struct NumberedSongTable<'a> {
    pub id: &'static str,
    pub id_prefix: &'static str,
    pub scroll: VirtualListScrollHandle,
    pub small: bool,
    pub rows: usize,
    pub songs: &'a [Song],
    /// 封面模式是否显示艺人副标题；艺人页的歌全部归属同一人，隐藏副标题。
    pub show_artist: bool,
    pub play: fn(&mut AppShell, u64, &mut Context<AppShell>),
    /// 当前播放曲目 ID；不在本列表时不标记任何行。
    pub current: Option<u64>,
    /// 当前曲目是否处于播放中；暂停只影响指示条不透明度。
    pub playing: bool,
}

/// 详情页曲目表：行宽、行高与表头保持一致，按列表样式渲染封面行或序号行。
pub(crate) fn numbered_song_table(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: NumberedSongTable<'_>,
) -> AnyElement {
    let style = view.song_list_style();
    let songs = spec.songs;
    let (id, id_prefix, small, rows, show_artist, play, scroll, current, playing) = (
        spec.id,
        spec.id_prefix,
        spec.small,
        spec.rows,
        spec.show_artist,
        spec.play,
        spec.scroll,
        spec.current,
        spec.playing,
    );
    windowed_rows(
        view,
        cx,
        smooth,
        window,
        WindowedListSpec {
            id,
            scroll,
            geometry: RowGeometry::uniform(px(song_row_height(small)), rows),
            columns: 1,
        },
        move |this, visible_range: Range<usize>, _window, cx| {
            visible_range
                .filter_map(|index| songs.get(index).map(|song| (index, song)))
                .map(|(index, song)| {
                    let song_id = song.id();
                    let row_view = this.song_row_cache.get_or_insert(id_prefix, song);
                    let is_current = current == Some(song_id);
                    let play_listener = cx.listener(move |this, _, _, cx| {
                        play(this, song_id, cx);
                        cx.notify();
                    });
                    match style {
                        SongListStyle::Cover => {
                            let images = this.images.clone();
                            let artist_click = row_view
                                .artist_id
                                .filter(|_| !row_view.artist.is_empty())
                                .map(|artist_id| {
                                    let artist_name = row_view.artist.to_string();
                                    cx.listener(move |this, _, _, cx| {
                                        this.go_to_artist(
                                            ArtistRef {
                                                id: artist_id,
                                                name: artist_name.clone(),
                                                avatar_url: String::new(),
                                            },
                                            cx,
                                        );
                                    })
                                });
                            let mut row = CoverSongRow::new(
                                row_view, song_id, id_prefix, images, small, is_current, playing,
                            )
                            .show_artist(show_artist)
                            .flush_cover(true)
                            .on_play(play_listener);
                            if let Some(artist_click) = artist_click {
                                row = row.on_artist(artist_click);
                            }
                            row.into_any_element()
                        }
                        SongListStyle::Index => IndexSongRow::new(
                            row_view.key,
                            id_prefix,
                            song_id,
                            small,
                            index + 1,
                            row_view.title,
                            row_view.duration,
                            is_current,
                            playing,
                        )
                        .on_play(play_listener)
                        .into_any_element(),
                    }
                })
                .collect()
        },
    )
}
