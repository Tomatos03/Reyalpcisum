//! 发现页视图。

use gpui::base::{h_flex, StyledExt as _};
use gpui::component::ActiveTheme;

use gpui::{
    div, AnyElement, Context, FontWeight, IntoElement, ParentElement as _, Styled as _, Window,
};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::data::ALBUMS;
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::AppView;

use super::common::*;

impl AppView {
    pub(super) fn render_discover_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
        let play = primary_button(cx, window, "discover-play", "▶ Play selection");
        let add = soft_button(cx, window, "discover-add", "Add to library");
        let see_all = link_button(cx, "discover-see-all", "See all");

        let suggestions = if ALBUMS.len() > 3 {
            &ALBUMS[3..ALBUMS.len().min(8)]
        } else {
            &ALBUMS
        };
        let moods: Vec<UiTile> = vec![
            UiTile {
                color: m::color(0x77777E),
                mark: "A",
                title: "Ambient",
                subtitle: "Slow down",
                id: "discover-mood-ambient".to_string(),
            },
            UiTile {
                color: m::color(0x45454B),
                mark: "F",
                title: "Focus",
                subtitle: "Stay in flow",
                id: "discover-mood-focus".to_string(),
            },
            UiTile {
                color: m::color(0x526D86),
                mark: "L",
                title: "Late night",
                subtitle: "After hours",
                id: "discover-mood-late-night".to_string(),
            },
        ];

        let mood_rows: Vec<AnyElement> = moods
            .chunks(layout.quick_columns)
            .map(|chunk| {
                let tiles: Vec<UiTile> = chunk
                    .iter()
                    .map(|tile| UiTile {
                        color: tile.color,
                        mark: tile.mark,
                        title: tile.title,
                        subtitle: tile.subtitle,
                        id: tile.id.clone(),
                    })
                    .collect();
                h_flex()
                    .w_full()
                    .gap(px(12.0))
                    .children(tiles.iter().map(|tile| quick_tile(cx, window, tile)))
                    .into_any_element()
            })
            .collect();

        div()
            .v_flex()
            .w_full()
            .child(heading(cx, layout, None, "Discover", None, None))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(7.0))
                    .mt(px(-10.0))
                    .mb(px(24.0))
                    .child(pill_button(
                        cx,
                        window,
                        "discover-tab-for-you",
                        "For you",
                        true,
                    ))
                    .child(pill_button(
                        cx,
                        window,
                        "discover-tab-new-releases",
                        "New releases",
                        false,
                    ))
                    .child(pill_button(
                        cx,
                        window,
                        "discover-tab-essentials",
                        "Essentials",
                        false,
                    )),
            )
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(if small { 14.0 } else { 24.0 }))
                    .p(px(if small { 14.0 } else { 20.0 }))
                    .mb(px(33.0))
                    .rounded(px(16.0))
                    .bg(m::surface_group())
                    .child(
                        div()
                            .w(px(if small { 105.0 } else { 180.0 }))
                            .h(px(if small { 105.0 } else { 180.0 }))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .overflow_hidden()
                            .rounded(px(12.0))
                            .bg(m::dark_surface())
                            .child(
                                div()
                                    .text_size(m::text_px(if small { 34.0 } else { 47.0 }))
                                    .font_weight(FontWeight(750.0))
                                    .text_color(m::cover_white())
                            ),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .text_size(m::text_px(10.0))
                                    .text_color(cx.theme().muted_foreground)
                                    .child("ALBUM SPOTLIGHT · THIS WEEK".to_string()),
                            )
                            .child(
                                div()
                                    .mt(px(if small { 6.0 } else { 8.0 }))
                                    .text_size(m::text_px(if small { 19.0 } else { 25.0 }))
                                    .font_weight(FontWeight(700.0))
                                    .child("A quieter kind of discovery.".to_string()),
                            )
                            .child(
                                div()
                                    .mt(px(7.0))
                                    .max_w(px(480.0))
                                    .text_size(m::text_px(if small { 10.0 } else { 12.0 }))
                                    .line_height(m::line_px(if small { 10.0 } else { 12.0 }))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(
                                        "Thoughtful records, spacious arrangements, and songs that reward a little attention. A small selection based on the music in your library.".to_string(),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .mt(px(16.0))
                                    .gap(px(8.0))
                                    .child(play)
                                    .child(add),
                            ),
                    ),
            )
            .child(
                div()
                    .mb(px(37.0))
                    .v_flex()
                    .child(section_heading(
                        "Albums you might like",
                        Some(see_all.into_any_element()),
                    ))
                    .child(album_grid(
                        cx,
                        window,
                        suggestions,
                        suggestions.len(),
                        layout.album_columns,
                        "discover-albums",
                    )),
            )
            .child(
                div()
                    .mb(px(37.0))
                    .v_flex()
                    .child(section_heading("Explore by mood", None).into_any_element())
                    .children(mood_rows),
            )
    }
}
