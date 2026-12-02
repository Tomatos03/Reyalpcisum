//! 歌单页视图：标题、封面与曲目全部来自接口。
//!
//! 歌单元信息取用户歌单接口（`self.catalog.playlists`），曲目取歌单详情 + 批量歌曲接口
//! （`self.playlist_detail.songs`，按游标逐页补齐），副标题昵称取 `home_user`，不再使用静态演示数据。

use rust_i18n::t;

use gpui::base::{h_flex, StyledExt as _};
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;

use gpui::{
    div, img, AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, Styled as _, StyledImage as _, Window,
};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::{AppView, SongListSource};

use super::common::*;
use super::content_widgets::{
    content_empty_state, content_list_state, song_virtual_table, ContentEmpty, ContentSkeleton,
    VirtualSongTable,
};

/// content_list_state 的 retry 只接受 fn 指针；当前歌单身份已存进视图状态。
fn retry_playlist(this: &mut AppView, cx: &mut Context<AppView>) {
    this.load_playlist(cx);
}

impl AppView {
    pub(super) fn render_playlist_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
        let signed_in = self.auth.auth_state.is_signed_in();
        let options = soft_button(cx, window, "playlist-options", "···");
        let name = self.navigation.playlist_name.clone();

        // 昵称与曲目数：数量优先取用户歌单接口的 track_count，缺失时用详情接口加载的条数兜底。
        let user_name = self
            .home.user
            .as_ref()
            .filter(|user| !user.nickname.is_empty())
            .map(|user| user.nickname.clone())
            .unwrap_or_else(|| t!("account.music_user").to_string());
        let current = self
            .navigation
            .playlist_id
            .and_then(|id| self.catalog.playlists.iter().find(|item| item.id == id));
        let track_count = current
            .map(|item| item.track_count)
            .unwrap_or(self.playlist_detail.song_ids.len() as u64);

        let cover_size = if small { 75.0 } else { 108.0 };
        let cover_url = current
            .map(|item| item.cover_url.clone())
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| self.navigation.playlist_cover.clone());
        let cover_id = self.navigation.playlist_id.unwrap_or(0);
        let cover: AnyElement = if cover_url.is_empty() {
            symbol_square(cover_size, "♫").into_any_element()
        } else {
            img(crate::app::image_url::card(cover_url))
                .image_cache(&self.images)
                .id(("playlist-cover", cover_id))
                .w(px(cover_size))
                .h(px(cover_size))
                .flex_shrink_0()
                .rounded(px(if cover_size >= 90.0 { 13.0 } else { 15.0 }))
                .object_fit(ObjectFit::Cover)
                .with_fallback(move || symbol_square(cover_size, "♫").into_any_element())
                .into_any_element()
        };

        // 播放整份歌单：从完整 ID 列表的第一首开始，队列包含全部曲目。
        let first_id = self
            .playlist_detail
            .song_ids
            .first()
            .copied()
            .or_else(|| self.playlist_detail.songs.first().map(|song| song.id()));
        let play = primary_button(cx, window, "playlist-play", "▶ Play").on_click(cx.listener(
            move |this, _, _, cx| {
                if let Some(song_id) = first_id {
                    this.play_playlist_song(song_id, cx);
                    cx.notify();
                } else {
                    this.show_preview_toast(t!("playlist.nothing_to_play").to_string(), cx);
                }
            },
        ));
        let save = soft_button(cx, window, "playlist-save", &t!("playlist.save")).on_click(
            cx.listener(move |this, _, _, cx| {
                if !signed_in {
                    this.show_preview_toast(t!("playlist.sign_in_save").to_string(), cx);
                } else {
                    // 收藏歌单接口暂未接入此按钮，不给出成功假象。
                    this.show_preview_toast(t!("playlist.save_unavailable").to_string(), cx);
                }
            }),
        );

        let show_end = self.playlist_detail.end_notice && !self.playlist_detail.songs.is_empty();

        let content = div()
            .v_flex()
            .w_full()
            .child(song_head(small))
            .child(song_virtual_table(
                self,
                cx,
                &self.smooth_scroll,
                window,
                VirtualSongTable {
                    id: "playlist-songs-virtual",
                    id_prefix: "playlist",
                    small,
                    source: SongListSource::Playlist,
                    limit: self.playlist_detail.visible,
                    play: AppView::play_playlist_song,
                    scroll: self.scroll.playlist_song_scroll.clone(),
                    rows: self.playlist_detail.songs.len(),
                },
            ))
            .when(show_end, |el| {
                el.child(load_more_end_row(&t!("load_more.end")))
            })
            .when(
                !show_end
                    && self.use_button_load()
                    && (self.playlist_detail.visible < self.playlist_detail.songs.len()
                        || self.playlist_detail.song_cursor < self.playlist_detail.song_ids.len()),
                |el| {
                    el.child(load_more_row(
                        load_more_button(
                            cx,
                            window,
                            "playlist-load-more",
                            self.playlist_detail.more_loading,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.load_more_current(cx))),
                    ))
                },
            )
            .into_any_element();

        // 未登录时歌单详情接口不会请求，展示登录引导而不是一直停在加载中。
        let list = if !signed_in {
            let sign_in = primary_button(cx, window, "playlist-sign-in", &t!("auth.sign_in"))
                .on_click(cx.listener(|this, _, _, cx| this.open_sign_in(cx)));
            content_empty_state(
                cx,
                "♫",
                &t!("playlist.sign_in_view"),
                &t!("playlist.sign_in_view_hint"),
                Some(sign_in.into_any_element()),
            )
        } else {
            content_list_state(
                cx,
                &self.playlist_detail.detail_state,
                "",
                ContentEmpty {
                    glyph: "♫",
                    title: &t!("playlist.empty"),
                    detail: &t!("playlist.empty_hint"),
                    action: None,
                },
                "playlist-retry",
                retry_playlist,
                self.playlist_detail.songs.is_empty(),
                ContentSkeleton::Songs { rows: 6, small },
                content,
            )
        };

        div()
            .v_flex()
            .w_full()
            .pt(px(if small { 14.0 } else { 24.0 }))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(if small { 14.0 } else { 22.0 }))
                    .p(px(if small { 14.0 } else { 20.0 }))
                    .mb(px(25.0))
                    .rounded(px(16.0))
                    .bg(m::surface_group())
                    .child(cover)
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_start()
                                    .justify_between()
                                    .gap(px(12.0))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_size(m::text_px(24.0))
                                                    .font_weight(FontWeight(700.0))
                                                    .text_color(cx.theme().foreground)
                                                    .child(name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .mt(px(6.0))
                                                    .text_size(m::text_px(11.0))
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(format!(
                                                        "{user_name} · {track_count} songs"
                                                    )),
                                            ),
                                    )
                                    .child(options.into_any_element()),
                            )
                            .child(h_flex().mt(px(16.0)).gap(px(8.0)).child(play).child(save)),
                    ),
            )
            .child(list)
    }
}
