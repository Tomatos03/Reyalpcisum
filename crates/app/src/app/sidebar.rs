//! 左侧导航栏：Library / Explore / Playlists 三组入口与新建歌单。
//!
//! 三个计数分别来自最近播放、收藏专辑与喜欢列表接口；
//! 歌单列表来自用户歌单接口（`self.playlists`）。

use std::time::Duration;

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::{h_flex, transition, Easing, StyledExt as _, Transition};
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, Context, ElementId, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
};

use super::metrics as m;
use super::metrics::sp as px;
use super::motion::set_hovered;
use super::state::{CollectionKind, CollectionRef, NavPage};
use super::window_rounding;
use super::AppView;

/// 参考 HTML `.nav-item`：背景 / 文字色 320ms 缓动。
const NAV_MOTION: Duration = Duration::from_millis(320);

fn nav_ease() -> Easing {
    Easing::CubicBezier {
        x1: 0.25,
        y1: 0.1,
        x2: 0.25,
        y2: 1.0,
    }
}

fn transparent() -> gpui::Hsla {
    m::alpha(0x00000000)
}

/// 数量为 0 时隐藏徽标，不展示扎眼的「0」。
fn count_badge(count: usize) -> Option<String> {
    (count > 0).then(|| count.to_string())
}

impl AppView {
    pub(super) fn render_sidebar(
        &self,
        layout: &m::Layout,
        expanded: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // 动画结束时宽度才到 76，此时才真正移除文字节点；过渡期间靠透明度淡化。
        let compact = layout.sidebar_width <= 76.0;
        // 专辑详情借用了 Playlist 视图状态，侧边栏仍然属于 Albums。
        let showing_album =
            self.nav == NavPage::Playlist && self.playlist_kind == CollectionKind::Album;
        let library = div()
            .v_flex()
            .when(!compact, |el| {
                el.child(section_label("library", t!("nav.library"), expanded))
            })
            .child(nav_item(
                cx,
                window,
                "sidebar-home".to_string(),
                t!("nav.home").to_string(),
                IconName::House,
                None,
                self.nav == NavPage::Home,
                crate::app::motion::hovered_page("sidebar-home"),
                NavPage::Home,
                None,
                compact,
                expanded,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-songs".to_string(),
                t!("nav.songs").to_string(),
                IconName::Music2,
                count_badge(self.library_songs.len()),
                self.nav == NavPage::Songs,
                crate::app::motion::hovered_page("sidebar-songs"),
                NavPage::Songs,
                None,
                compact,
                expanded,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-recent".to_string(),
                t!("nav.recent").to_string(),
                IconName::ListMusic,
                count_badge(self.library_songs.len()),
                self.nav == NavPage::RecentlyPlayed,
                crate::app::motion::hovered_page("sidebar-recent"),
                NavPage::RecentlyPlayed,
                None,
                compact,
                expanded,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-albums".to_string(),
                t!("nav.albums").to_string(),
                IconName::Disc3,
                count_badge(self.library_albums.len()),
                self.nav == NavPage::Albums || showing_album,
                crate::app::motion::hovered_page("sidebar-albums"),
                NavPage::Albums,
                None,
                compact,
                expanded,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-favorites".to_string(),
                t!("nav.favorites").to_string(),
                IconName::Heart,
                count_badge(self.liked_song_ids.len()),
                self.nav == NavPage::Favorites,
                crate::app::motion::hovered_page("sidebar-favorites"),
                NavPage::Favorites,
                None,
                compact,
                expanded,
            ));

        let explore = div()
            .v_flex()
            .when(!compact, |el| {
                el.child(section_label("explore", t!("nav.explore"), expanded))
            })
            .child(nav_item(
                cx,
                window,
                "sidebar-discover".to_string(),
                t!("nav.discover").to_string(),
                IconName::Compass,
                None,
                self.nav == NavPage::Discover,
                crate::app::motion::hovered_page("sidebar-discover"),
                NavPage::Discover,
                None,
                compact,
                expanded,
            ));

        // 分组标题固定在滚动区上方，只有歌单条目参与滚动。
        let playlists_label = div().v_flex().when(!compact, |el| {
            el.child(section_label("playlists", t!("nav.playlists"), expanded))
        });
        let mut playlists = div().v_flex();
        // 歌单项完全由用户歌单接口提供；详情按 ID 请求，名字只用于展示。
        for playlist in &self.playlists {
            let name = &playlist.name;
            let active = !showing_album
                && self.nav == NavPage::Playlist
                && self.playlist_id == Some(playlist.id);
            let icon = match name.as_str() {
                "Recently Played" => IconName::ListMusic,
                "Chill" => IconName::Disc,
                "Focus" => IconName::Focus,
                _ => IconName::ListMusic,
            };
            let key = format!("sidebar-playlist-{name}");
            let hovered = crate::app::motion::hovered_page(key.as_str());
            playlists = playlists.child(nav_item(
                cx,
                window,
                key,
                name.clone(),
                icon,
                None,
                active,
                hovered,
                NavPage::Playlist,
                Some(CollectionRef::playlist(
                    playlist.id,
                    playlist.name.clone(),
                    playlist.cover_url.clone(),
                )),
                compact,
                expanded,
            ));
        }

        div()
            .w(px(layout.sidebar_width))
            .h_full()
            .relative()
            .flex_shrink_0()
            .v_flex()
            .bg(m::sidebar())
            .when(!layout.fullscreen, |el| {
                el.rounded_bl(window_rounding::radius())
            })
            .pt(px(15.0))
            .px(px(9.0 + 5.0 * expanded))
            .pb(px(60.0 - 43.0 * expanded))
            .text_color(cx.theme().foreground)
            .child(library)
            .child(drag_spacer("sidebar-gap-library", 25.0))
            .child(explore)
            .child(drag_spacer("sidebar-gap-explore", 25.0))
            .child(playlists_label)
            // 歌单过多时只滚动列表，不移动底部按钮；滚动条隐藏以保持简洁。
            .child(
                div()
                    .id("sidebar-playlists-scroll")
                    .v_flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .scrollbar_width(px(0.0))
                    .child(playlists),
            )
            // 创建歌单属于账号能力；游客侧边栏不展示这个入口。
            .when(self.auth_state.is_signed_in(), |el| {
                el.child(create_playlist_button(
                    window,
                    cx,
                    compact,
                    expanded,
                    crate::app::motion::hovered_page("sidebar-create-playlist"),
                ))
            })
            .child(div().h(px(12.0)).id("sidebar-bottom-drag").on_mouse_down(
                MouseButton::Left,
                |_, window, _| {
                    window.start_window_move();
                },
            ))
    }
}

fn drag_spacer(id: &'static str, height: f32) -> impl IntoElement {
    div()
        .w_full()
        .h(px(height))
        .id(id)
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.start_window_move();
        })
}

/// 分组标题：元素 ID 用稳定的英文 key，文案按当前语言解析。
fn section_label(
    key: &'static str,
    label: impl Into<gpui::SharedString>,
    opacity: f32,
) -> impl IntoElement {
    div()
        .id(format!("sidebar-label-{}", key))
        .opacity(opacity)
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.start_window_move();
        })
        .px(px(12.0))
        .mb(px(8.0))
        .text_size(m::text_px(10.0))
        .font_weight(FontWeight(700.0))
        .text_color(m::muted())
        .child(label.into())
}

fn create_playlist_button(
    window: &mut Window,
    cx: &mut Context<AppView>,
    compact: bool,
    expanded: f32,
    hovered: bool,
) -> impl IntoElement {
    let hover_t = transition(
        "sidebar-create-playlist-hover",
        if hovered { 1.0_f32 } else { 0.0 },
        Transition::new(NAV_MOTION).easing(nav_ease()),
        window,
        cx,
    );
    let fg = m::mix(m::secondary(), m::text(), hover_t);
    let bg = m::mix(transparent(), m::hover_black(), hover_t);
    let _view = cx.entity();
    div()
        .id("sidebar-new-playlist")
        .cursor_pointer()
        .w_full()
        .h(px(38.0))
        .mt(px(10.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .when(!compact, |el| el.justify_start().gap(px(10.0)))
        .px(px(12.0 * expanded))
        .rounded(px(10.0))
        .text_size(m::text_px(13.0))
        .text_color(fg)
        .bg(bg)
        .active(|style| style.opacity(0.92))
        .on_hover(move |hovered, window, cx| {
            set_hovered(cx, "sidebar-create-playlist", *hovered);
            window.refresh();
        })
        .on_click(cx.listener(|this, _, window, cx| {
            this.open_create_playlist(window, cx);
        }))
        .child(
            Icon::new(IconName::Plus)
                .w(px(16.0))
                .h(px(16.0))
                .flex_shrink_0()
                .text_color(fg),
        )
        .when(!compact, |el| {
            el.child(div().opacity(expanded).child(t!("playlist.new")))
        })
}

fn nav_item(
    cx: &mut Context<AppView>,
    window: &mut Window,
    key: String,
    label: String,
    icon: IconName,
    count: Option<String>,
    active: bool,
    hovered: bool,
    page: NavPage,
    playlist: Option<CollectionRef>,
    compact: bool,
    expanded: f32,
) -> impl IntoElement {
    let label = SharedString::from(label);
    let active_t = transition(
        format!("sidebar-nav-active-{key}"),
        if active { 1.0_f32 } else { 0.0 },
        Transition::new(NAV_MOTION).easing(nav_ease()),
        window,
        cx,
    );
    let hover_t = transition(
        format!("sidebar-nav-hover-{key}"),
        if hovered { 1.0_f32 } else { 0.0 },
        Transition::new(NAV_MOTION).easing(nav_ease()),
        window,
        cx,
    );
    let bg = m::mix(
        m::mix(transparent(), m::hover_black(), hover_t),
        m::blue_soft(),
        active_t,
    );
    let fg = m::mix(
        m::mix(m::secondary(), m::text(), hover_t),
        m::blue(),
        active_t,
    );
    // 数字徽标和文字使用同一套选中/悬停过渡：选中时一起变蓝，
    // 否则会出现背景已高亮但数字仍是灰色的情况。
    let count_fg = m::mix(m::mix(m::muted(), m::text(), hover_t), m::blue(), active_t);
    let _view = cx.entity();
    let hover_key = key.clone();
    div()
        .id(ElementId::Name(key.into()))
        .cursor_pointer()
        .w_full()
        .h(px(38.0))
        .my(px(2.0))
        .flex()
        .items_center()
        .justify_center()
        .when(!compact, |el| el.justify_start())
        .px(px(12.0))
        .rounded(px(10.0))
        .text_left()
        .text_size(m::text_px(13.0))
        .font_weight(if active {
            FontWeight(700.0)
        } else {
            FontWeight::NORMAL
        })
        .text_color(fg)
        .bg(bg)
        .active(|style| style.opacity(0.9))
        .on_hover(move |hovered, window, cx| {
            let key = hover_key.clone();
            set_hovered(cx, key.as_str(), *hovered);
            window.refresh();
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.go_to_view(page, playlist.clone(), cx);
        }))
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .text_color(fg)
                .when(compact, |row| row.justify_center())
                .gap(px(11.0))
                .child(
                    Icon::new(icon)
                        .w(px(16.0))
                        .h(px(16.0))
                        .flex_shrink_0()
                        .text_color(fg),
                )
                .when(!compact, |row| {
                    row.child(
                        div()
                            .truncate()
                            .text_color(fg)
                            .opacity(expanded)
                            .child(label.clone()),
                    )
                })
                .when_some((!compact).then_some(count).flatten(), |row, value| {
                    row.ml_auto()
                        .text_size(m::text_px(10.0))
                        .text_color(count_fg)
                        .opacity(expanded)
                        .child(value)
                }),
        )
}
