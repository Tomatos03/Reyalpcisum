//! 音量交互状态：拖动期间 UI 连续跟手，提交给播放内核按帧节流。
//!
//! 音量不属于低频的 `SharedState`：拖动时每个指针事件都会变化，
//! 如果写回共享状态会连带整棵 `AppShell` 重建。这里单独持有连续比例，
//! 只有音量视图读取它，`SetVolume` 命令按 16–33ms 合并提交。

use std::time::{Duration, Instant};

use gpui::{Context, Task};
use reyalpcisum_core::player::controller::PlayerControllerCommand;
use tokio::sync::mpsc::UnboundedSender;

use crate::playback::PlaybackCommand;

/// 拖动中的提交间隔：约 42Hz，既跟手又不会把命令数绑到鼠标事件数。
const COMMIT_INTERVAL: Duration = Duration::from_millis(24);
/// 等待内核回传最新值的窗口；窗口内不匹配的回传视为过期中间值。
const RETURN_GRACE: Duration = Duration::from_millis(400);

/// 音量拖动来源：同一次拖拽只允许一个视图驱动。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolumeDragSource {
    PlayerBar,
    Immersive,
    Mv,
}

/// 音量交互状态，独立 Entity 持有。
///
/// - `ratio` 是给 UI 的连续比例（0..=1），渲染路径不再强制取整；
/// - `committed` 是最近一次发给内核的整数音量；
/// - `pending` 是等待节流提交的 latest 值；
/// - `awaiting` 记录最近一次请求，用于丢弃松手后到达的旧回传。
pub struct VolumeState {
    ratio: f32,
    committed: u32,
    pending: Option<u32>,
    dragging: bool,
    drag_source: Option<VolumeDragSource>,
    awaiting: Option<u32>,
    awaiting_until: Option<Instant>,
    flush_scheduled: bool,
    flush_task: Option<Task<()>>,
    commands: UnboundedSender<PlaybackCommand>,
}

impl VolumeState {
    pub(crate) fn new(commands: UnboundedSender<PlaybackCommand>) -> Self {
        // UI 初次显示沿用旧 `SharedState` 的 72%；控制器默认音量是 100，
        // 这样快照到达前第一次拖动不会被误判为“已提交”。
        Self {
            ratio: 0.72,
            committed: 100,
            pending: None,
            dragging: false,
            drag_source: None,
            awaiting: None,
            awaiting_until: None,
            flush_scheduled: false,
            flush_task: None,
            commands,
        }
    }

    pub fn ratio(&self) -> f32 {
        self.ratio
    }

    /// 百分比文本、工具提示与图标分级使用四舍五入后的整数。
    pub fn percent(&self) -> u32 {
        (self.ratio * 100.0).round().clamp(0.0, 100.0) as u32
    }

    pub fn dragging(&self) -> bool {
        self.dragging
    }

    /// 按下：开始拖动，并立即应用按下位置（后续 move 才走节流）。
    pub fn begin_drag(&mut self, source: VolumeDragSource, ratio: f32, cx: &mut Context<Self>) {
        if self.begin_drag_at(source, ratio, Instant::now()) {
            cx.notify();
        }
    }

    /// 拖动中：只记录连续比例与待提交值，不发送命令。
    /// 非发起拖拽的视图不能偷走这次手势。
    pub fn drag_to(&mut self, source: VolumeDragSource, ratio: f32, cx: &mut Context<Self>) {
        if self.drag_to_at(source, ratio) {
            cx.notify();
            self.schedule_flush(cx);
        }
    }

    /// 松手 / 指针丢失 / 离开窗口：立即提交最终值。
    pub fn end_drag(&mut self, source: VolumeDragSource, cx: &mut Context<Self>) {
        if self.end_drag_at(source, Instant::now()) {
            cx.notify();
        }
    }

    /// 全局取消（指针离开窗口）：无论哪个视图发起，都立即收尾并提交。
    pub fn cancel_drag(&mut self, cx: &mut Context<Self>) {
        if self.finish_drag_at(Instant::now()) {
            cx.notify();
        }
    }

    /// 键盘调节：立即提交，不经过拖动节流。
    pub fn adjust(&mut self, volume: u32, cx: &mut Context<Self>) {
        if self.adjust_at(volume, Instant::now()) {
            cx.notify();
        }
    }

    /// 内核回传：拖动中直接丢弃；过期回传不会把音量条拉回旧值。
    pub fn apply_returned(&mut self, volume: u32, cx: &mut Context<Self>) {
        if self.apply_returned_at(volume, Instant::now()) {
            cx.notify();
        }
    }

    fn schedule_flush(&mut self, cx: &mut Context<Self>) {
        if self.flush_scheduled {
            return;
        }
        self.flush_scheduled = true;
        self.flush_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COMMIT_INTERVAL).await;
            let _ = this.update(cx, |state, _| {
                state.flush_scheduled = false;
                state.commit_pending_at(Instant::now());
            });
        }));
    }

    fn begin_drag_at(&mut self, source: VolumeDragSource, ratio: f32, now: Instant) -> bool {
        let ratio = ratio.clamp(0.0, 1.0);
        let changed = !self.dragging || (self.ratio - ratio).abs() > f32::EPSILON;
        self.dragging = true;
        self.drag_source = Some(source);
        self.ratio = ratio;
        self.pending = Some(percent_of(ratio));
        self.commit_pending_at(now);
        changed
    }

    fn drag_to_at(&mut self, source: VolumeDragSource, ratio: f32) -> bool {
        if self.drag_source != Some(source) {
            return false;
        }
        let ratio = ratio.clamp(0.0, 1.0);
        if (self.ratio - ratio).abs() <= f32::EPSILON && self.pending.is_some() {
            return false;
        }
        self.ratio = ratio;
        self.pending = Some(percent_of(ratio));
        true
    }

    fn end_drag_at(&mut self, source: VolumeDragSource, now: Instant) -> bool {
        if self.drag_source != Some(source) {
            return false;
        }
        self.finish_drag_at(now)
    }

    fn finish_drag_at(&mut self, now: Instant) -> bool {
        if !self.dragging {
            return false;
        }
        self.dragging = false;
        self.drag_source = None;
        self.commit_pending_at(now);
        // 松手后显示值收敛到最终提交的整数音量；差值不到 1%，
        // 从连续比例到最终值的收敛仍走既有的 240ms 水位过渡。
        self.ratio = self.committed as f32 / 100.0;
        true
    }

    fn adjust_at(&mut self, volume: u32, now: Instant) -> bool {
        let volume = volume.min(100);
        let ratio = volume as f32 / 100.0;
        let ratio_changed = (self.ratio - ratio).abs() > f32::EPSILON;
        self.ratio = ratio;
        self.pending = Some(volume);
        let committed = self.commit_pending_at(now);
        ratio_changed || committed
    }

    /// 把 latest 值发给控制器；与已提交值相同则不发。
    fn commit_pending_at(&mut self, now: Instant) -> bool {
        let Some(volume) = self.pending.take() else {
            return false;
        };
        if volume == self.committed {
            return false;
        }
        self.committed = volume;
        self.awaiting = Some(volume);
        self.awaiting_until = Some(now + RETURN_GRACE);
        let _ = self.commands.send(PlaybackCommand::Player(
            PlayerControllerCommand::SetVolume { volume },
        ));
        true
    }

    fn apply_returned_at(&mut self, volume: u32, now: Instant) -> bool {
        // 拖动期间 UI 跟随指针；内核对中间值的回传直接丢弃。
        if self.dragging {
            return false;
        }
        let volume = volume.min(100);
        if let Some(expected) = self.awaiting {
            if volume != expected && self.awaiting_until.is_some_and(|deadline| now < deadline) {
                // 松手后到达的旧回传：保留最终提交值，不来回抖动。
                return false;
            }
        }
        self.awaiting = None;
        self.awaiting_until = None;
        let ratio = volume as f32 / 100.0;
        let changed = self.committed != volume || (self.ratio - ratio).abs() > f32::EPSILON;
        self.committed = volume;
        self.ratio = ratio;
        changed
    }
}

fn percent_of(ratio: f32) -> u32 {
    (ratio.clamp(0.0, 1.0) * 100.0).round() as u32
}

/// 竖向音量条：上方为 1、下方为 0，线性换算且不吸附边缘。
/// 返回连续比例供水位/滑块跟手，只有文本与标签才四舍五入。
pub fn ratio_from_y(y: f32, top: f32, bottom: f32) -> f32 {
    if bottom <= top {
        return 0.0;
    }
    ((bottom - y) / (bottom - top)).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use reyalpcisum_core::player::controller::PlayerControllerCommand;
    use tokio::sync::mpsc::{self, UnboundedReceiver};

    use crate::playback::PlaybackCommand;

    use super::{ratio_from_y, VolumeDragSource, VolumeState};

    const BAR: VolumeDragSource = VolumeDragSource::PlayerBar;
    const IMMERSIVE: VolumeDragSource = VolumeDragSource::Immersive;

    fn state() -> (VolumeState, UnboundedReceiver<PlaybackCommand>) {
        let (sender, receiver) = mpsc::unbounded_channel();
        (VolumeState::new(sender), receiver)
    }

    fn sent_volumes(receiver: &mut UnboundedReceiver<PlaybackCommand>) -> Vec<u32> {
        let mut volumes = Vec::new();
        while let Ok(command) = receiver.try_recv() {
            match command {
                PlaybackCommand::Player(PlayerControllerCommand::SetVolume { volume }) => {
                    volumes.push(volume)
                }
                other => panic!("unexpected command: {other:?}"),
            }
        }
        volumes
    }

    #[test]
    fn drag_commits_latest_value_at_release() {
        let (mut state, mut receiver) = state();
        let start = Instant::now();
        state.begin_drag_at(BAR, 0.40, start);
        // 按下立即应用，后续 move 只记录 latest 值。
        assert_eq!(sent_volumes(&mut receiver), vec![40]);
        state.drag_to_at(BAR, 0.55);
        state.drag_to_at(BAR, 0.70);
        assert!(sent_volumes(&mut receiver).is_empty());
        state.end_drag_at(BAR, start + Duration::from_millis(20));
        assert_eq!(sent_volumes(&mut receiver), vec![70]);
        assert!(!state.dragging());
        assert_eq!(state.percent(), 70);
    }

    #[test]
    fn returned_volume_is_dropped_while_dragging() {
        let (mut state, mut receiver) = state();
        let start = Instant::now();
        state.begin_drag_at(BAR, 0.30, start);
        let _ = sent_volumes(&mut receiver);
        assert!(!state.apply_returned_at(80, start));
        assert_eq!(state.percent(), 30);
        assert_eq!(state.ratio(), 0.30);
        assert!(state.dragging());
    }

    #[test]
    fn stale_return_after_release_does_not_bounce_back() {
        let (mut state, mut receiver) = state();
        let start = Instant::now();
        state.begin_drag_at(BAR, 0.20, start);
        let _ = sent_volumes(&mut receiver);
        state.drag_to_at(BAR, 0.60);
        state.end_drag_at(BAR, start + Duration::from_millis(10));
        assert_eq!(sent_volumes(&mut receiver), vec![60]);

        // 先到达的是拖动中的旧值，必须忽略。
        assert!(!state.apply_returned_at(20, start + Duration::from_millis(30)));
        assert_eq!(state.percent(), 60);
        // 最终值回传后收敛（比例不变，所以不需要重绘）。
        assert!(!state.apply_returned_at(60, start + Duration::from_millis(40)));
        assert_eq!(state.percent(), 60);
        assert_eq!(state.ratio(), 0.60);
        // 最终值已结算，之后的外部调节必须能生效。
        assert!(state.apply_returned_at(40, start + Duration::from_millis(50)));
        assert_eq!(state.percent(), 40);
    }

    #[test]
    fn external_volume_is_applied_when_no_request_is_pending() {
        let (mut state, _receiver) = state();
        let start = Instant::now();
        assert!(state.apply_returned_at(35, start));
        assert_eq!(state.percent(), 35);
        assert_eq!(state.ratio(), 0.35);
    }

    #[test]
    fn only_the_drag_owner_can_drive_or_end_the_gesture() {
        let (mut state, mut receiver) = state();
        let start = Instant::now();
        state.begin_drag_at(BAR, 0.40, start);
        let _ = sent_volumes(&mut receiver);

        // 沉浸页不能抢走播放条发起的拖拽。
        assert!(!state.drag_to_at(IMMERSIVE, 0.80));
        state.drag_to_at(BAR, 0.55);
        assert_eq!(state.percent(), 55);
        assert!(!state.end_drag_at(IMMERSIVE, start));
        assert!(state.dragging());

        assert!(state.end_drag_at(BAR, start));
        assert!(!state.dragging());
    }

    #[test]
    fn release_snaps_continuous_ratio_to_the_committed_volume() {
        let (mut state, mut receiver) = state();
        let start = Instant::now();
        state.begin_drag_at(BAR, 0.404, start);
        let _ = sent_volumes(&mut receiver);
        state.end_drag_at(BAR, start);
        assert_eq!(state.percent(), 40);
        assert!((state.ratio() - 0.40).abs() < 1e-6);
    }

    #[test]
    fn vertical_ratio_is_continuous_and_clamped() {
        assert_eq!(ratio_from_y(100.0, 100.0, 280.0), 1.0);
        assert_eq!(ratio_from_y(280.0, 100.0, 280.0), 0.0);
        assert_eq!(ratio_from_y(-20.0, 100.0, 280.0), 1.0);
        assert_eq!(ratio_from_y(400.0, 100.0, 280.0), 0.0);
        assert!((ratio_from_y(203.7, 100.0, 280.0) - 0.423_889).abs() < 1e-5);
        assert_eq!(ratio_from_y(0.0, 100.0, 100.0), 0.0);
    }

    #[test]
    fn repeated_value_is_not_committed_twice() {
        let (mut state, mut receiver) = state();
        let start = Instant::now();
        state.begin_drag_at(BAR, 0.50, start);
        let _ = sent_volumes(&mut receiver);
        state.adjust_at(50, start);
        state.adjust_at(50, start);
        assert!(sent_volumes(&mut receiver).is_empty());
    }
}
