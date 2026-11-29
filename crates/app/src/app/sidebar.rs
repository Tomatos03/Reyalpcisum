//! 左侧导航栏：Library / Explore / Playlists 三组入口与新建歌单。

use std::time::Duration;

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
use super::state::NavPage;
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

impl AppView {
    pub(super) fn render_sidebar(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let compact = layout.sidebar_width <= 76.0;
        let library = div()
            .v_flex()
            .when(!compact, |el| el.child(section_label("Library")))
            .child(nav_item(
                cx,
                window,
                "sidebar-home".to_string(),
                "Home".to_string(),
                IconName::House,
                None,
                self.nav == NavPage::Home,
                self.hovered_nav.as_deref() == Some("sidebar-home"),
                NavPage::Home,
                None,
                compact,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-songs".to_string(),
                "Songs".to_string(),
                IconName::Music2,
                Some("128"),
                self.nav == NavPage::Songs,
                self.hovered_nav.as_deref() == Some("sidebar-songs"),
                NavPage::Songs,
                None,
                compact,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-albums".to_string(),
                "Albums".to_string(),
                IconName::Disc3,
                Some("24"),
                self.nav == NavPage::Albums,
                self.hovered_nav.as_deref() == Some("sidebar-albums"),
                NavPage::Albums,
                None,
                compact,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-favorites".to_string(),
                "My Likes".to_string(),
                IconName::Heart,
                Some("12"),
                self.nav == NavPage::Favorites,
                self.hovered_nav.as_deref() == Some("sidebar-favorites"),
                NavPage::Favorites,
                None,
                compact,
            ));

        let explore = div()
            .v_flex()
            .when(!compact, |el| el.child(section_label("Explore")))
            .child(nav_item(
                cx,
                window,
                "sidebar-discover".to_string(),
                "Discover".to_string(),
                IconName::Compass,
                None,
                self.nav == NavPage::Discover,
                self.hovered_nav.as_deref() == Some("sidebar-discover"),
                NavPage::Discover,
                None,
                compact,
            ));

        let mut playlists = div()
            .v_flex()
            .when(!compact, |el| el.child(section_label("Playlists")));
        for name in &self.playlists {
            let active = self.nav == NavPage::Playlist && self.playlist_name == *name;
            let icon = match name.as_str() {
                "Recently Played" => IconName::ListMusic,
                "Chill" => IconName::Disc,
                "Focus" => IconName::Focus,
                _ => IconName::ListMusic,
            };
            let key = format!("sidebar-playlist-{name}");
            let hovered = self.hovered_nav.as_deref() == Some(key.as_str());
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
                Some(name.clone()),
                compact,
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
            .px(px(if compact { 9.0 } else { 14.0 }))
            .pb(px(if compact { 60.0 } else { 17.0 }))
            .text_color(cx.theme().foreground)
            .child(library)
            .child(drag_spacer("sidebar-gap-library", 25.0))
            .child(explore)
            .child(drag_spacer("sidebar-gap-explore", 25.0))
            .child(playlists)
            .child(create_playlist_button(
                window,
                cx,
                compact,
                self.hovered_nav.as_deref() == Some("sidebar-create-playlist"),
            ))
            .child(div().flex_1().id("sidebar-bottom-drag").on_mouse_down(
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

fn section_label(label: &'static str) -> impl IntoElement {
    div()
        .id(format!("sidebar-label-{}", label))
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.start_window_move();
        })
        .px(px(12.0))
        .mb(px(8.0))
        .text_size(m::text_px(10.0))
        .font_weight(FontWeight(700.0))
        .text_color(m::muted())
        .child(label)
}

fn create_playlist_button(
    window: &mut Window,
    cx: &mut Context<AppView>,
    compact: bool,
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
    let view = cx.entity();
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
        .when(!compact, |el| el.justify_start().gap(px(10.0)).px(px(12.0)))
        .when(compact, |el| el.px(px(0.0)))
        .rounded(px(10.0))
        .text_size(m::text_px(13.0))
        .text_color(fg)
        .bg(bg)
        .active(|style| style.opacity(0.92))
        .on_hover(move |hovered, _, cx| {
            view.update(cx, |this, cx| {
                if *hovered {
                    if this.hovered_nav.as_deref() != Some("sidebar-create-playlist") {
                        this.hovered_nav = Some("sidebar-create-playlist".to_string());
                        cx.notify();
                    }
                } else if this.hovered_nav.as_deref() == Some("sidebar-create-playlist") {
                    this.hovered_nav = None;
                    cx.notify();
                }
            });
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
        .when(!compact, |el| el.child("New Playlist"))
}

fn nav_item(
    cx: &mut Context<AppView>,
    window: &mut Window,
    key: String,
    label: String,
    icon: IconName,
    count: Option<&'static str>,
    active: bool,
    hovered: bool,
    page: NavPage,
    playlist: Option<String>,
    compact: bool,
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
    let view = cx.entity();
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
        .on_hover(move |hovered, _, cx| {
            let key = hover_key.clone();
            view.update(cx, |this, cx| {
                if *hovered {
                    if this.hovered_nav.as_deref() != Some(key.as_str()) {
                        this.hovered_nav = Some(key);
                        cx.notify();
                    }
                } else if this.hovered_nav.as_deref() == Some(key.as_str()) {
                    this.hovered_nav = None;
                    cx.notify();
                }
            });
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.go_to_view(page, playlist.as_deref(), cx);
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
                    row.child(div().truncate().text_color(fg).child(label.clone()))
                })
                .when_some((!compact).then_some(count).flatten(), |row, value| {
                    row.ml_auto()
                        .text_size(m::text_px(10.0))
                        .text_color(count_fg)
                        .child(value)
                }),
        )
}
