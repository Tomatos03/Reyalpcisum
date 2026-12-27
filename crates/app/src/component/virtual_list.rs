//! 通用虚拟列表接线：固定行高列表与逐行高度窗口化列表。

use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::ops::Range;
use std::rc::Rc;

use gpui::base::{v_virtual_list, VirtualListScrollHandle};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, point, AnyElement, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, StatefulInteractiveElement as _, Styled as _, Window,
};

use super::super::smooth_scroll::{self, SmoothScroll};
use super::super::AppShell;

/// 固定行高的虚拟列表接线规格；只描述几何与身份，不描述行内容。
pub(crate) struct VirtualListSpec {
    pub id: &'static str,
    pub scroll: VirtualListScrollHandle,
    pub row_height: Pixels,
    /// 每行条目数；非网格列表填 1。窗口缩放改变列数时靠它换算顶部条目。
    pub columns: usize,
    pub rows: usize,
    pub height: Pixels,
}

/// 所有虚拟列表共用的构造入口：尺寸表、高度、滚动跟踪与平滑接入。
/// 行内容由调用方的闭包决定，避免各页面重复复制样板。
pub(crate) fn virtual_rows(
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    spec: VirtualListSpec,
    render: impl Fn(&mut AppShell, Range<usize>, &mut Window, &mut Context<AppShell>) -> Vec<AnyElement>
        + 'static,
) -> AnyElement {
    let shell = cx.entity();
    let handle = spec.scroll.base_handle().clone();
    let row_height = spec.row_height.as_f32().max(1.0);
    let columns = spec.columns.max(1);
    // 新内容高度下的最大偏移：行高/列数变化后先用它夹取旧位置。
    let max_offset = (row_height * spec.rows as f32 - spec.height.as_f32()).max(0.0);
    let sizes = smooth.update(cx, |this, _| {
        if let Some(previous) = this.update_row_metrics(spec.id, row_height, columns) {
            // 尺寸变化才重锚定：用户正常滚动不会进入这里。
            let offset = handle.offset();
            let y = smooth_scroll::reanchor_offset(
                offset.y.as_f32(),
                previous.row_height,
                row_height,
                previous.columns,
                columns,
                max_offset,
            );
            handle.set_offset(point(offset.x, gpui::px(y)));
            this.cancel_animation(spec.id);
        }
        this.size_table(spec.id, spec.rows, row_height)
    });
    let host = smooth.clone();
    let render_rows = move |_: &mut SmoothScroll,
                            range: Range<usize>,
                            window: &mut Window,
                            cx: &mut Context<SmoothScroll>| {
        let shell = shell.clone();
        shell.update(cx, |shell, shell_cx| render(shell, range, window, shell_cx))
    };
    smooth_scroll::smooth_virtual_list(
        cx,
        smooth,
        spec.id,
        &spec.scroll,
        v_virtual_list(host, spec.id, sizes, render_rows)
            .w_full()
            .h(spec.height)
            .track_scroll(&spec.scroll),
    )
    .into_any_element()
}

/// 网格行高固定时按行虚拟化：数据超过一屏也只构建可见行。
pub(crate) fn virtual_grid_height(window: &Window, rows: usize, row_height: Pixels) -> Pixels {
    // 260 是标题/筛选区域占用的固定高度，与行高一样都是逻辑像素。
    let available = crate::metrics::window_content_size(window).height.as_f32() - 260.0;
    let max_rows = (available / row_height.as_f32()).floor().clamp(2.0, 6.0) as usize;
    gpui::px(row_height.as_f32() * rows.min(max_rows).max(1) as f32)
}

/// 每行至少保留 1px，避免非有限或非正高度破坏容器几何。
const MIN_ROW_HEIGHT: f32 = 1.0;

fn sanitize_row_height(height: f32) -> f32 {
    if height.is_finite() && height > 0.0 {
        height.max(MIN_ROW_HEIGHT)
    } else {
        MIN_ROW_HEIGHT
    }
}

/// 逐行高度几何：行高、行起始偏移前缀和与可廉价比较的 fingerprint。
///
/// 统一行高列表不需要为每一行复制高度，因此单独用 `Uniform` 表示；
/// 只有逐行高度网格才分配前缀和数组。平滑滚动缓存几何时只复制引用。
#[derive(Clone, Debug)]
pub(crate) struct RowGeometry {
    kind: RowGeometryKind,
    fingerprint: u64,
}

#[derive(Clone, Debug)]
enum RowGeometryKind {
    Uniform {
        height: f32,
        rows: usize,
    },
    /// 逐行独立高度：当前生产路径只使用统一行高，保留给混合高度列表与
    /// 滚动补偿的回归测试。
    #[allow(dead_code)]
    Explicit {
        heights: Rc<[f32]>,
        offsets: Rc<[f32]>,
    },
}

/// 半像素量化：与旧的 0.5px 行高变化阈值保持一致，
/// 亚像素噪声不会每帧触发重锚定。
fn quantized_height(height: f32) -> u32 {
    (height * 2.0).round() as u32
}

impl RowGeometry {
    /// 所有行同高的列表（歌曲表、队列、资料卡等）。
    pub(crate) fn uniform(row_height: Pixels, rows: usize) -> Self {
        let height = sanitize_row_height(row_height.as_f32());
        let mut hasher = DefaultHasher::new();
        hasher.write_u8(0);
        hasher.write_u32(quantized_height(height));
        hasher.write_usize(rows);
        Self {
            kind: RowGeometryKind::Uniform { height, rows },
            fingerprint: hasher.finish(),
        }
    }

    /// 逐行高度网格：高度按渲染顺序给出，内部做最小安全值处理。
    /// 生产网格已统一行高，保留给混合高度场景与测试。
    #[allow(dead_code)]
    pub(crate) fn from_heights(heights: impl IntoIterator<Item = Pixels>) -> Self {
        let mut values = Vec::new();
        let mut offsets = Vec::with_capacity(1);
        offsets.push(0.0);
        let mut total = 0.0;
        let mut hasher = DefaultHasher::new();
        hasher.write_u8(1);
        for height in heights {
            let height = sanitize_row_height(height.as_f32());
            values.push(height);
            total += height;
            offsets.push(total);
            hasher.write_u32(quantized_height(height));
        }
        hasher.write_usize(values.len());
        Self {
            kind: RowGeometryKind::Explicit {
                heights: values.into(),
                offsets: offsets.into(),
            },
            fingerprint: hasher.finish(),
        }
    }

    pub(crate) fn rows(&self) -> usize {
        match &self.kind {
            RowGeometryKind::Uniform { rows, .. } => *rows,
            RowGeometryKind::Explicit { heights, .. } => heights.len(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.rows() == 0
    }

    pub(crate) fn total_height(&self) -> Pixels {
        match &self.kind {
            RowGeometryKind::Uniform { height, rows } => gpui::px(height * *rows as f32),
            RowGeometryKind::Explicit { offsets, .. } => gpui::px(offsets[self.rows()]),
        }
    }

    pub(crate) fn height(&self, row: usize) -> Pixels {
        match &self.kind {
            RowGeometryKind::Uniform { height, .. } => gpui::px(if row < self.rows() {
                *height
            } else {
                MIN_ROW_HEIGHT
            }),
            RowGeometryKind::Explicit { heights, .. } => {
                gpui::px(heights.get(row).copied().unwrap_or(MIN_ROW_HEIGHT))
            }
        }
    }

    pub(crate) fn offset(&self, row: usize) -> Pixels {
        gpui::px(self.offset_f32(row))
    }

    /// 行数、行高（半像素量化）与顺序都未变化时视为同一几何。
    pub(crate) fn same_geometry(&self, other: &Self) -> bool {
        self.fingerprint == other.fingerprint && self.rows() == other.rows()
    }

    fn offset_f32(&self, row: usize) -> f32 {
        match &self.kind {
            RowGeometryKind::Uniform { height, rows } => height * row.min(*rows) as f32,
            RowGeometryKind::Explicit { offsets, .. } => offsets[row.min(self.rows())],
        }
    }

    /// 列表内部坐标 `local_y` 所在的行；顶部以上归到首行，底部以下归到末行。
    pub(crate) fn row_at(&self, local_y: f32) -> usize {
        if self.is_empty() || local_y.is_nan() || local_y <= 0.0 {
            return 0;
        }
        if local_y == f32::INFINITY {
            return self.rows();
        }
        match &self.kind {
            RowGeometryKind::Uniform { height, .. } => {
                ((local_y / *height).floor() as usize).min(self.rows())
            }
            RowGeometryKind::Explicit { offsets, .. } => offsets
                .partition_point(|&offset| offset <= local_y)
                .saturating_sub(1)
                .min(self.rows()),
        }
    }

    /// 起始偏移严格小于 `local_y` 的行数；用于求视口底部对应的末行。
    fn rows_before(&self, local_y: f32) -> usize {
        if local_y.is_nan() || local_y <= 0.0 {
            return 0;
        }
        if local_y == f32::INFINITY {
            return self.rows();
        }
        match &self.kind {
            RowGeometryKind::Uniform { height, .. } => {
                ((local_y / *height).ceil() as usize).min(self.rows())
            }
            RowGeometryKind::Explicit { offsets, .. } => {
                offsets[..self.rows()].partition_point(|&offset| offset < local_y)
            }
        }
    }
}

/// 页面滚动驱动的窗口化列表规格。列表元素仍是完整高度（撑开页面滚动区），
/// 但只创建与页面视口相交的那几行，避免随加载条数增长逐帧构建全部元素。
pub(crate) struct WindowedListSpec {
    pub id: &'static str,
    /// 记录列表在屏幕上的位置；不用于内部滚动，滚动完全由页面容器驱动。
    pub scroll: VirtualListScrollHandle,
    pub geometry: RowGeometry,
    /// 每行条目数；窗口缩放改变列数时用于把首个可见条目映射到新行。
    pub columns: usize,
}

/// 按页面视口计算可见行区间，并只构建这段行。
/// 列表容器保留完整高度以维持滚动条几何；可见行用绝对定位放到对应偏移。
const WINDOW_OVERSCAN: usize = 6;

/// 由页面视口与上一帧锚点推算当前可见行区间。
/// `scroll_delta` 为本帧页面滚动偏移减去上一帧偏移（向下滚动为负）。
/// 首行与末行都按行偏移前缀和二分，支持混合行高。
/// 区间始终满足 `start <= end <= rows`；空列表或无效尺寸返回空区间。
pub(crate) fn windowed_range(
    viewport_top: f32,
    viewport_height: f32,
    anchor_top: f32,
    scroll_delta: f32,
    geometry: &RowGeometry,
) -> Range<usize> {
    let rows = geometry.rows();
    if rows == 0
        || !viewport_top.is_finite()
        || !viewport_height.is_finite()
        || viewport_height <= 0.0
        || !anchor_top.is_finite()
        || !scroll_delta.is_finite()
    {
        return 0..0;
    }
    let list_top = anchor_top + scroll_delta;
    if !list_top.is_finite() {
        return 0..0;
    }
    let viewport_local_top = viewport_top - list_top;
    if !viewport_local_top.is_finite() {
        return 0..0;
    }

    // 首个可见行取「起始偏移 <= 视口顶部」的最后一行；列表下方时首行为 0。
    let visible_top = viewport_local_top.max(0.0);
    let first = geometry.row_at(visible_top).min(rows);
    let start = first.saturating_sub(WINDOW_OVERSCAN).min(rows);
    // 视口顶部可能落在行中间：从真实视口顶部累计一个视口高度，
    // 才能把跨越底边的最后一行也纳入构建范围。统一行高时比旧的
    // `ceil(viewport / row_height)` 多构建最多一行，由 overscan 吸收。
    let visible_bottom = visible_top + viewport_height;
    let visible_end = geometry.rows_before(visible_bottom);
    let end = visible_end.saturating_add(WINDOW_OVERSCAN).min(rows);
    start..end.max(start)
}

/// 页面滚动驱动的窗口化列表。
///
/// 不变量：每行高度来自同一份 `RowGeometry`。外层容器高度、可见块偏移
/// 与行槽位共用同一套实际像素，行内容顶部对齐，剩余高度即设计规定的
/// 行间距；wrapper 不裁剪溢出，允许悬停上浮与阴影越界。
pub(crate) fn windowed_rows(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: WindowedListSpec,
    render: impl Fn(&AppShell, Range<usize>, &mut Window, &mut Context<AppShell>) -> Vec<AnyElement>,
) -> AnyElement {
    let rows = spec.geometry.rows();
    let page = &view.scroll.content_scroll;
    let viewport = page.bounds();
    let has_viewport = viewport.size.height.as_f32() > 1.0;
    let viewport_top = if has_viewport {
        viewport.top().as_f32()
    } else {
        0.0
    };
    let viewport_height = if has_viewport {
        viewport.size.height.as_f32()
    } else {
        crate::metrics::window_content_size(window).height.as_f32() - 160.0
    };

    // 锚点 bounds 来自上一帧；补上这一帧页面滚动的位移得到当前列表顶部。
    let anchor = spec.scroll.base_handle().bounds();
    let previous_scroll = smooth.read(cx).previous_page_scroll_y.as_f32();
    let current_scroll = page.offset().y.as_f32();
    let (anchor_top, mut scroll_delta) = if anchor.size.height.as_f32() > 0.0 {
        (anchor.top().as_f32(), current_scroll - previous_scroll)
    } else {
        // 首帧还没有锚点：列表顶部按视口顶部处理。
        (viewport_top, 0.0)
    };

    // 窗口缩放会在同一帧里改变行高与视口尺寸：本帧偏移差来自布局，
    // 不能当成用户滚动。行高几何变化时把差值补偿到页面偏移上，
    // 让表格首个可见内容锚点保持在原位；其余情况偏移差按 0 处理。
    let resized = smooth.update(cx, |this, _| {
        this.update_windowed_metrics(spec.id, &spec.geometry, spec.columns, viewport_height)
    });
    if let Some((previous_geometry, previous_columns)) = resized.as_ref() {
        let compensation = smooth_scroll::windowed_scroll_compensation(
            viewport_top,
            anchor_top,
            previous_geometry,
            *previous_columns,
            &spec.geometry,
            spec.columns,
        );
        scroll_delta = 0.0;
        if compensation.abs() > 0.01 {
            let max = page.max_offset().y.as_f32().max(0.0);
            let next = (current_scroll - compensation).clamp(-max, 0.0);
            if (next - current_scroll).abs() > 0.01 {
                page.set_offset(point(page.offset().x, gpui::px(next)));
                // 补偿造成的页面偏移变化不是用户滚动：同步增量基准、
                // 并停掉页面滚动动画，避免弹簧把位置拉回旧目标。
                smooth.update(cx, |this, _| {
                    this.anchor_page_scroll(gpui::px(next));
                    this.cancel_animation("app-content");
                });
                scroll_delta = next - current_scroll;
            }
        }
    }

    let mut range = windowed_range(
        viewport_top,
        viewport_height,
        anchor_top,
        scroll_delta,
        &spec.geometry,
    );
    if resized.is_some() && !range.is_empty() {
        // 尺寸变化的那一帧，锚点与最终布局可能还差一段（页面偏移会被重新
        // 夹取）：上下各多留一段缓冲，避免顶部出现未构建的空白行。
        let start = range.start.saturating_sub(WINDOW_OVERSCAN);
        let end = range.end.saturating_add(WINDOW_OVERSCAN).min(rows);
        range = start..end.max(start);
    }
    let children = if !range.is_empty() {
        render(view, range.clone(), window, cx)
            .into_iter()
            .enumerate()
            .map(|(offset, row)| {
                // 每个可见行按自己的几何高度占位：行槽位的剩余高度
                // 才是设计规定的行间距；wrapper 不裁剪溢出。
                let index = range.start + offset;
                div()
                    .w_full()
                    .h(spec.geometry.height(index))
                    .flex_shrink_0()
                    .child(row)
                    .into_any_element()
            })
            .collect()
    } else {
        Vec::new()
    };

    // 容器高度、绝对定位子项与每行实际高度必须使用同一套实际像素，
    // 不能再经过一次换算，否则会出现空白行或行重叠。
    div()
        .id(spec.id)
        .relative()
        .w_full()
        .h(spec.geometry.total_height())
        .track_scroll(spec.scroll.base_handle())
        .when(!children.is_empty(), |el| {
            el.child(
                div()
                    .absolute()
                    .top(spec.geometry.offset(range.start))
                    .left(gpui::px(0.0))
                    .right(gpui::px(0.0))
                    .children(children),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(heights: &[f32]) -> RowGeometry {
        RowGeometry::from_heights(heights.iter().copied().map(gpui::px))
    }

    fn uniform(height: f32, rows: usize) -> RowGeometry {
        RowGeometry::uniform(gpui::px(height), rows)
    }

    fn mixed_rows() -> RowGeometry {
        // 30 行，行高按 60/90/60 循环，验证跨行高差异的边界。
        let heights: Vec<f32> = (0..30)
            .map(|index| match index % 3 {
                1 => 90.0,
                _ => 60.0,
            })
            .collect();
        geometry(&heights)
    }

    #[test]
    fn geometry_offsets_follow_row_heights() {
        let geometry = geometry(&[60.0, 90.0, 60.0]);
        assert_eq!(geometry.rows(), 3);
        assert_eq!(geometry.total_height(), gpui::px(210.0));
        assert_eq!(geometry.offset(0), gpui::px(0.0));
        assert_eq!(geometry.offset(1), gpui::px(60.0));
        assert_eq!(geometry.offset(2), gpui::px(150.0));
        assert_eq!(geometry.offset(3), gpui::px(210.0));
        assert_eq!(geometry.height(1), gpui::px(90.0));
    }

    #[test]
    fn uniform_geometry_matches_explicit_for_same_heights() {
        let uniform = uniform(60.0, 30);
        let explicit = geometry(&[60.0; 30]);
        assert_eq!(uniform.rows(), explicit.rows());
        assert_eq!(uniform.total_height(), explicit.total_height());
        for row in [0, 1, 9, 29, 30] {
            assert_eq!(uniform.offset(row), explicit.offset(row));
            assert_eq!(uniform.height(row), explicit.height(row));
        }
        for y in [0.0, 15.0, 60.0, 61.0, 1799.0, 1800.0] {
            assert_eq!(uniform.row_at(y), explicit.row_at(y));
            assert_eq!(uniform.rows_before(y), explicit.rows_before(y));
        }
    }

    #[test]
    fn geometry_sanitizes_invalid_heights() {
        let geometry = geometry(&[f32::NAN, 0.0, -5.0, 60.0]);
        assert_eq!(geometry.rows(), 4);
        assert_eq!(geometry.height(0), gpui::px(MIN_ROW_HEIGHT));
        assert_eq!(geometry.height(1), gpui::px(MIN_ROW_HEIGHT));
        assert_eq!(geometry.height(2), gpui::px(MIN_ROW_HEIGHT));
        assert_eq!(geometry.total_height(), gpui::px(63.0));
    }

    #[test]
    fn windowed_range_starts_at_zero_before_list_reaches_viewport() {
        let range = windowed_range(0.0, 600.0, 300.0, 0.0, &uniform(60.0, 100));
        assert_eq!(range.start, 0);
        assert_eq!(range.end, 10 + WINDOW_OVERSCAN);
    }

    #[test]
    fn windowed_range_follows_page_scroll_and_clamps_to_rows() {
        // 列表顶部在上一帧位于 -100，本帧再向下滚 120px，视口从 0 开始。
        let range = windowed_range(0.0, 600.0, -100.0, -120.0, &uniform(60.0, 100));
        assert_eq!(range.start, 3 - WINDOW_OVERSCAN.min(3));
        // 视口顶部落在第 3 行内，底部越过第 13 行起点：末行取 14 + overscan。
        assert_eq!(range.end, 14 + WINDOW_OVERSCAN);

        let tail = windowed_range(0.0, 600.0, -5800.0, 0.0, &uniform(60.0, 100));
        assert_eq!(tail.end, 100);
    }

    #[test]
    fn windowed_range_is_empty_for_empty_list_or_degenerate_viewport() {
        assert_eq!(windowed_range(0.0, 600.0, 0.0, 0.0, &geometry(&[])), 0..0);
        assert_eq!(
            windowed_range(0.0, 0.0, 0.0, 0.0, &uniform(60.0, 100)),
            0..0
        );
        assert_eq!(
            windowed_range(f32::NAN, 600.0, 0.0, 0.0, &uniform(60.0, 100)),
            0..0
        );
    }

    #[test]
    fn windowed_range_clamps_both_ends_to_rows() {
        // 列表完全滚出视口上方：start 与 end 都必须夹到 rows。
        let range = windowed_range(0.0, 600.0, -9000.0, 0.0, &uniform(60.0, 100));
        assert!(range.start <= range.end);
        assert_eq!(range.end, 100);
        assert!(range.end <= 100);

        // 列表还在视口下方：从 0 开始，不出现反向区间。
        let range = windowed_range(0.0, 600.0, 400.0, 0.0, &uniform(60.0, 30));
        assert_eq!(range.start, 0);
        assert!(range.end <= 30);
    }

    #[test]
    fn windowed_range_uses_current_row_height() {
        // 同一滚动位置下，行高变大后可见行数变少，首行也随行高换算。
        let tall = windowed_range(0.0, 600.0, -3000.0, 0.0, &uniform(60.0, 100));
        let taller = windowed_range(0.0, 600.0, -3000.0, 0.0, &uniform(90.0, 100));
        assert!(taller.end - taller.start < tall.end - tall.start);
        assert_eq!(taller.start, 33 - WINDOW_OVERSCAN);
    }

    #[test]
    fn windowed_range_uses_row_offsets_for_mixed_heights() {
        let geometry = mixed_rows();
        // 视口顶部落在第 9 行起点（偏移 630），底部 930 覆盖到第 13 行。
        let range = windowed_range(0.0, 300.0, -630.0, 0.0, &geometry);
        assert_eq!(range.start, 9 - WINDOW_OVERSCAN);
        assert_eq!(range.end, 14 + WINDOW_OVERSCAN);

        // 视口完全在列表下方时仍从 0 开始，且不超过总行数。
        let below = windowed_range(0.0, 300.0, 400.0, 0.0, &geometry);
        assert_eq!(below.start, 0);
        assert_eq!(below.end, 5 + WINDOW_OVERSCAN);

        // 列表完全滚出上方时末行夹到 rows。
        let above = windowed_range(0.0, 300.0, -9000.0, 0.0, &geometry);
        assert_eq!(above.end, geometry.rows());
        assert!(above.start <= above.end);
    }

    #[test]
    fn row_geometry_fingerprint_tracks_half_pixel_changes() {
        let base = geometry(&[60.0, 90.0, 60.0]);
        let same = geometry(&[60.2, 89.8, 60.2]);
        let changed = geometry(&[60.0, 91.0, 60.0]);
        assert!(base.same_geometry(&same));
        assert!(!base.same_geometry(&changed));
    }
}
