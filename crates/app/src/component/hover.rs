//! 页面级悬停状态与悬停过渡。

use gpui::base::transition;
use gpui::{App, ElementId, SharedString, Window};

use super::super::motion::{motion, set_hovered};
use super::super::render_target;

/// 页面悬停过渡的固定 channel。使用独立的 `NamedInteger` 通道，
/// 既不与现有按字符串命名的 transition id 冲突，也不产生 `Arc<ElementId>` 分配。
const PAGE_HOVER_TRANSITION_CHANNEL: u64 = 0x5041_4745_484F_5645;

/// 记录控件所属视图实体并只通知该实体；`window` 在构造回调时位于 render 期。
pub(crate) fn page_hover(
    key: impl Into<SharedString>,
    window: &Window,
) -> impl Fn(&bool, &mut Window, &mut App) {
    let key = key.into();
    let target = window.current_view();
    move |hovered, _window, cx| {
        set_hovered(cx, key.as_ref(), *hovered);
        render_target::notify(target, cx);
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
