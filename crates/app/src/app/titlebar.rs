//! 顶部标题栏：左侧品牌单元格延续侧栏底色，右侧是搜索框、账户与窗口控件。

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
    IntoElement, MouseButton, ObjectFit, ParentElement as _, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, Window,
};

use super::metrics as m;
use super::motion::{motion, set_hovered};
use super::state::NavPage;
use super::window_rounding;
use super::AppView;
use gpui::px;

/// 标题栏品牌在侧栏进入图标档后切换为居中按钮。
const TITLEBAR_SIDEBAR_COMPACT_MAX: f32 = 100.0;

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
        let sidebar_collapsed = layout.sidebar_width <= TITLEBAR_SIDEBAR_COMPACT_MAX;
        let sidebar_toggled = self.setting_enabled("settings-sidebar-collapsed");
        // 按钮在折叠状态下也必须可见，否则没法恢复展开。
        let sidebar_button = |collapsed: bool| {
            div()
                .id("titlebar-sidebar-toggle")
                .cursor_pointer()
                .w(px(25.0))
                .h(px(25.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(m::radius_sm())
                .bg(if sidebar_toggled {
                    m::blue_soft()
                } else {
                    m::alpha(0x00000000)
                })
                .text_color(if sidebar_toggled {
                    m::blue()
                } else {
                    m::secondary()
                })
                .hover(|style| style.bg(m::hover_black()).text_color(m::text()))
                .active(|style| style.opacity(0.92))
                // brand 整体用于拖动窗口，按钮上的按下不能冒泡过去。
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    let enabled = !this.setting_enabled("settings-sidebar-collapsed");
                    this.settings_ui
                        .settings
                        .insert("settings-sidebar-collapsed", enabled);
                    this.save_settings();
                    cx.notify();
                }))
                .child(
                    Icon::new(if collapsed {
                        IconName::PanelLeftOpen
                    } else {
                        IconName::PanelLeftClose
                    })
                    .w(px(14.0))
                    .h(px(14.0)),
                )
        };

        let brand = h_flex()
            .h_full()
            .w(px(layout.sidebar_width))
            .flex_shrink_0()
            .items_center()
            .gap(px(10.0))
            .when(!sidebar_collapsed, |el| el.px(px(22.0)))
            .when(sidebar_collapsed, |el| el.justify_center())
            .bg(m::sidebar())
            .when(!layout.fullscreen, |el| {
                el.rounded_tl(window_rounding::radius())
            })
            .child(if sidebar_collapsed {
                sidebar_button(true).into_any_element()
            } else {
                h_flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        h_flex()
                            .id("titlebar-brand-link")
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .rounded(m::radius_sm())
                            // 品牌区域用于拖动窗口，点击链接时不要启动拖拽。
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.open_url(crate::PROJECT_URL);
                            }))
                            .hover(|style| style.opacity(0.72))
                            .active(|style| style.opacity(0.6))
                            .child(brand_icon)
                            .child(
                                div()
                                    .truncate()
                                    .text_size(m::text_px(14.0))
                                    .font_weight(FontWeight(650.0))
                                    .text_color(cx.theme().foreground)
                                    .child(crate::APP_NAME),
                            ),
                    )
                    .child(sidebar_button(false))
                    .into_any_element()
            })
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            });

        // 搜索框在整条标题栏上居中，宽度上限与参考 HTML 一致。
        let compact = layout.titlebar_height <= 50.0;
        let search_width = if compact {
            (layout.viewport_width - 285.0).max(0.0)
        } else if layout.sidebar_width <= m::SIDEBAR_COMPACT_WIDTH {
            (layout.viewport_width * 0.4).min(300.0)
        } else {
            (layout.viewport_width * 0.34).min(340.0)
        };
        let search_left = if compact {
            168.0
        } else {
            (layout.viewport_width - search_width) / 2.0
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
        let clear_hovered = crate::app::motion::hovered_page("titlebar-search-clear");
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
            .on_hover(move |hovered, _, cx| set_hovered(cx, "titlebar-search-clear", *hovered))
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
        let user_hovered = crate::app::motion::hovered_page("titlebar-user");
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
                Some(profile) => img(crate::app::image_url::avatar(&profile.avatar_url))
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
            .on_hover(move |hovered, _, cx| set_hovered(cx, "titlebar-user", *hovered))
            .active(|style| style.bg(m::active_black()))
            .child(titlebar_avatar)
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
                    .rounded(m::radius_sm())
                    // 参考稿 `.user-chevron` 的 2px 左间距；用负 margin 抵消通用 gap。
                    .when(layout.titlebar_height > 50.0, |el| el.ml(px(-6.0)))
                    .bg(user_bg)
                    .on_hover(move |hovered, _, cx| set_hovered(cx, "titlebar-user", *hovered))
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
                this.go_to_view(NavPage::Profile, None, None, cx);
            }));

        let user_container = div().relative().flex_shrink_0().child(user_button);

        let mut history_button = |id: &'static str,
                                  icon: IconName,
                                  tooltip: &'static str,
                                  available: bool,
                                  delta: isize| {
            // 参考稿 .history-button 背景/颜色 240ms；禁用的方向键不参与悬停。
            let hovered = crate::app::motion::hovered_page(id);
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
                self.history_back_available(),
                -1,
            ))
            .child(history_button(
                "titlebar-history-forward",
                IconName::ArrowRight,
                "nav.forward",
                self.history_forward_available(),
                1,
            ));

        let control_row = h_flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(3.0))
            .child(window_control(
                WindowControl::Minimize,
                crate::app::motion::hovered_page("minimize"),
                window,
                cx,
            ))
            .child(window_control(
                WindowControl::Zoom,
                crate::app::motion::hovered_page("zoom"),
                window,
                cx,
            ))
            .child(window_control(
                WindowControl::Close,
                crate::app::motion::hovered_page("close"),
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
                    .when(layout.titlebar_height > 50.0, |row| {
                        row.child(user_container)
                    })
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
    let tooltip = t!(kind.tooltip(fullscreen));

    div()
        .id(format!("titlebar-control-{key}"))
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
        .on_hover(move |hovered, window, cx| {
            set_hovered(cx, key, *hovered);
            window.refresh();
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

impl AppView {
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
                        this.go_to_view(NavPage::Profile, None, None, cx);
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
