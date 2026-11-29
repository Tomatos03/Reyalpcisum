//! 收藏页视图。

use gpui::base::{h_flex, StyledExt as _};
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;

use gpui::{
    div, AnyElement, Context, FontWeight, IntoElement, ParentElement as _, Styled as _, Window,
};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::data::{UiTrack, TRACKS};
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::AppView;

use super::common::*;

impl AppView {
    pub(super) fn render_favorites_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
        let liked: Vec<&UiTrack> = TRACKS.iter().filter(|track| track.liked).collect();
        let play = primary_button(cx, window, "favorites-play", "▶ Play");
        let rows: Vec<AnyElement> = liked
            .iter()
            .map(|track| demo_song_row(cx, window, track, "favorites", small).into_any_element())
            .collect();
        let count = liked.len();
        let favorite = self.shared.read(cx).favorite();

        div()
            .v_flex()
            .w_full()
            .child(heading(cx, layout, None, "My Likes", None, None))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(if small { 12.0 } else { 20.0 }))
                    .p(px(if small { 14.0 } else { 20.0 }))
                    .mb(px(28.0))
                    .rounded(px(16.0))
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
                                    .child("PLAYLIST".to_string()),
                            )
                            .child(
                                div()
                                    .mt(px(5.0))
                                    .text_size(m::text_px(24.0))
                                    .font_weight(FontWeight(700.0))
                                    .child("Liked Songs".to_string()),
                            )
                            .child(
                                div()
                                    .mt(px(4.0))
                                    .text_size(m::text_px(11.0))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!(
                                        "{count} songs · Curated by you{}",
                                        if favorite { " · Liked" } else { "" }
                                    )),
                            ),
                    )
                    .when(!small, |el| el.child(play)),
            )
            .child(div().mb(px(16.0)).v_flex().child(section_heading(
                "Liked tracks",
                Some(note_text(cx, &format!("{count} songs")).into_any_element()),
            )))
            .child(song_table(rows, small))
    }
}
