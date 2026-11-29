//! 参考 HTML 的交互过渡：统一的缓动曲线与时长。
//!
//! 组件自身不存储动画状态；每个控件在渲染时用唯一的 id 调用
//! `gpui::base::transition`，由 GPUI 在帧间插值。

use std::cell::RefCell;
use std::time::Duration;

use gpui::base::{Easing, Transition};
use gpui::{App, Entity};

use super::AppView;

thread_local! {
    /// 渲染期可直接读取的悬停快照：渲染 `AppView` 时不能再 `read` 它自身。
    static HOVERED_PAGE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// 渲染期查询当前悬停的控件。
pub fn hovered_page(key: &str) -> bool {
    HOVERED_PAGE.with(|slot| slot.borrow().as_deref() == Some(key))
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

/// 页面/播放条控件的悬停状态统一存于 `AppView`，同一时刻只有一个控件在悬停。
pub fn set_hovered(view: &Entity<AppView>, cx: &mut App, key: &str, hovered: bool) {
    HOVERED_PAGE.with(|slot| {
        let next = if hovered { Some(key.to_string()) } else { None };
        if *slot.borrow() != next {
            *slot.borrow_mut() = next;
        }
    });
    view.update(cx, |this, cx| {
        if hovered {
            if this.hovered_page.as_deref() != Some(key) {
                this.hovered_page = Some(key.to_string());
                cx.notify();
            }
        } else if this.hovered_page.as_deref() == Some(key) {
            this.hovered_page = None;
            cx.notify();
        }
    });
}
