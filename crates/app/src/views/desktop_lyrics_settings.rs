//! 桌面歌词配置行：作为设置页的一部分渲染，复用设置页的分组与行控件。

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::h_flex;
use gpui::component::button::ButtonVariants as _;
use gpui::component::color_picker::{ColorPickerState, ColorSelect};
use gpui::component::select::{SearchableVec, Select, SelectState};
use gpui::component::slider::{Slider, SliderState};
use gpui::component::ActiveTheme as _;
use gpui::component::Icon;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, AnyElement, Context, ElementId, Entity, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window,
};

use super::super::metrics as m;
use super::super::{i18n, state::ThemeChoice, AppShell};
use crate::component::*;
use gpui::px;
use reyalpcisum_desktop_lyrics as lyrics;

const MODES: [(u8, &str); 2] = [(0, "lyrics.mode.two_line"), (1, "lyrics.mode.single")];
/// 两个文字颜色选择器共用的快捷色：白、Apple 灰、浅灰、深灰、Apple 蓝、浅蓝。
const FEATURED_RGB: [u32; 6] = [0xFFFFFF, 0xF5F5F7, 0xC7C7CC, 0x1D1D1F, 0x0071E3, 0x75ADFF];
/// 双行样式选项：滚动在前，交错在后（默认交错）。
const TWO_LINE_STYLES: [(u8, &str); 2] = [
    (1, "lyrics.two_line_style.scroll"),
    (0, "lyrics.two_line_style.alternate"),
];
/// 虚线辅助边框颜色选项：顺序固定为灰黑、白色。
const GUIDE_COLORS: [(u8, (u8, u8, u8), &str, &str); 2] = [
    (
        lyrics::GUIDE_COLOR_GRAY_BLACK,
        lyrics::GUIDE_RGB_GRAY_BLACK,
        "gray-black",
        "lyrics.transparent_guide.color.gray_black",
    ),
    (
        lyrics::GUIDE_COLOR_WHITE,
        lyrics::GUIDE_RGB_WHITE,
        "white",
        "lyrics.transparent_guide.color.white",
    ),
];

pub(super) fn appearance_rows(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    transparency_slider: &Entity<SliderState>,
    lyrics_theme_select: &Entity<SelectState<SearchableVec<i18n::ChoiceItem<ThemeChoice>>>>,
    base_color_picker: &Entity<ColorPickerState>,
    active_color_picker: &Entity<ColorPickerState>,
) -> Vec<AnyElement> {
    let display_mode = lyrics::display_mode();
    let mode = choices(
        cx,
        window,
        "mode",
        &MODES,
        display_mode,
        lyrics::set_display_mode,
    );
    let font_size = stepper(
        cx,
        window,
        "font-size",
        lyrics::font_size() as i32,
        16,
        48,
        1,
        |value| lyrics::set_font_size(value.clamp(16, 48) as u8),
    );
    let transparency_value = transparency_slider.read(cx).value().end().round() as u32;
    let transparency = h_flex()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .w(px(42.0))
                .text_right()
                .text_size(m::text_px(11.0))
                .child(format!("{transparency_value}%")),
        )
        .child(
            Slider::new(transparency_slider)
                .w(px(150.0))
                // 显式指定滑块配色，避免主题 token 改变 Apple 蓝强调风格。
                .bg(m::blue())
                .text_color(m::cover_white())
                .accessibility_label(t!("lyrics.background_transparency")),
        )
        .into_any_element();
    let transparent_guide = toggle_with(
        cx,
        window,
        "lyrics-transparent-guide",
        &t!("lyrics.transparent_guide"),
        lyrics::transparent_guide(),
        |next, this| {
            lyrics::set_transparent_guide(next);
            this.host.sync_lyrics_config();
        },
    )
    .into_any_element();

    let theme = Select::new(lyrics_theme_select)
        .id("settings-lyrics-theme-select")
        .w(px(150.0))
        .into_any_element();

    let base_color = ColorSelect::new(base_color_picker)
        .w(px(150.0))
        .accessibility_label(t!("lyrics.base_color"))
        .featured_colors(featured_colors())
        .into_any_element();
    let active_color = ColorSelect::new(active_color_picker)
        .w(px(150.0))
        .accessibility_label(t!("lyrics.active_color"))
        .featured_colors(featured_colors())
        .into_any_element();

    let mut rows = vec![
        setting_row(
            cx,
            &t!("lyrics.background_theme"),
            &t!("lyrics.background_theme.hint"),
            theme,
        ),
        setting_row(
            cx,
            &t!("lyrics.display_mode"),
            &t!("lyrics.display_mode.hint"),
            mode,
        ),
        setting_row(
            cx,
            &t!("lyrics.font_size"),
            &t!("lyrics.font_size.hint"),
            font_size,
        ),
        setting_row(
            cx,
            &t!("lyrics.base_color"),
            &t!("lyrics.base_color.hint"),
            base_color,
        ),
        setting_row(
            cx,
            &t!("lyrics.active_color"),
            &t!("lyrics.active_color.hint"),
            active_color,
        ),
        setting_row(
            cx,
            &t!("lyrics.background_transparency"),
            &t!("lyrics.background_transparency.hint"),
            transparency,
        ),
        setting_row(
            cx,
            &t!("lyrics.transparent_guide"),
            &t!("lyrics.transparent_guide.hint"),
            transparent_guide,
        ),
    ];

    // 仅在双行模式下显示「双行样式」行；切到单行立即隐藏且不占位，
    // 已选样式值仍保留在配置中，切回双行时恢复选中状态。
    if display_mode == 0 {
        let style = choices(
            cx,
            window,
            "two-line-style",
            &TWO_LINE_STYLES,
            lyrics::two_line_style(),
            lyrics::set_two_line_style,
        );
        rows.insert(
            2,
            setting_row(
                cx,
                &t!("lyrics.two_line_style"),
                &t!("lyrics.two_line_style.hint"),
                style,
            ),
        );
    }

    // 仅在虚线辅助开启时显示颜色行；关闭后立即消失且不占位，
    // 已选颜色仍保留在配置中，重新开启时恢复选中状态。
    if lyrics::transparent_guide() {
        let guide_color = guide_colors(cx);
        rows.push(setting_row(
            cx,
            &t!("lyrics.transparent_guide.color"),
            &t!("lyrics.transparent_guide.color.hint"),
            guide_color,
        ));
    }
    rows
}

fn choices(
    cx: &mut Context<AppShell>,
    _window: &mut Window,
    prefix: &str,
    items: &[(u8, &'static str)],
    selected: u8,
    apply: fn(u8),
) -> AnyElement {
    let mut row = h_flex().gap(px(6.0));
    for item in items {
        let (value, label_key) = *item;
        row = row.child(
            SoftButton::new(format!("lyrics-{prefix}-{value}"), t!(label_key))
                .height(28.0)
                .padding_x(10.0)
                .radius(m::radius_sm().as_f32())
                .text_size(11.0)
                .primary(selected == value)
                .on_click(cx.listener(move |this, _, _, cx| {
                    apply(value);
                    this.host.sync_lyrics_config();
                    cx.notify();
                })),
        );
    }
    row.into_any_element()
}

fn stepper(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    id: &str,
    value: i32,
    min: i32,
    max: i32,
    step: i32,
    apply: fn(i32),
) -> AnyElement {
    let dec = icon_button(
        cx,
        window,
        format!("lyrics-{id}-dec"),
        IconName::Minus,
        t!("common.decrease"),
    )
    .on_click(cx.listener(move |this, _, _, cx| {
        apply((value - step).max(min));
        this.host.sync_lyrics_config();
        cx.notify();
    }));
    let inc = icon_button(
        cx,
        window,
        format!("lyrics-{id}-inc"),
        IconName::Plus,
        t!("common.increase"),
    )
    .on_click(cx.listener(move |this, _, _, cx| {
        apply((value + step).min(max));
        this.host.sync_lyrics_config();
        cx.notify();
    }));
    h_flex()
        .items_center()
        .gap(px(8.0))
        .child(dec)
        .child(
            div()
                .w(px(40.0))
                .text_center()
                .text_size(m::text_px(11.0))
                .child(value.to_string()),
        )
        .child(inc)
        .into_any_element()
}

/// 复用内置 Lucide 图标的纯图标按钮。
fn icon_button(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<gpui::SharedString>,
) -> gpui::component::button::Button {
    let id: ElementId = id.into();
    let key: gpui::SharedString = id.to_string().into();
    let t = page_hover_t(key, window, cx, 300);
    let bg = m::mix(m::button_neutral(), m::button_neutral_hover(), t);
    let foreground = m::mix(cx.theme().muted_foreground, cx.theme().foreground, t);
    let variant = gpui::component::button::ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(foreground)
        .hover(bg)
        .active(m::button_neutral_active())
        .shadow(false);
    gpui::component::button::Button::new(id)
        .custom(variant)
        .icon(Icon::new(icon).w(px(14.0)).h(px(14.0)))
        .w(px(28.0))
        .h(px(28.0))
        .px(px(0.0))
        .rounded(m::radius_sm())
        .accessibility_label(label)
}

/// 两个文字颜色选择器的快捷色。
fn featured_colors() -> Vec<Hsla> {
    FEATURED_RGB
        .into_iter()
        .map(|rgb| Hsla::from(gpui::rgb(rgb)))
        .collect()
}

/// 构建「双环 + 间隙」色块：外层高对比环 + 透明间隙 + 内层原色块。
///
/// 尺寸：26 = 18(色块) + 2×2(间隙) + 2×2(环)。GPUI 的 flex 盒模型按 border-box
/// 计算，`size(26)` 减去左右/上下各 2px 的边框与内边距后，内容区正好是 18×18，
/// 内层色块无需额外补偿。选中与未选中环厚一致，切换时总尺寸不变。
///
/// 外层有意不设置背景：间隙保持透明，露出 `settings_group` 的真实卡片背景，
/// 因而选中环（`m::text()`）只相对卡片背景维持高对比，不受色块自身颜色影响。
/// 仅用于虚线辅助边框颜色；调用方负责补充 aria label 与点击回调。
fn swatch(
    id: ElementId,
    selected: bool,
    (r, g, b): (u8, u8, u8),
    label: Option<gpui::SharedString>,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> impl IntoElement {
    let inner = div()
        .rounded(m::radius_xs())
        .size(px(18.0))
        .flex_shrink_0()
        .bg(gpui::rgb(((r as u32) << 16) | ((g as u32) << 8) | b as u32));

    div()
        .rounded(m::radius_sm())
        .id(id)
        .size(px(26.0))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .border(px(2.0))
        .border_color(if selected {
            m::text()
        } else {
            m::border_black()
        })
        .p(px(2.0))
        .active(|style| style.opacity(0.9))
        .when_some(label, |el, label| el.aria_label(label))
        .on_click(on_click)
        .child(inner)
}

/// 虚线辅助边框颜色：两个微圆角矩形色块，顺序为灰黑、白色。
fn guide_colors(cx: &mut Context<AppShell>) -> AnyElement {
    let current = lyrics::transparent_guide_color();
    let mut row = h_flex().gap(px(10.0));
    for (value, (r, g, b), name, label_key) in GUIDE_COLORS {
        let selected = current == value;
        row = row.child(swatch(
            ElementId::Name(format!("lyrics-guide-color-{name}").into()),
            selected,
            (r, g, b),
            Some(t!(label_key).to_string().into()),
            cx.listener(move |this, _, _, cx| {
                lyrics::set_transparent_guide_color(value);
                this.host.sync_lyrics_config();
                cx.notify();
            }),
        ));
    }
    row.into_any_element()
}
