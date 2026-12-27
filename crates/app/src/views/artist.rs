//! 艺人详情页：头像、真实计数、关注与单曲/专辑/MV 三个区块。
//!
//! 所有内容都来自接口；缺少的字段直接省略，不使用演示数据，也不铺背景图。

use std::collections::HashSet;

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::{h_flex, Disableable as _, StyledExt as _};
use gpui::component::input::{Input, InputState};
use gpui::component::tab::{Tab, TabBar};
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, img, AnyElement, BoxShadow, Context, Entity, Focusable as _, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, ObjectFit, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};

use reyalpcisum_core::library::model::Song;
use reyalpcisum_core::service::catalog::{
    ArtistAlbumRequest, ArtistMv, ArtistMvRequest, ArtistRequest, ArtistSongRequest, CatalogAlbum,
};
use reyalpcisum_core::service::music::ServiceError;

// 尺寸使用固定逻辑像素 token；响应式布局按断点和可用宽度调整。
use super::super::format::format_count;
use super::super::metrics as m;
use super::super::state::{ArtistTab, FollowTarget, NavPage};
use super::super::AppShell;
use crate::load::offload_request;
use crate::state::HomeLoadState;
use gpui::px;

use crate::component::*;

const ARTIST_COVER_SIZE: f32 = 248.0;
const ARTIST_COVER_SIZE_SMALL: f32 = 200.0;
const HERO_DESCRIPTION_GAP: f32 = 8.0;
const HERO_ACTIONS_GAP: f32 = 10.0;
const BRIEF_MAX_LINES: usize = 3;
/// 艺人页 tab 下方统一搜索框的最大宽度。
const ARTIST_SEARCH_MAX_WIDTH: f32 = 288.0;

fn retry_artist(this: &mut AppShell, cx: &mut Context<AppShell>) {
    this.load_artist(cx);
}

fn retry_artist_songs(this: &mut AppShell, cx: &mut Context<AppShell>) {
    this.load_artist_songs(cx);
}

fn retry_artist_albums(this: &mut AppShell, cx: &mut Context<AppShell>) {
    this.load_artist_albums(cx);
}

fn retry_artist_mvs(this: &mut AppShell, cx: &mut Context<AppShell>) {
    this.load_artist_mvs(cx);
}

/// 艺人页三个区块共用的分页页脚：过滤/空态下仍保留加载更多或结束提示。
fn artist_load_more_footer(
    has_more: bool,
    more_loading: bool,
    id: &'static str,
    load_more: fn(&mut AppShell, &mut Context<AppShell>),
    cx: &mut Context<AppShell>,
) -> AnyElement {
    if has_more {
        load_more_row(
            load_more_button(id, more_loading)
                .on_click(cx.listener(move |this, _, _, cx| load_more(this, cx))),
        )
    } else {
        load_more_end_row(&t!("load_more.end"))
    }
}

fn artist_initial(name: &str) -> String {
    name.chars()
        .find(|ch| !ch.is_whitespace())
        .map(|ch| ch.to_uppercase().collect())
        .unwrap_or_else(|| "♫".to_string())
}

/// 方形头像占位：灰底 + 名称首字，深色模式下由 `m::` 自动切换。
fn artist_placeholder(size: f32, radius: f32, glyph: &str) -> AnyElement {
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(radius))
        .bg(m::cover_default())
        .text_size(m::text_px(size * 0.3))
        .font_weight(FontWeight(650.0))
        .text_color(m::secondary())
        .child(glyph.to_string())
        .into_any_element()
}

fn hero_button(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    id: &'static str,
    label: &str,
    primary: bool,
) -> gpui::component::button::Button {
    detail_button(cx, window, id, label, primary)
        .h(px(34.0))
        .px(px(12.0))
        .rounded(m::radius_sm())
}

impl AppShell {
    pub(super) fn render_artist_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body: AnyElement = match self.artist.meta_state {
            HomeLoadState::Ready => self.render_artist_loaded(layout, window, cx),
            _ => content_list_state(
                cx,
                &self.artist.meta_state,
                &t!("artist.loading"),
                ContentEmpty {
                    glyph: "♪",
                    title: &t!("artist.load_failed"),
                    detail: "",
                    action: None,
                },
                "artist-retry",
                retry_artist,
                false,
                ContentSkeleton::Songs {
                    rows: 4,
                    small: layout.compact_song_rows(),
                },
                div().into_any_element(),
            ),
        };

        div()
            .v_flex()
            .w_full()
            .max_w(px(m::DETAIL_MAX_WIDTH))
            .mx_auto()
            .child(body)
            .into_any_element()
    }

    fn render_artist_loaded(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let small = layout.small;
        // reset / 缓存恢复 / 账号重置没有 Window；在渲染前把规范关键词同步回输入框。
        self.sync_artist_search_inputs(window, cx);
        let meta = &self.artist.meta;
        let name = if meta.name.is_empty() {
            self.router.current().artist_name().to_string()
        } else {
            meta.name.clone()
        };
        let cover_size = if small {
            ARTIST_COVER_SIZE_SMALL
        } else {
            ARTIST_COVER_SIZE
        };
        let cover_radius = if small {
            m::radius_lg().as_f32()
        } else {
            m::radius_2xl().as_f32()
        };
        let glyph = artist_initial(&name);
        let cover: AnyElement = match meta.avatar_url.as_deref().filter(|url| !url.is_empty()) {
            Some(url) => {
                let fallback = glyph.clone();
                div()
                    .w(px(cover_size))
                    .h(px(cover_size))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .rounded(px(cover_radius))
                    .child(
                        img(crate::image_url::detail_cover(url))
                            .image_cache(&self.images)
                            .id(("artist-avatar", meta.id))
                            .w_full()
                            .h_full()
                            .rounded(px(cover_radius))
                            .object_fit(ObjectFit::Cover)
                            .with_fallback(move || {
                                artist_placeholder(cover_size, cover_radius, &fallback)
                            }),
                    )
                    .into_any_element()
            }
            None => artist_placeholder(cover_size, cover_radius, &glyph),
        };

        // 只展示接口真实提供的数量，0 项直接省略。
        let mut meta_parts = Vec::new();
        if meta.music_count > 0 {
            meta_parts
                .push(t!("artist.music_count", count = format_count(meta.music_count)).to_string());
        }
        if meta.album_count > 0 {
            meta_parts
                .push(t!("artist.album_count", count = format_count(meta.album_count)).to_string());
        }
        if meta.mv_count > 0 {
            meta_parts.push(t!("artist.mv_count", count = format_count(meta.mv_count)).to_string());
        }
        let meta_line = meta_parts.join(" · ");

        let hero_padding = if small { 20.0 } else { 28.0 };
        let hero_gap = if small { 18.0 } else { 32.0 };
        let content_width = layout.content_width_capped(m::DETAIL_MAX_WIDTH);
        let copy_width = (content_width - 2.0 * hero_padding - hero_gap - cover_size).max(0.0);
        let description_width = copy_width.min(560.0);
        let brief = meta.brief_desc.trim();
        let (brief_text, _) = if brief.is_empty() {
            (gpui::SharedString::new_static(""), false)
        } else {
            clamp_description_cached(brief, description_width, 14.0, BRIEF_MAX_LINES)
        };
        let brief_text = crate::presentation::shared_text(brief_text.trim());
        let description_line = m::line_px(17.0).as_f32();
        let copy_height = px(cover_size).as_f32()
            - px(hero_padding * 2.0).as_f32()
            - px(if small { 14.0 } else { 18.0 }).as_f32()
            - m::line_px(if small { 24.0 } else { 37.0 }).as_f32()
            - px(HERO_ACTIONS_GAP).as_f32()
            - px(34.0).as_f32()
            - px(HERO_DESCRIPTION_GAP).as_f32();
        // 简介固定最多 3 行；高度预算只用来避免窄窗口下挤爆头像。
        let brief_lines =
            ((copy_height / description_line.max(1.0)).floor() as usize).clamp(1, BRIEF_MAX_LINES);

        let target = FollowTarget::Artist(meta.id);
        let pending = self.search.follow_pending.contains(&target);
        let followed = self.followed_state(target).unwrap_or(meta.followed);
        let follow = if pending {
            FollowState::Pending
        } else if followed {
            FollowState::Followed
        } else {
            FollowState::Idle
        };
        let id = meta.id;
        let follow_click = cx.listener(move |this, _, _, cx| this.toggle_follow_artist(id, cx));
        let follow_pill = follow_pill(
            meta.id,
            "artist",
            follow,
            1.0,
            cx,
            window,
            Some(Box::new(follow_click)),
        );

        let has_songs = !self.artist.songs.is_empty();
        let songs_loading = matches!(self.artist.songs_state, HomeLoadState::Loading);
        let play_label = if !has_songs && songs_loading {
            t!("common.loading_songs").to_string()
        } else {
            t!("player.play").to_string()
        };
        let play = hero_button(cx, window, "artist-play", &play_label, true)
            .icon(Icon::new(IconName::Play).w(px(11.0)).h(px(11.0)))
            .disabled(!has_songs)
            .on_click(cx.listener(|this, _, _, cx| this.play_all_artist(cx)));
        let shuffle = hero_button(cx, window, "artist-shuffle", &t!("player.shuffle"), false)
            .icon(Icon::new(IconName::Shuffle).w(px(13.0)).h(px(13.0)))
            .disabled(!has_songs)
            .on_click(cx.listener(|this, _, _, cx| this.play_all_artist_shuffled(cx)));
        let has_details = !meta.description.is_empty()
            || !meta.brief_desc.is_empty()
            || !meta.translated_name.is_empty()
            || !meta.alias.is_empty()
            || meta.music_count > 0
            || meta.album_count > 0
            || meta.mv_count > 0;

        let mut actions = h_flex()
            .mt(px(HERO_ACTIONS_GAP))
            .gap(px(8.0))
            .items_center()
            .child(play)
            .child(shuffle)
            .child(follow_pill);
        if has_details {
            actions = actions.child(
                hero_button(
                    cx,
                    window,
                    "artist-description-more",
                    &t!("artist.details"),
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_description(cx))),
            );
        }

        let mut copy = div()
            .min_w_0()
            .flex_1()
            .v_flex()
            .child(
                div()
                    .text_size(m::text_px(10.0))
                    .text_color(m::muted())
                    .child(t!("artist.kind").to_string()),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .mt(px(6.0))
                    .max_w(px(640.0))
                    .text_size(m::text_px(if small { 22.0 } else { 34.0 }))
                    .line_height(m::line_px(if small { 24.0 } else { 37.0 }))
                    .font_weight(FontWeight(720.0))
                    .text_color(cx.theme().foreground)
                    .child(name.clone()),
            );
        if !meta_line.is_empty() {
            copy = copy.child(
                div()
                    .truncate()
                    .mt(px(8.0))
                    .text_size(m::text_px(11.0))
                    .line_height(m::line_px(11.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(meta_line),
            );
        }
        if !brief_text.is_empty() {
            copy = copy.child(
                div()
                    .mt(px(HERO_DESCRIPTION_GAP))
                    .w_full()
                    .max_w(px(560.0))
                    .line_clamp(brief_lines)
                    .text_ellipsis()
                    .text_size(m::text_px(11.0))
                    .line_height(m::line_px(17.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(brief_text),
            );
        }
        copy = copy.child(actions);

        let hero = h_flex()
            .w_full()
            .items_start()
            .gap(px(hero_gap))
            .p(px(hero_padding))
            .mb(px(48.0))
            .rounded(m::radius_md())
            .bg(m::surface_raised())
            .shadow(vec![
                BoxShadow::new(px(0.0), px(4.0), m::alpha(0x00000012)).blur_radius(px(14.0))
            ])
            .child(cover)
            .child(copy);

        let search = self.render_artist_search(self.artist.tab, window, cx);
        let tabs = TabBar::new("artist-tabs")
            .underline()
            .bar_border(false)
            .w_full()
            .suffix(search)
            .selected_index(self.artist.tab.index())
            .children([
                Tab::new().label(t!("artist.tab_songs").to_string()),
                Tab::new().label(t!("artist.tab_albums").to_string()),
                Tab::new().label(t!("artist.tab_mvs").to_string()),
            ])
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                this.select_artist_tab(ArtistTab::from_index(*index), cx);
            }));

        let content: AnyElement = match self.artist.tab {
            ArtistTab::Songs => self.render_artist_songs(layout, window, cx),
            ArtistTab::Albums => self.render_artist_albums(layout, window, cx),
            ArtistTab::Mvs => self.render_artist_mvs(layout, window, cx),
        };

        div()
            .v_flex()
            .w_full()
            .child(hero)
            .child(div().w_full().mb(px(22.0)).child(tabs))
            .child(div().v_flex().w_full().mb(px(48.0)).child(content))
            .into_any_element()
    }

    fn artist_search_input(&self, tab: ArtistTab) -> &Entity<InputState> {
        match tab {
            ArtistTab::Songs => &self.artist_search_songs,
            ArtistTab::Albums => &self.artist_search_albums,
            ArtistTab::Mvs => &self.artist_search_mvs,
        }
    }

    /// 用状态里的规范关键词校正输入框；只在两者不一致时写回，避免每帧触碰输入状态。
    fn sync_artist_search_inputs(&self, window: &mut Window, cx: &mut Context<Self>) {
        for tab in [ArtistTab::Songs, ArtistTab::Albums, ArtistTab::Mvs] {
            let keyword = self.artist.search_keyword(tab);
            let input = self.artist_search_input(tab);
            let current = input.read(cx).value();
            if current.as_str() != keyword {
                let keyword = keyword.to_string();
                input.update(cx, |state, cx| {
                    state.set_value(keyword, window, cx);
                });
            }
        }
    }

    fn render_artist_search(
        &self,
        tab: ArtistTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let input = self.artist_search_input(tab);
        let has_value = !self.artist.search_keyword(tab).is_empty();
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let icon_color = m::mix(
            m::muted(),
            m::blue(),
            if has_value || focused { 1.0 } else { 0.0 },
        );
        let clear_button = div()
            .id(("artist-search-clear", tab.index()))
            .w(px(17.0))
            .h(px(17.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(m::search_clear())
            .hover(|style| style.bg(m::search_clear_hover()))
            .active(|style| style.bg(m::search_clear_hover()))
            // 固定占位，始终保留元素，只在无输入时隐去可见内容与交互。
            .opacity(if has_value { 1.0 } else { 0.0 })
            .when(!has_value, |el| el.occlude())
            .child(
                Icon::new(IconName::Close)
                    .w(px(10.0))
                    .h(px(10.0))
                    .text_color(m::search_clear_foreground()),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.clear_artist_search(tab, window, cx);
                }),
            );
        h_flex()
            .w_full()
            .max_w(px(ARTIST_SEARCH_MAX_WIDTH))
            .h(px(34.0))
            .items_center()
            .gap(px(9.0))
            .px(px(11.0))
            .rounded(m::radius_md())
            .border_1()
            .border_color(m::mix(
                m::alpha(0x00000000),
                m::focus_ring(),
                if focused { 1.0 } else { 0.0 },
            ))
            .bg(m::surface_raised())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.artist_search_input(tab)
                        .update(cx, |state, cx| state.focus(window, cx));
                }),
            )
            .child(
                Icon::new(IconName::Search)
                    .w(px(14.0))
                    .h(px(14.0))
                    .flex_shrink_0()
                    .text_color(icon_color),
            )
            .child(
                Input::new(input)
                    .id(("artist-search-input", tab.index()))
                    .aria_label(match tab {
                        ArtistTab::Songs => t!("artist.search_songs_placeholder"),
                        ArtistTab::Albums => t!("artist.search_albums_placeholder"),
                        ArtistTab::Mvs => t!("artist.search_mvs_placeholder"),
                    })
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .text_size(m::text_px(12.0))
                    .text_color(cx.theme().foreground)
                    .pl(px(0.0))
                    .pr(px(0.0)),
            )
            .child(clear_button)
            .into_any_element()
    }

    fn clear_artist_search(
        &mut self,
        tab: ArtistTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.artist.set_search_keyword(tab, String::new());
        self.artist_search_input(tab).update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    fn render_artist_songs(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let small = layout.compact_song_rows();
        let style = self.song_list_style();
        let loaded = self.artist.songs.len();
        if loaded == 0 {
            return content_list_state(
                cx,
                &self.artist.songs_state,
                &t!("common.loading_songs"),
                ContentEmpty {
                    glyph: "♪",
                    title: &t!("artist.no_songs"),
                    detail: "",
                    action: None,
                },
                "artist-songs-retry",
                retry_artist_songs,
                true,
                ContentSkeleton::Songs { rows: 6, small },
                div().into_any_element(),
            );
        }

        let filtering = self.artist.is_search_filtering(ArtistTab::Songs);
        let filtered = self.artist.filtered_songs();
        let songs: &[Song] = match filtered.as_deref() {
            Some(list) => list.as_slice(),
            None => &self.artist.songs,
        };
        let matched = songs.len();
        let note = if filtering {
            Some(t!("artist.search_match", matched = matched, total = loaded).to_string())
        } else {
            (self.artist.meta.music_count > 0).then(|| {
                t!(
                    "artist.music_count",
                    count = format_count(self.artist.meta.music_count)
                )
                .to_string()
            })
        };
        let note_row = content_section_note(cx, note);
        let footer = artist_load_more_footer(
            self.artist.song_has_more,
            self.artist.songs_more_loading,
            "artist-songs-more",
            AppShell::load_more_artist_songs,
            cx,
        );
        if songs.is_empty() {
            return div()
                .v_flex()
                .w_full()
                .when_some(note_row, |el, note| el.child(note))
                .child(content_empty_state(
                    cx,
                    "♪",
                    &t!("artist.no_matching_songs"),
                    "",
                    None,
                ))
                .child(footer)
                .into_any_element();
        }

        let (current, playing) = {
            let player = self.shared.read(cx).player();
            (player.song_id(), player.state().is_playing())
        };
        let tracks = div()
            .v_flex()
            .w_full()
            .child(numbered_song_head(style, small))
            .child(numbered_song_table(
                self,
                cx,
                &self.smooth_scroll,
                window,
                NumberedSongTable {
                    id: "artist-songs-virtual",
                    id_prefix: "artist-song",
                    scroll: self.scroll.artist_song_scroll.clone(),
                    small,
                    rows: matched,
                    songs,
                    show_artist: false,
                    play: AppShell::play_artist_song,
                    current,
                    playing,
                },
            ));

        div()
            .v_flex()
            .w_full()
            .when_some(note_row, |el, note| el.child(note))
            .child(tracks)
            .child(footer)
            .into_any_element()
    }

    fn render_artist_albums(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let loaded = self.artist.albums.len();
        let album_grid = layout.cover_grid(m::DETAIL_MAX_WIDTH);

        if loaded == 0 {
            let note_row = content_section_note(
                cx,
                (self.artist.meta.album_count > 0).then(|| {
                    t!(
                        "artist.album_count",
                        count = format_count(self.artist.meta.album_count)
                    )
                    .to_string()
                }),
            );
            return div()
                .v_flex()
                .w_full()
                .when_some(note_row, |el, note| el.child(note))
                .child(content_list_state(
                    cx,
                    &self.artist.albums_state,
                    &t!("artist.loading_albums"),
                    ContentEmpty {
                        glyph: "◉",
                        title: &t!("artist.no_albums"),
                        detail: "",
                        action: None,
                    },
                    "artist-albums-retry",
                    retry_artist_albums,
                    true,
                    ContentSkeleton::Grid {
                        cards: album_grid.columns.max(1) * 2,
                        columns: album_grid.columns,
                        card_width: album_grid.card_width,
                        text_layout: CoverTextLayout::album(),
                    },
                    div().into_any_element(),
                ))
                .into_any_element();
        }

        let filtering = self.artist.is_search_filtering(ArtistTab::Albums);
        let filtered = self.artist.filtered_albums();
        let albums: &[CatalogAlbum] = match filtered.as_deref() {
            Some(list) => list.as_slice(),
            None => &self.artist.albums,
        };
        let matched = albums.len();
        let note = if filtering {
            Some(t!("artist.search_match", matched = matched, total = loaded).to_string())
        } else {
            (self.artist.meta.album_count > 0).then(|| {
                t!(
                    "artist.album_count",
                    count = format_count(self.artist.meta.album_count)
                )
                .to_string()
            })
        };
        let note_row = content_section_note(cx, note);
        let footer = artist_load_more_footer(
            self.artist.album_has_more,
            self.artist.albums_more_loading,
            "artist-albums-more",
            AppShell::load_more_artist_albums,
            cx,
        );
        if albums.is_empty() {
            return div()
                .v_flex()
                .w_full()
                .when_some(note_row, |el, note| el.child(note))
                .child(content_empty_state(
                    cx,
                    "◉",
                    &t!("artist.no_matching_albums"),
                    "",
                    None,
                ))
                .child(footer)
                .into_any_element();
        }

        let grid = virtual_album_grid_from(
            self,
            cx,
            &self.smooth_scroll,
            window,
            VirtualCoverGrid {
                id: "artist-albums-virtual",
                id_prefix: "artist-albums",
                columns: album_grid.columns,
                max_width: album_grid.card_width,
                scroll: self.scroll.artist_album_scroll.clone(),
            },
            albums,
        );

        div()
            .v_flex()
            .w_full()
            .when_some(note_row, |el, note| el.child(note))
            .child(grid)
            .child(footer)
            .into_any_element()
    }

    fn render_artist_mvs(
        &self,
        layout: &m::Layout,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let loaded = self.artist.mvs.len();
        let mv_grid = layout.mv_grid(m::DETAIL_MAX_WIDTH);

        if loaded == 0 {
            let note_row = content_section_note(
                cx,
                (self.artist.meta.mv_count > 0).then(|| {
                    t!(
                        "artist.mv_count",
                        count = format_count(self.artist.meta.mv_count)
                    )
                    .to_string()
                }),
            );
            return div()
                .v_flex()
                .w_full()
                .when_some(note_row, |el, note| el.child(note))
                .child(content_list_state(
                    cx,
                    &self.artist.mvs_state,
                    &t!("artist.loading_mvs"),
                    ContentEmpty {
                        glyph: "▷",
                        title: &t!("artist.no_mvs"),
                        detail: "",
                        action: None,
                    },
                    "artist-mvs-retry",
                    retry_artist_mvs,
                    true,
                    ContentSkeleton::Grid {
                        cards: mv_grid.columns.max(1),
                        columns: mv_grid.columns,
                        card_width: mv_grid.card_width,
                        text_layout: CoverTextLayout::album(),
                    },
                    div().into_any_element(),
                ))
                .into_any_element();
        }

        let filtering = self.artist.is_search_filtering(ArtistTab::Mvs);
        let filtered = self.artist.filtered_mvs();
        let mvs: &[ArtistMv] = match filtered.as_deref() {
            Some(list) => list.as_slice(),
            None => &self.artist.mvs,
        };
        let matched = mvs.len();
        let note = if filtering {
            Some(t!("artist.search_match", matched = matched, total = loaded).to_string())
        } else {
            (self.artist.meta.mv_count > 0).then(|| {
                t!(
                    "artist.mv_count",
                    count = format_count(self.artist.meta.mv_count)
                )
                .to_string()
            })
        };
        let note_row = content_section_note(cx, note);
        let footer = artist_load_more_footer(
            self.artist.mv_has_more,
            self.artist.mvs_more_loading,
            "artist-mvs-more",
            AppShell::load_more_artist_mvs,
            cx,
        );
        if mvs.is_empty() {
            return div()
                .v_flex()
                .w_full()
                .when_some(note_row, |el, note| el.child(note))
                .child(content_empty_state(
                    cx,
                    "▷",
                    &t!("artist.no_matching_mvs"),
                    "",
                    None,
                ))
                .child(footer)
                .into_any_element();
        }

        // 用显式列数的 Grid + 流体卡片：列数由响应式计算，卡片宽度由实际容器均分，
        // 避免 flex-wrap 因亚像素误差提前换行，也能在侧栏过渡期间跟随内容区伸展。
        let grid = div()
            .w_full()
            .grid()
            .grid_cols(mv_grid.columns.max(1) as u16)
            .gap(px(m::GRID_GAP))
            .children(mvs.iter().map(|mv| {
                let id = mv.id;
                mv_card(&self.images, mv, MvCardWidth::Fill, MvCardTone::Page).on_click(
                    cx.listener(move |this, _, window, cx| {
                        // 让根视图持有焦点，MV 打开后 Esc 始终可用。
                        this.focus_handle.focus(window, cx);
                        this.open_mv(id, window, cx);
                    }),
                )
            }));

        div()
            .v_flex()
            .w_full()
            .when_some(note_row, |el, note| el.child(note))
            .child(grid)
            .child(footer)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::artist_initial;

    #[test]
    fn artist_initial_uses_first_visible_character() {
        assert_eq!(artist_initial("  jay chou"), "J");
        assert_eq!(artist_initial("周杰伦"), "周");
        assert_eq!(artist_initial("   "), "♫");
    }
}

/// 艺人热门歌曲首次与后续每页数量。
const ARTIST_SONG_PAGE: u32 = 50;
/// 艺人专辑与 MV 的分页大小。
const ARTIST_ALBUM_PAGE: u32 = 30;
const ARTIST_MV_PAGE: u32 = 30;

impl AppShell {
    /// 加载当前艺人资料。三个区块互不依赖：当前 tab 数据与资料详情并行加载。
    pub(crate) fn load_artist(&mut self, cx: &mut Context<Self>) {
        self.song_row_cache.clear();
        let Some(id) = self.router.current().artist_id() else {
            return;
        };
        // 从专辑详情返回同一个艺人时保留之前停留的 tab；切换艺人则回到单曲。
        let previous_tab = (self.artist.meta.id == id).then_some(self.artist.tab);
        self.artist.reset();
        if let Some(tab) = previous_tab {
            self.artist.tab = tab;
        }
        let revision = self.artist.revision;
        self.artist.meta_state = HomeLoadState::Loading;
        let prefetched_tab = self.artist.tab;
        // 当前 tab 数据只需要路由里的 id，与资料详情并行发起；详情失败时丢弃预取结果。
        self.ensure_artist_tab(cx);
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.artist_detail_task = cx.spawn(async move |_, cx| {
            let result =
                offload_request(
                    async move { service.artist_detail(&ArtistRequest::new(id)).await },
                )
                .await;
            let _ = view.update(cx, |this, cx| {
                if this.artist.revision != revision {
                    return;
                }
                match result {
                    Ok(mut detail) => {
                        // 跳转瞬间带来的头像与名字只用于补全详情缺失的字段。
                        if detail.name.is_empty() {
                            detail.name = this.router.current().artist_name().to_string();
                        }
                        if detail.avatar_url.as_deref().unwrap_or_default().is_empty() {
                            detail.avatar_url =
                                Some(this.router.current().artist_avatar().to_string())
                                    .filter(|url| !url.is_empty());
                        }
                        this.artist.meta = detail;
                        this.artist.meta_state = HomeLoadState::Ready;
                        this.ensure_artist_tab(cx);
                    }
                    Err(error) => {
                        eprintln!("Artist detail failed: {error}");
                        this.artist.meta_state = HomeLoadState::Failed(error.to_string());
                        this.discard_artist_tab_prefetch(prefetched_tab);
                    }
                }
                cx.notify();
            });
        });
    }

    /// 命中返回缓存后的后台刷新：资料与当前 tab 并行刷新，失败保留缓存视图。
    pub(crate) fn refresh_artist_cached(&mut self, cx: &mut Context<Self>) {
        self.song_row_cache.clear();
        let Some(id) = self.router.current().artist_id() else {
            return;
        };
        self.artist.revision = self.artist.revision.wrapping_add(1);
        let revision = self.artist.revision;
        let cache_generation = self.detail_cache.generation();
        let tab = self.artist.tab;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.artist_detail_task = cx.spawn(async move |_, cx| {
            let result =
                offload_request(
                    async move { service.artist_detail(&ArtistRequest::new(id)).await },
                )
                .await;
            let _ = view.update(cx, |this, cx| {
                if this.artist.revision != revision
                    || this.detail_cache.generation() != cache_generation
                {
                    return;
                }
                match result {
                    Ok(mut detail) => {
                        if detail.name.is_empty() {
                            detail.name = this.artist.meta.name.clone();
                        }
                        if detail.avatar_url.as_deref().unwrap_or_default().is_empty() {
                            detail.avatar_url = this.artist.meta.avatar_url.clone();
                        }
                        this.artist.meta = detail;
                        this.artist.meta_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Artist detail refresh failed: {error}");
                        this.show_preview_toast(t!("artist.load_failed").to_string(), cx);
                    }
                }
                cx.notify();
            });
        });
        match tab {
            ArtistTab::Songs => self.refresh_artist_songs_cached(cx),
            ArtistTab::Albums => self.refresh_artist_albums_cached(cx),
            ArtistTab::Mvs => self.refresh_artist_mvs_cached(cx),
        }
    }

    /// 当前 tab 为单曲时的非破坏刷新：刷新首页并按 ID 合并已加载尾部。
    fn refresh_artist_songs_cached(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.router.current().artist_id() else {
            return;
        };
        let revision = self.artist.revision;
        let cache_generation = self.detail_cache.generation();
        let had_ready = matches!(self.artist.songs_state, HomeLoadState::Ready);
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.artist_songs_task = cx.spawn(async move |_, cx| {
            let request = ArtistSongRequest::new(id).with_page(ARTIST_SONG_PAGE, 0);
            let result = offload_request(async move { service.artist_songs(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.artist.revision != revision
                    || this.detail_cache.generation() != cache_generation
                {
                    return;
                }
                match result {
                    Ok(page) => {
                        let next_cursor = page.next_cursor.min(u32::MAX as u64) as u32;
                        let old_offset = this.artist.song_offset;
                        let old_has_more = this.artist.song_has_more;
                        let old_songs = std::mem::take(&mut this.artist.songs);
                        let mut seen = HashSet::new();
                        let mut merged = Vec::with_capacity(page.items.len());
                        for song in page.items {
                            if seen.insert(song.id()) {
                                merged.push(song);
                            }
                        }
                        let keep_tail = page.has_more && old_offset > next_cursor;
                        if keep_tail {
                            for song in old_songs {
                                if seen.insert(song.id()) {
                                    merged.push(song);
                                }
                            }
                            this.artist.song_offset = old_offset;
                            this.artist.song_has_more = old_has_more;
                        } else {
                            this.artist.song_offset = next_cursor;
                            this.artist.song_has_more = page.has_more;
                        }
                        this.artist.songs = merged;
                        this.artist.invalidate_search_cache(ArtistTab::Songs);
                        this.artist.songs_more_loading = false;
                        this.artist.songs_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Artist songs refresh failed: {error}");
                        if had_ready {
                            this.show_preview_toast(t!("artist.load_failed").to_string(), cx);
                        } else {
                            this.artist.songs_state = HomeLoadState::Failed(error.to_string());
                        }
                    }
                }
                cx.notify();
            });
        });
    }

    /// 当前 tab 为专辑时的非破坏刷新。
    fn refresh_artist_albums_cached(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.router.current().artist_id() else {
            return;
        };
        let revision = self.artist.revision;
        let cache_generation = self.detail_cache.generation();
        let had_ready = matches!(self.artist.albums_state, HomeLoadState::Ready);
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.artist_albums_task = cx.spawn(async move |_, cx| {
            let request = ArtistAlbumRequest::new(id).with_page(ARTIST_ALBUM_PAGE, 0);
            let result =
                offload_request(async move { service.artist_albums(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.artist.revision != revision
                    || this.detail_cache.generation() != cache_generation
                {
                    return;
                }
                match result {
                    Ok(albums) => {
                        let returned = albums.len() as u32;
                        let old_offset = this.artist.album_offset;
                        let old_has_more = this.artist.album_has_more;
                        let old_albums = std::mem::take(&mut this.artist.albums);
                        let mut seen = HashSet::new();
                        let mut merged = Vec::with_capacity(albums.len());
                        for album in albums {
                            if seen.insert(album.id) {
                                merged.push(album);
                            }
                        }
                        let full_page = returned > 0 && returned >= ARTIST_ALBUM_PAGE;
                        if full_page && old_offset > returned {
                            for album in old_albums {
                                if seen.insert(album.id) {
                                    merged.push(album);
                                }
                            }
                            this.artist.album_offset = old_offset;
                            this.artist.album_has_more = old_has_more;
                        } else {
                            this.artist.album_offset = returned;
                            this.artist.album_has_more = full_page;
                        }
                        this.artist.albums = merged;
                        this.artist.invalidate_search_cache(ArtistTab::Albums);
                        this.artist.albums_more_loading = false;
                        this.artist.albums_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Artist albums refresh failed: {error}");
                        if had_ready {
                            this.show_preview_toast(t!("artist.load_failed").to_string(), cx);
                        } else {
                            this.artist.albums_state = HomeLoadState::Failed(error.to_string());
                        }
                    }
                }
                cx.notify();
            });
        });
    }

    /// 当前 tab 为 MV 时的非破坏刷新。
    fn refresh_artist_mvs_cached(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.router.current().artist_id() else {
            return;
        };
        let revision = self.artist.revision;
        let cache_generation = self.detail_cache.generation();
        let had_ready = matches!(self.artist.mvs_state, HomeLoadState::Ready);
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.artist_mvs_task = cx.spawn(async move |_, cx| {
            let request = ArtistMvRequest::new(id).with_page(ARTIST_MV_PAGE, 0);
            let result = offload_request(async move { service.artist_mvs(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.artist.revision != revision
                    || this.detail_cache.generation() != cache_generation
                {
                    return;
                }
                match result {
                    Ok(page) => {
                        let next_cursor = page.next_cursor.min(u32::MAX as u64) as u32;
                        let old_offset = this.artist.mv_offset;
                        let old_has_more = this.artist.mv_has_more;
                        let old_mvs = std::mem::take(&mut this.artist.mvs);
                        let mut seen = HashSet::new();
                        let mut merged = Vec::with_capacity(page.items.len());
                        for mv in page.items {
                            if seen.insert(mv.id) {
                                merged.push(mv);
                            }
                        }
                        let keep_tail = page.has_more && old_offset > next_cursor;
                        if keep_tail {
                            for mv in old_mvs {
                                if seen.insert(mv.id) {
                                    merged.push(mv);
                                }
                            }
                            this.artist.mv_offset = old_offset;
                            this.artist.mv_has_more = old_has_more;
                        } else {
                            this.artist.mv_offset = next_cursor;
                            this.artist.mv_has_more = page.has_more;
                        }
                        this.artist.mvs = merged;
                        this.artist.invalidate_search_cache(ArtistTab::Mvs);
                        this.artist.mvs_more_loading = false;
                        this.artist.mvs_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Artist MVs refresh failed: {error}");
                        if had_ready {
                            this.show_preview_toast(t!("artist.load_failed").to_string(), cx);
                        } else {
                            this.artist.mvs_state = HomeLoadState::Failed(error.to_string());
                        }
                    }
                }
                cx.notify();
            });
        });
    }

    /// 资料详情失败时取消并行预取并恢复该区块为未加载，避免与失败态矛盾。
    fn discard_artist_tab_prefetch(&mut self, tab: ArtistTab) {
        match tab {
            ArtistTab::Songs => {
                self.tasks.artist_songs_task = gpui::Task::ready(());
                self.artist.songs.clear();
                self.artist.songs_state = HomeLoadState::Idle;
                self.artist.song_offset = 0;
                self.artist.song_has_more = false;
                self.artist.songs_more_loading = false;
                self.artist.invalidate_search_cache(ArtistTab::Songs);
            }
            ArtistTab::Albums => {
                self.tasks.artist_albums_task = gpui::Task::ready(());
                self.artist.albums.clear();
                self.artist.albums_state = HomeLoadState::Idle;
                self.artist.album_offset = 0;
                self.artist.album_has_more = false;
                self.artist.albums_more_loading = false;
                self.artist.invalidate_search_cache(ArtistTab::Albums);
            }
            ArtistTab::Mvs => {
                self.tasks.artist_mvs_task = gpui::Task::ready(());
                self.artist.mvs.clear();
                self.artist.mvs_state = HomeLoadState::Idle;
                self.artist.mv_offset = 0;
                self.artist.mv_has_more = false;
                self.artist.mvs_more_loading = false;
                self.artist.invalidate_search_cache(ArtistTab::Mvs);
            }
        }
    }

    /// 切到某个 tab；仅首次进入时请求数据，不进入全局导航历史。
    pub(crate) fn select_artist_tab(&mut self, tab: ArtistTab, cx: &mut Context<Self>) {
        if self.artist.tab == tab {
            return;
        }
        self.artist.tab = tab;
        self.ensure_artist_tab(cx);
        cx.notify();
    }

    /// 当前 tab 尚未加载时发起首屏请求。
    fn ensure_artist_tab(&mut self, cx: &mut Context<Self>) {
        match self.artist.tab {
            ArtistTab::Songs if matches!(self.artist.songs_state, HomeLoadState::Idle) => {
                self.load_artist_songs(cx);
            }
            ArtistTab::Albums if matches!(self.artist.albums_state, HomeLoadState::Idle) => {
                self.load_artist_albums(cx);
            }
            ArtistTab::Mvs if matches!(self.artist.mvs_state, HomeLoadState::Idle) => {
                self.load_artist_mvs(cx);
            }
            _ => {}
        }
    }

    /// 艺人热门单曲首页（重试同样走这里）。
    pub(crate) fn load_artist_songs(&mut self, cx: &mut Context<Self>) {
        self.load_artist_songs_page(false, cx);
    }

    pub(crate) fn load_more_artist_songs(&mut self, cx: &mut Context<Self>) {
        self.load_artist_songs_page(true, cx);
    }

    fn load_artist_songs_page(&mut self, more: bool, cx: &mut Context<Self>) {
        if more && (self.artist.songs_more_loading || !self.artist.song_has_more) {
            return;
        }
        let Some(id) = self.router.current().artist_id() else {
            return;
        };
        let offset = if more { self.artist.song_offset } else { 0 };
        if !more {
            self.artist.songs.clear();
            self.artist.song_offset = 0;
            self.artist.song_has_more = false;
            self.artist.songs_state = HomeLoadState::Loading;
            self.artist.invalidate_search_cache(ArtistTab::Songs);
        } else {
            self.artist.songs_more_loading = true;
        }
        let revision = self.artist.revision;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.artist_songs_task = cx.spawn(async move |_, cx| {
            let request = ArtistSongRequest::new(id).with_page(ARTIST_SONG_PAGE, offset);
            let result = offload_request(async move { service.artist_songs(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.artist.revision != revision {
                    return;
                }
                this.artist.songs_more_loading = false;
                match result {
                    Ok(page) => {
                        let known: HashSet<u64> = this.artist.songs.iter().map(Song::id).collect();
                        this.artist.songs.extend(
                            page.items
                                .into_iter()
                                .filter(|song| !known.contains(&song.id())),
                        );
                        this.artist.song_offset = page.next_cursor.min(u32::MAX as u64) as u32;
                        this.artist.song_has_more = page.has_more;
                        this.artist.songs_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("Artist songs failed: {error}");
                        if this.artist.songs.is_empty() {
                            this.artist.songs_state = HomeLoadState::Failed(error.to_string());
                        } else {
                            this.show_preview_toast(t!("artist.load_failed").to_string(), cx);
                        }
                    }
                }
                cx.notify();
            });
        });
    }

    /// 艺人专辑首页（重试同样走这里）。
    pub(crate) fn load_artist_albums(&mut self, cx: &mut Context<Self>) {
        self.load_artist_albums_page(false, cx);
    }

    pub(crate) fn load_more_artist_albums(&mut self, cx: &mut Context<Self>) {
        self.load_artist_albums_page(true, cx);
    }

    fn load_artist_albums_page(&mut self, more: bool, cx: &mut Context<Self>) {
        if more && (self.artist.albums_more_loading || !self.artist.album_has_more) {
            return;
        }
        let Some(id) = self.router.current().artist_id() else {
            return;
        };
        let offset = if more { self.artist.album_offset } else { 0 };
        if !more {
            self.artist.albums.clear();
            self.artist.album_offset = 0;
            self.artist.album_has_more = false;
            self.artist.albums_state = HomeLoadState::Loading;
            self.artist.invalidate_search_cache(ArtistTab::Albums);
        } else {
            self.artist.albums_more_loading = true;
        }
        let revision = self.artist.revision;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.artist_albums_task = cx.spawn(async move |_, cx| {
            let request = ArtistAlbumRequest::new(id).with_page(ARTIST_ALBUM_PAGE, offset);
            let result =
                offload_request(async move { service.artist_albums(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.artist.revision != revision {
                    return;
                }
                this.artist.albums_more_loading = false;
                match result {
                    Ok(albums) => {
                        let returned = albums.len();
                        let known: HashSet<u64> =
                            this.artist.albums.iter().map(|album| album.id).collect();
                        this.artist.albums.extend(
                            albums
                                .into_iter()
                                .filter(|album| !known.contains(&album.id)),
                        );
                        this.artist.album_offset = offset.saturating_add(returned as u32);
                        this.artist.album_has_more =
                            returned > 0 && returned as u32 >= ARTIST_ALBUM_PAGE;
                        this.artist.albums_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("Artist albums failed: {error}");
                        if this.artist.albums.is_empty() {
                            this.artist.albums_state = HomeLoadState::Failed(error.to_string());
                        } else {
                            this.show_preview_toast(t!("artist.load_failed").to_string(), cx);
                        }
                    }
                }
                cx.notify();
            });
        });
    }

    /// 艺人 MV 首页（重试同样走这里）。
    pub(crate) fn load_artist_mvs(&mut self, cx: &mut Context<Self>) {
        self.load_artist_mvs_page(false, cx);
    }

    pub(crate) fn load_more_artist_mvs(&mut self, cx: &mut Context<Self>) {
        self.load_artist_mvs_page(true, cx);
    }

    fn load_artist_mvs_page(&mut self, more: bool, cx: &mut Context<Self>) {
        if more && (self.artist.mvs_more_loading || !self.artist.mv_has_more) {
            return;
        }
        let Some(id) = self.router.current().artist_id() else {
            return;
        };
        let offset = if more { self.artist.mv_offset } else { 0 };
        if !more {
            self.artist.mvs.clear();
            self.artist.mv_offset = 0;
            self.artist.mv_has_more = false;
            self.artist.mvs_state = HomeLoadState::Loading;
            self.artist.invalidate_search_cache(ArtistTab::Mvs);
        } else {
            self.artist.mvs_more_loading = true;
        }
        let revision = self.artist.revision;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.artist_mvs_task = cx.spawn(async move |_, cx| {
            let request = ArtistMvRequest::new(id).with_page(ARTIST_MV_PAGE, offset);
            let result = offload_request(async move { service.artist_mvs(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.artist.revision != revision {
                    return;
                }
                this.artist.mvs_more_loading = false;
                match result {
                    Ok(page) => {
                        let known: HashSet<u64> = this.artist.mvs.iter().map(|mv| mv.id).collect();
                        this.artist
                            .mvs
                            .extend(page.items.into_iter().filter(|mv| !known.contains(&mv.id)));
                        this.artist.mv_offset = page.next_cursor.min(u32::MAX as u64) as u32;
                        this.artist.mv_has_more = page.has_more;
                        this.artist.mvs_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("Artist MVs failed: {error}");
                        if this.artist.mvs.is_empty() {
                            this.artist.mvs_state = HomeLoadState::Failed(error.to_string());
                        } else {
                            this.show_preview_toast(t!("artist.load_failed").to_string(), cx);
                        }
                    }
                }
                cx.notify();
            });
        });
    }
}

impl AppShell {
    /// 艺人页虽然固定用按钮，这里仍按当前 tab 保留滚动补页入口。
    pub(crate) fn maybe_load_more_artist(&mut self, cx: &mut Context<Self>) {
        if self.router.page() != NavPage::Artist || !self.content_near_bottom() {
            return;
        }
        match self.artist.tab {
            ArtistTab::Songs => self.load_more_artist_songs(cx),
            ArtistTab::Albums => self.load_more_artist_albums(cx),
            ArtistTab::Mvs => self.load_more_artist_mvs(cx),
        }
    }
}
