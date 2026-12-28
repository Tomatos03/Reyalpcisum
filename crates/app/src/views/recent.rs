//! 最近播放页：只展示最近播放的真实曲目。

use rust_i18n::t;

use gpui::base::{h_flex, StyledExt as _};
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;

use gpui::{
    div, img, point, AnyElement, BoxShadow, Context, ElementId, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, ObjectFit, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};

use super::super::metrics as m;
use super::super::state::ArtistRef;
use super::super::{AppShell, SongListSource};
use crate::load::offload_request;
use crate::state::{
    AuthState, HomeLoadState, HOME_RECENT_LIMIT, LIBRARY_SONG_LIMIT, LIST_PAGE_STEP,
};
use gpui::px;
use reyalpcisum_core::library::model::Song;
use reyalpcisum_core::service::music::ServiceError;

use crate::component::*;

const COVER_COLORS: [u32; 4] = [0x303035, 0x45454B, 0x5A5A61, 0x77777E];

fn cover_color(id: u64) -> Hsla {
    m::color(COVER_COLORS[(id % COVER_COLORS.len() as u64) as usize])
}

fn cover_mark(text: &str, fallback: char) -> String {
    text.chars()
        .find(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or(fallback)
        .to_string()
}

impl AppShell {
    pub(super) fn render_recent_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
        let list_small = layout.compact_song_rows();
        let style = self.song_list_style();
        let (current, playing) = {
            let player = self.shared.read(cx).player();
            (player.song_id(), player.state().is_playing())
        };
        let signed_in = self.auth.auth_state.is_signed_in();
        let first = self.library.songs.first();

        let hero = if signed_in {
            self.render_recent_hero(cx, window, first, small)
        } else {
            div().into_any_element()
        };

        let sign_in_action = primary_button(cx, window, "recent-sign-in", &t!("auth.sign_in"))
            .on_click(cx.listener(|this, _, _, cx| this.open_sign_in(cx)))
            .into_any_element();
        let sign_in = content_empty_state(
            cx,
            "♪",
            &t!("recent.sign_in"),
            &t!("recent.sign_in_hint"),
            Some(sign_in_action),
        );

        let has_more = self.library.visible < self.library.songs.len();
        let show_end = self.library.end_notice && !self.library.songs.is_empty();
        let busy = matches!(
            self.library.songs_state,
            crate::state::HomeLoadState::Loading
        );

        let content = div()
            .v_flex()
            .w_full()
            .child(song_head(style, list_small, false, true))
            .child(song_virtual_table(
                self,
                cx,
                &self.smooth_scroll,
                window,
                VirtualSongTable {
                    id: "recent-songs-virtual",
                    id_prefix: "recent",
                    small: list_small,
                    source: SongListSource::Library,
                    limit: self.library.visible,
                    play: AppShell::play_library_song,
                    scroll: self.scroll.library_song_scroll.clone(),
                    rows: self.library.songs.len(),
                    current,
                    playing,
                    show_date: false,
                    flush_cover: true,
                },
            ))
            .when(show_end, |el| {
                el.child(load_more_end_row(&t!("load_more.end")))
            })
            .when(!show_end && self.use_button_load() && has_more, |el| {
                el.child(load_more_row(
                    load_more_button("recent-load-more", busy)
                        .on_click(cx.listener(|this, _, _, cx| this.load_more_current(cx))),
                ))
            })
            .into_any_element();

        let list = if signed_in {
            content_list_state(
                cx,
                &self.library.songs_state,
                &t!("common.loading_recent"),
                ContentEmpty {
                    glyph: "♪",
                    title: &t!("home.no_recent"),
                    detail: &t!("home.no_recent_hint"),
                    action: None,
                },
                "recent-retry",
                AppShell::load_library,
                self.library.songs.is_empty(),
                ContentSkeleton::Songs {
                    rows: 5,
                    small: list_small,
                },
                content,
            )
        } else {
            sign_in
        };
        let eyebrow = t!("library.eyebrow").to_string();

        div()
            .v_flex()
            .w_full()
            .child(heading(
                cx,
                layout,
                Some(eyebrow.as_str()),
                &t!("nav.recent"),
                None,
                None,
            ))
            .when(signed_in, |el| el.child(hero))
            .child(div().mt(px(40.0)).child(list))
    }

    /// 轻量概览卡片：跟随主题的中性灰底、极淡阴影与蓝色主按钮，不使用渐变。
    fn render_recent_hero(
        &self,
        cx: &mut Context<Self>,
        window: &mut Window,
        first: Option<&reyalpcisum_core::library::model::Song>,
        small: bool,
    ) -> AnyElement {
        let cover_size = if small { 62.0 } else { 76.0 };
        let first_id = first.map(|song| song.id());
        let (title, detail, artist_id) = match first {
            Some(song) => {
                let artist = if song.artist().is_empty() {
                    t!("common.unknown_artist").to_string()
                } else {
                    song.artist().to_string()
                };
                let artist_id = song.artist_id().filter(|_| !song.artist().is_empty());
                (song.title().to_string(), artist, artist_id)
            }
            None => (
                t!("home.no_recent").to_string(),
                t!("home.no_recent_hint").to_string(),
                None,
            ),
        };
        let detail_element: AnyElement = match artist_id {
            Some(artist_id) => {
                let click_name = detail.clone();
                div()
                    .id(ElementId::Name("recent-hero-artist".into()))
                    .mt(px(6.0))
                    .max_w_full()
                    .truncate()
                    .text_size(m::text_px(11.0))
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
                    .child(detail.clone())
                    .into_any_element()
            }
            None => div()
                .mt(px(6.0))
                .w_full()
                .truncate()
                .text_size(m::text_px(11.0))
                .text_color(cx.theme().muted_foreground)
                .child(detail.clone())
                .into_any_element(),
        };
        let mark = cover_mark(&title, '♪');
        let color = cover_color(first_id.unwrap_or(0));
        let fallback = {
            let mark = mark.clone();
            move || {
                div()
                    .w(px(cover_size))
                    .h(px(cover_size))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(m::radius_md())
                    .bg(color)
                    .text_color(m::cover_white())
                    .text_size(m::text_px(24.0))
                    .font_weight(FontWeight(650.0))
                    .child(mark.clone())
                    .into_any_element()
            }
        };
        let cover: AnyElement = match first
            .and_then(|song| song.cover_url())
            .filter(|url| !url.is_empty())
            .map(str::to_string)
        {
            Some(url) => img(crate::image_url::cover_medium(&url))
                .image_cache(&self.images)
                .id(("recent-hero-cover", first_id.unwrap_or(0)))
                .w(px(cover_size))
                .h(px(cover_size))
                .rounded(m::radius_md())
                .object_fit(ObjectFit::Cover)
                .with_fallback(fallback)
                .into_any_element(),
            None => fallback(),
        };

        let play = primary_button(cx, window, "recent-play", "▶ Play").on_click(cx.listener(
            move |this, _, _, cx| {
                if let Some(song_id) = first_id {
                    this.play_library_song(song_id, cx);
                } else {
                    this.show_preview_toast(t!("recent.empty").to_string(), cx);
                }
                cx.notify();
            },
        ));

        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(24.0))
            .when(small, |el| el.flex_col().items_start())
            .p(px(if small { 20.0 } else { 28.0 }))
            .rounded(m::radius_xl())
            .bg(m::surface_group())
            .shadow(vec![BoxShadow {
                color: m::alpha(0x0000000A),
                offset: point(px(0.0), px(4.0)),
                blur_radius: px(12.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap(px(22.0))
                    .child(cover)
                    .child(
                        div()
                            .min_w_0()
                            .v_flex()
                            .items_start()
                            .child(
                                div()
                                    .text_size(m::text_px(11.0))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t!("recent.pick_up").to_string()),
                            )
                            .child(
                                div()
                                    .mt(px(8.0))
                                    .w_full()
                                    .truncate()
                                    .text_size(m::text_px(19.0))
                                    .font_weight(FontWeight(680.0))
                                    .text_color(cx.theme().foreground)
                                    .child(title),
                            )
                            .child(detail_element),
                    ),
            )
            .child(play)
            .into_any_element()
    }
}

impl AppShell {
    /// 曲目页数据：最近播放来自真实接口，未登录时保持空状态。
    pub(crate) fn load_library(&mut self, cx: &mut Context<Self>) {
        self.song_row_cache.clear();
        self.library.revision += 1;
        let revision = self.library.revision;
        self.library.songs.clear();
        self.library.visible = LIST_PAGE_STEP;
        self.library.end_notice = false;
        self.library.last_list_scroll_load = None;
        if self.auth.auth_state == AuthState::SignedOut {
            self.library.songs_state = HomeLoadState::Idle;
            return;
        }
        self.library.songs_state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.library_task = cx.spawn(async move |_, cx| {
            let result =
                offload_request(
                    async move { service.recently_played_songs(LIBRARY_SONG_LIMIT).await },
                )
                .await;
            let _ = view.update(cx, |this, cx| {
                if this.library.revision != revision {
                    return;
                }
                match result {
                    Ok(songs) => {
                        this.library.songs = songs;
                        this.library.songs_state = HomeLoadState::Ready;
                        // 首页只展示前几条，直接复用列表页结果，避免重复请求。
                        let recent: Vec<Song> = this
                            .library
                            .songs
                            .iter()
                            .take(HOME_RECENT_LIMIT as usize)
                            .cloned()
                            .collect();
                        this.home.recent = recent;
                        this.home.recent_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Library songs failed: {error}");
                        let message = error.to_string();
                        this.library.songs_state = HomeLoadState::Failed(message.clone());
                        this.home.recent_state = HomeLoadState::Failed(message);
                    }
                }
                cx.notify();
            });
        });
    }
}
