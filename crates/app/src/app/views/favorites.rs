//! 收藏页视图：数据来自“我喜欢的音乐”接口，不再使用静态演示数据。
//!
//! 数量取 `liked_song_ids`（`likelist` 接口），行内容取 `liked_songs`
//! （`songs_by_ids` 接口，由 `likelist` 返回的 ID 批量补全）。

use rust_i18n::t;

use gpui::base::{h_flex, StyledExt as _};
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;

use gpui::{div, Context, FontWeight, IntoElement, ParentElement as _, Styled as _, Window};

// 尺寸使用固定逻辑像素 token；响应式布局按断点和可用宽度调整。
use super::super::format::format_count;
use super::super::metrics as m;
use super::super::{AppView, SongListSource};
use gpui::px;

use crate::app::component::*;

impl AppView {
    pub(super) fn render_favorites_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
        let (current, playing) = {
            let player = self.shared.read(cx).player();
            (player.song_id(), player.state().is_playing())
        };
        let count = self.liked.song_ids.len();
        let count_label = format_count(count as u64);
        let first_id = self
            .liked
            .song_ids
            .first()
            .copied()
            .or_else(|| self.liked.songs.first().map(|song| song.id()));
        // 点播放把整份喜欢列表设为队列，并从第一首开始。
        let play = primary_button(cx, window, "favorites-play", &t!("player.play")).on_click(
            cx.listener(move |this, _, _, cx| {
                if let Some(song_id) = first_id {
                    this.play_liked_song(song_id, cx);
                    cx.notify();
                } else {
                    this.show_preview_toast(t!("favorites.nothing_to_play").to_string(), cx);
                }
            }),
        );

        let show_end = self.liked.end_notice && !self.liked.songs.is_empty();

        let content = div()
            .v_flex()
            .w_full()
            .child(song_head(small, true))
            .child(song_virtual_table(
                self,
                cx,
                &self.smooth_scroll,
                window,
                VirtualSongTable {
                    id: "favorites-liked-virtual",
                    id_prefix: "favorites",
                    small: layout.compact_song_rows(),
                    source: SongListSource::Liked,
                    limit: self.liked.visible,
                    play: AppView::play_liked_song,
                    scroll: self.scroll.liked_song_scroll.clone(),
                    rows: self.liked.songs.len(),
                    current,
                    playing,
                },
            ))
            .when(show_end, |el| {
                el.child(load_more_end_row(&t!("load_more.end")))
            })
            .when(
                !show_end
                    && self.use_button_load()
                    && (self.liked.visible < self.liked.songs.len()
                        || self.liked.song_cursor < self.liked.song_ids.len()),
                |el| {
                    el.child(load_more_row(
                        load_more_button("favorites-load-more", self.liked.more_loading)
                            .on_click(cx.listener(|this, _, _, cx| this.load_more_current(cx))),
                    ))
                },
            )
            .into_any_element();

        // 未登录时 liked 接口不会请求，直接展示登录引导。
        let sign_in_action = primary_button(cx, window, "favorites-sign-in", &t!("auth.sign_in"))
            .on_click(cx.listener(|this, _, _, cx| this.open_sign_in(cx)))
            .into_any_element();
        let sign_in = content_empty_state(
            cx,
            "♥",
            &t!("favorites.empty"),
            &t!("favorites.sign_in_hint"),
            Some(sign_in_action),
        );

        let list = if self.auth.auth_state.is_signed_in() {
            content_list_state(
                cx,
                &self.liked.state,
                &t!("common.loading_liked_songs"),
                ContentEmpty {
                    glyph: "♥",
                    title: &t!("favorites.empty"),
                    detail: &t!("favorites.empty_hint"),
                    action: None,
                },
                "favorites-retry",
                AppView::retry_liked_songs,
                self.liked.songs.is_empty(),
                ContentSkeleton::Songs { rows: 5, small },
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
                &t!("nav.favorites"),
                None,
                None,
            ))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(if small { 12.0 } else { 20.0 }))
                    .p(px(if small { 14.0 } else { 20.0 }))
                    .mb(px(28.0))
                    .rounded(m::radius_lg())
                    .bg(m::surface_favorites())
                    .child(symbol_square(if small { 70.0 } else { 96.0 }, "♥"))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .text_size(m::text_px(10.0))
                                    .font_weight(FontWeight(650.0))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t!("favorites.playlist_label")),
                            )
                            .child(
                                div()
                                    .mt(px(5.0))
                                    .text_size(m::text_px(24.0))
                                    .font_weight(FontWeight(700.0))
                                    .child(t!("favorites.liked_songs")),
                            )
                            .child(
                                div()
                                    .mt(px(4.0))
                                    .text_size(m::text_px(11.0))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t!(
                                        "favorites.count_curated",
                                        count = count_label.clone()
                                    )),
                            ),
                    )
                    .when(!small, |el| el.child(play)),
            )
            .child(
                div().mb(px(16.0)).v_flex().child(section_heading(
                    &t!("favorites.liked_tracks"),
                    Some(
                        note_text(cx, &t!("common.count_songs", count = count_label))
                            .into_any_element(),
                    ),
                )),
            )
            .child(list)
    }
}
