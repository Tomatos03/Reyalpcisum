//! 媒体/封面占位方块。

use gpui::{div, FontWeight, IntoElement, ParentElement as _, Styled as _};

// 尺寸使用固定逻辑像素 token；响应式布局按断点和可用宽度调整。
use super::super::metrics as m;
use gpui::px;

pub(crate) fn symbol_square(size: f32, glyph: &str) -> impl IntoElement {
    let glyph = glyph.to_string();
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(if size >= 90.0 {
            m::radius_md()
        } else {
            m::radius_lg()
        })
        .bg(m::dark_surface())
        .text_size(m::text_px(size * 0.44))
        .font_weight(FontWeight(600.0))
        .text_color(m::cover_white())
        .child(glyph)
}

pub(crate) fn avatar_square() -> impl IntoElement {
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
