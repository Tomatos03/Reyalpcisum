//! 标题、分组标题与注释文本。

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use gpui::base::h_flex;
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, AnyElement, Context, Font, FontWeight, IntoElement, ParentElement as _, Pixels,
    SharedString, Styled as _, TextRun, Window,
};

// 尺寸使用固定逻辑像素 token；响应式布局按断点和可用宽度调整。
use super::super::format::format_count;
use super::super::metrics as m;
use super::super::presentation::shared_text;
use super::super::AppShell;
use gpui::px;

pub(crate) fn heading(
    cx: &mut Context<AppShell>,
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
                .child(shared_text(eyebrow)),
        );
    }
    copy = copy.child(
        div()
            .text_size(m::text_px(title_size))
            .line_height(m::line_px(title_size))
            .font_weight(FontWeight(680.0))
            .text_color(foreground)
            .child(shared_text(title)),
    );
    if let Some(subtitle) = subtitle {
        copy = copy.child(
            div()
                .mt(px(8.0))
                .text_size(m::text_px(13.0))
                .line_height(m::line_px(13.0))
                .text_color(secondary)
                .child(shared_text(subtitle)),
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
                .child(shared_text(title)),
        )
        .when_some(trailing, |el, trailing| el.child(trailing))
}

pub(crate) fn note_text(cx: &mut Context<AppShell>, text: &str) -> impl IntoElement {
    div()
        .text_size(m::text_px(11.0))
        .text_color(cx.theme().muted_foreground)
        .child(shared_text(text))
}

/// 头部的一个统计项：图标只作提示，数值保持同一个对齐基线。
pub(crate) fn stat_item(cx: &mut Context<AppShell>, icon: Icon, value: u64) -> impl IntoElement {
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

/// 栈缓冲格式化编号：语义与 `format!("{:02}", index)` 完全一致
/// （至少两位十进制，超过两位按原样输出），返回内联的 `SharedString`。
pub(crate) fn two_digit_label(index: usize) -> SharedString {
    let mut buf = [0u8; 20];
    let mut value = index;
    let mut pos = buf.len();
    loop {
        pos -= 1;
        buf[pos] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    if buf.len() - pos == 1 {
        pos -= 1;
        buf[pos] = b'0';
    }
    let text = std::str::from_utf8(&buf[pos..]).expect("ASCII digits");
    SharedString::from(text)
}

/// 按当前窗口字体实测单行文字宽度，用于判断文本是否被截断。
///
/// `TextRun.color` 不参与宽度计算，因此这里不依赖当前主题色。
pub(crate) fn measure_text_width(
    text: &str,
    font_size: Pixels,
    weight: FontWeight,
    window: &Window,
) -> Pixels {
    let style = window.text_style();
    let run = TextRun {
        len: text.len(),
        font: Font {
            family: style.font_family,
            features: style.font_features,
            fallbacks: style.font_fallbacks,
            weight,
            style: style.font_style,
        },
        ..Default::default()
    };
    window
        .text_system()
        .layout_line(text, font_size, &[run], None)
        .width
}

/// 仅保存文本长度与哈希，不复制原文。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TextFingerprint {
    len: usize,
    hash: u64,
}

impl TextFingerprint {
    pub(crate) fn new(text: &str) -> Self {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        text.hash(&mut hasher);
        Self {
            len: text.len(),
            hash: hasher.finish(),
        }
    }
}

/// 单条文本宽度记忆：文本指纹不变时复用宽度，常量内存。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct TextWidthMemo {
    key: Option<TextFingerprint>,
    width: Pixels,
}

impl TextWidthMemo {
    pub(crate) fn resolve(&mut self, text: &str, measure: impl FnOnce() -> Pixels) -> Pixels {
        let key = TextFingerprint::new(text);
        if self.key == Some(key) {
            return self.width;
        }
        let width = measure();
        self.key = Some(key);
        self.width = width;
        width
    }
}

/// 同一段文本在普通与 700 加粗字重下的宽度。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct WeightWidths {
    pub(crate) normal: Pixels,
    pub(crate) bold: Pixels,
}

/// 单个文本的普通/加粗宽度缓存；选中态在两种字重间切换时无需重测。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct CachedWeightWidths {
    key: Option<TextFingerprint>,
    widths: WeightWidths,
}

impl CachedWeightWidths {
    pub(crate) fn resolve(
        &mut self,
        text: &str,
        mut measure: impl FnMut(FontWeight) -> Pixels,
    ) -> WeightWidths {
        let key = TextFingerprint::new(text);
        if self.key == Some(key) {
            return self.widths;
        }
        let widths = WeightWidths {
            normal: measure(FontWeight::NORMAL),
            bold: measure(FontWeight(700.0)),
        };
        self.key = Some(key);
        self.widths = widths;
        widths
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }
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
    let finish = |mut out: String, mut used: f32| -> (String, bool) {
        while used + ellipsis_width > width {
            let Some(prev) = out.pop() else {
                break;
            };
            used -= estimated_char_advance(prev, font_size);
        }
        out.push('…');
        (out, true)
    };

    while let Some(ch) = chars.next() {
        if ch == '\n' {
            if lines == max_lines {
                if chars.peek().is_some() {
                    return finish(out, used);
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
                return finish(out, used);
            }
            lines += 1;
            used = 0.0;
        }
        out.push(ch);
        used += advance;
    }

    (out, false)
}

/// 头部简介裁剪结果的有界缓存：同一文本/宽度/字号/行数在悬停重绘时复用，
/// 避免每次渲染重新遍历简介字符并分配字符串。
const CLAMP_CACHE_LIMIT: usize = 32;

struct CachedClamp {
    source: SharedString,
    result: SharedString,
    truncated: bool,
}

thread_local! {
    static CLAMP_CACHE: RefCell<HashMap<(u64, usize, u32, u32, usize), CachedClamp>> =
        RefCell::new(HashMap::new());
}

pub(crate) fn clamp_description_cached(
    text: &str,
    width: f32,
    font_size: f32,
    max_lines: usize,
) -> (SharedString, bool) {
    if text.is_empty() {
        return (SharedString::new_static(""), false);
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    let key = (
        hasher.finish(),
        text.len(),
        width.to_bits(),
        font_size.to_bits(),
        max_lines,
    );
    CLAMP_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(cached) = cache.get(&key) {
            if cached.source.as_ref() == text {
                return (cached.result.clone(), cached.truncated);
            }
        }
        let (result, truncated) = clamp_description(text, width, font_size, max_lines);
        let cached = CachedClamp {
            source: SharedString::from(text),
            result: SharedString::from(result),
            truncated,
        };
        let value = (cached.result.clone(), cached.truncated);
        if cache.len() >= CLAMP_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(key, cached);
        value
    })
}

#[cfg(test)]
mod tests {
    use super::{
        clamp_description, two_digit_label, CachedWeightWidths, TextFingerprint, TextWidthMemo,
        WeightWidths,
    };
    use gpui::{px, FontWeight};

    #[test]
    fn two_digit_label_matches_format_semantics() {
        for index in [0usize, 1, 9, 10, 99, 100, 123, 1000, usize::MAX] {
            assert_eq!(two_digit_label(index).as_ref(), format!("{index:02}"));
        }
    }

    #[test]
    fn text_fingerprint_matches_only_same_content() {
        assert_eq!(TextFingerprint::new("song"), TextFingerprint::new("song"));
        assert_ne!(TextFingerprint::new("song"), TextFingerprint::new("song!"));
        assert_ne!(TextFingerprint::new("a"), TextFingerprint::new("b"));
    }

    #[test]
    fn single_width_memo_reuses_hit_and_updates_on_text_change() {
        let mut memo = TextWidthMemo::default();
        let mut calls = 0usize;

        let first = memo.resolve("hello", || {
            calls += 1;
            px(42.0)
        });
        assert_eq!(first, px(42.0));
        assert_eq!(calls, 1);

        let cached = memo.resolve("hello", || {
            calls += 1;
            px(99.0)
        });
        assert_eq!(cached, px(42.0));
        assert_eq!(calls, 1);

        let updated = memo.resolve("hello!", || {
            calls += 1;
            px(55.0)
        });
        assert_eq!(updated, px(55.0));
        assert_eq!(calls, 2);
    }

    #[test]
    fn weight_width_cache_stores_both_weights_until_text_changes() {
        let mut cache = CachedWeightWidths::default();
        let calls = std::cell::Cell::new(0usize);
        let mut measure = |weight: FontWeight| {
            calls.set(calls.get() + 1);
            px(if weight == FontWeight(700.0) {
                20.0
            } else {
                10.0
            })
        };

        let first = cache.resolve("Home", &mut measure);
        assert_eq!(
            first,
            WeightWidths {
                normal: px(10.0),
                bold: px(20.0),
            }
        );
        assert_eq!(calls.get(), 2);

        let again = cache.resolve("Home", &mut measure);
        assert_eq!(again, first);
        assert_eq!(calls.get(), 2);

        let renamed = cache.resolve("Accueil", &mut measure);
        assert_eq!(
            renamed,
            WeightWidths {
                normal: px(10.0),
                bold: px(20.0),
            }
        );
        assert_eq!(calls.get(), 4);

        cache.clear();
        let _ = cache.resolve("Accueil", &mut measure);
        assert_eq!(calls.get(), 6);
    }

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
    fn cached_description_reuses_handle_and_flags() {
        let text = "first line\nsecond line\nthird line";
        let (first, first_truncated) = super::clamp_description_cached(text, 400.0, 14.0, 1);
        let (second, second_truncated) = super::clamp_description_cached(text, 400.0, 14.0, 1);
        assert!(first_truncated && second_truncated);
        assert_eq!(first, second);
        assert_eq!(first.as_ref(), "first line…");
        let (wider, _) = super::clamp_description_cached(text, 800.0, 14.0, 3);
        assert_ne!(wider, first);
    }

    #[test]
    fn description_clamps_long_single_line_with_ellipsis() {
        let text = "a".repeat(200);
        let (clamped, truncated) = clamp_description(&text, 140.0, 14.0, 1);
        assert!(truncated);
        assert!(clamped.ends_with('…'));
    }
}
