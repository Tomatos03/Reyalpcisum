//! 搜索页视图。

use gpui::assets::IconName;
use gpui::base::{h_flex, StyledExt as _};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::{ActiveTheme, Icon};

use gpui::{
    div, AnyElement, Context, ElementId, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window,
};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::data::{format_duration, CoverShape, ALBUMS, TRACKS};
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::state::{NavPage, SearchFilter, SEARCH_PAGE_ALBUMS, SEARCH_PAGE_SONGS};
use super::super::{AppView, SearchStatus};

use super::common::*;

impl AppView {
    pub(super) fn render_search_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
        let songs = search_song_pool();
        let albums = search_album_pool();
        let total = songs.len() + albums.len();

        let summary = match &self.search_status {
            SearchStatus::Loading => "Searching your library…".to_string(),
            SearchStatus::Failed(message) => format!("Search failed: {message}"),
            SearchStatus::Idle if !self.search_query.is_empty() => format!(
                "Demo results for “{}” · {} sample matches",
                self.search_query, total
            ),
            SearchStatus::Idle => format!("Popular in your library · {total} sample items"),
        };

        let tab = |cx: &mut Context<Self>,
                   window: &mut Window,
                   id: &'static str,
                   label: &'static str,
                   filter: SearchFilter| {
            pill_button(cx, window, id, label, self.search_filter == filter)
                .px(px(12.0))
                .text_size(m::text_px(11.0))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.search_filter = filter;
                    if let Some(view) = this.view_history.get_mut(this.history_index) {
                        if view.nav == NavPage::Search {
                            view.filter = filter;
                        }
                    }
                    // 单曲/专辑 tab 用滚动加载：内容不够高时继续往后取，
                    // 对齐参考稿的 IntersectionObserver 行为。
                    this.schedule_search_fill(window, cx);
                    cx.notify();
                }))
        };

        let mut body = div()
            .v_flex()
            .w_full()
            .gap(px(0.0))
            .child(heading(cx, layout, Some("Search"), "Results", None, None).into_any_element())
            .child(
                div()
                    .mt(px(-12.0))
                    .mb(px(24.0))
                    .text_size(m::text_px(12.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(summary),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap(px(7.0))
                    .mb(px(20.0))
                    .child(tab(cx, window, "search-tab-all", "All", SearchFilter::All))
                    .child(tab(
                        cx,
                        window,
                        "search-tab-songs",
                        "Songs",
                        SearchFilter::Songs,
                    ))
                    .child(tab(
                        cx,
                        window,
                        "search-tab-albums",
                        "Albums",
                        SearchFilter::Albums,
                    )),
            );

        if songs.is_empty() && albums.is_empty() {
            return body.child(search_empty_state(cx));
        }

        let all_tab = self.search_filter == SearchFilter::All;
        if matches!(self.search_filter, SearchFilter::All | SearchFilter::Songs) {
            let shown: Vec<&SearchSong> = songs.iter().take(self.search_song_cursor).collect();
            let rows: Vec<AnyElement> = shown
                .iter()
                .map(|song| search_song_row(cx, window, song, small).into_any_element())
                .collect();
            let more = all_tab.then(|| {
                search_show_more_button(cx, window, "search-more-songs", SearchMoreKind::Songs)
            });
            body = body.child(
                div()
                    .mb(px(28.0))
                    .v_flex()
                    .child(search_result_heading(cx, "Songs", songs.len()))
                    .child(song_table(rows, small))
                    .child(search_result_footer(cx, shown.len(), songs.len(), more)),
            );
        }

        if matches!(self.search_filter, SearchFilter::All | SearchFilter::Albums) {
            let shown: Vec<&SearchAlbum> = albums.iter().take(self.search_album_cursor).collect();
            let more = all_tab.then(|| {
                search_show_more_button(cx, window, "search-more-albums", SearchMoreKind::Albums)
            });
            body = body.child(
                div()
                    .mb(px(28.0))
                    .v_flex()
                    .child(search_result_heading(cx, "Albums", albums.len()))
                    .child(search_album_grid(cx, window, &shown, layout.album_columns))
                    .child(search_result_footer(cx, shown.len(), albums.len(), more)),
            );
        }

        body
    }
}

struct SearchSong {
    title: String,
    artist: &'static str,
    album: &'static str,
    date: String,
    duration: u64,
    mark: &'static str,
    color: Hsla,
}

struct SearchAlbum {
    title: String,
    artist: &'static str,
    year: &'static str,
    mark: &'static str,
    color: Hsla,
    shape: CoverShape,
}

fn search_song_pool() -> Vec<SearchSong> {
    const VERSIONS: [&str; 8] = [
        "",
        " (Live)",
        " (Remastered)",
        " (Instrumental)",
        " (Acoustic)",
        " (Demo)",
        " (Extended)",
        " (Radio Edit)",
    ];

    VERSIONS
        .iter()
        .enumerate()
        .flat_map(|(round, version)| {
            TRACKS.iter().map(move |track| SearchSong {
                title: format!("{}{}", track.title, version),
                artist: track.artist,
                album: track.album,
                date: if round == 0 {
                    track.date.to_string()
                } else {
                    "Earlier".to_string()
                },
                duration: track.duration,
                mark: track.mark,
                color: track.color,
            })
        })
        .collect()
}

fn search_album_pool() -> Vec<SearchAlbum> {
    const VERSIONS: [&str; 5] = [
        "",
        " Deluxe",
        " (Remastered)",
        " Anniversary Edition",
        " (Instrumental)",
    ];

    VERSIONS
        .iter()
        .flat_map(|version| {
            ALBUMS.iter().map(move |album| SearchAlbum {
                title: format!("{}{}", album.title, version),
                artist: album.artist,
                year: album.year,
                mark: album.mark,
                color: album.color,
                shape: album.shape,
            })
        })
        .collect()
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
    song: &SearchSong,
    small: bool,
) -> Button {
    let key = format!("search-result-song-{}-{}", song.title, song.artist);
    let t = page_hover_t(&key, window, cx, 260);
    let view = cx.entity();
    let bg = m::mix(cx.theme().transparent, m::hover_black(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(cx.theme().foreground)
        .hover(bg)
        .active(m::active_black())
        .shadow(false);
    let label = format!("Play {}", song.title);

    let mut row = h_flex().w_full().items_center().gap(px(15.0)).child(
        h_flex()
            .min_w(px(if small { 0.0 } else { 190.0 }))
            .flex_1()
            .items_center()
            .gap(px(11.0))
            .child(
                div()
                    .w(px(39.0))
                    .h(px(39.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.0))
                    .bg(song.color)
                    .text_size(m::text_px(11.0))
                    .font_weight(FontWeight(700.0))
                    .text_color(m::cover_white())
                    .child(song.mark.to_string()),
            )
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
                            .child(song.title.to_string()),
                    )
                    .child(
                        div()
                            .mt(px(4.0))
                            .w_full()
                            .truncate()
                            .text_size(m::text_px(10.0))
                            .text_color(m::muted())
                            .child(song.artist.to_string()),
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
                    .child(song.album.to_string()),
            )
            .child(
                div()
                    .w(px(170.0))
                    .min_w(px(110.0))
                    .truncate()
                    .text_size(m::text_px(10.0))
                    .text_color(m::muted())
                    .child(song.date.to_string()),
            );
    }
    row = row.child(
        div()
            .w(px(if small { 50.0 } else { 54.0 }))
            .flex_shrink_0()
            .text_right()
            .text_size(m::text_px(10.0))
            .text_color(m::muted())
            .child(format_duration(song.duration)),
    );

    Button::new(key.clone())
        .custom(variant)
        .accessibility_label(label)
        .w_full()
        .h(px(58.0))
        .px(px(12.0))
        .py(px(5.0))
        .rounded(px(11.0))
        .on_hover(page_hover(&view, &key))
        .child(row)
}
fn search_album_card(
    cx: &mut Context<AppView>,
    window: &mut Window,
    album: &SearchAlbum,
    foreground: Hsla,
    muted: Hsla,
) -> AnyElement {
    let id = format!("search-result-album-{}-{}", album.title, album.artist);
    let t = page_hover_t(&id, window, cx, 450);
    let view = cx.entity();
    div()
        .id(id.clone())
        .mt(px(-2.0 * t))
        .opacity(1.0 - 0.1 * t)
        .flex_1()
        .min_w_0()
        .v_flex()
        .gap(px(0.0))
        .cursor_pointer()
        .active(|style| style.opacity(0.78))
        .on_hover(page_hover(&view, &id))
        .child(
            div()
                .v_flex()
                .w_full()
                .child(
                    div()
                        .relative()
                        .w_full()
                        .aspect_ratio(1.0)
                        .overflow_hidden()
                        .rounded(px(13.0))
                        .bg(album.color)
                        .child(album_rings(album.shape))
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
                                        .child(album.mark.to_string()),
                                ),
                        ),
                )
                .child(
                    div()
                        .mt(px(10.0))
                        .w_full()
                        .truncate()
                        .text_size(m::text_px(12.0))
                        .font_weight(FontWeight(650.0))
                        .text_color(foreground)
                        .child(album.title.to_string()),
                )
                .child(
                    div()
                        .mt(px(4.0))
                        .w_full()
                        .truncate()
                        .text_size(m::text_px(11.0))
                        .text_color(muted)
                        .child(format!("{} · {}", album.artist, album.year)),
                ),
        )
        .into_any_element()
}

fn search_album_grid(
    cx: &mut Context<AppView>,
    window: &mut Window,
    albums: &[&SearchAlbum],
    columns: usize,
) -> impl IntoElement {
    let foreground = m::text();
    let muted = m::secondary();
    let mut root = div().v_flex().w_full().gap(px(19.0));
    for chunk in albums.chunks(columns.max(1)) {
        root = root.child(
            h_flex().w_full().gap(px(19.0)).children(
                chunk
                    .iter()
                    .map(|album| search_album_card(cx, window, album, foreground, muted)),
            ),
        );
    }
    root
}

pub(crate) fn search_song_count() -> usize {
    search_song_pool().len()
}

pub(crate) fn search_album_count() -> usize {
    search_album_pool().len()
}

#[derive(Clone, Copy)]
enum SearchMoreKind {
    Songs,
    Albums,
}

fn search_show_more_button(
    cx: &mut Context<AppView>,
    window: &mut Window,
    id: impl Into<ElementId>,
    kind: SearchMoreKind,
) -> Button {
    let id: ElementId = id.into();
    let key = id.to_string();
    let t = page_hover_t(&key, window, cx, 300);
    let view = cx.entity();
    let bg = m::mix(m::blue_soft(), m::blue_soft_hover(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(m::blue())
        .hover(bg)
        .active(m::blue_soft_active())
        .shadow(false);
    Button::new(id)
        .custom(variant)
        .label("Show more".to_string())
        .child(Icon::new(IconName::ChevronDown).w(px(13.0)).h(px(13.0)))
        .h(px(33.0))
        .px(px(15.0))
        .rounded(px(10.0))
        .text_size(m::text_px(11.0))
        .font_weight(FontWeight(600.0))
        .on_hover(page_hover(&view, &key))
        .on_click(cx.listener(move |this, _, _, cx| {
            match kind {
                SearchMoreKind::Songs => {
                    let total = search_song_pool().len();
                    this.search_song_cursor =
                        (this.search_song_cursor + SEARCH_PAGE_SONGS).min(total);
                }
                SearchMoreKind::Albums => {
                    let total = search_album_pool().len();
                    this.search_album_cursor =
                        (this.search_album_cursor + SEARCH_PAGE_ALBUMS).min(total);
                }
            }
            cx.notify();
        }))
}

fn search_result_footer(
    cx: &mut Context<AppView>,
    shown: usize,
    total: usize,
    more: Option<Button>,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    if shown >= total {
        return div()
            .mt(px(18.0))
            .w_full()
            .text_center()
            .text_size(m::text_px(10.0))
            .text_color(muted)
            .child(format!("All {total} results shown"))
            .into_any_element();
    }

    let mut footer = div()
        .mt(px(18.0))
        .w_full()
        .v_flex()
        .items_center()
        .gap(px(9.0))
        .child(
            div()
                .text_size(m::text_px(10.0))
                .text_color(muted)
                .child(format!("Showing {shown} of {total}")),
        );
    footer = if let Some(more) = more {
        footer.child(more)
    } else {
        footer.child(
            div()
                .text_size(m::text_px(10.0))
                .text_color(muted)
                .child("Scroll for more".to_string()),
        )
    };
    footer.into_any_element()
}

fn search_empty_state(cx: &mut Context<AppView>) -> impl IntoElement {
    div()
        .w_full()
        .min_h(px(260.0))
        .p(px(30.0))
        .v_flex()
        .items_center()
        .justify_center()
        .gap(px(13.0))
        .text_center()
        .child(symbol_square(54.0, "⌕"))
        .child(
            div()
                .text_size(m::text_px(14.0))
                .font_weight(FontWeight(650.0))
                .child("No results yet".to_string()),
        )
        .child(
            div()
                .text_size(m::text_px(11.0))
                .text_color(cx.theme().muted_foreground)
                .child("Type a title or artist, then press Enter to search.".to_string()),
        )
}
