//! 歌单页视图。

use gpui::base::{h_flex, StyledExt as _};
use gpui::component::ActiveTheme;

use gpui::{
    div, AnyElement, Context, FontWeight, IntoElement, ParentElement as _, Styled as _, Window,
};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::data::TRACKS;
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::AppView;

use super::common::*;

impl AppView {
    pub(super) fn render_playlist_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
        let options = soft_button(cx, window, "playlist-options", "···");
        let play = primary_button(cx, window, "playlist-play", "▶ Play");
        let save = soft_button(cx, window, "playlist-save", "Save playlist");
        let rows: Vec<AnyElement> = TRACKS
            .iter()
            .take(7)
            .map(|track| demo_song_row(cx, window, track, "playlist", small).into_any_element())
            .collect();
        let name = self.playlist_name.clone();
        let detail_name = name.clone();

        div()
            .v_flex()
            .w_full()
            .child(heading(
                cx,
                layout,
                None,
                &name,
                None,
                Some(options.into_any_element()),
            ))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(if small { 14.0 } else { 22.0 }))
                    .p(px(if small { 14.0 } else { 20.0 }))
                    .mb(px(25.0))
                    .rounded(px(16.0))
                    .bg(m::surface_group())
                    .child(symbol_square(if small { 75.0 } else { 108.0 }, "♫"))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .text_size(m::text_px(12.0))
                                    .text_color(cx.theme().muted_foreground)
                                    .child("Playlist".to_string()),
                            )
                            .child(
                                div()
                                    .mt(px(6.0))
                                    .text_size(m::text_px(24.0))
                                    .font_weight(FontWeight(700.0))
                                    .text_color(cx.theme().foreground)
                                    .child(detail_name),
                            )
                            .child(
                                div()
                                    .mt(px(6.0))
                                    .text_size(m::text_px(11.0))
                                    .text_color(cx.theme().muted_foreground)
                                    .child("Music User · 18 songs · Updated recently".to_string()),
                            )
                            .child(h_flex().mt(px(16.0)).gap(px(8.0)).child(play).child(save)),
                    ),
            )
            .child(song_table(rows, small))
    }
}
