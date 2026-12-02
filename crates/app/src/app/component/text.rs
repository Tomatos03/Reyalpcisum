//! 标题、分组标题与注释文本。

use gpui::base::h_flex;
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;
use gpui::{div, AnyElement, Context, FontWeight, IntoElement, ParentElement as _, Styled as _};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::format::format_count;
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::AppView;

pub(crate) fn heading(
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
                .mb(px(8.0))
                .text_size(m::text_px(10.0))
                .font_weight(FontWeight(600.0))
                .text_color(m::blue())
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

pub(crate) fn section_heading(title: &str, trailing: Option<AnyElement>) -> impl IntoElement {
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

pub(crate) fn note_text(cx: &mut Context<AppView>, text: &str) -> impl IntoElement {
    div()
        .text_size(m::text_px(11.0))
        .text_color(cx.theme().muted_foreground)
        .child(text.to_string())
}

/// 头部的一个统计项：图标只作提示，数值保持同一个对齐基线。
pub(crate) fn stat_item(cx: &mut Context<AppView>, icon: Icon, value: u64) -> impl IntoElement {
    h_flex()
        .items_center()
        .gap(px(5.0))
        .child(
            icon.w(px(12.0))
                .h(px(12.0))
                .text_color(cx.theme().muted_foreground),
        )
        .child(
            div()
                .text_size(m::text_px(11.0))
                .line_height(m::line_px(11.0))
                .text_color(cx.theme().muted_foreground)
                .child(format_count(value)),
        )
}

/// 宽字符（中文等）按 1 em，窄字符按 0.55 em 估算字符宽度。
fn estimated_char_advance(ch: char, font_size: f32) -> f32 {
    if ch == '\n' {
        0.0
    } else if ch.len_utf8() > 1 {
        font_size
    } else {
        font_size * 0.55
    }
}

/// 把简介裁剪到最多 `max_lines` 行，并在末尾补省略号。
///
/// GPUI 的 `line_clamp` 不会跨显式换行符限制总行数，而接口返回的简介经常带
/// `\n`；这里先按估算宽度裁出可显示的文本，再用 `line_clamp` 兜底。
/// 返回值第二项表示文本是否被裁剪。
pub(crate) fn clamp_description(
    text: &str,
    width: f32,
    font_size: f32,
    max_lines: usize,
) -> (String, bool) {
    if text.is_empty() {
        return (String::new(), false);
    }
    if width <= 0.0 || font_size <= 0.0 || max_lines == 0 {
        return (String::new(), true);
    }

    let ellipsis_width = font_size;
    let mut out = String::new();
    let mut lines = 1usize;
    let mut used = 0.0f32;
    let mut chars = text.chars().peekable();

    // 在行尾补省略号；如果当前行已接近满宽，先回退几个字符避免省略号溢出。
    let finish = |out: &mut String, used: &mut f32| {
        while *used + ellipsis_width > width {
            let Some(prev) = out.pop() else {
                break;
            };
            *used -= estimated_char_advance(prev, font_size);
        }
        out.push('…');
        (out.clone(), true)
    };

    while let Some(ch) = chars.next() {
        if ch == '\n' {
            if lines == max_lines {
                if chars.peek().is_some() {
                    return finish(&mut out, &mut used);
                }
                return (out, false);
            }
            out.push('\n');
            lines += 1;
            used = 0.0;
            continue;
        }

        let advance = estimated_char_advance(ch, font_size);
        if used > 0.0 && used + advance > width {
            if lines == max_lines {
                return finish(&mut out, &mut used);
            }
            lines += 1;
            used = 0.0;
        }
        out.push(ch);
        used += advance;
    }

    (out, false)
}

#[cfg(test)]
mod tests {
    use super::clamp_description;

    #[test]
    fn description_clamps_across_explicit_newlines() {
        // line_clamp 本身不会跨 \n 限行，这里验证预裁剪能真正压到 1 行。
        let text = "first line\nsecond line\nthird line";
        let (clamped, truncated) = clamp_description(text, 400.0, 14.0, 1);
        assert!(truncated);
        assert_eq!(clamped, "first line…");
        assert!(!clamped.contains('\n'));
    }

    #[test]
    fn description_keeps_short_text_untruncated() {
        let (clamped, truncated) = clamp_description("short", 400.0, 14.0, 2);
        assert!(!truncated);
        assert_eq!(clamped, "short");
    }

    #[test]
    fn description_clamps_long_single_line_with_ellipsis() {
        let text = "a".repeat(200);
        let (clamped, truncated) = clamp_description(&text, 140.0, 14.0, 1);
        assert!(truncated);
        assert!(clamped.ends_with('…'));
    }
}
