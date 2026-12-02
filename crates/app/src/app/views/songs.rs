//! 歌曲页视图：曲目来自真实接口，不再使用静态演示数据。
//!
//! All / Recent 读取 `library_songs`（`recently_played_songs` 接口），
//! Recent 只展示最近播放的前 20 条；Liked 读取 `liked_songs`
//! （`likelist` + `songs_by_ids` 接口）。

use rust_i18n::t;

use gpui::base::{h_flex, StyledExt as _};
use gpui::prelude::FluentBuilder as _;

use gpui::{div, Context, IntoElement, ParentElement as _, Styled as _, Window};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::state::LibraryFilter;
use super::super::{AppView, SongListSource};

use super::common::*;
use super::content_widgets::{
    content_empty_state, content_list_state, song_virtual_table, ContentEmpty, ContentSkeleton,
    VirtualSongTable,
};

impl AppView {
    pub(super) fn render_songs_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let signed_in = self.auth.auth_state.is_signed_in();
        let filter = self.library.filter;

        // 按当前筛选选择数据源：喜欢列表走 liked 接口，其余走最近播放接口。
        let retry: fn(&mut AppView, &mut Context<AppView>) = if filter == LibraryFilter::Liked {
            AppView::load_likes
        } else {
            AppView::load_library
        };
        let play: fn(&mut AppView, u64, &mut Context<AppView>) = if filter == LibraryFilter::Liked {
            AppView::play_liked_song
        } else {
            AppView::play_library_song
        };
        let empty = ContentEmpty {
            glyph: "♪",
            title: &t!("songs.empty"),
            detail: &t!("songs.empty_hint"),
            action: None,
        };
        let (songs, state, retry_id, loading) = match filter {
            LibraryFilter::All => (
                self.library.songs.as_slice(),
                &self.library.songs_state,
                "songs-retry-library",
                t!("common.loading_songs").to_string(),
            ),
            LibraryFilter::Recent => (
                &self.library.songs[..self.library.songs.len().min(20)],
                &self.library.songs_state,
                "songs-retry-library",
                t!("common.loading_songs").to_string(),
            ),
            LibraryFilter::Liked => (
                self.liked.songs.as_slice(),
                &self.liked.state,
                "songs-retry-likes",
                t!("common.loading_liked_songs").to_string(),
            ),
        };
        let (list_id, source, limit, scroll) = if filter == LibraryFilter::Liked {
            (
                "songs-liked-virtual",
                SongListSource::Liked,
                self.liked.visible,
                &self.scroll.liked_song_scroll,
            )
        } else {
            (
                "songs-library-virtual",
                SongListSource::Library,
                if filter == LibraryFilter::Recent {
                    20.min(self.library.visible)
                } else {
                    self.library.visible
                },
                &self.scroll.library_song_scroll,
            )
        };

        let has_more = if filter == LibraryFilter::Liked {
            self.liked.visible < self.liked.songs.len()
                || self.liked.song_cursor < self.liked.song_ids.len()
        } else {
            filter == LibraryFilter::All && self.library.visible < self.library.songs.len()
        };
        let busy = filter == LibraryFilter::Liked && self.liked.more_loading;
        let end_notice = if filter == LibraryFilter::Liked {
            self.liked.end_notice
        } else {
            self.library.end_notice
        };
        let show_end = end_notice && !songs.is_empty();

        let content = div()
            .v_flex()
            .w_full()
            .child(song_head(layout.small))
            .child(song_virtual_table(
                self,
                cx,
                &self.smooth_scroll,
                window,
                VirtualSongTable {
                    id: list_id,
                    id_prefix: "songs",
                    small: layout.small,
                    source,
                    limit,
                    play,
                    scroll: scroll.clone(),
                    rows: songs.len(),
                },
            ))
            .when(show_end, |el| {
                el.child(load_more_end_row(&t!("load_more.end")))
            })
            .when(!show_end && self.use_button_load() && has_more, |el| {
                el.child(load_more_row(
                    load_more_button(cx, window, "songs-load-more", busy)
                        .on_click(cx.listener(|this, _, _, cx| this.load_more_current(cx))),
                ))
            })
            .into_any_element();

        // 未登录时状态一直是 Idle，此时给出登录入口而不是假装还在加载。
        let sign_in_action = primary_button(cx, window, "songs-sign-in", &t!("auth.sign_in"))
            .on_click(cx.listener(|this, _, _, cx| this.open_sign_in(cx)))
            .into_any_element();
        let sign_in = content_empty_state(
            cx,
            "♪",
            &t!("songs.sign_in"),
            &t!("songs.sign_in_hint"),
            Some(sign_in_action),
        );
        let list = if signed_in {
            content_list_state(
                cx,
                state,
                &loading,
                empty,
                retry_id,
                retry,
                songs.is_empty(),
                ContentSkeleton::Songs {
                    rows: 6,
                    small: layout.small,
                },
                content,
            )
        } else {
            sign_in
        };

        div()
            .v_flex()
            .w_full()
            .child(heading(cx, layout, None, &t!("nav.songs"), None, None))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(12.0))
                    .mt(px(-7.0))
                    .mb(px(14.0))
                    .child(
                        h_flex()
                            .gap(px(6.0))
                            .child(
                                pill_button(
                                    cx,
                                    window,
                                    "songs-filter-all",
                                    &t!("songs.all"),
                                    filter == LibraryFilter::All,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if this.library.filter != LibraryFilter::All {
                                            this.library.end_notice = false;
                                            this.liked.end_notice = false;
                                        }
                                        this.library.filter = LibraryFilter::All;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                pill_button(
                                    cx,
                                    window,
                                    "songs-filter-recent",
                                    &t!("songs.recently_added"),
                                    filter == LibraryFilter::Recent,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if this.library.filter != LibraryFilter::Recent {
                                            this.library.end_notice = false;
                                            this.liked.end_notice = false;
                                        }
                                        this.library.filter = LibraryFilter::Recent;
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                pill_button(
                                    cx,
                                    window,
                                    "songs-filter-liked",
                                    &t!("songs.liked"),
                                    filter == LibraryFilter::Liked,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if this.library.filter != LibraryFilter::Liked {
                                            this.library.end_notice = false;
                                            this.liked.end_notice = false;
                                        }
                                        this.library.filter = LibraryFilter::Liked;
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            )
            .child(list)
    }
}
