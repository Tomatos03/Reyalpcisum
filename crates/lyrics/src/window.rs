//! X11/XWayland 窗口与事件循环。
//!
//! - 两个 ARGB32 override-redirect 窗口：歌词卡片 + 自适应居中悬浮工具栏
//! - EWMH dock / utility / above / sticky / skip-taskbar / skip-pager
//! - 工具栏 Z-Order 高于歌词窗口；几何由按钮数量与歌词窗口尺寸推导
//! - Enter/LeaveNotify + 200ms 宽限计时器，跨两窗口移动不闪烁
//! - 60Hz 动画：Y 位移与 opacity 共用弹性曲线，XConfigureWindow 移动胶囊
//! - XShape：文字区域穿透；鼠标穿透时输入区置空，锁定态禁止拖动

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use anyhow::{anyhow, Context as _, Result};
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
    OsdMode, TimelineLine, ANIMATION_INTERVAL,
};
use render::{
    drag_handle_region, peek_region, ui_region, PixelRect, Renderer, ToolbarButton, HEIGHT,
    MIN_WIDTH, WIDTH,
};
use toolbar::{Reveal, ToolbarRenderer};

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
    ready: SyncSender<Result<(), String>>,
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
    let (toolbar_x, target_y) = toolbar::geometry(x, y, width);
    let hidden_y = toolbar::hidden_y(y);
    let layout = ArgbLayout::new(visual.masks);

    // 歌词窗口接收按键 / 拖拽 / Enter-Leave；工具栏窗口只接收按键与 Enter-Leave，
    // 按钮 hover 由主循环统一轮询，避免 XShape 抠洞导致的抖动。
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
    // 鼠标穿透时歌词窗口 input region 为空，收不到 Enter/Leave。改为在 root
    // 上监听指针移动来驱动同一套 hover 状态，保证「移入显示、移出隐藏」照常。
    conn.change_window_attributes(
        root,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::POINTER_MOTION),
    )?;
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
        root,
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
        target_y,
        hidden_y,
        locked: config::locked(),
        visible: true,
        hover_target: false,
        leave_deadline: None,
        reveal: Reveal::new(),
        pressed_button: None,
        buttons_active: false,
        toolbar_input_active: false,
        drag: None,
        cursors: Cursors {
            arrow,
            pointer,
            grabbing,
        },
        current_cursor: None,
        hovered_button: None,
        renderer: Renderer::new(width, HEIGHT),
        lyrics_encoded: Vec::with_capacity(width as usize * HEIGHT as usize * 4),
        toolbar_renderer: ToolbarRenderer::new(),
        toolbar_encoded: Vec::with_capacity(
            toolbar::width() as usize * toolbar::window_height() as usize * 4,
        ),
        toolbar_key: None,
        frame: initial,
        timeline: Vec::new(),
        clock: None,
        mode: OsdMode::Idle,
        pending_commands: Vec::new(),
        needs_draw: true,
        toolbar_dirty: true,
        input_region_dirty: true,
        last_tick: Instant::now(),
        stop,
    };
    state.draw()?;
    state.apply_input_regions()?;
    let _ = ready.try_send(Ok(()));

    while !state.stop.load(Ordering::Acquire) {
        let now = Instant::now();
        let delta = now - state.last_tick;
        state.last_tick = now;

        // X 事件优先：拖动与按钮不受命令通道阻塞延迟。
        while let Some(event) = state.conn.poll_for_event()? {
            state.handle_event(event)?;
            if state.stop.load(Ordering::Acquire) {
                break;
            }
        }
        if state.stop.load(Ordering::Acquire) {
            break;
        }

        while let Ok(command) = commands.try_recv() {
            state.handle_command(command)?;
        }
        if state.stop.load(Ordering::Acquire) {
            break;
        }

        // 动画帧：进度变化 => 用 XConfigureWindow 移动胶囊并重绘透明度。
        // 拖动期间冻结 reveal，避免 Enter/Leave 让工具栏一边跟随一边弹跳。
        if state.drag.is_none() && state.reveal.tick(delta) {
            state.move_toolbar()?;
            state.toolbar_dirty = true;
        }

        // hover 完全由窗口边界的 EnterNotify / LeaveNotify 驱动：歌词卡片是一块
        // 连续输入区（不再用 XShape 抠掉文字），等价于前端容器的 :hover。
        // 跨两层窗口的间隙由 200ms 宽限期覆盖，无需 query_pointer 轮询。

        // 宽限期结束才真正收起；期间光标掠过窗口间隙不会闪烁。
        if let Some(deadline) = state.leave_deadline {
            if Instant::now() >= deadline {
                state.leave_deadline = None;
                state.hover_target = false;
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
        if state.drag.is_none() && state.visible {
            let projected = state.projected_frame();
            if projected != state.frame {
                state.frame = projected;
                state.needs_draw = true;
                state.toolbar_dirty = true;
            }
        }
        if state.needs_draw && state.visible {
            state.draw()?;
        } else if state.toolbar_dirty && state.visible {
            state.draw_toolbar()?;
        }
        if state.input_region_dirty {
            state.apply_input_regions()?;
            state.input_region_dirty = false;
        }
        state.conn.flush()?;
        // 固定 60Hz 节拍；事件密集时也不会空转打满 CPU。
        thread::sleep(ANIMATION_INTERVAL);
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
    /// 拖动期间冻结的动画进度，保证工具栏相对歌词窗口不漂移。
    reveal_value: f32,
}

#[derive(PartialEq)]
struct ToolbarKey {
    opacity: u32,
    hovered: Option<ToolbarButton>,
    pressed: Option<ToolbarButton>,
    playing: bool,
    liked: bool,
    locked: bool,
    passthrough: bool,
}

struct WindowState {
    conn: RustConnection,
    root: u32,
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
    target_y: i32,
    hidden_y: i32,
    locked: bool,
    visible: bool,
    hover_target: bool,
    leave_deadline: Option<Instant>,
    reveal: Reveal,
    pressed_button: Option<ToolbarButton>,
    buttons_active: bool,
    toolbar_input_active: bool,
    drag: Option<DragState>,
    cursors: Cursors,
    current_cursor: Option<Cursor>,
    hovered_button: Option<ToolbarButton>,
    renderer: Renderer,
    lyrics_encoded: Vec<u8>,
    toolbar_renderer: ToolbarRenderer,
    toolbar_encoded: Vec<u8>,
    toolbar_key: Option<ToolbarKey>,
    frame: OsdFrame,
    timeline: Vec<TimelineLine>,
    clock: Option<ClockAnchor>,
    mode: OsdMode,
    pending_commands: Vec<OsdCommand>,
    needs_draw: bool,
    toolbar_dirty: bool,
    input_region_dirty: bool,
    last_tick: Instant,
    stop: Arc<AtomicBool>,
}

impl WindowState {
    fn handle_command(&mut self, command: OsdCommand) -> Result<()> {
        // 拖动期间只移动窗口；状态变化排队，松手后统一应用并重绘。
        if self.drag.is_some()
            && !matches!(
                command,
                OsdCommand::Quit | OsdCommand::SetVisible(_) | OsdCommand::SetLocked(_)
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
                self.needs_draw = true;
                self.toolbar_dirty = true;
            }
            OsdCommand::SetTimeline(lines) => {
                self.timeline = lines;
                self.needs_draw = true;
            }
            OsdCommand::SetClock(anchor) => {
                self.clock = Some(anchor);
                self.needs_draw = true;
            }
            OsdCommand::SetMode(mode) => {
                self.mode = mode;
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
        let placeholder = |text: &str| OsdFrame {
            first: crate::OsdLine {
                current: text.to_string(),
                pending: String::new(),
            },
            second: None,
            playing: false,
        };
        match self.mode {
            OsdMode::Loading => placeholder("正在加载歌曲"),
            OsdMode::Idle => placeholder("等待播放歌曲"),
            OsdMode::Lyrics if self.timeline.is_empty() => placeholder("等待播放歌曲"),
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
                if projection.first.current.is_empty() && projection.first.pending.is_empty() {
                    return placeholder("等待播放歌曲");
                }
                OsdFrame {
                    first: projection.first,
                    second: projection.second,
                    playing: self.clock.map(|clock| clock.playing).unwrap_or(false),
                }
            }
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
            self.hover_target = false;
            self.leave_deadline = None;
            self.hovered_button = None;
            self.pressed_button = None;
            self.reveal.set_target(0.0);
        }
        Ok(())
    }

    /// 胶囊坐标始终由歌词窗口当前位置推导；拖动时同步调用。
    fn sync_toolbar_geometry(&mut self) {
        let (toolbar_x, target_y) = toolbar::geometry(self.x, self.y, self.width);
        self.toolbar_x = toolbar_x;
        self.target_y = target_y;
        self.hidden_y = toolbar::hidden_y(self.y);
    }

    /// 每一帧的 Y：`Y_hidden + (Y_target - Y_hidden) × 弹性进度`。
    fn move_toolbar(&mut self) -> Result<()> {
        let progress = self
            .drag
            .as_ref()
            .map(|drag| drag.reveal_value)
            .unwrap_or_else(|| self.reveal.value());
        let new_y =
            self.hidden_y + ((self.target_y - self.hidden_y) as f32 * progress).round() as i32;
        if new_y == self.toolbar_y {
            return Ok(());
        }
        self.toolbar_y = new_y;
        // 只改坐标：每帧 ABOVE 会迫使合成器反复重排层级，是动画卡顿的主因。
        self.conn.configure_window(
            self.toolbar.id,
            &ConfigureWindowAux::new()
                .x(self.toolbar_x)
                .y(self.toolbar_y),
        )?;
        Ok(())
    }

    fn apply_input_regions(&self) -> Result<()> {
        // 歌词卡片：鼠标穿透时 ShapeInput 置空，全部事件落到桌面。
        if config::passthrough() {
            self.conn.shape_rectangles(
                SO::SET,
                SK::INPUT,
                ClipOrdering::UNSORTED,
                self.lyrics.id,
                0,
                0,
                &[],
            )?;
        } else {
            let ui = ui_region(self.width);
            let full = [Rectangle {
                x: ui.x,
                y: ui.y,
                width: ui.width,
                height: ui.height,
            }];
            self.conn.shape_rectangles(
                SO::SET,
                SK::INPUT,
                ClipOrdering::UNSORTED,
                self.lyrics.id,
                0,
                0,
                &full,
            )?;

            // 关键：不再从输入区扣除文字矩形。XShape 抠洞会把连续窗口切成
            // 多块，导致 Enter/LeaveNotify 在文字边缘反复触发（hover 抖动）。
            // 整块卡片保持单一矩形输入区，Enter/Leave 只在窗口边界发生，
            // 这正是前端容器 :hover 的语义。
        }

        if !config::passthrough() {
            let mut extras = vec![Rectangle::from(peek_region(self.width))];
            if !self.locked {
                extras.push(Rectangle::from(drag_handle_region(self.width)));
            }
            self.conn.shape_rectangles(
                SO::UNION,
                SK::INPUT,
                ClipOrdering::UNSORTED,
                self.lyrics.id,
                0,
                0,
                &extras,
            )?;
        }

        // 工具栏：只有胶囊本体接收输入；收起时同样置空，不遮挡桌面点击。
        // 保留胶囊可点击是为了在穿透模式下仍能通过「鼠标穿透」按钮恢复。
        let capsule = [Rectangle::from(toolbar::capsule_rect())];
        self.conn.shape_rectangles(
            SO::SET,
            SK::INPUT,
            ClipOrdering::UNSORTED,
            self.toolbar.id,
            0,
            0,
            if self.toolbar_input_active {
                &capsule
            } else {
                &[]
            },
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

    fn draw_lyrics(&mut self) -> Result<()> {
        let output = self.renderer.render(&self.frame, self.hover_target);
        self.lyrics_encoded.resize(output.pixels.len(), 0);
        for (pixel, dst) in output
            .pixels
            .chunks_exact(4)
            .zip(self.lyrics_encoded.chunks_exact_mut(4))
        {
            self.layout.write(pixel, dst);
        }
        self.conn.put_image(
            ImageFormat::Z_PIXMAP,
            self.lyrics.id,
            self.lyrics.gc,
            self.width,
            HEIGHT,
            0,
            0,
            0,
            self.visual.depth,
            &self.lyrics_encoded,
        )?;
        Ok(())
    }

    fn draw_toolbar(&mut self) -> Result<()> {
        let opacity = self.reveal.value().clamp(0.0, 1.0);
        let path = self.render_path;
        let key = ToolbarKey {
            // XRender 路径下 opacity 由遮罩控制，内容本身与透明度无关。
            opacity: if path.is_some() { 0 } else { opacity.to_bits() },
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
            let pixels =
                self.toolbar_renderer
                    .render(&self.frame, self.hovered_button, self.pressed_button);
            self.toolbar_encoded.resize(pixels.len(), 0);
            let fade = if path.is_some() { 1.0 } else { opacity };
            for (pixel, dst) in pixels
                .chunks_exact(4)
                .zip(self.toolbar_encoded.chunks_exact_mut(4))
            {
                if fade >= 1.0 {
                    self.layout.write(pixel, dst);
                } else {
                    let mut rgba = [0u8; 4];
                    rgba.copy_from_slice(pixel);
                    rgba[3] = ((rgba[3] as f32) * fade) as u8;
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
                // 按钮优先于唤醒热点，避免中心热区吞掉按钮点击。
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
            }
            Event::ButtonPress(button) if button.detail == 1 && button.event == self.lyrics.id => {
                if !self.buttons_active
                    && self.in_region(button.event_x, button.event_y, peek_region(self.width))
                {
                    self.hover_target = true;
                    self.leave_deadline = None;
                    self.reveal.set_target(1.0);
                    self.input_region_dirty = true;
                    return Ok(());
                }
                if self.locked || config::passthrough() {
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
                self.drag = Some(DragState {
                    root_x: button.root_x as i32,
                    root_y: button.root_y as i32,
                    window_x: self.x,
                    window_y: self.y,
                    reveal_value: self.reveal.value(),
                });
            }
            Event::ButtonRelease(button) if button.detail == 1 => {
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
                    self.hover_target = true;
                    self.leave_deadline = None;
                    self.reveal.set_target(1.0);
                }
                let pending = std::mem::take(&mut self.pending_commands);
                for command in pending {
                    self.apply_command(command)?;
                }
            }
            Event::MotionNotify(motion) if self.drag.is_some() => {
                let drag = self.drag.as_ref().unwrap();
                self.x = drag.window_x + motion.root_x as i32 - drag.root_x;
                self.y = drag.window_y + motion.root_y as i32 - drag.root_y;
                self.conn.configure_window(
                    self.lyrics.id,
                    &ConfigureWindowAux::new().x(self.x).y(self.y),
                )?;
                self.sync_toolbar_geometry();
                self.move_toolbar()?;
            }
            Event::MotionNotify(motion) if motion.event == self.toolbar.id => {
                // 事件驱动按钮 hover：无需 query_pointer 往返，动画不被阻塞。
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
            Event::MotionNotify(motion)
                if config::passthrough() && self.drag.is_none() && motion.event == self.root =>
            {
                // 穿透时 input region 为空，歌词窗口收不到 Enter/Leave。
                // 用 root 上的指针位置判断光标是否在歌词 UI（卡片或 peek）内，
                // 驱动同一套 hover 状态与宽限计时器。
                let local_x = motion.root_x as i32 - self.x;
                let local_y = motion.root_y as i32 - self.y;
                let ui = ui_region(self.width);
                let in_ui = local_x >= ui.x as i32
                    && local_x < ui.x as i32 + ui.width as i32
                    && local_y >= ui.y as i32
                    && local_y < ui.y as i32 + ui.height as i32;
                let peek = peek_region(self.width);
                let in_peek = local_x >= peek.x as i32
                    && local_x < peek.x as i32 + peek.width as i32
                    && local_y >= peek.y as i32
                    && local_y < peek.y as i32 + peek.height as i32;
                if in_ui || in_peek {
                    self.leave_deadline = None;
                    self.hover_target = true;
                } else if self.hover_target && self.leave_deadline.is_none() {
                    self.leave_deadline = Some(Instant::now() + toolbar::LEAVE_GRACE);
                }
            }
            // EnterNotify / LeaveNotify：跨窗口移动时取消或启动宽限计时器。
            // 拖动期间（pointer grab）忽略，避免工具栏在跟随窗口时反复弹跳。
            Event::EnterNotify(_) if self.drag.is_none() => {
                self.leave_deadline = None;
                self.hover_target = true;
            }
            Event::LeaveNotify(_) if self.drag.is_none() => {
                if self.hover_target && self.leave_deadline.is_none() {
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

/// 预计算各通道位移 / 位数，避免每个像素再做循环与位宽计算。
struct ArgbLayout {
    masks: [u32; 4],
    shifts: [u32; 4],
    multipliers: [u32; 4],
}

impl ArgbLayout {
    fn new(masks: [u32; 4]) -> Self {
        let mut layout = Self {
            masks,
            shifts: [0; 4],
            multipliers: [1; 4],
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
        layout
    }

    #[inline]
    fn write(&self, rgba: &[u8], dst: &mut [u8]) {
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
        intern(conn, "_NET_WM_WINDOW_TYPE_UTILITY")?
    } else {
        intern(conn, "_NET_WM_WINDOW_TYPE_DOCK")?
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
