//! 视口懒加载区块：进入可见区域时才请求数据，避免首屏同时发起全部请求。
//!
//! 只负责几何判断与触发，不关心加载状态机本身：`Failed` 不会自动重试，
//! 重试入口仍由各视图的重试按钮提供。

use gpui::base::ElementExt as _;
use gpui::{div, Bounds, Context, IntoElement, ParentElement as _, Pixels, Styled as _};

use super::super::state::LazySection;
use super::super::AppShell;

/// 判断区块是否与页面视口相交。
///
/// 零尺寸（尚未完成布局或已折叠）一律视为不可见，避免首帧误触发。
fn bounds_intersect_viewport(bounds: Bounds<Pixels>, viewport: Bounds<Pixels>) -> bool {
    if bounds.size.width.as_f32() <= 0.0 || bounds.size.height.as_f32() <= 0.0 {
        return false;
    }
    if viewport.size.width.as_f32() <= 0.0 || viewport.size.height.as_f32() <= 0.0 {
        return false;
    }
    bounds.intersects(&viewport)
}

/// 区块进入视口时才触发一次加载；外层不引入额外布局。
///
/// `pending` 由调用方在 render 中直接读取自身状态传入：render 期间
/// `AppShell` 已被 GPUI 的 update 租约占用，不能再通过 `read(cx)` 读回。
pub(crate) fn lazy_section(
    cx: &mut Context<AppShell>,
    section: LazySection,
    pending: bool,
    content: impl IntoElement,
) -> impl IntoElement {
    // 只有 Idle 才需要挂可见性监听：Loading/Ready/Failed 再挂只会每帧空跑一次
    // view.update；Failed 的重试由视图按钮手动触发。
    if !pending {
        return content.into_any_element();
    }
    let view = cx.entity().downgrade();
    div()
        .w_full()
        .on_prepaint(move |bounds, _window, cx| {
            let _ = view.update(cx, |this, cx| {
                if !this.lazy_section_pending(section) {
                    return;
                }
                if !bounds_intersect_viewport(bounds, this.scroll.content_scroll.bounds()) {
                    return;
                }
                this.trigger_lazy_section(section, cx);
            });
        })
        .child(content)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui::{bounds, point, px, size, Bounds, Pixels};

    use super::bounds_intersect_viewport;

    fn b(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        bounds(point(px(x), px(y)), size(px(width), px(height)))
    }

    #[test]
    fn bounds_fully_above_viewport_are_not_visible() {
        let viewport = b(0.0, 0.0, 300.0, 500.0);
        assert!(!bounds_intersect_viewport(
            b(0.0, -80.0, 100.0, 40.0),
            viewport
        ));
        // 下边缘刚好贴着视口上边缘：不算可见。
        assert!(!bounds_intersect_viewport(
            b(0.0, -40.0, 100.0, 40.0),
            viewport
        ));
    }

    #[test]
    fn bounds_fully_below_viewport_are_not_visible() {
        let viewport = b(0.0, 0.0, 300.0, 500.0);
        assert!(!bounds_intersect_viewport(
            b(0.0, 540.0, 100.0, 40.0),
            viewport
        ));
        // 上边缘刚好贴着视口下边缘：不算可见。
        assert!(!bounds_intersect_viewport(
            b(0.0, 500.0, 100.0, 40.0),
            viewport
        ));
    }

    #[test]
    fn partially_or_fully_intersecting_bounds_are_visible() {
        let viewport = b(0.0, 0.0, 300.0, 500.0);
        // 部分重叠。
        assert!(bounds_intersect_viewport(
            b(0.0, 480.0, 100.0, 40.0),
            viewport
        ));
        // 完全位于视口内。
        assert!(bounds_intersect_viewport(
            b(0.0, 100.0, 100.0, 40.0),
            viewport
        ));
        // 区块比视口更大，视口完全落在区块内。
        assert!(bounds_intersect_viewport(
            b(0.0, -100.0, 500.0, 900.0),
            viewport
        ));
    }

    #[test]
    fn zero_sized_bounds_are_not_visible() {
        let viewport = b(0.0, 0.0, 300.0, 500.0);
        assert!(!bounds_intersect_viewport(
            b(10.0, 10.0, 0.0, 40.0),
            viewport
        ));
        assert!(!bounds_intersect_viewport(
            b(10.0, 10.0, 40.0, 0.0),
            viewport
        ));
        assert!(!bounds_intersect_viewport(
            b(10.0, 10.0, 0.0, 0.0),
            viewport
        ));
    }

    #[test]
    fn zero_sized_viewport_is_not_visible() {
        let viewport = b(0.0, 0.0, 300.0, 0.0);
        assert!(!bounds_intersect_viewport(
            b(10.0, 10.0, 40.0, 40.0),
            viewport
        ));
    }
}
