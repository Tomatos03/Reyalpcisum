//! 设置项行与设置分组容器。

use gpui::base::{h_flex, StyledExt as _};
use gpui::component::tooltip::Tooltip;
use gpui::component::ActiveTheme;
use gpui::{
    div, AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _,
};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::AppView;

pub(crate) fn setting_row(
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

pub(crate) fn settings_group(title: &str, rows: Vec<AnyElement>) -> impl IntoElement {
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
                .rounded(m::radius_md())
                .bg(m::soft_black())
                .children(rows),
        )
}
