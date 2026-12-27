//! 渲染期当前区域视图与定向失效。
//!
//! 悬停回调、滚动补间等异步路径不再整窗刷新，而是通知当前
//! 承载控件的区域/子视图实体，由 GPUI 只重绘该实体与必要祖先。

use std::cell::Cell;

use gpui::{App, EntityId};

thread_local! {
    static CURRENT_REGION: Cell<Option<EntityId>> = const { Cell::new(None) };
}

pub(crate) struct RegionRenderGuard {
    previous: Option<EntityId>,
}

impl Drop for RegionRenderGuard {
    fn drop(&mut self) {
        CURRENT_REGION.with(|cell| cell.set(self.previous));
    }
}

/// 区域渲染期间记录当前区域实体；嵌套渲染时恢复上一层。
pub(crate) fn enter_region(region: EntityId) -> RegionRenderGuard {
    let previous = CURRENT_REGION.with(|cell| cell.replace(Some(region)));
    RegionRenderGuard { previous }
}

pub(crate) fn current_region() -> Option<EntityId> {
    CURRENT_REGION.with(Cell::get)
}

/// 只通知目标视图实体；GPUI 会按渲染树补齐必要祖先。
pub(crate) fn notify(target: EntityId, cx: &mut App) {
    cx.notify(target);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_region_guard_restores_outer_target() {
        let outer = EntityId::from(1);
        let inner = EntityId::from(2);
        {
            let _outer = enter_region(outer);
            assert_eq!(current_region(), Some(outer));
            {
                let _inner = enter_region(inner);
                assert_eq!(current_region(), Some(inner));
            }
            assert_eq!(current_region(), Some(outer));
        }
        assert_eq!(current_region(), None);
    }
}
