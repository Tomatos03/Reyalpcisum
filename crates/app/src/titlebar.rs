//! 顶部标题栏：只覆盖内容右列，包含搜索框、导航历史、账户与窗口控件。
//!
//! 左侧品牌区已移入侧栏（`sidebar::render_brand`），标题栏不再包含它。

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::{h_flex, transition, Disableable as _, Easing, StyledExt as _, Transition};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::input::Input;
use gpui::component::tooltip::Tooltip;
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;

use std::time::Duration;

use gpui::{
    div, img, AnyElement, BoxShadow, Context, Focusable as _, FontWeight, InteractiveElement as _,
    IntoElement, MouseButton, ObjectFit, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};

use super::component::text::measure_text_width;
use super::metrics as m;
use super::motion::{motion, set_hovered_and_notify};
use super::state::View;
use super::window_rounding;
use super::AppShell;
use gpui::px;

/// 标题栏用户名最大显示宽度；超出时截断并通过 tooltip 展示完整名称。
const USER_NAME_MAX_WIDTH: f32 = 120.0;

impl AppShell {
    pub(super) fn render_titlebar(
        &self,
        layout: &m::Layout,
        immersive: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // 搜索框放在导航与账户/窗口控件之间的弹性区域里居中，宽度上限与参考 HTML 一致。
        // 由 flex 分配宽度，保证窄窗时先收窄搜索框，而不是压到账户按钮上。
        let hover_target = window.current_view();
        let compact = layout.titlebar_height <= 50.0;
        let search_width = if compact {
            (layout.viewport_width - 285.0).max(0.0)
        } else if layout.sidebar_width <= m::SIDEBAR_COMPACT_WIDTH {
            (layout.viewport_width * 0.4).min(300.0)
        } else {
            (layout.viewport_width * 0.34).min(340.0)
        };

        let has_value = !self.query.read(cx).value().is_empty();
        let user_menu_open = self.auth.user_menu_open;
        let signed_in = self.auth.auth_state.is_signed_in();
        let user_name = if signed_in {
            self.home
                .user
                .as_ref()
                .filter(|profile| !profile.nickname.is_empty())
                .map(|profile| profile.nickname.clone())
                .unwrap_or_else(|| t!("account.music_user").to_string())
        } else {
            t!("account.not_signed_in").to_string()
        };

        let focused = self.query.read(cx).focus_handle(cx).is_focused(window);
        // 聚焦只驱动焦点环的淡入淡出，背景保持 `surface_raised` 不变。
        let search_t = transition(
            "titlebar-search-focus",
            if focused { 1.0_f32 } else { 0.0 },
            motion(180),
            window,
            cx,
        );
        // 图标颜色跟随聚焦进度；已有输入时直接保持强调蓝，避免清空/失焦时跳色。
        let icon_t = if has_value { 1.0 } else { search_t };
        let icon_color = m::mix(m::muted(), m::blue(), icon_t);
        let clear_hovered = crate::motion::hovered_page("titlebar-search-clear");
        let clear_t = transition(
            "titlebar-search-clear-hover",
            if clear_hovered && has_value {
                1.0_f32
            } else {
                0.0
            },
            motion(300),
            window,
            cx,
        );
        let _clear_view = cx.entity();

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
            // 固定 17px 占位：元素始终存在，只在无输入时隐去可见内容与交互，
            // 输入首字时不会挤动文字或改变搜索框宽度。
            .opacity(if has_value { 1.0 } else { 0.0 })
            .when(!has_value, |el| el.occlude())
            .child(
                Icon::new(IconName::Close)
                    .w(px(10.0))
                    .h(px(10.0))
                    .text_color(m::search_clear_foreground()),
            )
            .on_hover(move |hovered, _, cx| {
                set_hovered_and_notify(cx, hover_target, "titlebar-search-clear", *hovered)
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
            .w(px(search_width))
            .max_w_full()
            .min_w_0()
            .h(px(34.0))
            .h_flex()
            .items_center()
            .gap(px(9.0))
            .px(px(11.0))
            .rounded(m::radius_md())
            .border_1()
            .border_color(m::mix(m::alpha(0x00000000), m::focus_ring(), search_t))
            // 聚焦不改变背景材质：始终使用同一层级表面，避免“材质跳变”。
            .bg(m::surface_raised())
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
                    .aria_label(t!("search.placeholder"))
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
            .child(clear_button)
            .into_any_element();

        // 参考稿 .user-button 背景 300ms。
        let user_hovered = crate::motion::hovered_page("titlebar-user");
        let user_t = transition(
            "titlebar-user-hover",
            if user_hovered { 1.0_f32 } else { 0.0 },
            motion(300),
            window,
            cx,
        );
        let user_bg = m::mix(cx.theme().transparent, m::hover_black(), user_t);
        let _user_view = cx.entity();
        let _chevron_view = cx.entity();
        let avatar_letter = user_name
            .chars()
            .next()
            .unwrap_or('M')
            .to_ascii_uppercase()
            .to_string();
        let titlebar_avatar: AnyElement = if signed_in {
            match self
                .home
                .user
                .as_ref()
                .filter(|profile| !profile.avatar_url.is_empty())
            {
                Some(profile) => img(crate::image_url::avatar_tiny(&profile.avatar_url))
                    .image_cache(&self.images)
                    .id(("titlebar-avatar", profile.uid))
                    .w(px(29.0))
                    .h(px(29.0))
                    .flex_shrink_0()
                    .rounded_full()
                    .object_fit(ObjectFit::Cover)
                    .with_fallback({
                        let letter = avatar_letter.clone();
                        move || {
                            div()
                                .w(px(29.0))
                                .h(px(29.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .bg(m::user_avatar())
                                .text_size(m::text_px(10.0))
                                .font_weight(FontWeight(700.0))
                                .text_color(m::user_avatar_foreground())
                                .child(letter.clone())
                                .into_any_element()
                        }
                    })
                    .into_any_element(),
                None => div()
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
                    .child(avatar_letter)
                    .into_any_element(),
            }
        } else {
            div()
                .w(px(29.0))
                .h(px(29.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(m::user_avatar())
                .child(
                    Icon::new(IconName::User)
                        .w(px(15.0))
                        .h(px(15.0))
                        .text_color(m::user_avatar_foreground()),
                )
                .into_any_element()
        };

        let show_user_name = layout.titlebar_height > 50.0;
        let name_max_width = px(USER_NAME_MAX_WIDTH);
        let name_truncated = show_user_name
            && self
                .titlebar_user_name_width
                .borrow_mut()
                .resolve(&user_name, || {
                    measure_text_width(&user_name, m::text_px(11.0), FontWeight(650.0), window)
                })
                > name_max_width;

        let user_button = div()
            .id("titlebar-user")
            .h(px(46.0))
            .flex()
            .items_center()
            .flex_shrink_0()
            .rounded(m::radius_md())
            .pl(px(8.0))
            .pr(px(6.0))
            .py(px(3.0))
            .gap(px(if layout.sidebar_width <= m::SIDEBAR_COMPACT_WIDTH {
                2.0
            } else {
                8.0
            }))
            .bg(user_bg)
            .on_hover(move |hovered, _, cx| {
                set_hovered_and_notify(cx, hover_target, "titlebar-user", *hovered)
            })
            .active(|style| style.bg(m::active_black()))
            .child(titlebar_avatar)
            .when(show_user_name, |el| {
                let tooltip_name = user_name.clone();
                el.child(
                    div()
                        .id("titlebar-user-name")
                        .min_w_0()
                        .max_w(name_max_width)
                        .flex_shrink_0()
                        .text_left()
                        .when(name_truncated, move |el| {
                            el.tooltip(move |window, cx| {
                                Tooltip::new(tooltip_name.clone()).build(window, cx)
                            })
                        })
                        .child(
                            div()
                                .w_full()
                                .truncate()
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
                    .rounded(m::radius_sm())
                    .bg(user_bg)
                    .on_hover(move |hovered, _, cx| {
                        set_hovered_and_notify(cx, hover_target, "titlebar-user", *hovered)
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
                this.push_view(View::Profile, cx);
            }));

        let user_container = div().relative().flex_shrink_0().child(user_button);

        let mut history_button = |id: &'static str,
                                  icon: IconName,
                                  tooltip: &'static str,
                                  available: bool,
                                  delta: isize| {
            // 参考稿 .history-button 背景/颜色 240ms；禁用的方向键不参与悬停。
            let hovered = crate::motion::hovered_page(id);
            let hover_transition_id = if id == "titlebar-history-back" {
                SharedString::new_static("titlebar-history-hover-back")
            } else {
                SharedString::new_static("titlebar-history-hover-forward")
            };
            let t = if available {
                transition(
                    hover_transition_id,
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
                .rounded(m::radius_sm())
                .tooltip(t!(tooltip))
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
                "nav.back",
                self.router.back_available(),
                -1,
            ))
            .child(history_button(
                "titlebar-history-forward",
                IconName::ArrowRight,
                "nav.forward",
                self.router.forward_available(),
                1,
            ));

        let control_row = h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(3.0))
            .child(window_control(
                WindowControl::Minimize,
                crate::motion::hovered_page("minimize"),
                window,
                cx,
            ))
            .child(window_control(
                WindowControl::Zoom,
                crate::motion::hovered_page("zoom"),
                window,
                cx,
            ))
            .child(window_control(
                WindowControl::Close,
                crate::motion::hovered_page("close"),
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
            // 左列由侧栏自己负责左上圆角，标题栏只覆盖右列。
            .when(!layout.fullscreen, |el| {
                el.rounded_tr(window_rounding::radius())
            })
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
                        // 搜索框作为该弹性区域的子元素居中：宽度由 flex 剩余空间约束，
                        // 不会像绝对定位那样压到右侧的账户/窗口控件上。
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .id("titlebar-main-drag")
                            .on_mouse_down(MouseButton::Left, |_, window, _| {
                                window.start_window_move();
                            })
                            .child(search),
                    )
                    .when(layout.titlebar_height > 50.0, |row| {
                        row.child(user_container)
                    })
                    .child(control_row),
            )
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

    /// 返回文案 key：窗口控件的提示文案随当前语言解析。
    fn tooltip(self, fullscreen: bool) -> &'static str {
        match self {
            Self::Minimize => "window.minimize",
            Self::Zoom => {
                if fullscreen {
                    "window.restore"
                } else {
                    "window.maximize"
                }
            }
            Self::Close => "window.close",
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
    cx: &mut Context<AppShell>,
) -> AnyElement {
    let key = kind.key();
    let close = kind == WindowControl::Close;
    let hover_target = window.current_view();
    let fullscreen = window.is_fullscreen();
    let (hover_transition_id, control_id) = match kind {
        WindowControl::Minimize => (
            SharedString::new_static("titlebar-control-minimize-hover"),
            SharedString::new_static("titlebar-control-minimize"),
        ),
        WindowControl::Zoom => (
            SharedString::new_static("titlebar-control-zoom-hover"),
            SharedString::new_static("titlebar-control-zoom"),
        ),
        WindowControl::Close => (
            SharedString::new_static("titlebar-control-close-hover"),
            SharedString::new_static("titlebar-control-close"),
        ),
    };
    let hover_t = transition(
        hover_transition_id,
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
    let tooltip = t!(kind.tooltip(fullscreen));

    div()
        .id(control_id)
        .cursor_pointer()
        .w(px(32.0))
        .h(px(31.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(m::radius_sm())
        .bg(bg)
        .active(move |style| {
            if close {
                style.bg(m::close_active())
            } else {
                style.opacity(0.62)
            }
        })
        .aria_label(tooltip.to_string())
        .tooltip(move |window, cx| Tooltip::new(tooltip.to_string()).build(window, cx))
        .on_hover(move |hovered, _, cx| {
            set_hovered_and_notify(cx, hover_target, key, *hovered);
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

impl AppShell {
    /// 用户菜单放在根视图末尾渲染，避免被内容区覆盖。
    pub(super) fn render_user_menu(
        &self,
        layout: &m::Layout,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let signed_in = self.auth.auth_state.is_signed_in();
        let auth_label = if signed_in {
            t!("auth.sign_out")
        } else {
            t!("auth.sign_in")
        };
        let auth_icon = if signed_in {
            IconName::LogOut
        } else {
            IconName::LogIn
        };
        // 菜单挂在用户容器上，而不是按钮内部：按钮只负责进入账户页。
        let user_menu = div()
            .absolute()
            .top(px(layout.titlebar_height + 4.0))
            .right(px(64.0))
            .w(px(196.0))
            .v_flex()
            .p(px(6.0))
            .gap(px(2.0))
            .rounded(m::radius_md())
            .border_1()
            .border_color(m::border_black())
            .bg(m::surface_raised())
            .shadow(vec![
                BoxShadow::new(px(0.0), px(4.0), m::alpha(0x00000014)).blur_radius(px(12.0))
            ])
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
                    .rounded(m::radius_sm())
                    .text_size(m::text_px(11.0))
                    .text_color(m::text())
                    .hover(|style| style.bg(m::hover_black()))
                    .active(|style| style.bg(m::active_black()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        if this.auth.auth_state.is_signed_in() {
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
                    .rounded(m::radius_sm())
                    .text_size(m::text_px(11.0))
                    .text_color(m::text())
                    .hover(|style| style.bg(m::hover_black()))
                    .active(|style| style.bg(m::active_black()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.close_user_menu(cx);
                        this.push_view(View::Profile, cx);
                    }))
                    .child(
                        Icon::new(IconName::Settings)
                            .w(px(14.0))
                            .h(px(14.0))
                            .text_color(m::secondary()),
                    )
                    .child(t!("settings.title")),
            );

        user_menu
    }
}
