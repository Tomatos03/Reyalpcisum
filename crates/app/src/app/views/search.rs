//! 搜索页视图。

use gpui::assets::IconName;
use gpui::base::{h_flex, StyledExt as _};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::{ActiveTheme, Icon};
use gpui::rgb;

use gpui::{
    div, img, AnyElement, Context, ElementId, Entity, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, ObjectFit, ParentElement as _, RetainAllImageCache,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};

use reyalpcisum_core::library::model::Song as CoreSong;
use reyalpcisum_core::service::dto::SearchAlbum as CoreSearchAlbum;

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::data::CoverShape;
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::state::{format_duration, NavPage, SearchFilter};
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
        let images = self.images.clone();
        let songs: Vec<SearchSong> = self.songs.iter().map(search_song_view).collect();
        let albums: Vec<SearchAlbum> = self.search_albums.iter().map(search_album_view).collect();
        let song_total = self.song_count as usize;
        let album_total = self.album_count as usize;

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

        if matches!(self.search_status, SearchStatus::Loading) {
            return body.child(search_loading_state(cx, small));
        }

        if songs.is_empty() && albums.is_empty() {
            return body.child(search_empty_state(cx));
        }

        let all_tab = self.search_filter == SearchFilter::All;
        if matches!(self.search_filter, SearchFilter::All | SearchFilter::Songs) {
            let shown: Vec<&SearchSong> = songs.iter().take(self.search_song_cursor).collect();
            let rows: Vec<AnyElement> = shown
                .iter()
                .map(|song| search_song_row(cx, window, &images, song, small).into_any_element())
                .collect();
            let more = (all_tab
                && self.song_has_more
                && (self.search_song_cursor as u64) < self.song_count)
                .then(|| {
                    search_show_more_button(cx, window, "search-more-songs", SearchMoreKind::Songs)
                });
            body = body.child(
                div()
                    .mb(px(28.0))
                    .v_flex()
                    .child(search_result_heading(cx, "Songs", song_total))
                    .child(song_table(rows, small))
                    .child(search_result_footer(
                        cx,
                        self.search_song_cursor,
                        self.song_count,
                        more,
                    )),
            );
        }

        if matches!(self.search_filter, SearchFilter::All | SearchFilter::Albums) {
            let shown: Vec<&SearchAlbum> = albums.iter().take(self.search_album_cursor).collect();
            let more = (all_tab
                && self.album_has_more
                && (self.search_album_cursor as u64) < self.album_count)
                .then(|| {
                    search_show_more_button(
                        cx,
                        window,
                        "search-more-albums",
                        SearchMoreKind::Albums,
                    )
                });
            body = body.child(
                div()
                    .mb(px(28.0))
                    .v_flex()
                    .child(search_result_heading(cx, "Albums", album_total))
                    .child(search_album_grid(
                        cx,
                        window,
                        &images,
                        &shown,
                        layout.album_columns,
                    ))
                    .child(search_result_footer(
                        cx,
                        self.search_album_cursor,
                        self.album_count,
                        more,
                    )),
            );
        }

        body
    }
}

struct SearchSong {
    id: u64,
    title: String,
    artist: String,
    album: String,
    published: String,
    cover_url: Option<String>,
    duration: String,
    mark: String,
    color: Hsla,
}

struct SearchAlbum {
    id: u64,
    title: String,
    artist: String,
    cover_url: Option<String>,
    mark: String,
    color: Hsla,
    shape: CoverShape,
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
        mark: cover_mark(&title, '♪', ""),
        color: cover_color(song.id()),
        title,
        artist: song.artist().to_string(),
        album: if song.album().is_empty() {
            "—".to_string()
        } else {
            song.album().to_string()
        },
        published: format_publish_date(song.publish_time_ms()),
        cover_url: song.cover_url().map(str::to_string),
        duration: format_duration(song.duration()),
    }
}

fn search_album_view(album: &CoreSearchAlbum) -> SearchAlbum {
    let shape = match album.id % 3 {
        0 => CoverShape::Circle,
        1 => CoverShape::Square,
        _ => CoverShape::Lines,
    };
    let title = album.name.clone();
    SearchAlbum {
        id: album.id,
        mark: cover_mark(&title, '♫', "."),
        color: cover_color(album.id),
        shape,
        title,
        artist: album.artist.name.clone(),
        cover_url: album.cover_url.clone(),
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
    images: &Entity<RetainAllImageCache>,
    song: &SearchSong,
    small: bool,
) -> Button {
    let key = format!("search-result-song-{}", song.id);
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
    let cover_color = song.color;
    let cover_mark = song.mark.clone();

    let mut row = h_flex().w_full().items_center().gap(px(15.0)).child(
        h_flex()
            .min_w(px(if small { 0.0 } else { 190.0 }))
            .flex_1()
            .items_center()
            .gap(px(11.0))
            .child(match song.cover_url.as_deref() {
                Some(url) => img(url.to_string())
                    .image_cache(images)
                    .id(("search-song-cover", song.id))
                    .w(px(39.0))
                    .h(px(39.0))
                    .rounded(px(8.0))
                    .object_fit(ObjectFit::Cover)
                    .with_fallback({
                        let mark = cover_mark;
                        move || {
                            div()
                                .w(px(39.0))
                                .h(px(39.0))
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
                    .child(song.mark.to_string())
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
                    .child(song.published.to_string()),
            );
    }
    row = row.child(
        div()
            .w(px(if small { 50.0 } else { 54.0 }))
            .flex_shrink_0()
            .text_right()
            .text_size(m::text_px(10.0))
            .text_color(m::muted())
            .child(song.duration.to_string()),
    );

    let song_id = song.id;
    Button::new(key.clone())
        .custom(variant)
        .accessibility_label(label)
        .w_full()
        .h(px(58.0))
        .px(px(12.0))
        .py(px(5.0))
        .rounded(px(11.0))
        .on_hover(page_hover(&view, &key))
        .on_click(cx.listener(move |this, _, _, cx| {
            if this.songs.iter().any(|song| song.id() == song_id) {
                this.play_song_id(song_id);
                cx.notify();
            }
        }))
        .child(row)
}
fn search_album_card(
    cx: &mut Context<AppView>,
    window: &mut Window,
    images: &Entity<RetainAllImageCache>,
    album: &SearchAlbum,
    foreground: Hsla,
    muted: Hsla,
) -> AnyElement {
    let id = format!("search-result-album-{}", album.id);
    let t = page_hover_t(&id, window, cx, 450);
    let view = cx.entity();
    let fallback_mark = album.mark.clone();
    let fallback_color = album.color;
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
                .child(match album.cover_url.as_deref() {
                    Some(url) => div()
                        .relative()
                        .w_full()
                        .aspect_ratio(1.0)
                        .overflow_hidden()
                        .rounded(px(13.0))
                        .bg(fallback_color)
                        .child(
                            img(url.to_string())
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
                        .child(album.title.to_string()),
                )
                .child(
                    div()
                        .mt(px(4.0))
                        .w_full()
                        .truncate()
                        .text_size(m::text_px(11.0))
                        .text_color(muted)
                        .child(album.artist.to_string()),
                ),
        )
        .into_any_element()
}

fn search_album_grid(
    cx: &mut Context<AppView>,
    window: &mut Window,
    images: &Entity<RetainAllImageCache>,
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
                    .map(|album| search_album_card(cx, window, images, album, foreground, muted)),
            ),
        );
    }
    root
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
        .on_click(cx.listener(move |this, _, _window, cx| {
            let filter = match kind {
                SearchMoreKind::Songs => SearchFilter::Songs,
                SearchMoreKind::Albums => SearchFilter::Albums,
            };
            let _ = this.advance_search_cursor(Some(filter), cx);
        }))
}

fn search_result_footer(
    _cx: &mut Context<AppView>,
    _shown: usize,
    _total: u64,
    more: Option<Button>,
) -> AnyElement {
    match more {
        Some(more) => div()
            .mt(px(18.0))
            .w_full()
            .v_flex()
            .items_center()
            .child(more)
            .into_any_element(),
        None => div().into_any_element(),
    }
}

/// 请求未返回时的过渡占位：用低调的中性色块提示列表即将出现。
fn search_loading_state(_cx: &mut Context<AppView>, small: bool) -> impl IntoElement {
    let rows = (0..4)
        .map(|_| {
            div()
                .h(px(58.0))
                .w_full()
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .w(px(39.0))
                        .h(px(39.0))
                        .flex_shrink_0()
                        .rounded(px(8.0))
                        .bg(m::surface_control()),
                )
                .child(
                    div()
                        .v_flex()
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
        })
        .collect::<Vec<_>>();
    div()
        .mt(px(-8.0))
        .mb(px(28.0))
        .w_full()
        .v_flex()
        .gap(px(6.0))
        .opacity(0.72)
        .children(rows)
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
