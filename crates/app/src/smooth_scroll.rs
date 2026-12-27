//! 滚轮平滑滚动：在捕获阶段接管滚轮，用临界阻尼弹簧逼近滚动目标。
//!
//! GPUI 的原生滚动监听在冒泡阶段直接改 `ScrollHandle`。这里由覆盖窗口的
//! 透明 canvas 在捕获阶段先拿到事件，选中鼠标下最小的可滚动区域，直接更新
//! 弹簧目标并 `stop_propagation`；内层到边界时则让事件继续给外层。
//! 动画由独立 Entity 用 `window.on_next_frame` 驱动，只刷新窗口、不重建视图。

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use gpui::base::VirtualListScrollHandle;

use gpui::{
    canvas, point, px, size, Context, DispatchPhase, Entity, EntityId, IntoElement, IsZero, Pixels,
    Point, ScrollDelta, ScrollEvent, ScrollHandle, ScrollSource, Size, Styled as _, WeakEntity,
    Window,
};

use super::component::virtual_list::RowGeometry;
use super::render_target;
use super::AppShell;

/// 弹簧刚度；越大越快贴近目标。
const STIFFNESS: f32 = 420.0;
/// 阻尼；接近临界阻尼（2*sqrt(STIFFNESS)），不产生明显回弹。
const DAMPING: f32 = 42.0;
/// 单帧积分上限，避免掉帧时弹簧发散。
const MAX_FRAME: f32 = 1.0 / 30.0;
/// 子步长上限，保证显式积分稳定。
const SUBSTEP: f32 = 1.0 / 120.0;

#[derive(Clone, Copy)]
struct SpringAxis {
    position: f32,
    velocity: f32,
    target: f32,
}

impl SpringAxis {
    fn new(offset: f32) -> Self {
        Self {
            position: offset,
            velocity: 0.0,
            target: offset,
        }
    }

    fn integrate(&mut self, max: f32, dt: f32) -> bool {
        self.target = self.target.clamp(-max, 0.0);
        let steps = ((dt / SUBSTEP).ceil() as usize).max(1);
        let h = dt / steps as f32;
        for _ in 0..steps {
            let accel = (self.target - self.position) * STIFFNESS - self.velocity * DAMPING;
            self.velocity += accel * h;
            self.position += self.velocity * h;
        }
        if self.position > 0.0 {
            self.position = 0.0;
            self.velocity = 0.0;
        } else if self.position < -max {
            self.position = -max;
            self.velocity = 0.0;
        }
        (self.target - self.position).abs() < 0.15 && self.velocity.abs() < 1.0
    }
}

#[derive(Clone)]
struct WheelAnimation {
    handle: ScrollHandle,
    x: SpringAxis,
    y: SpringAxis,
    last_frame: Instant,
    last_written: Point<Pixels>,
    /// 程序化滚动（如队列定位）还没有被用户输入接管。
    programmatic: bool,
    /// 该滚动区域所属视图；每帧推进后定向通知它，不再整窗刷新。
    target: Option<EntityId>,
}

impl WheelAnimation {
    fn new(
        handle: ScrollHandle,
        offset: Point<Pixels>,
        now: Instant,
        target: Option<EntityId>,
    ) -> Self {
        Self {
            handle,
            x: SpringAxis::new(offset.x.as_f32()),
            y: SpringAxis::new(offset.y.as_f32()),
            last_frame: now,
            last_written: offset,
            programmatic: false,
            target,
        }
    }

    fn offset(&self) -> Point<Pixels> {
        point(px(self.x.position), px(self.y.position))
    }

    /// 推进一帧。每帧按当前内容尺寸重新夹取目标，分页加载后也能继续滚到底。
    fn step(&mut self, now: Instant) -> bool {
        let current = self.handle.offset();
        let dx = current.x.as_f32() - self.last_written.x.as_f32();
        let dy = current.y.as_f32() - self.last_written.y.as_f32();
        if dx.abs() > 8.0 || dy.abs() > 8.0 {
            // 轨道点击/键盘翻页：保留旧位置，把新位置作为弹簧目标。
            self.x.target = current.x.as_f32();
            self.y.target = current.y.as_f32();
            self.x.velocity = 0.0;
            self.y.velocity = 0.0;
            self.programmatic = false;
        } else if dx.abs() > 0.5 || dy.abs() > 0.5 {
            // 拖动滑块或分页布局的小幅偏移：整体平移目标，避免和输入打架。
            self.x.position = current.x.as_f32();
            self.y.position = current.y.as_f32();
            if self.programmatic {
                // 程序化目标距离较远：任何外部拖动都必须优先，直接停在用户位置。
                self.x.target = current.x.as_f32();
                self.y.target = current.y.as_f32();
                self.x.velocity = 0.0;
                self.y.velocity = 0.0;
                self.programmatic = false;
            } else {
                self.x.target += dx;
                self.y.target += dy;
            }
        }

        let max = self.handle.max_offset();
        // 窗口缩放可能让最大偏移变小：位置与目标必须当帧一起夹取，
        // 否则弹簧会朝已经越界的目标回拉，表现为一帧回弹。
        let max_x = max.x.as_f32().max(0.0);
        let max_y = max.y.as_f32().max(0.0);
        self.x.position = self.x.position.clamp(-max_x, 0.0);
        self.x.target = self.x.target.clamp(-max_x, 0.0);
        self.y.position = self.y.position.clamp(-max_y, 0.0);
        self.y.target = self.y.target.clamp(-max_y, 0.0);
        let dt = now
            .duration_since(self.last_frame)
            .as_secs_f32()
            .clamp(0.0, MAX_FRAME);
        self.last_frame = now;
        let x_done = self.x.integrate(max.x.as_f32(), dt);
        let y_done = self.y.integrate(max.y.as_f32(), dt);
        let next = self.offset();
        self.last_written = next;
        self.handle.set_offset(next);
        x_done && y_done
    }
}

/// 虚拟列表上一帧的行几何：窗口缩放会同时改变行高与每行列数。
#[derive(Clone, Copy, Debug)]
pub(super) struct RowMetrics {
    pub(super) row_height: f32,
    pub(super) columns: usize,
}

impl RowMetrics {
    /// 行高变化超过半像素、或列数变化才算尺寸变化：避免亚像素噪声
    /// 每帧触发重锚定，同时也不会让缓慢累积的变化永远漏掉。
    fn differs(self, row_height: f32, columns: usize) -> bool {
        self.columns != columns || (self.row_height - row_height).abs() >= 0.5
    }
}

/// 虚拟列表尺寸表：行数或行高的位模式变化时才重建。
struct SizeTableEntry {
    rows: usize,
    row_height_bits: u32,
    sizes: Rc<Vec<Size<Pixels>>>,
}

fn size_table_matches(entry: Option<&SizeTableEntry>, rows: usize, row_height_bits: u32) -> bool {
    entry.is_some_and(|entry| entry.rows == rows && entry.row_height_bits == row_height_bits)
}

fn build_size_table(rows: usize, row_height: f32) -> Rc<Vec<Size<Pixels>>> {
    Rc::new(vec![size(px(0.0), px(row_height)); rows])
}

/// 页面滚动窗口化列表上一帧的行几何、列数与视口高度。
struct WindowedMetrics {
    geometry: RowGeometry,
    columns: usize,
    viewport_height: f32,
}

/// 一个可滚动区域：滚轮命中用 handle，推进后定向通知 target。
struct ScrollArea {
    handle: ScrollHandle,
    target: EntityId,
    owner: EntityId,
}

/// 按区域 id 保存动画与当前可滚动区域。
pub(super) struct SmoothScroll {
    enabled: bool,
    animations: HashMap<&'static str, WheelAnimation>,
    areas: HashMap<&'static str, ScrollArea>,
    /// 动画帧里回查分页状态；由 `AppShell::sync_smooth_scroll` 每帧登记。
    view: Option<WeakEntity<AppShell>>,
    /// 虚拟列表（行虚拟化网格）上一帧的行高与列数。
    row_metrics: HashMap<&'static str, RowMetrics>,
    /// 页面滚动窗口化列表上一帧的行几何与视口高度。
    windowed_metrics: HashMap<&'static str, WindowedMetrics>,
    /// 固定行高虚拟列表的尺寸表：每个 id 一条，天然有界。
    size_tables: HashMap<&'static str, SizeTableEntry>,
    ticker_running: bool,
    /// 最近两帧页面滚动偏移，供窗口化列表根据上一帧锚点推算当前可见区间。
    pub(super) last_page_scroll_y: Pixels,
    pub(super) previous_page_scroll_y: Pixels,
}

impl SmoothScroll {
    pub(super) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            animations: HashMap::new(),
            areas: HashMap::new(),
            view: None,
            row_metrics: HashMap::new(),
            windowed_metrics: HashMap::new(),
            size_tables: HashMap::new(),
            ticker_running: false,
            last_page_scroll_y: px(0.0),
            previous_page_scroll_y: px(0.0),
        }
    }

    /// 每个渲染帧开始时滚动一帧偏移快照。
    /// 必须无条件推进：静止时 previous == last == current，delta 才会归零，
    /// 否则会用旧增量持续平移可见区间。
    pub(super) fn begin_frame(&mut self, current: Pixels) {
        self.previous_page_scroll_y = self.last_page_scroll_y;
        self.last_page_scroll_y = current;
    }

    pub(super) fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        if !enabled {
            self.animations.clear();
        }
        self.enabled = enabled;
    }

    /// 记录本帧的行高/列数；只在确实发生变化时返回上一帧的值。
    /// 首帧返回 `None`，避免把初次布局当成尺寸变化去重锚定；
    /// 未达到阈值的小变化不覆盖缓存，多次累积后仍会触发。
    pub(super) fn update_row_metrics(
        &mut self,
        key: &'static str,
        row_height: f32,
        columns: usize,
    ) -> Option<RowMetrics> {
        let next = RowMetrics {
            row_height,
            columns,
        };
        match self.row_metrics.entry(key) {
            std::collections::hash_map::Entry::Vacant(vacant) => {
                vacant.insert(next);
                None
            }
            std::collections::hash_map::Entry::Occupied(mut occupied) => {
                if !occupied.get().differs(row_height, columns) {
                    return None;
                }
                let previous = *occupied.get();
                occupied.insert(next);
                Some(previous)
            }
        }
    }

    /// 记录本帧窗口化列表的行几何/列数/视口高度；只在变化时返回上一帧的快照。
    /// 行几何的 fingerprint 已按半像素量化，亚像素噪声不会频繁触发；
    /// 返回的快照只克隆几何内部的 `Rc`，不会每帧重新分配大数组。
    pub(super) fn update_windowed_metrics(
        &mut self,
        key: &'static str,
        geometry: &RowGeometry,
        columns: usize,
        viewport_height: f32,
    ) -> Option<(RowGeometry, usize)> {
        match self.windowed_metrics.entry(key) {
            std::collections::hash_map::Entry::Vacant(vacant) => {
                vacant.insert(WindowedMetrics {
                    geometry: geometry.clone(),
                    columns,
                    viewport_height,
                });
                None
            }
            std::collections::hash_map::Entry::Occupied(mut occupied) => {
                let previous = occupied.get();
                let geometry_changed = !previous.geometry.same_geometry(geometry);
                let columns_changed = previous.columns != columns;
                let viewport_changed = (previous.viewport_height - viewport_height).abs() >= 1.0;
                if !geometry_changed && !columns_changed && !viewport_changed {
                    return None;
                }
                let previous = (previous.geometry.clone(), previous.columns);
                occupied.insert(WindowedMetrics {
                    geometry: geometry.clone(),
                    columns,
                    viewport_height,
                });
                Some(previous)
            }
        }
    }

    /// 返回列表尺寸表；行数与行高（按 f32 位模式比较）不变时复用同一份 Rc。
    pub(super) fn size_table(
        &mut self,
        id: &'static str,
        rows: usize,
        row_height: f32,
    ) -> Rc<Vec<Size<Pixels>>> {
        let row_height_bits = row_height.to_bits();
        if let Some(entry) = self.size_tables.get(&id) {
            if size_table_matches(Some(entry), rows, row_height_bits) {
                return Rc::clone(&entry.sizes);
            }
        }
        let sizes = build_size_table(rows, row_height);
        self.size_tables.insert(
            id,
            SizeTableEntry {
                rows,
                row_height_bits,
                sizes: Rc::clone(&sizes),
            },
        );
        sizes
    }

    /// 该区域当前是否还有滚轮/程序化动画在推进。
    pub(super) fn is_animating(&self, key: &'static str) -> bool {
        self.animations.contains_key(&key)
    }

    /// 丢掉该区域的弹簧动画：重锚定之后不能让动画把位置拉回旧目标。
    pub(super) fn cancel_animation(&mut self, key: &'static str) {
        self.animations.remove(&key);
    }

    /// 布局偏移（窗口缩放补偿）后同步增量基准，避免下一帧把它当成用户滚动。
    pub(super) fn anchor_page_scroll(&mut self, offset: Pixels) {
        self.last_page_scroll_y = offset;
        self.previous_page_scroll_y = offset;
    }

    /// 最近一帧布局对应的页面滚动偏移；与虚拟列表锚点 bounds 来自同一布局帧。
    pub(super) fn frame_page_scroll_y(&self) -> Pixels {
        self.last_page_scroll_y
    }

    /// 程序化滚动入口：复用滚轮弹簧把区域平滑滚到目标偏移。
    /// 同区域已有动画时只改目标，不叠加第二个动画。
    pub(super) fn animate_to(
        &mut self,
        key: &'static str,
        handle: ScrollHandle,
        target: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let area_target = self.areas.get(key).map(|area| area.target).or_else(|| {
            self.view
                .as_ref()
                .and_then(|view| view.upgrade())
                .map(|view| view.entity_id())
        });
        if let Some(animation) = self.animations.get_mut(&key) {
            animation.x.target = animation.x.position;
            animation.y.target = target.y.as_f32();
            animation.last_frame = now;
            animation.programmatic = true;
            if area_target.is_some() {
                animation.target = area_target;
            }
        } else {
            let offset = handle.offset();
            let mut animation = WheelAnimation::new(handle, offset, now, area_target);
            animation.y.target = target.y.as_f32();
            animation.programmatic = true;
            self.animations.insert(key, animation);
        }
        if !self.ticker_running {
            self.ticker_running = true;
            schedule_tick(window, cx.weak_entity());
        }
    }

    /// 立即停止该区域的动画并把增量基准对齐到程序化跳转后的偏移。
    pub(super) fn snap_to(&mut self, key: &'static str, offset: Pixels) {
        self.cancel_animation(key);
        self.anchor_page_scroll(offset);
    }

    /// 清掉某个视图上一次渲染登记的区域；其他区域（如缓存未重绘的内容列表）保持不变。
    pub(super) fn clear_areas_owned_by(&mut self, owner: EntityId) {
        self.areas.retain(|_, area| area.owner != owner);
    }

    pub(super) fn register_area(
        &mut self,
        key: &'static str,
        handle: ScrollHandle,
        target: EntityId,
        owner: EntityId,
    ) {
        self.areas.insert(
            key,
            ScrollArea {
                handle,
                target,
                owner,
            },
        );
        if let Some(animation) = self.animations.get_mut(key) {
            animation.target = Some(target);
        }
    }

    /// 登记主视图，供动画帧在弹簧到边界后再次检查是否该补页。
    pub(super) fn set_view(&mut self, view: WeakEntity<AppShell>) {
        self.view = Some(view);
    }

    /// 捕获阶段选中最小可滚动区域并接管滚轮。
    /// 即使没有可滚动目标也要报告事件是否落在内容区，分页检查不能依赖 claim 成功。
    fn on_capture(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        reduced_motion: bool,
        cx: &mut Context<Self>,
    ) -> CaptureOutcome {
        let over_mv_page = self
            .areas
            .get("mv-page")
            .is_some_and(|area| area.handle.bounds().contains(&event.position));
        let in_content = !over_mv_page
            && self
                .areas
                .get("app-content")
                .is_some_and(|area| area.handle.bounds().contains(&event.position));
        let idle = CaptureOutcome {
            claimed: None,
            in_content: false,
        };
        if event.source != ScrollSource::Pointer {
            return idle;
        }
        let delta = event.delta.pixel_delta(window.line_height());
        if delta.x.is_zero() && delta.y.is_zero() {
            return idle;
        }
        let outcome = CaptureOutcome {
            claimed: None,
            in_content,
        };
        // 歌词区域按行滚动：拦截滚轮并交给歌词视图做整行步进，
        // 不走通用像素弹簧，避免快速/慢速滚动出现半行或失效。
        let over_lyrics = !over_mv_page
            && self
                .areas
                .get("immersive-lyrics-lines")
                .is_some_and(|area| area.handle.bounds().contains(&event.position));
        if over_lyrics && !delta.y.is_zero() {
            self.animations.remove("immersive-lyrics-lines");
            return CaptureOutcome {
                claimed: Some("immersive-lyrics-lines"),
                in_content,
            };
        }
        if !self.enabled || reduced_motion {
            return outcome;
        }

        let mut candidates: Vec<_> = self
            .areas
            .iter()
            .filter(|(_, area)| area.handle.bounds().contains(&event.position))
            .map(|(key, area)| {
                let bounds = area.handle.bounds();
                let size = bounds.size.width.as_f32() * bounds.size.height.as_f32();
                (*key, area.handle.clone(), area.target, size)
            })
            .collect();
        // MV 覆盖层铺满整个窗口，面积比背后的主内容区大；按面积排序会先
        // 命中最内层，但这里必须让覆盖层独占滚轮，否则背后页面会跟着滚。
        if over_mv_page {
            candidates.retain(|(key, _, _, _)| *key == "mv-page");
        }
        candidates.sort_by(|a, b| a.3.total_cmp(&b.3));

        for (key, handle, target, _) in candidates {
            let now = Instant::now();
            let offset = handle.offset();
            let from = self
                .animations
                .get(&key)
                .map(|animation| animation.offset())
                .unwrap_or(offset);
            let max = handle.max_offset();
            let to = point(
                px((from.x.as_f32() + delta.x.as_f32()).clamp(-max.x.as_f32(), 0.0)),
                px((from.y.as_f32() + delta.y.as_f32()).clamp(-max.y.as_f32(), 0.0)),
            );
            if to.x == from.x && to.y == from.y {
                // 当前区域到边界，继续尝试外层。
                self.animations.remove(&key);
                continue;
            }

            let animation = self
                .animations
                .entry(key)
                .or_insert_with(|| WheelAnimation::new(handle.clone(), from, now, Some(target)));
            animation.target = Some(target);
            animation.x.target = to.x.as_f32();
            animation.y.target = to.y.as_f32();
            animation.last_frame = now;
            animation.programmatic = false;
            if !self.ticker_running {
                self.ticker_running = true;
                schedule_tick(window, cx.weak_entity());
            }
            return CaptureOutcome {
                claimed: Some(key),
                in_content,
            };
        }
        outcome
    }

    /// 推进弹簧一帧；返回是否还有动画在进行，以及本帧需要重绘的目标视图。
    fn step(&mut self) -> (bool, Vec<EntityId>) {
        let now = Instant::now();
        let mut animating = false;
        let mut targets = Vec::new();
        let fallback = self
            .view
            .as_ref()
            .and_then(|view| view.upgrade())
            .map(|view| view.entity_id());
        self.animations.retain(|_, animation| {
            if let Some(target) = animation.target.or(fallback) {
                if !targets.contains(&target) {
                    targets.push(target);
                }
            }
            let done = animation.step(now);
            if done {
                let target = point(px(animation.x.target), px(animation.y.target));
                animation.handle.set_offset(target);
                animation.last_written = target;
            } else {
                animating = true;
            }
            !done
        });
        (animating, targets)
    }
}

/// 每帧推进弹簧后只通知该滚动区域所属视图重绘；偏移推进后再检查一次分页，
/// 一次大滚轮可能让弹簧在事件结束之后才到达底部。
fn schedule_tick(window: &mut Window, smooth: WeakEntity<SmoothScroll>) {
    window.on_next_frame(move |window, cx| {
        let Some(entity) = smooth.upgrade() else {
            return;
        };
        let mut animating = false;
        let mut targets = Vec::new();
        let mut view = None;
        entity.update(cx, |this, _| {
            let (still_animating, dirty_targets) = this.step();
            animating = still_animating;
            targets = dirty_targets;
            if !animating {
                this.ticker_running = false;
            }
            view = this.view.clone();
        });
        for target in targets {
            render_target::notify(target, cx);
        }
        if let Some(view) = view.and_then(|view| view.upgrade()) {
            view.update(cx, |this, cx| this.maybe_load_more_on_scroll(cx));
        }
        if animating {
            schedule_tick(window, smooth.clone());
        }
    });
}

/// 行高或列数变化后，把滚动偏移换算到「同一行、同一行内比例」的新位置。
///
/// `offset_y` 为当前滚动偏移（向下为负）。旧首行取 `floor(-offset_y / 旧行高)`，
/// 行内比例取小数部分；网格按旧列数把首行换算成顶部条目，再按新列数落回新首行，
/// 最后夹取到 `[-max_offset, 0]`，保证新内容高度下不越界。
///
/// 只在尺寸变化时调用，用户正常滚动不会经过这里。
pub(super) fn reanchor_offset(
    offset_y: f32,
    old_row_height: f32,
    new_row_height: f32,
    old_columns: usize,
    new_columns: usize,
    max_offset: f32,
) -> f32 {
    let old_height = if old_row_height.is_finite() && old_row_height > 0.0 {
        old_row_height
    } else {
        1.0
    };
    let new_height = if new_row_height.is_finite() && new_row_height > 0.0 {
        new_row_height
    } else {
        1.0
    };
    let old_columns = old_columns.max(1);
    let new_columns = new_columns.max(1);

    let scrolled = (-offset_y).max(0.0);
    let scrolled_rows = scrolled / old_height;
    let first = scrolled_rows.floor();
    let frac = scrolled_rows - first;
    let top_item = (first as usize).saturating_mul(old_columns);
    let new_first = top_item / new_columns;
    let next = -((new_first as f32 + frac) * new_height);
    if !next.is_finite() {
        return 0.0;
    }
    next.clamp(-max_offset.max(0.0), 0.0)
}

/// 行高几何或列数变化后页面滚动需要补偿的距离（正数表示往下滚）。
///
/// 先把视口顶部换算成旧几何中的「行 + 行内比例」，再按列数把该行
/// 顶部条目映射到新几何中的行，最后在新行中等比例落点：补偿量就是
/// 两套前缀偏移之差。列数不变时退化为同一行锚定；行数变化时夹到
/// 新表范围内，至少保证不跳回顶部、不越界。
pub(super) fn windowed_scroll_compensation(
    viewport_top: f32,
    list_top: f32,
    old_geometry: &RowGeometry,
    old_columns: usize,
    new_geometry: &RowGeometry,
    new_columns: usize,
) -> f32 {
    if old_geometry.is_empty()
        || new_geometry.is_empty()
        || !viewport_top.is_finite()
        || !list_top.is_finite()
    {
        return 0.0;
    }
    let relative = viewport_top - list_top;
    if !relative.is_finite() || relative <= 0.0 {
        return 0.0;
    }

    let old_row = old_geometry.row_at(relative).min(old_geometry.rows() - 1);
    let old_row_top = old_geometry.offset(old_row).as_f32();
    let old_row_height = old_geometry.height(old_row).as_f32();
    let intra_row = (relative - old_row_top).max(0.0);
    let intra_fraction = if old_row_height > 0.0 {
        (intra_row / old_row_height).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // 行顶部条目在重排后的新行；列数不变时新行就是旧行。
    let top_item = old_row.saturating_mul(old_columns.max(1));
    let new_row = (top_item / new_columns.max(1)).min(new_geometry.rows() - 1);
    let new_row_height = new_geometry.height(new_row).as_f32();
    let new_anchor = new_geometry.offset(new_row).as_f32() + intra_fraction * new_row_height;
    let old_anchor = old_row_top + intra_row;

    let compensation = new_anchor - old_anchor;
    if !compensation.is_finite() {
        return 0.0;
    }
    let limit = old_geometry
        .total_height()
        .as_f32()
        .max(new_geometry.total_height().as_f32())
        .max(0.0);
    compensation.clamp(-limit, limit)
}

/// 捕获阶段的结果：是否接管了某个区域，以及事件是否落在内容区。
#[derive(Clone, Copy)]
struct CaptureOutcome {
    claimed: Option<&'static str>,
    in_content: bool,
}

/// 覆盖窗口的透明 canvas：在捕获阶段接管滚轮，再让事件按 GPUI 原生路径流转。
pub(super) fn capture_layer(
    smooth: &Entity<SmoothScroll>,
    view: &Entity<AppShell>,
) -> impl IntoElement {
    let smooth = smooth.clone();
    let view = view.downgrade();
    canvas(
        |_, _, _| (),
        move |_, _, window, _cx| {
            let smooth = smooth.clone();
            let view = view.clone();
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let reduced = cx.reduce_motion();
                let outcome = smooth.update(cx, |this, smooth_cx| {
                    this.on_capture(event, window, reduced, smooth_cx)
                });
                let Some(view) = view.upgrade() else {
                    return;
                };
                // 内部虚拟列表/网格、内容区边界都不再 claim，但分页检查必须照常执行。
                let page_event = outcome.in_content
                    && !matches!(
                        outcome.claimed,
                        Some(
                            "mv-page"
                                | "immersive-lyrics-lines"
                                | "immersive-overlay"
                                | "album-description"
                        )
                    );
                if page_event {
                    view.update(cx, |this, cx| this.maybe_load_more_on_scroll(cx));
                    // 关闭平滑滚动时事件会继续冒泡到原生滚动容器，偏移要到下一帧
                    // 才生效；补一次帧末检查，保证大滚轮也能触发加载。
                    let deferred = view.downgrade();
                    window.on_next_frame(move |_, cx| {
                        if let Some(view) = deferred.upgrade() {
                            view.update(cx, |this, cx| this.maybe_load_more_on_scroll(cx));
                        }
                    });
                }
                let Some(key) = outcome.claimed else {
                    return;
                };
                if key == "immersive-lyrics-lines" {
                    let (delta_y, discrete_lines) = match event.delta {
                        ScrollDelta::Lines(delta) => (delta.y, true),
                        ScrollDelta::Pixels(delta) => (delta.y.as_f32(), false),
                    };
                    let lyrics = view.read(cx).immersive_lyrics.clone();
                    lyrics.update(cx, |lyrics, cx| {
                        lyrics.scroll_by_wheel(delta_y, discrete_lines, cx)
                    });
                }
                cx.stop_propagation();
            });
        },
    )
    .absolute()
    .inset_0()
}

/// 虚拟列表行渲染只把 Entity 当作 update 宿主；SmoothScroll 不挂载为视图，
/// 这里提供空 Render 以满足 `v_virtual_list` 的泛型约束。
impl gpui::Render for SmoothScroll {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        gpui::div()
    }
}

/// 虚拟列表自带滚动容器：注册其 handle 后原样返回，捕获层会统一处理滚轮。
pub(super) fn smooth_virtual_list(
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    key: &'static str,
    scroll: &VirtualListScrollHandle,
    list: impl IntoElement,
) -> impl IntoElement {
    let owner = render_target::current_region().unwrap_or_else(|| cx.entity().entity_id());
    smooth.update(cx, |this, _| {
        this.register_area(key, scroll.base_handle().clone(), owner, owner);
    });
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reanchor_keeps_row_and_fraction_when_row_height_changes() {
        // 旧行高 100，滚过 2.5 行；新行高 120 时仍停在 2.5 行。
        let y = reanchor_offset(-250.0, 100.0, 120.0, 1, 1, 10_000.0);
        assert_eq!(y, -300.0);

        // 向上滚动到 0.25 行。
        let y = reanchor_offset(-25.0, 100.0, 60.0, 1, 1, 10_000.0);
        assert_eq!(y, -15.0);
    }

    #[test]
    fn reanchor_maps_grid_top_item_across_column_changes() {
        // 旧网格 5 列、行高 100，滚过 2.5 行：首行 2，顶部条目 10。
        // 新网格 3 列时条目 10 落在第 3 行（10 / 3），行内比例保留。
        let y = reanchor_offset(-250.0, 100.0, 100.0, 5, 3, 10_000.0);
        assert_eq!(y, -350.0);

        // 列数变多：条目 10 在新网格（7 列）里落在第 1 行。
        let y = reanchor_offset(-250.0, 100.0, 100.0, 5, 7, 10_000.0);
        assert_eq!(y, -150.0);
    }

    #[test]
    fn reanchor_clamps_to_new_content_height() {
        // 新内容只允许滚到 180，旧位置的换算结果 -600 必须被夹住。
        let y = reanchor_offset(-250.0, 100.0, 200.0, 1, 1, 180.0);
        assert_eq!(y, -180.0);

        // 顶部附近不允许出现正偏移。
        let y = reanchor_offset(12.0, 100.0, 80.0, 1, 1, 500.0);
        assert_eq!(y, 0.0);
    }

    fn test_geometry(heights: &[f32]) -> RowGeometry {
        RowGeometry::from_heights(heights.iter().copied().map(px))
    }

    #[test]
    fn windowed_compensation_is_zero_for_identical_geometry() {
        let geometry = test_geometry(&[60.0, 90.0, 60.0]);
        assert_eq!(
            windowed_scroll_compensation(0.0, -160.0, &geometry, 1, &geometry, 1),
            0.0
        );
        // 列表在视口下方时不存在需要保持的内容锚点。
        assert_eq!(
            windowed_scroll_compensation(0.0, 350.0, &geometry, 1, &geometry, 1),
            0.0
        );
    }

    #[test]
    fn windowed_compensation_tracks_growth_above_viewport() {
        // 视口顶部在旧表第 2 行内 10px；首行变高 30px 后整体下移 30px。
        let old = test_geometry(&[60.0, 90.0, 60.0]);
        let new = test_geometry(&[90.0, 90.0, 60.0]);
        let compensation = windowed_scroll_compensation(0.0, -160.0, &old, 1, &new, 1);
        assert!((compensation - 30.0).abs() < 0.001);
    }

    #[test]
    fn windowed_compensation_tracks_shrink_above_viewport() {
        // 第 1 行变矮 30px：内容上移，补偿量为负（页面需要往回滚）。
        let old = test_geometry(&[60.0, 90.0, 60.0]);
        let new = test_geometry(&[60.0, 60.0, 60.0]);
        let compensation = windowed_scroll_compensation(0.0, -160.0, &old, 1, &new, 1);
        assert!((compensation + 30.0).abs() < 0.001);
    }

    #[test]
    fn windowed_compensation_maps_top_item_across_column_changes() {
        // 旧表 25 行 × 4 列，滚到第 10 行（顶部条目 40）；
        // 新表 50 行 × 2 列，条目 40 落在第 20 行，需要多滚 1000px。
        let old = RowGeometry::uniform(px(100.0), 25);
        let new = RowGeometry::uniform(px(100.0), 50);
        let compensation = windowed_scroll_compensation(0.0, -1000.0, &old, 4, &new, 2);
        assert!((compensation - 1000.0).abs() < 0.001);
    }

    #[test]
    fn windowed_compensation_is_safe_for_empty_or_non_finite_inputs() {
        let empty = RowGeometry::from_heights([]);
        let geometry = test_geometry(&[60.0]);
        assert_eq!(
            windowed_scroll_compensation(0.0, 0.0, &empty, 1, &geometry, 1),
            0.0
        );
        assert_eq!(
            windowed_scroll_compensation(0.0, 0.0, &geometry, 1, &empty, 1),
            0.0
        );
        assert_eq!(
            windowed_scroll_compensation(f32::NAN, 0.0, &geometry, 1, &geometry, 1),
            0.0
        );
        assert_eq!(
            windowed_scroll_compensation(0.0, f32::INFINITY, &geometry, 1, &geometry, 1),
            0.0
        );
    }

    #[test]
    fn areas_track_owner_and_target_for_targeted_scroll_notify() {
        let mut smooth = SmoothScroll::new(true);
        let tracks_target = EntityId::from(10);
        let content_owner = EntityId::from(20);
        smooth.register_area("tracks", ScrollHandle::new(), tracks_target, content_owner);
        let root_area_target = EntityId::from(11);
        let root_owner = EntityId::from(21);
        smooth.register_area(
            "app-content",
            ScrollHandle::new(),
            root_area_target,
            root_owner,
        );

        smooth.clear_areas_owned_by(content_owner);
        assert!(!smooth.areas.contains_key("tracks"));
        assert!(smooth.areas.contains_key("app-content"));
        assert_eq!(
            smooth.areas.get("app-content").map(|area| area.target),
            Some(root_area_target)
        );
    }

    #[test]
    fn begin_frame_resets_scroll_delta_when_idle() {
        let mut smooth = SmoothScroll::new(false);
        smooth.begin_frame(px(-10.0));
        assert_eq!(smooth.previous_page_scroll_y, px(0.0));
        smooth.begin_frame(px(-20.0));
        assert_eq!(smooth.previous_page_scroll_y, px(-10.0));
        // 静止帧必须把 delta 归零，否则窗口化列表会持续偏移。
        smooth.begin_frame(px(-20.0));
        assert_eq!(smooth.previous_page_scroll_y, px(-20.0));
        assert_eq!(smooth.last_page_scroll_y, px(-20.0));
    }

    #[test]
    fn size_table_helpers_check_geometry_and_build_rows() {
        let entry = SizeTableEntry {
            rows: 2,
            row_height_bits: 8.0f32.to_bits(),
            sizes: build_size_table(2, 8.0),
        };
        assert!(size_table_matches(Some(&entry), 2, 8.0f32.to_bits()));
        assert!(!size_table_matches(Some(&entry), 3, 8.0f32.to_bits()));
        assert!(!size_table_matches(None, 2, 8.0f32.to_bits()));
        assert_eq!(build_size_table(2, 8.0).len(), 2);
    }

    #[test]
    fn size_table_reuses_rc_for_identical_geometry() {
        let mut smooth = SmoothScroll::new(false);
        let first = smooth.size_table("tracks", 12, 88.0);
        let second = smooth.size_table("tracks", 12, 88.0);
        assert!(Rc::ptr_eq(&first, &second));
        assert_eq!(second.len(), 12);
        assert_eq!(second[0].height, px(88.0));
    }

    #[test]
    fn size_table_rebuilds_when_rows_change() {
        let mut smooth = SmoothScroll::new(false);
        let first = smooth.size_table("tracks", 12, 88.0);
        let second = smooth.size_table("tracks", 13, 88.0);
        assert!(!Rc::ptr_eq(&first, &second));
        assert_eq!(second.len(), 13);
    }

    #[test]
    fn size_table_rebuilds_when_row_height_changes() {
        let mut smooth = SmoothScroll::new(false);
        let first = smooth.size_table("tracks", 12, 88.0);
        let second = smooth.size_table("tracks", 12, 88.5);
        assert!(!Rc::ptr_eq(&first, &second));
        assert_eq!(second[0].height, px(88.5));
    }

    #[test]
    fn size_table_keeps_distinct_ids_separate() {
        let mut smooth = SmoothScroll::new(false);
        let tracks = smooth.size_table("tracks", 12, 88.0);
        let albums = smooth.size_table("albums", 12, 88.0);
        assert!(!Rc::ptr_eq(&tracks, &albums));
        assert!(Rc::ptr_eq(&tracks, &smooth.size_table("tracks", 12, 88.0)));
        assert!(Rc::ptr_eq(&albums, &smooth.size_table("albums", 12, 88.0)));
    }
}
