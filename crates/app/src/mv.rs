//! 应用内 MV 播放层。
//!
//! 覆盖层是跟随主窗口生命周期的独立 `Entity`。GStreamer 解码运行在
//! `--mv-helper` 子进程里，这里只负责控制协议、共享内存帧拷贝与 `RenderImage`
//! 转换。高频帧只保留 current + retiring 两张，且由独立的 `MvFrameView` 持有：
//! 帧更新只重建一层 `img`，不会把标题、控制条与相关视频列表一起标脏。

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::assets::IconName;
use gpui::base::StyledExt as _;
use gpui::component::tooltip::Tooltip;
use gpui::component::Icon;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    canvas, div, img, point, px, relative, AnyElement, AppContext as _, AsyncApp, BoxShadow,
    Context, DispatchPhase, Entity, EventEmitter, FontWeight, Hitbox, HitboxBehavior,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseExitEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement as _, Render, RenderImage, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Subscription, Task, WeakEntity,
    Window,
};
use reyalpcisum_core::player::controller::PlayerControllerCommand;
use reyalpcisum_core::player::model::PlaybackState;
use reyalpcisum_core::player::video::MV_AUTO_MAX_HEIGHT;
use reyalpcisum_core::service::catalog::{
    ArtistMv, MvDetail, MvDetailRequest, MvStream, MvUrlRequest, SimiMvRequest,
};
use reyalpcisum_core::service::music::MusicService;
use rust_i18n::t;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use super::component::{mv_card, MvCardTone, MvCardWidth};
use super::format::{format_count, format_date};
use super::image_cache::BoundedImageCache;
use super::metrics as m;
use super::mv_client::{frame_byte_len, MvClient, MvEventReceiver};
use super::player::volume_icon;
use super::runtime;
use super::smooth_scroll::SmoothScroll;
use super::state::format_duration;
use super::volume::{VolumeDragSource, VolumeState};
use crate::playback::PlaybackCommand;
use crate::process::protocol::ui_mv::{MvHelperCommand, MvHelperEvent, MAX_FRAME_BYTES};

const PAGE_PADDING_X: f32 = 48.0;
const VIDEO_MAX_WIDTH: f32 = 980.0;
/// 超宽窗口下放宽视频与相关推荐的内容宽度，避免两侧大面积留白。
const VIDEO_MAX_WIDTH_LARGE: f32 = 1200.0;
const VIDEO_LARGE_VIEWPORT: f32 = 1600.0;
const MORE_COMPACT_VIEWPORT_MAX: f32 = 900.0;
const VIDEO_MIN_WIDTH: f32 = 240.0;
/// 视频高度最多占视口高度的比例，给下方标题与「更多视频」留出空间。
const VIDEO_VIEWPORT_HEIGHT_RATIO: f32 = 0.72;

const TOP_BAR_HEIGHT: f32 = 64.0;
const TOP_BAR_PADDING_X: f32 = 24.0;
const TOP_BAR_GAP: f32 = 14.0;
const BACK_BUTTON_SIZE: f32 = 36.0;
const BACK_ICON_SIZE: f32 = 18.0;
const TOP_TITLE_SIZE: f32 = 17.0;

const CONTENT_TOP_GAP: f32 = 20.0;
const CONTENT_BOTTOM_GAP: f32 = 48.0;
const CONTENT_SECTION_GAP: f32 = 24.0;

const META_INNER_GAP: f32 = 6.0;
const TITLE_SIZE: f32 = 24.0;
const ARTIST_SIZE: f32 = 14.0;
const META_SIZE: f32 = 12.0;
const DESCRIPTION_SIZE: f32 = 13.0;
const DESCRIPTION_MAX_LINES: usize = 2;

const MORE_TITLE_SIZE: f32 = 18.0;
const MORE_GAP: f32 = 19.0;
const MORE_MIN_CARD: f32 = 160.0;
/// 相关视频条目很少时卡片放大的上限，避免一两张 16:9 卡片铺满整行。
const MORE_MAX_CARD: f32 = m::COVER_MAX_CARD_WIDTH;
const MORE_MAX_ITEMS: usize = 10;
const MORE_COLUMNS_MIN: usize = 2;
const MORE_COLUMNS_MAX: usize = 5;

const CONTROL_BAR_HEIGHT: f32 = 48.0;
const CONTROL_BAR_PADDING_X: f32 = 16.0;
const CONTROL_BAR_GAP: f32 = 12.0;
const TRACK_HIT_HEIGHT: f32 = 20.0;
const TRACK_HEIGHT: f32 = 4.0;
const TIME_TEXT_SIZE: f32 = 11.0;
const TIME_MIN_WIDTH: f32 = 38.0;
const PLAY_BUTTON_SIZE: f32 = 32.0;
const PLAY_ICON_SIZE: f32 = 18.0;
const CENTER_PLAY_SIZE: f32 = 64.0;
const CENTER_PLAY_ICON_SIZE: f32 = 26.0;
const VOLUME_ICON_SIZE: f32 = 18.0;
const VOLUME_SLIDER_WIDTH: f32 = 72.0;
/// 视频太窄时隐藏音量滑条，保留图标、进度与全屏按钮。
const VOLUME_SLIDER_MIN_VIDEO_WIDTH: f32 = 560.0;
const CONTROL_ICON_SIZE: f32 = 16.0;
const CONTROL_ICON_BUTTON_SIZE: f32 = 30.0;
const QUALITY_MENU_WIDTH: f32 = 128.0;
const QUALITY_MENU_GAP: f32 = 6.0;
const QUALITY_ITEM_HEIGHT: f32 = 30.0;
const QUALITY_TEXT_SIZE: f32 = 11.0;
const RETRY_HEIGHT: f32 = 34.0;
const RETRY_PADDING_X: f32 = 16.0;

/// 关闭请求由覆盖层发出，窗口级 `AppShell` 负责真正隐藏覆盖层。
pub(super) enum MvPlayerEvent {
    CloseRequested,
    OpenDescription,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum MvPhase {
    #[default]
    Closed,
    Loading,
    Ready,
    Failed(String),
}

/// 「更多视频」区块的加载状态，与主视频播放状态互不影响。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum MvRelatedPhase {
    #[default]
    Idle,
    Loading,
    Ready,
    Failed,
}

/// 覆盖层内部命令。所有 GStreamer 调用都集中在同一个前台任务里。
enum MvCommand {
    Open {
        id: u64,
        generation: u64,
        device: Option<String>,
        quality: Option<u32>,
    },
    Close,
    Loaded {
        generation: u64,
        result: Result<(MvDetail, MvStream), String>,
    },
    TogglePlayback {
        generation: u64,
    },
    Seek {
        position: Duration,
        generation: u64,
    },
    SetQuality {
        resolution: Option<u32>,
        generation: u64,
    },
    QualityLoaded {
        mv_generation: u64,
        request: u64,
        position: Duration,
        autoplay: bool,
        result: Result<MvStream, String>,
    },
    ReloadRelated {
        id: u64,
        generation: u64,
    },
    RelatedLoaded {
        generation: u64,
        result: Result<Vec<ArtistMv>, String>,
    },
}

/// 与 `MvFrameView` 的 current + retiring 两帧生命周期一致。
const FRAME_BUFFER_POOL_CAP: usize = 2;

/// 最多保留两帧字节缓冲；超出上限或单帧上限时直接丢弃，不阻塞、不增长。
pub(super) struct FrameBufferPool {
    buffers: Vec<Vec<u8>>,
    max_buffers: usize,
    max_frame_bytes: usize,
}

impl FrameBufferPool {
    fn new() -> Self {
        Self {
            buffers: Vec::new(),
            max_buffers: FRAME_BUFFER_POOL_CAP,
            max_frame_bytes: MAX_FRAME_BYTES,
        }
    }

    /// 取出容量足够的最小缓冲；都不足时复用最大的一块，池为空则返回空 `Vec`。
    fn acquire(&mut self, capacity: usize) -> Vec<u8> {
        let index = self
            .buffers
            .iter()
            .enumerate()
            .filter(|(_, buffer)| buffer.capacity() >= capacity)
            .min_by_key(|(_, buffer)| buffer.capacity())
            .map(|(index, _)| index)
            .or_else(|| {
                self.buffers
                    .iter()
                    .enumerate()
                    .max_by_key(|(_, buffer)| buffer.capacity())
                    .map(|(index, _)| index)
            });
        match index {
            Some(index) => self.buffers.swap_remove(index),
            None => Vec::new(),
        }
    }

    /// 归还缓冲；超过池上限或单帧上限时丢弃。
    fn recycle(&mut self, mut buffer: Vec<u8>) {
        if buffer.capacity() == 0
            || buffer.capacity() > self.max_frame_bytes
            || self.buffers.len() >= self.max_buffers
        {
            return;
        }
        buffer.clear();
        self.buffers.push(buffer);
    }

    /// 释放池内所有缓冲（关闭 MV 时归还常驻内存）。
    fn clear(&mut self) {
        self.buffers.clear();
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.buffers.len()
    }
}

/// 释放帧纹理；只有确认 GPUI 不再持有该 `RenderImage` 时，才回收其字节缓冲。
fn release_image(
    frame_buffers: &Rc<RefCell<FrameBufferPool>>,
    image: Arc<RenderImage>,
    window: Option<&mut Window>,
    cx: &mut gpui::App,
) {
    let probe = Arc::clone(&image);
    cx.drop_image(image, window);
    if let Ok(image) = Arc::try_unwrap(probe) {
        if let Some(bytes) = image.into_bgra() {
            frame_buffers.borrow_mut().recycle(bytes);
        }
    }
}

/// MV 帧层：唯一会在每个视频帧被 notify 的视图。
///
/// 父页面（标题、控制条、元信息与相关视频）因此保持缓存，30/60fps 的帧
/// 更新只需重建这一层 `img`，而不是整棵 MV 页面。
pub(super) struct MvFrameView {
    frame: Option<Arc<RenderImage>>,
    retiring_frame: Option<Arc<RenderImage>>,
    frame_buffers: Rc<RefCell<FrameBufferPool>>,
}

impl MvFrameView {
    fn new(frame_buffers: Rc<RefCell<FrameBufferPool>>) -> Self {
        Self {
            frame: None,
            retiring_frame: None,
            frame_buffers,
        }
    }

    fn drop_frame(
        &self,
        image: Arc<RenderImage>,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        release_image(&self.frame_buffers, image, window, &mut **cx);
    }

    /// 释放帧纹理。关闭覆盖层时窗口仍然存在，必须把窗口传进来；否则
    /// `App::drop_image(.., None)` 会跳过当前窗口，atlas tile 不会回收。
    fn clear(&mut self, mut window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(image) = self.retiring_frame.take() {
            self.drop_frame(image, window.as_deref_mut(), cx);
        }
        if let Some(image) = self.frame.take() {
            self.drop_frame(image, window.as_deref_mut(), cx);
        }
        self.frame_buffers.borrow_mut().clear();
        cx.notify();
    }

    fn recycle_retiring(&mut self, cx: &mut Context<Self>) {
        if let Some(image) = self.retiring_frame.take() {
            self.drop_frame(image, None, cx);
        }
    }

    fn discard_frame(&self, image: Arc<RenderImage>, cx: &mut Context<Self>) {
        self.drop_frame(image, None, cx);
    }

    fn set_frame(&mut self, image: Arc<RenderImage>, cx: &mut Context<Self>) {
        self.recycle_retiring(cx);
        self.retiring_frame = self.frame.take();
        self.frame = Some(image);
        cx.notify();
    }
}

impl Render for MvFrameView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::perf::note_render(super::perf::RenderKind::MvFrame);
        // 上一帧仍可能被缓存的场景引用；等这一帧重绘后再释放纹理。
        if let Some(image) = self.retiring_frame.take() {
            self.drop_frame(image, Some(window), cx);
        }

        match self.frame.clone() {
            Some(frame) => div()
                .size_full()
                // Contain 的留白处不能透出下面的详情封面。
                .bg(m::color(0x000000))
                .child(img(frame).size_full().object_fit(ObjectFit::Contain))
                .into_any_element(),
            // 没有帧时保持透明，让父级继续显示详情封面 / 占位。
            None => div().size_full().into_any_element(),
        }
    }
}

pub(super) struct MvPlayerView {
    images: Entity<BoundedImageCache>,
    smooth_scroll: Entity<SmoothScroll>,
    volume: Entity<VolumeState>,
    music_commands: UnboundedSender<PlaybackCommand>,
    output_device: Option<String>,
    commands: UnboundedSender<MvCommand>,
    request_generation: u64,
    phase: MvPhase,
    mv_id: Option<u64>,
    detail: Option<MvDetail>,
    /// 高频帧单独成 Entity：`set_frame` 不再 notify 整个 MV 页面。
    frame_view: Entity<MvFrameView>,
    position: Duration,
    duration: Duration,
    state: PlaybackState,
    error: Option<String>,
    scrubbing: bool,
    scrub_position: Duration,
    video_fullscreen: bool,
    quality: Option<u32>,
    quality_menu_open: bool,
    quality_generation: u64,
    scroll: ScrollHandle,
    related: Vec<ArtistMv>,
    related_phase: MvRelatedPhase,
    _volume_subscription: Subscription,
    _task: Task<()>,
}

impl EventEmitter<MvPlayerEvent> for MvPlayerView {}

impl MvPlayerView {
    pub(super) fn new(
        cx: &mut Context<Self>,
        service: MusicService,
        images: Entity<BoundedImageCache>,
        volume: Entity<VolumeState>,
        smooth_scroll: Entity<SmoothScroll>,
        music_commands: UnboundedSender<PlaybackCommand>,
        output_device: Option<String>,
    ) -> Self {
        let (commands, command_rx) = mpsc::unbounded_channel();
        let command_tx = commands.clone();
        let frame_buffers = Rc::new(RefCell::new(FrameBufferPool::new()));
        let frame_view = cx.new(|_| MvFrameView::new(Rc::clone(&frame_buffers)));
        // 音量变化（滑条拖动、播放条回传、键盘调节）都需要刷新 MV 页滑条。
        let volume_subscription = cx.observe(&volume, |_, _, cx| cx.notify());
        let mut view = Self {
            images,
            smooth_scroll,
            volume: volume.clone(),
            music_commands,
            output_device,
            commands,
            request_generation: 0,
            phase: MvPhase::Closed,
            mv_id: None,
            detail: None,
            frame_view,
            position: Duration::ZERO,
            duration: Duration::ZERO,
            state: PlaybackState::Idle,
            error: None,
            scrubbing: false,
            scrub_position: Duration::ZERO,
            video_fullscreen: false,
            quality: None,
            quality_menu_open: false,
            quality_generation: 0,
            scroll: ScrollHandle::new(),
            related: Vec::new(),
            related_phase: MvRelatedPhase::Idle,
            _volume_subscription: volume_subscription,
            _task: Task::ready(()),
        };
        view._task = cx.spawn(async move |this, cx| {
            // 子进程 IO、tokio 定时器与超时都需要 runtime 上下文；GPUI 前台
            // 的 future 默认不在 tokio 上下文里 poll。
            runtime::scope(run(
                this,
                cx,
                service,
                volume,
                command_rx,
                command_tx,
                frame_buffers,
            ))
            .await;
        });
        view
    }

    pub(super) fn open(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        // 双保险：即使调用方漏发 Stop，也不让音乐继续发声。
        let _ = self
            .music_commands
            .send(PlaybackCommand::Player(PlayerControllerCommand::Stop));
        let first_open = matches!(self.phase, MvPhase::Closed);
        if first_open {
            self.quality = None;
        }
        self.quality_menu_open = false;
        self.request_generation = self.request_generation.wrapping_add(1);
        let generation = self.request_generation;
        self.mv_id = Some(id);
        self.phase = MvPhase::Loading;
        self.detail = None;
        self.error = None;
        self.position = Duration::ZERO;
        self.duration = Duration::ZERO;
        self.state = PlaybackState::Loading;
        self.scrubbing = false;
        self.scrub_position = Duration::ZERO;
        self.video_fullscreen = false;
        self.related.clear();
        self.related_phase = MvRelatedPhase::Loading;
        // 上一次滚动的弹簧动画可能还在运行，先把目标拉回顶部。
        let _ = self
            .smooth_scroll
            .update(cx, |smooth, _| smooth.cancel_animation("mv-page"));
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        self.clear_frames(Some(window), cx);
        let _ = self.commands.send(MvCommand::Open {
            id,
            generation,
            device: self.output_device.clone(),
            quality: self.quality,
        });
        cx.notify();
    }

    pub(super) fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.request_generation = self.request_generation.wrapping_add(1);
        let _ = self.commands.send(MvCommand::Close);
        self.phase = MvPhase::Closed;
        self.mv_id = None;
        self.detail = None;
        self.error = None;
        self.position = Duration::ZERO;
        self.duration = Duration::ZERO;
        self.state = PlaybackState::Idle;
        self.scrubbing = false;
        self.scrub_position = Duration::ZERO;
        self.video_fullscreen = false;
        self.quality = None;
        self.quality_menu_open = false;
        self.related.clear();
        self.related_phase = MvRelatedPhase::Idle;
        let _ = self
            .smooth_scroll
            .update(cx, |smooth, _| smooth.cancel_animation("mv-page"));
        self.scroll.set_offset(point(px(0.0), px(0.0)));
        self.clear_frames(Some(window), cx);
        cx.notify();
    }

    pub(super) fn set_output_device(&mut self, device: Option<String>) {
        self.output_device = device;
    }

    pub(super) fn is_video_fullscreen(&self) -> bool {
        self.video_fullscreen
    }

    pub(super) fn toggle_video_fullscreen(&mut self, cx: &mut Context<Self>) {
        self.video_fullscreen = !self.video_fullscreen;
        cx.notify();
    }

    pub(super) fn exit_video_fullscreen(&mut self, cx: &mut Context<Self>) {
        if self.video_fullscreen {
            self.video_fullscreen = false;
            cx.notify();
        }
    }

    pub(super) fn description(&self) -> Option<(String, String)> {
        let detail = self.detail.as_ref()?;
        if detail.description.trim().is_empty() {
            return None;
        }
        let title = if detail.name.is_empty() {
            t!("common.unknown_title").to_string()
        } else {
            detail.name.clone()
        };
        Some((title, detail.description.clone()))
    }

    fn toggle_quality_menu(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.phase, MvPhase::Ready) {
            return;
        }
        self.quality_menu_open = !self.quality_menu_open;
        cx.notify();
    }

    fn select_quality(&mut self, resolution: Option<u32>, cx: &mut Context<Self>) {
        if !matches!(self.phase, MvPhase::Ready) {
            return;
        }
        self.quality_menu_open = false;
        if self.quality == resolution {
            cx.notify();
            return;
        }
        self.quality = resolution;
        self.quality_generation = self.quality_generation.wrapping_add(1);
        self.phase = MvPhase::Loading;
        self.error = None;
        let _ = self.commands.send(MvCommand::SetQuality {
            resolution,
            generation: self.quality_generation,
        });
        cx.notify();
    }

    fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.mv_id {
            self.open(id, window, cx);
        }
    }

    fn open_related(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.mv_id == Some(id) && matches!(self.phase, MvPhase::Ready) {
            return;
        }
        self.open(id, window, cx);
    }

    fn reload_related(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.mv_id else {
            return;
        };
        self.related_phase = MvRelatedPhase::Loading;
        let _ = self.commands.send(MvCommand::ReloadRelated {
            id,
            generation: self.request_generation,
        });
        cx.notify();
    }

    fn toggle_playback(&mut self) {
        let _ = self.commands.send(MvCommand::TogglePlayback {
            generation: self.request_generation,
        });
    }

    fn clear_frames(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.frame_view
            .update(cx, |frame, cx| frame.clear(window, cx));
    }

    fn set_frame(&mut self, image: Arc<RenderImage>, cx: &mut Context<Self>) {
        // 只失效帧层；父页面与其它视频帧无关。
        self.frame_view
            .update(cx, |frame, cx| frame.set_frame(image, cx));
    }

    fn recycle_retiring_frame(&mut self, cx: &mut Context<Self>) {
        self.frame_view
            .update(cx, |frame, cx| frame.recycle_retiring(cx));
    }

    fn discard_frame(&mut self, image: Arc<RenderImage>, cx: &mut Context<Self>) {
        self.frame_view
            .update(cx, |frame, cx| frame.discard_frame(image, cx));
    }

    fn scrub_target(&self, fraction: f32) -> Duration {
        Duration::from_secs_f32(self.duration.as_secs_f32() * fraction.clamp(0.0, 1.0))
    }

    fn update_scrub(&mut self, fraction: f32, cx: &mut Context<Self>) {
        if self.duration.is_zero() {
            return;
        }
        self.scrubbing = true;
        self.scrub_position = self.scrub_target(fraction);
        cx.notify();
    }

    fn commit_scrub(&mut self, cx: &mut Context<Self>) {
        if !self.scrubbing {
            return;
        }
        self.scrubbing = false;
        self.position = self.scrub_position;
        let _ = self.commands.send(MvCommand::Seek {
            position: self.scrub_position,
            generation: self.request_generation,
        });
        cx.notify();
    }

    fn play_label(&self) -> (IconName, String) {
        match self.state {
            PlaybackState::Playing => (IconName::Pause, t!("mv.pause").to_string()),
            PlaybackState::Ended => (IconName::RotateCcw, t!("mv.replay").to_string()),
            _ => (IconName::Play, t!("mv.play").to_string()),
        }
    }
}

impl Render for MvPlayerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::perf::note_render(super::perf::RenderKind::Mv);
        let self_id = cx.entity().entity_id();
        let smooth = self.smooth_scroll.clone();
        smooth.update(cx, |smooth, _| smooth.clear_areas_owned_by(self_id));
        if matches!(self.phase, MvPhase::Closed) {
            return div().into_any_element();
        }

        let scroll_handle = self.scroll.clone();
        smooth.update(cx, |smooth, _| {
            smooth.register_area("mv-page", scroll_handle, self_id, self_id);
        });

        let viewport = m::window_content_size(window);
        if self.video_fullscreen {
            let stage =
                self.render_stage(viewport.width.as_f32(), true, viewport.width.as_f32(), cx);
            return div()
                .relative()
                .size_full()
                .occlude()
                .bg(m::immersive_background())
                .overflow_hidden()
                .child(stage)
                .into_any_element();
        }
        let available_width = (viewport.width.as_f32() - PAGE_PADDING_X * 2.0).max(0.0);
        let max_video_width = if viewport.width.as_f32() >= VIDEO_LARGE_VIEWPORT {
            VIDEO_MAX_WIDTH_LARGE
        } else {
            VIDEO_MAX_WIDTH
        };
        let video_width = px(max_video_width)
            .as_f32()
            .min(available_width)
            .min(viewport.height.as_f32() * VIDEO_VIEWPORT_HEIGHT_RATIO * 16.0 / 9.0)
            .max(px(VIDEO_MIN_WIDTH).as_f32());

        let mut content = div()
            .w(px(video_width))
            .v_flex()
            .mx_auto()
            .gap(px(CONTENT_SECTION_GAP))
            .child(self.render_stage(video_width, false, video_width, cx));
        if let Some(meta) = self.render_meta(cx) {
            content = content.child(meta);
        }
        content = content.child(self.render_related(video_width, viewport.width.as_f32(), cx));

        let scroll = div()
            .id("mv-page-scroll")
            .size_full()
            .overflow_y_scroll()
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            })
            .track_scroll(&self.scroll)
            .scrollbar_width(px(0.0))
            .child(
                div()
                    .w_full()
                    .v_flex()
                    .items_center()
                    .pt(px(TOP_BAR_HEIGHT + CONTENT_TOP_GAP))
                    .px(px(PAGE_PADDING_X))
                    .pb(px(CONTENT_BOTTOM_GAP))
                    .child(content),
            );

        let top_bar = self.render_top_bar(cx);

        div()
            .relative()
            .size_full()
            .occlude()
            .bg(m::immersive_background())
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            })
            .child(div().relative().size_full().child(scroll).child(top_bar))
            .into_any_element()
    }
}

impl MvPlayerView {
    fn render_top_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let text = |value: f32| m::text_px(value);
        let line = |value: f32| m::line_px(value);
        let title = match &self.detail {
            Some(detail) if !detail.name.is_empty() => detail.name.clone(),
            Some(_) => t!("common.unknown_title").to_string(),
            None => t!("mv.title").to_string(),
        };

        let back = div()
            .id("mv-back")
            .size(px(BACK_BUTTON_SIZE))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .active(|style| style.opacity(0.82))
            .aria_label(t!("mv.back").to_string())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|_, _, _, cx| cx.emit(MvPlayerEvent::CloseRequested)))
            .child(
                Icon::new(IconName::ChevronLeft)
                    .w(px(BACK_ICON_SIZE))
                    .h(px(BACK_ICON_SIZE))
                    .text_color(m::immersive_text()),
            );

        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(TOP_BAR_HEIGHT))
            .flex()
            .items_center()
            .gap(px(TOP_BAR_GAP))
            .px(px(TOP_BAR_PADDING_X))
            .bg(m::immersive_background())
            .child(back)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .text_size(text(TOP_TITLE_SIZE))
                    .line_height(line(TOP_TITLE_SIZE))
                    .font_weight(FontWeight(650.0))
                    .text_color(m::immersive_text())
                    .child(title),
            )
            .into_any_element()
    }

    fn render_stage(
        &self,
        width: f32,
        fullscreen: bool,
        controls_width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = |value: f32| m::text_px(value);
        let line = |value: f32| m::line_px(value);

        // 帧层由子 Entity 覆盖在封面上方；这里只准备低频的封面 / 占位。
        let content: AnyElement = if let Some(detail) = &self.detail {
            if detail.cover_url.is_empty() {
                mv_placeholder(px)
            } else {
                img(crate::image_url::mv_hero(&detail.cover_url))
                    .image_cache(&self.images)
                    .id(("mv-stage-cover", detail.id))
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .with_loading(|| div().size_full().bg(m::cover_default()).into_any_element())
                    .with_fallback(move || mv_placeholder(px))
                    .into_any_element()
            }
        } else {
            mv_placeholder(px)
        };

        let overlay: Option<AnyElement> = match &self.phase {
            MvPhase::Loading => Some(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .text_size(text(META_SIZE))
                            .text_color(m::alpha(0xFFFFFFB0))
                            .child(t!("mv.loading").to_string()),
                    )
                    .into_any_element(),
            ),
            MvPhase::Failed(message) => Some(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(CONTROL_BAR_GAP))
                    .px(px(24.0))
                    .child(
                        div()
                            .max_w(px(640.0))
                            .text_center()
                            .line_clamp(3)
                            .text_size(text(META_SIZE))
                            .line_height(line(META_SIZE))
                            .text_color(m::alpha(0xFFFFFFD0))
                            .child(t!("mv.failed", message = message).to_string()),
                    )
                    .child(retry_button("mv-retry", cx))
                    .into_any_element(),
            ),
            MvPhase::Ready => (self.state != PlaybackState::Playing).then(|| {
                let (icon, label) = (IconName::Play, t!("mv.play").to_string());
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id("mv-center-play")
                            .size(px(CENTER_PLAY_SIZE))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(m::blue())
                            .cursor_pointer()
                            .active(|style| style.opacity(0.86))
                            .aria_label(label)
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_playback();
                                cx.notify();
                            }))
                            .child(
                                Icon::new(icon)
                                    .w(px(CENTER_PLAY_ICON_SIZE))
                                    .h(px(CENTER_PLAY_ICON_SIZE))
                                    .text_color(m::primary_foreground()),
                            ),
                    )
                    .into_any_element()
            }),
            MvPhase::Closed => None,
        };

        let mut stage = div()
            .id("mv-stage")
            .relative()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(m::color(0x000000))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                if !matches!(this.phase, MvPhase::Ready)
                    || !matches!(
                        this.state,
                        PlaybackState::Playing | PlaybackState::Paused | PlaybackState::Ended
                    )
                {
                    return;
                }
                this.toggle_playback();
                cx.notify();
            }))
            .child(content)
            // 高频帧层：只有它会在每个视频帧重绘，父页面保持缓存。
            .child(div().absolute().inset_0().child(self.frame_view.clone()));
        stage = if fullscreen {
            stage.size_full()
        } else {
            stage
                .w(px(width))
                .aspect_ratio(16.0 / 9.0)
                .rounded(m::radius_lg())
        };
        if let Some(overlay) = overlay {
            stage = stage.child(overlay);
        }
        if matches!(self.phase, MvPhase::Ready) {
            stage = stage.child(self.render_controls(controls_width, cx));
        }
        stage.into_any_element()
    }

    /// 控制条只锚定在视频底部；`render_stage` 里以绝对定位叠加。
    fn render_controls(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let text = |value: f32| m::text_px(value);
        let line = |value: f32| m::line_px(value);

        let position = if self.scrubbing {
            self.scrub_position
        } else {
            self.position
        };
        let ratio = if self.duration.is_zero() {
            0.0
        } else {
            (position.as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0)
        };
        let volume_ratio = self.volume.read(cx).ratio();
        let volume_percent = self.volume.read(cx).percent();

        let view = cx.entity().downgrade();
        let track = div()
            .relative()
            .h(px(TRACK_HIT_HEIGHT))
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(TRACK_HEIGHT))
                    .rounded_full()
                    .bg(m::alpha(0xFFFFFF33))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(relative(ratio))
                            .rounded_full()
                            .bg(m::blue()),
                    ),
            )
            .child(
                canvas(
                    move |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                    move |_, hitbox, window, _| {
                        register_mv_scrub_pointer(window, &view, &hitbox);
                    },
                )
                .absolute()
                .inset_0(),
            );

        let time_style = div()
            .flex_shrink_0()
            .min_w(px(TIME_MIN_WIDTH))
            .text_size(text(TIME_TEXT_SIZE))
            .line_height(line(TIME_TEXT_SIZE))
            .text_color(m::alpha(0xFFFFFFB0));

        let (icon, label) = self.play_label();
        let play = div()
            .id("mv-play")
            .size(px(PLAY_BUTTON_SIZE))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .active(|style| style.opacity(0.72))
            .aria_label(label)
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_playback();
                cx.notify();
            }))
            .child(
                Icon::new(icon)
                    .w(px(PLAY_ICON_SIZE))
                    .h(px(PLAY_ICON_SIZE))
                    .text_color(m::immersive_text()),
            );

        let volume_slider = {
            let volume_entity = self.volume.clone();
            div()
                .id("mv-volume")
                .relative()
                .w(px(VOLUME_SLIDER_WIDTH))
                .h(px(TRACK_HIT_HEIGHT))
                .flex_shrink_0()
                .flex()
                .items_center()
                .cursor_pointer()
                .active(|style| style.opacity(0.86))
                .tooltip(move |window, cx| {
                    Tooltip::new(t!("player.volume", volume = volume_percent).to_string())
                        .build(window, cx)
                })
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(px(TRACK_HEIGHT))
                        .rounded_full()
                        .bg(m::alpha(0xFFFFFF33))
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top_0()
                                .bottom_0()
                                .w(relative(volume_ratio))
                                .rounded_full()
                                .bg(m::immersive_text()),
                        ),
                )
                .child({
                    canvas(
                        move |bounds, window, _| {
                            window.insert_hitbox(bounds, HitboxBehavior::Normal)
                        },
                        move |_, hitbox, window, _| {
                            register_mv_volume_pointer(window, &volume_entity, &hitbox);
                        },
                    )
                    .absolute()
                    .inset_0()
                })
        };

        let quality_label = self
            .quality
            .map(|height| format!("{height}P"))
            .unwrap_or_else(|| t!("mv.quality.auto").to_string());
        let quality_heights = self
            .detail
            .as_ref()
            .map(MvDetail::resolution_heights)
            .unwrap_or_default();
        let mut quality_menu = div()
            .absolute()
            .right_0()
            .bottom(px(CONTROL_ICON_BUTTON_SIZE + QUALITY_MENU_GAP))
            .w(px(QUALITY_MENU_WIDTH))
            .v_flex()
            .gap(px(2.0))
            .p(px(6.0))
            .rounded(m::radius_md())
            .border_1()
            .border_color(m::border_black())
            .bg(m::dark_surface())
            .shadow(vec![
                BoxShadow::new(px(0.0), px(4.0), m::alpha(0x0000002E)).blur_radius(px(12.0))
            ])
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(quality_menu_item(
                0,
                t!("mv.quality.auto").to_string(),
                self.quality.is_none(),
                cx.listener(|this, _, _, cx| this.select_quality(None, cx)),
            ));
        for height in quality_heights {
            quality_menu = quality_menu.child(quality_menu_item(
                height as u64,
                format!("{height}P"),
                self.quality == Some(height),
                cx.listener(move |this, _, _, cx| this.select_quality(Some(height), cx)),
            ));
        }

        let quality = div()
            .relative()
            .flex_shrink_0()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("mv-quality")
                    .h(px(CONTROL_ICON_BUTTON_SIZE))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(m::radius_sm())
                    .cursor_pointer()
                    .active(|style| style.opacity(0.72))
                    .tooltip(move |window, cx| {
                        Tooltip::new(t!("mv.quality").to_string()).build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_quality_menu(cx)))
                    .text_size(text(QUALITY_TEXT_SIZE))
                    .line_height(line(QUALITY_TEXT_SIZE))
                    .text_color(m::immersive_text())
                    .child(quality_label),
            )
            .when(self.quality_menu_open, |el| el.child(quality_menu));

        let video_fullscreen = self.video_fullscreen;
        let fullscreen = div()
            .id("mv-fullscreen")
            .size(px(CONTROL_ICON_BUTTON_SIZE))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .active(|style| style.opacity(0.72))
            .tooltip(move |window, cx| {
                let label = if video_fullscreen {
                    t!("immersive.exit_fullscreen").to_string()
                } else {
                    t!("immersive.enter_fullscreen").to_string()
                };
                Tooltip::new(label).build(window, cx)
            })
            .on_click(cx.listener(|this, _, _, cx| this.toggle_video_fullscreen(cx)))
            .child(
                Icon::new(if video_fullscreen {
                    IconName::Minimize2
                } else {
                    IconName::Fullscreen
                })
                .w(px(CONTROL_ICON_SIZE))
                .h(px(CONTROL_ICON_SIZE))
                .text_color(m::immersive_text()),
            );

        let show_slider = width >= VOLUME_SLIDER_MIN_VIDEO_WIDTH;

        div()
            .id("mv-controls")
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(px(CONTROL_BAR_HEIGHT))
            .px(px(CONTROL_BAR_PADDING_X))
            .flex()
            .items_center()
            .gap(px(CONTROL_BAR_GAP))
            .bg(m::alpha(0x000000A6))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(play)
            .child(time_style.child(format_duration(position)))
            .child(track)
            .child(
                div()
                    .flex_shrink_0()
                    .min_w(px(TIME_MIN_WIDTH))
                    .text_size(text(TIME_TEXT_SIZE))
                    .line_height(line(TIME_TEXT_SIZE))
                    .text_color(m::alpha(0xFFFFFFB0))
                    .child(format_duration(self.duration)),
            )
            .child(
                div().flex_shrink_0().child(
                    Icon::new(volume_icon(volume_percent))
                        .w(px(VOLUME_ICON_SIZE))
                        .h(px(VOLUME_ICON_SIZE))
                        .text_color(m::immersive_text()),
                ),
            )
            .when(show_slider, |el| el.child(volume_slider))
            .child(quality)
            .child(fullscreen)
            .into_any_element()
    }

    fn render_meta(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let detail = self.detail.as_ref()?;
        let text = |value: f32| m::text_px(value);
        let line = |value: f32, factor: f32| px((value + 3.0) * factor);

        let title = if detail.name.is_empty() {
            t!("common.unknown_title").to_string()
        } else {
            detail.name.clone()
        };

        let mut block = div().w_full().v_flex().gap(px(META_INNER_GAP)).child(
            div()
                .w_full()
                .truncate()
                .text_size(text(TITLE_SIZE))
                .line_height(line(TITLE_SIZE, 1.3))
                .font_weight(FontWeight(650.0))
                .text_color(m::immersive_text())
                .child(title),
        );

        if !detail.artist_name.is_empty() {
            block = block.child(
                div()
                    .w_full()
                    .truncate()
                    .text_size(text(ARTIST_SIZE))
                    .line_height(line(ARTIST_SIZE, 1.35))
                    .text_color(m::alpha(0xFFFFFF9E))
                    .child(detail.artist_name.clone()),
            );
        }

        let mut meta_items: Vec<String> = Vec::new();
        if detail.play_count > 0 {
            meta_items.push(t!("mv.views", count = format_count(detail.play_count)).to_string());
        }
        if let Some(date) = mv_publish_date(&detail.publish_time) {
            meta_items.push(date);
        }
        if !meta_items.is_empty() {
            block = block.child(
                div()
                    .w_full()
                    .truncate()
                    .text_size(text(META_SIZE))
                    .line_height(line(META_SIZE, 1.35))
                    .text_color(m::alpha(0xFFFFFFB0))
                    .child(meta_items.join(" · ")),
            );
        }

        if !detail.description.is_empty() {
            block = block.child(
                div()
                    .id("mv-description")
                    .w_full()
                    .line_clamp(DESCRIPTION_MAX_LINES)
                    .text_ellipsis()
                    .max_h(px((DESCRIPTION_SIZE + 3.0)
                        * 1.5
                        * DESCRIPTION_MAX_LINES as f32))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(MvPlayerEvent::OpenDescription);
                    }))
                    .text_size(text(DESCRIPTION_SIZE))
                    .line_height(line(DESCRIPTION_SIZE, 1.5))
                    .text_color(m::alpha(0xFFFFFFB0))
                    .child(detail.description.clone()),
            );
        }

        Some(block.into_any_element())
    }

    fn render_related(
        &self,
        content_width: f32,
        viewport_width: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = |value: f32| m::text_px(value);
        let line = |value: f32, factor: f32| px((value + 3.0) * factor);

        let heading = div()
            .w_full()
            .text_size(text(MORE_TITLE_SIZE))
            .line_height(line(MORE_TITLE_SIZE, 1.3))
            .font_weight(FontWeight(650.0))
            .text_color(m::immersive_text())
            .child(t!("mv.more").to_string());

        let muted_text = |label: String| {
            div()
                .w_full()
                .text_size(text(META_SIZE))
                .line_height(line(META_SIZE, 1.35))
                .text_color(m::alpha(0xFFFFFF9E))
                .child(label)
                .into_any_element()
        };

        let body: AnyElement = match &self.related_phase {
            MvRelatedPhase::Idle | MvRelatedPhase::Loading => {
                muted_text(t!("mv.more_loading").to_string())
            }
            MvRelatedPhase::Failed => div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(CONTROL_BAR_GAP))
                .child(
                    div()
                        .text_size(text(META_SIZE))
                        .line_height(line(META_SIZE, 1.35))
                        .text_color(m::alpha(0xFFFFFF9E))
                        .child(t!("mv.more_failed").to_string()),
                )
                .child(retry_button("mv-related-retry", cx))
                .into_any_element(),
            MvRelatedPhase::Ready => {
                let current = self.mv_id;
                let items: Vec<&ArtistMv> = self
                    .related
                    .iter()
                    .filter(|mv| Some(mv.id) != current)
                    .take(MORE_MAX_ITEMS)
                    .collect();
                if items.is_empty() {
                    muted_text(t!("mv.more_empty").to_string())
                } else {
                    // 窄窗口与主内容页保持一致：≤900 降到 4 列，≤800 降到 2 列。
                    let max_columns = if viewport_width <= m::BREAKPOINT_SMALL {
                        2
                    } else if viewport_width <= MORE_COMPACT_VIEWPORT_MAX {
                        4
                    } else {
                        MORE_COLUMNS_MAX
                    };
                    let columns = related_columns(content_width, MORE_GAP, MORE_MIN_CARD)
                        .min(max_columns)
                        .max(MORE_COLUMNS_MIN)
                        // 条目少于列数时收窄列数，让现有卡片均分整行。
                        .min(items.len().max(1));
                    let card_width = related_card_width(content_width, MORE_GAP, columns);
                    // 按列数切行：满行不会被浮点误差挤散，最后一行自然左对齐。
                    div()
                        .w_full()
                        .v_flex()
                        .gap(px(MORE_GAP))
                        .children(items.chunks(columns).map(|chunk| {
                            div().w_full().flex().gap(px(MORE_GAP)).children(
                                chunk.iter().copied().map(|mv| {
                                    let id = mv.id;
                                    mv_card(
                                        &self.images,
                                        mv,
                                        MvCardWidth::Fixed(card_width),
                                        MvCardTone::Overlay,
                                    )
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.open_related(id, window, cx)
                                        },
                                    ))
                                }),
                            )
                        }))
                        .into_any_element()
                }
            }
        };

        div()
            .w_full()
            .v_flex()
            .gap(px(CONTROL_BAR_GAP))
            .child(heading)
            .child(body)
            .into_any_element()
    }
}

fn retry_button(id: &'static str, cx: &mut Context<MvPlayerView>) -> AnyElement {
    let text = |value: f32| m::text_px(value);
    div()
        .id(id)
        .h(px(RETRY_HEIGHT))
        .px(px(RETRY_PADDING_X))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(m::blue())
        .text_color(m::primary_foreground())
        .text_size(text(META_SIZE))
        .font_weight(FontWeight(600.0))
        .cursor_pointer()
        .active(|style| style.opacity(0.86))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, window, cx| match id {
            "mv-related-retry" => this.reload_related(cx),
            _ => this.retry(window, cx),
        }))
        .child(t!("mv.retry").to_string())
        .into_any_element()
}

fn quality_menu_item(
    id: u64,
    label: String,
    selected: bool,
    handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let text = |value: f32| m::text_px(value);
    div()
        .id(("mv-quality-option", id))
        .h(px(QUALITY_ITEM_HEIGHT))
        .w_full()
        .px(px(10.0))
        .flex()
        .items_center()
        .rounded(m::radius_sm())
        .cursor_pointer()
        .active(|style| style.opacity(0.82))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(handler)
        .text_size(text(QUALITY_TEXT_SIZE))
        .text_color(m::immersive_text())
        .when(selected, |el| el.bg(m::blue_soft()).text_color(m::blue()))
        .when(!selected, |el| {
            el.hover(|style| style.bg(m::alpha(0xFFFFFF14)))
        })
        .child(label)
        .into_any_element()
}

fn mv_placeholder(px: impl Fn(f32) -> gpui::Pixels) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(m::cover_default())
        .text_size(px(18.0))
        .text_color(m::secondary())
        .child("▷")
        .into_any_element()
}

/// 与播放条拖动一致：按下开始预览，窗口内任意位置继续跟手，松手时才 seek。
fn register_mv_scrub_pointer(
    window: &mut Window,
    view: &WeakEntity<MvPlayerView>,
    hitbox: &Hitbox,
) {
    let left = hitbox.bounds.left().as_f32();
    let width = hitbox.bounds.size.width.as_f32().max(1.0);
    let fraction_at = move |x: f32| ((x - left) / width).clamp(0.0, 1.0);

    let down_hitbox = hitbox.clone();
    let down_view = view.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble
            || event.button != MouseButton::Left
            || !down_hitbox.is_hovered(window)
        {
            return;
        }
        let fraction = fraction_at(event.position.x.as_f32());
        let _ = down_view.update(cx, |this, cx| this.update_scrub(fraction, cx));
        cx.stop_propagation();
    });

    let move_view = view.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        let scrubbing = move_view
            .read_with(cx, |this, _| this.scrubbing)
            .unwrap_or(false);
        if phase != DispatchPhase::Bubble || !scrubbing {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            let _ = move_view.update(cx, |this, cx| this.commit_scrub(cx));
            return;
        }
        let fraction = fraction_at(event.position.x.as_f32());
        let _ = move_view.update(cx, |this, cx| this.update_scrub(fraction, cx));
    });

    let up_view = view.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        let scrubbing = up_view
            .read_with(cx, |this, _| this.scrubbing)
            .unwrap_or(false);
        if phase != DispatchPhase::Bubble || event.button != MouseButton::Left || !scrubbing {
            return;
        }
        let fraction = fraction_at(event.position.x.as_f32());
        let _ = up_view.update(cx, |this, cx| {
            this.update_scrub(fraction, cx);
            this.commit_scrub(cx);
        });
    });

    let exit_view = view.clone();
    window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let _ = exit_view.update(cx, |this, cx| this.commit_scrub(cx));
    });
}

/// 横向音量滑条：按下即设定，拖动按 x 换算比例，松手提交最终值。
fn register_mv_volume_pointer(window: &mut Window, volume: &Entity<VolumeState>, hitbox: &Hitbox) {
    let left = hitbox.bounds.left().as_f32();
    let width = hitbox.bounds.size.width.as_f32().max(1.0);
    let ratio_at = move |x: f32| ((x - left) / width).clamp(0.0, 1.0);

    let down_hitbox = hitbox.clone();
    let down_volume = volume.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble
            || event.button != MouseButton::Left
            || !down_hitbox.is_hovered(window)
        {
            return;
        }
        let ratio = ratio_at(event.position.x.as_f32());
        down_volume.update(cx, |state, cx| {
            state.begin_drag(VolumeDragSource::Mv, ratio, cx)
        });
        cx.stop_propagation();
    });

    let move_volume = volume.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble || !move_volume.read(cx).dragging() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            move_volume.update(cx, |state, cx| state.end_drag(VolumeDragSource::Mv, cx));
            return;
        }
        let ratio = ratio_at(event.position.x.as_f32());
        move_volume.update(cx, |state, cx| {
            state.drag_to(VolumeDragSource::Mv, ratio, cx)
        });
    });

    let up_volume = volume.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble
            || event.button != MouseButton::Left
            || !up_volume.read(cx).dragging()
        {
            return;
        }
        let ratio = ratio_at(event.position.x.as_f32());
        up_volume.update(cx, |state, cx| {
            state.drag_to(VolumeDragSource::Mv, ratio, cx);
            state.end_drag(VolumeDragSource::Mv, cx);
        });
    });

    let exit_volume = volume.clone();
    window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        exit_volume.update(cx, |state, cx| state.cancel_drag(cx));
    });
}

async fn run(
    this: WeakEntity<MvPlayerView>,
    cx: &mut AsyncApp,
    service: MusicService,
    volume: Entity<VolumeState>,
    mut commands: UnboundedReceiver<MvCommand>,
    command_tx: UnboundedSender<MvCommand>,
    frame_buffers: Rc<RefCell<FrameBufferPool>>,
) {
    let mut client: Option<MvClient> = None;
    let mut events: Option<MvEventReceiver> = None;
    let mut generation = 0u64;
    // 每次 Load/Switch 递增；helper 回传的事件按它过滤，避免旧 MV 的帧与状态闪回。
    let mut active_request = 0u64;
    let mut current_id: Option<u64> = None;
    let mut state = PlaybackState::Idle;
    let mut last_position = Duration::ZERO;
    let mut output_device: Option<String> = None;

    loop {
        tokio::select! {
            command = commands.recv() => {
                let Some(command) = command else { break };
                match command {
                    MvCommand::Open { id, generation: next_generation, device, quality } => {
                        generation = next_generation;
                        current_id = Some(id);
                        output_device = device;
                        state = PlaybackState::Loading;
                        last_position = Duration::ZERO;
                        // 立即停掉上一个 MV 的声音；子进程保留，Loaded 后再通过 Load 重建管线。
                        active_request = active_request.wrapping_add(1);
                        if let Some(client) = client.as_mut() {
                            let _ = client.send(&MvHelperCommand::Stop).await;
                        }
                        spawn_load(cx, service.clone(), command_tx.clone(), id, generation, quality);
                        spawn_load_related(cx, service.clone(), command_tx.clone(), id, generation);
                    }
                    MvCommand::Close => {
                        generation = 0;
                        active_request = 0;
                        current_id = None;
                        release_client(&mut client, &mut events);
                        state = PlaybackState::Idle;
                        last_position = Duration::ZERO;
                    }
                    MvCommand::SetQuality { resolution, generation: request } => {
                        let Some(id) = current_id else { continue };
                        let candidates = this
                            .read_with(cx, |view, _| {
                                view.detail
                                    .as_ref()
                                    .map(|detail| mv_candidates(detail, resolution))
                                    .unwrap_or_default()
                            })
                            .unwrap_or_default();
                        if candidates.is_empty() {
                            let message = t!("mv.error_no_resolution").to_string();
                            release_client(&mut client, &mut events);
                            report_failure(&this, cx, generation, message);
                            continue;
                        }
                        spawn_quality_load(
                            cx,
                            service.clone(),
                            command_tx.clone(),
                            id,
                            generation,
                            request,
                            candidates,
                            last_position,
                            state.is_playing(),
                        );
                    }
                    MvCommand::QualityLoaded {
                        mv_generation,
                        request,
                        position,
                        autoplay,
                        result,
                    } => {
                        if mv_generation != generation {
                            continue;
                        }
                        let current = this
                            .read_with(cx, |view, _| {
                                view.request_generation == mv_generation
                                    && view.quality_generation == request
                            })
                            .unwrap_or(false);
                        if !current {
                            continue;
                        }
                        match result {
                            Ok(stream) => {
                                state = PlaybackState::Loading;
                                let sent = match client.as_mut() {
                                    Some(client) => {
                                        active_request = active_request.wrapping_add(1);
                                        client
                                            .send(&MvHelperCommand::Switch {
                                                request: active_request,
                                                url: stream.url,
                                                position_ms: to_millis(position),
                                                autoplay,
                                            })
                                            .await
                                    }
                                    None => Err(t!("mv.error_helper_unavailable").to_string()),
                                };
                                match sent {
                                    Ok(()) => {
                                        last_position = position;
                                        update_view(&this, cx, generation, |view, cx| {
                                            view.position = position;
                                            view.error = None;
                                            view.phase = MvPhase::Ready;
                                            view.state = PlaybackState::Loading;
                                            cx.notify();
                                        });
                                    }
                                    Err(message) => {
                                        release_client(&mut client, &mut events);
                                        state = PlaybackState::Failed(message.clone());
                                        update_view(&this, cx, generation, |view, cx| {
                                            view.phase = MvPhase::Failed(message.clone());
                                            view.error = Some(message.clone());
                                            view.state = PlaybackState::Failed(message);
                                            cx.notify();
                                        });
                                    }
                                }
                            }
                            Err(message) => {
                                release_client(&mut client, &mut events);
                                state = PlaybackState::Failed(message.clone());
                                update_view(&this, cx, generation, |view, cx| {
                                    view.phase = MvPhase::Failed(message.clone());
                                    view.error = Some(message.clone());
                                    view.state = PlaybackState::Failed(message);
                                    cx.notify();
                                });
                            }
                        }
                    }
                    MvCommand::ReloadRelated { id, generation: target_generation } => {
                        if target_generation != generation {
                            continue;
                        }
                        spawn_load_related(cx, service.clone(), command_tx.clone(), id, generation);
                    }
                    MvCommand::RelatedLoaded { generation: loaded_generation, result } => {
                        if loaded_generation != generation {
                            continue;
                        }
                        update_view(&this, cx, loaded_generation, |view, cx| {
                            match result {
                                Ok(items) => {
                                    view.related = items;
                                    view.related_phase = MvRelatedPhase::Ready;
                                }
                                Err(_) => {
                                    view.related.clear();
                                    view.related_phase = MvRelatedPhase::Failed;
                                }
                            }
                            cx.notify();
                        });
                    }
                    MvCommand::Loaded { generation: loaded_generation, result } => {
                        if loaded_generation != generation {
                            continue;
                        }
                        // 视图可能已经递增代际但命令尚未送达；先确认它仍是当前请求，
                        // 避免旧 MV 短暂启动播放器并出声。
                        let current = this
                            .read_with(cx, |view, _| {
                                view.request_generation == loaded_generation
                            })
                            .unwrap_or(false);
                        if !current {
                            continue;
                        }
                        match result {
                            Ok((detail, stream)) => {
                                let initial_volume = volume
                                    .read_with(cx, |state, _| state.percent());
                                if client.is_none() {
                                    // 首次打开或上次失败后重试：拉起解码子进程。
                                    // 握手很短；超时与失败都回到 Failed 状态。
                                    match MvClient::spawn().await {
                                        Ok((new_client, receiver)) => {
                                            client = Some(new_client);
                                            events = Some(receiver);
                                        }
                                        Err(error) => {
                                            let message = format!(
                                                "{}: {error}",
                                                t!("mv.error_helper_unavailable")
                                            );
                                            report_failure(&this, cx, generation, message);
                                            continue;
                                        }
                                    }
                                }
                                // 拉起子进程可能耗时；期间用户可能已关闭或切换 MV。
                                let still_current = this
                                    .read_with(cx, |view, _| {
                                        view.request_generation == loaded_generation
                                    })
                                    .unwrap_or(false);
                                if !still_current {
                                    continue;
                                }
                                active_request = active_request.wrapping_add(1);
                                let sent = match client.as_mut() {
                                    Some(client) => {
                                        client
                                            .send(&MvHelperCommand::Load {
                                                request: active_request,
                                                url: stream.url,
                                                volume: initial_volume,
                                                device: output_device.clone(),
                                            })
                                            .await
                                    }
                                    None => Err(t!("mv.error_helper_unavailable").to_string()),
                                };
                                match sent {
                                    Ok(()) => {
                                        state = PlaybackState::Loading;
                                        last_position = Duration::ZERO;
                                        let duration = Duration::from_millis(detail.duration_ms);
                                        update_view(&this, cx, generation, |view, cx| {
                                            view.phase = MvPhase::Ready;
                                            view.detail = Some(detail);
                                            view.duration = duration;
                                            view.error = None;
                                            view.state = PlaybackState::Loading;
                                            cx.notify();
                                        });
                                    }
                                    Err(message) => {
                                        release_client(&mut client, &mut events);
                                        state = PlaybackState::Failed(message.clone());
                                        update_view(&this, cx, generation, |view, cx| {
                                            view.phase = MvPhase::Failed(message.clone());
                                            view.error = Some(message.clone());
                                            view.state = PlaybackState::Failed(message);
                                            cx.notify();
                                        });
                                    }
                                }
                            }
                            Err(message) => {
                                release_client(&mut client, &mut events);
                                update_view(&this, cx, generation, |view, cx| {
                                    view.phase = MvPhase::Failed(message.clone());
                                    view.error = Some(message.clone());
                                    view.state = PlaybackState::Failed(message);
                                    cx.notify();
                                });
                            }
                        }
                    }
                    MvCommand::TogglePlayback { generation: target_generation } => {
                        if target_generation != generation {
                            continue;
                        }
                        let Some(client) = client.as_mut() else { continue };
                        let request = active_request;
                        match state {
                            PlaybackState::Playing => {
                                match client.send(&MvHelperCommand::Pause { request }).await {
                                    Ok(()) => {
                                        state = PlaybackState::Paused;
                                        update_view(&this, cx, generation, |view, cx| {
                                            view.state = PlaybackState::Paused;
                                            cx.notify();
                                        });
                                    }
                                    Err(message) => {
                                        report_failure(&this, cx, generation, message);
                                    }
                                }
                            }
                            PlaybackState::Paused | PlaybackState::Loading => {
                                match client.send(&MvHelperCommand::Play { request }).await {
                                    Ok(()) => {
                                        state = PlaybackState::Playing;
                                        update_view(&this, cx, generation, |view, cx| {
                                            view.state = PlaybackState::Playing;
                                            cx.notify();
                                        });
                                    }
                                    Err(message) => {
                                        report_failure(&this, cx, generation, message);
                                    }
                                }
                            }
                            PlaybackState::Ended => {
                                let seek = client
                                    .send(&MvHelperCommand::Seek {
                                        request,
                                        position_ms: 0,
                                    })
                                    .await;
                                let play = client.send(&MvHelperCommand::Play { request }).await;
                                if let Err(message) = seek.and(play) {
                                    report_failure(&this, cx, generation, message);
                                } else {
                                    state = PlaybackState::Playing;
                                    last_position = Duration::ZERO;
                                    update_view(&this, cx, generation, |view, cx| {
                                        view.position = Duration::ZERO;
                                        view.state = PlaybackState::Playing;
                                        cx.notify();
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                    MvCommand::Seek { position, generation: target_generation } => {
                        if target_generation != generation {
                            continue;
                        }
                        let Some(client) = client.as_mut() else { continue };
                        match client
                            .send(&MvHelperCommand::Seek {
                                request: active_request,
                                position_ms: to_millis(position),
                            })
                            .await
                        {
                            Ok(()) => {
                                last_position = position;
                                update_view(&this, cx, generation, |view, cx| {
                                    view.position = position;
                                    cx.notify();
                                });
                            }
                            Err(message) => report_failure(&this, cx, generation, message),
                        }
                    }
                }
            }
            event = next_client_event(&mut events) => {
                let Some(event) = event else {
                    events = None;
                    continue;
                };
                match event {
                    Err(message) => {
                        release_client(&mut client, &mut events);
                        report_failure(&this, cx, generation, message);
                    }
                    Ok(MvHelperEvent::Ready { .. }) => {}
                    Ok(MvHelperEvent::Bye) => {
                        release_client(&mut client, &mut events);
                        if current_id.is_some() {
                            report_failure(
                                &this,
                                cx,
                                generation,
                                t!("mv.error_helper_exited").to_string(),
                            );
                        }
                    }
                    Ok(MvHelperEvent::StateChanged { request, state: next }) => {
                        if request != active_request {
                            continue;
                        }
                        let next: PlaybackState = next.into();
                        // Load 先 set_state(Null) 会短暂发 Idle；加载期间忽略它，避免闪回。
                        if matches!(state, PlaybackState::Loading)
                            && matches!(next, PlaybackState::Idle)
                        {
                            continue;
                        }
                        if next == state {
                            continue;
                        }
                        let failed = matches!(next, PlaybackState::Failed(_));
                        state = next.clone();
                        update_view(&this, cx, generation, |view, cx| {
                            if let PlaybackState::Failed(message) = &next {
                                view.phase = MvPhase::Failed(message.clone());
                                view.error = Some(message.clone());
                            }
                            view.state = next;
                            cx.notify();
                        });
                        if failed {
                            // helper 已经释放管线；杀掉进程可以立刻归还插件与解码内存。
                            release_client(&mut client, &mut events);
                        }
                    }
                    Ok(MvHelperEvent::EndOfStream { request }) => {
                        if request != active_request {
                            continue;
                        }
                        state = PlaybackState::Ended;
                        update_view(&this, cx, generation, |view, cx| {
                            view.state = PlaybackState::Ended;
                            cx.notify();
                        });
                    }
                    Ok(MvHelperEvent::Duration { request, ms }) => {
                        if request != active_request {
                            continue;
                        }
                        let duration = Duration::from_millis(ms);
                        update_view(&this, cx, generation, |view, cx| {
                            let next = view.duration.max(duration);
                            if next != view.duration {
                                view.duration = next;
                                cx.notify();
                            }
                        });
                    }
                    Ok(MvHelperEvent::Position { request, ms }) => {
                        if request != active_request {
                            continue;
                        }
                        let position = Duration::from_millis(ms);
                        last_position = position;
                        update_view(&this, cx, generation, |view, cx| {
                            if view.position != position {
                                view.position = position;
                                cx.notify();
                            }
                        });
                    }
                    Ok(MvHelperEvent::Frame { request, slot, width, height, .. }) => {
                        let current_request = request == active_request;
                        if current_request {
                            // 先归还 retiring 帧的字节缓冲，供本帧拷贝复用，稳态只保留两帧。
                            let _ = this.update(cx, |view, cx| view.recycle_retiring_frame(cx));
                        }
                        let copied = match client.as_ref() {
                            Some(client) => {
                                let mut buffers = frame_buffers.borrow_mut();
                                let mut buffer =
                                    buffers.acquire(frame_byte_len(width, height).unwrap_or(0));
                                match client.copy_frame_into(slot, width, height, &mut buffer) {
                                    Some(len) => Some((buffer, len)),
                                    None => {
                                        buffers.recycle(buffer);
                                        None
                                    }
                                }
                            }
                            None => None,
                        };
                        // 槽位必须尽快归还，即使这一帧属于已经过期的请求。
                        if let Some(client) = client.as_mut() {
                            let _ = client.send(&MvHelperCommand::Ack { slot }).await;
                        }
                        if !current_request {
                            if let Some((buffer, _)) = copied {
                                frame_buffers.borrow_mut().recycle(buffer);
                            }
                            continue;
                        }
                        let Some((buffer, _)) = copied else { continue };
                        let Some(image) = frame_to_image(width, height, buffer) else {
                            continue;
                        };
                        let mut pending_image = Some(image);
                        let updated = this.update(cx, |view, cx| {
                            let Some(image) = pending_image.take() else {
                                return;
                            };
                            if view.request_generation == generation {
                                view.set_frame(image, cx);
                            } else {
                                view.discard_frame(image, cx);
                            }
                        });
                        if updated.is_err() {
                            // 视图已销毁时仍走 drop_image，随后回收字节缓冲。
                            if let Some(image) = pending_image.take() {
                                cx.update(|cx| {
                                    release_image(&frame_buffers, image, None, cx);
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    release_client(&mut client, &mut events);
}

fn release_client(client: &mut Option<MvClient>, events: &mut Option<MvEventReceiver>) {
    *events = None;
    if let Some(client) = client.take() {
        // shutdown 会等子进程退出；放到 tokio worker，UI 线程不阻塞。
        runtime::handle().spawn(async move {
            client.shutdown().await;
        });
    }
}

async fn next_client_event(
    receiver: &mut Option<MvEventReceiver>,
) -> Option<Result<MvHelperEvent, String>> {
    match receiver {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

fn to_millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn spawn_load(
    cx: &mut AsyncApp,
    service: MusicService,
    commands: UnboundedSender<MvCommand>,
    id: u64,
    generation: u64,
    quality: Option<u32>,
) {
    let task = cx.spawn(async move |_| {
        let result = runtime::offload(load_mv(service, id, quality))
            .await
            .unwrap_or_else(|| Err("后台请求异常终止".to_string()));
        let _ = commands.send(MvCommand::Loaded { generation, result });
    });
    task.detach();
}

fn spawn_quality_load(
    cx: &mut AsyncApp,
    service: MusicService,
    commands: UnboundedSender<MvCommand>,
    id: u64,
    mv_generation: u64,
    request: u64,
    candidates: Vec<u32>,
    position: Duration,
    autoplay: bool,
) {
    let task = cx.spawn(async move |_| {
        let result = runtime::offload(resolve_mv_stream(service, id, candidates))
            .await
            .unwrap_or_else(|| Err("后台请求异常终止".to_string()));
        let _ = commands.send(MvCommand::QualityLoaded {
            mv_generation,
            request,
            position,
            autoplay,
            result,
        });
    });
    task.detach();
}

fn spawn_load_related(
    cx: &mut AsyncApp,
    service: MusicService,
    commands: UnboundedSender<MvCommand>,
    id: u64,
    generation: u64,
) {
    let task = cx.spawn(async move |_| {
        let result =
            match runtime::offload(
                async move { service.similar_mvs(&SimiMvRequest::new(id)).await },
            )
            .await
            {
                Some(result) => result.map_err(|error| error.to_string()),
                None => Err("后台请求异常终止".to_string()),
            };
        let _ = commands.send(MvCommand::RelatedLoaded { generation, result });
    });
    task.detach();
}

fn mv_candidates(detail: &MvDetail, quality: Option<u32>) -> Vec<u32> {
    let mut candidates = Vec::new();
    if let Some(quality) = quality {
        candidates.push(quality);
    }
    if let Some(auto) = detail.preferred_resolution(MV_AUTO_MAX_HEIGHT) {
        if !candidates.contains(&auto) {
            candidates.push(auto);
        }
    }
    for fallback in [MV_AUTO_MAX_HEIGHT, 480] {
        if !candidates.contains(&fallback) {
            candidates.push(fallback);
        }
    }
    candidates
}

async fn load_mv(
    service: MusicService,
    id: u64,
    quality: Option<u32>,
) -> Result<(MvDetail, MvStream), String> {
    let detail = service
        .mv_detail(&MvDetailRequest::new(id))
        .await
        .map_err(|error| error.to_string())?;
    let stream = resolve_mv_stream(service, id, mv_candidates(&detail, quality)).await?;
    Ok((detail, stream))
}

async fn resolve_mv_stream(
    service: MusicService,
    id: u64,
    candidates: Vec<u32>,
) -> Result<MvStream, String> {
    let mut last_error = String::new();
    for resolution in candidates {
        match service
            .mv_url(&MvUrlRequest::new(id).with_resolution(resolution))
            .await
        {
            Ok(stream) if !stream.url.trim().is_empty() => return Ok(stream),
            Ok(_) => last_error = t!("mv.error_empty_url").to_string(),
            Err(error) => last_error = error.to_string(),
        }
    }

    Err(if last_error.is_empty() {
        t!("mv.error_no_resolution").to_string()
    } else {
        last_error
    })
}

fn update_view<F>(this: &WeakEntity<MvPlayerView>, cx: &mut AsyncApp, generation: u64, update: F)
where
    F: FnOnce(&mut MvPlayerView, &mut Context<MvPlayerView>),
{
    let _ = this.update(cx, |view, cx| {
        if view.request_generation != generation {
            return;
        }
        update(view, cx);
    });
}

fn report_failure(
    this: &WeakEntity<MvPlayerView>,
    cx: &mut AsyncApp,
    generation: u64,
    message: String,
) {
    update_view(this, cx, generation, |view, cx| {
        view.phase = MvPhase::Failed(message.clone());
        view.error = Some(message.clone());
        view.state = PlaybackState::Failed(message);
        cx.notify();
    });
}

fn frame_to_image(width: u32, height: u32, bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    RenderImage::from_bgra(width, height, bytes).map(Arc::new)
}

/// 发布时间展示：空串省略；毫秒时间戳按日期格式化；`YYYY-MM-DD` 前缀取前 10 位；
/// 其他原样返回。
fn mv_publish_date(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return match raw.parse::<u64>() {
            Ok(millis) => format_date(millis),
            Err(_) => Some(raw.to_string()),
        };
    }
    if let Some(prefix) = raw.get(..10) {
        let bytes = prefix.as_bytes();
        if bytes[4] == b'-'
            && bytes[7] == b'-'
            && bytes[..4].iter().all(u8::is_ascii_digit)
            && bytes[5..7].iter().all(u8::is_ascii_digit)
            && bytes[8..10].iter().all(u8::is_ascii_digit)
        {
            return Some(prefix.to_string());
        }
    }
    Some(raw.to_string())
}

/// 「更多视频」列数：以逻辑像素计算，至少 2 列、最多 5 列。
fn related_columns(content_width: f32, gap: f32, min_card: f32) -> usize {
    if content_width <= 0.0 || min_card <= 0.0 {
        return MORE_COLUMNS_MIN;
    }
    let columns = ((content_width + gap) / (min_card + gap)).floor() as usize;
    columns.clamp(MORE_COLUMNS_MIN, MORE_COLUMNS_MAX)
}

/// 相关视频卡片宽度：均分内容宽度后再留 0.01px 余量，并限制最大宽度。
///
/// 5 × 180.8 + 4 × 19 在 f32 下会得到 980.000015，比容器宽一个最小精度
/// 单位；使用 flex_wrap 时第 5 张卡会被挤到下一行，留下整行空白。
fn related_card_width(content_width: f32, gap: f32, columns: usize) -> f32 {
    let columns = columns.max(1);
    (((content_width - gap * columns.saturating_sub(1) as f32) / columns as f32) - 0.01)
        .clamp(1.0, MORE_MAX_CARD)
}

#[cfg(test)]
mod tests {
    use super::{
        mv_candidates, mv_publish_date, related_card_width, related_columns, FrameBufferPool,
        MORE_MAX_CARD,
    };
    use reyalpcisum_core::service::catalog::{MvDetail, MvResolution};

    #[test]
    fn frame_buffer_pool_reuses_recycled_buffer() {
        let mut pool = FrameBufferPool::new();
        let mut buffer = pool.acquire(1024);
        assert_eq!(buffer.capacity(), 0);
        buffer.reserve_exact(1024);
        let pointer = buffer.as_ptr();
        pool.recycle(buffer);
        assert_eq!(pool.len(), 1);

        let mut reused = pool.acquire(1024);
        assert_eq!(reused.as_ptr(), pointer);
        assert!(reused.capacity() >= 1024);
        assert!(reused.is_empty());
        assert_eq!(pool.len(), 0);

        reused.push(1);
        pool.recycle(reused);
        assert_eq!(pool.len(), 1);
    }

    #[test]
    fn frame_buffer_pool_falls_back_to_existing_or_empty_buffer() {
        let mut pool = FrameBufferPool::new();
        let empty = pool.acquire(1024);
        assert_eq!(empty.capacity(), 0);

        let mut small = Vec::with_capacity(64);
        small.extend_from_slice(&[1u8; 64]);
        pool.recycle(small);
        // 没有足够大的缓冲时复用最大的一块，由调用方扩容；不额外保留第三块。
        let reused = pool.acquire(1024);
        assert!(reused.capacity() >= 64);
        assert!(reused.is_empty());
        assert_eq!(pool.len(), 0);
    }

    #[test]
    fn frame_buffer_pool_does_not_grow_past_cap_or_oversized() {
        let mut pool = FrameBufferPool::new();
        for capacity in [64usize, 128, 256] {
            pool.recycle(Vec::with_capacity(capacity));
        }
        assert_eq!(pool.len(), 2);

        // 超过单帧上限的缓冲直接丢弃。
        let oversized = Vec::with_capacity(pool.max_frame_bytes + 1);
        pool.recycle(oversized);
        assert_eq!(pool.len(), 2);
        // 空容量缓冲不保留。
        pool.clear();
        pool.recycle(Vec::new());
        assert_eq!(pool.len(), 0);
    }

    #[test]
    fn frame_buffer_pool_prefers_smallest_sufficient_buffer() {
        let mut pool = FrameBufferPool::new();
        pool.recycle(Vec::with_capacity(64));
        pool.recycle(Vec::with_capacity(4096));

        let picked = pool.acquire(128);
        assert!(picked.capacity() >= 4096);
        assert_eq!(pool.len(), 1);

        let remaining = pool.acquire(32);
        assert!(remaining.capacity() >= 64);
        assert!(remaining.capacity() < 4096);
        assert_eq!(pool.len(), 0);
    }

    fn detail(resolutions: &[&str]) -> MvDetail {
        MvDetail {
            resolutions: resolutions
                .iter()
                .map(|resolution| MvResolution {
                    resolution: (*resolution).to_string(),
                    br: 0,
                    size: 0,
                })
                .collect(),
            ..MvDetail::default()
        }
    }

    #[test]
    fn publish_date_handles_empty_timestamp_prefix_and_raw_text() {
        assert_eq!(mv_publish_date(""), None);
        assert_eq!(mv_publish_date("   "), None);
        assert_eq!(
            mv_publish_date("1715961600000").as_deref(),
            Some("2024-05-17")
        );
        assert_eq!(mv_publish_date("2024-05-18").as_deref(), Some("2024-05-18"));
        assert_eq!(
            mv_publish_date("2024-05-18 00:00:00").as_deref(),
            Some("2024-05-18")
        );
        assert_eq!(mv_publish_date("unknown").as_deref(), Some("unknown"));
    }

    #[test]
    fn quality_candidates_prefer_fixed_then_auto_then_480() {
        let detail = detail(&["480", "1080", "720"]);
        assert_eq!(mv_candidates(&detail, None), vec![720, 480]);
        assert_eq!(mv_candidates(&detail, Some(1080)), vec![1080, 720, 480]);
        assert_eq!(mv_candidates(&detail, Some(480)), vec![480, 720]);
    }

    #[test]
    fn related_columns_respects_reference_width_and_bounds() {
        assert_eq!(related_columns(980.0, 19.0, 160.0), 5);
        assert_eq!(related_columns(100.0, 19.0, 160.0), 2);
        assert_eq!(related_columns(4000.0, 19.0, 160.0), 5);
    }

    #[test]
    fn related_card_width_keeps_a_full_row_within_the_content_width() {
        let width = 980.0;
        let gap = 19.0;
        let columns = related_columns(width, gap, 160.0);
        let card = related_card_width(width, gap, columns);
        let total = card * columns as f32 + gap * (columns - 1) as f32;
        // 满行必须不溢出（否则 flex_wrap 会把最后一张卡推到下一行），
        // 同时保持接近满宽，不能肉眼可见地缩水。
        assert!(total <= width);
        assert!(width - total < 1.0);

        // 条目很少时卡片会放大占满整行，但必须停在最大宽度。
        assert_eq!(related_card_width(width, gap, 2), MORE_MAX_CARD);
        assert_eq!(related_card_width(width, gap, 1), MORE_MAX_CARD);
    }
}
