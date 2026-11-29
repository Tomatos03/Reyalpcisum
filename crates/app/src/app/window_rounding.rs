//! 窗口圆角：内容层逐角圆角 + Root 表面透明。
//!
//! 做法参考 `mditor/crates/app/src/base/window_rounding.rs`。GPUI 的
//! `ContentMask` 只支持矩形，因此圆角必须应用在根视图上；窗口背景设为
//! Transparent、装饰设为 Client，圆角外才能透出桌面。
//!
//! 注：mditor 通过 vendor patch 提供了 `set_window_border_radius` /
//! `set_window_border_size`，当前依赖的 gpui-kit 0.8 没有这两个扩展点，
//! 所以这里只做内容层圆角，不使用外框同步。

use gpui::base::RootPlugin;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, transparent_black, App, Context, Decorations, Div, IntoElement, Pixels,
    Refineable as _, Render, Stateful, StyleRefinement, Styled, Window,
};

/// 与参考 HTML 的 `.desktop { border-radius: 16px }` 一致。
pub(crate) fn radius() -> Pixels {
    px(16.0)
}

/// 把当前圆角同步给窗口外框（vendored gpui-component 提供的扩展点）。
pub(crate) fn sync_border_radius() {
    gpui::component::set_window_border_radius(radius());
}

/// 只圆没有贴住屏幕边 / 没有被最大化或全屏占用的角。
pub(crate) fn round_untiled<T: Styled + IntoElement>(el: T, window: &Window) -> T {
    if window.is_fullscreen() || window.is_maximized() {
        return el;
    }
    let Decorations::Client { tiling } = window.window_decorations() else {
        return el;
    };
    let radius = radius();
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
