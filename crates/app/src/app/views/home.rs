//! 首页视图。

use gpui::base::{h_flex, StyledExt as _};
use gpui::component::ActiveTheme;

use gpui::{div, Context, FontWeight, IntoElement, ParentElement as _, Styled as _, Window};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::data::{UiTrack, ALBUMS, TRACKS};
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::state::NavPage;
use super::super::AppView;

use super::common::*;

impl AppView {
    pub(super) fn render_home_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let explore = soft_button(cx, window, "home-explore", "Explore music").on_click(
            cx.listener(|this, _, _, cx| {
                this.go_to_view(NavPage::Discover, None, cx);
            }),
        );
        let see_all =
            link_button(cx, "home-see-all", "See all").on_click(cx.listener(|this, _, _, cx| {
                this.go_to_view(NavPage::Playlist, None, cx);
            }));
        let view_albums = link_button(cx, "home-view-albums", "View albums").on_click(cx.listener(
            |this, _, _, cx| {
                this.go_to_view(NavPage::Albums, None, cx);
            },
        ));

        let recent_titles = [
            "Moon River",
            "Nights",
            "Pink + White",
            "Intro",
            "Holocene",
            "Open Eye Signal",
        ];
        let mut recent_rows = Vec::new();
        let recent: Vec<UiTile> = recent_titles
            .iter()
            .filter_map(|title| TRACKS.iter().find(|track| track.title == *title))
            .map(|track: &UiTrack| UiTile {
                color: track.color,
                mark: track.mark,
                title: track.title,
                subtitle: track.artist,
                id: format!("home-recent-{}", track.title),
            })
            .collect();
        for chunk in recent.chunks(layout.quick_columns) {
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
            recent_rows.push(
                h_flex()
                    .w_full()
                    .gap(px(12.0))
                    .children(tiles.iter().map(|tile| quick_tile(cx, window, tile))),
            );
        }

        div()
            .v_flex()
            .w_full()
            .gap(px(0.0))
            .child(heading(
                cx,
                layout,
                None,
                "Home",
                None,
                Some(explore.into_any_element()),
            ))
            .child(
                div()
                    .mb(px(32.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(25.0))
                    .p(px(22.0))
                    .px(px(24.0))
                    .rounded(px(16.0))
                    .bg(m::surface_group())
                    .child(
                        div()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(m::text_px(21.0))
                                    .font_weight(FontWeight(680.0))
                                    .child("Welcome back".to_string()),
                            )
                            .child(
                                div()
                                    .mt(px(6.0))
                                    .text_size(m::text_px(12.0))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(
                                        "Pick up where you left off, or find something new to listen to.",
                                    ),
                            ),
                    )
                    .child(symbol_square(66.0, "♫")),
            )
            .child(
                div()
                    .mb(px(37.0))
                    .v_flex()
                    .gap(px(14.0))
                    .child(section_heading("Recently played", Some(see_all.into_any_element())))
                    .children(recent_rows),
            )
            .child(
                div()
                    .mb(px(37.0))
                    .v_flex()
                    .child(section_heading(
                        "Albums in your library",
                        Some(view_albums.into_any_element()),
                    ))
                    .child(album_grid(
                        cx,
                        window,
                        &ALBUMS,
                        5,
                        layout.album_columns,
                        "home-albums",
                    )),
            )
    }
}
