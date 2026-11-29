//! 歌曲页视图。

use gpui::base::{h_flex, StyledExt as _};
use gpui::component::ActiveTheme;

use gpui::{div, AnyElement, Context, IntoElement, ParentElement as _, Styled as _, Window};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::data::TRACKS;
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::AppView;

use super::common::*;

impl AppView {
    pub(super) fn render_songs_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let import = soft_button(cx, window, "songs-import", "Import music");
        let rows: Vec<AnyElement> = TRACKS
            .iter()
            .map(|track| demo_song_row(cx, window, track, "songs", layout.small).into_any_element())
            .collect();

        div()
            .v_flex()
            .w_full()
            .child(heading(
                cx,
                layout,
                None,
                "Songs",
                None,
                Some(import.into_any_element()),
            ))
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .gap(px(12.0))
                    .mt(px(-7.0))
                    .mb(px(14.0))
                    .child(
                        h_flex()
                            .gap(px(6.0))
                            .child(pill_button(
                                cx,
                                window,
                                "songs-filter-all",
                                "All songs",
                                true,
                            ))
                            .child(pill_button(
                                cx,
                                window,
                                "songs-filter-recent",
                                "Recently added",
                                false,
                            ))
                            .child(pill_button(
                                cx,
                                window,
                                "songs-filter-liked",
                                "Liked",
                                false,
                            )),
                    )
                    .child(
                        div()
                            .text_size(m::text_px(11.0))
                            .text_color(cx.theme().muted_foreground)
                            .child("128 songs · Sorted by title".to_string()),
                    ),
            )
            .child(song_table(rows, layout.small))
    }
}
