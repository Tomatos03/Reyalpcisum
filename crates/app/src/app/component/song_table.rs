//! 曲目表控件：共享曲目行、编号曲目表与页面滚动窗口化。
//!
//! 行内只使用黑白灰与悬停播放符号；数据来自调用方预先算好的展示结构，
//! 组件本身不依赖 `AppView`。

use rust_i18n::t;

use std::ops::Range;

use gpui::base::{h_flex, StyledExt as _, VirtualListScrollHandle};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, img, AnyElement, App, ClickEvent, Context, ElementId, Entity, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, ObjectFit, ParentElement as _, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};
use reyalpcisum_core::library::model::Song;

use crate::app::image_cache::BoundedImageCache;
use crate::app::presentation::{cover_mark, SongRowView};

use super::super::metrics as m;
use super::super::motion::hovered_page;
use super::super::smooth_scroll::SmoothScroll;
use super::super::state::{format_duration, ArtistRef};
use super::super::{AppView, SongListSource};
use super::hover::{page_hover, page_hover_t};
use super::virtual_list::{windowed_rows, RowGeometry, WindowedListSpec};
use gpui::px;

/// 曲目行与骨架行共用的常规高度，虚拟列表按它构造尺寸表。
const SONG_ROW_HEIGHT: f32 = 58.0;
/// 紧凑模式下的行高：更矮的行让同一屏显示更多曲目。
const COMPACT_SONG_ROW_HEIGHT: f32 = 44.0;
/// 详情页编号曲目行的固定高度。
const DETAIL_SONG_ROW_HEIGHT: f32 = 56.0;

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

pub(crate) struct VirtualSongTable {
    pub id: &'static str,
    pub id_prefix: &'static str,
    pub small: bool,
    pub source: SongListSource,
    pub limit: usize,
    pub play: fn(&mut AppView, u64, &mut Context<AppView>),
    pub scroll: VirtualListScrollHandle,
    /// 本帧可见的曲目数，调用方按筛选/游标算好后传入。
    pub rows: usize,
}

/// 曲目行组件：封面、歌名、艺人、专辑与时长全部来自预计算的展示数据。
///
/// `RenderOnce` 在真正绘制时才拿到 `Window`，260ms 的悬停底色才能交给
/// `transition` 逐帧求值；播放回调由调用方用 `cx.listener` 预绑定。
#[derive(IntoElement)]
struct SongRow {
    song_id: u64,
    view: crate::app::presentation::SongRowView,
    small: bool,
    images: Entity<BoundedImageCache>,
    on_play: Option<ClickHandler>,
    on_artist: Option<ClickHandler>,
}

impl SongRow {
    fn new(
        song_id: u64,
        view: SongRowView,
        small: bool,
        images: Entity<BoundedImageCache>,
    ) -> Self {
        Self {
            song_id,
            view,
            small,
            images,
            on_play: None,
            on_artist: None,
        }
    }

    /// 保留调用方原有的 `.on_click(cx.listener(...))` 写法。
    fn on_play(mut self, listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_play = Some(Box::new(listener));
        self
    }

    /// 艺人点击回调由调用方预绑定，因为本组件在 `&mut App` 上渲染，
    /// 无法直接调用需要 `Context<AppView>` 的 `go_to_artist`。
    fn on_artist(
        mut self,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_artist = Some(Box::new(listener));
        self
    }
}

impl RenderOnce for SongRow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let SongRow {
            song_id,
            view,
            small,
            images,
            on_play,
            on_artist,
        } = self;

        let key = view.key.clone();
        let t = page_hover_t(key.as_ref(), window, cx, 260);
        let bg = m::mix(cx.theme().transparent, m::hover_black(), t);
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
        let color = view.color;
        let artist_element: AnyElement = match on_artist {
            Some(on_artist) if !view.artist.is_empty() => div()
                .id(ElementId::Name(format!("{}-artist", view.key).into()))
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
            cover_mark(title.as_ref(), '♪').into()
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

        let mut row = h_flex().w_full().items_center().gap(px(15.0)).child(
            h_flex()
                .min_w(px(if small { 0.0 } else { 190.0 }))
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(11.0))
                .child(cover)
                .child(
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
                                .child(title.clone()),
                        )
                        .child(artist_element),
                ),
        );
        if !small {
            row = row
                .child(
                    div()
                        .w(px(180.0))
                        .min_w(px(120.0))
                        .truncate()
                        .text_size(m::text_px(10.0))
                        .text_color(m::muted())
                        .child(album),
                )
                .child(
                    div()
                        .w(px(170.0))
                        .min_w(px(110.0))
                        .text_size(m::text_px(10.0))
                        .text_color(m::muted())
                        .child("—"),
                );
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

        let mut button = Button::new(ElementId::NamedInteger("content-song".into(), song_id))
            .custom(variant)
            .accessibility_label(t!("common.play_title", title = title.as_ref()))
            .w_full()
            .h(px(song_row_height(small)))
            .px(px(12.0))
            .py(px(if small { 3.0 } else { 5.0 }))
            .rounded(m::radius_md())
            .on_hover(page_hover(key.as_ref()))
            .child(row);
        if let Some(on_play) = on_play {
            button = button.on_click(on_play);
        }
        button
    }
}

/// 曲目列表跟随页面滚动窗口化；仅构建可见行，行内数据来自展示缓存。
pub(crate) fn song_virtual_table(
    view: &AppView,
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: VirtualSongTable,
) -> AnyElement {
    let len = spec.rows.min(spec.limit);
    let (source, limit, small, id_prefix, play, id, scroll) = (
        spec.source,
        spec.limit,
        spec.small,
        spec.id_prefix,
        spec.play,
        spec.id,
        spec.scroll,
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
                .filter_map(|index| songs.get(index))
                .take(limit)
                .map(|song| {
                    let song_id = song.id();
                    let view = this.song_row_cache.get_or_insert(id_prefix, song);
                    let images = this.images.clone();
                    let artist_click =
                        song.artist_id()
                            .filter(|_| !song.artist().is_empty())
                            .map(|artist_id| {
                                let artist_name = song.artist().to_string();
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
                    let mut row = SongRow::new(song_id, view, small, images).on_play(cx.listener(
                        move |this, _, _, cx| {
                            play(this, song_id, cx);
                            cx.notify();
                        },
                    ));
                    if let Some(artist_click) = artist_click {
                        row = row.on_artist(artist_click);
                    }
                    row.into_any_element()
                })
                .collect()
        },
    )
}

/// 详情页的编号曲目表：列表头、行宽与行高保持一致，避免专辑/歌单两个页面各写一套。
pub(crate) fn numbered_song_head(small: bool) -> AnyElement {
    h_flex()
        .w_full()
        .items_center()
        .gap(px(if small { 8.0 } else { 12.0 }))
        .px(px(if small { 8.0 } else { 14.0 }))
        .pb(px(8.0))
        .text_size(m::text_px(10.0))
        .text_color(m::muted())
        .child(
            div()
                .w(px(if small { 28.0 } else { 40.0 }))
                .text_center()
                .child("#"),
        )
        .child(div().min_w_0().flex_1().child(t!("table.title")))
        .child(
            div()
                .w(px(if small { 44.0 } else { 66.0 }))
                .flex_shrink_0()
                .text_right()
                .child(t!("table.time")),
        )
        .into_any_element()
}

pub(crate) struct NumberedSongTable<'a> {
    pub id: &'static str,
    pub id_prefix: &'static str,
    pub scroll: VirtualListScrollHandle,
    pub small: bool,
    pub rows: usize,
    pub songs: &'a [Song],
    /// 详情页默认显示艺人副标题；艺人页的歌全部归属同一人，隐藏副标题。
    pub show_artist: bool,
    pub play: fn(&mut AppView, u64, &mut Context<AppView>),
}

/// 编号曲目使用页面滚动窗口化；仅构建可见行，行内只有黑白灰与悬停播放符号。
pub(crate) fn numbered_song_table(
    view: &AppView,
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: NumberedSongTable<'_>,
) -> AnyElement {
    let songs = spec.songs;
    let (id, id_prefix, small, rows, show_artist, play, scroll) = (
        spec.id,
        spec.id_prefix,
        spec.small,
        spec.rows,
        spec.show_artist,
        spec.play,
        spec.scroll,
    );
    windowed_rows(
        view,
        cx,
        smooth,
        window,
        WindowedListSpec {
            id,
            scroll,
            geometry: RowGeometry::uniform(px(DETAIL_SONG_ROW_HEIGHT), rows),
            columns: 1,
        },
        move |_this, visible_range: Range<usize>, window, cx| {
            let start = visible_range.start;
            visible_range
                .filter_map(|index| songs.get(index))
                .enumerate()
                .map(|(offset, song)| {
                    numbered_song_row(
                        cx,
                        window,
                        id_prefix,
                        small,
                        show_artist,
                        start + offset,
                        song,
                        play,
                    )
                })
                .collect()
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn numbered_song_row(
    cx: &mut Context<AppView>,
    window: &mut Window,
    id_prefix: &'static str,
    small: bool,
    show_artist: bool,
    index: usize,
    song: &Song,
    play: fn(&mut AppView, u64, &mut Context<AppView>),
) -> AnyElement {
    let song_id = song.id();
    let key = format!("{id_prefix}-{song_id}");
    let t = page_hover_t(&key, window, cx, 240);
    let hovered = hovered_page(&key);
    let bg = m::mix(cx.theme().transparent, m::hover_black(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(m::button_neutral_foreground_hover())
        .hover(bg)
        .active(m::active_black())
        .shadow(false);
    let title = if song.title().is_empty() {
        t!("common.unknown_title").to_string()
    } else {
        song.title().to_string()
    };
    let artist = if song.artist().is_empty() {
        t!("common.unknown_artist").to_string()
    } else {
        song.artist().to_string()
    };
    let marker = if hovered {
        "▶".to_string()
    } else {
        format!("{:02}", index + 1)
    };
    // 有艺人 ID 时作者名可点击；点击只导航，不触发整行播放。
    let artist_element: AnyElement = match song.artist_id() {
        Some(artist_id) => {
            let click_name = artist.clone();
            div()
                .id(ElementId::Name(
                    format!("{id_prefix}-artist-{song_id}").into(),
                ))
                .mt(px(4.0))
                .max_w_full()
                .truncate()
                .text_size(m::text_px(10.0))
                .text_color(cx.theme().muted_foreground)
                .cursor_pointer()
                .hover(|style| style.text_color(m::blue()))
                .active(|style| style.opacity(0.7))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.go_to_artist(
                        ArtistRef {
                            id: artist_id,
                            name: click_name.clone(),
                            avatar_url: String::new(),
                        },
                        cx,
                    );
                }))
                .child(artist)
                .into_any_element()
        }
        None => div()
            .mt(px(4.0))
            .w_full()
            .truncate()
            .text_size(m::text_px(10.0))
            .text_color(cx.theme().muted_foreground)
            .child(artist)
            .into_any_element(),
    };

    let row = Button::new(ElementId::NamedInteger(id_prefix.into(), song_id))
        .custom(variant)
        .accessibility_label(t!("common.play_title", title = &title))
        .w_full()
        .h(px(DETAIL_SONG_ROW_HEIGHT - 6.0))
        .px(px(if small { 8.0 } else { 14.0 }))
        .gap(px(if small { 8.0 } else { 12.0 }))
        .rounded(m::radius_md())
        .on_hover(page_hover(&key))
        .on_click(cx.listener(move |this, _, _, cx| {
            play(this, song_id, cx);
            cx.notify();
        }))
        .child(
            div()
                .w(px(if small { 28.0 } else { 40.0 }))
                .flex_shrink_0()
                .text_center()
                .text_size(m::text_px(10.0))
                .text_color(if hovered {
                    cx.theme().foreground
                } else {
                    cx.theme().muted_foreground
                })
                .child(marker),
        )
        .child(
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
                        .font_weight(FontWeight(620.0))
                        .child(title),
                )
                .when(show_artist, |el| el.child(artist_element)),
        )
        .child(
            div()
                .w(px(if small { 44.0 } else { 66.0 }))
                .flex_shrink_0()
                .text_right()
                .text_size(m::text_px(10.0))
                .text_color(cx.theme().muted_foreground)
                .child(format_duration(song.duration())),
        );

    div()
        .w_full()
        .h(px(DETAIL_SONG_ROW_HEIGHT))
        .flex()
        .items_center()
        .child(row)
        .into_any_element()
}

pub(crate) fn song_head(small: bool) -> impl IntoElement {
    let title = t!("table.title").to_string();
    let album = t!("table.album").to_string();
    let date = t!("table.date_added").to_string();
    let time = t!("table.time").to_string();
    let mut head = h_flex()
        .w_full()
        .items_center()
        .gap(px(15.0))
        .px(px(12.0))
        .pb(px(8.0))
        .text_size(m::text_px(10.0))
        .text_color(m::muted())
        .child(
            div()
                .min_w(px(if small { 0.0 } else { 190.0 }))
                .flex_1()
                .child(title),
        );
    // 窄窗口隐藏专辑/日期两列，只保留标题与时长（参考稿 650px 断点）。
    if !small {
        head = head
            .child(div().w(px(180.0)).min_w(px(120.0)).child(album))
            .child(div().w(px(170.0)).min_w(px(110.0)).child(date));
    }
    head.child(
        div()
            .w(px(if small { 50.0 } else { 54.0 }))
            .flex_shrink_0()
            .text_right()
            .child(time),
    )
}
