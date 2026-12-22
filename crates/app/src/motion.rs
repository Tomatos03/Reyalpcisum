//! 参考 HTML 的交互过渡：统一的缓动曲线与时长。
//!
//! 组件自身不存储动画状态；每个控件在渲染时用唯一的 id 调用
//! `gpui::base::transition`，由 GPUI 在帧间插值。

use std::cell::RefCell;
use std::collections::HashSet;
use std::time::Duration;

use gpui::base::{Easing, Transition};
use gpui::App;

thread_local! {
    /// 渲染期可直接读取的悬停快照：渲染 `AppShell` 时不能再 `read` 它自身。
    static HOVERED_PAGE: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

/// 渲染期查询当前悬停的控件。
pub fn hovered_page(key: &str) -> bool {
    HOVERED_PAGE.with(|set| set.borrow().contains(key))
}

/// 对应参考稿的 `cubic-bezier(.25,.1,.25,1)`。
pub fn ease() -> Easing {
    Easing::CubicBezier {
        x1: 0.25,
        y1: 0.1,
        x2: 0.25,
        y2: 1.0,
    }
}

/// 按毫秒构造一条参考稿动效。
pub fn motion(milliseconds: u64) -> Transition {
    Transition::new(Duration::from_millis(milliseconds)).easing(ease())
}

/// 悬停状态只写局部快照，不再 `AppShell::notify()` 触发整棵树重建。
/// GPUI 自身的 hover 命中会请求重绘，过渡由 keyed state 自行插值。
pub fn set_hovered(_cx: &mut App, key: &str, hovered: bool) {
    HOVERED_PAGE.with(|set| {
        let mut set = set.borrow_mut();
        if hovered {
            set.insert(key.to_string());
        } else {
            set.remove(key);
        }
    });
}
