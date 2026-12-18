//! Discover 页：问候、真实曲风场景、Hero 推荐、为你精选与新碟。
//!
//! - Hero：登录态 `recommend_songs`，游客态 `personalized_newsong`
//! - 场景：`style_list` / `style_song` / `style_playlist`
//! - 为你精选：`personalized` 首屏，换一批走 `top_playlist_highquality`
//! - 新碟：`album_newest` 首屏，查看全部走 `album_new`
//!
//! 所有可见数量、时长、歌名、曲风都来自接口响应；没有字段支撑的「更新于」不展示。

use std::collections::HashSet;
use std::future::Future;
use std::time::Duration;

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::{h_flex, Disableable as _, StyledExt as _};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, img, Anchor, AnyElement, BoxShadow, Context, FontWeight, InteractiveElement as _,
    IntoElement, ObjectFit, ParentElement as _, Styled as _, StyledImage as _, Window,
};
use reyalpcisum_core::library::model::Song;
use reyalpcisum_core::service::catalog::{CatalogPage, CatalogPlaylist, PageRequest};
use reyalpcisum_core::service::music::ServiceError;

use super::super::metrics as m;
use super::super::state::{CollectionKind, DiscoverTab};
use super::super::AppShell;
use crate::load::offload_request;
use crate::runtime;
use crate::state::HomeLoadState;

use crate::component::*;
use gpui::px;

/// 曲风接口返回中文名，展示时按当前语言本地化；未知值回退原文。
fn localized_style_name(raw: &str) -> String {
    let key = format!("discover.styles.{raw}");
    let locale = rust_i18n::locale();
    let locale: &str = &locale;
    crate::_rust_i18n_try_translate(locale, key.as_str())
        .map(|text| text.into_owned())
        .unwrap_or_else(|| raw.to_string())
}

/// Discover 网格末尾到下一区块标题之间的留白（逻辑像素）。
const DISCOVER_GRID_SECTION_GAP: f32 = 14.0;

/// Hero 横幅高度上限：内容宽度的 23%，压矮横幅让下方「为你精选」露出首行网格。
const DISCOVER_HERO_HEIGHT_RATIO: f32 = 0.23;
/// Hero 横幅下限：宽度很窄时仍要放得下左侧文案。
const DISCOVER_HERO_MIN_HEIGHT: f32 = 220.0;
/// 曲风筛选菜单的最大高度（逻辑像素）：只露出少量选项，避免长列表铺满整屏。
const DISCOVER_GENRE_MENU_MAX_HEIGHT: f32 = 180.0;
/// 榜单速览最多展示的卡片数。
const DISCOVER_CHART_LIMIT: usize = 3;
/// 宽窗口下榜单最多三列，窄/中窗口沿用歌单网格的列数。
const DISCOVER_CHART_MAX_COLUMNS: usize = 3;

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

fn discover_notice(cx: &mut Context<AppShell>, text: &str) -> AnyElement {
    div()
        .mb(px(12.0))
        .text_size(m::text_px(10.0))
        .text_color(cx.theme().muted_foreground)
        .child(text.to_string())
        .into_any_element()
}

/// 无封面时的整卡背景：深色实心层，保证遮罩上的白字始终可读。
fn hero_backdrop_placeholder() -> AnyElement {
    div()
        .w_full()
        .h_full()
        .rounded(m::radius_2xl())
        .bg(m::immersive_background())
        .into_any_element()
}

fn hero_play_button(cx: &mut Context<AppShell>, window: &mut Window, playing: bool) -> Button {
    let key = "discover-hero-play";
    let t = page_hover_t(key, window, cx, 300);
    let bg = m::mix(
        m::button_accent_background(),
        m::button_accent_background_hover(),
        t,
    );
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(m::button_foreground())
        .hover(bg)
        .active(m::button_accent_background_active())
        .shadow(false);
    let label = if playing {
        t!("player.pause").to_string()
    } else {
        t!("discover.play_all").to_string()
    };
    let icon = if playing {
        IconName::Pause
    } else {
        IconName::Play
    };
    Button::new(key)
        .custom(variant)
        .accessibility_label(label)
        .icon(Icon::new(icon).w(px(20.0)).h(px(20.0)))
        .w(px(54.0))
        .h(px(54.0))
        .rounded_full()
        .on_hover(page_hover(key))
}

impl AppShell {
    fn discover_genre_filter(&self, cx: &mut Context<Self>) -> AnyElement {
        let key = "discover-genre-filter";
        // 静态实色胶囊：分得出卡片边界，压在封面上也保证文字对比。
        // 选项控件不跟随指针变色：悬停保持同一底色。
        let variant = ButtonCustomVariant::new(cx)
            .color(m::button_neutral())
            .foreground(m::button_neutral_foreground_hover())
            .hover(m::button_neutral())
            .active(m::button_neutral_active())
            .shadow(false);
        let label = match &self.discover.tab {
            DiscoverTab::Daily => t!("discover.all").to_string(),
            DiscoverTab::Style { name, .. } => localized_style_name(name),
        };

        let view = cx.entity();
        let tags = self.discover.style_tags.clone();
        let tab = self.discover.tab.clone();
        let daily_active = matches!(tab, DiscoverTab::Daily);

        Button::new(key)
            .custom(variant)
            .accessibility_label(t!("discover.genre_filter").to_string())
            .label(label)
            .h(px(29.0))
            .px(px(13.0))
            .rounded_full()
            .text_size(m::text_px(10.0))
            .font_weight(FontWeight(600.0))
            .dropdown_caret(true)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let mut menu = menu
                    .scrollable(true)
                    .max_h(px(DISCOVER_GENRE_MENU_MAX_HEIGHT))
                    .item(
                        PopupMenuItem::new(t!("discover.all").to_string())
                            .checked(daily_active)
                            .on_click({
                                let view = view.clone();
                                move |_, _, cx| {
                                    view.update(cx, |this, cx| {
                                        this.select_discover_tab(DiscoverTab::Daily, cx);
                                        cx.notify();
                                    });
                                }
                            }),
                    );
                for (tag_id, name) in tags.clone() {
                    let active = matches!(
                        &tab,
                        DiscoverTab::Style { tag_id: id, .. } if *id == tag_id
                    );
                    let next = DiscoverTab::Style {
                        tag_id,
                        name: name.clone(),
                    };
                    menu = menu.item(
                        PopupMenuItem::new(localized_style_name(&name))
                            .checked(active)
                            .on_click({
                                let view = view.clone();
                                move |_, _, cx| {
                                    let next = next.clone();
                                    view.update(cx, move |this, cx| {
                                        this.select_discover_tab(next, cx);
                                        cx.notify();
                                    });
                                }
                            }),
                    );
                }
                menu
            })
            .into_any_element()
    }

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
                    t!("discover.hero_tag_daily").to_string()
                } else {
                    t!("discover.hero_tag_guest").to_string()
                };
                (
                    tag,
                    t!("discover.hero_title").to_string(),
                    t!("discover.hero_desc").to_string(),
                )
            }
            DiscoverTab::Style { name, .. } => (
                t!("discover.hero_tag_style", name = localized_style_name(name)).to_string(),
                name.clone(),
                t!("discover.hero_desc_style").to_string(),
            ),
        };
        let meta = t!("discover.hero_meta", count = count, minutes = minutes).to_string();

        let mut copy = div()
            .flex_1()
            .min_w_0()
            .v_flex()
            .justify_center()
            .when(!small, |el| el.pr(px(28.0)))
            .child(
                div()
                    .h_flex()
                    .items_center()
                    .self_start()
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(m::button_accent_background())
                    .px(px(10.0))
                    .h(px(24.0))
                    .text_size(m::text_px(10.0))
                    .font_weight(FontWeight(600.0))
                    .text_color(m::button_foreground())
                    .child(tag),
            )
            .child(
                div()
                    .mt(px(18.0))
                    .max_w(px(520.0))
                    .text_size(m::text_px(if small { 30.0 } else { 38.0 }))
                    .line_height(m::line_px(if small { 30.0 } else { 38.0 }))
                    .font_weight(FontWeight(680.0))
                    .text_color(m::cover_white())
                    .child(title),
            )
            .child(
                div()
                    .mt(px(15.0))
                    .max_w(px(360.0))
                    .text_size(m::text_px(12.0))
                    .line_height(m::line_px(19.0))
                    .text_color(m::alpha(0xFFFFFFB3))
                    .child(desc),
            )
            .child(
                div()
                    .mt(px(18.0))
                    .text_size(m::text_px(10.0))
                    .text_color(m::alpha(0xFFFFFF99))
                    .child(meta),
            );

        if small {
            let hero_playing = self.is_discover_hero_playing(cx);
            copy = copy.child(div().mt(px(20.0)).w_full().h_flex().justify_end().child(
                hero_play_button(cx, window, hero_playing).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.toggle_discover_hero_playback(cx);
                        cx.notify();
                    },
                )),
            ));
        }

        let root = if small {
            div().w_full().v_flex()
        } else {
            div().w_full().h_full().v_flex()
        };
        root.child(copy).into_any_element()
    }

    fn discover_hero_section(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let small = layout.small;
        let state = self.discover.hero_state.clone();
        let show_play =
            matches!(&state, HomeLoadState::Ready) && !self.discover.hero_songs.is_empty();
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

        let hero_height = (layout.content_width_capped(m::PAGE_MAX_WIDTH)
            * DISCOVER_HERO_HEIGHT_RATIO)
            .max(DISCOVER_HERO_MIN_HEIGHT);
        let genre_filter = self.discover_genre_filter(cx);

        let mut card = div()
            .relative()
            .w_full()
            .mb(px(24.0))
            .rounded(m::radius_2xl())
            .bg(m::surface_raised())
            .shadow(vec![
                BoxShadow::new(px(0.0), px(4.0), m::alpha(0x00000012)).blur_radius(px(14.0))
            ])
            .overflow_hidden();

        if !small {
            card = card.h(px(hero_height));
        }

        // 封面铺满整张卡片，再压一层实色遮罩，保证白字在任何封面颜色上都清晰。
        if show_play {
            let cover = self
                .discover
                .hero_songs
                .first()
                .and_then(Song::cover_url)
                .filter(|url| !url.is_empty());
            let backdrop = match cover {
                Some(url) => img(crate::image_url::backdrop(url))
                    .image_cache(&self.images)
                    .id("discover-hero-backdrop")
                    .absolute()
                    .inset_0()
                    .w_full()
                    .h_full()
                    .object_fit(ObjectFit::Cover)
                    .rounded(m::radius_2xl())
                    .with_fallback(hero_backdrop_placeholder)
                    .into_any_element(),
                None => div()
                    .absolute()
                    .inset_0()
                    .rounded(m::radius_2xl())
                    .child(hero_backdrop_placeholder())
                    .into_any_element(),
            };
            card = card.child(backdrop).child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(m::radius_2xl())
                    .bg(m::alpha(0x00000099)),
            );
        }

        if small {
            card = card.child(
                div()
                    .relative()
                    .w_full()
                    .v_flex()
                    .gap(px(16.0))
                    .p(px(20.0))
                    .child(div().w_full().h_flex().justify_end().child(genre_filter))
                    .child(inner),
            );
        } else {
            card = card
                .child(div().relative().w_full().h_full().p(px(20.0)).child(inner))
                .child(
                    div()
                        .absolute()
                        .top(px(20.0))
                        .right(px(20.0))
                        .child(genre_filter),
                );
            if show_play {
                let hero_playing = self.is_discover_hero_playing(cx);
                card = card.child(div().absolute().bottom(px(20.0)).right(px(20.0)).child(
                    hero_play_button(cx, window, hero_playing).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.toggle_discover_hero_playback(cx);
                            cx.notify();
                        },
                    )),
                ));
            }
        }

        card.into_any_element()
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
        let playlist_grid = layout.cover_grid(m::PAGE_MAX_WIDTH);
        let visible_playlists = self
            .discover
            .playlists
            .len()
            .min(playlist_grid.columns.max(1) * 2);
        let grid = virtual_discover_playlist_grid(
            self,
            cx,
            &self.smooth_scroll,
            window,
            playlist_grid.columns,
            playlist_grid.card_width,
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
            AppShell::load_discover,
            self.discover.playlists.is_empty(),
            ContentSkeleton::Grid {
                cards: 6,
                columns: playlist_grid.columns,
                card_width: playlist_grid.card_width,
                text_layout: CoverTextLayout::playlist(),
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
        let album_grid = layout.cover_grid(m::PAGE_MAX_WIDTH);
        let album_count = self.discover.albums.len();
        let visible_albums = if self.discover.albums_expanded {
            album_count
        } else {
            album_count.min(album_grid.columns.max(1) * 2)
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
                columns: album_grid.columns,
                max_width: album_grid.card_width,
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
            AppShell::load_discover,
            self.discover.albums.is_empty(),
            ContentSkeleton::Grid {
                cards: 6,
                columns: album_grid.columns,
                card_width: album_grid.card_width,
                text_layout: CoverTextLayout::album(),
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

    fn discover_charts_section(
        &self,
        layout: &m::Layout,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.discover.charts_state.clone();
        let grid_metrics = layout.cover_grid(m::PAGE_MAX_WIDTH);
        // 窄窗口单列，避免榜名被压得过窄；宽窗口最多三列，正好放下三张速览卡。
        let columns = if layout.small {
            1
        } else {
            grid_metrics.columns.clamp(1, DISCOVER_CHART_MAX_COLUMNS)
        };
        let card_width = grid_metrics.card_width;

        let visible = self.discover.charts.len().min(DISCOVER_CHART_LIMIT);
        let charts = &self.discover.charts[..visible];
        let mut grid = div().v_flex().w_full().gap(px(COVER_GRID_COMPACT_GAP));
        for chunk in charts.chunks(columns) {
            grid = grid.child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_start()
                    .gap(px(COVER_GRID_COMPACT_GAP))
                    .children(chunk.iter().map(|chart| {
                        let playing =
                            self.is_collection_playing(CollectionKind::Playlist, chart.id, cx);
                        content_playlist_card(
                            cx,
                            &self.images,
                            chart,
                            "discover-charts",
                            card_width,
                            playing,
                        )
                    })),
            );
        }

        let content = content_list_state(
            cx,
            &state,
            &t!("common.loading_recommendations"),
            ContentEmpty {
                glyph: "▤",
                title: &t!("discover.no_charts"),
                detail: &t!("discover.no_charts_hint"),
                action: None,
            },
            "discover-charts-retry",
            AppShell::load_discover,
            self.discover.charts.is_empty(),
            ContentSkeleton::Grid {
                cards: DISCOVER_CHART_LIMIT,
                columns,
                card_width,
                text_layout: CoverTextLayout::playlist(),
            },
            grid.into_any_element(),
        );

        div()
            .w_full()
            .mb(px(12.0))
            .v_flex()
            .child(discover_section_head(&t!("discover.charts_title"), None))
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
            .mb(px(16.0))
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
                    .mt(px(4.0))
                    .max_w(px(520.0))
                    .text_size(m::text_px(12.0))
                    .line_height(m::line_px(18.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(greeting),
            );

        div()
            .v_flex()
            .w_full()
            .child(head)
            .child(self.discover_hero_section(layout, window, cx))
            .child(self.discover_playlist_section(layout, window, cx))
            .child(self.discover_album_section(layout, window, cx))
            .child(self.discover_charts_section(layout, window, cx))
    }
}

/// Discover 的每次网络请求都单独套 15 秒超时，避免某个接口卡住骨架屏。
pub(super) async fn discover_request<T>(
    future: impl Future<Output = Result<T, ServiceError>>,
) -> Result<T, ServiceError> {
    tokio::time::timeout(Duration::from_secs(15), future)
        .await
        .unwrap_or_else(|_| Err(ServiceError::Request(t!("common.timeout").to_string())))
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

/// Discover Hero 一次展示的曲目数。
const DISCOVER_HERO_LIMIT: u32 = 20;
/// Discover「为你精选」与「换一批」每页的歌单数。
const DISCOVER_PLAYLIST_LIMIT: u32 = 9;
/// Discover「查看全部」每页的新碟数。
const DISCOVER_ALBUM_PAGE: u32 = 12;

impl AppShell {
    /// Discover 完整刷新：曲风标签、Hero、为你精选与新碟互不阻塞。
    pub(crate) fn load_discover(&mut self, cx: &mut Context<Self>) {
        self.discover.revision = self.discover.revision.wrapping_add(1);
        self.discover.aux_revision = self.discover.aux_revision.wrapping_add(1);
        let revision = self.discover.revision;
        let aux_revision = self.discover.aux_revision;
        let signed_in = self.auth.auth_state.is_signed_in();
        let tab = self.discover.tab.clone();

        self.discover.clear_hero_songs();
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
                        this.discover.set_hero_songs(page.items);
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
    /// 切换 Discover 场景：只重载 Hero 与「为你精选」，新碟与曲风标签保持不动。
    pub(crate) fn select_discover_tab(&mut self, tab: DiscoverTab, cx: &mut Context<Self>) {
        if self.discover.tab == tab {
            return;
        }
        self.discover.tab = tab.clone();
        self.discover.revision = self.discover.revision.wrapping_add(1);
        let revision = self.discover.revision;
        let signed_in = self.auth.auth_state.is_signed_in();

        self.discover.clear_hero_songs();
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
                    this.discover.set_hero_songs(page.items);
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
                            this.discover.set_hero_songs(page.items);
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
}
