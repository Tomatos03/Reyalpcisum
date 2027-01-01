//! Discover 页：问候、真实曲风场景、Hero 推荐与为你精选。
//!
//! - Hero：登录态 `recommend_songs`，游客态 `personalized_newsong`
//! - 场景：`style_list` / `style_song` / `style_playlist`
//! - 为你精选：`personalized` 首屏，换一批走 `top_playlist_highquality`
//!
//! 所有可见数量、时长、歌名、曲风都来自接口响应；没有字段支撑的「更新于」不展示。

use std::future::Future;
use std::rc::Rc;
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
use super::super::state::DiscoverTab;
use super::super::AppShell;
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

/// Hero 横幅高度比例：内容宽度的 23%，压矮横幅让下方「为你精选」露出首行网格。
const DISCOVER_HERO_HEIGHT_RATIO: f32 = 0.23;
/// 桌面 Hero 文案的固定尺寸与间距（逻辑像素）：渲染与紧凑判定共用同一组 token。
const DISCOVER_HERO_PADDING: f32 = 20.0;
const DISCOVER_HERO_TITLE_LINE: f32 = 38.0;
const DISCOVER_HERO_DESC_GAP: f32 = 15.0;
const DISCOVER_HERO_DESC_LINE: f32 = 19.0;
const DISCOVER_HERO_META_GAP: f32 = 18.0;
const DISCOVER_HERO_META_LINE: f32 = 10.0;
/// 曲风筛选菜单的最大高度（逻辑像素）：只露出少量选项，避免长列表铺满整屏。
const DISCOVER_GENRE_MENU_MAX_HEIGHT: f32 = 180.0;

/// 桌面 Hero 文案（上下 padding + 标题 + 描述 + 元信息）所需的最小高度。
fn discover_hero_desktop_min_height() -> f32 {
    DISCOVER_HERO_PADDING * 2.0
        + m::line_px(DISCOVER_HERO_TITLE_LINE).as_f32()
        + DISCOVER_HERO_DESC_GAP
        + m::line_px(DISCOVER_HERO_DESC_LINE).as_f32()
        + DISCOVER_HERO_META_GAP
        + m::line_px(DISCOVER_HERO_META_LINE).as_f32()
}

/// 非紧凑布局的 Hero 高度：严格按内容宽度线性缩放，不设固定下限。
fn discover_hero_height(content_width: f32) -> f32 {
    content_width.max(0.0) * DISCOVER_HERO_HEIGHT_RATIO
}

/// 比例高度不足以容纳桌面文案时，提前切换到紧凑堆叠布局。
fn discover_hero_compact(content_width: f32) -> bool {
    discover_hero_height(content_width) < discover_hero_desktop_min_height()
}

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
        .on_hover(page_hover(key, window))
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
                for &(tag_id, ref name) in tags.iter() {
                    let active = matches!(
                        &tab,
                        DiscoverTab::Style { tag_id: id, .. } if *id == tag_id
                    );
                    let item_tags = tags.clone();
                    menu = menu.item(
                        PopupMenuItem::new(localized_style_name(name))
                            .checked(active)
                            .on_click({
                                let view = view.clone();
                                move |_, _, cx| {
                                    let name = item_tags
                                        .iter()
                                        .find(|(id, _)| *id == tag_id)
                                        .map(|(_, name)| name.clone())
                                        .unwrap_or_default();
                                    let next = DiscoverTab::Style { tag_id, name };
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
        let hero_compact = discover_hero_compact(layout.content_width_capped(m::PAGE_MAX_WIDTH));
        let songs = &self.discover.hero_songs;
        let count = songs.len();
        let total_secs: u64 = songs.iter().map(|song| song.duration().as_secs()).sum();
        let minutes = if total_secs == 0 {
            0
        } else {
            (total_secs + 59) / 60
        };
        let (title, desc) = match &tab {
            DiscoverTab::Daily => (
                t!("discover.hero_title").to_string(),
                t!("discover.hero_desc").to_string(),
            ),
            DiscoverTab::Style { name, .. } => (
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
            .when(!hero_compact, |el| el.pr(px(28.0)))
            .child(
                div()
                    .max_w(px(520.0))
                    .text_size(m::text_px(if hero_compact {
                        30.0
                    } else {
                        DISCOVER_HERO_TITLE_LINE
                    }))
                    .line_height(m::line_px(if hero_compact {
                        30.0
                    } else {
                        DISCOVER_HERO_TITLE_LINE
                    }))
                    .font_weight(FontWeight(680.0))
                    .text_color(m::cover_white())
                    .child(title),
            )
            .child(
                div()
                    .mt(px(DISCOVER_HERO_DESC_GAP))
                    .max_w(px(360.0))
                    .text_size(m::text_px(12.0))
                    .line_height(m::line_px(DISCOVER_HERO_DESC_LINE))
                    .text_color(m::alpha(0xFFFFFFB3))
                    .child(desc),
            )
            .child(
                div()
                    .mt(px(DISCOVER_HERO_META_GAP))
                    .text_size(m::text_px(10.0))
                    .line_height(m::line_px(DISCOVER_HERO_META_LINE))
                    .text_color(m::alpha(0xFFFFFF99))
                    .child(meta),
            );

        if hero_compact {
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

        let root = if hero_compact {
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
        let content_width = layout.content_width_capped(m::PAGE_MAX_WIDTH);
        let hero_compact = discover_hero_compact(content_width);
        let hero_height = discover_hero_height(content_width);
        let state = self.discover.hero_state.clone();
        let show_play =
            matches!(&state, HomeLoadState::Ready) && !self.discover.hero_songs.is_empty();
        let inner: AnyElement = match state {
            HomeLoadState::Idle | HomeLoadState::Loading => content_skeleton(
                cx,
                ContentSkeleton::Songs {
                    rows: 5,
                    small: hero_compact,
                },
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

        if !hero_compact {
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

        if hero_compact {
            card = card.child(
                div()
                    .relative()
                    .w_full()
                    .v_flex()
                    .gap(px(16.0))
                    .p(px(DISCOVER_HERO_PADDING))
                    .child(div().w_full().h_flex().justify_end().child(genre_filter))
                    .child(inner),
            );
        } else {
            card = card
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h_full()
                        .p(px(DISCOVER_HERO_PADDING))
                        .child(inner),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(DISCOVER_HERO_PADDING))
                        .right(px(DISCOVER_HERO_PADDING))
                        .child(genre_filter),
                );
            if show_play {
                let hero_playing = self.is_discover_hero_playing(cx);
                card = card.child(
                    div()
                        .absolute()
                        .bottom(px(DISCOVER_HERO_PADDING))
                        .right(px(DISCOVER_HERO_PADDING))
                        .child(
                            hero_play_button(cx, window, hero_playing).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.toggle_discover_hero_playback(cx);
                                    cx.notify();
                                },
                            )),
                        ),
                );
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
        // 列数与卡片宽度沿用专辑页三阶段规则，单行不足列数时按 170–220 线性收缩。
        let grid_metrics = layout.album_grid(m::PAGE_MAX_WIDTH);
        let (playlist_columns, card_width) = m::album_single_row_metrics(
            grid_metrics,
            self.discover.playlists.len(),
            COVER_GRID_COMPACT_GAP,
        );
        let visible_playlists = self
            .discover
            .playlists
            .len()
            .min(playlist_columns.max(1) * 2);
        let grid = virtual_discover_playlist_grid(
            self,
            cx,
            &self.smooth_scroll,
            window,
            playlist_columns,
            card_width,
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
                columns: playlist_columns,
                card_width,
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

    pub(super) fn render_discover_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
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
            );

        div()
            .v_flex()
            .w_full()
            .child(head)
            .child(self.discover_hero_section(layout, window, cx))
            .child(self.discover_playlist_section(layout, window, cx))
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

impl AppShell {
    /// Discover 完整刷新：曲风标签、Hero 与为你精选互不阻塞。
    pub(crate) fn load_discover(&mut self, cx: &mut Context<Self>) {
        self.discover.revision = self.discover.revision.wrapping_add(1);
        self.discover.aux_revision = self.discover.aux_revision.wrapping_add(1);
        let revision = self.discover.revision;
        let aux_revision = self.discover.aux_revision;
        let signed_in = self.auth.auth_state.is_signed_in();
        let tab = self.discover.tab.clone();

        self.discover.clear_hero_songs();
        self.discover.playlists.clear();
        self.discover.style_tags = Rc::new(Vec::new());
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
        self.tasks.discover_task = cx.spawn(async move |_, cx| {
            let (tags, hero, playlists) = match runtime::offload(async move {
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
                futures::join!(discover_request(service.style_tags()), hero, playlists,)
            })
            .await
            {
                Some(results) => results,
                None => {
                    // worker 被取消 / panic：三个区块都按失败处理，避免半截状态。
                    let error = || ServiceError::Request("后台请求异常终止".to_string());
                    (Err(error()), Err(error()), Err(error()))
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
                    || aux_current && matches!(&tags, Err(ServiceError::AuthRequired(_)));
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
                    apply_discover_section(tags, signed_in, |tags| {
                        this.discover.style_tags = Rc::new(tags);
                    });
                }
                cx.notify();
            });
        });
    }
    /// 切换 Discover 场景：只重载 Hero 与「为你精选」，曲风标签保持不动。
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
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desktop_min_height_from_tokens() -> f32 {
        20.0 * 2.0
            + m::line_px(38.0).as_f32()
            + 15.0
            + m::line_px(19.0).as_f32()
            + 18.0
            + m::line_px(10.0).as_f32()
    }

    fn discover_playlist_metrics(viewport_width: f32, playlist_count: usize) -> (usize, f32) {
        let layout = m::Layout::from_size(viewport_width, 900.0, false);
        let grid = layout.album_grid(m::PAGE_MAX_WIDTH);
        m::album_single_row_metrics(grid, playlist_count, COVER_GRID_COMPACT_GAP)
    }

    #[test]
    fn discover_playlist_grid_uses_album_three_stage_rule() {
        // 1480：内容宽 1155，5 列卡片 215.8。
        let (cols, card) = discover_playlist_metrics(1480.0, 9);
        assert_eq!(cols, 5);
        assert!((card - 215.8).abs() < 0.01);

        // 1920：6 列 250；2560：PAGE_MAX_WIDTH 内 8 列，不超出页面上限。
        let (cols, card) = discover_playlist_metrics(1920.0, 9);
        assert_eq!(cols, 6);
        assert!((card - 250.0).abs() < 0.01);
        let (cols, card) = discover_playlist_metrics(2560.0, 9);
        assert_eq!(cols, 8);
        assert!(m::grid_width(cols, card, COVER_GRID_COMPACT_GAP) <= m::PAGE_MAX_WIDTH + 0.01);
    }

    #[test]
    fn discover_playlist_grid_shrinks_card_before_dropping_columns() {
        // 5 列阶段：窗口 1500→1450→1400，卡片随内容宽度线性减 10。
        let w1500 = discover_playlist_metrics(1500.0, 9);
        let w1450 = discover_playlist_metrics(1450.0, 9);
        let w1400 = discover_playlist_metrics(1400.0, 9);
        assert_eq!((w1500.0, w1450.0, w1400.0), (5, 5, 5));
        assert!((w1500.1 - 219.8).abs() < 0.01);
        assert!((w1450.1 - 209.8).abs() < 0.01);
        assert!((w1400.1 - 199.8).abs() < 0.01);
        assert!(((w1500.1 - w1450.1) - 10.0).abs() < 0.01);
        assert!(((w1450.1 - w1400.1) - 10.0).abs() < 0.01);

        // 926/925 边界：5 列 170 → 4 列 217。
        let five_bottom = m::album_grid_metrics(926.0);
        assert_eq!(five_bottom.columns, 5);
        assert!((five_bottom.card_width - 170.0).abs() < 0.01);
        let (cols, card) = m::album_single_row_metrics(five_bottom, 9, COVER_GRID_COMPACT_GAP);
        assert_eq!(cols, 5);
        assert!((card - 170.0).abs() < 0.01);

        let four_start = m::album_grid_metrics(925.0);
        assert_eq!(four_start.columns, 4);
        assert!((four_start.card_width - 217.0).abs() < 0.01);
        let (cols, card) = m::album_single_row_metrics(four_start, 9, COVER_GRID_COMPACT_GAP);
        assert_eq!(cols, 4);
        assert!((card - 217.0).abs() < 0.01);
    }

    #[test]
    fn discover_playlist_single_row_shrinks_linearly_and_never_overflows() {
        // 3 张歌单不足自然列数：卡片按 170–220 随内容宽度线性缩放。
        let three = |content: f32| {
            let grid = m::album_grid_metrics(content);
            m::album_single_row_metrics(grid, 3, COVER_GRID_COMPACT_GAP)
        };
        let (c0, w0) = three(737.0);
        let (c1, w1) = three(837.0);
        let (c2, w2) = three(937.0);
        assert_eq!((c0, c1, c2), (3, 3, 3));
        assert!((w0 - 170.0).abs() < 0.01);
        assert!((w1 - 195.0).abs() < 0.01);
        assert!((w2 - 220.0).abs() < 0.01);
        assert!(((w1 - w0) - 25.0).abs() < 0.01);
        assert!(((w2 - w1) - 25.0).abs() < 0.01);

        // 各内容宽度下，单行不足列数时列数等于歌单数、卡片落在 [170, 220] 且不溢出。
        for content in [100.0_f32, 200.0, 359.0, 683.0, 760.0, 1200.0, 2080.0] {
            let grid = m::album_grid_metrics(content);
            for item_count in 1..=grid.columns.saturating_sub(1) {
                let (columns, card) =
                    m::album_single_row_metrics(grid, item_count, COVER_GRID_COMPACT_GAP);
                assert_eq!(columns, item_count);
                assert!(
                    (170.0..=220.0 + 0.01).contains(&card),
                    "card out of range at content {content}, items {item_count}: {card}"
                );
                let total = m::grid_width(columns, card, COVER_GRID_COMPACT_GAP);
                assert!(
                    total <= content + 0.01,
                    "single row overflow at content {content}, items {item_count}: {total}"
                );
            }
        }

        // 歌单数达到自然列数时直接沿用常规三阶段网格结果。
        let grid = m::album_grid_metrics(1200.0);
        assert_eq!(
            m::album_single_row_metrics(grid, grid.columns, COVER_GRID_COMPACT_GAP),
            (grid.columns, grid.card_width)
        );
    }

    #[test]
    fn discover_hero_height_scales_linearly_without_floor() {
        assert!((discover_hero_height(2080.0) - 478.4).abs() < 0.01);
        assert!((discover_hero_height(1600.0) - 368.0).abs() < 0.01);
        // 以前会被 220px 下限顶住的宽度，现在严格按 0.23 线性缩放。
        assert!((discover_hero_height(900.0) - 207.0).abs() < 0.01);
        assert!(discover_hero_height(900.0) < 220.0);

        let mut previous = discover_hero_height(900.0);
        for step in 1..=200 {
            let current = discover_hero_height(900.0 + step as f32);
            assert!(((current - previous) - DISCOVER_HERO_HEIGHT_RATIO).abs() < 1e-4);
            previous = current;
        }
    }

    #[test]
    fn discover_hero_switches_to_compact_before_copy_is_clipped() {
        let min_height = discover_hero_desktop_min_height();
        assert!((min_height - desktop_min_height_from_tokens()).abs() < 0.01);
        let threshold = min_height / DISCOVER_HERO_HEIGHT_RATIO;

        // 阈值以上保持桌面布局，比例高度足以容纳桌面文案。
        assert!(!discover_hero_compact(threshold + 0.01));
        assert!(discover_hero_height(threshold + 0.01) >= min_height);
        // 阈值以下立即切紧凑，避免比例高度不足时裁剪文案。
        assert!(discover_hero_compact(threshold - 0.01));
        assert!(discover_hero_height(threshold - 0.01) < min_height);

        // 窄内容宽度落入紧凑模式，宽内容保持桌面布局。
        assert!(discover_hero_compact(683.0));
        assert!(discover_hero_compact(740.0));
        assert!(!discover_hero_compact(1200.0));
        assert!(!discover_hero_compact(m::PAGE_MAX_WIDTH));
    }

    #[test]
    fn discover_hero_boundary_is_continuous_within_linear_slope() {
        let min_height = discover_hero_desktop_min_height();
        let threshold = min_height / DISCOVER_HERO_HEIGHT_RATIO;

        // 阈值两侧仍按 0.23 线性变化，不出现超过斜率的跳变。
        let below = discover_hero_height(threshold - 0.5);
        let above = discover_hero_height(threshold + 0.5);
        assert!(((above - below) - DISCOVER_HERO_HEIGHT_RATIO).abs() < 1e-3);
        assert!(min_height - below <= DISCOVER_HERO_HEIGHT_RATIO + 0.01);

        // 阈值下方 1px 处已切紧凑；其线性高度与文案最小高度之差不超过一个线性步进。
        assert!(discover_hero_compact(threshold - 1.0));
        let one_px_below = discover_hero_height(threshold - 1.0);
        assert!(min_height - one_px_below > 0.0);
        assert!(min_height - one_px_below <= DISCOVER_HERO_HEIGHT_RATIO + 1e-3);

        // 阈值以上的桌面区间每 0.5px 严格递增 0.115，不出现向下跳变。
        let mut previous = discover_hero_height(threshold + 0.01);
        for step in 1..=100 {
            let width = threshold + 0.01 + step as f32 * 0.5;
            assert!(!discover_hero_compact(width));
            let current = discover_hero_height(width);
            assert!(current > previous);
            assert!(((current - previous) - 0.5 * DISCOVER_HERO_HEIGHT_RATIO).abs() < 1e-3);
            previous = current;
        }
    }

    #[test]
    fn discover_hero_compact_tracks_content_width_not_layout_small() {
        // 890 窗口内容宽 759：layout.small 仍为 false，但比例高度不足，Hero 提前切紧凑。
        let medium = m::Layout::from_size(890.0, 900.0, false);
        assert!(!medium.small);
        assert!(discover_hero_compact(
            medium.content_width_capped(m::PAGE_MAX_WIDTH)
        ));

        // 1480 窗口内容宽 1155：高度 265.65，保持桌面布局。
        let wide = m::Layout::from_size(1480.0, 900.0, false);
        let wide_content = wide.content_width_capped(m::PAGE_MAX_WIDTH);
        assert!(!discover_hero_compact(wide_content));
        assert!((discover_hero_height(wide_content) - 265.65).abs() < 0.01);

        // 最小窗口 800 内容宽 683 落入紧凑布局。
        let narrow = m::Layout::from_size(800.0, 900.0, false);
        assert!(discover_hero_compact(
            narrow.content_width_capped(m::PAGE_MAX_WIDTH)
        ));
    }
}
