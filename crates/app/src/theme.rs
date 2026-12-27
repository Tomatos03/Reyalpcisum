//! 主题 token：色值与参考 HTML 的 CSS 变量一一对应。
//! 视图层只读取 `cx.theme()`，不直接写色值。

use gpui::component::{Theme, ThemeMode};
use gpui::{px, App, Hsla};

use super::metrics as m;

pub fn apply(cx: &mut App) {
    apply_mode(m::is_dark(), cx);
}

/// 切换明暗模式并把应用的自定义 token 写回组件主题。
pub fn apply_mode(dark: bool, cx: &mut App) {
    let background = m::surface();
    let foreground = m::text();
    let border: Hsla = m::border_black();

    if dark {
        Theme::change(ThemeMode::Dark, None, cx);
    } else {
        Theme::change(ThemeMode::Light, None, cx);
    }
    Theme::update(cx, |theme| {
        theme.colors.background = background;
        theme.colors.foreground = foreground;
        theme.colors.muted = m::surface_control();
        theme.colors.muted_foreground = m::muted();
        theme.colors.border = border;
        theme.colors.primary = m::blue();
        theme.colors.primary_foreground = m::primary_foreground();
        // 实心主按钮的底色必须足够深，白色文字才有对比度；`primary` 仍保留
        // 深色下更亮的强调蓝，用于链接与选中文字。
        theme.colors.button_primary = m::button_accent_background();
        theme.colors.button_primary_hover = m::button_accent_background_hover();
        theme.colors.button_primary_active = m::button_accent_background_active();
        theme.colors.button_primary_foreground = m::button_foreground();
        // 默认按钮 token 的浅色值保持组件库原样，只在深色下覆盖为纯白。
        if dark {
            theme.colors.button_foreground = m::button_foreground();
            theme.colors.button_secondary_foreground = m::button_foreground();
        }
        theme.colors.primary_hover = m::blue_hover();
        theme.colors.primary_active = m::blue_active();
        theme.colors.accent = m::blue_soft();
        theme.colors.accent_foreground = m::blue();
        theme.colors.secondary = m::surface_control();
        theme.colors.secondary_hover = m::surface_hover();
        theme.colors.secondary_foreground = m::secondary();
        theme.colors.danger = m::destructive();
        theme.colors.danger_foreground = m::destructive_foreground();
        theme.colors.danger_hover = m::destructive_hover();
        theme.colors.danger_active = m::destructive_active();
        theme.colors.button_danger = m::destructive();
        theme.colors.button_danger_foreground = m::button_foreground();
        theme.colors.button_danger_hover = m::destructive_hover();
        theme.colors.button_danger_active = m::destructive_active();
        theme.colors.selection = m::selection();
        theme.colors.ring = m::focus_ring();
        theme.colors.scrollbar_thumb = m::scrollbar_thumb();
        theme.colors.input = m::surface_control();
        theme.colors.popover = m::surface_raised();
        theme.colors.tab_bar = background;
        theme.colors.title_bar = background;
        theme.colors.switch = m::toggle_off();
        theme.colors.switch_thumb = m::switch_thumb();
        theme.colors.window_border = border;
        theme.colors.sidebar = m::sidebar();
        theme.colors.sidebar_foreground = m::secondary();
        theme.colors.sidebar_border = border;
        theme.font_family = "SF Pro Text".into();
        theme.font_size = px(15.0);
        theme.radius = m::radius_sm();
        theme.radius_lg = m::radius_md();
        theme.window_radius = super::window_rounding::default_radius();
        theme.shadow = true;
    });
}
