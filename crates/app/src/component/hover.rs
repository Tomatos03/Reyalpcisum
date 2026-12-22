//! 页面级悬停状态与悬停过渡。

use gpui::base::transition;
use gpui::{App, ElementId, SharedString, Window};

use super::super::motion::{motion, set_hovered};

/// 页面悬停过渡的固定 channel。使用独立的 `NamedInteger` 通道，
/// 既不与现有按字符串命名的 transition id 冲突，也不产生 `Arc<ElementId>` 分配。
const PAGE_HOVER_TRANSITION_CHANNEL: u64 = 0x5041_4745_484F_5645;

pub(crate) fn page_hover(key: impl Into<SharedString>) -> impl Fn(&bool, &mut Window, &mut App) {
    let key = key.into();
    move |hovered, window, cx| {
        set_hovered(cx, key.as_ref(), *hovered);
        // 事件回调不在 paint/prepaint 阶段，只能标脏窗口；
        // 动画的后续帧由 render 内的 keyed transition 自己请求。
        window.refresh();
    }
}

pub(crate) fn page_hover_t(
    key: impl Into<SharedString>,
    window: &mut Window,
    cx: &mut App,
    ms: u64,
) -> f32 {
    let key = key.into();
    let hovered = crate::motion::hovered_page(key.as_ref());
    transition(
        ElementId::NamedInteger(key, PAGE_HOVER_TRANSITION_CHANNEL),
        if hovered { 1.0_f32 } else { 0.0 },
        motion(ms),
        window,
        cx,
    )
}
