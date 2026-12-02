//! 搜索页视图。

use std::ops::Range;
use std::rc::Rc;

use rust_i18n::t;

use gpui::base::{h_flex, StyledExt as _, VirtualListScrollHandle};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;
use gpui::rgb;

use gpui::{
    div, img, AnyElement, Context, Entity, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ObjectFit, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, Window,
};

use reyalpcisum_core::library::model::Song as CoreSong;
use reyalpcisum_core::service::dto::SearchAlbum as CoreSearchAlbum;

use crate::app::image_cache::BoundedImageCache;

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::smooth_scroll::SmoothScroll;
use super::super::state::{format_duration, CollectionRef, NavPage, SearchFilter};
use super::super::{AppView, SearchStatus};

use super::common::*;
use super::content_widgets::{
    content_empty_state, content_error_state, content_skeleton, song_cover_size, song_row_height,
    virtual_grid_height, virtual_rows, ContentSkeleton, VirtualListSpec,
};

impl AppView {
    pub(super) fn render_search_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
        // 视图模型只在搜索结果变化时转换一次；翻页后已加载数量变化也会失效。
        let mut cache = self.search.song_views.borrow_mut();
        let songs = match cache.as_ref() {
            Some((revision, len, data))
                if *revision == self.search.revision && *len == self.search.songs.len() =>
            {
                data.clone()
            }
            _ => {
                let data = Rc::new(
                    self.search.songs
                        .iter()
                        .map(search_song_view)
                        .collect::<Vec<_>>(),
                );
                *cache = Some((self.search.revision, self.search.songs.len(), data.clone()));
                data
            }
        };
        drop(cache);
        let song_total = self.search.song_count as usize;
        let album_total = self.search.album_count as usize;

        let tab = |cx: &mut Context<Self>,
                   window: &mut Window,
                   id: &'static str,
                   label: &str,
                   filter: SearchFilter| {
            pill_button(cx, window, id, label, self.search.filter == filter)
                .px(px(12.0))
                .text_size(m::text_px(11.0))
                .on_click(cx.listener(move |this, _, _window, cx| {
                    if this.search.filter == filter {
                        return;
                    }
                    this.search.filter = filter;
                    // 切换结果区后旧的“已到底”提示不再适用。
                    this.search.song_end_notice = false;
                    this.search.album_end_notice = false;
                    if let Some(view) = this
                        .navigation
                        .view_history
                        .get_mut(this.navigation.history_index)
                    {
                        if view.nav == NavPage::Search {
                            view.filter = filter;
                        }
                    }
                    // 单曲结果由虚拟列表的可见区间推进游标，专辑仍走外层滚动补页。
                    cx.notify();
                }))
        };

        let mut body = div()
            .v_flex()
            .w_full()
            .gap(px(0.0))
            .child(
                heading(
                    cx,
                    layout,
                    Some(&t!("search.title")),
                    &t!("search.results"),
                    None,
                    None,
                )
                .into_any_element(),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap(px(7.0))
                    .mb(px(20.0))
                    .child(tab(
                        cx,
                        window,
                        "search-tab-all",
                        &t!("search.filter_all"),
                        SearchFilter::All,
                    ))
                    .child(tab(
                        cx,
                        window,
                        "search-tab-songs",
                        &t!("nav.songs"),
                        SearchFilter::Songs,
                    ))
                    .child(tab(
                        cx,
                        window,
                        "search-tab-albums",
                        &t!("nav.albums"),
                        SearchFilter::Albums,
                    )),
            );

        if matches!(self.search.status, SearchStatus::Loading) {
            return body.child(content_skeleton(
                cx,
                ContentSkeleton::Songs { rows: 5, small },
                &t!("search.searching"),
            ));
        }

        if let SearchStatus::Failed(error) = &self.search.status {
            let retry = link_button(cx, "search-retry", &t!("common.retry"))
                .on_click(cx.listener(|this, _, _, cx| {
                    let query = this.search.query.clone();
                    this.start_search(query, cx);
                }))
                .into_any_element();
            return body.child(content_error_state(cx, error, Some(retry)));
        }

        if songs.is_empty() && self.search.albums.is_empty() {
            return body.child(content_empty_state(
                cx,
                "⌕",
                &t!("search.no_results"),
                &t!("search.hint"),
                None,
            ));
        }

        if matches!(self.search.filter, SearchFilter::All | SearchFilter::Songs) {
            let limit = self.search.song_cursor;
            let scroll = self.scroll.search_song_scroll.clone();
            let songs_for_rows = songs.clone();
            let rows = virtual_rows(
                cx,
                &self.smooth_scroll,
                VirtualListSpec {
                    id: "search-songs-virtual",
                    scroll,
                    row_height: px(song_row_height(small)),
                    columns: 1,
                    rows: limit,
                    // 这里是参考稿单位的总高，仍需经过 m::sp 换算成实际像素。
                    height: px(song_row_height(small) * limit.max(1) as f32),
                },
                move |this, visible_range: Range<usize>, window, cx| {
                    let limit = this.search.song_cursor.min(songs_for_rows.len());
                    songs_for_rows
                        .iter()
                        .take(limit)
                        .enumerate()
                        .filter(|(index, _)| visible_range.contains(index))
                        .map(|(_, song)| {
                            search_song_row(cx, window, &this.images, song, small)
                                .into_any_element()
                        })
                        .collect()
                },
            );
            let show_song_end = self.search.song_end_notice && !songs.is_empty();
            let song_section = div()
                .mb(px(28.0))
                .v_flex()
                .child(search_result_heading(cx, &t!("nav.songs"), song_total))
                .child(song_head(small))
                .child(rows)
                .when(show_song_end, |el| {
                    el.child(load_more_end_row(&t!("load_more.end")))
                })
                .when(
                    !show_song_end
                        && self.use_button_load()
                        && self.search_can_advance(Some(SearchFilter::Songs)),
                    |el| {
                        el.child(load_more_row(
                            load_more_button(
                                cx,
                                window,
                                "search-songs-load-more",
                                self.search.song_more_loading,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_more_search(SearchFilter::Songs, cx)
                            })),
                        ))
                    },
                );
            body = body.child(song_section);
        }

        if matches!(self.search.filter, SearchFilter::All | SearchFilter::Albums) {
            // 只转换当前游标截断后的专辑；缓存键含 revision/展示数量/已加载数量。
            let album_loaded = self.search.albums.len();
            let album_visible_count = self.search.album_cursor.min(album_loaded);
            let album_views = {
                let mut cache = self.search.album_views.borrow_mut();
                match cached_search_album_views(
                    &*cache,
                    self.search.revision,
                    album_visible_count,
                    album_loaded,
                ) {
                    Some(views) => views,
                    None => {
                        let views = Rc::new(
                            self.search.albums
                                .iter()
                                .take(album_visible_count)
                                .map(search_album_view)
                                .collect::<Vec<_>>(),
                        );
                        *cache = Some((
                            self.search.revision,
                            album_visible_count,
                            album_loaded,
                            views.clone(),
                        ));
                        views
                    }
                }
            };
            let show_album_end = self.search.album_end_notice && !self.search.albums.is_empty();
            let album_section = div()
                .mb(px(28.0))
                .v_flex()
                .child(search_result_heading(cx, &t!("nav.albums"), album_total))
                .child(virtual_search_album_grid(
                    cx,
                    &self.smooth_scroll,
                    window,
                    layout.album_columns,
                    layout.card_width(),
                    album_views,
                    self.scroll.search_album_scroll.clone(),
                ))
                .when(show_album_end, |el| {
                    el.child(load_more_end_row(&t!("load_more.end")))
                })
                .when(
                    !show_album_end
                        && self.use_button_load()
                        && self.search_can_advance(Some(SearchFilter::Albums)),
                    |el| {
                        el.child(load_more_row(
                            load_more_button(
                                cx,
                                window,
                                "search-albums-load-more",
                                self.search.album_more_loading,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_more_search(SearchFilter::Albums, cx)
                            })),
                        ))
                    },
                );
            body = body.child(album_section);
        }

        body
    }
}

pub(crate) struct SearchSong {
    id: u64,
    title: SharedString,
    artist: SharedString,
    album: SharedString,
    published: SharedString,
    thumbnail_url: Option<SharedString>,
    duration: SharedString,
    mark: SharedString,
    color: Hsla,
}

pub(crate) struct SearchAlbum {
    id: u64,
    title: SharedString,
    artist: SharedString,
    thumbnail_url: Option<SharedString>,
    mark: SharedString,
    color: Hsla,
}

/// 用 ID 派生一个稳定的单色封面占位，避免为真实结果编造封面色值。
fn cover_color(id: u64) -> Hsla {
    const COLORS: [u32; 4] = [0x303035, 0x45454B, 0x5A5A61, 0x77777E];
    let index = (id % COLORS.len() as u64) as usize;
    Hsla::from(rgb(COLORS[index]))
}

fn cover_mark(text: &str, fallback: char, suffix: &str) -> String {
    let initial = text
        .chars()
        .find(|c| !c.is_whitespace())
        .unwrap_or(fallback)
        .to_uppercase()
        .next()
        .unwrap_or(fallback);
    format!("{initial}{suffix}")
}

/// 把接口返回的 Unix 毫秒转为 `YYYY-MM-DD`，不引入额外日期依赖。
fn format_publish_date(millis: Option<u64>) -> String {
    let Some(millis) = millis.filter(|value| *value > 0) else {
        return "—".to_string();
    };
    let days = (millis / 86_400_000) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    format!(
        "{:04}-{:02}-{:02}",
        year + i64::from(month <= 2),
        month,
        day
    )
}

fn search_song_view(song: &CoreSong) -> SearchSong {
    let title = song.title().to_string();
    SearchSong {
        id: song.id(),
        mark: cover_mark(&title, '♪', "").into(),
        color: cover_color(song.id()),
        title: title.clone().into(),
        artist: song.artist().into(),
        album: if song.album().is_empty() {
            "—".into()
        } else {
            song.album().into()
        },
        published: format_publish_date(song.publish_time_ms()).into(),
        // 保留空串为 Some("")，与原来的缩略图回退行为一致。
        thumbnail_url: song
            .cover_url()
            .map(crate::app::image_url::row)
            .map(SharedString::from),
        duration: format_duration(song.duration()).into(),
    }
}

type SearchAlbumViews = Rc<Vec<SearchAlbum>>;

fn search_album_view(album: &CoreSearchAlbum) -> SearchAlbum {
    let title = album.name.clone();
    SearchAlbum {
        id: album.id,
        mark: cover_mark(&title, '♫', ".").into(),
        color: cover_color(album.id),
        title: title.into(),
        artist: album.artist.name.clone().into(),
        thumbnail_url: album
            .cover_url
            .clone()
            .map(crate::app::image_url::card)
            .map(SharedString::from),
    }
}

/// 缓存键只由 revision、当前展示数量与已加载数量组成；任一变化都必须重建。
fn cached_search_album_views(
    cache: &Option<(u64, usize, usize, SearchAlbumViews)>,
    revision: u64,
    count: usize,
    loaded: usize,
) -> Option<SearchAlbumViews> {
    match cache {
        Some((cached_revision, cached_count, cached_loaded, views))
            if *cached_revision == revision
                && *cached_count == count
                && *cached_loaded == loaded =>
        {
            Some(views.clone())
        }
        _ => None,
    }
}

fn search_result_heading(cx: &mut Context<AppView>, title: &str, count: usize) -> impl IntoElement {
    h_flex()
        .mb(px(12.0))
        .gap(px(8.0))
        .items_center()
        .child(
            div()
                .text_size(m::text_px(14.0))
                .font_weight(FontWeight(660.0))
                .child(title.to_string()),
        )
        .child(note_text(cx, &count.to_string()))
}

fn search_song_row(
    cx: &mut Context<AppView>,
    window: &mut Window,
    images: &Entity<BoundedImageCache>,
    song: &SearchSong,
    small: bool,
) -> Button {
    let key = format!("search-result-song-{}", song.id);
    let t = page_hover_t(&key, window, cx, 260);
    let _view = cx.entity();
    let bg = m::mix(cx.theme().transparent, m::hover_black(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(cx.theme().foreground)
        .hover(bg)
        .active(m::active_black())
        .shadow(false);
    let label = t!("common.play_title", title = song.title.as_ref()).to_string();
    let cover_color = song.color;
    let cover_mark = song.mark.clone();

    let mut row = h_flex().w_full().items_center().gap(px(15.0)).child(
        h_flex()
            .min_w(px(if small { 0.0 } else { 190.0 }))
            .flex_1()
            .items_center()
            .gap(px(11.0))
            .child(match song.thumbnail_url.clone() {
                Some(url) => img(url)
                    .image_cache(images)
                    .id(("search-song-cover", song.id))
                    .w(px(song_cover_size(small)))
                    .h(px(song_cover_size(small)))
                    .rounded(px(8.0))
                    .object_fit(ObjectFit::Cover)
                    .with_fallback({
                        let mark = cover_mark;
                        move || {
                            div()
                                .w(px(song_cover_size(small)))
                                .h(px(song_cover_size(small)))
                                .rounded(px(8.0))
                                .bg(cover_color)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(m::text_px(11.0))
                                .font_weight(FontWeight(700.0))
                                .text_color(m::cover_white())
                                .child(mark.clone())
                                .into_any_element()
                        }
                    })
                    .into_any_element(),
                None => div()
                    .w(px(song_cover_size(small)))
                    .h(px(song_cover_size(small)))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.0))
                    .bg(song.color)
                    .text_size(m::text_px(11.0))
                    .font_weight(FontWeight(700.0))
                    .text_color(m::cover_white())
                    .child(song.mark.clone())
                    .into_any_element(),
            })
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
                            .child(song.title.clone()),
                    )
                    .child(
                        div()
                            .mt(px(4.0))
                            .w_full()
                            .truncate()
                            .text_size(m::text_px(10.0))
                            .text_color(m::muted())
                            .child(song.artist.clone()),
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
                    .child(song.album.clone()),
            )
            .child(
                div()
                    .w(px(170.0))
                    .min_w(px(110.0))
                    .truncate()
                    .text_size(m::text_px(10.0))
                    .text_color(m::muted())
                    .child(song.published.clone()),
            );
    }
    row = row.child(
        div()
            .w(px(if small { 50.0 } else { 54.0 }))
            .flex_shrink_0()
            .text_right()
            .text_size(m::text_px(10.0))
            .text_color(m::muted())
            .child(song.duration.clone()),
    );

    let song_id = song.id;
    Button::new(key.clone())
        .custom(variant)
        .accessibility_label(label)
        .w_full()
        .h(px(song_row_height(small)))
        .px(px(12.0))
        .py(px(if small { 3.0 } else { 5.0 }))
        .rounded(px(11.0))
        .on_hover(page_hover(&key))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.play_search_song(song_id, cx);
            cx.notify();
        }))
        .child(row)
}
fn search_album_card(
    cx: &mut Context<AppView>,
    window: &mut Window,
    images: &Entity<BoundedImageCache>,
    album: &SearchAlbum,
    foreground: Hsla,
    muted: Hsla,
    max_width: f32,
) -> AnyElement {
    let id = format!("search-result-album-{}", album.id);
    let t = page_hover_t(&id, window, cx, 450);
    let _view = cx.entity();
    let fallback_mark = album.mark.clone();
    let fallback_color = album.color;
    let album_id = album.id;
    let album_name = album.title.clone();
    let album_cover = album.thumbnail_url.clone();
    div()
        .id(id.clone())
        .mt(px(-2.0 * t))
        .opacity(1.0 - 0.1 * t)
        .flex_1()
        .min_w_0()
        .max_w(px(max_width))
        .v_flex()
        .gap(px(0.0))
        .cursor_pointer()
        .active(|style| style.opacity(0.78))
        .on_hover(page_hover(&id))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.go_to_view(
                NavPage::Playlist,
                Some(CollectionRef::album(
                    album_id,
                    album_name.clone().to_string(),
                    album_cover.clone().unwrap_or_default().to_string(),
                )),
                cx,
            );
        }))
        .child(
            div()
                .v_flex()
                .w_full()
                .child(match album.thumbnail_url.clone() {
                    Some(url) => div()
                        .relative()
                        .w_full()
                        .aspect_ratio(1.0)
                        .overflow_hidden()
                        .rounded(px(13.0))
                        .bg(fallback_color)
                        .child(
                            img(url.clone())
                                .image_cache(images)
                                .id(("search-album-cover", album.id))
                                .absolute()
                                .inset_0()
                                .size_full()
                                .object_fit(ObjectFit::Cover)
                                .with_fallback({
                                    let mark = fallback_mark;
                                    move || {
                                        div()
                                            .size_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(m::text_px(32.0))
                                            .font_weight(FontWeight(750.0))
                                            .text_color(m::cover_white())
                                            .child(mark.clone())
                                            .into_any_element()
                                    }
                                }),
                        )
                        .into_any_element(),
                    None => div()
                        .relative()
                        .w_full()
                        .aspect_ratio(1.0)
                        .overflow_hidden()
                        .rounded(px(13.0))
                        .bg(album.color)
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .text_size(m::text_px(32.0))
                                        .font_weight(FontWeight(750.0))
                                        .text_color(m::cover_white())
                                        .child(album.mark.clone()),
                                ),
                        )
                        .into_any_element(),
                })
                .child(
                    div()
                        .mt(px(10.0))
                        .w_full()
                        .truncate()
                        .text_size(m::text_px(12.0))
                        .font_weight(FontWeight(650.0))
                        .text_color(foreground)
                        .child(album.title.clone()),
                )
                .child(
                    div()
                        .mt(px(4.0))
                        .w_full()
                        .truncate()
                        .text_size(m::text_px(11.0))
                        .text_color(muted)
                        .child(album.artist.clone()),
                ),
        )
        .into_any_element()
}

/// 专辑网格只接收已按游标截断的视图模型；渲染时按可见行直接切片，不再全量映射。
fn virtual_search_album_grid(
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    columns: usize,
    max_width: f32,
    views: SearchAlbumViews,
    scroll: VirtualListScrollHandle,
) -> impl IntoElement {
    let columns = columns.max(1);
    let rows = (views.len() + columns - 1) / columns;
    let row_height = px(max_width + 46.0 + 19.0);
    virtual_rows(
        cx,
        smooth,
        VirtualListSpec {
            id: "search-albums-virtual",
            scroll,
            row_height,
            columns,
            rows,
            height: virtual_grid_height(window, rows, row_height),
        },
        move |this, visible_range: Range<usize>, window, cx| {
            let foreground = m::text();
            let muted = m::secondary();
            // 可见行起点必然是 columns 的整数倍，直接按行切片即可。
            let start = (visible_range.start * columns).min(views.len());
            let end = (visible_range.end * columns).min(views.len());
            if start >= end {
                return Vec::new();
            }
            views[start..end]
                .chunks(columns)
                .map(|chunk| {
                    h_flex()
                        .w_full()
                        .gap(px(19.0))
                        .children(chunk.iter().map(|album| {
                            search_album_card(
                                cx,
                                window,
                                &this.images,
                                album,
                                foreground,
                                muted,
                                max_width,
                            )
                        }))
                        .into_any_element()
                })
                .collect()
        },
    )
}

#[cfg(test)]
mod search_album_cache_tests {
    use super::*;

    fn album(id: u64) -> SearchAlbum {
        SearchAlbum {
            id,
            title: format!("专辑 {id}").into(),
            artist: "艺人".into(),
            thumbnail_url: None,
            mark: cover_mark("专辑", '♫', ".").into(),
            color: cover_color(id),
        }
    }

    #[test]
    fn cache_hit_requires_same_revision_count_and_loaded_len() {
        let views: SearchAlbumViews = Rc::new(vec![album(1), album(2)]);
        let cache = Some((7, 2, 5, views));
        assert!(cached_search_album_views(&cache, 7, 2, 5).is_some());
        // 新搜索：revision 变化。
        assert!(cached_search_album_views(&cache, 8, 2, 5).is_none());
        // 游标推进：展示数量变化。
        assert!(cached_search_album_views(&cache, 7, 3, 5).is_none());
        // 防御性失效：已加载数量变化。
        assert!(cached_search_album_views(&cache, 7, 2, 6).is_none());
    }

    #[test]
    fn empty_cache_never_hits() {
        let cache: Option<(u64, usize, usize, SearchAlbumViews)> = None;
        assert!(cached_search_album_views(&cache, 0, 0, 0).is_none());
    }
}
