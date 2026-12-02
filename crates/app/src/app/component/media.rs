//! 媒体/封面占位方块。

use gpui::{div, FontWeight, IntoElement, ParentElement as _, Styled as _};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::metrics as m;
use super::super::metrics::sp as px;

pub(crate) fn symbol_square(size: f32, glyph: &str) -> impl IntoElement {
    let glyph = glyph.to_string();
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(if size >= 90.0 {
            m::radius_md().as_f32()
        } else {
            m::radius_lg().as_f32()
        }))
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
