//! 设置页开关。

use std::time::Duration;

use gpui::base::Switch;
use gpui::base::{transition, Easing, Transition};
use gpui::{
    div, Context, ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window,
};

// 尺寸使用固定逻辑像素 token；响应式布局按断点和可用宽度调整。
use super::super::metrics as m;
use super::super::AppShell;
use gpui::px;

pub(crate) fn toggle(
    cx: &mut Context<AppShell>,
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
        .rounded(m::radius_xs())
        .bg(m::mix(m::toggle_off(), m::blue(), t))
        .child(
            div()
                .w(px(18.0))
                .h(px(18.0))
                .ml(px(16.0 * t))
                .rounded(m::radius_xs())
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
pub(crate) fn toggle_with(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    id: &'static str,
    label: &str,
    checked: bool,
    apply: impl Fn(bool, &mut AppShell) + 'static,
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
        .rounded(m::radius_xs())
        .bg(m::mix(m::toggle_off(), m::blue(), t))
        .child(
            div()
                .w(px(18.0))
                .h(px(18.0))
                .ml(px(16.0 * t))
                .rounded(m::radius_xs())
                .bg(m::surface_raised()),
        )
        .active(|style| style.opacity(0.92))
        .accessibility_label(label.to_string())
        .on_change(move |next, _, _, cx| {
            if let Some(view) = view.upgrade() {
                view.update(cx, |this, cx| {
                    apply(next, this);
                    cx.notify();
                });
            }
        })
}
