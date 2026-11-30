//! 桌面歌词配置行：作为设置页的一部分渲染，复用设置页的分组与行控件。

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::h_flex;
use gpui::component::button::ButtonVariants as _;
use gpui::component::slider::{Slider, SliderState};
use gpui::component::ActiveTheme as _;
use gpui::component::Icon;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, AnyElement, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window,
};

use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::AppView;
use super::common::{page_hover_t, setting_row, soft_button, toggle_with};
use reyalpcisum_desktop_lyrics as lyrics;

const MODES: [(u8, &str); 4] = [
    (0, "lyrics.mode.two_line"),
    (1, "lyrics.mode.single"),
    (2, "lyrics.mode.karaoke"),
    (3, "lyrics.mode.three_line"),
];
const ALIGNMENTS: [(u8, &str); 3] = [
    (0, "lyrics.align.center"),
    (1, "lyrics.align.left"),
    (2, "lyrics.align.right"),
];
/// 0 = auto（跟随系统），1 = light，2 = dark。
const THEMES: [(u8, &str); 3] = [
    (0, "lyrics.theme.auto"),
    (1, "theme.light"),
    (2, "theme.dark"),
];

pub(super) fn appearance_rows(
    cx: &mut Context<AppView>,
    window: &mut Window,
    transparency_slider: &Entity<SliderState>,
) -> Vec<AnyElement> {
    let mode = choices(
        cx,
        window,
        "mode",
        &MODES,
        lyrics::display_mode(),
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
    let alignment = choices(
        cx,
        window,
        "alignment",
        &ALIGNMENTS,
        lyrics::alignment(),
        lyrics::set_alignment,
    );
    let color = colors(cx);
    let transparent = toggle_with(
        cx,
        window,
        "lyrics-no-background",
        &t!("lyrics.transparent_background"),
        lyrics::no_background(),
        lyrics::set_no_background,
    )
    .into_any_element();

    let theme = choices(
        cx,
        window,
        "theme",
        &THEMES,
        lyrics::theme(),
        lyrics::set_theme,
    );

    vec![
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
            &t!("lyrics.background_transparency"),
            &t!("lyrics.background_transparency.hint"),
            transparency,
        ),
        setting_row(
            cx,
            &t!("lyrics.text_alignment"),
            &t!("lyrics.text_alignment.hint"),
            alignment,
        ),
        setting_row(
            cx,
            &t!("lyrics.active_color"),
            &t!("lyrics.active_color.hint"),
            color,
        ),
        setting_row(
            cx,
            &t!("lyrics.transparent_background"),
            &t!("lyrics.transparent_background.hint"),
            transparent,
        ),
    ]
}

fn choices(
    cx: &mut Context<AppView>,
    window: &mut Window,
    prefix: &str,
    items: &[(u8, &'static str)],
    selected: u8,
    apply: fn(u8),
) -> AnyElement {
    let mut row = h_flex().gap(px(6.0));
    for item in items {
        let (value, label_key) = *item;
        row = row.child(
            soft_button(cx, window, format!("lyrics-{prefix}-{value}"), &t!(label_key))
                .h(px(28.0))
                .px(px(10.0))
                .rounded(px(8.0))
                .when(selected == value, |button| button.primary())
                .on_click(cx.listener(move |_, _, _, cx| {
                    apply(value);
                    cx.notify();
                })),
        );
    }
    row.into_any_element()
}

fn stepper(
    cx: &mut Context<AppView>,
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
    .on_click(cx.listener(move |_, _, _, cx| {
        apply((value - step).max(min));
        cx.notify();
    }));
    let inc = icon_button(
        cx,
        window,
        format!("lyrics-{id}-inc"),
        IconName::Plus,
        t!("common.increase"),
    )
    .on_click(cx.listener(move |_, _, _, cx| {
        apply((value + step).min(max));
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
    cx: &mut Context<AppView>,
    window: &mut Window,
    id: impl Into<ElementId>,
    icon: IconName,
    label: impl Into<gpui::SharedString>,
) -> gpui::component::button::Button {
    let id: ElementId = id.into();
    let key = id.to_string();
    let t = page_hover_t(&key, window, cx, 300);
    let bg = m::mix(m::surface_raised(), m::surface_hover(), t);
    let foreground = m::mix(cx.theme().muted_foreground, cx.theme().foreground, t);
    let variant = gpui::component::button::ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(foreground)
        .hover(bg)
        .active(m::active_black())
        .shadow(false);
    gpui::component::button::Button::new(id)
        .custom(variant)
        .icon(Icon::new(icon).w(px(14.0)).h(px(14.0)))
        .w(px(28.0))
        .h(px(28.0))
        .px(px(0.0))
        .rounded(px(8.0))
        .accessibility_label(label)
}

fn colors(cx: &mut Context<AppView>) -> AnyElement {
    const COLORS: [(u8, u8, u8, &'static str); 4] = [
        (0xFF, 0xFF, 0xFF, "white"),
        (0xD7, 0xE5, 0xFF, "ice"),
        (0x9B, 0xC3, 0xFF, "blue"),
        (0xE8, 0xD7, 0xB8, "warm"),
    ];
    let current = lyrics::color();
    let mut row = h_flex().gap(px(10.0));
    for (r, g, b, name) in COLORS {
        let selected = current == (r, g, b);
        row = row.child(
            div()
                .id(ElementId::Name(format!("lyrics-color-{name}").into()))
                .size(px(18.0))
                .rounded_full()
                .bg(gpui::rgb(((r as u32) << 16) | ((g as u32) << 8) | b as u32))
                .border(if selected { px(2.0) } else { px(0.0) })
                .border_color(m::text())
                .active(|style| style.opacity(0.9))
                .on_click(cx.listener(move |_, _, _, cx| {
                    lyrics::set_color(r, g, b);
                    cx.notify();
                })),
        );
    }
    row.into_any_element()
}
