//! X11/XWayland 窗口与事件循环。
//!
//! - 两个 ARGB32 override-redirect 窗口：歌词卡片 + 自适应居中悬浮工具栏
//! - EWMH dock / utility / above / sticky / skip-taskbar / skip-pager
//! - 工具栏 Z-Order 高于歌词窗口；几何由按钮数量与歌词窗口尺寸推导
//! - Enter/LeaveNotify + 200ms 宽限计时器，跨两窗口移动不闪烁
//! - 60Hz 动画：Y 位移与 opacity 共用弹性曲线，XConfigureWindow 移动胶囊
//! - 事件驱动主循环：空闲阻塞在 X 连接 + 唤醒管道；动画 / 拖动按最近 deadline 有界等待
//! - XShape：普通模式整块卡片接收输入；穿透模式歌词窗口完全穿透，
//!   事件 / 拖拽由工具栏窗口面向胶囊一侧的透明悬停带负责，是否唤出工具栏
//!   由卡片上的把手命中区单独判定

use std::io::Read;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context as _, Result};
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use x11rb::connection::Connection;
use x11rb::protocol::render::{
    self as xrender, ConnectionExt as RenderConnectionExt, CreatePictureAux, PictOp, PictType,
    Repeat,
};
use x11rb::protocol::shape::{ConnectionExt as ShapeConnectionExt, SK, SO};
use x11rb::protocol::xproto::{
    change_property, grab_pointer, ungrab_pointer, AtomEnum, ChangeWindowAttributesAux,
    ClipOrdering, ColormapAlloc, ConfigureWindowAux, ConnectionExt as XprotoConnectionExt,
    CreateGCAux, CreateWindowAux, Cursor, EventMask, GrabMode, ImageFormat, PropMode, Rectangle,
    StackMode, VisualClass, WindowClass,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

use crate::{
    config, notify_close, notify_event, project, ClockAnchor, OsdCommand, OsdEvent, OsdFrame,
    OsdHints, OsdMode, OsdSlot, TimelineLine, ANIMATION_INTERVAL,
};
use render::{
    drag_handle_region, grip_hit_rect, peek_region, ui_region, OutgoingLine, PixelOrder, PixelRect,
    Renderer, ToolbarButton, CARD_Y, HEIGHT, MIN_WIDTH, WIDTH,
};
use toolbar::{Reveal, ToolbarPlacement, ToolbarRenderer};

mod render {
    pub(super) use crate::render::*;
}
mod toolbar {
    pub(super) use crate::toolbar::*;
}

struct VisualInfo {
    depth: u8,
    id: u32,
    masks: [u32; 4], // R, G, B, A
}

struct XWindow {
    id: u32,
    gc: u32,
}

/// XRender 合成路径：工具栏内容缓存在离屏 ARGB Pixmap 中，动画只更新
/// 1×1 的 A8 遮罩并做一次 RenderComposite，避免每帧上传整窗口像素。
#[derive(Clone, Copy)]
struct RenderPath {
    content_pixmap: u32,
    content_picture: u32,
    window_picture: u32,
    mask_pixmap: u32,
    mask_gc: u32,
    mask_picture: u32,
}

pub fn run(
    commands: Receiver<OsdCommand>,
    stop: Arc<AtomicBool>,
    initial: OsdFrame,
    hints: OsdHints,
    ready: SyncSender<Result<(), String>>,
    wakeup: UnixStream,
) -> Result<()> {
    let (conn, screen_num) = x11rb::connect(None).context("connect to DISPLAY/XWayland")?;
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;
    let visual = find_argb_visual(screen)
        .ok_or_else(|| anyhow!("the X11 screen has no 32-bit ARGB visual"))?;
    let resource_db = x11rb::resource_manager::new_from_default(&conn)?;
    let cursor_handle = x11rb::cursor::Handle::new(&conn, screen_num, &resource_db)?.reply()?;
    let arrow = cursor_handle.load_cursor(&conn, "default").ok();
    let pointer = cursor_handle.load_cursor(&conn, "pointer").ok();
    let grabbing = cursor_handle.load_cursor(&conn, "grabbing").ok();

    let colormap = conn.generate_id()?;
    conn.create_colormap(ColormapAlloc::NONE, colormap, root, visual.id)?;

    let screen_width = screen.width_in_pixels;
    let screen_height = screen.height_in_pixels;
    let width = WIDTH.min(screen_width.saturating_sub(32).max(MIN_WIDTH));
    let (x, y) = match config::window_position() {
        Some((saved_x, saved_y)) => (
            saved_x.clamp(0, screen_width as i32 - width as i32),
            saved_y.clamp(0, screen_height as i32 - HEIGHT as i32),
        ),
        None => (
            (screen_width as i32 - width as i32) / 2,
            ((screen_height as i32 - HEIGHT as i32) / 4).max(16),
        ),
    };
    // 先解析 visual 字节序，再建 renderer，保证所有持久画布从一开始就是目标序。
    let layout = ArgbLayout::new(visual.masks);
    let pixel_order = layout.pixel_order();
    let direct_upload = pixel_order.is_some();
    let mut renderer = match pixel_order {
        Some(order) => Renderer::with_pixel_order(width, HEIGHT, order),
        None => Renderer::new(width, HEIGHT),
    };
    let card_height = renderer.card_height();
    // 工具栏与歌词卡片共用同一套字体数据库。
    let toolbar_renderer = ToolbarRenderer::new(renderer.font_system_mut());
    let placement = toolbar::choose_placement(
        y,
        card_height,
        screen_height as i32,
        ToolbarPlacement::Above,
    );
    let (toolbar_x, target_y) =
        toolbar::geometry(x, y, width, card_height, screen_height as i32, placement);
    let hidden_y = toolbar::hidden_y(target_y, placement);

    // 歌词窗口接收按键 / 拖拽 / Enter-Leave；工具栏窗口接收按键、Motion 与
    // Enter-Leave，按钮 hover 由 MotionNotify 的事件坐标驱动。
    let lyrics_mask = EventMask::BUTTON_PRESS
        | EventMask::BUTTON_RELEASE
        | EventMask::POINTER_MOTION
        | EventMask::STRUCTURE_NOTIFY
        | EventMask::ENTER_WINDOW
        | EventMask::LEAVE_WINDOW;
    let toolbar_mask = EventMask::BUTTON_PRESS
        | EventMask::BUTTON_RELEASE
        | EventMask::POINTER_MOTION
        | EventMask::ENTER_WINDOW
        | EventMask::LEAVE_WINDOW;
    let lyrics = create_window(
        &conn,
        root,
        &visual,
        colormap,
        x,
        y,
        width,
        HEIGHT,
        lyrics_mask,
    )?;
    let toolbar_window = create_window(
        &conn,
        root,
        &visual,
        colormap,
        toolbar_x,
        hidden_y,
        toolbar::width(),
        toolbar::window_height(),
        toolbar_mask,
    )?;
    set_hints(&conn, lyrics.id, false)?;
    set_hints(&conn, toolbar_window.id, true)?;
    let render_path = setup_render(&conn, root, &visual, toolbar_window.id)?;
    conn.map_window(lyrics.id)?;
    conn.map_window(toolbar_window.id)?;
    // 后 map 的窗口位于上层，再显式 ABOVE 一次确保胶囊不会被歌词卡片覆盖。
    conn.configure_window(
        lyrics.id,
        &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
    )?;
    conn.configure_window(
        toolbar_window.id,
        &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
    )?;

    let mut state = WindowState {
        conn,
        lyrics,
        toolbar: toolbar_window,
        render_path,
        colormap_id: colormap,
        visual,
        layout,
        x,
        y,
        width,
        toolbar_x,
        toolbar_y: hidden_y,
        toolbar_window_x: toolbar_x,
        target_y,
        hidden_y,
        screen_height: screen_height as i32,
        toolbar_placement: placement,
        locked: config::locked(),
        visible: true,
        hover_target: false,
        leave_deadline: None,
        pointer_in_lyrics: false,
        pointer_in_toolbar: false,
        pointer_on_grip: false,
        reveal: Reveal::new(),
        pressed_button: None,
        buttons_active: false,
        toolbar_input_active: false,
        drag: None,
        drag_dirty: false,
        drag_stats: DragStats::new(),
        cursors: Cursors {
            arrow,
            pointer,
            grabbing,
        },
        current_cursor: None,
        hovered_button: None,
        renderer,
        direct_upload,
        lyrics_encoded: if direct_upload {
            Vec::new()
        } else {
            Vec::with_capacity(width as usize * HEIGHT as usize * 4)
        },
        toolbar_renderer,
        toolbar_encoded: Vec::with_capacity(
            toolbar::width() as usize * toolbar::window_height() as usize * 4,
        ),
        toolbar_key: None,
        frame: initial,
        timeline: Vec::new(),
        clock: None,
        mode: OsdMode::Idle,
        mode_set: false,
        hints,
        line_scroll: None,
        outgoing: None,
        frame_transition: None,
        last_card_height: HEIGHT as i32 - CARD_Y,
        breath_origin: Instant::now(),
        scroll_index: None,
        scroll_prev_active: None,
        scroll_next: None,
        pending_commands: Vec::new(),
        needs_draw: true,
        last_paint: None,
        toolbar_dirty: true,
        input_region_dirty: true,
        config_revision: config::revision(),
        last_tick: Instant::now(),
        stop,
    };
    state.draw()?;
    state.apply_input_regions()?;
    let _ = ready.try_send(Ok(()));

    while !state.stop.load(Ordering::Acquire) {
        let now = Instant::now();
        // 空闲阻塞后 delta 可能很大；限制单帧推进，避免松手时动画跳变，
        // 同时允许正常调度抖动按真实时间追赶。
        let delta = (now - state.last_tick).min(Duration::from_millis(50));
        state.last_tick = now;
        state.drag_stats.report(now);

        // 拖动诊断：记录本轮各阶段耗时，每秒汇总一次。
        let stats_on = state.drag_stats.enabled && state.drag.is_some();
        let round_start = Instant::now();
        let mut stage_start = round_start;

        // X 事件优先：拖动与按钮不受命令通道阻塞延迟。
        while let Some(event) = state.conn.poll_for_event()? {
            state.handle_event(event)?;
            if state.stop.load(Ordering::Acquire) {
                break;
            }
        }
        if stats_on {
            state.drag_stats.events.record(stage_start.elapsed());
        }
        if state.stop.load(Ordering::Acquire) {
            break;
        }

        // 一批 MotionNotify 只提交一次位置：歌词窗与工具栏各一条 ConfigureWindow。
        // 位置必须先在下一帧渲染之前 flush：歌词 put_image 不能阻塞窗口跟随。
        if state.drag_dirty {
            state.drag_dirty = false;
            stage_start = Instant::now();
            state.commit_drag()?;
            if stats_on {
                state.drag_stats.commit.record(stage_start.elapsed());
            }
            stage_start = Instant::now();
            state.conn.flush()?;
            if stats_on {
                state.drag_stats.flush.record(stage_start.elapsed());
            }
        }

        while let Ok(command) = commands.try_recv() {
            state.handle_command(command)?;
        }
        if state.stop.load(Ordering::Acquire) {
            break;
        }

        // 设置页直接写 config（透明度 / 主题 / 字号 / 对齐等），没有命令通道。
        // 主循环比较版本号即可立即重绘，避免只有播放帧变化时才被动看到新配置。
        let revision = config::revision();
        if revision != state.config_revision {
            state.config_revision = revision;
            state.needs_draw = true;
            state.toolbar_dirty = true;
            state.input_region_dirty = true;
            // 模式 / 字号变化会改变卡片高度与换行步长，动画必须重置。
            state.frame_transition = None;
            state.reset_line_scroll();
            // 配置变化可能让卡片变矮（滚动双行 → 单行 / 交错）。下一帧按整个
            // 歌词区域上传一次，彻底清除旧卡片下方的像素，避免残留旧歌词。
            state.last_card_height = HEIGHT as i32 - CARD_Y;
            // 卡片高度变化会影响选边与工具栏位置：重新推导并移动到新侧。
            state.sync_toolbar_geometry();
            state.move_toolbar()?;
        }

        // 三行换行过渡按帧推进；暂停时也继续直到走完。
        if state.advance_line_scroll() {
            state.needs_draw = true;
        }
        // 加载呼吸 / cross-fade 需要持续重绘，直到 draw_lyrics 走完并清除状态。
        if state.needs_animation() {
            state.needs_draw = true;
        }

        // 动画帧：进度变化 => 用 XConfigureWindow 移动胶囊并重绘透明度。
        // 拖动期间冻结 reveal，避免 Enter/Leave 让工具栏一边跟随一边弹跳。
        if state.drag.is_none() && state.reveal.tick(delta) {
            state.move_toolbar()?;
            state.toolbar_dirty = true;
        }

        // 悬停完全由 EnterNotify / LeaveNotify 驱动（两种模式一致）。
        // 穿透模式下歌词窗口输入区为空，但工具栏窗口底部保留一条悬停带，
        // 它属于工具栏窗口，因此指针事件依旧能可靠送达，不依赖轮询。

        // 宽限期结束才真正收起；期间光标掠过窗口间隙不会闪烁。
        if let Some(deadline) = state.leave_deadline {
            if Instant::now() >= deadline {
                state.leave_deadline = None;
                if state.hover_target {
                    state.hover_target = false;
                    state.needs_draw = true;
                }
            }
        }
        let target = if state.hover_target { 1.0 } else { 0.0 };
        let was_active = state.toolbar_input_active;
        if state.drag.is_none() {
            state.reveal.set_target(target);
        }
        state.toolbar_input_active = state.reveal.value() > 0.05 || state.hover_target;
        if was_active != state.toolbar_input_active {
            state.input_region_dirty = true;
        }

        if !state.toolbar_input_active
            && (state.hovered_button.is_some() || state.pressed_button.is_some())
        {
            state.hovered_button = None;
            state.pressed_button = None;
            state.toolbar_dirty = true;
        }
        let hovered = state.hovered_button;
        state.buttons_active = state.toolbar_input_active;

        let desired_cursor = if state.drag.is_some() {
            state.cursors.grabbing.or(state.cursors.pointer)
        } else if hovered.is_some() {
            state.cursors.pointer.or(state.cursors.arrow)
        } else {
            state.cursors.arrow
        };
        state.set_cursor(desired_cursor)?;

        // 动画由 OSD 本地时钟驱动：时间轴 / 锚点只在状态变化时跨线程推送。
        // 首次 SetMode 之前保留初始帧，避免开窗时先闪一下 Idle 占位。
        // 拖动期间照常投影：逐字进度、换行必须继续推进；cross-fade 在拖动中禁用，
        // 避免换行瞬间同时渲染新旧两帧造成单帧尖峰。
        stage_start = Instant::now();
        if state.mode_set && state.visible {
            let projected = state.projected_frame();
            state.sync_scroll_two_line(&projected);
            if projected != state.frame {
                let scrolling = state.line_scroll.is_some() || state.outgoing.is_some();
                let key_changed = FrameKey::new(state.mode, &projected)
                    != FrameKey::new(state.mode, &state.frame);
                let previous = std::mem::replace(&mut state.frame, projected);
                // 滚动双行走既有滚动动画；拖动中直接切换到目标帧，不叠加 cross-fade。
                if key_changed && !scrolling && state.drag.is_none() {
                    state.begin_frame_transition(previous);
                }
                state.needs_draw = true;
                state.toolbar_dirty = true;
            }
        }
        if stats_on {
            state.drag_stats.projection.record(stage_start.elapsed());
        }
        if state.drag.is_none() {
            if state.needs_draw && state.visible {
                state.draw()?;
            } else if state.toolbar_dirty && state.visible {
                state.draw_toolbar()?;
            }
            if state.input_region_dirty {
                state.apply_input_regions()?;
                state.input_region_dirty = false;
            }
        } else if state.needs_draw && state.visible {
            // 拖动期间只重绘歌词卡片条带：位置由 commit_drag 的 ConfigureWindow
            // 跟随，工具栏 reveal 与输入区保持冻结；toolbar_dirty 累积到松手后。
            state.draw_lyrics()?;
            state.needs_draw = false;
        }
        let flush_start = Instant::now();
        state.conn.flush()?;
        if stats_on {
            state.drag_stats.flush.record(flush_start.elapsed());
            let round = round_start.elapsed();
            state.drag_stats.round.record(round);
            state.drag_stats.rounds += 1;
            if round > ANIMATION_INTERVAL {
                state.drag_stats.over_budget += 1;
            }
        }
        // 事件驱动等待：空闲时阻塞在 X 连接 + 唤醒管道上；
        // 动画 / 歌词推进 / 宽限期 / 拖动时按最近 deadline 有界等待。
        let timeout = state.wait_timeout();
        if stats_on {
            let wait_start = Instant::now();
            wait_for_activity(&state.conn, &wakeup, timeout)?;
            state.drag_stats.wait.record(wait_start.elapsed());
        } else {
            wait_for_activity(&state.conn, &wakeup, timeout)?;
        }
    }

    if let Some(path) = state.render_path {
        state.conn.render_free_picture(path.content_picture)?;
        state.conn.render_free_picture(path.window_picture)?;
        state.conn.render_free_picture(path.mask_picture)?;
        state.conn.free_gc(path.mask_gc)?;
        state.conn.free_pixmap(path.content_pixmap)?;
        state.conn.free_pixmap(path.mask_pixmap)?;
    }
    state.conn.unmap_window(state.lyrics.id)?;
    state.conn.unmap_window(state.toolbar.id)?;
    state.conn.free_gc(state.lyrics.gc)?;
    state.conn.free_gc(state.toolbar.gc)?;
    state.conn.free_colormap(state.colormap_id)?;
    state.conn.destroy_window(state.lyrics.id)?;
    state.conn.destroy_window(state.toolbar.id)?;
    state.conn.flush()?;
    Ok(())
}

#[derive(Clone, Copy)]
struct Cursors {
    arrow: Option<Cursor>,
    pointer: Option<Cursor>,
    grabbing: Option<Cursor>,
}

struct DragState {
    root_x: i32,
    root_y: i32,
    window_x: i32,
    window_y: i32,
    /// 拖动开始时工具栏的 reveal 进度：拖动期间冻结动画，保持当前高度。
    reveal_value: f32,
}

/// 滚动双行换行时的平滑滚动。
struct LineScroll {
    from: f32,
    to: f32,
    started_at: Instant,
    duration: Duration,
}

/// 滚动双行之外正在滑出并淡出的旧行。
struct Outgoing {
    text: String,
    /// -1 = 正向换行时向上滑出的旧活跃行；2 = 反向换行时向下滑出的旧下一行。
    slot: i32,
    /// 旧活跃行用当前字号；旧下一行用副行字号。
    font: f32,
    /// true = 旧活跃行；false = 旧下一行。
    active: bool,
    started_at: Instant,
}

/// 换行滚动约 320ms；旧行淡出约 180ms。
const LINE_SCROLL_DURATION: Duration = Duration::from_millis(320);
const OUTGOING_FADE: Duration = Duration::from_millis(180);
/// 模式 / 整行切换的 cross-fade 时长。
const FRAME_TRANSITION_DURATION: Duration = Duration::from_millis(180);
/// 加载占位文字的呼吸周期。
const HINT_BREATH_PERIOD: Duration = Duration::from_millis(1600);

/// 判断是否需要整帧 cross-fade 的借用键。
///
/// 故意不包含 `partial` 与 `playing`：逐字推进与播放/暂停切换只更新帧，
/// 不触发整行淡入淡出。整行文本按「`current` + `pending` 连读」比较，
/// 不需要每帧拼接 `String`。
#[derive(Debug)]
struct FrameKey<'a> {
    mode: OsdMode,
    centered_hint: bool,
    first: &'a crate::OsdLine,
    second: Option<&'a crate::OsdLine>,
    active_slot: OsdSlot,
    scroll_active: Option<&'a crate::OsdLine>,
    scroll_next: Option<&'a str>,
    scroll_index: Option<usize>,
}

impl PartialEq for FrameKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.mode == other.mode
            && self.centered_hint == other.centered_hint
            && self.active_slot == other.active_slot
            && self.scroll_index == other.scroll_index
            && self.scroll_next == other.scroll_next
            && line_text_eq(self.first, other.first)
            && opt_line_text_eq(self.second, other.second)
            && opt_line_text_eq(self.scroll_active, other.scroll_active)
    }
}

impl Eq for FrameKey<'_> {}

/// `current + pending` 的零分配相等判断：先比长度，再逐字节连读。
fn line_text_eq(a: &crate::OsdLine, b: &crate::OsdLine) -> bool {
    a.current.len() + a.pending.len() == b.current.len() + b.pending.len()
        && a.current
            .bytes()
            .chain(a.pending.bytes())
            .eq(b.current.bytes().chain(b.pending.bytes()))
}

fn opt_line_text_eq(a: Option<&crate::OsdLine>, b: Option<&crate::OsdLine>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => line_text_eq(a, b),
        (None, None) => true,
        _ => false,
    }
}

impl<'a> FrameKey<'a> {
    fn new(mode: OsdMode, frame: &'a OsdFrame) -> Self {
        Self {
            mode,
            centered_hint: frame.centered_hint,
            first: &frame.first,
            second: frame.second.as_ref(),
            active_slot: frame.active_slot,
            scroll_active: frame.scroll_two_line.as_ref().map(|view| &view.active),
            scroll_next: frame
                .scroll_two_line
                .as_ref()
                .and_then(|view| view.next.as_deref()),
            scroll_index: frame.scroll_two_line.as_ref().map(|view| view.active_index),
        }
    }
}

/// 整帧 cross-fade：记录旧帧与旧卡片高度。
struct FrameTransition {
    from: OsdFrame,
    from_card_height: i32,
    started_at: Instant,
    duration: Duration,
}

/// 单个阶段的耗时统计：每秒汇总一次平均值 / 最大值。
#[derive(Clone, Copy, Default)]
struct StageStats {
    total: Duration,
    max: Duration,
    count: u32,
}

impl StageStats {
    fn record(&mut self, elapsed: Duration) {
        self.total += elapsed;
        self.count += 1;
        if elapsed > self.max {
            self.max = elapsed;
        }
    }

    fn average(&self) -> Duration {
        if self.count == 0 {
            Duration::ZERO
        } else {
            self.total / self.count
        }
    }

    fn reset(&mut self) {
        *self = Self::default();
    }
}

/// 拖动诊断计数：默认关闭，设置 `REYALPCISUM_OSD_DRAG_STATS=1` 后每秒输出一次。
struct DragStats {
    enabled: bool,
    motions: u32,
    configure_batches: u32,
    rounds: u32,
    over_budget: u32,
    events: StageStats,
    commit: StageStats,
    projection: StageStats,
    render: StageStats,
    encode: StageStats,
    put_image: StageStats,
    flush: StageStats,
    wait: StageStats,
    round: StageStats,
    uploaded_bytes: u64,
    since: Instant,
}

impl DragStats {
    fn new() -> Self {
        Self {
            enabled: std::env::var("REYALPCISUM_OSD_DRAG_STATS")
                .map(|value| value != "0")
                .unwrap_or(false),
            motions: 0,
            configure_batches: 0,
            rounds: 0,
            over_budget: 0,
            events: StageStats::default(),
            commit: StageStats::default(),
            projection: StageStats::default(),
            render: StageStats::default(),
            encode: StageStats::default(),
            put_image: StageStats::default(),
            flush: StageStats::default(),
            wait: StageStats::default(),
            round: StageStats::default(),
            uploaded_bytes: 0,
            since: Instant::now(),
        }
    }

    fn motion(&mut self) {
        if self.enabled {
            self.motions += 1;
        }
    }

    fn configure_batch(&mut self) {
        if self.enabled {
            self.configure_batches += 1;
        }
    }

    /// `draw_lyrics` 的内部耗时（仅拖动中调用）。
    fn draw(&mut self, render: Duration, encode: Duration, put_image: Duration, bytes: u64) {
        if self.enabled {
            self.render.record(render);
            self.encode.record(encode);
            self.put_image.record(put_image);
            self.uploaded_bytes += bytes;
        }
    }

    fn report(&mut self, now: Instant) {
        if !self.enabled || now.duration_since(self.since) < Duration::from_secs(1) {
            return;
        }
        if self.rounds > 0 || self.motions > 0 || self.configure_batches > 0 {
            eprintln!(
                "osd drag: rounds={} over16ms={} motion={} configure={} upload={}B | round {:?} max {:?} | events {:?} max {:?} | commit {:?} max {:?} | project {:?} max {:?} | render {:?} max {:?} | encode {:?} max {:?} | put_image {:?} max {:?} | flush {:?} max {:?} | wait {:?} max {:?}",
                self.rounds,
                self.over_budget,
                self.motions,
                self.configure_batches,
                self.uploaded_bytes,
                self.round.average(),
                self.round.max,
                self.events.average(),
                self.events.max,
                self.commit.average(),
                self.commit.max,
                self.projection.average(),
                self.projection.max,
                self.render.average(),
                self.render.max,
                self.encode.average(),
                self.encode.max,
                self.put_image.average(),
                self.put_image.max,
                self.flush.average(),
                self.flush.max,
                self.wait.average(),
                self.wait.max,
            );
        }
        self.motions = 0;
        self.configure_batches = 0;
        self.rounds = 0;
        self.over_budget = 0;
        self.uploaded_bytes = 0;
        self.events.reset();
        self.commit.reset();
        self.projection.reset();
        self.render.reset();
        self.encode.reset();
        self.put_image.reset();
        self.flush.reset();
        self.wait.reset();
        self.round.reset();
        self.since = now;
    }
}

/// 可见且需要动画：cross-fade，或加载中的居中占位呼吸。
fn needs_animation_for(
    visible: bool,
    transitioning: bool,
    loading: bool,
    centered_hint: bool,
) -> bool {
    visible && (transitioning || (loading && centered_hint))
}

/// 拖动中的帧 deadline：只唤醒歌词播放相关的重绘，排除工具栏 reveal 与输入区。
/// `needs_draw` 表示已有待出帧，立即唤醒；播放 / 滚动 / 呼吸按 `frame_budget` 节拍。
fn drag_frame_deadline(
    visible: bool,
    advancing: bool,
    scrolling: bool,
    animating: bool,
    needs_draw: bool,
    frame_budget: Duration,
) -> Option<Duration> {
    if !visible {
        return None;
    }
    if needs_draw {
        return Some(Duration::ZERO);
    }
    (advancing || scrolling || animating).then_some(frame_budget)
}

/// 加载占位呼吸：周期 `HINT_BREATH_PERIOD`，透明度 0.55..1.0。
fn breathing_alpha(elapsed: Duration) -> f32 {
    let period = HINT_BREATH_PERIOD.as_secs_f32();
    let phase = (elapsed.as_secs_f32() / period) * std::f32::consts::TAU;
    0.55 + 0.45 * (0.5 + 0.5 * phase.sin())
}

/// 占位文字透明度；不满足条件时返回 1.0（静态）。
fn hint_alpha_for(
    visible: bool,
    centered_hint: bool,
    loading: bool,
    transitioning: bool,
    elapsed: Duration,
) -> f32 {
    if visible && centered_hint && loading && !transitioning {
        breathing_alpha(elapsed)
    } else {
        1.0
    }
}

fn merge_timeout(timeout: &mut Option<Duration>, value: Duration) {
    *timeout = Some(match *timeout {
        Some(current) => current.min(value),
        None => value,
    });
}

/// 同时等待 X 连接与唤醒管道；`timeout` 为 `None` 时阻塞到任一事件到达。
fn wait_for_activity(
    conn: &RustConnection,
    mut wakeup: &UnixStream,
    timeout: Option<Duration>,
) -> Result<()> {
    let mut fds = [
        PollFd::new(conn.stream(), PollFlags::IN),
        PollFd::new(wakeup, PollFlags::IN),
    ];
    let timespec = timeout.map(|timeout| Timespec {
        tv_sec: timeout.as_secs().min(i64::MAX as u64) as _,
        tv_nsec: timeout.subsec_nanos() as _,
    });
    loop {
        for fd in &mut fds {
            fd.clear_revents();
        }
        match poll(&mut fds, timespec.as_ref()) {
            Ok(_) => break,
            Err(error) if error == rustix::io::Errno::INTR => continue,
            Err(error) => return Err(error.into()),
        }
    }
    // 清空唤醒字节；读端非阻塞，管道为空时立即返回 WouldBlock。
    let mut buffer = [0u8; 64];
    loop {
        match wakeup.read(&mut buffer) {
            Ok(0) => break,
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[derive(PartialEq)]
struct ToolbarKey {
    /// 无 RENDER 扩展时，整体淡入淡出需要重绘；XRender 路径下由遮罩完成。
    fade: u32,
    /// 固定的工具栏不透明度与明暗主题：决定胶囊与 tooltip 的内容。
    /// 内容键只包含工具栏自身外观与交互状态；歌词透明度和虚线配置
    /// 只影响歌词卡片，不参与工具栏内容键。
    theme_opacity: u8,
    dark: bool,
    hovered: Option<ToolbarButton>,
    pressed: Option<ToolbarButton>,
    playing: bool,
    liked: bool,
    locked: bool,
    passthrough: bool,
}

/// 替换时间轴并回收不再复用的字形位图缓存。
///
/// 切歌 / 换时间轴后旧歌词的 `SwashCache` 条目不会被再次引用；在时间轴
/// 替换完成后、下一帧绘制前清空。空时间轴、重复设置与空缓存均安全。
fn replace_timeline(
    timeline: &mut Vec<TimelineLine>,
    renderer: &mut Renderer,
    lines: Vec<TimelineLine>,
) {
    *timeline = lines;
    renderer.clear_glyph_cache();
}

struct WindowState {
    conn: RustConnection,
    lyrics: XWindow,
    toolbar: XWindow,
    render_path: Option<RenderPath>,
    colormap_id: u32,
    visual: VisualInfo,
    layout: ArgbLayout,
    x: i32,
    y: i32,
    width: u16,
    /// 胶囊当前左上角的根坐标与目标 Y。
    toolbar_x: i32,
    toolbar_y: i32,
    /// X server 侧已应用的 X 坐标：水平拖动时即使 Y 不变也要跟着移动。
    toolbar_window_x: i32,
    target_y: i32,
    hidden_y: i32,
    /// X11 root 屏幕高度：每次选边与夹取都以它为准。
    screen_height: i32,
    /// 工具栏当前展示侧；随歌词位置与卡片高度重新推导，不持久化。
    toolbar_placement: ToolbarPlacement,
    locked: bool,
    visible: bool,
    hover_target: bool,
    leave_deadline: Option<Instant>,
    /// 指针当前是否停留在某个窗口的输入区内。用于区分「跨窗口移动」
    /// 与真正离开：两个 Enter/Leave 的顺序不会造成误隐藏。
    pointer_in_lyrics: bool,
    pointer_in_toolbar: bool,
    /// 穿透模式：指针是否位于穿透把手命中区；用于虚线辅助与把手高亮。
    /// 胶囊本体同样属于 `pointer_in_toolbar`，但它不是把手，不触发虚线。
    pointer_on_grip: bool,
    reveal: Reveal,
    pressed_button: Option<ToolbarButton>,
    buttons_active: bool,
    toolbar_input_active: bool,
    drag: Option<DragState>,
    /// 本帧收到了拖动 MotionNotify，等待主循环统一提交位置。
    drag_dirty: bool,
    drag_stats: DragStats,
    cursors: Cursors,
    current_cursor: Option<Cursor>,
    hovered_button: Option<ToolbarButton>,
    renderer: Renderer,
    /// visual 的字节序已被 Renderer 直接采用，画布可跳过 encode_into。
    direct_upload: bool,
    lyrics_encoded: Vec<u8>,
    toolbar_renderer: ToolbarRenderer,
    toolbar_encoded: Vec<u8>,
    toolbar_key: Option<ToolbarKey>,
    frame: OsdFrame,
    timeline: Vec<TimelineLine>,
    clock: Option<ClockAnchor>,
    mode: OsdMode,
    /// 是否已收到首次 `SetMode`；未收到前保留 app 提供的初始帧，避免闪一下 Idle。
    mode_set: bool,
    /// app 推送的本地化占位文案。
    hints: OsdHints,
    /// 滚动双行换行动画；无动画时为 `None`。
    line_scroll: Option<LineScroll>,
    /// 正在滑出 / 淡出的旧行。
    outgoing: Option<Outgoing>,
    /// 整帧模式 / 整行切换的 cross-fade；逐字推进不会启动它。
    frame_transition: Option<FrameTransition>,
    /// 下一帧至少需要覆盖的高度：卡片变矮 / 配置变化时多上传一次以清除旧像素。
    last_card_height: i32,
    /// 呼吸动画的时间原点。
    breath_origin: Instant,
    /// 上一次滚动双行投影的活跃行索引与相邻文本，用于检测换行。
    scroll_index: Option<usize>,
    scroll_prev_active: Option<String>,
    scroll_next: Option<String>,
    pending_commands: Vec<OsdCommand>,
    needs_draw: bool,
    /// 上一次真正上传的稳态画面指纹：相同则跳过绘制 / 编码 / 上传。
    last_paint: Option<render::PaintKey>,
    toolbar_dirty: bool,
    input_region_dirty: bool,
    /// 最近一次绘制时的配置版本号；设置页改动会递增它。
    config_revision: u32,
    last_tick: Instant,
    stop: Arc<AtomicBool>,
}

impl WindowState {
    fn handle_command(&mut self, command: OsdCommand) -> Result<()> {
        // 拖动期间只移动窗口；播放时钟 / 时间轴 / 整帧立即生效，其余状态变化
        // 排队，松手后统一应用并重绘。
        if self.drag.is_some()
            && !matches!(
                command,
                OsdCommand::Quit
                    | OsdCommand::SetVisible(_)
                    | OsdCommand::SetLocked(_)
                    | OsdCommand::Frame(_)
                    | OsdCommand::SetTimeline(_)
                    | OsdCommand::SetClock(_)
            )
        {
            self.pending_commands.push(command);
            return Ok(());
        }
        self.apply_command(command)
    }

    fn apply_command(&mut self, command: OsdCommand) -> Result<()> {
        match command {
            OsdCommand::Quit => self.stop.store(true, Ordering::Release),
            OsdCommand::Frame(frame) => {
                self.frame = frame;
                self.frame_transition = None;
                self.reset_line_scroll();
                self.needs_draw = true;
                self.toolbar_dirty = true;
            }
            OsdCommand::SetTimeline(lines) => {
                replace_timeline(&mut self.timeline, &mut self.renderer, lines);
                // 切歌 / 换时间轴：索引跳变不播放长距离滚动，直接定位。
                self.frame_transition = None;
                self.reset_line_scroll();
                self.needs_draw = true;
            }
            OsdCommand::SetClock(anchor) => {
                self.clock = Some(anchor);
                self.needs_draw = true;
                // 播放/暂停会改变工具栏图标，不能只等投影文本变化。
                self.toolbar_dirty = true;
            }
            OsdCommand::SetMode(mode) => {
                self.mode = mode;
                self.mode_set = true;
                self.needs_draw = true;
            }
            OsdCommand::SetHints(hints) => {
                self.hints = hints;
                self.needs_draw = true;
            }
            OsdCommand::SetVisible(visible) => self.set_visible(visible)?,
            OsdCommand::SetLocked(locked) => {
                self.locked = locked;
                self.needs_draw = true;
                self.toolbar_dirty = true;
                self.input_region_dirty = true;
            }
            OsdCommand::SetSystemDark(_) => {
                // config 已由 set_system_dark 写入；auto 主题下强制重绘两层。
                if config::theme() == 0 {
                    self.needs_draw = true;
                    self.toolbar_dirty = true;
                }
            }
            OsdCommand::RefreshTheme => {
                self.needs_draw = true;
                self.toolbar_dirty = true;
            }
        }
        Ok(())
    }

    fn projected_frame(&self) -> OsdFrame {
        // 占位文案全部来自 app 推送的本地化字符串；为空时渲染空帧，
        // 不再回落到任何内置中文。
        let hint = |text: &str| {
            if text.is_empty() {
                OsdFrame::default()
            } else {
                OsdFrame::placeholder(text)
            }
        };
        match self.mode {
            OsdMode::Loading => hint(&self.hints.song_loading),
            OsdMode::LyricsLoading => hint(&self.hints.lyrics_loading),
            OsdMode::Idle => hint(&self.hints.idle),
            OsdMode::NoLyrics => hint(&self.hints.no_lyrics),
            OsdMode::Error => hint(&self.hints.playback_failed),
            OsdMode::Lyrics if self.timeline.is_empty() => hint(&self.hints.no_lyrics),
            OsdMode::Lyrics => {
                let offset = config::offset_ms();
                let position = self
                    .clock
                    .map(|clock| clock.estimated_position())
                    .unwrap_or_default();
                let position = if offset >= 0 {
                    position.saturating_add(std::time::Duration::from_millis(offset as u64))
                } else {
                    position.saturating_sub(std::time::Duration::from_millis((-offset) as u64))
                };
                let projection = project(&self.timeline, position);
                if projection.is_empty() {
                    return hint(&self.hints.no_lyrics);
                }
                OsdFrame {
                    first: projection.first,
                    second: projection.second,
                    active_slot: projection.active_slot,
                    playing: self.clock.map(|clock| clock.playing).unwrap_or(false),
                    centered_hint: false,
                    scroll_two_line: projection.scroll_two_line,
                }
            }
        }
    }

    /// 清空换行动画与滚动双行缓存：模式 / 字号 / 时间轴变化后直接定位。
    fn reset_line_scroll(&mut self) {
        self.line_scroll = None;
        self.outgoing = None;
        self.scroll_index = None;
        self.scroll_prev_active = None;
        self.scroll_next = None;
    }

    /// 开始一次整帧 cross-fade，记录旧帧与旧卡片高度。
    fn begin_frame_transition(&mut self, from: OsdFrame) {
        self.frame_transition = Some(FrameTransition {
            from,
            from_card_height: self.renderer.card_height(),
            started_at: Instant::now(),
            duration: FRAME_TRANSITION_DURATION,
        });
    }

    /// 是否还需要按帧推进动画（cross-fade 或加载呼吸）。
    fn needs_animation(&self) -> bool {
        needs_animation_for(
            self.visible,
            self.frame_transition.is_some(),
            self.mode.is_loading(),
            self.frame.centered_hint,
        )
    }

    /// 占位文字透明度：只有可见、居中占位、加载中且无转场时才呼吸。
    fn hint_alpha(&self, now: Instant) -> f32 {
        hint_alpha_for(
            self.visible,
            self.frame.centered_hint,
            self.mode.is_loading(),
            self.frame_transition.is_some(),
            now.saturating_duration_since(self.breath_origin),
        )
    }

    /// 根据新一帧的滚动双行投影启动 / 结束换行滚动。
    ///
    /// 索引变化 ±1 时平滑滚动；跳变超过 1 直接定位，不播放长距离动画。
    fn sync_scroll_two_line(&mut self, frame: &OsdFrame) {
        let Some(view) = frame.scroll_two_line.as_ref() else {
            self.reset_line_scroll();
            return;
        };

        match self.scroll_index {
            None => {}
            Some(previous_index) if previous_index != view.active_index => {
                let delta = view.active_index as isize - previous_index as isize;
                self.line_scroll = None;
                self.outgoing = None;
                if delta.abs() == 1 {
                    let step = self.renderer.scroll_step();
                    // 正向换行时新活跃行从下方滑入，旧活跃行向上离开；反向相反。
                    let from = delta as f32 * step;
                    let now = Instant::now();
                    self.line_scroll = Some(LineScroll {
                        from,
                        to: 0.0,
                        started_at: now,
                        duration: LINE_SCROLL_DURATION,
                    });
                    if delta > 0 {
                        // 旧活跃行向上滑出，使用当前字号与当前行颜色。
                        if let Some(text) = self.scroll_prev_active.clone() {
                            self.outgoing = Some(Outgoing {
                                text,
                                slot: -1,
                                font: config::font_size(),
                                active: true,
                                started_at: now,
                            });
                        }
                    } else {
                        // 旧下一行向下滑出，使用副行字号与暗色。
                        if let Some(text) = self.scroll_next.clone() {
                            self.outgoing = Some(Outgoing {
                                text,
                                slot: 2,
                                font: render::scroll_side_font(config::font_size()),
                                active: false,
                                started_at: now,
                            });
                        }
                    }
                }
            }
            Some(_) => return,
        }

        self.scroll_index = Some(view.active_index);
        self.scroll_prev_active = Some(format!("{}{}", view.active.current, view.active.pending));
        self.scroll_next = view.next.clone();
    }

    /// 推进 / 结束换行动画；返回是否需要继续按帧重绘。
    fn advance_line_scroll(&mut self) -> bool {
        if self.line_scroll.is_none() && self.outgoing.is_none() {
            return false;
        }
        let now = Instant::now();
        if let Some(scroll) = &self.line_scroll {
            if now.saturating_duration_since(scroll.started_at) >= scroll.duration {
                self.line_scroll = None;
            }
        }
        if let Some(outgoing) = &self.outgoing {
            if now.saturating_duration_since(outgoing.started_at) >= OUTGOING_FADE {
                self.outgoing = None;
            }
        }
        true
    }

    /// 当前滚动偏移（像素）；没有动画时为 0。
    fn line_scroll_offset(&self) -> f32 {
        match &self.line_scroll {
            Some(scroll) => {
                let t = (scroll.started_at.elapsed().as_secs_f32() / scroll.duration.as_secs_f32())
                    .clamp(0.0, 1.0);
                let eased = 1.0 - (1.0 - t).powi(3);
                scroll.from + (scroll.to - scroll.from) * eased
            }
            None => 0.0,
        }
    }

    fn set_cursor(&mut self, cursor: Option<Cursor>) -> Result<()> {
        if self.current_cursor == cursor {
            return Ok(());
        }
        // cursor(None) => 0 (继承父窗口光标)，避免移出按钮后残留手型指针。
        let aux = ChangeWindowAttributesAux::new().cursor(cursor.unwrap_or(0));
        self.conn.change_window_attributes(self.lyrics.id, &aux)?;
        self.conn.change_window_attributes(self.toolbar.id, &aux)?;
        self.current_cursor = cursor;
        Ok(())
    }

    fn trigger_toolbar(&mut self, button: ToolbarButton) -> Result<()> {
        match button {
            ToolbarButton::Prev => notify_event(OsdEvent::Prev),
            ToolbarButton::PlayPause => notify_event(OsdEvent::PlayPause),
            ToolbarButton::Next => notify_event(OsdEvent::Next),
            ToolbarButton::SyncEarlier => {
                config::adjust_offset_ms(config::OFFSET_STEP_MS);
                // 偏移只影响歌词投影，暂停时也要立即重绘。
                self.needs_draw = true;
                self.toolbar_dirty = true;
            }
            ToolbarButton::SyncLater => {
                config::adjust_offset_ms(-config::OFFSET_STEP_MS);
                self.needs_draw = true;
                self.toolbar_dirty = true;
            }
            ToolbarButton::Like => notify_event(OsdEvent::ToggleLike),
            ToolbarButton::Lock => {
                config::set_locked(!config::locked());
                self.locked = config::locked();
                self.input_region_dirty = true;
                self.toolbar_dirty = true;
                notify_event(OsdEvent::ToggleLock);
            }
            ToolbarButton::Through => {
                config::set_passthrough(!config::passthrough());
                self.input_region_dirty = true;
                self.toolbar_dirty = true;
                // 卡片上沿的细微把手只在穿透模式显示，切换后立即重绘。
                self.needs_draw = true;
                notify_event(OsdEvent::TogglePassthrough);
            }
            ToolbarButton::Settings => notify_event(OsdEvent::OpenSettings),
            ToolbarButton::Close => {
                self.notify_close();
                notify_event(OsdEvent::Close);
            }
        }
        Ok(())
    }

    fn set_visible(&mut self, visible: bool) -> Result<()> {
        if visible == self.visible {
            return Ok(());
        }
        self.visible = visible;
        if visible {
            // 重新映射后窗口内容不可信，必须完整重绘一次。
            self.last_paint = None;
            self.conn.map_window(self.lyrics.id)?;
            self.conn.map_window(self.toolbar.id)?;
            self.conn.configure_window(
                self.lyrics.id,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            )?;
            self.conn.configure_window(
                self.toolbar.id,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            )?;
            self.needs_draw = true;
        } else {
            self.conn.unmap_window(self.lyrics.id)?;
            self.conn.unmap_window(self.toolbar.id)?;
            self.last_paint = None;
            self.hover_target = false;
            self.leave_deadline = None;
            self.hovered_button = None;
            self.pressed_button = None;
            // 窗口不可见时清空指针归属，避免重新显示后旧的悬停状态
            // 让虚线辅助边框误显示。
            self.pointer_in_lyrics = false;
            self.pointer_in_toolbar = false;
            self.pointer_on_grip = false;
            self.reveal.set_target(0.0);
        }
        Ok(())
    }

    /// 进入拖动：冻结工具栏动画，并丢弃未完成的 cross-fade。
    ///
    /// 拖动中换行直接切到目标帧；保留转场会让每帧同时渲染新旧两帧，
    /// 在换行瞬间产生单帧尖峰。
    fn start_drag(&mut self, root_x: i16, root_y: i16) {
        self.drag = Some(DragState {
            root_x: root_x as i32,
            root_y: root_y as i32,
            window_x: self.x,
            window_y: self.y,
            reveal_value: self.reveal.value(),
        });
        self.frame_transition = None;
        self.needs_draw = true;
    }

    /// 拖动帧提交：只对歌词窗和工具栏各发一条 x/y ConfigureWindow。
    /// 尺寸、stack 与输入区在拖动期间保持不变；位置由主循环立即 flush。
    fn commit_drag(&mut self) -> Result<()> {
        self.drag_stats.configure_batch();
        self.conn.configure_window(
            self.lyrics.id,
            &ConfigureWindowAux::new().x(self.x).y(self.y),
        )?;
        self.sync_toolbar_geometry();
        self.move_toolbar()?;
        Ok(())
    }

    /// 主循环的最长阻塞时间；`None` 表示阻塞等待 X 事件或唤醒管道。
    fn wait_timeout(&self) -> Option<Duration> {
        let now = Instant::now();
        let mut timeout = self
            .leave_deadline
            .map(|deadline| deadline.saturating_duration_since(now));

        // 扣掉本帧已处理的时间，保持约 60Hz 的实际节拍。
        let frame_budget =
            ANIMATION_INTERVAL.saturating_sub(now.saturating_duration_since(self.last_tick));

        // 拖动期间歌词播放照常按帧推进，但 reveal / 工具栏 / 输入区仍冻结。
        // 跨窗口离开宽限期已合并进 `timeout`，继续保留。
        if self.drag.is_some() {
            if let Some(deadline) = drag_frame_deadline(
                self.visible,
                self.is_advancing(),
                self.line_scroll.is_some() || self.outgoing.is_some(),
                self.needs_animation(),
                self.needs_draw,
                frame_budget,
            ) {
                merge_timeout(&mut timeout, deadline);
            }
            return timeout;
        }

        if self.reveal.is_animating() {
            merge_timeout(&mut timeout, frame_budget);
        }
        // 滚动双行换行过渡即使暂停也要走完。
        if self.line_scroll.is_some() || self.outgoing.is_some() {
            merge_timeout(&mut timeout, frame_budget);
        }
        if self.visible && self.is_advancing() {
            merge_timeout(&mut timeout, frame_budget);
        }
        // 加载呼吸与整帧 cross-fade 也需要按帧推进；静态占位不唤醒。
        if self.needs_animation() {
            merge_timeout(&mut timeout, frame_budget);
        }
        if self.input_region_dirty || (self.visible && (self.needs_draw || self.toolbar_dirty)) {
            merge_timeout(&mut timeout, Duration::ZERO);
        }
        timeout
    }

    /// 歌词是否正在本地推进；暂停 / 占位帧不需要周期唤醒。
    fn is_advancing(&self) -> bool {
        self.mode == OsdMode::Lyrics
            && !self.timeline.is_empty()
            && self.clock.map(|clock| clock.playing).unwrap_or(false)
    }

    /// 胶囊坐标始终由歌词窗口当前位置推导；拖动提交时同步调用。
    /// 同时重新选择工具栏展示侧：上方放不下时切到下方，并有滞回阈值。
    fn sync_toolbar_geometry(&mut self) {
        let card_height = self.renderer.card_height();
        let placement = toolbar::choose_placement(
            self.y,
            card_height,
            self.screen_height,
            self.toolbar_placement,
        );
        let (toolbar_x, target_y) = toolbar::geometry(
            self.x,
            self.y,
            self.width,
            card_height,
            self.screen_height,
            placement,
        );
        let hidden_y = toolbar::hidden_y(target_y, placement);

        if placement != self.toolbar_placement {
            self.toolbar_placement = placement;
            // 旧侧的把手命中区不属于新侧，重置后再重建输入区。
            self.pointer_on_grip = false;
            self.input_region_dirty = true;
            self.needs_draw = true;
            self.toolbar_dirty = true;
        }

        self.toolbar_x = toolbar_x;
        self.target_y = target_y;
        self.hidden_y = hidden_y;
    }

    /// 每一帧的 Y：`Y_hidden + (Y_target - Y_hidden) × 弹性进度`。
    /// 水平拖动时 Y 可能不变，X 仍必须在同一个事件批次内跟到歌词窗口下方。
    fn move_toolbar(&mut self) -> Result<()> {
        let progress = self
            .drag
            .as_ref()
            .map(|drag| drag.reveal_value)
            .unwrap_or_else(|| self.reveal.value());
        let new_y =
            self.hidden_y + ((self.target_y - self.hidden_y) as f32 * progress).round() as i32;
        let new_x = self.toolbar_x;
        if new_x == self.toolbar_window_x && new_y == self.toolbar_y {
            return Ok(());
        }
        let y_changed = new_y != self.toolbar_y;
        self.toolbar_y = new_y;
        self.toolbar_window_x = new_x;
        // 只改坐标：每帧 ABOVE 会迫使合成器反复重排层级，是动画卡顿的主因。
        self.conn.configure_window(
            self.toolbar.id,
            &ConfigureWindowAux::new().x(new_x).y(new_y),
        )?;
        // 输入区锚定屏幕位置；非拖动帧在同一批请求内先 Configure 再 Shape。
        // 拖动期间只记录 dirty，松手后再统一应用，拖动路径不触碰 XShape。
        // 纯水平移动不需要重设输入区：XShape 坐标相对窗口，会随窗口一起平移。
        if y_changed && config::passthrough() {
            self.input_region_dirty = true;
        }
        Ok(())
    }

    fn apply_input_regions(&mut self) -> Result<()> {
        let card_height = self.renderer.card_height();
        // 歌词窗口：
        // - 普通模式：整块卡片 + peek 热点 + 拖拽把手接收输入，Enter/Leave 即 :hover。
        // - 穿透模式：完全置空，点击与悬停全部落到桌面。此时 hover 由工具栏窗口
        //   底部的悬停带负责（见下），因此不需要也不应该再让歌词窗口接收输入。
        let mut lyrics_rects = Vec::with_capacity(3);
        if !config::passthrough() {
            // 关键：不按文字矩形抠洞。XShape 抠洞会把连续窗口切成多块，导致
            // Enter/Leave 在文字边缘反复触发（hover 抖动）；整块卡片保持单一
            // 矩形输入区，Enter/Leave 只在卡片边界发生。
            lyrics_rects.push(Rectangle::from(ui_region(self.width, card_height)));
            lyrics_rects.push(Rectangle::from(peek_region(self.width)));
            if !self.locked {
                lyrics_rects.push(Rectangle::from(drag_handle_region(self.width, card_height)));
            }
        }
        self.conn.shape_rectangles(
            SO::SET,
            SK::INPUT,
            ClipOrdering::UNSORTED,
            self.lyrics.id,
            0,
            0,
            &lyrics_rects,
        )?;

        // 工具栏窗口：
        // - 胶囊本体在显示时接收点击（穿透模式下也能用按钮恢复设置）。
        // - 穿透模式下额外保留面向胶囊一侧的悬停带；它与胶囊同属一个窗口且相互衔接，
        //   指针从悬停带移到胶囊不会产生跨窗口 Enter/Leave。悬停带是事件 / 拖拽输入区，
        //   是否唤出工具栏由把手命中区（`grip_hit_input`）单独判定，输入区不缩小。
        let mut toolbar_rects = Vec::with_capacity(2);
        let offset = self.toolbar_y - self.target_y;
        if self.toolbar_input_active {
            // 输入区与悬停带一样锚定屏幕位置，避免动画位移造成边界抖动。
            toolbar_rects.push(Rectangle::from(toolbar::capsule_input(
                offset,
                self.toolbar_placement,
            )));
        }
        if config::passthrough() {
            // 用当前动画偏移把输入区富有胶囊的一侧钉在展开态位置，避免
            // 入场/退场位移把光标移出输入区，产生 Leave → 收起 → Enter 的抖动循环。
            toolbar_rects.push(Rectangle::from(toolbar::hover_band_input(
                offset,
                self.toolbar_placement,
            )));
        }
        self.conn.shape_rectangles(
            SO::SET,
            SK::INPUT,
            ClipOrdering::UNSORTED,
            self.toolbar.id,
            0,
            0,
            &toolbar_rects,
        )?;
        self.conn.flush()?;
        Ok(())
    }

    fn draw(&mut self) -> Result<()> {
        self.draw_lyrics()?;
        self.draw_toolbar()?;
        self.needs_draw = false;
        Ok(())
    }

    /// 虚线辅助边框与把手高亮的 hover 判定。
    ///
    /// - 普通模式：指针在歌词卡片输入区；
    /// - 穿透模式：歌词窗口无输入区，只有指针位于穿透把手命中区时才触发虚线。
    ///   宽悬停带仍负责事件与拖拽，但不再单独代表“歌词 UI 上沿”而触发高亮。
    fn guide_hover(&self) -> bool {
        self.pointer_in_lyrics
            || (config::passthrough() && self.pointer_in_toolbar && self.pointer_on_grip)
    }

    /// 把手命中区，坐标相对工具栏窗口左上角。
    ///
    /// 用实际已应用的工具栏窗口坐标 `toolbar_window_x` / `toolbar_y` 换算，
    /// 保证隐藏 / 显示动画期间命中区跟着窗口移动而不会随目标坐标漂移。
    /// 结果按工具栏窗口边界裁剪；裁剪后为空则视为不在命中区。
    fn grip_hit_input(&mut self) -> PixelRect {
        let card_height = self.renderer.card_height();
        let at_bottom = self.toolbar_placement == ToolbarPlacement::Below;
        let grip = grip_hit_rect(self.width, card_height, at_bottom);
        let x = self.x + grip.x as i32 - self.toolbar_window_x;
        let y = self.y + grip.y as i32 - self.toolbar_y;

        let left = x.max(0);
        let top = y.max(0);
        let right = (x + grip.width as i32).min(toolbar::width() as i32);
        let bottom = (y + grip.height as i32).min(toolbar::window_height() as i32);
        PixelRect {
            x: left as i16,
            y: top as i16,
            width: (right - left).max(0) as u16,
            height: (bottom - top).max(0) as u16,
        }
    }

    fn draw_lyrics(&mut self) -> Result<()> {
        let card_height = self.renderer.card_height();
        // 穿透把手跟随选边：工具栏在下方时镜像到卡片底部。
        self.renderer
            .set_grip_at_bottom(self.toolbar_placement == ToolbarPlacement::Below);
        let offset = self.line_scroll_offset();
        let guide_hover = self.guide_hover();
        let now = Instant::now();
        let hint_alpha = self.hint_alpha(now);
        let outgoing = self.outgoing.as_ref().map(|outgoing| OutgoingLine {
            text: outgoing.text.as_str(),
            slot: outgoing.slot,
            font: outgoing.font,
            active: outgoing.active,
            alpha: 1.0
                - (outgoing.started_at.elapsed().as_secs_f32() / OUTGOING_FADE.as_secs_f32())
                    .clamp(0.0, 1.0),
        });

        // cross-fade 期间上传高度取旧 / 新卡片高度的较大值；卡片变矮时也要
        // 多上传一帧，避免高卡片切到矮卡片时旧像素残留在下方。
        let mut upload_height = card_height.max(self.last_card_height);
        let mut transition_finished = false;
        let dragging = self.drag.is_some();
        // 拖动开始时必须丢弃尚未完成的转场：下一次直接绘制目标帧。
        if dragging && self.frame_transition.is_some() {
            self.frame_transition = None;
        }
        let crossfade = if dragging {
            None
        } else {
            self.frame_transition.as_ref()
        };
        // 稳态（无过渡 / 滚动 / 呼吸）下先比较像素指纹：完全一致就不需要
        // 重新绘制、编码与上传；逐字推进时常见连续几帧落在同一子像素区间。
        let steady = crossfade.is_none()
            && self.line_scroll.is_none()
            && self.outgoing.is_none()
            && offset.abs() <= f32::EPSILON
            && (hint_alpha - 1.0).abs() <= f32::EPSILON;
        let steady_key = if steady {
            Some(self.renderer.paint_key(&self.frame, guide_hover))
        } else {
            None
        };
        if steady_key.is_some() && steady_key == self.last_paint {
            self.last_card_height = card_height;
            return Ok(());
        }
        // 交错双行的稳态帧只有活跃槽位所在半区会变化：上一次已完整上传且
        // 除逐字进度外场景完全一致时，只编码 / 上传这半张卡片。
        // 拖动中进一步按活跃行墨迹收窄条带；全局输入变化或滚动换行回退整卡。
        let band = match (steady_key.as_ref(), self.last_paint.as_ref()) {
            (Some(current), Some(previous)) if self.last_card_height == card_height => {
                if dragging {
                    current.drag_upload_band(previous)
                } else if current.only_active_line_changed(previous) {
                    current.active_half()
                } else {
                    None
                }
            }
            _ => None,
        };
        // 稳态普通歌词只重绘活跃行墨迹条带；上传切片仍沿用上面的 band。
        // 单行模式没有上传半区，但同样满足“只有活跃行进度变化”，仍应部分重绘。
        // 占位提示 / 滚动双行 / 转场动画继续完整渲染。
        let only_active_changed = match (steady_key.as_ref(), self.last_paint.as_ref()) {
            (Some(current), Some(previous)) if self.last_card_height == card_height => {
                current.only_active_line_changed(previous)
            }
            _ => false,
        };
        let use_partial = only_active_changed
            && !self.frame.centered_hint
            && !(config::display_mode() == 0
                && config::two_line_style() == config::TWO_LINE_STYLE_SCROLL);
        let partial_band = if use_partial {
            steady_key.as_ref().and_then(|key| key.active_ink_band())
        } else {
            None
        };
        let render_start = Instant::now();
        let output = if let Some(transition) = crossfade {
            let elapsed = now.saturating_duration_since(transition.started_at);
            let raw = (elapsed.as_secs_f32() / transition.duration.as_secs_f32()).clamp(0.0, 1.0);
            upload_height = upload_height.max(transition.from_card_height);
            transition_finished = raw >= 1.0;
            self.renderer.render_crossfade(
                &transition.from,
                &self.frame,
                guide_hover,
                toolbar::spring(raw),
                transition.from_card_height,
            )
        } else if let Some(outgoing) = outgoing {
            self.renderer
                .render_with_scroll(&self.frame, guide_hover, offset, Some(outgoing))
        } else if use_partial {
            self.renderer
                .render_with_partial(&self.frame, guide_hover, partial_band)
        } else if offset.abs() > f32::EPSILON {
            self.renderer
                .render_with_offset(&self.frame, guide_hover, offset)
        } else if (hint_alpha - 1.0).abs() <= f32::EPSILON {
            self.renderer.render(&self.frame, guide_hover)
        } else {
            self.renderer
                .render_hint(&self.frame, guide_hover, hint_alpha)
        };
        let render_elapsed = render_start.elapsed();
        // 逐字进度让歌词区域每 16ms 重绘一次，但卡片外的像素始终透明：
        // 只编码并上传歌词卡片所在的横向条带，避免每次整窗传输。
        let vertical_band = choose_upload_vertical_band(use_partial, partial_band, band);
        let (upload_y, upload_height) = match vertical_band {
            Some((top, height)) => (CARD_Y + top, height),
            None => (CARD_Y, upload_height),
        };
        let active_x = steady_key.as_ref().and_then(|key| key.active_upload_x());
        let (upload_x, upload_width) =
            horizontal_upload(self.direct_upload, use_partial, self.width, active_x)
                .unwrap_or((0, self.width));
        let row_bytes = self.width as usize * 4;
        let start = upload_y as usize * row_bytes;
        let end = start + upload_height as usize * row_bytes;
        debug_assert!(end <= output.len());
        debug_assert!(upload_x >= 0);
        debug_assert!(upload_x + upload_width as i32 <= self.width as i32);
        debug_assert!(upload_y >= 0);
        debug_assert!(upload_y + upload_height <= HEIGHT as i32);
        let card = &output[start..end];
        let uploaded_bytes = upload_width as usize * upload_height as usize * 4;
        let uploaded_bytes = uploaded_bytes as u64;
        let (encode_elapsed, upload_elapsed) = if self.direct_upload {
            let upload_start = Instant::now();
            if upload_width != self.width {
                pack_rows(
                    output,
                    self.width,
                    upload_x,
                    upload_y,
                    upload_width,
                    upload_height as u16,
                    &mut self.lyrics_encoded,
                );
            }
            let upload = if upload_width == self.width {
                card
            } else {
                &self.lyrics_encoded
            };
            self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                self.lyrics.id,
                self.lyrics.gc,
                upload_width,
                upload_height as u16,
                upload_x as i16,
                upload_y as i16,
                0,
                self.visual.depth,
                upload,
            )?;
            (Duration::ZERO, upload_start.elapsed())
        } else {
            let encode_start = Instant::now();
            self.lyrics_encoded.resize(card.len(), 0);
            self.layout.encode_into(card, &mut self.lyrics_encoded);
            let encode_elapsed = encode_start.elapsed();
            let upload_start = Instant::now();
            self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                self.lyrics.id,
                self.lyrics.gc,
                self.width,
                upload_height as u16,
                0,
                upload_y as i16,
                0,
                self.visual.depth,
                &self.lyrics_encoded,
            )?;
            (encode_elapsed, upload_start.elapsed())
        };
        if transition_finished {
            // 已经按最大高度上传完成态；清除后下一帧回落到当前卡片高度。
            self.frame_transition = None;
        }
        self.last_paint = steady_key;
        self.last_card_height = card_height;
        if dragging {
            self.drag_stats.draw(
                render_elapsed,
                encode_elapsed,
                upload_elapsed,
                uploaded_bytes,
            );
        }
        Ok(())
    }

    fn draw_toolbar(&mut self) -> Result<()> {
        let opacity = self.reveal.value().clamp(0.0, 1.0);
        let path = self.render_path;
        let key = ToolbarKey {
            // XRender 路径下淡入淡出由遮罩控制，内容本身与动画进度无关。
            fade: if path.is_some() { 0 } else { opacity.to_bits() },
            // 内容键带上固定的工具栏不透明度 / 主题：歌词透明度与虚线配置
            // 不会触发工具栏重建，切换明暗主题仍会刷新。
            theme_opacity: toolbar::background_opacity(),
            dark: config::resolved_dark(),
            hovered: self.hovered_button,
            pressed: self.pressed_button,
            playing: self.frame.playing,
            liked: config::liked(),
            locked: config::locked(),
            passthrough: config::passthrough(),
        };
        let content_changed = self.toolbar_key.as_ref() != Some(&key);
        if content_changed {
            self.toolbar_key = Some(key);
            let (font_system, cache) = self.renderer.font_system_and_cache();
            let pixels = self.toolbar_renderer.render(
                font_system,
                cache,
                &self.frame,
                self.hovered_button,
                self.pressed_button,
            );
            self.toolbar_encoded.resize(pixels.len(), 0);
            let fade = if path.is_some() { 1.0 } else { opacity };
            for (pixel, dst) in pixels
                .chunks_exact(4)
                .zip(self.toolbar_encoded.chunks_exact_mut(4))
            {
                if fade >= 1.0 {
                    self.layout.write(pixel, dst);
                } else {
                    // 预乘 alpha：缩淡时必须同时缩放 RGB，否则半透明帧会偏亮。
                    let mut rgba = [0u8; 4];
                    rgba.copy_from_slice(pixel);
                    for channel in rgba.iter_mut() {
                        *channel = (*channel as f32 * fade).round() as u8;
                    }
                    self.layout.write(&rgba, dst);
                }
            }
        }

        if let Some(path) = path {
            if content_changed {
                self.conn.put_image(
                    ImageFormat::Z_PIXMAP,
                    path.content_pixmap,
                    self.toolbar.gc,
                    toolbar::width(),
                    toolbar::window_height(),
                    0,
                    0,
                    0,
                    self.visual.depth,
                    &self.toolbar_encoded,
                )?;
            }
            // 只更新 1 字节遮罩 + 一次 RenderComposite：无大块像素上传。
            let mask = [(opacity * 255.0).round() as u8];
            self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                path.mask_pixmap,
                path.mask_gc,
                1,
                1,
                0,
                0,
                0,
                8,
                &mask,
            )?;
            let clear = [xrender::Color {
                red: 0,
                green: 0,
                blue: 0,
                alpha: 0,
            }];
            let full = [Rectangle {
                x: 0,
                y: 0,
                width: toolbar::width(),
                height: toolbar::window_height(),
            }];
            self.conn
                .render_fill_rectangles(PictOp::SRC, path.window_picture, clear[0], &full)?;
            self.conn.render_composite(
                PictOp::OVER,
                path.content_picture,
                path.mask_picture,
                path.window_picture,
                0,
                0,
                0,
                0,
                0,
                0,
                toolbar::width(),
                toolbar::window_height(),
            )?;
        } else if content_changed {
            // 无 RENDER 扩展时退回直接上传。
            self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                self.toolbar.id,
                self.toolbar.gc,
                toolbar::width(),
                toolbar::window_height(),
                0,
                0,
                0,
                self.visual.depth,
                &self.toolbar_encoded,
            )?;
        }
        self.toolbar_dirty = false;
        Ok(())
    }

    fn handle_event(&mut self, event: Event) -> Result<()> {
        match event {
            Event::ButtonPress(button) if button.detail == 1 && button.event == self.toolbar.id => {
                // 按钮优先于悬停带，避免底部把手吞掉胶囊按钮的点击。
                if self.buttons_active {
                    for hit in toolbar::hits() {
                        if self.in_region(
                            button.event_x,
                            button.event_y,
                            PixelRect {
                                x: hit.x,
                                y: hit.y,
                                width: hit.width,
                                height: hit.height,
                            },
                        ) {
                            // 按压时先记录，松手才触发；底色加深提供物理反馈。
                            self.pressed_button = Some(hit.button);
                            self.toolbar_dirty = true;
                            return Ok(());
                        }
                    }
                }
                // 穿透模式：底部悬停带同时是拖拽把手。按住它可移动歌词窗口，
                // 其余区域保持点击穿透。
                if config::passthrough()
                    && !self.locked
                    && self.in_region(
                        button.event_x,
                        button.event_y,
                        toolbar::hover_band_input(
                            self.toolbar_y - self.target_y,
                            self.toolbar_placement,
                        ),
                    )
                {
                    grab_pointer(
                        &self.conn,
                        false,
                        self.toolbar.id,
                        EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION,
                        GrabMode::ASYNC,
                        GrabMode::ASYNC,
                        0u32,
                        0u32,
                        button.time,
                    )?;
                    self.start_drag(button.root_x, button.root_y);
                }
            }
            Event::ButtonPress(button) if button.detail == 1 && button.event == self.lyrics.id => {
                if !self.buttons_active
                    && self.in_region(button.event_x, button.event_y, peek_region(self.width))
                {
                    self.hover_target = true;
                    self.leave_deadline = None;
                    self.needs_draw = true;
                    self.reveal.set_target(1.0);
                    self.input_region_dirty = true;
                    return Ok(());
                }
                if self.locked {
                    return Ok(());
                }
                grab_pointer(
                    &self.conn,
                    false,
                    self.lyrics.id,
                    EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                    0u32,
                    0u32,
                    button.time,
                )?;
                self.start_drag(button.root_x, button.root_y);
            }
            Event::ButtonRelease(button) if button.detail == 1 => {
                // 松手与最后一次 Motion 可能在同一批事件中：先提交最终位置。
                if self.drag_dirty {
                    self.drag_dirty = false;
                    self.commit_drag()?;
                }
                self.needs_draw = true;
                if button.event == self.toolbar.id {
                    if let Some(pressed) = self.pressed_button.take() {
                        // 只有仍在原按钮上松手才触发点击。
                        let still_inside = toolbar::hits().into_iter().any(|hit| {
                            hit.button == pressed
                                && self.in_region(
                                    button.event_x,
                                    button.event_y,
                                    PixelRect {
                                        x: hit.x,
                                        y: hit.y,
                                        width: hit.width,
                                        height: hit.height,
                                    },
                                )
                        });
                        if still_inside {
                            self.trigger_toolbar(pressed)?;
                        }
                    }
                    self.toolbar_dirty = true;
                } else if self.pressed_button.is_some() {
                    // 在别处松手：取消按压，避免卡在按下状态。
                    self.pressed_button = None;
                    self.toolbar_dirty = true;
                }
                if self.drag.take().is_some() {
                    config::set_window_position(self.x, self.y);
                    ungrab_pointer(&self.conn, button.time)?;
                    // 拖动结束：恢复 hover 状态，工具栏保持在当前位置。
                    // 拖动只可能从歌词卡片（普通模式）或悬停带（穿透模式）
                    // 发起，指针相对窗口的位置在拖动中不变，据此恢复归属。
                    self.hover_target = true;
                    self.leave_deadline = None;
                    self.reveal.set_target(1.0);
                    self.pointer_in_lyrics = !config::passthrough();
                    self.pointer_in_toolbar = config::passthrough();
                }
                let pending = std::mem::take(&mut self.pending_commands);
                for command in pending {
                    self.apply_command(command)?;
                }
            }
            Event::MotionNotify(motion) if self.drag.is_some() => {
                // 纯计算：只更新目标位置，ConfigureWindow 由主循环每帧合并提交。
                let (root_x, root_y, window_x, window_y) = {
                    let drag = self.drag.as_ref().unwrap();
                    (drag.root_x, drag.root_y, drag.window_x, drag.window_y)
                };
                self.x = window_x + motion.root_x as i32 - root_x;
                self.y = window_y + motion.root_y as i32 - root_y;
                self.drag_dirty = true;
                self.drag_stats.motion();
            }
            Event::MotionNotify(motion) if motion.event == self.toolbar.id => {
                // 是否唤出工具栏由把手命中区决定；宽悬停带只负责事件与拖拽。
                // 指针在悬停带内但不在把手上时不改变 `hover_target`；从把手移到
                // 胶囊时 `should_hover` 仍为真，不会收起。
                let offset = self.toolbar_y - self.target_y;
                let grip = self.grip_hit_input();
                let in_grip = self.in_region(motion.event_x, motion.event_y, grip);
                let in_capsule = self.in_region(
                    motion.event_x,
                    motion.event_y,
                    toolbar::capsule_input(offset, self.toolbar_placement),
                );
                if in_grip != self.pointer_on_grip {
                    self.pointer_on_grip = in_grip;
                    self.needs_draw = true;
                }
                let should_hover = in_grip || (self.toolbar_input_active && in_capsule);
                if should_hover && !self.hover_target {
                    self.hover_target = true;
                    self.leave_deadline = None;
                    self.input_region_dirty = true;
                    self.needs_draw = true;
                }
                // 事件驱动按钮 hover：无需额外指针查询，动画不被阻塞。
                if self.buttons_active {
                    let hovered = toolbar::hits()
                        .into_iter()
                        .find(|hit| {
                            motion.event_x >= hit.x
                                && motion.event_x < hit.x + hit.width as i16
                                && motion.event_y >= hit.y
                                && motion.event_y < hit.y + hit.height as i16
                        })
                        .map(|hit| hit.button);
                    if hovered != self.hovered_button {
                        self.hovered_button = hovered;
                        self.toolbar_dirty = true;
                    }
                }
            }

            // EnterNotify / LeaveNotify 驱动 hover（普通 / 穿透模式一致）。
            // 用两个布尔量记录指针当前在哪个窗口的输入区内：从歌词窗口移到
            // 工具栏胶囊时两个事件可能乱序到达，只有在「两个窗口都不在」时
            // 才启动宽限期，避免工具栏在跨窗口移动时被误判为离开。
            // 拖动期间（pointer grab）忽略，避免工具栏跟随窗口时弹跳。
            //
            // 指针归属一有变化就立即重绘：虚线辅助边框不依赖歌词进度帧，
            // 暂停时也能随鼠标进出即时出现 / 消失。
            Event::EnterNotify(event) if self.drag.is_none() => {
                let mut pointer_changed = false;
                if event.event == self.lyrics.id {
                    pointer_changed = !self.pointer_in_lyrics;
                    self.pointer_in_lyrics = true;
                    // 非穿透模式：歌词窗口输入区仍直接唤出工具栏。
                    self.leave_deadline = None;
                    if !self.hover_target {
                        self.hover_target = true;
                        self.needs_draw = true;
                    }
                } else if event.event == self.toolbar.id {
                    pointer_changed = !self.pointer_in_toolbar;
                    self.pointer_in_toolbar = true;
                    let offset = self.toolbar_y - self.target_y;
                    let grip = self.grip_hit_input();
                    let in_grip = self.in_region(event.event_x, event.event_y, grip);
                    let in_capsule = self.in_region(
                        event.event_x,
                        event.event_y,
                        toolbar::capsule_input(offset, self.toolbar_placement),
                    );
                    pointer_changed |= in_grip != self.pointer_on_grip;
                    self.pointer_on_grip = in_grip;
                    // 只有进入把手命中区才唤出；已展开时进入胶囊保持展开
                    // （含收起动画期间从胶囊重新进入）。
                    let should_hover = in_grip || (self.toolbar_input_active && in_capsule);
                    if should_hover {
                        self.leave_deadline = None;
                        if !self.hover_target {
                            self.hover_target = true;
                            self.needs_draw = true;
                        }
                    }
                }
                if pointer_changed {
                    self.needs_draw = true;
                }
            }
            Event::LeaveNotify(event) if self.drag.is_none() => {
                let mut pointer_changed = false;
                if event.event == self.lyrics.id {
                    pointer_changed = self.pointer_in_lyrics;
                    self.pointer_in_lyrics = false;
                } else if event.event == self.toolbar.id {
                    pointer_changed = self.pointer_in_toolbar;
                    self.pointer_in_toolbar = false;
                    self.pointer_on_grip = false;
                }
                if pointer_changed {
                    self.needs_draw = true;
                }
                if !self.pointer_in_lyrics
                    && !self.pointer_in_toolbar
                    && self.hover_target
                    && self.leave_deadline.is_none()
                {
                    self.leave_deadline = Some(Instant::now() + toolbar::LEAVE_GRACE);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn in_region(&self, x: i16, y: i16, region: PixelRect) -> bool {
        x >= region.x
            && y >= region.y
            && x < region.x + region.width as i16
            && y < region.y + region.height as i16
    }

    fn notify_close(&self) {
        self.stop.store(true, Ordering::Release);
        notify_close();
    }
}

impl From<PixelRect> for Rectangle {
    fn from(rect: PixelRect) -> Self {
        Self {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
        }
    }
}

fn create_window(
    conn: &RustConnection,
    root: u32,
    visual: &VisualInfo,
    colormap: u32,
    x: i32,
    y: i32,
    width: u16,
    height: u16,
    event_mask: EventMask,
) -> Result<XWindow> {
    let id = conn.generate_id()?;
    let gc = conn.generate_id()?;
    let aux = CreateWindowAux::new()
        .background_pixel(0)
        .border_pixel(0)
        .colormap(colormap)
        .override_redirect(1u32)
        .event_mask(event_mask);
    conn.create_window(
        visual.depth,
        id,
        root,
        x as i16,
        y as i16,
        width,
        height,
        0,
        WindowClass::INPUT_OUTPUT,
        visual.id,
        &aux,
    )?;
    conn.create_gc(gc, id, &CreateGCAux::new())?;
    Ok(XWindow { id, gc })
}

/// 建立 XRender 缓存路径。RENDER 扩展或所需格式缺失时返回 None，调用方回退到 put_image。
fn setup_render(
    conn: &RustConnection,
    root: u32,
    visual: &VisualInfo,
    toolbar_window: u32,
) -> Result<Option<RenderPath>> {
    // 先确认扩展可用，避免后续请求触发 BadRequest。
    conn.render_query_version(1, 0)?.reply()?;
    let formats = conn.render_query_pict_formats()?.reply()?;
    let argb = formats.formats.iter().find(|format| {
        format.depth == 32
            && format.type_ == PictType::DIRECT
            && format.direct.red_mask == 0xFF
            && format.direct.red_shift == 16
            && format.direct.green_mask == 0xFF
            && format.direct.green_shift == 8
            && format.direct.blue_mask == 0xFF
            && format.direct.blue_shift == 0
            && format.direct.alpha_mask == 0xFF
            && format.direct.alpha_shift == 24
            && visual.masks[0] == 0x00FF_0000
    });
    let a8 = formats.formats.iter().find(|format| {
        format.depth == 8
            && format.type_ == PictType::DIRECT
            && format.direct.alpha_mask == 0xFF
            && format.direct.red_mask == 0
            && format.direct.green_mask == 0
            && format.direct.blue_mask == 0
    });
    let (Some(argb), Some(a8)) = (argb, a8) else {
        return Ok(None);
    };

    let content_pixmap = conn.generate_id()?;
    conn.create_pixmap(
        visual.depth,
        content_pixmap,
        root,
        toolbar::width(),
        toolbar::window_height(),
    )?;
    let content_picture = conn.generate_id()?;
    conn.render_create_picture(
        content_picture,
        content_pixmap,
        argb.id,
        &CreatePictureAux::new(),
    )?;
    let window_picture = conn.generate_id()?;
    conn.render_create_picture(
        window_picture,
        toolbar_window,
        argb.id,
        &CreatePictureAux::new(),
    )?;

    let mask_pixmap = conn.generate_id()?;
    conn.create_pixmap(8, mask_pixmap, root, 1, 1)?;
    let mask_gc = conn.generate_id()?;
    conn.create_gc(mask_gc, mask_pixmap, &CreateGCAux::new())?;
    let mask_picture = conn.generate_id()?;
    conn.render_create_picture(
        mask_picture,
        mask_pixmap,
        a8.id,
        &CreatePictureAux::new().repeat(Repeat::NORMAL),
    )?;
    conn.flush()?;
    Ok(Some(RenderPath {
        content_pixmap,
        content_picture,
        window_picture,
        mask_pixmap,
        mask_gc,
        mask_picture,
    }))
}

fn find_argb_visual(screen: &x11rb::protocol::xproto::Screen) -> Option<VisualInfo> {
    for depth in &screen.allowed_depths {
        if depth.depth != 32 {
            continue;
        }
        for visual in &depth.visuals {
            if visual.class != VisualClass::TRUE_COLOR {
                continue;
            }
            if visual.red_mask == 0 || visual.green_mask == 0 || visual.blue_mask == 0 {
                continue;
            }
            let used = visual.red_mask | visual.green_mask | visual.blue_mask;
            let alpha = !used & 0xFF_FF_FF_FF;
            return Some(VisualInfo {
                depth: depth.depth,
                id: visual.visual_id,
                masks: [visual.red_mask, visual.green_mask, visual.blue_mask, alpha],
            });
        }
    }
    None
}

/// 把源画布中的子矩形按行紧密装箱到 `dst`。
///
/// 越界部分保持为 0，调用方仍应先 clamp 并 `debug_assert`；输出长度始终精确为
/// `width * height * 4`。
fn pack_rows(
    src: &[u8],
    src_width: u16,
    x: i32,
    y: i32,
    width: u16,
    height: u16,
    dst: &mut Vec<u8>,
) {
    let dst_row_bytes = width as usize * 4;
    dst.clear();
    dst.resize(dst_row_bytes * height as usize, 0);
    if width == 0 || height == 0 || src_width == 0 {
        return;
    }
    let src_row_bytes = src_width as usize * 4;
    let src_height = src.len() / src_row_bytes;
    let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
        return;
    };
    if x >= src_width as usize || y >= src_height {
        return;
    }
    let copy_width = (src_width as usize - x).min(width as usize);
    let copy_height = (src_height - y).min(height as usize);
    for row in 0..copy_height {
        let src_start = (y + row) * src_row_bytes + x * 4;
        let dst_start = row * dst_row_bytes;
        dst[dst_start..dst_start + copy_width * 4]
            .copy_from_slice(&src[src_start..src_start + copy_width * 4]);
    }
}

/// 计算 direct 部分重绘时的横向上传范围；其它场景保持整窗宽度。
fn horizontal_upload(
    direct_upload: bool,
    use_partial: bool,
    window_width: u16,
    active_x: Option<(i32, i32)>,
) -> Option<(i32, u16)> {
    if !direct_upload || !use_partial {
        return None;
    }
    let (left, right) = active_x?;
    if left < 0 || right <= left || right > window_width as i32 {
        return None;
    }
    let width = right - left;
    (width < window_width as i32).then_some((left, width as u16))
}

/// P4b：部分重绘时纵向上传条带跟随 `active_ink_band`，其它场景保持 legacy band。
fn choose_upload_vertical_band(
    use_partial: bool,
    partial_band: Option<(i32, i32)>,
    legacy_band: Option<(i32, i32)>,
) -> Option<(i32, i32)> {
    if use_partial {
        partial_band.or(legacy_band)
    } else {
        legacy_band
    }
}

/// 预计算各通道位移 / 位数，避免每个像素再做循环与位宽计算。
struct ArgbLayout {
    masks: [u32; 4],
    shifts: [u32; 4],
    multipliers: [u32; 4],
    /// 四通道均为 8bit 且按字节对齐时，RGBA 源字节到目标字节的重排表。
    /// 绝大多数 32 位 ARGB visual 都命中，此时逐像素编码退化为三次字节交换。
    perm: Option<[u8; 4]>,
}

impl ArgbLayout {
    fn new(masks: [u32; 4]) -> Self {
        let mut layout = Self {
            masks,
            shifts: [0; 4],
            multipliers: [1; 4],
            perm: None,
        };
        for (i, mask) in masks.into_iter().enumerate() {
            let bits = mask.count_ones();
            layout.shifts[i] = mask.trailing_zeros();
            layout.multipliers[i] = if bits == 0 || bits == 8 {
                1
            } else {
                (1u32 << bits) - 1
            };
        }
        let mut perm = [0u8; 4];
        let mut fast = true;
        for (channel, mask) in masks.iter().enumerate() {
            if mask.count_ones() != 8 {
                fast = false;
                break;
            }
            let shift = mask.trailing_zeros();
            if shift % 8 != 0 {
                fast = false;
                break;
            }
            let byte = if cfg!(target_endian = "little") {
                (shift / 8) as usize
            } else {
                3 - (shift / 8) as usize
            };
            perm[byte] = channel as u8;
        }
        if fast {
            layout.perm = Some(perm);
        }
        layout
    }

    /// `Renderer` 可直接输出的目标字节序；其它 visual 返回 `None` 并走编码回退。
    pub(crate) fn pixel_order(&self) -> Option<PixelOrder> {
        match self.perm? {
            [0, 1, 2, 3] => Some(PixelOrder::Rgba),
            [2, 1, 0, 3] => Some(PixelOrder::Bgra),
            _ => None,
        }
    }

    #[inline]
    fn write(&self, rgba: &[u8], dst: &mut [u8]) {
        if let Some(perm) = self.perm {
            dst[0] = rgba[perm[0] as usize];
            dst[1] = rgba[perm[1] as usize];
            dst[2] = rgba[perm[2] as usize];
            dst[3] = rgba[perm[3] as usize];
            return;
        }
        let mut value = 0u32;
        for i in 0..4 {
            if self.masks[i] == 0 {
                continue;
            }
            let component = rgba[i] as u32;
            let scaled = if self.multipliers[i] == 1 {
                component
            } else {
                component * self.multipliers[i] / 255
            };
            value |= (scaled << self.shifts[i]) & self.masks[i];
        }
        dst.copy_from_slice(&value.to_ne_bytes());
    }

    /// 批量把 RGBA 画布编码为 visual 字节序。
    ///
    /// 常用 8bit 通道走逐像素字节重排；其余少见 visual 回退到通用 `write`。
    fn encode_into(&self, src: &[u8], dst: &mut [u8]) {
        debug_assert_eq!(src.len(), dst.len());
        let Some(perm) = self.perm else {
            for (pixel, out) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                self.write(pixel, out);
            }
            return;
        };
        match perm {
            [0, 1, 2, 3] => dst.copy_from_slice(src),
            // 典型 X11/ARGB32：RGBA -> BGRA，固定下标消除逐字节边界检查。
            [2, 1, 0, 3] => {
                for (pixel, out) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                    out[0] = pixel[2];
                    out[1] = pixel[1];
                    out[2] = pixel[0];
                    out[3] = pixel[3];
                }
            }
            perm => {
                for (pixel, out) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                    out[0] = pixel[perm[0] as usize];
                    out[1] = pixel[perm[1] as usize];
                    out[2] = pixel[perm[2] as usize];
                    out[3] = pixel[perm[3] as usize];
                }
            }
        }
    }
}

fn intern(conn: &RustConnection, name: &str) -> Result<u32> {
    let reply = conn.intern_atom(false, name.as_bytes())?.reply()?;
    Ok(reply.atom)
}

fn set_u32_property(
    conn: &RustConnection,
    window: u32,
    property: u32,
    values: &[u32],
) -> Result<()> {
    let mut data = Vec::with_capacity(values.len() * 4);
    for value in values {
        data.extend_from_slice(&value.to_ne_bytes());
    }
    change_property(
        conn,
        PropMode::REPLACE,
        window,
        property,
        AtomEnum::ATOM,
        32,
        values.len() as u32,
        &data,
    )?;
    Ok(())
}

fn set_hints(conn: &RustConnection, window: u32, utility: bool) -> Result<()> {
    let window_type = if utility {
        // UTILITY 对 override-redirect 会被 Mutter 降级为 OVERRIDE_OTHER，
        // 不会被 Hide Top Bar / Ubuntu Dock 的 intellihide 跟踪。
        intern(conn, "_NET_WM_WINDOW_TYPE_UTILITY")?
    } else {
        // 不要用 DOCK：Mutter 会为 override-redirect 保留 DOCK 类型，
        // intellihide 会跟踪它，拖动歌词时反复显示 / 隐藏顶栏并连带激活
        // 左上角热区。NOTIFICATION 仍在 override-redirect 顶层，但不在
        // 这两个扩展的窗口类型列表里。
        intern(conn, "_NET_WM_WINDOW_TYPE_NOTIFICATION")?
    };
    set_u32_property(
        conn,
        window,
        intern(conn, "_NET_WM_WINDOW_TYPE")?,
        &[window_type],
    )?;

    // 两层窗口都置顶、不进任务栏与分页器。
    let skip_taskbar = intern(conn, "_NET_WM_STATE_SKIP_TASKBAR")?;
    let skip_pager = intern(conn, "_NET_WM_STATE_SKIP_PAGER")?;
    let sticky = intern(conn, "_NET_WM_STATE_STICKY")?;
    let above = intern(conn, "_NET_WM_STATE_ABOVE")?;
    set_u32_property(
        conn,
        window,
        intern(conn, "_NET_WM_STATE")?,
        &[skip_taskbar, skip_pager, sticky, above],
    )?;

    let name = if utility {
        "Reyalpcisum Lyrics Toolbar"
    } else {
        "Reyalpcisum Desktop Lyrics"
    };
    change_property(
        conn,
        PropMode::REPLACE,
        window,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        8,
        name.len() as u32,
        name.as_bytes(),
    )?;
    let utf8 = intern(conn, "UTF8_STRING")?;
    change_property(
        conn,
        PropMode::REPLACE,
        window,
        intern(conn, "_NET_WM_NAME")?,
        utf8,
        8,
        name.len() as u32,
        name.as_bytes(),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_frame(current: &str, pending: &str, partial: f32) -> OsdFrame {
        OsdFrame {
            first: crate::OsdLine {
                current: current.to_string(),
                pending: pending.to_string(),
                partial,
            },
            ..OsdFrame::default()
        }
    }

    #[test]
    fn replace_timeline_clears_glyph_cache_and_handles_edge_cases() {
        let _lock = config::display_mode_test_lock();
        let frame = OsdFrame {
            first: crate::OsdLine {
                current: "夜色渐浓".to_string(),
                pending: String::new(),
                partial: 0.0,
            },
            ..OsdFrame::default()
        };
        let lines = vec![TimelineLine {
            time: Duration::ZERO,
            text: "夜色渐浓".to_string(),
            chars: Vec::new(),
        }];

        let mut renderer = render::Renderer::new(WIDTH, HEIGHT);
        let mut timeline = Vec::new();
        renderer.render(&frame, false);
        assert!(
            renderer.glyph_cache_entries() > 0,
            "渲染后应存在字形缓存条目"
        );

        // SetTimeline 路径：替换时间轴并清理字形缓存。
        replace_timeline(&mut timeline, &mut renderer, lines.clone());
        assert_eq!(timeline, lines, "时间轴数据必须原样替换");
        assert_eq!(
            renderer.glyph_cache_entries(),
            0,
            "SetTimeline 路径必须清空字形缓存"
        );

        // 重复 SetTimeline。
        replace_timeline(&mut timeline, &mut renderer, lines.clone());
        assert_eq!(timeline, lines);
        assert_eq!(renderer.glyph_cache_entries(), 0);

        // 空时间轴。
        replace_timeline(&mut timeline, &mut renderer, Vec::new());
        assert!(timeline.is_empty());
        assert_eq!(renderer.glyph_cache_entries(), 0);

        // 本来就是空的缓存。
        let mut fresh = render::Renderer::new(WIDTH, HEIGHT);
        let mut empty = Vec::new();
        replace_timeline(&mut empty, &mut fresh, lines.clone());
        assert_eq!(empty, lines);
        assert_eq!(fresh.glyph_cache_entries(), 0);
    }

    #[test]
    fn frame_key_ignores_partial_and_playing() {
        let mut a = line_frame("国", "国国", 0.0);
        let mut b = a.clone();
        b.first.partial = 0.7;
        b.playing = true;
        assert_eq!(
            FrameKey::new(OsdMode::Lyrics, &a),
            FrameKey::new(OsdMode::Lyrics, &b)
        );

        // 逐字推进只移动 current/pending 分界，整行文字不变：仍是同一帧。
        a.first.current = "国国".to_string();
        a.first.pending = "国".to_string();
        assert_eq!(
            FrameKey::new(OsdMode::Lyrics, &a),
            FrameKey::new(OsdMode::Lyrics, &b)
        );

        // 整行文字变化才是新帧。
        a.first.current = "新行".to_string();
        a.first.pending = String::new();
        assert_ne!(
            FrameKey::new(OsdMode::Lyrics, &a),
            FrameKey::new(OsdMode::Lyrics, &b)
        );
    }

    #[test]
    fn frame_key_compares_concatenated_text() {
        // 分界不同、整行相同（逐字推进的正常形态）→ 同一帧。
        let a = line_frame("国", "国国", 0.0);
        let b = line_frame("国国", "国", 0.0);
        assert_eq!(
            FrameKey::new(OsdMode::Lyrics, &a),
            FrameKey::new(OsdMode::Lyrics, &b)
        );

        // 整行不同 → 新帧。
        let c = line_frame("国国国国", "", 0.0);
        assert_ne!(
            FrameKey::new(OsdMode::Lyrics, &a),
            FrameKey::new(OsdMode::Lyrics, &c)
        );

        // 第二槽出现 / 消失也算新帧。
        let mut d = a.clone();
        d.second = Some(crate::OsdLine {
            current: "下一行".to_string(),
            pending: String::new(),
            partial: 0.0,
        });
        assert_ne!(
            FrameKey::new(OsdMode::Lyrics, &a),
            FrameKey::new(OsdMode::Lyrics, &d)
        );
    }

    #[test]
    fn frame_key_changes_with_mode() {
        let frame = OsdFrame::placeholder("x");
        assert_ne!(
            FrameKey::new(OsdMode::Loading, &frame),
            FrameKey::new(OsdMode::LyricsLoading, &frame)
        );
    }

    #[test]
    fn hint_alpha_breaths_only_when_visible_loading_centered() {
        let elapsed = Duration::from_millis(200);
        let alpha = hint_alpha_for(true, true, true, false, elapsed);
        assert!((0.55..=1.0).contains(&alpha), "{alpha}");
        assert!(alpha < 1.0, "加载占位应处于呼吸中: {alpha}");

        assert_eq!(hint_alpha_for(false, true, true, false, elapsed), 1.0);
        assert_eq!(hint_alpha_for(true, false, true, false, elapsed), 1.0);
        assert_eq!(hint_alpha_for(true, true, false, false, elapsed), 1.0);
        assert_eq!(hint_alpha_for(true, true, true, true, elapsed), 1.0);
    }

    #[test]
    fn breathing_alpha_stays_within_range() {
        for ms in (0..1600).step_by(50) {
            let alpha = breathing_alpha(Duration::from_millis(ms));
            assert!((0.55..=1.0).contains(&alpha), "{ms}ms: {alpha}");
        }
    }

    #[test]
    fn needs_animation_matches_transition_or_loading_hint() {
        assert!(needs_animation_for(true, true, false, false));
        assert!(needs_animation_for(true, false, true, true));
        assert!(!needs_animation_for(false, true, true, true));
        assert!(!needs_animation_for(true, false, false, true));
        assert!(!needs_animation_for(true, false, true, false));
    }

    /// 基准：歌词条带编码（当前逐像素 `ArgbLayout::write`）。
    ///
    /// `cargo test -p reyalpcisum-desktop-lyrics --release -- \
    ///   --ignored --nocapture --test-threads=1 bench_`
    #[test]
    #[ignore = "performance benchmark"]
    fn bench_encode_lyrics_band() {
        let layout = ArgbLayout::new([0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000]);
        let len = WIDTH as usize * render::CARD_HEIGHT as usize * 4;
        let src: Vec<u8> = (0..len).map(|index| (index % 251) as u8).collect();
        let mut dst = vec![0u8; len];
        let mut checksum = 0u64;
        for _ in 0..50 {
            layout.encode_into(&src, &mut dst);
        }
        const ROUNDS: u32 = 2_000;
        let start = Instant::now();
        for _ in 0..ROUNDS {
            layout.encode_into(&src, &mut dst);
            checksum = checksum.wrapping_add(dst[0] as u64 + dst[len / 2] as u64);
        }
        println!(
            "encode lyrics band {}x{}: {:?}/frame (checksum {checksum})",
            WIDTH,
            render::CARD_HEIGHT,
            start.elapsed() / ROUNDS
        );
        assert_ne!(checksum, 0);

        // 交错双行的稳态只上传活跃半区（含 4px 重叠）。
        let half_len = WIDTH as usize * (render::CARD_HEIGHT as usize / 2 + 4) * 4;
        let half_src = &src[..half_len];
        let mut half_dst = vec![0u8; half_len];
        let start = Instant::now();
        for _ in 0..ROUNDS {
            layout.encode_into(half_src, &mut half_dst);
        }
        println!(
            "encode active half {}x{}: {:?}/frame",
            WIDTH,
            render::CARD_HEIGHT / 2 + 4,
            start.elapsed() / ROUNDS
        );
    }

    /// 基准：整块画布的 `Vec` 分配 + 拷贝（当前每帧 `base.clone()` 的成本）。
    #[test]
    #[ignore = "performance benchmark"]
    fn bench_canvas_clone() {
        let base = vec![7u8; WIDTH as usize * HEIGHT as usize * 4];
        const ROUNDS: u32 = 2_000;
        let start = Instant::now();
        let mut checksum = 0u64;
        for _ in 0..ROUNDS {
            let copy = std::hint::black_box(base.clone());
            checksum = checksum.wrapping_add(copy[base.len() / 2] as u64);
        }
        println!(
            "canvas clone {}x{}: {:?}/frame",
            WIDTH,
            HEIGHT,
            start.elapsed() / ROUNDS
        );
        assert_eq!(checksum, 7 * ROUNDS as u64);
    }

    #[test]
    fn encode_into_matches_the_visual_byte_order() {
        // 典型 X11 ARGB32 visual：RGBA 源被编码为小端 BGRA 字节序。
        let layout = ArgbLayout::new([0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000]);
        assert!(layout.perm.is_some(), "8bit 通道应命中快路径");
        let src = [10u8, 20, 30, 40, 200, 150, 100, 50];
        let mut dst = [0u8; 8];
        layout.encode_into(&src, &mut dst);
        assert_eq!(dst, [30, 20, 10, 40, 100, 150, 200, 50]);
    }

    #[test]
    fn encode_into_falls_back_for_packed_visuals() {
        // RGB565 + 无 alpha：不能走字节重排快路径。
        let layout = ArgbLayout::new([0x0000_F800, 0x0000_07E0, 0x0000_001F, 0]);
        assert!(layout.perm.is_none());
        assert_eq!(layout.pixel_order(), None);
        let src = [255u8, 0, 0, 255];
        let mut dst = [0u8; 4];
        layout.encode_into(&src, &mut dst);
        assert_eq!(u32::from_ne_bytes(dst), 0x0000_F800);
    }

    #[test]
    fn pixel_order_is_derived_from_the_actual_permutation() {
        let typical = ArgbLayout::new([0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000]);
        assert_eq!(
            typical.pixel_order(),
            match typical.perm {
                Some([2, 1, 0, 3]) => Some(render::PixelOrder::Bgra),
                Some([0, 1, 2, 3]) => Some(render::PixelOrder::Rgba),
                _ => None,
            }
        );
        if cfg!(target_endian = "little") {
            assert_eq!(typical.pixel_order(), Some(render::PixelOrder::Bgra));
            let identity = ArgbLayout::new([0x0000_00FF, 0x0000_FF00, 0x00FF_0000, 0xFF00_0000]);
            assert_eq!(identity.pixel_order(), Some(render::PixelOrder::Rgba));
        }

        let packed = ArgbLayout::new([0x0000_F800, 0x0000_07E0, 0x0000_001F, 0]);
        assert_eq!(packed.pixel_order(), None);
    }

    #[test]
    fn direct_bgra_bytes_match_encode_into() {
        let masks = if cfg!(target_endian = "little") {
            [0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000]
        } else {
            [0x0000_FF00, 0x00FF_0000, 0xFF00_0000, 0x0000_00FF]
        };
        let layout = ArgbLayout::new(masks);
        assert_eq!(layout.pixel_order(), Some(render::PixelOrder::Bgra));
        let rgba: Vec<u8> = (0..4096).map(|index| (index % 251) as u8).collect();
        let mut encoded = vec![0u8; rgba.len()];
        layout.encode_into(&rgba, &mut encoded);
        let mut direct = Vec::with_capacity(rgba.len());
        let (pixels, _) = rgba.as_chunks::<4>();
        for pixel in pixels {
            direct.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
        assert_eq!(direct, encoded);
    }

    #[test]
    fn pack_rows_matches_subrect_and_handles_bounds() {
        let width = 5u16;
        let height = 4u16;
        let src: Vec<u8> = (0..width as usize * height as usize * 4)
            .map(|index| (index % 251) as u8)
            .collect();
        let mut dst = vec![0xEE; 128];

        pack_rows(&src, width, 1, 1, 3, 2, &mut dst);
        assert_eq!(dst.len(), 3 * 2 * 4);
        let row_bytes = width as usize * 4;
        let mut expected = Vec::new();
        for row in 1..3 {
            let start = row * row_bytes + 4;
            expected.extend_from_slice(&src[start..start + 3 * 4]);
        }
        assert_eq!(dst, expected);

        pack_rows(&src, width, 0, 0, width, height, &mut dst);
        assert_eq!(dst, src, "整宽整高应逐字节拷贝");

        pack_rows(&src, width, 4, 3, 1, 1, &mut dst);
        assert_eq!(dst.len(), 4);
        assert_eq!(dst, src[src.len() - 4..], "右下 1×1 像素");

        pack_rows(&src, width, 0, 0, 0, 4, &mut dst);
        assert!(dst.is_empty(), "零宽输出必须为空");

        pack_rows(&src, width, -1, 0, 2, 2, &mut dst);
        assert_eq!(dst, vec![0; 2 * 2 * 4], "负 x 不得越界访问");

        pack_rows(&src, width, 10, 10, 2, 2, &mut dst);
        assert_eq!(dst, vec![0; 2 * 2 * 4], "越界区域保持透明");
    }

    #[test]
    fn horizontal_upload_only_narrows_direct_partial_frames() {
        assert_eq!(
            horizontal_upload(true, true, 940, Some((100, 220))),
            Some((100, 120))
        );
        assert_eq!(horizontal_upload(false, true, 940, Some((100, 220))), None);
        assert_eq!(horizontal_upload(true, false, 940, Some((100, 220))), None);
        assert_eq!(horizontal_upload(true, true, 940, None), None);
        assert_eq!(
            horizontal_upload(true, true, 940, Some((0, 940))),
            None,
            "整宽不需要装箱"
        );
        assert_eq!(horizontal_upload(true, true, 940, Some((-1, 200))), None);
        assert_eq!(horizontal_upload(true, true, 940, Some((900, 941))), None);
    }

    #[test]
    fn partial_upload_prefers_active_ink_band() {
        assert_eq!(
            choose_upload_vertical_band(true, Some((10, 40)), Some((0, 74))),
            Some((10, 40))
        );
        assert_eq!(
            choose_upload_vertical_band(true, None, Some((0, 74))),
            Some((0, 74)),
            "partial 条带缺失时回退 legacy band"
        );
        assert_eq!(
            choose_upload_vertical_band(false, Some((10, 40)), Some((0, 74))),
            Some((0, 74)),
            "非 partial 场景不得使用 active_ink_band"
        );
        assert_eq!(
            choose_upload_vertical_band(false, Some((10, 40)), None),
            None
        );
    }

    /// 基准：完整歌词帧管线（指纹去重 → 渲染 → 半区编码），不含 X 上传。
    ///
    /// 覆盖 `draw_lyrics` 稳态路径的真实组合，用来看端到端 CPU 降幅：
    /// ```text
    /// cargo test -p reyalpcisum-desktop-lyrics --release -- \
    ///   --ignored --nocapture --test-threads=1 bench_lyrics_frame
    /// ```
    #[test]
    #[ignore = "performance benchmark"]
    fn bench_lyrics_frame_pipeline() {
        struct Guard {
            mode: u8,
            style: u8,
            font: u8,
            opacity: u8,
            passthrough: bool,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                config::set_display_mode(self.mode);
                config::set_two_line_style(self.style);
                config::set_font_size(self.font);
                config::set_opacity(self.opacity);
                config::set_passthrough(self.passthrough);
            }
        }

        let _lock = config::display_mode_test_lock();
        let _guard = Guard {
            mode: config::display_mode(),
            style: config::two_line_style(),
            font: config::font_size() as u8,
            opacity: config::opacity(),
            passthrough: config::passthrough(),
        };
        config::set_passthrough(false);
        let layout = ArgbLayout::new([0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000]);
        let chars: Vec<char> = "夜色渐浓灯火映出谁的侧脸".chars().collect();
        let frames_per_char = 60u32;
        let total = frames_per_char * chars.len() as u32;

        for (font, opacity) in [(48u8, 0u8), (28, 85)] {
            config::set_display_mode(0);
            config::set_two_line_style(config::TWO_LINE_STYLE_ALTERNATE);
            config::set_font_size(font);
            config::set_opacity(opacity);

            let mut renderer = render::Renderer::new(WIDTH, HEIGHT);
            let mut frame = OsdFrame {
                first: crate::OsdLine::default(),
                second: Some(crate::OsdLine {
                    current: String::new(),
                    pending: "下一行歌词内容".to_string(),
                    partial: 0.0,
                }),
                active_slot: OsdSlot::First,
                playing: true,
                centered_hint: false,
                scroll_two_line: None,
            };
            let mut last: Option<render::PaintKey> = None;
            let mut encoded = Vec::new();
            let mut uploaded = 0u32;
            let mut uploaded_bytes = 0u64;
            let mut render_total = Duration::ZERO;
            let mut render_max = Duration::ZERO;
            let mut encode_total = Duration::ZERO;
            let mut encode_max = Duration::ZERO;
            let mut partial_frames = 0u32;
            let mut height_total = 0u32;
            let mut legacy_height_total = 0u32;
            let start = Instant::now();
            for index in 0..total {
                let progress = index as f32 / frames_per_char as f32;
                let filled = progress.floor().min(chars.len() as f32) as usize;
                let partial = if filled < chars.len() {
                    progress - filled as f32
                } else {
                    0.0
                };
                frame.first.current = chars[..filled].iter().collect();
                frame.first.pending = chars[filled..].iter().collect();
                frame.first.partial = partial;

                let key = renderer.paint_key(&frame, false);
                if last.as_ref() == Some(&key) {
                    continue;
                }
                let (partial_band, half) = match last.as_ref() {
                    Some(previous) if key.only_active_line_changed(previous) => {
                        (key.active_ink_band(), key.active_half())
                    }
                    _ => (None, None),
                };
                let use_partial = partial_band.is_some();
                let legacy_height = half.map_or(render::CARD_HEIGHT, |(_, height)| height);
                let vertical = choose_upload_vertical_band(use_partial, partial_band, half);
                let (top, height) = match vertical {
                    Some((top, height)) => (CARD_Y + top, height),
                    None => (CARD_Y, render::CARD_HEIGHT),
                };
                let render_start = Instant::now();
                let pixels = if let Some(band) = partial_band {
                    partial_frames += 1;
                    renderer.render_with_partial(&frame, false, Some(band))
                } else {
                    renderer.render(&frame, false)
                };
                let render_elapsed = render_start.elapsed();
                render_total += render_elapsed;
                render_max = render_max.max(render_elapsed);

                let row_bytes = WIDTH as usize * 4;
                let start_offset = top as usize * row_bytes;
                let end = start_offset + height as usize * row_bytes;
                let card = &pixels[start_offset..end];
                let encode_start = Instant::now();
                encoded.resize(card.len(), 0);
                layout.encode_into(card, &mut encoded);
                let encode_elapsed = encode_start.elapsed();
                encode_total += encode_elapsed;
                encode_max = encode_max.max(encode_elapsed);

                uploaded += 1;
                uploaded_bytes += card.len() as u64;
                height_total += height as u32;
                legacy_height_total += legacy_height as u32;
                last = Some(key);
            }
            let wall = start.elapsed();
            println!(
                "pipeline font={font} opacity={opacity}: wall={:?}/total_frame, uploaded={uploaded}/{total}, partial={partial_frames}, render_avg={:?} render_max={:?}, encode_avg={:?} encode_max={:?}, upload_avg={}B/frame, upload_total={}B, height_avg={:.1}, legacy_height_avg={:.1}",
                wall / total,
                render_total / uploaded.max(1),
                render_max,
                encode_total / uploaded.max(1),
                encode_max,
                uploaded_bytes / uploaded.max(1) as u64,
                uploaded_bytes,
                height_total as f64 / uploaded.max(1) as f64,
                legacy_height_total as f64 / uploaded.max(1) as f64,
            );
            // 稳态（不再推进）必须全部命中原键，避免逐字修复带来空转重绘。
            let stable = renderer.paint_key(&frame, false);
            let key_start = Instant::now();
            let mut stable_hits = 0;
            for _ in 0..60 {
                if renderer.paint_key(&frame, false) == stable {
                    stable_hits += 1;
                }
            }
            println!(
                "paint_key font={font} stable: {stable_hits}/60 identical, key_avg={:?}",
                key_start.elapsed() / 60
            );
        }

        // cross-fade：首次 `from` 缓存 miss，之后每帧只渲染 `to` + 线性混合。
        {
            config::set_display_mode(0);
            config::set_two_line_style(config::TWO_LINE_STYLE_ALTERNATE);
            config::set_font_size(48);
            config::set_opacity(0);
            let mut renderer = render::Renderer::new(WIDTH, HEIGHT);
            let from = OsdFrame {
                first: crate::OsdLine {
                    current: "旧行歌词内容".to_string(),
                    pending: String::new(),
                    partial: 0.0,
                },
                second: Some(crate::OsdLine {
                    current: "第二行旧歌词".to_string(),
                    pending: String::new(),
                    partial: 0.0,
                }),
                active_slot: OsdSlot::Second,
                playing: true,
                centered_hint: false,
                scroll_two_line: None,
            };
            let to = OsdFrame {
                first: crate::OsdLine {
                    current: "新行歌词内容".to_string(),
                    pending: String::new(),
                    partial: 0.0,
                },
                second: Some(crate::OsdLine {
                    current: "第二行新歌词".to_string(),
                    pending: String::new(),
                    partial: 0.0,
                }),
                active_slot: OsdSlot::First,
                playing: true,
                centered_hint: false,
                scroll_two_line: None,
            };
            let cold_start = Instant::now();
            let from_card_height = renderer.card_height();
            renderer.render_crossfade(&from, &to, false, 0.0, from_card_height);
            let cold = cold_start.elapsed();
            const ROUNDS: u32 = 120;
            let mut total_time = Duration::ZERO;
            let mut max = Duration::ZERO;
            for index in 0..ROUNDS {
                let t = index as f32 / ROUNDS as f32;
                let start = Instant::now();
                renderer.render_crossfade(&from, &to, false, t, from_card_height);
                let elapsed = start.elapsed();
                total_time += elapsed;
                max = max.max(elapsed);
            }
            println!(
                "crossfade font=48: cold_from={:?}/frame, steady={:?}/frame max={max:?}, composite_upload={}B/frame",
                cold,
                total_time / ROUNDS,
                WIDTH as usize * render::CARD_HEIGHT as usize * 4,
            );
        }

        // 拖动上传条带：单行 48px，逐字推进时按活跃行墨迹收窄编码 / 上传。
        {
            config::set_display_mode(1);
            config::set_font_size(48);
            config::set_opacity(0);
            let mut renderer = render::Renderer::new(WIDTH, HEIGHT);
            let mut frame = OsdFrame {
                first: crate::OsdLine {
                    current: String::new(),
                    pending: chars.iter().collect(),
                    partial: 0.0,
                },
                second: None,
                active_slot: OsdSlot::First,
                playing: true,
                centered_hint: false,
                scroll_two_line: None,
            };
            let mut last: Option<render::PaintKey> = None;
            let mut encoded = Vec::new();
            let mut uploaded = 0u32;
            let mut uploaded_bytes = 0u64;
            let mut max_band = 0i32;
            let mut band_uploads = 0u32;
            let mut render_total = Duration::ZERO;
            let mut encode_total = Duration::ZERO;
            let mut partial_frames = 0u32;
            for index in 0..total {
                let progress = index as f32 / frames_per_char as f32;
                let filled = progress.floor().min(chars.len() as f32) as usize;
                let partial = if filled < chars.len() {
                    progress - filled as f32
                } else {
                    0.0
                };
                frame.first.current = chars[..filled].iter().collect();
                frame.first.pending = chars[filled..].iter().collect();
                frame.first.partial = partial;

                let key = renderer.paint_key(&frame, false);
                if last.as_ref() == Some(&key) {
                    continue;
                }
                let band = last
                    .as_ref()
                    .and_then(|previous| key.drag_upload_band(previous));
                if let Some((_, height)) = band {
                    max_band = max_band.max(height);
                    band_uploads += 1;
                }
                let (top, height) = match band {
                    Some((top, height)) => (CARD_Y + top, height),
                    None => (CARD_Y, render::CARD_HEIGHT),
                };
                let render_start = Instant::now();
                let pixels = if band.is_some() {
                    match key.active_ink_band() {
                        Some(clear_band) => {
                            partial_frames += 1;
                            renderer.render_with_partial(&frame, false, Some(clear_band))
                        }
                        None => renderer.render(&frame, false),
                    }
                } else {
                    renderer.render(&frame, false)
                };
                render_total += render_start.elapsed();

                let row_bytes = WIDTH as usize * 4;
                let start_offset = top as usize * row_bytes;
                let end = start_offset + height as usize * row_bytes;
                let card = &pixels[start_offset..end];
                let encode_start = Instant::now();
                encoded.resize(card.len(), 0);
                layout.encode_into(card, &mut encoded);
                encode_total += encode_start.elapsed();

                uploaded += 1;
                uploaded_bytes += card.len() as u64;
                last = Some(key);
            }
            println!(
                "drag band font=48: uploaded={uploaded}/{total}, partial={partial_frames}, band_frames={band_uploads}, band_max={max_band}px (card={}px), upload_avg={}B/frame, full_card={}B, render_avg={:?}/uploaded, encode_avg={:?}/uploaded",
                render::CARD_HEIGHT,
                uploaded_bytes / uploaded.max(1) as u64,
                WIDTH as usize * render::CARD_HEIGHT as usize * 4,
                render_total / uploaded.max(1),
                encode_total / uploaded.max(1),
            );
        }
    }

    /// 基准：RGBA 画布 + encode_into vs Bgra 画布直接上传。
    #[test]
    #[ignore = "performance benchmark"]
    fn bench_direct_bgra_upload() {
        struct Guard {
            mode: u8,
            style: u8,
            font: u8,
            opacity: u8,
            passthrough: bool,
        }
        impl Drop for Guard {
            fn drop(&mut self) {
                config::set_display_mode(self.mode);
                config::set_two_line_style(self.style);
                config::set_font_size(self.font);
                config::set_opacity(self.opacity);
                config::set_passthrough(self.passthrough);
            }
        }

        let _lock = config::display_mode_test_lock();
        let _guard = Guard {
            mode: config::display_mode(),
            style: config::two_line_style(),
            font: config::font_size() as u8,
            opacity: config::opacity(),
            passthrough: config::passthrough(),
        };
        config::set_two_line_style(config::TWO_LINE_STYLE_ALTERNATE);
        config::set_font_size(48);
        config::set_opacity(0);
        config::set_passthrough(false);

        let layout = ArgbLayout::new([0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000]);
        assert_eq!(layout.pixel_order(), Some(render::PixelOrder::Bgra));
        let chars: Vec<char> = "夜色渐浓".chars().collect();
        let frames_per_char = 60u32;
        let total = frames_per_char * chars.len() as u32;

        for mode in [0u8, 1] {
            config::set_display_mode(mode);
            for direct in [false, true] {
                let mut renderer = if direct {
                    render::Renderer::with_pixel_order(WIDTH, HEIGHT, render::PixelOrder::Bgra)
                } else {
                    render::Renderer::new(WIDTH, HEIGHT)
                };
                let mut frame = OsdFrame {
                    first: crate::OsdLine::default(),
                    second: (mode == 0).then(|| crate::OsdLine {
                        current: String::new(),
                        pending: "下一行歌词内容".to_string(),
                        partial: 0.0,
                    }),
                    active_slot: OsdSlot::First,
                    playing: true,
                    centered_hint: false,
                    scroll_two_line: None,
                };
                let mut last: Option<render::PaintKey> = None;
                let mut encoded = Vec::new();
                let mut uploaded = 0u32;
                let mut partial_frames = 0u32;
                let mut uploaded_bytes = 0u64;
                let mut full_width_bytes = 0u64;
                let mut height_total = 0u32;
                let mut legacy_height_total = 0u32;
                let mut render_total = Duration::ZERO;
                let mut encode_total = Duration::ZERO;
                let mut pack_total = Duration::ZERO;

                for index in 0..total {
                    let progress = index as f32 / frames_per_char as f32;
                    let filled = progress.floor().min(chars.len() as f32) as usize;
                    let partial = if filled < chars.len() {
                        progress - filled as f32
                    } else {
                        0.0
                    };
                    frame.first.current = chars[..filled].iter().collect();
                    frame.first.pending = chars[filled..].iter().collect();
                    frame.first.partial = partial;

                    let key = renderer.paint_key(&frame, false);
                    if last.as_ref() == Some(&key) {
                        continue;
                    }
                    let changed = last
                        .as_ref()
                        .is_some_and(|previous| key.only_active_line_changed(previous));
                    let clear_band = changed.then(|| key.active_ink_band()).flatten();
                    let upload_half = changed.then(|| key.active_half()).flatten();
                    let use_partial = clear_band.is_some();
                    let legacy_height =
                        upload_half.map_or(render::CARD_HEIGHT, |(_, height)| height);
                    let vertical =
                        choose_upload_vertical_band(use_partial, clear_band, upload_half);
                    let (top, height) = match vertical {
                        Some((top, height)) => (CARD_Y + top, height),
                        None => (CARD_Y, render::CARD_HEIGHT),
                    };
                    let active_x = use_partial.then(|| key.active_upload_x()).flatten();
                    let (upload_x, upload_width) =
                        horizontal_upload(direct, use_partial, WIDTH, active_x)
                            .unwrap_or((0, WIDTH));

                    let render_start = Instant::now();
                    let pixels = if let Some(band) = clear_band {
                        partial_frames += 1;
                        renderer.render_with_partial(&frame, false, Some(band))
                    } else {
                        renderer.render(&frame, false)
                    };
                    render_total += render_start.elapsed();

                    let row_bytes = WIDTH as usize * 4;
                    let start_offset = top as usize * row_bytes;
                    let end = start_offset + height as usize * row_bytes;
                    let card = &pixels[start_offset..end];
                    let uploaded_len;
                    if direct {
                        let pack_start = Instant::now();
                        if upload_width != WIDTH {
                            pack_rows(
                                pixels,
                                WIDTH,
                                upload_x,
                                top,
                                upload_width,
                                height as u16,
                                &mut encoded,
                            );
                            uploaded_len = encoded.len();
                            std::hint::black_box(&encoded);
                        } else {
                            uploaded_len = card.len();
                            std::hint::black_box(card);
                        }
                        pack_total += pack_start.elapsed();
                    } else {
                        let encode_start = Instant::now();
                        encoded.resize(card.len(), 0);
                        layout.encode_into(card, &mut encoded);
                        encode_total += encode_start.elapsed();
                        uploaded_len = encoded.len();
                        std::hint::black_box(&encoded);
                    }
                    uploaded += 1;
                    uploaded_bytes += uploaded_len as u64;
                    full_width_bytes += WIDTH as u64 * legacy_height as u64 * 4;
                    height_total += height as u32;
                    legacy_height_total += legacy_height as u32;
                    last = Some(key);
                }

                let label = if direct { "bgra direct" } else { "rgba encode" };
                println!(
                    "mode={mode} {label}: uploaded={uploaded}/{total}, partial={partial_frames}, render_avg={:?}, encode_avg={:?}, pack_avg={:?}, total_avg={:?}, upload_avg={}B, legacy_full_width_avg={}B, height_avg={:.1}, legacy_height_avg={:.1}",
                    render_total / uploaded.max(1),
                    encode_total / uploaded.max(1),
                    pack_total / uploaded.max(1),
                    (render_total + encode_total + pack_total) / uploaded.max(1),
                    uploaded_bytes / uploaded.max(1) as u64,
                    full_width_bytes / uploaded.max(1) as u64,
                    height_total as f64 / uploaded.max(1) as f64,
                    legacy_height_total as f64 / uploaded.max(1) as f64,
                );
            }
        }
    }

    #[test]
    fn drag_frame_deadline_covers_playback_only() {
        let budget = ANIMATION_INTERVAL;

        // 拖动中播放：按帧节拍推进逐字进度。
        assert_eq!(
            drag_frame_deadline(true, true, false, false, false, budget),
            Some(budget)
        );
        // 暂停且无动画：不唤醒，避免无事件空转。
        assert_eq!(
            drag_frame_deadline(true, false, false, false, false, budget),
            None
        );
        // 换行滚动即使暂停也要走完。
        assert_eq!(
            drag_frame_deadline(true, false, true, false, false, budget),
            Some(budget)
        );
        // 加载呼吸需要持续按帧推进。
        assert_eq!(
            drag_frame_deadline(true, false, false, true, false, budget),
            Some(budget)
        );
        // 已有待出帧：立即唤醒。
        assert_eq!(
            drag_frame_deadline(true, false, false, false, true, budget),
            Some(Duration::ZERO)
        );
        // 不可见时不唤醒。
        assert_eq!(
            drag_frame_deadline(false, true, true, true, true, budget),
            None
        );
        // 全部为假时返回 None。
        assert_eq!(
            drag_frame_deadline(true, false, false, false, false, budget),
            None
        );
    }
}
