//! 顶部标题栏：左侧品牌单元格延续侧栏底色，右侧是搜索框、账户与窗口控件。

use gpui::assets::IconName;
use gpui::base::{h_flex, transition, Disableable as _, Easing, StyledExt as _, Transition};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::input::Input;
use gpui::component::tooltip::Tooltip;
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;

use std::time::Duration;

use gpui::{
    div, AnyElement, BoxShadow, Context, Focusable as _, FontWeight, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, StatefulInteractiveElement as _, Styled as _,
    Window,
};

use super::metrics as m;
use super::metrics::sp as px;
use super::motion::{motion, set_hovered};
use super::state::NavPage;
use super::window_rounding;
use super::AppView;

impl AppView {
    pub(super) fn render_titlebar(
        &self,
        layout: &m::Layout,
        immersive: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // 标题栏品牌沿用应用名与托盘同款主题波形；直接绘制避免位图/矢量资源的缩放裁切。
        let brand_bar = cx.theme().foreground;
        let brand_accent = cx.theme().primary;
        let brand_icon = div()
            .relative()
            .w(px(27.0))
            .h(px(27.0))
            .flex_shrink_0()
            .child(
                div()
                    .absolute()
                    .left(px(4.0))
                    .top(px(8.0))
                    .w(px(5.0))
                    .h(px(12.0))
                    .rounded_full()
                    .bg(brand_bar),
            )
            .child(
                div()
                    .absolute()
                    .left(px(11.0))
                    .top(px(4.0))
                    .w(px(5.0))
                    .h(px(19.0))
                    .rounded_full()
                    .bg(brand_accent),
            )
            .child(
                div()
                    .absolute()
                    .left(px(18.0))
                    .top(px(8.0))
                    .w(px(5.0))
                    .h(px(12.0))
                    .rounded_full()
                    .bg(brand_bar),
            );
        let brand = h_flex()
            .h_full()
            .w(px(layout.sidebar_width))
            .flex_shrink_0()
            .items_center()
            .gap(px(10.0))
            .when(layout.sidebar_width > 100.0, |el| el.px(px(22.0)))
            .when(layout.sidebar_width <= 100.0, |el| el.justify_center())
            .bg(m::sidebar())
            .when(!layout.fullscreen, |el| {
                el.rounded_tl(window_rounding::radius())
            })
            .child(brand_icon)
            .when(layout.sidebar_width > 100.0, |el| {
                el.child(
                    div()
                        .truncate()
                        .text_size(m::text_px(14.0))
                        .font_weight(FontWeight(650.0))
                        .text_color(cx.theme().foreground)
                        .child(crate::APP_NAME),
                )
            })
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            });

        // 搜索框在整条标题栏上居中，宽度上限与参考 HTML 一致。
        let compact = layout.titlebar_height <= 50.0;
        let search_width = if compact {
            (layout.width - 285.0).max(0.0)
        } else if layout.sidebar_width <= 76.0 {
            (layout.width * 0.4).min(300.0)
        } else {
            (layout.width * 0.34).min(340.0)
        };
        let search_left = if compact {
            168.0
        } else {
            (layout.width - search_width) / 2.0
        };

        let has_value = !self.query.read(cx).value().is_empty();
        let user_menu_open = self.user_menu_open;
        let signed_in = self.auth_state.is_signed_in();
        let user_name = if signed_in {
            self.home_user
                .as_ref()
                .filter(|profile| !profile.nickname.is_empty())
                .map(|profile| profile.nickname.clone())
                .unwrap_or_else(|| "Music User".to_string())
        } else {
            "Not signed in".to_string()
        };
        let auth_label = if signed_in { "Sign out" } else { "Sign in" };
        let auth_icon = if signed_in {
            IconName::LogOut
        } else {
            IconName::LogIn
        };
        let focused = self.query.read(cx).focus_handle(cx).is_focused(window);
        let icon_color = if focused || has_value {
            m::blue()
        } else {
            m::muted()
        };
        // 参考稿 .global-search / .global-search-clear 均为 300ms。
        let search_t = transition(
            "titlebar-search-focus",
            if focused { 1.0_f32 } else { 0.0 },
            motion(300),
            window,
            cx,
        );
        let clear_hovered = self.hovered_page.as_deref() == Some("titlebar-search-clear");
        let clear_t = transition(
            "titlebar-search-clear-hover",
            if clear_hovered { 1.0_f32 } else { 0.0 },
            motion(300),
            window,
            cx,
        );
        let clear_view = cx.entity();

        let clear_button = div()
            .id("titlebar-search-clear")
            .w(px(17.0))
            .h(px(17.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(m::mix(m::search_clear(), m::search_clear_hover(), clear_t))
            .active(|style| style.bg(m::color(0x7F7F85)))
            .child(
                Icon::new(IconName::Close)
                    .w(px(10.0))
                    .h(px(10.0))
                    .text_color(m::search_clear_foreground()),
            )
            .on_hover(move |hovered, _, cx| {
                set_hovered(&clear_view, cx, "titlebar-search-clear", *hovered)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.query.update(cx, |state, cx| {
                        state.set_value("", window, cx);
                        state.focus(window, cx);
                    });
                    cx.notify();
                }),
            );

        let search: AnyElement = div()
            .absolute()
            .left(px(search_left))
            .top(px((layout.titlebar_height - 34.0) / 2.0))
            .w(px(search_width))
            .h(px(34.0))
            .h_flex()
            .items_center()
            .gap(px(9.0))
            .px(px(11.0))
            .rounded(px(10.0))
            .border_1()
            .border_color(m::mix(m::alpha(0x00000000), m::focus_ring(), search_t))
            .bg(m::mix(m::hover_black(), m::surface_raised(), search_t))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    // 点击搜索框自身不应触发根视图的“外部点击失焦”。
                    cx.stop_propagation();
                    this.close_user_menu(cx);
                    this.query.update(cx, |state, cx| state.focus(window, cx));
                }),
            )
            .child(
                Icon::new(IconName::Search)
                    .w(px(14.0))
                    .h(px(14.0))
                    .flex_shrink_0()
                    .text_color(icon_color),
            )
            .child(
                Input::new(&self.query)
                    .id("titlebar-search")
                    .aria_label("Search music")
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .text_size(m::text_px(12.0))
                    .text_color(cx.theme().foreground)
                    .pl(px(0.0))
                    .pr(px(0.0)),
            )
            .when(has_value, |el| el.child(clear_button))
            .into_any_element();

        // 菜单挂在用户容器上，而不是按钮内部：按钮只负责进入账户页。
        let user_menu = div()
            .absolute()
            .top(px(52.0))
            .right(px(0.0))
            .w(px(196.0))
            .v_flex()
            .p(px(6.0))
            .gap(px(2.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(m::border_black())
            .bg(m::surface_raised())
            .shadow(vec![
                BoxShadow::new(px(0.0), px(4.0), m::alpha(0x00000014)).blur_radius(px(12.0))
            ])
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // 未登录时不显示任何账户资料，只给一句可操作的引导。
            .child(
                div()
                    .px(px(10.0))
                    .pt(px(6.0))
                    .pb(px(8.0))
                    .v_flex()
                    .gap(px(3.0))
                    .child(
                        div()
                            .text_size(m::text_px(12.0))
                            .font_weight(FontWeight(650.0))
                            .child(user_name.clone()),
                    )
                    .child(
                        div()
                            .text_size(m::text_px(10.0))
                            .line_height(m::line_px(14.0))
                            .text_color(cx.theme().muted_foreground)
                            .child(if signed_in {
                                "Manage your account and playback."
                            } else {
                                "Sign in to sync your library."
                            }),
                    ),
            )
            .child(
                div()
                    .h(px(1.0))
                    .mx(px(6.0))
                    .my(px(4.0))
                    .bg(m::border_black()),
            )
            .child(
                div()
                    .id("user-menu-auth")
                    .cursor_pointer()
                    .h(px(32.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .text_size(m::text_px(11.0))
                    .text_color(m::text())
                    .hover(|style| style.bg(m::hover_black()))
                    .active(|style| style.bg(m::active_black()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        if this.auth_state.is_signed_in() {
                            this.open_logout_confirm(cx);
                        } else {
                            this.open_sign_in(cx);
                        }
                    }))
                    .child(
                        Icon::new(auth_icon)
                            .w(px(14.0))
                            .h(px(14.0))
                            .text_color(m::secondary()),
                    )
                    .child(auth_label),
            )
            .child(
                div()
                    .h(px(1.0))
                    .mx(px(6.0))
                    .my(px(4.0))
                    .bg(m::border_black()),
            )
            .child(
                div()
                    .id("user-menu-settings")
                    .cursor_pointer()
                    .h(px(32.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .text_size(m::text_px(11.0))
                    .text_color(m::text())
                    .hover(|style| style.bg(m::hover_black()))
                    .active(|style| style.bg(m::active_black()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.close_user_menu(cx);
                        this.go_to_view(NavPage::Profile, None, cx);
                    }))
                    .child(
                        Icon::new(IconName::Settings)
                            .w(px(14.0))
                            .h(px(14.0))
                            .text_color(m::secondary()),
                    )
                    .child("Settings"),
            );

        // 参考稿 .user-button 背景 300ms。
        let user_hovered = self.hovered_page.as_deref() == Some("titlebar-user");
        let user_t = transition(
            "titlebar-user-hover",
            if user_hovered { 1.0_f32 } else { 0.0 },
            motion(300),
            window,
            cx,
        );
        let user_bg = m::mix(cx.theme().transparent, m::hover_black(), user_t);
        let user_view = cx.entity();
        let chevron_view = cx.entity();

        let user_button = div()
            .id("titlebar-user")
            .h(px(46.0))
            .flex()
            .items_center()
            .flex_shrink_0()
            .rounded(px(10.0))
            .pl(px(8.0))
            .pr(px(6.0))
            .py(px(3.0))
            .gap(px(if layout.sidebar_width <= 76.0 {
                2.0
            } else {
                8.0
            }))
            .bg(user_bg)
            .on_hover(move |hovered, _, cx| set_hovered(&user_view, cx, "titlebar-user", *hovered))
            .active(|style| style.bg(m::active_black()))
            .child(
                div()
                    .w(px(29.0))
                    .h(px(29.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(m::user_avatar())
                    .text_size(m::text_px(10.0))
                    .font_weight(FontWeight(700.0))
                    .text_color(m::user_avatar_foreground())
                    .child(if signed_in {
                        "MU".into_any_element()
                    } else {
                        Icon::new(IconName::User)
                            .w(px(15.0))
                            .h(px(15.0))
                            .text_color(m::user_avatar_foreground())
                            .into_any_element()
                    }),
            )
            .when(layout.titlebar_height > 50.0, |el| {
                el.child(
                    div().v_flex().flex_shrink_0().text_left().child(
                        div()
                            .text_size(m::text_px(11.0))
                            .line_height(m::line_px(11.0))
                            .font_weight(FontWeight(650.0))
                            .child(user_name.clone()),
                    ),
                )
            })
            .child(
                div()
                    .id("titlebar-user-menu-toggle")
                    .w(px(22.0))
                    .h(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .rounded(px(7.0))
                    // 参考稿 `.user-chevron` 的 2px 左间距；用负 margin 抵消通用 gap。
                    .when(layout.titlebar_height > 50.0, |el| el.ml(px(-6.0)))
                    .bg(user_bg)
                    .on_hover(move |hovered, _, cx| {
                        set_hovered(&chevron_view, cx, "titlebar-user", *hovered)
                    })
                    .active(|style| style.bg(m::active_black()))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_user_menu(cx);
                    }))
                    .child(
                        Icon::new(if user_menu_open {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .w(px(11.0))
                        .h(px(11.0))
                        .text_color(m::muted()),
                    ),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.go_to_view(NavPage::Profile, None, cx);
            }));

        let user_container = div()
            .relative()
            .flex_shrink_0()
            .child(user_button)
            .when(user_menu_open, |el| el.child(user_menu));

        let mut history_button = |id: &'static str,
                                  icon: IconName,
                                  tooltip: &'static str,
                                  available: bool,
                                  delta: isize| {
            // 参考稿 .history-button 背景/颜色 240ms；禁用的方向键不参与悬停。
            let hovered = self.hovered_page.as_deref() == Some(id);
            let t = if available {
                transition(
                    format!("titlebar-history-hover-{id}"),
                    if hovered { 1.0_f32 } else { 0.0 },
                    motion(240),
                    window,
                    cx,
                )
            } else {
                0.0
            };
            let fg = m::mix(
                if available {
                    m::secondary()
                } else {
                    m::muted()
                },
                m::text(),
                t,
            );
            let bg = m::mix(m::alpha(0x00000000), m::hover_black(), t);
            let variant = ButtonCustomVariant::new(cx)
                .color(bg)
                .foreground(fg)
                .hover(bg)
                .active(m::active_black())
                .shadow(false);
            Button::new(id)
                .custom(variant)
                .w(px(30.0))
                .h(px(30.0))
                .rounded(px(9.0))
                .tooltip(tooltip)
                .icon(Icon::new(icon).w(px(16.0)).h(px(16.0)))
                .disabled(!available)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.step_history(delta, cx);
                }))
        };

        let nav_history = h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(4.0))
            .child(history_button(
                "titlebar-history-back",
                IconName::ArrowLeft,
                "Back",
                self.history_back_available(),
                -1,
            ))
            .child(history_button(
                "titlebar-history-forward",
                IconName::ArrowRight,
                "Forward",
                self.history_forward_available(),
                1,
            ));

        let control_row = h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(3.0))
            .child(window_control(
                WindowControl::Minimize,
                self.hovered_control.as_deref() == Some("minimize"),
                window,
                cx,
            ))
            .child(window_control(
                WindowControl::Zoom,
                self.hovered_control.as_deref() == Some("zoom"),
                window,
                cx,
            ))
            .child(window_control(
                WindowControl::Close,
                self.hovered_control.as_deref() == Some("close"),
                window,
                cx,
            ));

        div()
            .relative()
            .flex()
            .items_center()
            .h(px(layout.titlebar_height))
            .w_full()
            .flex_shrink_0()
            .bg(cx.theme().background)
            // 沉浸页完全展开时整体透明：避免覆盖层圆角的抗锯齿叠在浅色标题栏上。
            .when(immersive, |el| el.opacity(0.0))
            .text_color(cx.theme().foreground)
            .when(!layout.fullscreen, |el| {
                el.rounded_tl(window_rounding::radius())
                    .rounded_tr(window_rounding::radius())
            })
            .child(brand)
            .child(
                h_flex()
                    .flex_1()
                    .h_full()
                    .min_w_0()
                    .items_center()
                    .justify_end()
                    .gap(px(14.0))
                    .pl(px(20.0))
                    .pr(px(13.0))
                    .when(!layout.fullscreen, |el| {
                        el.rounded_tr(window_rounding::radius())
                    })
                    .child(nav_history)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .id("titlebar-main-drag")
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.start_window_move();
                            }),
                    )
                    .when(layout.titlebar_height > 50.0, |row| row.child(user_container))
                    .child(control_row),
            )
            .child(search)
    }
}

/// 标题栏右侧的窗口控件：对应 HTML `.window-control`（240ms 背景 / 颜色过渡）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowControl {
    Minimize,
    Zoom,
    Close,
}

impl WindowControl {
    fn key(self) -> &'static str {
        match self {
            Self::Minimize => "minimize",
            Self::Zoom => "zoom",
            Self::Close => "close",
        }
    }

    fn tooltip(self, fullscreen: bool) -> &'static str {
        match self {
            Self::Minimize => "Minimize",
            Self::Zoom => {
                if fullscreen {
                    "Restore"
                } else {
                    "Maximize"
                }
            }
            Self::Close => "Close",
        }
    }
}

/// 参考 HTML：过渡 240ms，关闭键悬停变成红底白图标。
const WINDOW_MOTION: Duration = Duration::from_millis(240);

fn window_motion_ease() -> Easing {
    Easing::CubicBezier {
        x1: 0.25,
        y1: 0.1,
        x2: 0.25,
        y2: 1.0,
    }
}

fn window_control(
    kind: WindowControl,
    hovered: bool,
    window: &mut Window,
    cx: &mut Context<AppView>,
) -> AnyElement {
    let key = kind.key();
    let close = kind == WindowControl::Close;
    let fullscreen = window.is_fullscreen();
    let hover_t = transition(
        format!("titlebar-control-{key}-hover"),
        if hovered { 1.0_f32 } else { 0.0 },
        Transition::new(WINDOW_MOTION).easing(window_motion_ease()),
        window,
        cx,
    );
    let bg = m::mix(
        m::alpha(0x00000000),
        if close {
            m::close_hover()
        } else {
            m::hover_black()
        },
        hover_t,
    );
    let fg = m::mix(
        m::secondary(),
        if close { m::color(0xFFFFFF) } else { m::text() },
        hover_t,
    );
    let icon = match kind {
        WindowControl::Minimize => IconName::Minus,
        WindowControl::Zoom => {
            if fullscreen {
                IconName::Minimize2
            } else {
                IconName::Maximize2
            }
        }
        WindowControl::Close => IconName::Close,
    };
    let tooltip = kind.tooltip(fullscreen);
    let view = cx.entity();

    div()
        .id(format!("titlebar-control-{key}"))
        .cursor_pointer()
        .w(px(32.0))
        .h(px(31.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.0))
        .bg(bg)
        .active(move |style| {
            if close {
                style.bg(m::close_active())
            } else {
                style.opacity(0.62)
            }
        })
        .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
        .aria_label(tooltip)
        .on_hover(move |hovered, _, cx| {
            view.update(cx, |this, cx| {
                if *hovered {
                    if this.hovered_control.as_deref() != Some(key) {
                        this.hovered_control = Some(key.to_string());
                        cx.notify();
                    }
                } else if this.hovered_control.as_deref() == Some(key) {
                    this.hovered_control = None;
                    cx.notify();
                }
            });
        })
        .on_click(cx.listener(move |this, _, window, cx| match kind {
            WindowControl::Minimize => window.minimize_window(),
            WindowControl::Zoom => {
                window.toggle_fullscreen();
                cx.notify();
            }
            WindowControl::Close => this.request_close(window, cx),
        }))
        .child(Icon::new(icon).w(px(12.0)).h(px(12.0)).text_color(fg))
        .into_any_element()
}
