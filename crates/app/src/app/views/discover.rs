//! Discover 页：问候、真实曲风场景、Hero 推荐、为你精选、新碟与按曲风探索。
//!
//! 数据来自 `docs/API.md` 中真实存在的 catalog 接口：
//! - Hero：登录态 `recommend_songs`，游客态 `personalized_newsong`
//! - 场景：`style_list` / `style_song` / `style_playlist`
//! - 为你精选：`personalized` 首屏，换一批走 `top_playlist_highquality`
//! - 新碟：`album_newest` 首屏，查看全部走 `album_new`
//!
//! 所有可见数量、时长、歌名、曲风都来自接口响应；没有字段支撑的「更新于」不展示。

use rust_i18n::t;

use gpui::base::{h_flex, Disableable as _, StyledExt as _};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, AnyElement, BoxShadow, Context, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window,
};
use reyalpcisum_core::library::model::Song;

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::presentation::{cover_color, cover_mark};
use super::super::state::{format_duration, DiscoverTab};
use super::super::{AppView, HomeLoadState};

use crate::app::component::*;

/// Discover 网格末尾到下一区块标题之间的留白（参考稿单位）。
const DISCOVER_GRID_SECTION_GAP: f32 = 14.0;

fn discover_section_head(title: &str, trailing: Option<AnyElement>) -> AnyElement {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .mb(px(18.0))
        .child(
            div()
                .text_size(m::text_px(17.0))
                .font_weight(FontWeight(660.0))
                .child(title.to_string()),
        )
        .when_some(trailing, |el, trailing| el.child(trailing))
        .into_any_element()
}

fn discover_notice(cx: &mut Context<AppView>, text: &str) -> AnyElement {
    div()
        .mb(px(12.0))
        .text_size(m::text_px(10.0))
        .text_color(cx.theme().muted_foreground)
        .child(text.to_string())
        .into_any_element()
}

fn style_chip(
    cx: &mut Context<AppView>,
    window: &mut Window,
    id: String,
    label: &str,
    active: bool,
) -> Button {
    let key = id.clone();
    let t = page_hover_t(&key, window, cx, 250);
    let _view = cx.entity();
    let base = if active {
        m::surface_raised()
    } else {
        m::soft_black()
    };
    let bg = m::mix(base, m::surface_hover(), t);
    let foreground = if active {
        m::button_neutral_foreground_hover()
    } else {
        m::button_muted_foreground()
    };
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(foreground)
        .hover(bg)
        .active(m::active_black())
        .shadow(false);
    Button::new(id)
        .custom(variant)
        .accessibility_label(label.to_string())
        .label(label.to_string())
        .h(px(29.0))
        .px(px(13.0))
        .rounded_full()
        .text_size(m::text_px(10.0))
        .font_weight(if active {
            FontWeight(650.0)
        } else {
            FontWeight(500.0)
        })
        .on_hover(page_hover(&key))
}

fn style_tile(
    cx: &mut Context<AppView>,
    window: &mut Window,
    tag_id: u64,
    name: &str,
    active: bool,
) -> Button {
    let id = format!("discover-style-{tag_id}");
    let key = id.clone();
    let t = page_hover_t(&key, window, cx, 300);
    let _view = cx.entity();
    let base = if active {
        m::blue_soft()
    } else {
        m::soft_black()
    };
    let bg = m::mix(base, m::hover_black(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(m::button_neutral_foreground_hover())
        .hover(bg)
        .active(m::active_black())
        .shadow(false);
    let color = cover_color(tag_id);
    let mark = cover_mark(name, '♪');

    Button::new(id)
        .custom(variant)
        .accessibility_label(t!("discover.browse_category", category = name))
        .flex_1()
        .min_w_0()
        .h(px(64.0))
        .p(px(11.0))
        .rounded(m::radius_md())
        .on_hover(page_hover(&key))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .w(px(42.0))
                        .h(px(42.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(m::radius_sm())
                        .bg(color)
                        .text_size(m::text_px(15.0))
                        .font_weight(FontWeight(700.0))
                        .text_color(m::cover_white())
                        .child(mark),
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
                                .child(name.to_string()),
                        )
                        .child(
                            div()
                                .mt(px(4.0))
                                .w_full()
                                .truncate()
                                .text_size(m::text_px(10.0))
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("discover.browse_genre").to_string()),
                        ),
                ),
        )
}

fn hero_track_row(
    cx: &mut Context<AppView>,
    window: &mut Window,
    index: usize,
    song: &Song,
) -> Button {
    let song_id = song.id();
    let id = format!("discover-hero-track-{song_id}");
    let key = id.clone();
    let t = page_hover_t(&key, window, cx, 240);
    let hovered = crate::app::motion::hovered_page(&key);
    let bg = m::mix(m::alpha(0xFFFFFF00), m::alpha(0xFFFFFF12), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(m::button_cover_foreground())
        .hover(bg)
        .active(m::alpha(0xFFFFFF20))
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
    let duration = format_duration(song.duration());
    let marker = if hovered {
        "▶".to_string()
    } else {
        (index + 1).to_string()
    };

    Button::new(id)
        .custom(variant)
        .accessibility_label(t!("common.play_title", title = &title))
        .w_full()
        .h(px(34.0))
        .px(px(6.0))
        .rounded(m::radius_sm())
        .on_hover(page_hover(&key))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(9.0))
                .child(
                    div()
                        .w(px(18.0))
                        .flex_shrink_0()
                        .text_size(m::text_px(9.0))
                        .text_color(m::alpha(0xFFFFFF66))
                        .child(marker),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(m::text_px(11.0))
                        .font_weight(FontWeight(500.0))
                        .text_color(m::cover_white())
                        .child(title.clone()),
                )
                .child(
                    div()
                        .max_w(px(110.0))
                        .flex_shrink_0()
                        .truncate()
                        .text_size(m::text_px(10.0))
                        .text_color(m::alpha(0xFFFFFF80))
                        .child(artist),
                )
                .child(
                    div()
                        .w(px(34.0))
                        .flex_shrink_0()
                        .text_right()
                        .text_size(m::text_px(9.0))
                        .text_color(m::alpha(0xFFFFFF5C))
                        .child(duration),
                ),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.play_discover_song(song_id, cx);
            cx.notify();
        }))
}

impl AppView {
    fn discover_hero_content(
        &self,
        tab: DiscoverTab,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let small = layout.small;
        let songs = &self.discover.hero_songs;
        let count = songs.len();
        let total_secs: u64 = songs.iter().map(|song| song.duration().as_secs()).sum();
        let minutes = if total_secs == 0 {
            0
        } else {
            (total_secs + 59) / 60
        };
        let (tag, title, desc) = match &tab {
            DiscoverTab::Daily => {
                let tag = if self.auth.auth_state.is_signed_in() {
                    t!("discover.hero_tag_daily", count = count).to_string()
                } else {
                    t!("discover.hero_tag_guest", count = count).to_string()
                };
                (
                    tag,
                    t!("discover.hero_title").to_string(),
                    t!("discover.hero_desc").to_string(),
                )
            }
            DiscoverTab::Style { name, .. } => (
                t!("discover.hero_tag_style", name = name, count = count).to_string(),
                name.clone(),
                t!("discover.hero_desc_style").to_string(),
            ),
        };
        let meta = t!("discover.hero_meta", count = count, minutes = minutes).to_string();

        let play_button =
            primary_button(cx, window, "discover-hero-play", &t!("discover.play_all"))
                .rounded_full()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.play_all_discover(cx);
                    cx.notify();
                }));

        let copy = div()
            .flex_1()
            .min_w_0()
            .v_flex()
            .justify_center()
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .self_start()
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(m::blue_soft())
                    .px(px(10.0))
                    .h(px(24.0))
                    .text_size(m::text_px(10.0))
                    .font_weight(FontWeight(600.0))
                    .text_color(m::blue())
                    .child(tag),
            )
            .child(
                div()
                    .mt(px(18.0))
                    .max_w(px(520.0))
                    .text_size(m::text_px(if small { 30.0 } else { 38.0 }))
                    .line_height(m::line_px(if small { 30.0 } else { 38.0 }))
                    .font_weight(FontWeight(680.0))
                    .child(title),
            )
            .child(
                div()
                    .mt(px(15.0))
                    .max_w(px(360.0))
                    .text_size(m::text_px(12.0))
                    .line_height(m::line_px(19.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(desc),
            )
            .child(
                div()
                    .mt(px(24.0))
                    .h_flex()
                    .items_center()
                    .gap(px(9.0))
                    .child(play_button),
            )
            .child(
                div()
                    .mt(px(18.0))
                    .text_size(m::text_px(10.0))
                    .text_color(m::muted())
                    .child(meta),
            );

        let rows = songs
            .iter()
            .enumerate()
            .map(|(index, song)| hero_track_row(cx, window, index, song).into_any_element())
            .collect::<Vec<_>>();
        let track_list = div()
            .id("discover-hero-tracks")
            .v_flex()
            .w_full()
            .flex_1()
            .min_h(px(0.0))
            .max_h(px(if small { 220.0 } else { 300.0 }))
            .overflow_y_scroll()
            .children(rows);

        let art = div()
            .min_h(px(300.0))
            .p(px(20.0))
            .rounded(m::radius_xl())
            .bg(m::immersive_background())
            .v_flex()
            .when(!small, |el| el.w(px(330.0)).flex_shrink_0())
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .justify_between()
                    .gap(px(16.0))
                    .child(
                        div()
                            .text_size(m::text_px(9.0))
                            .text_color(m::alpha(0xFFFFFF8C))
                            .child(t!("discover.hero_label").to_string()),
                    )
                    .child(
                        div()
                            .text_size(m::text_px(46.0))
                            .line_height(m::line_px(46.0))
                            .font_weight(FontWeight(600.0))
                            .text_color(m::cover_white())
                            .child(count.to_string()),
                    ),
            )
            .child(track_list);

        let root = if small {
            div().w_full().v_flex().gap(px(20.0))
        } else {
            div().w_full().h_flex().items_stretch().gap(px(32.0))
        };
        root.child(copy).child(art).into_any_element()
    }

    fn discover_hero_section(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let small = layout.small;
        let state = self.discover.hero_state.clone();
        let inner: AnyElement = match state {
            HomeLoadState::Idle | HomeLoadState::Loading => content_skeleton(
                cx,
                ContentSkeleton::Songs { rows: 5, small },
                &t!("common.loading_recommendations"),
            ),
            HomeLoadState::Failed(message) => {
                let retry = link_button(cx, "discover-hero-retry", &t!("common.retry"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.load_discover(cx);
                        cx.notify();
                    }))
                    .into_any_element();
                content_error_state(cx, &message, Some(retry))
            }
            HomeLoadState::Ready if self.discover.hero_songs.is_empty() => content_empty_state(
                cx,
                "♫",
                &t!("discover.no_hero"),
                &t!("discover.no_hero_hint"),
                None,
            ),
            HomeLoadState::Ready => {
                self.discover_hero_content(self.discover.tab.clone(), layout, window, cx)
            }
        };

        div()
            .w_full()
            .mb(px(48.0))
            .p(px(if small { 20.0 } else { 28.0 }))
            .rounded(m::radius_2xl())
            .bg(m::surface_raised())
            .shadow(vec![
                BoxShadow::new(px(0.0), px(4.0), m::alpha(0x00000012)).blur_radius(px(14.0))
            ])
            .child(inner)
            .into_any_element()
    }

    fn discover_playlist_section(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.discover.playlists_state.clone();
        let ready = matches!(state, HomeLoadState::Ready);
        let trailing: AnyElement = if self.discover.playlists_loading {
            note_text(cx, &t!("load_more.loading")).into_any_element()
        } else if ready && !self.discover.playlists_has_more {
            note_text(cx, &t!("load_more.end_hint")).into_any_element()
        } else {
            let refresh = link_button(cx, "discover-playlists-refresh", &t!("discover.refresh"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.refresh_discover_playlists(cx);
                    cx.notify();
                }));
            if ready {
                refresh.into_any_element()
            } else {
                refresh.disabled(true).into_any_element()
            }
        };

        // 网格只展示两行，按当前列数封顶；加载/换一批后也不会多出第三行。
        let visible_playlists = self
            .discover
            .playlists
            .len()
            .min(layout.playlist_columns.max(1) * 2);
        let grid = virtual_discover_playlist_grid(
            self,
            cx,
            &self.smooth_scroll,
            window,
            layout.playlist_columns,
            layout.card_width(),
            self.scroll.discover_playlist_scroll.clone(),
            visible_playlists,
        );
        let mut body = div().v_flex().w_full();
        if let Some(notice) = &self.discover.playlists_notice {
            body = body.child(discover_notice(cx, notice));
        }
        body = body.child(div().mb(px(DISCOVER_GRID_SECTION_GAP)).v_flex().child(grid));

        let content = content_list_state(
            cx,
            &state,
            &t!("common.loading_recommendations"),
            ContentEmpty {
                glyph: "◇",
                title: &t!("discover.no_playlists"),
                detail: &t!("discover.no_playlists_hint"),
                action: None,
            },
            "discover-playlists-retry",
            AppView::load_discover,
            self.discover.playlists.is_empty(),
            ContentSkeleton::Grid {
                cards: 6,
                columns: layout.playlist_columns,
            },
            body.into_any_element(),
        );

        div()
            .w_full()
            .mb(px(12.0))
            .v_flex()
            .child(discover_section_head(
                &t!("discover.playlists_title"),
                Some(trailing),
            ))
            .child(content)
            .into_any_element()
    }

    fn discover_album_section(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.discover.albums_state.clone();
        let ready = matches!(state, HomeLoadState::Ready);
        let trailing: AnyElement = if self.discover.albums_loading {
            note_text(cx, &t!("load_more.loading")).into_any_element()
        } else if ready && !self.discover.albums_has_more {
            note_text(cx, &t!("load_more.end_hint")).into_any_element()
        } else {
            link_button(cx, "discover-albums-more", &t!("common.see_all"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.load_more_discover_albums(cx);
                    cx.notify();
                }))
                .into_any_element()
        };

        // 新碟初始只展示两行；「查看全部」加载后展示完整列表。
        let album_count = self.discover.albums.len();
        let visible_albums = if self.discover.albums_expanded {
            album_count
        } else {
            album_count.min(layout.album_columns.max(1) * 2)
        };
        let grid = virtual_album_grid(
            self,
            cx,
            &self.smooth_scroll,
            window,
            VirtualAlbumGrid {
                id: "discover-albums-virtual",
                id_prefix: "discover-albums",
                source: VirtualAlbumSource::Discover,
                columns: layout.album_columns,
                max_width: layout.card_width(),
                scroll: self.scroll.discover_album_scroll.clone(),
            },
            visible_albums,
        );
        let mut body = div().v_flex().w_full();
        if let Some(notice) = &self.discover.albums_notice {
            body = body.child(discover_notice(cx, notice));
        }
        body = body.child(div().mb(px(DISCOVER_GRID_SECTION_GAP)).v_flex().child(grid));

        let content = content_list_state(
            cx,
            &state,
            &t!("common.loading_releases"),
            ContentEmpty {
                glyph: "◉",
                title: &t!("discover.no_releases"),
                detail: &t!("discover.no_releases_hint"),
                action: None,
            },
            "discover-albums-retry",
            AppView::load_discover,
            self.discover.albums.is_empty(),
            ContentSkeleton::Grid {
                cards: 6,
                columns: layout.album_columns,
            },
            body.into_any_element(),
        );

        div()
            .w_full()
            .mb(px(12.0))
            .v_flex()
            .child(discover_section_head(
                &t!("discover.albums_title"),
                Some(trailing),
            ))
            .child(content)
            .into_any_element()
    }

    fn discover_genre_section(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let columns = layout.quick_columns.max(1);
        let limit = (columns * 2).max(2);
        let tags = self
            .discover
            .style_tags
            .iter()
            .take(limit)
            .cloned()
            .collect::<Vec<_>>();
        let rows: Vec<AnyElement> = tags
            .chunks(columns)
            .map(|chunk| {
                h_flex()
                    .w_full()
                    .gap(px(12.0))
                    .children(chunk.iter().map(|(tag_id, name)| {
                        let tag_id = *tag_id;
                        let name = name.clone();
                        let active = matches!(
                            &self.discover.tab,
                            DiscoverTab::Style { tag_id: id, .. } if *id == tag_id
                        );
                        style_tile(cx, window, tag_id, &name, active)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_discover_tab(
                                    DiscoverTab::Style {
                                        tag_id,
                                        name: name.clone(),
                                    },
                                    cx,
                                );
                                cx.notify();
                            }))
                            .into_any_element()
                    }))
                    .into_any_element()
            })
            .collect();

        let content = content_list_state(
            cx,
            &self.discover.tags_state,
            &t!("common.loading_categories"),
            ContentEmpty {
                glyph: "⋯",
                title: &t!("discover.no_categories"),
                detail: &t!("discover.no_categories_hint"),
                action: None,
            },
            "discover-tags-retry",
            AppView::load_discover,
            self.discover.style_tags.is_empty(),
            ContentSkeleton::Grid {
                cards: limit,
                columns,
            },
            div()
                .mb(px(37.0))
                .v_flex()
                .gap(px(12.0))
                .children(rows)
                .into_any_element(),
        );

        div()
            .w_full()
            .v_flex()
            .child(discover_section_head(&t!("discover.explore_mood"), None))
            .child(content)
            .into_any_element()
    }

    pub(super) fn render_discover_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
        let greeting = if self.auth.auth_state.is_signed_in() {
            self.home
                .user
                .as_ref()
                .map(|user| user.nickname.trim())
                .filter(|nickname| !nickname.is_empty())
                .map(|nickname| t!("discover.greeting", name = nickname).to_string())
                .unwrap_or_else(|| t!("discover.greeting_guest").to_string())
        } else {
            t!("discover.greeting_guest").to_string()
        };

        let head = div()
            .v_flex()
            .min_w_0()
            .mb(px(24.0))
            .child(
                div()
                    .mb(px(8.0))
                    .text_size(m::text_px(10.0))
                    .font_weight(FontWeight(600.0))
                    .text_color(m::blue())
                    .child(t!("discover.eyebrow").to_string()),
            )
            .child(
                div()
                    .text_size(m::text_px(if small { 30.0 } else { 38.0 }))
                    .line_height(m::line_px(if small { 30.0 } else { 38.0 }))
                    .font_weight(FontWeight(680.0))
                    .child(t!("nav.discover").to_string()),
            )
            .child(
                div()
                    .mt(px(10.0))
                    .max_w(px(520.0))
                    .text_size(m::text_px(12.0))
                    .line_height(m::line_px(18.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(greeting),
            );

        let daily_active = matches!(self.discover.tab, DiscoverTab::Daily);
        let mut chips = h_flex()
            .w_full()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .mb(px(26.0))
            .child(
                style_chip(
                    cx,
                    window,
                    "discover-chip-all".to_string(),
                    &t!("discover.all"),
                    daily_active,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.select_discover_tab(DiscoverTab::Daily, cx);
                    cx.notify();
                })),
            );
        for (tag_id, name) in &self.discover.style_tags {
            let tag_id = *tag_id;
            let name = name.clone();
            let active = matches!(
                &self.discover.tab,
                DiscoverTab::Style { tag_id: id, .. } if *id == tag_id
            );
            chips = chips.child(
                style_chip(cx, window, format!("discover-chip-{tag_id}"), &name, active).on_click(
                    cx.listener(move |this, _, _, cx| {
                        this.select_discover_tab(
                            DiscoverTab::Style {
                                tag_id,
                                name: name.clone(),
                            },
                            cx,
                        );
                        cx.notify();
                    }),
                ),
            );
        }

        div()
            .v_flex()
            .w_full()
            .child(head)
            .child(chips)
            .child(self.discover_hero_section(layout, window, cx))
            .child(self.discover_playlist_section(layout, window, cx))
            .child(self.discover_album_section(layout, window, cx))
            .child(self.discover_genre_section(layout, window, cx))
    }
}
