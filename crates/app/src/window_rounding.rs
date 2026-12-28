//! 窗口圆角常量与主窗口透明根表面。
//!
//! 主窗口圆角由设置页的「窗口圆角」驱动，经 `Window::set_window_corner_radius`
//! 写入每窗口 override，并由 `gpui-component` 的 `WindowBorder` 以窗口级圆角
//! 裁剪统一塑造窗口内容外形；内容区域自身保持方形背景。
//! 关闭确认窗不设置 override，继续使用这里的默认 16px 圆角。
//! 仅 1px 外边框宽度上游仍不可配置，由本地 vendor patch 提供
//! `set_window_border_size` 关闭。

use gpui::base::RootPlugin;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, transparent_black, App, Context, Decorations, Div, IntoElement, Pixels,
    Refineable as _, Render, Stateful, StyleRefinement, Styled, Window,
};

/// 默认窗口圆角（逻辑像素），与参考 HTML 的 `.desktop { border-radius: 16px }` 一致。
pub(crate) const DEFAULT_WINDOW_RADIUS: u16 = 16;
/// 设置页滑块允许的最大窗口圆角（逻辑像素，范围 0..=20）。
pub(crate) const MAX_WINDOW_RADIUS: u16 = 20;

/// 关闭确认窗与未设置每窗口 override 的窗口使用的默认圆角。
pub(crate) fn default_radius() -> Pixels {
    px(DEFAULT_WINDOW_RADIUS as f32)
}

/// 只圆没有贴住屏幕边 / 没有被最大化或全屏占用的角。
///
/// 关闭确认窗沿用这一 16px 内容圆角；主窗口改由窗口级圆角裁剪产生外形。
pub(crate) fn round_untiled<T: Styled + IntoElement>(el: T, window: &Window) -> T {
    if window.is_fullscreen() || window.is_maximized() {
        return el;
    }
    let Decorations::Client { tiling } = window.window_decorations() else {
        return el;
    };
    let radius = default_radius();
    el.when(!(tiling.top || tiling.left), |el| el.rounded_tl(radius))
        .when(!(tiling.top || tiling.right), |el| el.rounded_tr(radius))
        .when(!(tiling.bottom || tiling.left), |el| el.rounded_bl(radius))
        .when(!(tiling.bottom || tiling.right), |el| el.rounded_br(radius))
}

/// 把 `gpui-base::Root` 的默认不透明表面刷成透明，避免方底盖住圆角。
pub(crate) struct TransparentRootSurface;

impl Render for TransparentRootSurface {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl RootPlugin for TransparentRootSurface {
    fn style(&self, surface: &mut Stateful<Div>, _window: &mut Window, _cx: &mut App) {
        surface
            .style()
            .refine(&StyleRefinement::default().bg(transparent_black()));
    }
}

pub(crate) fn transparent_root_surface(
    _window: &mut Window,
    _cx: &mut Context<TransparentRootSurface>,
) -> TransparentRootSurface {
    TransparentRootSurface
}
