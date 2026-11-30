//! 首页视图：欢迎卡片、最近播放、收藏专辑都来自 API，不再填充静态演示数据。

use rust_i18n::t;

use std::ops::Range;

use gpui::base::{h_flex, StyledExt as _};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::ActiveTheme;

use gpui::{
    div, img, AnyElement, Context, ElementId, Entity, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, ObjectFit, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, Window,
};
use reyalpcisum_core::library::model::Song;
use reyalpcisum_core::service::catalog::CatalogAlbum;

use crate::app::image_cache::BoundedImageCache;

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::metrics as m;
use super::super::metrics::sp as px;

use super::super::state::{AuthState, CollectionRef, NavPage};
use super::super::{AppView, HomeLoadState};

use super::common::*;
use super::content_widgets::{
    content_list_state, virtual_grid_height, virtual_rows, ContentEmpty, ContentSkeleton,
    VirtualListSpec,
};

const COVER_COLORS: [u32; 4] = [0x303035, 0x45454B, 0x5A5A61, 0x77777E];

/// 中性灰阶占位：真封面还没加载/不可用时仍然保持一致的视觉语言。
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

/// 三块内容共用的状态渲染：骨架 / 失败重试 / 空 / 正常内容。
fn home_section_content(
    cx: &mut Context<AppView>,
    state: &HomeLoadState,
    loading: &str,
    empty: ContentEmpty<'_>,
    retry_id: &'static str,
    is_empty: bool,
    skeleton: ContentSkeleton,
    content: AnyElement,
) -> AnyElement {
    content_list_state(
        cx,
        state,
        loading,
        empty,
        retry_id,
        AppView::load_home,
        is_empty,
        skeleton,
        content,
    )
}

/// 最近播放磁贴：用曲目 ID 做 ElementId，封面走共享图片缓存，首字灰阶兜底。
fn recent_song_tile(
    cx: &mut Context<AppView>,
    window: &mut Window,
    images: &Entity<BoundedImageCache>,
    song: &Song,
) -> Button {
    let song_id = song.id();
    let key = format!("home-recent-{song_id}");
    let t = page_hover_t(&key, window, cx, 300);
    let _view = cx.entity();
    let bg = m::mix(m::soft_black(), m::hover_black(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(cx.theme().foreground)
        .hover(bg)
        .active(m::active_black())
        .shadow(false);

    let title = song.title().to_string();
    let artist = if song.artist().is_empty() {
        t!("common.unknown_artist").to_string()
    } else {
        song.artist().to_string()
    };
    let color = cover_color(song.id());
    let mark = cover_mark(song.title(), '♪');
    let fallback = {
        let mark = mark.clone();
        move || {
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
                .child(mark.clone())
                .into_any_element()
        }
    };
    let cover: AnyElement = match song
        .cover_url()
        .filter(|url| !url.is_empty())
        .map(str::to_string)
    {
        Some(url) => img(crate::app::image_url::row(&url))
            .image_cache(images)
            .id(("home-recent-cover", song.id()))
            .w(px(42.0))
            .h(px(42.0))
            .flex_shrink_0()
            .rounded(px(9.0))
            .object_fit(ObjectFit::Cover)
            .with_fallback(fallback)
            .into_any_element(),
        None => fallback(),
    };

    Button::new(ElementId::NamedInteger("home-recent".into(), song.id()))
        .custom(variant)
        .accessibility_label(t!("common.play_title", title = title))
        .flex_1()
        .min_w_0()
        .mt(px(-1.0 * t))
        .h(px(64.0))
        .p(px(11.0))
        .rounded(px(12.0))
        .on_hover(page_hover(&key))
        .on_click(cx.listener(move |this, _, _, cx| {
            let song = this
                .home_recent
                .iter()
                .find(|song| song.id() == song_id)
                .cloned();
            if let Some(song) = song {
                this.play_queue(vec![song], song_id, cx);
            }
        }))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(12.0))
                .child(cover)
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
                                .child(title),
                        )
                        .child(
                            div()
                                .mt(px(4.0))
                                .w_full()
                                .truncate()
                                .text_size(m::text_px(10.0))
                                .text_color(cx.theme().muted_foreground)
                                .child(artist),
                        ),
                ),
        )
}

/// 收藏专辑卡片：布局沿用参考稿，数据源换成 API，封面走图片缓存。
fn home_album_card(
    cx: &mut Context<AppView>,
    window: &mut Window,
    images: &Entity<BoundedImageCache>,
    album: &CatalogAlbum,
    max_width: f32,
) -> AnyElement {
    let album_id = album.id;
    let album_name = album.name.clone();
    let album_cover = album.cover_url.clone();
    let key = format!("home-album-{}", album.id);
    let t = page_hover_t(&key, window, cx, 450);
    let _view = cx.entity();
    let foreground = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let color = cover_color(album.id);
    let mark = cover_mark(&album.name, '♪');
    let fallback = {
        let mark = mark.clone();
        move || {
            div()
                .w_full()
                .h_full()
                .rounded(px(13.0))
                .flex()
                .items_center()
                .justify_center()
                .bg(color)
                .text_size(m::text_px(32.0))
                .font_weight(FontWeight(750.0))
                .text_color(m::cover_white())
                .child(mark.clone())
                .into_any_element()
        }
    };
    // 封面作为普通子节点参与布局，圆角裁剪由外层 overflow_hidden 统一完成。
    let artwork: AnyElement = match album.cover_url.as_str() {
        "" => fallback(),
        url => img(crate::app::image_url::card(url))
            .image_cache(images)
            .id(("home-album-cover", album.id))
            .w_full()
            .h_full()
            .rounded(px(13.0))
            .object_fit(ObjectFit::Cover)
            .with_fallback(fallback)
            .into_any_element(),
    };

    div()
        .id(ElementId::NamedInteger("home-album".into(), album.id))
        .mt(px(-2.0 * t))
        .opacity(1.0 - 0.1 * t)
        .flex_1()
        .min_w_0()
        .max_w(px(max_width))
        .v_flex()
        .cursor_pointer()
        .active(|style| style.opacity(0.78))
        .on_hover(page_hover(&key))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.go_to_view(
                NavPage::Playlist,
                Some(CollectionRef::album(
                    album_id,
                    album_name.clone(),
                    album_cover.clone(),
                )),
                cx,
            );
        }))
        .child(
            div()
                .relative()
                .w_full()
                .aspect_ratio(1.0)
                .overflow_hidden()
                .rounded(px(13.0))
                .bg(color)
                .child(artwork),
        )
        .child(
            div()
                .mt(px(10.0))
                .w_full()
                .truncate()
                .text_size(m::text_px(12.0))
                .font_weight(FontWeight(650.0))
                .text_color(foreground)
                .child(album.name.clone()),
        )
        .child(
            div()
                .mt(px(4.0))
                .w_full()
                .truncate()
                .text_size(m::text_px(11.0))
                .text_color(muted)
                .child(album.artist.clone()),
        )
        .into_any_element()
}

impl AppView {
    /// 未登录时的首页分支：只保留引导与探索入口，不加载账号数据。
    pub(super) fn render_signed_out_home_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let restoring = self.auth_state == AuthState::Restoring;
        let explore = soft_button(cx, window, "home-guest-explore", &t!("home.explore_music"))
            .on_click(
            cx.listener(|this, _, _, cx| {
                this.go_to_view(NavPage::Discover, None, cx);
            }),
        );
        let sign_in = primary_button(cx, window, "home-guest-sign-in", &t!("auth.sign_in"))
            .w_full()
            .h(px(40.0))
            .mt(px(4.0))
            .rounded(px(10.0))
            .text_size(m::text_px(12.0))
            .on_click(cx.listener(|this, _, _, cx| this.open_sign_in(cx)));

        div()
            .v_flex()
            .w_full()
            .child(heading(
                cx,
                layout,
                None,
                &t!("nav.home"),
                None,
                Some(explore.into_any_element()),
            ))
            .child(
                div()
                    .w_full()
                    .mb(px(37.0))
                    .p(px(if layout.small { 28.0 } else { 44.0 }))
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_center()
                    .gap(px(14.0))
                    .child(
                        div()
                            .w(px(72.0))
                            .h(px(72.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(18.0))
                            .bg(m::blue_soft())
                            .text_color(m::blue())
                            .text_size(m::text_px(30.0))
                            .font_weight(FontWeight(650.0))
                            .child("♫"),
                    )
                    .child(
                        div()
                            .mt(px(6.0))
                            .text_size(m::text_px(23.0))
                            .line_height(m::line_px(28.0))
                            .font_weight(FontWeight(680.0))
                            .child(if restoring {
                                t!("home.restoring")
                            } else {
                                t!("home.starts_here")
                            }),
                    )
                    .child(
                        div()
                            .max_w(px(420.0))
                            .text_size(m::text_px(13.0))
                            .line_height(m::line_px(19.0))
                            .text_color(cx.theme().muted_foreground)
                            .child(if restoring {
                                t!("home.verifying")
                            } else {
                                t!("home.sign_in_hint")
                            }),
                    )
                    .child(div().mt(px(10.0)).w(px(160.0)).child(sign_in))
                    .child(
                        div()
                            .mt(px(2.0))
                            .text_size(m::text_px(11.0))
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("home.guest_hint")),
                    ),
            )
    }

    pub(super) fn render_home_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let explore = soft_button(cx, window, "home-explore", &t!("home.explore_music"))
            .on_click(
            cx.listener(|this, _, _, cx| {
                this.go_to_view(NavPage::Discover, None, cx);
            }),
        );
        let actions = h_flex().items_center().child(explore.into_any_element());
        let see_all =
            link_button(cx, "home-see-all", &t!("common.see_all")).on_click(cx.listener(|this, _, _, cx| {
                this.go_to_view(NavPage::RecentlyPlayed, None, cx);
            }));
        let view_albums = link_button(cx, "home-view-albums", &t!("home.view_albums"))
            .on_click(cx.listener(
            |this, _, _, cx| {
                this.go_to_view(NavPage::Albums, None, cx);
            },
        ));

        let welcome_title = match (&self.home_user, &self.home_user_state) {
            (Some(profile), HomeLoadState::Ready | HomeLoadState::Loading) => {
                t!("home.welcome_back_name", name = profile.nickname).to_string()
            }
            _ => t!("home.welcome_back").to_string(),
        };
        let welcome_detail = match &self.home_user_state {
            HomeLoadState::Failed(error) => error.clone(),
            HomeLoadState::Ready if self.home_user.is_none() => {
                t!("home.personalize_hint").to_string()
            }
            _ => t!("home.pick_up_hint").to_string(),
        };
        let avatar: AnyElement = match &self.home_user {
            Some(profile) if !profile.avatar_url.is_empty() => {
                let mark = cover_mark(&profile.nickname, '♪');
                img(crate::app::image_url::avatar(&profile.avatar_url))
                    .image_cache(&self.images)
                    .id(("home-avatar", profile.uid))
                    .w(px(66.0))
                    .h(px(66.0))
                    .rounded(px(16.0))
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(move || symbol_square(66.0, &mark).into_any_element())
                    .into_any_element()
            }
            _ => symbol_square(66.0, "♫").into_any_element(),
        };

        // 网格按行虚拟化：接口数据即使超量，也只为可见行创建卡片元素。
        let recent_columns = layout.quick_columns.max(1);
        let recent_rows = (self.home_recent.len() + recent_columns - 1) / recent_columns;
        let recent_row_height = px(64.0 + 14.0);
        let recent_scroll = self.home_recent_scroll.clone();
        let recent_grid = virtual_rows(
            cx,
            &self.smooth_scroll,
            VirtualListSpec {
                id: "home-recent-grid",
                scroll: recent_scroll,
                row_height: recent_row_height,
                rows: recent_rows,
                height: virtual_grid_height(window, recent_rows, recent_row_height),
            },
            move |this, visible_range: Range<usize>, window, cx| {
                this.home_recent
                    .chunks(recent_columns)
                    .enumerate()
                    .filter(|(index, _)| visible_range.contains(index))
                    .map(|(_, chunk)| {
                        h_flex()
                            .w_full()
                            .gap(px(12.0))
                            .children(
                                chunk
                                    .iter()
                                    .map(|song| recent_song_tile(cx, window, &this.images, song)),
                            )
                            .into_any_element()
                    })
                    .collect()
            },
        );
        let recent_content = home_section_content(
            cx,
            &self.home_recent_state,
            &t!("common.loading_recent"),
            ContentEmpty {
                glyph: "♪",
                title: &t!("home.no_recent"),
                detail: &t!("home.no_recent_hint"),
                action: None,
            },
            "home-recent-retry",
            recent_rows == 0,
            ContentSkeleton::Songs {
                rows: 3,
                small: false,
            },
            recent_grid,
        );

        let album_columns = layout.album_columns.max(1);
        let card_width = layout.card_width();
        let album_rows = (self.home_albums.len() + album_columns - 1) / album_columns;
        let album_row_height = px(card_width + 46.0 + 19.0);
        let album_scroll = self.home_album_scroll.clone();
        let album_grid = virtual_rows(
            cx,
            &self.smooth_scroll,
            VirtualListSpec {
                id: "home-album-grid",
                scroll: album_scroll,
                row_height: album_row_height,
                rows: album_rows,
                height: virtual_grid_height(window, album_rows, album_row_height),
            },
            move |this, visible_range: Range<usize>, window, cx| {
                this.home_albums
                    .chunks(album_columns)
                    .enumerate()
                    .filter(|(index, _)| visible_range.contains(index))
                    .map(|(_, chunk)| {
                        h_flex()
                            .w_full()
                            .gap(px(19.0))
                            .children(chunk.iter().map(|album| {
                                home_album_card(cx, window, &this.images, album, card_width)
                            }))
                            .into_any_element()
                    })
                    .collect()
            },
        );
        let album_content = home_section_content(
            cx,
            &self.home_albums_state,
            &t!("home.loading_albums"),
            ContentEmpty {
                glyph: "◉",
                title: &t!("home.no_albums"),
                detail: &t!("home.no_albums_hint"),
                action: None,
            },
            "home-albums-retry",
            album_rows == 0,
            ContentSkeleton::Grid {
                cards: 3,
                columns: layout.album_columns,
            },
            album_grid,
        );

        div()
            .v_flex()
            .w_full()
            .gap(px(0.0))
            .child(heading(
                cx,
                layout,
                None,
                &t!("nav.home"),
                None,
                Some(actions.into_any_element()),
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
                                    .child(welcome_title),
                            )
                            .child(
                                div()
                                    .mt(px(6.0))
                                    .text_size(m::text_px(12.0))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(welcome_detail),
                            ),
                    )
                    .child(avatar),
            )
            .child(
                div()
                    .mb(px(37.0))
                    .v_flex()
                    .gap(px(14.0))
                    .child(section_heading(
                        &t!("nav.recent"),
                        Some(see_all.into_any_element()),
                    ))
                    .child(recent_content),
            )
            .child(
                div()
                    .mb(px(37.0))
                    .v_flex()
                    .child(section_heading(
                        &t!("home.library_albums"),
                        Some(view_albums.into_any_element()),
                    ))
                    .child(album_content),
            )
    }
}
