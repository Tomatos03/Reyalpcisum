//! 跨页面共享控件。

use rust_i18n::t;

use std::time::Duration;

use gpui::base::Switch;
use gpui::base::{h_flex, transition, Disableable as _, Easing, StyledExt as _, Transition};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::tooltip::Tooltip;
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;

use gpui::{
    div, AnyElement, App, Context, ElementId, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window,
};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::motion::{motion, set_hovered};
use super::super::AppView;

pub(super) fn page_hover(key: &str) -> impl Fn(&bool, &mut Window, &mut App) {
    let key = key.to_string();
    move |hovered, window, cx| {
        set_hovered(cx, &key, *hovered);
        // 事件回调不在 paint/prepaint 阶段，只能标脏窗口；
        // 动画的后续帧由 render 内的 keyed transition 自己请求。
        window.refresh();
    }
}

pub(super) fn page_hover_t(
    key: &str,
    window: &mut Window,
    cx: &mut Context<AppView>,
    ms: u64,
) -> f32 {
    let hovered = crate::app::motion::hovered_page(key);
    transition(
        format!("page-hover-{key}"),
        if hovered { 1.0_f32 } else { 0.0 },
        motion(ms),
        window,
        cx,
    )
}

pub(super) fn heading(
    cx: &mut Context<AppView>,
    layout: &m::Layout,
    eyebrow: Option<&str>,
    title: &str,
    subtitle: Option<&str>,
    actions: Option<AnyElement>,
) -> impl IntoElement {
    let foreground = cx.theme().foreground;
    let secondary = cx.theme().muted_foreground;
    let small = layout.small;
    let title_size = if small { 28.0 } else { 32.0 };
    let mut copy = div().min_w_0();
    if let Some(eyebrow) = eyebrow {
        copy = copy.child(
            div()
                .mb(px(7.0))
                .text_size(m::text_px(12.0))
                .font_weight(FontWeight(500.0))
                .text_color(secondary)
                .child(eyebrow.to_string()),
        );
    }
    copy = copy.child(
        div()
            .text_size(m::text_px(title_size))
            .line_height(m::line_px(title_size))
            .font_weight(FontWeight(680.0))
            .text_color(foreground)
            .child(title.to_string()),
    );
    if let Some(subtitle) = subtitle {
        copy = copy.child(
            div()
                .mt(px(8.0))
                .text_size(m::text_px(13.0))
                .line_height(m::line_px(13.0))
                .text_color(secondary)
                .child(subtitle.to_string()),
        );
    }
    if small {
        // 纵向堆叠时让文案占满整行，长副标题可以正常换行。
        copy = copy.w_full();
    }

    // 参考稿 `.page-heading`：窄窗口改成纵向堆叠，动作按钮落到标题下方。
    let mut root = h_flex()
        .w_full()
        .gap(px(if small { 14.0 } else { 20.0 }))
        .mb(px(31.0))
        .child(copy);
    root = if small {
        root.flex_col().items_start().justify_start()
    } else {
        root.items_end().justify_between()
    };
    if let Some(actions) = actions {
        root = root.flex_shrink_0().child(actions);
    }
    root
}

pub(super) fn section_heading(title: &str, trailing: Option<AnyElement>) -> impl IntoElement {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .mb(px(16.0))
        .child(
            div()
                .text_size(m::text_px(17.0))
                .font_weight(FontWeight(660.0))
                .child(title.to_string()),
        )
        .when_some(trailing, |el, trailing| el.child(trailing))
}

pub(super) fn note_text(cx: &mut Context<AppView>, text: &str) -> impl IntoElement {
    div()
        .text_size(m::text_px(11.0))
        .text_color(cx.theme().muted_foreground)
        .child(text.to_string())
}

pub(super) fn soft_button(
    cx: &mut Context<AppView>,
    window: &mut Window,
    id: impl Into<ElementId>,
    label: &str,
) -> Button {
    let id: ElementId = id.into();
    let key = id.to_string();
    let t = page_hover_t(&key, window, cx, 300);
    let _view = cx.entity();
    let bg = m::mix(m::surface_raised(), m::surface_hover(), t);
    let foreground = m::mix(cx.theme().muted_foreground, cx.theme().foreground, t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(foreground)
        .hover(bg)
        .active(m::active_black())
        .shadow(false);
    Button::new(id)
        .custom(variant)
        .label(label.to_string())
        .h(px(34.0))
        .px(px(12.0))
        .rounded(px(9.0))
        .text_size(m::text_px(11.0))
        .font_weight(FontWeight(550.0))
        .on_hover(page_hover(&key))
}

pub(super) fn load_more_button(
    cx: &mut Context<AppView>,
    window: &mut Window,
    id: impl Into<ElementId>,
    busy: bool,
) -> Button {
    let label: gpui::SharedString = if busy {
        t!("load_more.loading").into()
    } else {
        t!("settings.load_more").into()
    };
    let button = soft_button(cx, window, id, &label);
    if busy {
        button.disabled(true)
    } else {
        button
    }
}

pub(super) fn load_more_row(button: Button) -> AnyElement {
    div()
        .w_full()
        .flex()
        .justify_center()
        .py(px(18.0))
        .child(button)
        .into_any_element()
}

/// 没有下一页时的轻量提示，与加载按钮保持同样的上下留白。
pub(super) fn load_more_end_row(text: &str) -> AnyElement {
    div()
        .w_full()
        .flex()
        .justify_center()
        .py(px(18.0))
        .text_size(m::text_px(10.0))
        .text_color(m::muted())
        .child(text.to_string())
        .into_any_element()
}

pub(super) fn primary_button(
    cx: &mut Context<AppView>,
    window: &mut Window,
    id: impl Into<ElementId>,
    label: &str,
) -> Button {
    let id: ElementId = id.into();
    let key = id.to_string();
    let t = page_hover_t(&key, window, cx, 300);
    let _view = cx.entity();
    let bg = m::mix(cx.theme().primary, m::blue_hover(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(m::primary_foreground())
        .hover(bg)
        .active(m::blue_active())
        .shadow(false);
    Button::new(id)
        .custom(variant)
        .label(label.to_string())
        .h(px(34.0))
        .px(px(12.0))
        .rounded(px(9.0))
        .text_size(m::text_px(11.0))
        .font_weight(FontWeight(600.0))
        .on_hover(page_hover(&key))
}

pub(super) fn link_button(
    cx: &mut Context<AppView>,
    id: impl Into<ElementId>,
    label: &str,
) -> Button {
    let variant = ButtonCustomVariant::new(cx)
        .color(cx.theme().transparent)
        .foreground(cx.theme().primary)
        .hover(m::blue_soft())
        .active(m::blue_soft())
        .shadow(false);
    Button::new(id)
        .custom(variant)
        .label(label.to_string())
        .h(px(16.0))
        .px(px(0.0))
        .text_size(m::text_px(11.0))
}

pub(super) fn pill_button(
    cx: &mut Context<AppView>,
    window: &mut Window,
    id: impl Into<ElementId>,
    label: &str,
    active: bool,
) -> Button {
    let id: ElementId = id.into();
    let key = id.to_string();
    let t = page_hover_t(&key, window, cx, 250);
    let _view = cx.entity();
    let base = if active {
        m::surface_selected()
    } else {
        m::surface_raised()
    };
    let bg = m::mix(base, m::surface_hover(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(cx.theme().foreground)
        .hover(bg)
        .active(m::active_black())
        .shadow(false);
    Button::new(id)
        .custom(variant)
        .label(label.to_string())
        .h(px(29.0))
        .px(px(10.0))
        .rounded(px(8.0))
        .text_size(m::text_px(10.0))
        .font_weight(if active {
            FontWeight(650.0)
        } else {
            FontWeight::MEDIUM
        })
        .on_hover(page_hover(&key))
        .on_click(|_, _, _| {})
}

pub(super) fn toggle(
    cx: &mut Context<AppView>,
    window: &mut Window,
    id: &'static str,
    label: &str,
    checked: bool,
) -> Switch {
    let view = cx.entity().downgrade();
    // 参考稿 `.toggle`：背景与滑块用 260ms 同一条减速曲线过渡。
    let t = transition(
        format!("settings-toggle-{id}"),
        if checked { 1.0_f32 } else { 0.0 },
        Transition::new(Duration::from_millis(260)).easing(Easing::CubicBezier {
            x1: 0.25,
            y1: 0.1,
            x2: 0.25,
            y2: 1.0,
        }),
        window,
        cx,
    );
    Switch::new(id)
        .checked(checked)
        .w(px(38.0))
        .h(px(22.0))
        .p(px(2.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .bg(m::mix(m::toggle_off(), m::blue(), t))
        .child(
            div()
                .w(px(18.0))
                .h(px(18.0))
                .ml(px(16.0 * t))
                .rounded(px(3.0))
                .bg(m::surface_raised()),
        )
        // HTML `:active` 是 scale(.96)；GPUI 没有元素级缩放，用轻微透明度
        // 提供等价的按阻尼感，不改变开关的圆角与尺寸。
        .active(|style| style.opacity(0.92))
        .accessibility_label(label.to_string())
        .on_change(move |next, _, _, cx| {
            if let Some(view) = view.upgrade() {
                view.update(cx, |this, cx| {
                    this.settings_ui.settings.insert(id, next);
                    this.save_settings();
                    cx.notify();
                });
            }
        })
}

/// 与外部配置后端联动的开关；样式与 `toggle` 完全一致，但不写入应用 settings map。
pub(super) fn toggle_with(
    cx: &mut Context<AppView>,
    window: &mut Window,
    id: &'static str,
    label: &str,
    checked: bool,
    apply: fn(bool),
) -> Switch {
    let view = cx.entity().downgrade();
    let t = transition(
        format!("settings-toggle-{id}"),
        if checked { 1.0_f32 } else { 0.0 },
        Transition::new(Duration::from_millis(260)).easing(Easing::CubicBezier {
            x1: 0.25,
            y1: 0.1,
            x2: 0.25,
            y2: 1.0,
        }),
        window,
        cx,
    );
    Switch::new(id)
        .checked(checked)
        .w(px(38.0))
        .h(px(22.0))
        .p(px(2.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .bg(m::mix(m::toggle_off(), m::blue(), t))
        .child(
            div()
                .w(px(18.0))
                .h(px(18.0))
                .ml(px(16.0 * t))
                .rounded(px(3.0))
                .bg(m::surface_raised()),
        )
        .active(|style| style.opacity(0.92))
        .accessibility_label(label.to_string())
        .on_change(move |next, _, _, cx| {
            apply(next);
            if let Some(view) = view.upgrade() {
                view.update(cx, |_, cx| cx.notify());
            }
        })
}

pub(super) fn symbol_square(size: f32, glyph: &str) -> impl IntoElement {
    let glyph = glyph.to_string();
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(if size >= 90.0 { 13.0 } else { 15.0 }))
        .bg(m::dark_surface())
        .text_size(m::text_px(size * 0.44))
        .font_weight(FontWeight(600.0))
        .text_color(m::cover_white())
        .child(glyph)
}

pub(super) fn avatar_square() -> impl IntoElement {
    div()
        .w(px(66.0))
        .h(px(66.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(m::cover_default())
        .text_size(m::text_px(20.0))
        .font_weight(FontWeight(700.0))
        .text_color(m::secondary())
        .child("MU".to_string())
}

pub(super) fn song_head(small: bool) -> impl IntoElement {
    let title = t!("table.title").to_string();
    let album = t!("table.album").to_string();
    let date = t!("table.date_added").to_string();
    let time = t!("table.time").to_string();
    let mut head = h_flex()
        .w_full()
        .items_center()
        .gap(px(15.0))
        .px(px(12.0))
        .pb(px(8.0))
        .text_size(m::text_px(10.0))
        .text_color(m::muted())
        .child(
            div()
                .min_w(px(if small { 0.0 } else { 190.0 }))
                .flex_1()
                .child(title),
        );
    // 窄窗口隐藏专辑/日期两列，只保留标题与时长（参考稿 650px 断点）。
    if !small {
        head = head
            .child(div().w(px(180.0)).min_w(px(120.0)).child(album))
            .child(div().w(px(170.0)).min_w(px(110.0)).child(date));
    }
    head.child(
        div()
            .w(px(if small { 50.0 } else { 54.0 }))
            .flex_shrink_0()
            .text_right()
            .child(time),
    )
}

pub(super) fn setting_row(
    cx: &mut Context<AppView>,
    name: &str,
    description: &str,
    control: AnyElement,
) -> AnyElement {
    // 极端布局下仍可通过 tooltip 查看完整描述；内容在构造时取为 owned String。
    let tooltip = description.to_string();
    h_flex()
        .w_full()
        .min_h(px(60.0))
        .items_center()
        .gap(px(14.0))
        .child(
            div()
                .id(format!("setting-row-{name}"))
                .min_w_0()
                .flex_1()
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                .child(
                    div()
                        .w_full()
                        .whitespace_normal()
                        .text_size(m::text_px(11.0))
                        .font_weight(FontWeight(620.0))
                        .text_color(cx.theme().foreground)
                        .child(name.to_string()),
                )
                .child(
                    div()
                        .mt(px(4.0))
                        .w_full()
                        .whitespace_normal()
                        .text_size(m::text_px(10.0))
                        .line_height(m::line_px(10.0))
                        .text_color(cx.theme().muted_foreground)
                        .child(description.to_string()),
                ),
        )
        .child(div().flex_shrink_0().child(control))
        .into_any_element()
}

pub(super) fn settings_group(title: &str, rows: Vec<AnyElement>) -> impl IntoElement {
    div()
        .mb(px(22.0))
        .w_full()
        .child(
            div()
                .mb(px(9.0))
                .pl(px(2.0))
                .text_size(m::text_px(11.0))
                .font_weight(FontWeight(700.0))
                .text_color(m::secondary())
                .child(title.to_string()),
        )
        .child(
            div()
                .v_flex()
                .px(px(16.0))
                .py(px(5.0))
                .gap(px(1.0))
                .rounded(px(13.0))
                .bg(m::soft_black())
                .children(rows),
        )
}

// Search results use a larger demo pool than the other pages. Titles and
// dates are owned because every version is generated at render time.
