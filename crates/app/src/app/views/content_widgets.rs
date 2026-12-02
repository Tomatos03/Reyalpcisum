//! 真实接口数据的列表控件：曲目行、专辑/歌单卡片和通用加载状态。
//!
//! 与 `common.rs` 的参考稿演示控件分开，避免把静态示例数据和 API 数据混用。

use rust_i18n::t;

use std::ops::Range;

use gpui::base::{h_flex, v_virtual_list, StyledExt as _, VirtualListScrollHandle};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, img, point, AnyElement, Context, ElementId, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ObjectFit, ParentElement as _, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};
use reyalpcisum_core::library::model::Song;
use reyalpcisum_core::service::catalog::{CatalogAlbum, CatalogPlaylist};

use crate::app::image_cache::BoundedImageCache;

use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::presentation::{cover_color, cover_mark, SongRowCache};
use super::super::smooth_scroll::{self, SmoothScroll};
use super::super::state::{CollectionRef, NavPage};
use super::super::{AppView, HomeLoadState, SongListSource};
use super::common::{
    link_button, note_text, page_hover, page_hover_t, section_heading, symbol_square,
};

/// 曲目行与骨架行共用的常规高度，虚拟列表按它构造尺寸表。
const SONG_ROW_HEIGHT: f32 = 58.0;
/// 紧凑模式下的行高：更矮的行让同一屏显示更多曲目。
const COMPACT_SONG_ROW_HEIGHT: f32 = 44.0;

pub(super) fn song_row_height(small: bool) -> f32 {
    if small {
        COMPACT_SONG_ROW_HEIGHT
    } else {
        SONG_ROW_HEIGHT
    }
}

pub(super) fn song_cover_size(small: bool) -> f32 {
    if small {
        32.0
    } else {
        39.0
    }
}

/// 虚拟曲目表的配置：数据源决定分页入口，`limit` 支持「最近 20 首」这类截断。
pub(super) struct VirtualSongTable {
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

/// 固定行高的虚拟列表接线规格；只描述几何与身份，不描述行内容。
pub(super) struct VirtualListSpec {
    pub id: &'static str,
    pub scroll: VirtualListScrollHandle,
    pub row_height: Pixels,
    /// 每行条目数；非网格列表填 1。窗口缩放改变列数时靠它换算顶部条目。
    pub columns: usize,
    pub rows: usize,
    pub height: Pixels,
}

/// 所有虚拟列表共用的构造入口：尺寸表、高度、滚动跟踪与平滑接入。
/// 行内容由调用方的闭包决定，避免各页面重复复制样板。
pub(super) fn virtual_rows(
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    spec: VirtualListSpec,
    render: impl Fn(&mut AppView, Range<usize>, &mut Window, &mut Context<AppView>) -> Vec<AnyElement>
        + 'static,
) -> AnyElement {
    let view = cx.entity();
    let handle = spec.scroll.base_handle().clone();
    let row_height = spec.row_height.as_f32().max(1.0);
    let columns = spec.columns.max(1);
    // 新内容高度下的最大偏移：行高/列数变化后先用它夹取旧位置。
    let max_offset = (row_height * spec.rows as f32 - spec.height.as_f32()).max(0.0);
    let sizes = smooth.update(cx, |this, _| {
        if let Some(previous) = this.update_row_metrics(spec.id, row_height, columns) {
            // 尺寸变化才重锚定：用户正常滚动不会进入这里。
            let offset = handle.offset();
            let y = smooth_scroll::reanchor_offset(
                offset.y.as_f32(),
                previous.row_height,
                row_height,
                previous.columns,
                columns,
                max_offset,
            );
            handle.set_offset(point(offset.x, gpui::px(y)));
            this.cancel_animation(spec.id);
        }
        this.size_table(spec.id, spec.rows, row_height)
    });
    smooth_scroll::smooth_virtual_list(
        cx,
        smooth,
        spec.id,
        &spec.scroll,
        v_virtual_list(view, spec.id, sizes, render)
            .w_full()
            .h(spec.height)
            .track_scroll(&spec.scroll),
    )
    .into_any_element()
}

/// 网格行高固定时按行虚拟化：数据超过一屏也只构建可见行。
pub(super) fn virtual_grid_height(window: &Window, rows: usize, row_height: Pixels) -> Pixels {
    // 260 是参考稿里标题/筛选占据的高度，必须和行高一样换算成实际像素；
    // 行高本身已经过 m::sp，这里不能再走一次缩放，否则大窗口会多显示行。
    let available = window.viewport_size().height.as_f32() - m::scaled(260.0);
    let max_rows = (available / row_height.as_f32()).floor().clamp(2.0, 6.0) as usize;
    gpui::px(row_height.as_f32() * rows.min(max_rows).max(1) as f32)
}

/// 页面滚动驱动的窗口化列表规格。列表元素仍是完整高度（撑开页面滚动区），
/// 但只创建与页面视口相交的那几行，避免随加载条数增长逐帧构建全部元素。
pub(super) struct WindowedListSpec {
    pub id: &'static str,
    /// 记录列表在屏幕上的位置；不用于内部滚动，滚动完全由页面容器驱动。
    pub scroll: VirtualListScrollHandle,
    pub row_height: Pixels,
    pub rows: usize,
}

/// 按页面视口计算可见行区间，并只构建这段行。
/// 列表容器保留完整高度以维持滚动条几何；可见行用绝对定位放到对应偏移。
const WINDOW_OVERSCAN: usize = 6;

/// 由页面视口与上一帧锚点推算当前可见行区间。
/// `scroll_delta` 为本帧页面滚动偏移减去上一帧偏移（向下滚动为负）。
/// 区间始终满足 `start <= end <= rows`；空列表或无效尺寸返回空区间。
pub(super) fn windowed_range(
    viewport_top: f32,
    viewport_height: f32,
    anchor_top: f32,
    scroll_delta: f32,
    row_height: f32,
    rows: usize,
) -> Range<usize> {
    if rows == 0
        || !row_height.is_finite()
        || row_height <= 0.0
        || !viewport_height.is_finite()
        || viewport_height <= 0.0
    {
        return 0..0;
    }
    let list_top = anchor_top + scroll_delta;
    let first = (((viewport_top - list_top) / row_height).floor().max(0.0) as usize).min(rows);
    let visible = (viewport_height / row_height).ceil().max(1.0) as usize;
    let start = first.saturating_sub(WINDOW_OVERSCAN).min(rows);
    let end = first
        .saturating_add(visible)
        .saturating_add(WINDOW_OVERSCAN)
        .min(rows);
    start..end.max(start)
}

pub(super) fn windowed_rows(
    view: &AppView,
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: WindowedListSpec,
    render: impl Fn(&AppView, Range<usize>, &mut Window, &mut Context<AppView>) -> Vec<AnyElement>,
) -> AnyElement {
    let row_height = spec.row_height.as_f32().max(1.0);
    let page = &view.scroll.content_scroll;
    let viewport = page.bounds();
    let has_viewport = viewport.size.height.as_f32() > 1.0;
    let viewport_top = if has_viewport {
        viewport.top().as_f32()
    } else {
        0.0
    };
    let viewport_height = if has_viewport {
        viewport.size.height.as_f32()
    } else {
        window.viewport_size().height.as_f32() - m::scaled(160.0)
    };

    // 锚点 bounds 来自上一帧；补上这一帧页面滚动的位移得到当前列表顶部。
    let anchor = spec.scroll.base_handle().bounds();
    let previous_scroll = smooth.read(cx).previous_page_scroll_y.as_f32();
    let current_scroll = page.offset().y.as_f32();
    let (anchor_top, mut scroll_delta) = if anchor.size.height.as_f32() > 0.0 {
        (anchor.top().as_f32(), current_scroll - previous_scroll)
    } else {
        // 首帧还没有锚点：列表顶部按视口顶部处理。
        (viewport_top, 0.0)
    };

    // 窗口缩放会在同一帧里改变行高与视口尺寸：本帧偏移差来自布局，
    // 不能当成用户滚动。行高变化时把差值补偿到页面偏移上，
    // 让表格首个可见行保持在原位；其余情况偏移差按 0 处理。
    let resized = smooth.update(cx, |this, _| {
        this.update_windowed_metrics(spec.id, row_height, viewport_height)
    });
    if let Some((old_row_height, _)) = resized {
        let compensation = smooth_scroll::windowed_scroll_compensation(
            viewport_top,
            anchor_top,
            old_row_height,
            row_height,
        );
        scroll_delta = 0.0;
        if compensation.abs() > 0.01 {
            let max = page.max_offset().y.as_f32().max(0.0);
            let next = (current_scroll - compensation).clamp(-max, 0.0);
            if (next - current_scroll).abs() > 0.01 {
                page.set_offset(point(page.offset().x, gpui::px(next)));
                // 补偿造成的页面偏移变化不是用户滚动：同步增量基准、
                // 并停掉页面滚动动画，避免弹簧把位置拉回旧目标。
                smooth.update(cx, |this, _| {
                    this.anchor_page_scroll(gpui::px(next));
                    this.cancel_animation("app-content");
                });
                scroll_delta = next - current_scroll;
            }
        }
    }

    let mut range = windowed_range(
        viewport_top,
        viewport_height,
        anchor_top,
        scroll_delta,
        row_height,
        spec.rows,
    );
    if resized.is_some() && !range.is_empty() {
        // 尺寸变化的那一帧，锚点与最终布局可能还差一段（页面偏移会被重新
        // 夹取）：上下各多留一段缓冲，避免顶部出现未构建的空白行。
        let start = range.start.saturating_sub(WINDOW_OVERSCAN);
        let end = range.end.saturating_add(WINDOW_OVERSCAN).min(spec.rows);
        range = start..end.max(start);
    }
    let children = if !range.is_empty() {
        render(view, range.clone(), window, cx)
    } else {
        Vec::new()
    };

    // 容器高度、绝对定位子项与每行实际高度必须使用同一套实际像素，
    // 不能再经过一次 m::sp，否则缩放后会出现空白行或行重叠。
    div()
        .id(spec.id)
        .relative()
        .w_full()
        .h(gpui::px(row_height * spec.rows as f32))
        .track_scroll(spec.scroll.base_handle())
        .when(!children.is_empty(), |el| {
            el.child(
                div()
                    .absolute()
                    .top(gpui::px(range.start as f32 * row_height))
                    .left(gpui::px(0.0))
                    .right(gpui::px(0.0))
                    .children(children),
            )
        })
        .into_any_element()
}

/// 曲目列表跟随页面滚动条：列表只构建视口内的行，补页由页面滚动触发。
pub(super) fn song_virtual_table(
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
            row_height: px(song_row_height(small)),
            rows: len,
        },
        move |this, visible_range: Range<usize>, window, cx| {
            let songs = match source {
                SongListSource::Library => &this.library.songs,
                SongListSource::Liked => &this.liked.songs,
                SongListSource::Playlist => &this.playlist_detail.songs,
            };
            visible_range
                .filter_map(|index| songs.get(index))
                .take(limit)
                .map(|song| {
                    content_song_row(
                        cx,
                        window,
                        &this.images,
                        &this.song_row_cache,
                        song,
                        id_prefix,
                        small,
                        play,
                    )
                    .into_any_element()
                })
                .collect()
        },
    )
}

/// 曲目行：封面、歌名、艺人、专辑与时长全部来自接口数据；点击把所在列表设为播放队列。
#[allow(clippy::too_many_arguments)]
pub(super) fn content_song_row(
    cx: &mut Context<AppView>,
    window: &mut Window,
    images: &Entity<BoundedImageCache>,
    rows: &SongRowCache,
    song: &Song,
    id_prefix: &'static str,
    small: bool,
    play: fn(&mut AppView, u64, &mut Context<AppView>),
) -> Button {
    let song_id = song.id();
    let song_view = rows.get_or_insert(id_prefix, song);
    let key = song_view.key.clone();
    let t = page_hover_t(key.as_ref(), window, cx, 260);
    let bg = m::mix(cx.theme().transparent, m::hover_black(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(cx.theme().foreground)
        .hover(bg)
        .active(m::active_black())
        .shadow(false);

    // 翻译后的 fallback 仍在渲染时解析，不写进缓存。
    let title: SharedString = if song_view.title.is_empty() {
        t!("common.unknown_title").into()
    } else {
        song_view.title.clone()
    };
    let artist: SharedString = if song_view.artist.is_empty() {
        t!("common.unknown_artist").into()
    } else {
        song_view.artist.clone()
    };
    let album: SharedString = if song_view.album.is_empty() {
        "—".into()
    } else {
        song_view.album.clone()
    };
    let color = song_view.color;
    let mark: SharedString = if song_view.title.is_empty() {
        cover_mark(title.as_ref(), '♪').into()
    } else {
        song_view.mark.clone()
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
                .rounded(px(8.0))
                .bg(color)
                .text_size(m::text_px(11.0))
                .font_weight(FontWeight(700.0))
                .text_color(m::cover_white())
                .child(mark.clone())
                .into_any_element()
        }
    };
    let cover: AnyElement = match song_view.thumbnail_url.clone() {
        Some(url) => img(url)
            .image_cache(images)
            .id(("content-song-cover", song_id))
            .w(px(cover_size))
            .h(px(cover_size))
            .flex_shrink_0()
            .rounded(px(8.0))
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
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(m::text_px(11.0))
                            .font_weight(FontWeight(650.0))
                            .child(title),
                    )
                    .child(
                        div()
                            .mt(px(4.0))
                            .w_full()
                            .truncate()
                            .text_size(m::text_px(10.0))
                            .text_color(m::muted())
                            .child(artist),
                    ),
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
            .child(song_view.duration.clone()),
    );

    Button::new(ElementId::NamedInteger("content-song".into(), song_id))
        .custom(variant)
        .accessibility_label(t!("common.play_title", title = song.title()))
        .w_full()
        .h(px(song_row_height(small)))
        .px(px(12.0))
        .py(px(if small { 3.0 } else { 5.0 }))
        .rounded(px(11.0))
        .on_hover(page_hover(key.as_ref()))
        .on_click(cx.listener(move |this, _, _, cx| {
            play(this, song_id, cx);
            cx.notify();
        }))
        .child(row)
}

/// 封面卡片共用结构：图片/首字占位在上,真实名称与附加信息在下。
/// 用原生 div 而不是 Button：gpui-kit Button 会把子节点强制横排,导致卡片内容被裁切。
#[allow(clippy::too_many_arguments)]
fn cover_card(
    cx: &mut Context<AppView>,
    window: &mut Window,
    images: &Entity<BoundedImageCache>,
    id: u64,
    name: &str,
    detail: String,
    cover_url: &str,
    fallback: char,
    prefix: &'static str,
    max_width: f32,
    on_click: Option<Box<dyn Fn(&mut AppView, &mut Context<AppView>) + 'static>>,
) -> AnyElement {
    let key = format!("{prefix}-{id}");
    let t = page_hover_t(&key, window, cx, 240);
    let clickable = on_click.is_some();
    let _view = cx.entity();
    let mark = cover_mark(name, fallback);
    let color = cover_color(id);

    let placeholder = {
        let mark = mark.clone();
        move || {
            div()
                .w_full()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(m::text_px(30.0))
                .font_weight(FontWeight(700.0))
                .text_color(m::cover_white())
                .child(mark.clone())
                .into_any_element()
        }
    };
    let cover: AnyElement = match cover_url {
        "" => div()
            .w_full()
            .h_full()
            .bg(color)
            .child(placeholder())
            .into_any_element(),
        url => img(crate::app::image_url::card(url))
            .image_cache(images)
            .id(ElementId::NamedInteger(prefix.into(), id))
            .w_full()
            .h_full()
            .object_fit(ObjectFit::Cover)
            .with_fallback({
                let fallback = placeholder;
                move || {
                    div()
                        .w_full()
                        .h_full()
                        .bg(color)
                        .child(fallback())
                        .into_any_element()
                }
            })
            .into_any_element(),
    };

    let mut card = div()
        .id(format!("{prefix}-card-{id}"))
        .flex_1()
        .min_w_0()
        .max_w(px(max_width))
        .p(px(12.0))
        .flex()
        .flex_col()
        .rounded(px(14.0))
        // 只过渡背景色，不改布局 offset；使用不透明的主题 hover 表面，
        // 避免半透明叠色在大面积区域发亮、圆角处露出接缝。
        .bg(m::mix(m::surface_group(), m::surface_hover(), t))
        .when(clickable, |el| {
            el.cursor_pointer()
                // 与项目其它控件一致：按下时轻微回落，抬手恢复。
                .active(|style| style.opacity(0.92))
        })
        .on_hover(page_hover(&key))
        .child(
            div()
                .w_full()
                .h(px(112.0))
                .flex_shrink_0()
                // 保持裁剪：竖版封面在 `h_full` 下仍会按自身比例溢出。
                .overflow_hidden()
                .child(cover),
        )
        .child(
            div()
                .mt(px(10.0))
                .w_full()
                .line_clamp(2)
                .line_height(m::line_px(11.0))
                .text_size(m::text_px(11.0))
                .font_weight(FontWeight(650.0))
                .child(name.to_string()),
        )
        .child(
            div()
                .mt(px(4.0))
                .w_full()
                .truncate()
                .line_height(m::line_px(10.0))
                .text_size(m::text_px(10.0))
                .text_color(cx.theme().muted_foreground)
                .child(detail),
        );
    if let Some(on_click) = on_click {
        card = card.on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)));
    }
    card.into_any_element()
}

pub(super) fn content_album_card(
    cx: &mut Context<AppView>,
    window: &mut Window,
    images: &Entity<BoundedImageCache>,
    album: &CatalogAlbum,
    id_prefix: &'static str,
    max_width: f32,
) -> AnyElement {
    let name = album.name.clone();
    let cover_url = album.cover_url.clone();
    let id = album.id;
    cover_card(
        cx,
        window,
        images,
        album.id,
        &album.name,
        if album.artist.is_empty() {
            t!("common.unknown_artist").to_string()
        } else {
            album.artist.clone()
        },
        &album.cover_url,
        '♪',
        id_prefix,
        max_width,
        Some(Box::new(move |this, cx| {
            this.go_to_view(
                NavPage::Playlist,
                Some(CollectionRef::album(id, name.clone(), cover_url.clone())),
                cx,
            );
        })),
    )
}

/// 推荐歌单卡片；点击跳转到真实歌单详情。
pub(super) fn content_playlist_card(
    cx: &mut Context<AppView>,
    window: &mut Window,
    images: &Entity<BoundedImageCache>,
    playlist: &CatalogPlaylist,
    id_prefix: &'static str,
    max_width: f32,
) -> AnyElement {
    let name = playlist.name.clone();
    let cover_url = playlist.cover_url.clone();
    let id = playlist.id;
    cover_card(
        cx,
        window,
        images,
        playlist.id,
        &playlist.name,
        t!("common.count_songs", count = playlist.track_count).to_string(),
        &playlist.cover_url,
        '♫',
        id_prefix,
        max_width,
        Some(Box::new(move |this, cx| {
            this.go_to_view(
                NavPage::Playlist,
                Some(CollectionRef::playlist(id, name.clone(), cover_url.clone())),
                cx,
            );
        })),
    )
}

pub(super) fn content_album_grid(
    cx: &mut Context<AppView>,
    window: &mut Window,
    images: &Entity<BoundedImageCache>,
    albums: &[CatalogAlbum],
    columns: usize,
    max_width: f32,
    id_prefix: &'static str,
) -> AnyElement {
    let mut root = div().v_flex().w_full().gap(px(19.0));
    for chunk in albums.chunks(columns.max(1)) {
        root =
            root.child(h_flex().w_full().min_w_0().gap(px(19.0)).children(
                chunk.iter().map(|album| {
                    content_album_card(cx, window, images, album, id_prefix, max_width)
                }),
            ));
    }
    root.into_any_element()
}

/// 虚拟化网格的数据源：从 AppView 读完整列表，列表增长时不重建整页。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum VirtualAlbumSource {
    Library,
    Discover,
}

pub(super) struct VirtualAlbumGrid {
    pub id: &'static str,
    pub id_prefix: &'static str,
    pub source: VirtualAlbumSource,
    pub columns: usize,
    pub max_width: f32,
    pub scroll: VirtualListScrollHandle,
}

/// 专辑卡片按行虚拟化；尺寸表固定，可见区间外不创建卡片。
pub(super) fn virtual_album_grid(
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: VirtualAlbumGrid,
    album_count: usize,
) -> AnyElement {
    let columns = spec.columns.max(1);
    let (source, id_prefix, max_width, scroll, id) = (
        spec.source,
        spec.id_prefix,
        spec.max_width,
        spec.scroll,
        spec.id,
    );
    let rows = (album_count + columns - 1) / columns;
    let row_height = px(max_width + 46.0 + 19.0);
    virtual_rows(
        cx,
        smooth,
        VirtualListSpec {
            id,
            scroll,
            row_height,
            columns,
            rows,
            height: virtual_grid_height(window, rows, row_height),
        },
        move |this, visible_range: Range<usize>, window, cx| {
            let albums: &[CatalogAlbum] = match source {
                VirtualAlbumSource::Library => &this.library_albums,
                VirtualAlbumSource::Discover => &this.discover.albums,
            };
            albums
                .chunks(columns)
                .enumerate()
                .filter(|(index, _)| visible_range.contains(index))
                .map(|(_, chunk)| {
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap(px(19.0))
                        .children(chunk.iter().map(|album| {
                            content_album_card(
                                cx,
                                window,
                                &this.images,
                                album,
                                id_prefix,
                                max_width,
                            )
                        }))
                        .into_any_element()
                })
                .collect()
        },
    )
}

pub(super) fn virtual_discover_playlist_grid(
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    columns: usize,
    max_width: f32,
    scroll: VirtualListScrollHandle,
    playlist_count: usize,
) -> AnyElement {
    let columns = columns.max(1);
    let rows = (playlist_count + columns - 1) / columns;
    let row_height = px(max_width + 46.0 + 19.0);
    virtual_rows(
        cx,
        smooth,
        VirtualListSpec {
            id: "discover-playlists-virtual",
            scroll,
            row_height,
            columns,
            rows,
            height: virtual_grid_height(window, rows, row_height),
        },
        move |this, visible_range: Range<usize>, window, cx| {
            this.discover.playlists
                .chunks(columns)
                .enumerate()
                .filter(|(index, _)| visible_range.contains(index))
                .map(|(_, chunk)| {
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap(px(19.0))
                        .children(chunk.iter().map(|playlist| {
                            content_playlist_card(
                                cx,
                                window,
                                &this.images,
                                playlist,
                                "discover-playlists",
                                max_width,
                            )
                        }))
                        .into_any_element()
                })
                .collect()
        },
    )
}

/// 加载占位与目标布局一一对应：曲目行、卡片网格或不规则区块。
#[derive(Clone, Copy)]
pub(super) enum ContentSkeleton {
    Songs { rows: usize, small: bool },
    Grid { cards: usize, columns: usize },
}

/// 空态文案与动作由各页面提供，统一使用同一套留白与排版。
pub(super) struct ContentEmpty<'a> {
    pub glyph: &'a str,
    pub title: &'a str,
    pub detail: &'a str,
    pub action: Option<AnyElement>,
}

fn skeleton_song_row(index: usize, small: bool) -> AnyElement {
    div()
        .id(("content-skeleton-row", index))
        .h(px(song_row_height(small)))
        .w_full()
        .flex()
        .items_center()
        .gap(px(15.0))
        .opacity(0.72)
        .child(
            div()
                .w(px(song_cover_size(small)))
                .h(px(song_cover_size(small)))
                .flex_shrink_0()
                .rounded(px(8.0))
                .bg(m::surface_control()),
        )
        .child(
            div()
                .v_flex()
                .flex_1()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(if small { 140.0 } else { 190.0 }))
                        .h(px(9.0))
                        .rounded_full()
                        .bg(m::surface_soft()),
                )
                .child(
                    div()
                        .w(px(if small { 90.0 } else { 120.0 }))
                        .h(px(8.0))
                        .rounded_full()
                        .bg(m::soft_black()),
                ),
        )
        .when(!small, |row| {
            row.child(
                div()
                    .w(px(180.0))
                    .h(px(9.0))
                    .rounded_full()
                    .bg(m::surface_soft()),
            )
            .child(
                div()
                    .w(px(140.0))
                    .h(px(9.0))
                    .rounded_full()
                    .bg(m::surface_soft()),
            )
        })
        .child(
            div()
                .w(px(44.0))
                .h(px(8.0))
                .rounded_full()
                .bg(m::soft_black()),
        )
        .into_any_element()
}

/// 骨架屏只使用中性灰阶，宽度与真实行/卡片对位，避免加载完成时的跳动。
pub(super) fn content_skeleton(
    cx: &mut Context<AppView>,
    kind: ContentSkeleton,
    label: &str,
) -> AnyElement {
    let mut root = div().w_full().v_flex().gap(px(12.0));
    match kind {
        ContentSkeleton::Songs { rows, small } => {
            root = root.children((0..rows.max(1)).map(|index| skeleton_song_row(index, small)));
        }
        ContentSkeleton::Grid { cards, columns } => {
            let indexes: Vec<usize> = (0..cards.max(1)).collect();
            for chunk in indexes.chunks(columns.max(1)) {
                root = root.child(h_flex().w_full().min_w_0().gap(px(19.0)).children(
                    chunk.iter().map(|index| {
                        div()
                            .id(("content-skeleton-card", *index))
                            .flex_1()
                            .min_w_0()
                            .h(px(178.0))
                            .p(px(12.0))
                            .v_flex()
                            .gap(px(10.0))
                            .rounded(px(14.0))
                            .bg(m::surface_group())
                            .child(
                                div()
                                    .w_full()
                                    .h(px(112.0))
                                    .rounded(px(11.0))
                                    .bg(m::surface_control()),
                            )
                            .child(
                                div()
                                    .w(px(110.0))
                                    .h(px(9.0))
                                    .rounded_full()
                                    .bg(m::surface_soft()),
                            )
                            .child(
                                div()
                                    .w(px(76.0))
                                    .h(px(8.0))
                                    .rounded_full()
                                    .bg(m::soft_black()),
                            )
                    }),
                ));
            }
        }
    }
    if !label.is_empty() {
        root = root.child(div().mt(px(6.0)).child(note_text(cx, label)));
    }
    root.into_any_element()
}

/// 独立空页面：图标、标题、说明与可选动作，避免只剩一行提示文本。
pub(super) fn content_empty_state(
    cx: &mut Context<AppView>,
    glyph: &str,
    title: &str,
    detail: &str,
    action: Option<AnyElement>,
) -> AnyElement {
    let mut root = div()
        .w_full()
        .min_h(px(240.0))
        .p(px(36.0))
        .v_flex()
        .items_center()
        .justify_center()
        .text_center()
        .gap(px(14.0))
        .rounded(px(16.0))
        .bg(m::surface_group())
        .child(symbol_square(56.0, glyph))
        .child(
            div()
                .text_size(m::text_px(15.0))
                .font_weight(FontWeight(650.0))
                .child(title.to_string()),
        )
        .child(
            div()
                .max_w(px(360.0))
                .text_size(m::text_px(11.0))
                .line_height(m::line_px(17.0))
                .text_color(cx.theme().muted_foreground)
                .child(detail.to_string()),
        );
    if let Some(action) = action {
        root = root.child(div().mt(px(6.0)).child(action));
    }
    root.into_any_element()
}

/// 请求失败：与空态区分，明确告知失败原因并提供重试入口。
pub(super) fn content_error_state(
    cx: &mut Context<AppView>,
    message: &str,
    action: Option<AnyElement>,
) -> AnyElement {
    content_empty_state(cx, "!", &t!("common.load_failed"), message, action)
}

/// 各 API 区块共用的状态渲染：骨架 / 失败重试 / 空页面 / 正常内容。
#[allow(clippy::too_many_arguments)]
pub(super) fn content_list_state(
    cx: &mut Context<AppView>,
    state: &HomeLoadState,
    loading: &str,
    empty: ContentEmpty<'_>,
    retry_id: &'static str,
    retry: fn(&mut AppView, &mut Context<AppView>),
    is_empty: bool,
    skeleton: ContentSkeleton,
    content: AnyElement,
) -> AnyElement {
    match state {
        HomeLoadState::Idle | HomeLoadState::Loading => content_skeleton(cx, skeleton, loading),
        HomeLoadState::Failed(error) => {
            let retry_button = link_button(cx, retry_id, &t!("common.retry"))
                .on_click(cx.listener(move |this, _, _, cx| retry(this, cx)))
                .into_any_element();
            content_error_state(cx, error, Some(retry_button))
        }
        HomeLoadState::Ready if is_empty => {
            content_empty_state(cx, empty.glyph, empty.title, empty.detail, empty.action)
        }
        HomeLoadState::Ready => content,
    }
}

/// 统一的区块标题，带可选的右侧计数/链接。
pub(super) fn content_section_heading(title: &str, trailing: Option<AnyElement>) -> AnyElement {
    section_heading(title, trailing).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windowed_range_starts_at_zero_before_list_reaches_viewport() {
        let range = windowed_range(0.0, 600.0, 300.0, 0.0, 60.0, 100);
        assert_eq!(range.start, 0);
        assert_eq!(range.end, 10 + WINDOW_OVERSCAN);
    }

    #[test]
    fn windowed_range_follows_page_scroll_and_clamps_to_rows() {
        // 列表顶部在上一帧位于 -100，本帧再向下滚 120px，视口从 0 开始。
        let range = windowed_range(0.0, 600.0, -100.0, -120.0, 60.0, 100);
        assert_eq!(range.start, 3 - WINDOW_OVERSCAN.min(3));
        assert_eq!(range.end, 3 + 10 + WINDOW_OVERSCAN);

        let tail = windowed_range(0.0, 600.0, -5800.0, 0.0, 60.0, 100);
        assert_eq!(tail.end, 100);
    }

    #[test]
    fn windowed_range_is_empty_for_empty_list_or_degenerate_viewport() {
        assert_eq!(windowed_range(0.0, 600.0, 0.0, 0.0, 60.0, 0), 0..0);
        assert_eq!(windowed_range(0.0, 0.0, 0.0, 0.0, 60.0, 100), 0..0);
        assert_eq!(windowed_range(0.0, 600.0, 0.0, 0.0, 0.0, 100), 0..0);
    }

    #[test]
    fn windowed_range_clamps_both_ends_to_rows() {
        // 列表完全滚出视口上方：start 与 end 都必须夹到 rows。
        let range = windowed_range(0.0, 600.0, -9000.0, 0.0, 60.0, 100);
        assert!(range.start <= range.end);
        assert_eq!(range.end, 100);
        assert!(range.end <= 100);

        // 列表还在视口下方：从 0 开始，不出现反向区间。
        let range = windowed_range(0.0, 600.0, 400.0, 0.0, 60.0, 30);
        assert_eq!(range.start, 0);
        assert!(range.end <= 30);
    }

    #[test]
    fn windowed_range_uses_current_row_height() {
        // 同一滚动位置下，行高变大后可见行数变少，首行也随行高换算。
        let tall = windowed_range(0.0, 600.0, -3000.0, 0.0, 60.0, 100);
        let taller = windowed_range(0.0, 600.0, -3000.0, 0.0, 90.0, 100);
        assert!(taller.end - taller.start < tall.end - tall.start);
        assert_eq!(taller.start, 33 - WINDOW_OVERSCAN);
    }
}
