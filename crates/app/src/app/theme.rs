//! Apple 风格主题 token：色值只在这里出现，视图层只读取 cx.theme()。

use gpui::component::{Theme, ThemeMode};
use gpui::{px, rgb, App, Hsla};

pub fn apply(cx: &mut App) {
    let gray = Hsla::from(rgb(0xF5F5F7));
    let ink = Hsla::from(rgb(0x1D1D1F));
    let secondary = Hsla::from(rgb(0x6E6E73));
    let line = Hsla::from(rgb(0xD2D2D7));
    let blue = Hsla::from(rgb(0x0071E3));

    Theme::change(ThemeMode::Light, None, cx);
    Theme::update(cx, |theme| {
        theme.colors.background = gray;
        theme.colors.foreground = ink;
        theme.colors.muted = line;
        theme.colors.muted_foreground = secondary;
        theme.colors.border = line;
        theme.colors.primary = blue;
        theme.colors.sidebar = gray;
        theme.colors.sidebar_foreground = ink;
        theme.colors.sidebar_border = line;
        theme.font_family = "Noto Sans CJK SC".into();
        theme.radius = px(12.0);
        theme.radius_lg = px(18.0);
        theme.shadow = true;
    });
}
