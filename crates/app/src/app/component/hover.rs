//! 页面级悬停状态与悬停过渡。

use gpui::base::transition;
use gpui::{App, Window};

use super::super::motion::{motion, set_hovered};

pub(crate) fn page_hover(key: &str) -> impl Fn(&bool, &mut Window, &mut App) {
    let key = key.to_string();
    move |hovered, window, cx| {
        set_hovered(cx, &key, *hovered);
        // 事件回调不在 paint/prepaint 阶段，只能标脏窗口；
        // 动画的后续帧由 render 内的 keyed transition 自己请求。
        window.refresh();
    }
}

pub(crate) fn page_hover_t(key: &str, window: &mut Window, cx: &mut App, ms: u64) -> f32 {
    let hovered = crate::app::motion::hovered_page(key);
    transition(
        format!("page-hover-{key}"),
        if hovered { 1.0_f32 } else { 0.0 },
        motion(ms),
        window,
        cx,
    )
}
