//! 滚轮平滑滚动：在捕获阶段接管滚轮，用临界阻尼弹簧逼近滚动目标。
//!
//! GPUI 的原生滚动监听在冒泡阶段直接改 `ScrollHandle`。这里由覆盖窗口的
//! 透明 canvas 在捕获阶段先拿到事件，选中鼠标下最小的可滚动区域，直接更新
//! 弹簧目标并 `stop_propagation`；内层到边界时则让事件继续给外层。
//! 动画由独立 Entity 用 `window.on_next_frame` 驱动，只刷新窗口、不重建视图。

use std::collections::HashMap;
use std::time::Instant;

use gpui::base::VirtualListScrollHandle;

use gpui::{
    canvas, point, px, Context, DispatchPhase, Entity, IntoElement, IsZero, Pixels, Point,
    ScrollEvent, ScrollHandle, ScrollSource, Styled as _, WeakEntity, Window,
};

use super::AppView;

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
}

impl WheelAnimation {
    fn new(handle: ScrollHandle, offset: Point<Pixels>, now: Instant) -> Self {
        Self {
            handle,
            x: SpringAxis::new(offset.x.as_f32()),
            y: SpringAxis::new(offset.y.as_f32()),
            last_frame: now,
            last_written: offset,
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
        } else if dx.abs() > 0.5 || dy.abs() > 0.5 {
            // 拖动滑块或分页布局的小幅偏移：整体平移目标，避免和输入打架。
            self.x.position = current.x.as_f32();
            self.y.position = current.y.as_f32();
            self.x.target += dx;
            self.y.target += dy;
        }

        let max = self.handle.max_offset();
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

/// 按区域 id 保存动画与当前可滚动区域。
pub(super) struct SmoothScroll {
    enabled: bool,
    animations: HashMap<&'static str, WheelAnimation>,
    areas: HashMap<&'static str, ScrollHandle>,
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

    pub(super) fn clear_areas(&mut self) {
        self.areas.clear();
    }

    pub(super) fn register_area(&mut self, key: &'static str, handle: ScrollHandle) {
        self.areas.insert(key, handle);
    }

    /// 捕获阶段选中最小可滚动区域并接管滚轮。返回 true 表示需要停止冒泡。
    fn on_capture(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        reduced_motion: bool,
        cx: &mut Context<Self>,
    ) -> Option<&'static str> {
        if !self.enabled || reduced_motion || event.source != ScrollSource::Pointer {
            return None;
        }
        let delta = event.delta.pixel_delta(window.line_height());
        if delta.x.is_zero() && delta.y.is_zero() {
            return None;
        }

        let mut candidates: Vec<_> = self
            .areas
            .iter()
            .filter(|(_, handle)| handle.bounds().contains(&event.position))
            .map(|(key, handle)| {
                let bounds = handle.bounds();
                let area = bounds.size.width.as_f32() * bounds.size.height.as_f32();
                (*key, handle.clone(), area)
            })
            .collect();
        candidates.sort_by(|a, b| a.2.total_cmp(&b.2));

        for (key, handle, _) in candidates {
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
                .or_insert_with(|| WheelAnimation::new(handle.clone(), from, now));
            animation.x.target = to.x.as_f32();
            animation.y.target = to.y.as_f32();
            animation.last_frame = now;
            if !self.ticker_running {
                self.ticker_running = true;
                schedule_tick(window, cx.weak_entity());
            }
            return Some(key);
        }
        None
    }

    /// 推进弹簧一帧；返回是否还有动画在进行。
    fn step(&mut self) -> bool {
        let now = Instant::now();
        let mut animating = false;
        self.animations.retain(|_, animation| {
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
        animating
    }
}

/// 每帧只改 ScrollHandle 并刷新窗口，不通知任何视图重新 render。
fn schedule_tick(window: &mut Window, smooth: WeakEntity<SmoothScroll>) {
    window.on_next_frame(move |window, cx| {
        let Some(entity) = smooth.upgrade() else {
            return;
        };
        let mut animating = false;
        entity.update(cx, |this, _| {
            animating = this.step();
            if !animating {
                this.ticker_running = false;
            }
        });
        if animating {
            window.refresh();
            schedule_tick(window, smooth.clone());
        }
    });
}

/// 覆盖窗口的透明 canvas：在捕获阶段接管滚轮，再让事件按 GPUI 原生路径流转。
pub(super) fn capture_layer(
    smooth: &Entity<SmoothScroll>,
    view: &Entity<AppView>,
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
                let claimed = smooth.update(cx, |this, smooth_cx| {
                    this.on_capture(event, window, reduced, smooth_cx)
                });
                let Some(key) = claimed else {
                    return;
                };
                let Some(view) = view.upgrade() else {
                    return;
                };
                if key == "app-content" {
                    view.update(cx, |this, cx| this.maybe_load_more_on_scroll(cx));
                } else if key == "immersive-lyrics-lines" {
                    let lyrics = view.read(cx).immersive_lyrics.clone();
                    lyrics.update(cx, |lyrics, _| lyrics.interrupt_follow());
                }
                cx.stop_propagation();
            });
        },
    )
    .absolute()
    .inset_0()
}

/// 虚拟列表自带滚动容器：注册其 handle 后原样返回，捕获层会统一处理滚轮。
pub(super) fn smooth_virtual_list(
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    key: &'static str,
    scroll: &VirtualListScrollHandle,
    list: impl IntoElement,
) -> impl IntoElement {
    smooth.update(cx, |this, _| {
        this.register_area(key, scroll.base_handle().clone());
    });
    list
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
