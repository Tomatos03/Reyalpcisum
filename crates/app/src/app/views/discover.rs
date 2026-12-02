//! 发现页视图：推荐歌单、新碟和分类都来自 catalog 接口。
//!
//! 数据分别读取 `discover_playlists`、`discover_albums`、`discover_categories`
//! （`recommended_playlists` / `newest_albums` / `playlist_categories` 接口），
//! 不再使用静态 ALBUMS 或硬编码曲风；三个网络区块共用 `discover_state`
//! 的加载、失败重试与空状态。

use rust_i18n::t;

use gpui::base::{h_flex, StyledExt as _};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::ActiveTheme;

use gpui::{
    div, AnyElement, Context, FontWeight, IntoElement, ParentElement as _, Styled as _, Window,
};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::state::DiscoverTab;
use super::super::AppView;

use super::common::*;
use super::content_widgets::{
    content_list_state, content_section_heading, virtual_album_grid,
    virtual_discover_playlist_grid, ContentEmpty, ContentSkeleton, VirtualAlbumGrid,
    VirtualAlbumSource,
};

const TILE_COLORS: [u32; 4] = [0x303035, 0x45454B, 0x5A5A61, 0x77777E];

fn cover_initial(text: &str) -> String {
    text.chars()
        .find(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase().to_string())
        .unwrap_or_else(|| "♫".to_string())
}

/// 分类名由接口返回（`String`），无法放进 `UiTile` 的 `&'static str` 字段；
/// 这里沿用 `quick_tile` 的视觉规格，点击只提示分类浏览尚未接入，不伪造详情。
fn category_tile(
    cx: &mut Context<AppView>,
    window: &mut Window,
    category: &str,
    index: usize,
) -> Button {
    let id = format!("discover-category-{category}");
    let t = page_hover_t(&id, window, cx, 300);
    let _view = cx.entity();
    let bg = m::mix(m::soft_black(), m::hover_black(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(cx.theme().foreground)
        .hover(bg)
        .active(m::active_black())
        .shadow(false);
    let color = m::color(TILE_COLORS[index % TILE_COLORS.len()]);
    let mark = cover_initial(category);
    let message = t!("discover.browsing_soon", category = category).to_string();

    Button::new(id.clone())
        .custom(variant)
        .accessibility_label(t!("discover.browse_category", category = category))
        .flex_1()
        .min_w_0()
        .mt(px(-1.0 * t))
        .h(px(64.0))
        .p(px(11.0))
        .rounded(px(12.0))
        .on_hover(page_hover(&id))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.show_preview_toast(message.clone(), cx);
        }))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .w(px(42.0))
                        .h(px(42.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(9.0))
                        .bg(color)
                        .text_size(m::text_px(15.0))
                        .font_weight(FontWeight(700.0))
                        .text_color(m::cover_white())
                        .child(mark),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_size(m::text_px(11.0))
                                .font_weight(FontWeight(650.0))
                                .child(category.to_string()),
                        )
                        .child(
                            div()
                                .mt(px(4.0))
                                .w_full()
                                .truncate()
                                .text_size(m::text_px(10.0))
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("discover.browse_hint")),
                        ),
                ),
        )
}

impl AppView {
    /// For you / Essentials 共享推荐歌单接口数据。
    fn discover_playlist_section(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = div().child(div().mb(px(37.0)).v_flex().child(
            virtual_discover_playlist_grid(
                cx,
                &self.smooth_scroll,
                window,
                layout.album_columns,
                layout.card_width(),
                self.scroll.discover_playlist_scroll.clone(),
                self.discover.playlists.len(),
            ),
        ));
        content_list_state(
            cx,
            &self.discover.state,
            &t!("common.loading_recommendations"),
            ContentEmpty {
                glyph: "◇",
                title: &t!("discover.no_playlists"),
                detail: &t!("discover.no_playlists_hint"),
                action: None,
            },
            "discover-playlists-retry",
            AppView::load_discover,
            self.discover.playlists.is_empty(),
            ContentSkeleton::Grid {
                cards: 6,
                columns: layout.album_columns,
            },
            content.into_any_element(),
        )
    }

    /// New releases 展示 `newest_albums` 接口返回的新碟。
    fn discover_album_section(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let grid = virtual_album_grid(
            cx,
            &self.smooth_scroll,
            window,
            VirtualAlbumGrid {
                id: "discover-albums-virtual",
                id_prefix: "discover-albums",
                source: VirtualAlbumSource::Discover,
                columns: layout.album_columns,
                max_width: layout.card_width(),
                scroll: self.scroll.discover_album_scroll.clone(),
            },
            self.discover.albums.len(),
        );
        let content = div().mb(px(37.0)).v_flex().child(grid).into_any_element();
        content_list_state(
            cx,
            &self.discover.state,
            &t!("common.loading_releases"),
            ContentEmpty {
                glyph: "◉",
                title: &t!("discover.no_releases"),
                detail: &t!("discover.no_releases_hint"),
                action: None,
            },
            "discover-albums-retry",
            AppView::load_discover,
            self.discover.albums.is_empty(),
            ContentSkeleton::Grid {
                cards: 6,
                columns: layout.album_columns,
            },
            content,
        )
    }

    /// 分类磁贴来自 `playlist_categories`；没有分类详情接口，点击只做提示。
    fn discover_category_section(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let columns = layout.quick_columns.max(1);
        let categories: Vec<(usize, &str)> = self
            .discover
            .categories
            .iter()
            .take(columns)
            .enumerate()
            .map(|(index, category)| (index, category.as_str()))
            .collect();
        let rows: Vec<AnyElement> = categories
            .chunks(columns)
            .map(|chunk| {
                let mut row = h_flex().w_full().gap(px(12.0));
                for (index, category) in chunk {
                    row = row.child(category_tile(cx, window, category, *index));
                }
                row.into_any_element()
            })
            .collect();
        content_list_state(
            cx,
            &self.discover.state,
            &t!("common.loading_categories"),
            ContentEmpty {
                glyph: "⋯",
                title: &t!("discover.no_categories"),
                detail: &t!("discover.no_categories_hint"),
                action: None,
            },
            "discover-categories-retry",
            AppView::load_discover,
            self.discover.categories.is_empty(),
            ContentSkeleton::Grid {
                cards: 6,
                columns: layout.quick_columns,
            },
            div()
                .mb(px(37.0))
                .v_flex()
                .child(content_section_heading(&t!("discover.explore_mood"), None))
                .children(rows)
                .into_any_element(),
        )
    }

    pub(super) fn render_discover_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tab = self.discover.tab;
        let for_you = pill_button(
            cx,
            window,
            "discover-tab-for-you",
            &t!("discover.for_you"),
            tab == DiscoverTab::ForYou,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.discover.tab = DiscoverTab::ForYou;
            cx.notify();
        }));
        let new_releases = pill_button(
            cx,
            window,
            "discover-tab-new-releases",
            &t!("discover.new_releases"),
            tab == DiscoverTab::NewReleases,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.discover.tab = DiscoverTab::NewReleases;
            cx.notify();
        }));
        let essentials = pill_button(
            cx,
            window,
            "discover-tab-essentials",
            &t!("discover.essentials"),
            tab == DiscoverTab::Essentials,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.discover.tab = DiscoverTab::Essentials;
            cx.notify();
        }));

        // Discover 使用不要求登录的 catalog 接口；游客也能浏览真实推荐内容。
        let section = match tab {
            DiscoverTab::ForYou | DiscoverTab::Essentials => {
                self.discover_playlist_section(layout, window, cx)
            }
            DiscoverTab::NewReleases => self.discover_album_section(layout, window, cx),
        };
        let content: AnyElement = div()
            .v_flex()
            .w_full()
            .child(section)
            .child(self.discover_category_section(layout, window, cx))
            .into_any_element();

        div()
            .v_flex()
            .w_full()
            .child(heading(cx, layout, None, &t!("nav.discover"), None, None))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(7.0))
                    .mt(px(-10.0))
                    .mb(px(24.0))
                    .child(for_you)
                    .child(new_releases)
                    .child(essentials),
            )
            .child(content)
    }
}
