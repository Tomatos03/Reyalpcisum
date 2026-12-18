//! 全屏歌词覆盖层：对齐参考 HTML 的 `.now-playing-overlay`。
//!
//! 返回值是绝对定位的不透明覆盖层；调用方应把它作为根视图的最后一个 child，
//! 以盖住导航栏和底部播放条。

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::{
    h_flex, transition, v_virtual_list, Easing, StyledExt as _, Transition, VirtualListScrollHandle,
};
use gpui::component::{tooltip::Tooltip, Icon};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    canvas, div, img, point, px, relative, size, AnyElement, BoxShadow, Context, DispatchPhase,
    ElementId, Entity, Font, FontWeight, Hitbox, HitboxBehavior, Hsla, InteractiveElement as _,
    IntoElement, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent,
    ObjectFit, ParentElement as _, SharedString, Size, StatefulInteractiveElement as _,
    StyleRefinement, Styled as _, StyledImage as _, StyledText, Subscription, TextRun, Window,
};
use reyalpcisum_core::library::model::{Lyric, LyricLine};
use reyalpcisum_core::player::controller::PlayerControllerCommand;
use reyalpcisum_core::player::model::LyricState;

use crate::playback::PlaybackCommand;
use tokio::sync::mpsc::UnboundedSender;

use super::host::ActiveView;
use super::metrics as m;
use super::motion::{motion, set_hovered};
use super::smooth_scroll::SmoothScroll;
use super::state::{favorite_for, ArtistRef, ProgressState, SharedState};

/// 沉浸页辅助按钮的背景/前景色过渡时长（HTML `.overlay-icon-button` 等 180ms）。
const ICON_MOTION_MS: u64 = 180;
use super::player::{cycle_loop_command, volume_icon, LoopMode, TRANSPORT_SEEK_STEP};
use super::volume::{ratio_from_y, VolumeDragSource, VolumeState};

/// 竖向音量条的高度（HTML `.volume-range-control`）。
const VOLUME_TRACK_HEIGHT: f32 = 92.0;
/// 低于该高度时沉浸页收紧留白并允许滚动。
const IMMERSIVE_SHORT_MAX_HEIGHT: f32 = 720.0;
/// 沉浸页留白从紧凑恢复到完整的高度上限；720..800 之间随高度线性变化。
const IMMERSIVE_SHORT_TRANSITION_HEIGHT: f32 = 800.0;
/// 窄档尺寸过渡到中档的窗口宽度上限；900..1020 之间随宽度线性变化。
const IMMERSIVE_NARROW_TRANSITION_WIDTH: f32 = 1020.0;
/// 沉浸页宽档布局尺寸达到完全展开的窗口宽度；1120..1240 之间随宽度线性变化。
const IMMERSIVE_WIDE_MIN_WIDTH: f32 = 1240.0;

/// 沉浸页按窗口宽度在三档之间连续插值的权重，避免跨断点突然跳变。
#[derive(Clone, Copy, Debug, PartialEq)]
struct ImmersiveWidthBlend {
    narrow: f32,
    medium: f32,
    wide: f32,
}

impl ImmersiveWidthBlend {
    fn mix(self, narrow: f32, medium: f32, wide: f32) -> f32 {
        self.narrow * narrow + self.medium * medium + self.wide * wide
    }
}

fn lerp_scalar(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

fn unit_clamp(value: f32, start: f32, end: f32) -> f32 {
    ((value - start) / (end - start)).clamp(0.0, 1.0)
}

/// <=900 完全窄档；900..1020 平滑过渡到中档；1020..1120 中档；
/// 1120..1240 平滑过渡到宽档；>=1240 完全宽档。
/// 布局方向仍以 900 为界，但尺寸不再在断点处突变。
fn immersive_width_blend(viewport_width: f32) -> ImmersiveWidthBlend {
    let narrow = 1.0
        - unit_clamp(
            viewport_width,
            m::BREAKPOINT_IMMERSIVE_NARROW,
            IMMERSIVE_NARROW_TRANSITION_WIDTH,
        );
    let wide = unit_clamp(
        viewport_width,
        m::BREAKPOINT_IMMERSIVE_MEDIUM,
        IMMERSIVE_WIDE_MIN_WIDTH,
    );
    let medium = (1.0 - narrow - wide).max(0.0);
    ImmersiveWidthBlend {
        narrow,
        medium,
        wide,
    }
}

/// <=720 完全紧凑；720..800 随高度平滑过渡；>=800 完全展开留白。
fn immersive_short_weight(viewport_height: f32) -> f32 {
    1.0 - unit_clamp(
        viewport_height,
        IMMERSIVE_SHORT_MAX_HEIGHT,
        IMMERSIVE_SHORT_TRANSITION_HEIGHT,
    )
}

/// 活跃歌词换行时的一次平滑重定位；状态归 ImmersiveLyricsView 所有。
#[derive(Clone, Copy)]
struct LyricsFollowAnim {
    from: f32,
    to: f32,
    started_at: Instant,
    duration: Duration,
}

/// 歌词行的虚拟列表几何：行高按目标字号计算，180ms 字号/字重过渡只影响绘制。
///
/// 首行包含顶部留白、末行包含底部留白，让留白成为滚动内容的一部分；
/// 中间行之间由 VirtualList 的 gap 提供 17/19 间距。
#[derive(Clone, Copy, Debug, PartialEq)]
struct LyricsRowMetrics {
    inactive_height: f32,
    active_height: f32,
    gap: f32,
    padding: f32,
    active_index: Option<usize>,
    line_count: usize,
}

impl LyricsRowMetrics {
    fn row_height(self, index: usize) -> f32 {
        if self.active_index == Some(index) {
            self.active_height
        } else {
            self.inactive_height
        }
    }

    fn item_height(self, index: usize) -> f32 {
        self.row_height(index)
            + if index == 0 { self.padding } else { 0.0 }
            + if index + 1 == self.line_count {
                self.padding
            } else {
                0.0
            }
    }

    fn content_height(self) -> f32 {
        if self.line_count == 0 {
            return 0.0;
        }
        let line_count = self.line_count as f32;
        let active_extra = if self
            .active_index
            .is_some_and(|index| index < self.line_count)
        {
            self.active_height - self.inactive_height
        } else {
            0.0
        };
        self.inactive_height * line_count
            + 2.0 * self.padding
            + self.gap * self.line_count.saturating_sub(1) as f32
            + active_extra
    }

    fn item_sizes(self) -> Vec<Size<gpui::Pixels>> {
        (0..self.line_count)
            .map(|ix| size(px(0.0), px(self.item_height(ix))))
            .collect()
    }
}

/// 沉浸页歌词区域的展示分支；把生命周期状态与是否已有可展示行合并成纯逻辑。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LyricDisplayState {
    Loading,
    Lyrics,
    Empty,
    Failed,
}

fn lyric_display_state(state: &LyricState) -> LyricDisplayState {
    match state {
        LyricState::Loading => LyricDisplayState::Loading,
        LyricState::Ready(lyric) if !lyric.lines().is_empty() => LyricDisplayState::Lyrics,
        LyricState::Ready(_) | LyricState::Empty => LyricDisplayState::Empty,
        LyricState::Failed(_) => LyricDisplayState::Failed,
    }
}

/// 行在活跃行周围的角色；只有这三类参与 180ms 过渡。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LyricRowRole {
    Active,
    Next,
    Previous,
    Static,
}

fn lyric_row_role(index: usize, active_index: Option<usize>) -> LyricRowRole {
    let Some(active) = active_index else {
        return LyricRowRole::Static;
    };
    if index == active {
        LyricRowRole::Active
    } else if active.checked_add(1) == Some(index) {
        LyricRowRole::Next
    } else if active.checked_sub(1) == Some(index) {
        LyricRowRole::Previous
    } else {
        LyricRowRole::Static
    }
}

/// 按真实字符时间把活跃行切成（已唱，未唱，字内比例）。
///
/// 没有逐字时间时返回 `None`，调用方继续用整行文本渲染。
fn split_lyric_line(line: &LyricLine, position: Duration) -> Option<(String, String, f32)> {
    let progress = line.progress_at(position)?;
    // 沉浸页没有字内分割，当前字符从开始唱起就整段点亮，避免比声音慢一个字。
    let filled_bytes = (progress.filled_bytes + progress.current_len).min(line.text().len());
    let filled = &line.text()[..filled_bytes];
    let pending = &line.text()[filled_bytes..];
    Some((filled.to_string(), pending.to_string(), progress.partial))
}

/// 单行某一帧的过渡快照；在视图 render 主体中采样，虚拟列表闭包只读取。
#[derive(Clone, Copy, Debug)]
struct LyricRowStyle {
    color: Hsla,
    shift: f32,
    size: f32,
    weight: f32,
}

/// 活跃行及其前后行的本帧过渡快照。
#[derive(Clone, Copy, Debug)]
struct LyricsMotion {
    active_index: usize,
    active: LyricRowStyle,
    next: Option<LyricRowStyle>,
    previous: Option<LyricRowStyle>,
}

impl LyricsMotion {
    fn style_for(self, index: usize) -> Option<LyricRowStyle> {
        match lyric_row_role(index, Some(self.active_index)) {
            LyricRowRole::Active => Some(self.active),
            LyricRowRole::Next => self.next,
            LyricRowRole::Previous => self.previous,
            LyricRowRole::Static => None,
        }
    }
}

/// 在视图 render 中推进活跃/前后行的过渡，每帧固定 12 次采样。
///
/// 过渡状态不能放在虚拟列表闭包里：那里只会采样可见行，行离开可见区后
/// keyed state 会被丢弃，重新进入时直接采用目标值，表现为没有动画。
fn transition_lyric_row(
    index: usize,
    role: LyricRowRole,
    active_font: f32,
    lyric_font: f32,
    policy: &Transition,
    window: &mut Window,
    cx: &mut gpui::App,
) -> LyricRowStyle {
    let active = role == LyricRowRole::Active;
    let target_color = if active {
        m::immersive_text()
    } else if role == LyricRowRole::Next {
        m::alpha(0xFFFFFF70)
    } else {
        m::alpha(0xFFFFFF38)
    };
    LyricRowStyle {
        color: transition(
            (
                ElementId::named_usize("immersive-lyric-color", index),
                "value",
            ),
            target_color,
            policy.clone(),
            window,
            cx,
        ),
        shift: transition(
            (
                ElementId::named_usize("immersive-lyric-shift", index),
                "value",
            ),
            if active { 4.0 } else { 0.0 },
            policy.clone(),
            window,
            cx,
        ),
        size: transition(
            (
                ElementId::named_usize("immersive-lyric-size", index),
                "value",
            ),
            if active { active_font } else { lyric_font },
            policy.clone(),
            window,
            cx,
        ),
        weight: transition(
            (
                ElementId::named_usize("immersive-lyric-weight", index),
                "value",
            ),
            if active { 700.0 } else { 580.0 },
            policy.clone(),
            window,
            cx,
        ),
    }
}

/// 沉浸页歌词列：唯一每帧读取进度的 UI 块。
///
/// 父视图保留静态外壳，只在这里重建歌词行，避免 20Hz 进度把整棵 AppShell
/// 都标脏。滚动、居中动画和点击跳转也归它自己管理。
pub(super) struct ImmersiveLyricsView {
    shared: Entity<SharedState>,
    progress: Entity<ProgressState>,
    /// 缓存子视图不会因“读取的普通 Entity” notify 而失效，必须显式观察。
    _progress_subscription: Subscription,
    _shared_subscription: Subscription,
    commands: UnboundedSender<PlaybackCommand>,
    scroll: VirtualListScrollHandle,
    /// 与主内容区共享同一个轻量补间状态，不拥有独立副本。
    smooth_scroll: Entity<SmoothScroll>,
    centered_lyric: Option<usize>,
    active_lyric_index: Option<usize>,
    follow_anim: Option<LyricsFollowAnim>,
    row_metrics_cache: Option<(LyricsRowMetrics, Rc<Vec<Size<gpui::Pixels>>>)>,
    line_texts_cache: Option<(Arc<Lyric>, Rc<Vec<SharedString>>)>,
}

impl ImmersiveLyricsView {
    pub(super) fn new(
        cx: &mut Context<Self>,
        shared: Entity<SharedState>,
        progress: Entity<ProgressState>,
        smooth_scroll: Entity<SmoothScroll>,
        commands: UnboundedSender<PlaybackCommand>,
    ) -> Self {
        let progress_subscription = cx.observe(&progress, |_, _, cx| cx.notify());
        let shared_subscription = cx.observe(&shared, |_, _, cx| cx.notify());
        Self {
            shared,
            progress,
            _progress_subscription: progress_subscription,
            _shared_subscription: shared_subscription,
            commands,
            scroll: VirtualListScrollHandle::new(),
            smooth_scroll,
            centered_lyric: None,
            active_lyric_index: None,
            follow_anim: None,
            row_metrics_cache: None,
            line_texts_cache: None,
        }
    }

    fn cached_item_sizes(&mut self, metrics: LyricsRowMetrics) -> Rc<Vec<Size<gpui::Pixels>>> {
        if let Some((cached, sizes)) = &self.row_metrics_cache {
            if *cached == metrics {
                return Rc::clone(sizes);
            }
        }
        let sizes = Rc::new(metrics.item_sizes());
        self.row_metrics_cache = Some((metrics, Rc::clone(&sizes)));
        sizes
    }

    fn cached_line_texts(&mut self, lyric: &Arc<Lyric>) -> Rc<Vec<SharedString>> {
        if let Some((cached, texts)) = &self.line_texts_cache {
            if Arc::ptr_eq(cached, lyric) {
                return Rc::clone(texts);
            }
        }
        let texts = Rc::new(
            lyric
                .lines()
                .iter()
                .map(|line| SharedString::from(line.text().to_owned()))
                .collect::<Vec<_>>(),
        );
        self.line_texts_cache = Some((Arc::clone(lyric), Rc::clone(&texts)));
        texts
    }

    /// 用户滚动/按下歌词时中断自动居中；程序化 set_offset 不会产生 ScrollEvent。
    pub(super) fn interrupt_follow(&mut self) {
        if self.follow_anim.take().is_some() || self.centered_lyric != self.active_lyric_index {
            self.centered_lyric = self.active_lyric_index;
        }
    }
}

impl gpui::Render for ImmersiveLyricsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scroll = self.scroll.base_handle().clone();
        self.smooth_scroll.update(cx, |smooth, _| {
            smooth.register_area("immersive-lyrics-lines", scroll);
        });
        let viewport = window.viewport_size();
        let narrow_blend = immersive_width_blend(viewport.width.as_f32()).narrow;
        let position = self.progress.read(cx).position();
        // 借用的 guard 必须在这里释放，后面 transition 需要可变 cx。
        let (lyric, display_state, song_id) = {
            let shared = self.shared.read(cx);
            let player = shared.player();
            (
                player.lyric_arc(),
                lyric_display_state(player.lyric_state()),
                player.song_id(),
            )
        };
        let line_texts = self.cached_line_texts(&lyric);

        let active_index = lyric.line_index_at(position);
        let active_font = 24.0;
        let lyric_font = 21.0;
        let narrow_max_height = (viewport.height.as_f32() * 0.5).clamp(260.0, 480.0);
        let full_max_height = (viewport.height.as_f32() * 0.68).min(570.0);
        let lyrics_max_height = lerp_scalar(full_max_height, narrow_max_height, narrow_blend);
        let line_count = lyric.lines().len();
        let metrics = LyricsRowMetrics {
            inactive_height: lyric_font * 1.5 + 4.0,
            active_height: active_font * 1.5 + 4.0,
            gap: lerp_scalar(19.0, 17.0, narrow_blend),
            padding: lerp_scalar(280.0, 4.0, narrow_blend),
            active_index,
            line_count,
        };

        self.active_lyric_index = active_index;
        if active_index.is_none() {
            self.centered_lyric = None;
            self.follow_anim = None;
        }
        if let Some(index) = active_index {
            if self.centered_lyric != Some(index) {
                self.centered_lyric = Some(index);
                // 与优化前完全一致的居中目标：窄布局的 line_base 仍取 0，
                // 行间仍按 19 计算，避免改变既有滚动位置。
                let line_base = lerp_scalar(280.0, 0.0, narrow_blend);
                let line_center = line_base
                    + index as f32 * (metrics.inactive_height + metrics.gap)
                    + metrics.active_height / 2.0;
                let target = -((line_center - lyrics_max_height / 2.0).max(0.0));
                self.follow_anim = Some(LyricsFollowAnim {
                    from: self.scroll.offset().y.as_f32(),
                    to: target,
                    started_at: Instant::now(),
                    duration: Duration::from_millis(380),
                });
            }
        }
        if let Some(anim) = self.follow_anim {
            let t = (anim.started_at.elapsed().as_secs_f32() / anim.duration.as_secs_f32())
                .clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - t).powi(3);
            self.scroll.set_offset(point(
                px(0.0),
                px(anim.from + (anim.to - anim.from) * eased),
            ));
            if t >= 1.0 {
                self.follow_anim = None;
            } else {
                window.request_animation_frame();
            }
        }

        let ease = Easing::CubicBezier {
            x1: 0.25,
            y1: 0.1,
            x2: 0.25,
            y2: 1.0,
        };
        let lyric_transition = Transition::new(Duration::from_millis(180)).easing(ease.clone());
        // 过渡在这里按绝对行索引推进，虚拟列表闭包只读取本帧快照；
        // 这样动画不再依赖行的可见范围，每帧采样数固定为 O(1)。
        let motion = active_index.map(|index| {
            let active = transition_lyric_row(
                index,
                LyricRowRole::Active,
                active_font,
                lyric_font,
                &lyric_transition,
                window,
                cx,
            );
            let next = (index + 1 < line_count).then(|| {
                transition_lyric_row(
                    index + 1,
                    LyricRowRole::Next,
                    active_font,
                    lyric_font,
                    &lyric_transition,
                    window,
                    cx,
                )
            });
            let previous = index.checked_sub(1).map(|previous| {
                transition_lyric_row(
                    previous,
                    LyricRowRole::Previous,
                    active_font,
                    lyric_font,
                    &lyric_transition,
                    window,
                    cx,
                )
            });
            LyricsMotion {
                active_index: index,
                active,
                next,
                previous,
            }
        });
        let content: AnyElement = if display_state != LyricDisplayState::Lyrics {
            let (title, detail, can_retry) = match display_state {
                LyricDisplayState::Loading => (
                    t!("immersive.lyrics_loading").to_string(),
                    t!("immersive.lyrics_loading_hint").to_string(),
                    false,
                ),
                LyricDisplayState::Empty => (
                    t!("immersive.no_lyrics").to_string(),
                    t!("immersive.no_lyrics_hint").to_string(),
                    true,
                ),
                LyricDisplayState::Failed => (
                    t!("immersive.lyrics_failed").to_string(),
                    t!("immersive.lyrics_failed_hint").to_string(),
                    true,
                ),
                LyricDisplayState::Lyrics => unreachable!("handled above"),
            };
            let retry = song_id
                .filter(|_| can_retry)
                .map(|song_id| immersive_retry_button(song_id, self.commands.clone()));
            div()
                .id("immersive-lyrics-empty")
                .w_full()
                .h(px(lyrics_max_height))
                .v_flex()
                .items_center()
                .justify_center()
                .pr(px(8.0))
                .overflow_y_scroll()
                .track_scroll(self.scroll.base_handle())
                .when(narrow_blend > 0.0, |el| {
                    el.pt(px(4.0 * narrow_blend)).pb(px(4.0 * narrow_blend))
                })
                .child(immersive_empty_state(
                    &title,
                    &detail,
                    display_state != LyricDisplayState::Empty,
                ))
                .when_some(retry, |el, retry| el.child(retry))
                .into_any_element()
        } else {
            // 留白不用 VirtualList 自带的 padding（它会从可见高度里扣除），
            // 也不用独立 spacer（list gap 会在 spacer 和首/末行之间多插一道间距），
            // 而是并入首/末行 item 高度，让留白随内容一起滚动。
            let list_height = metrics.content_height().min(lyrics_max_height);
            let item_sizes = self.cached_item_sizes(metrics);
            v_virtual_list(
                cx.entity(),
                "immersive-lyrics-lines",
                item_sizes,
                move |this, visible_range, window, _cx| {
                    let commands = &this.commands;
                    let mut rows = Vec::with_capacity(visible_range.len());
                    for ix in visible_range {
                        let line = &lyric.lines()[ix];
                        let role = lyric_row_role(ix, active_index);
                        // 活跃行及其前后行使用 render 中采样的快照；其余行静态。
                        let (color, shift, size, weight) = motion
                            .and_then(|motion| motion.style_for(ix))
                            .map(|style| (style.color, style.shift, style.size, style.weight))
                            .unwrap_or_else(|| {
                                let color = if role == LyricRowRole::Next {
                                    m::alpha(0xFFFFFF70)
                                } else {
                                    m::alpha(0xFFFFFF38)
                                };
                                (color, 0.0, lyric_font, 580.0)
                            });
                        // 只有活跃行按字符时间拆分已唱/未唱；其余行沿用整行文本。
                        let text_element: AnyElement = if active_index == Some(ix) {
                            match split_lyric_line(line, position) {
                                Some((filled, pending, _)) => {
                                    let style = window.text_style();
                                    let font = Font {
                                        family: style.font_family,
                                        features: style.font_features,
                                        fallbacks: style.font_fallbacks,
                                        weight: FontWeight(weight),
                                        style: style.font_style,
                                    };
                                    let mut runs = Vec::new();
                                    if !filled.is_empty() {
                                        runs.push(TextRun {
                                            len: filled.len(),
                                            font: font.clone(),
                                            color,
                                            ..Default::default()
                                        });
                                    }
                                    if !pending.is_empty() {
                                        runs.push(TextRun {
                                            len: pending.len(),
                                            font,
                                            color: m::alpha(0xFFFFFF70),
                                            ..Default::default()
                                        });
                                    }
                                    StyledText::new(line_texts[ix].clone())
                                        .with_runs(runs)
                                        .into_any_element()
                                }
                                None => div().child(line_texts[ix].clone()).into_any_element(),
                            }
                        } else {
                            div().child(line_texts[ix].clone()).into_any_element()
                        };
                        // 绝对行索引保证虚拟列表滚动时身份稳定，且不会与窗口内
                        // 相对下标或重复文本/时间戳冲突。
                        let id = ElementId::named_usize("immersive-lyric", ix);
                        let commands = commands.clone();
                        let seek = line.time();
                        rows.push(
                            div()
                                .w_full()
                                .h(px(metrics.item_height(ix)))
                                .when(ix == 0, |el| el.pt(px(metrics.padding)))
                                .when(ix + 1 == line_count, |el| el.pb(px(metrics.padding)))
                                .child(
                                    div()
                                        .id(id)
                                        .w_full()
                                        .py(px(2.0))
                                        .pl(px(shift))
                                        .rounded(m::radius_sm())
                                        .text_size(px(size + 3.0))
                                        .line_height(px(size * 1.5))
                                        .font_weight(FontWeight(weight))
                                        .text_color(color)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .hover(|style| style.text_color(m::alpha(0xFFFFFF9E)))
                                        .active(|style| style.opacity(0.85))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(move |_, _, _| {
                                            let _ = commands.send(PlaybackCommand::Player(
                                                PlayerControllerCommand::Seek { position: seek },
                                            ));
                                        })
                                        .child(text_element),
                                ),
                        );
                    }
                    rows
                },
            )
            .w_full()
            .h(px(list_height))
            .pr(px(8.0))
            .gap(px(metrics.gap))
            .overflow_x_hidden()
            .track_scroll(&self.scroll)
            .into_any_element()
        };

        // 外层只负责事件；内缩、滚动和留白全部属于滚动内容。
        div()
            .id("immersive-lyrics-shell")
            .w_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, _| {
                    this.interrupt_follow();
                    window.start_window_move();
                }),
            )
            .on_scroll(cx.listener(|this, _: &gpui::ScrollEvent, _, _| {
                this.interrupt_follow();
            }))
            .child(content)
    }
}

/// 沉浸页进度条与时间：同样只依赖高频进度，独立渲染。
pub(super) struct ImmersiveProgressView {
    shared: Entity<SharedState>,
    progress: Entity<ProgressState>,
    /// 缓存子视图不会因“读取的普通 Entity” notify 而失效，必须显式观察。
    _progress_subscription: Subscription,
    _shared_subscription: Subscription,
    active_view: ActiveView,
}

impl ImmersiveProgressView {
    pub(super) fn new(
        cx: &mut Context<Self>,
        shared: Entity<SharedState>,
        progress: Entity<ProgressState>,
        active_view: ActiveView,
    ) -> Self {
        let progress_subscription = cx.observe(&progress, |_, _, cx| cx.notify());
        let shared_subscription = cx.observe(&shared, |_, _, cx| cx.notify());
        Self {
            shared,
            progress,
            _progress_subscription: progress_subscription,
            _shared_subscription: shared_subscription,
            active_view,
        }
    }
}

impl gpui::Render for ImmersiveProgressView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = |value: f32| m::text_px(value);
        let (position, duration, scrub) = {
            let progress = self.progress.read(cx);
            let scrub = self.shared.read(cx).scrub_preview();
            (progress.position(), progress.duration(), scrub)
        };
        let progress_ratio = match scrub {
            Some((fraction, _)) => fraction,
            None if duration.is_zero() => 0.0,
            None => (position.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0) as f32,
        };
        let shown_position = scrub.map(|(_, target)| target).unwrap_or(position);

        div()
            .w_full()
            .v_flex()
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(16.0))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(px(6.0))
                            .h(px(4.0))
                            .rounded_full()
                            .bg(m::alpha(0xFFFFFF30))
                            .child(
                                div()
                                    .h_full()
                                    .w(relative(progress_ratio))
                                    .rounded_full()
                                    .bg(m::alpha(0xFFFFFFE6)),
                            ),
                    )
                    .child({
                        let view = self.active_view.lock().ok().and_then(|guard| guard.clone());
                        canvas(
                            move |bounds, window, _| {
                                window.insert_hitbox(bounds, HitboxBehavior::Normal)
                            },
                            move |_, hitbox, window, _| {
                                if let Some(view) = view.clone() {
                                    super::player::register_scrub_pointer(window, &view, &hitbox);
                                }
                            },
                        )
                        .absolute()
                        .inset_0()
                    }),
            )
            .child(
                div()
                    .mt(px(7.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(text(11.0))
                    .text_color(m::alpha(0xFFFFFF9E))
                    .child(super::player::clock(shown_position))
                    .child(super::player::clock(duration)),
            )
    }
}

/// 竖向音量条：按下即设定，之后窗口内任意位置的 move/up 都继续跟手。
fn register_immersive_volume_pointer(
    window: &mut Window,
    volume: &Entity<VolumeState>,
    hitbox: &Hitbox,
) {
    let top = hitbox.bounds.top().as_f32();
    let bottom = hitbox.bounds.bottom().as_f32();

    let down_hitbox = hitbox.clone();
    let down_volume = volume.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble
            || event.button != MouseButton::Left
            || !down_hitbox.is_hovered(window)
        {
            return;
        }
        let ratio = ratio_from_y(event.position.y.as_f32(), top, bottom);
        down_volume.update(cx, |state, cx| {
            state.begin_drag(VolumeDragSource::Immersive, ratio, cx)
        });
        cx.stop_propagation();
    });

    let move_volume = volume.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble || !move_volume.read(cx).dragging() {
            return;
        }
        // 拖动中丢失按下状态时立即提交最终值。
        if event.pressed_button != Some(MouseButton::Left) {
            move_volume.update(cx, |state, cx| {
                state.end_drag(VolumeDragSource::Immersive, cx)
            });
            return;
        }
        let ratio = ratio_from_y(event.position.y.as_f32(), top, bottom);
        move_volume.update(cx, |state, cx| {
            state.drag_to(VolumeDragSource::Immersive, ratio, cx)
        });
    });

    let up_volume = volume.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
            return;
        }
        if !up_volume.read(cx).dragging() {
            return;
        }
        let ratio = ratio_from_y(event.position.y.as_f32(), top, bottom);
        up_volume.update(cx, |state, cx| {
            state.drag_to(VolumeDragSource::Immersive, ratio, cx);
            state.end_drag(VolumeDragSource::Immersive, cx);
        });
    });

    let exit_volume = volume.clone();
    window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        // 指针离开窗口时不会再有 MouseUp：无论谁发起的拖拽都立即提交。
        exit_volume.update(cx, |state, cx| state.cancel_drag(cx));
    });
}

/// 沉浸页统一空状态：曲目或歌词缺失时不填充演示内容，只给一句说明。
fn immersive_empty_state(title: &str, detail: &str, show_icon: bool) -> AnyElement {
    div()
        .w_full()
        .v_flex()
        .items_center()
        .justify_center()
        .text_center()
        .gap(px(12.0))
        .when(show_icon, |el| {
            el.child(
                div()
                    .w(px(68.0))
                    .h(px(68.0))
                    .rounded(m::radius_xl())
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(m::alpha(0xFFFFFF14))
                    .child(
                        Icon::new(IconName::Music2)
                            .w(px(30.0))
                            .h(px(30.0))
                            .text_color(m::alpha(0xFFFFFFB8)),
                    ),
            )
        })
        .child(
            div()
                .text_size(m::text_px(21.0))
                .font_weight(FontWeight(650.0))
                .text_color(m::immersive_text())
                .child(title.to_string()),
        )
        .child(
            div()
                .text_size(m::text_px(13.0))
                .text_color(m::alpha(0xFFFFFF9E))
                .child(detail.to_string()),
        )
        .into_any_element()
}

/// 歌词加载失败 / 无歌词时的手动重试按钮：强制跳过服务层歌词缓存重新请求。
fn immersive_retry_button(song_id: u64, commands: UnboundedSender<PlaybackCommand>) -> AnyElement {
    let label = t!("immersive.lyrics_retry").to_string();
    div()
        .id("immersive-lyrics-retry")
        .h(px(36.0))
        .px(px(18.0))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(m::alpha(0xFFFFFF1A))
        .text_color(m::immersive_text())
        .text_size(m::text_px(13.0))
        .font_weight(FontWeight(600.0))
        .cursor_pointer()
        .hover(|style| style.bg(m::alpha(0xFFFFFF2E)))
        .active(|style| style.opacity(0.86))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, _| {
            let _ = commands.send(PlaybackCommand::Player(
                PlayerControllerCommand::ReloadLyric {
                    song_id,
                    force: true,
                },
            ));
        })
        .child(label)
        .into_any_element()
}

/// 全屏页内的图标按钮：背景/前景按参考稿 180ms 过渡，保留按下阻尼反馈。
/// 泛型参数让沉浸页音量浮层可以在自己的 Entity 里复用同一套视觉。
fn immersive_icon_button<V, F>(
    id: &'static str,
    icon: Icon,
    glyph: f32,
    side: f32,
    color: Hsla,
    dim: bool,
    tooltip: String,
    action: F,
    window: &mut Window,
    cx: &mut Context<V>,
) -> AnyElement
where
    V: 'static,
    F: Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
{
    let pressed_opacity = if dim { 0.38 } else { 0.92 };
    let hovered = crate::motion::hovered_page(id);
    let hover_t = transition(
        format!("immersive-icon-{id}-hover"),
        if hovered { 1.0_f32 } else { 0.0 },
        motion(ICON_MOTION_MS),
        window,
        cx,
    );
    // HTML `.overlay-icon-button:hover` 把底色提到 .10、图标提到纯白；
    // 用同一条进度插值，使进入和离开都平滑。
    let bg = m::mix(m::alpha(0x00000000), m::alpha(0xFFFFFF1A), hover_t);
    let fg = m::mix(color, m::immersive_text(), hover_t);

    div()
        .id(id)
        .w(px(side))
        .h(px(side))
        .flex()
        .items_center()
        .justify_center()
        // 圆角随按钮尺寸等比变化（HTML 11/38、10/36、17/52）。
        .rounded(px(side * 0.30))
        .when(dim, |el| el.opacity(0.42))
        .bg(bg)
        .active(move |style| style.bg(m::alpha(0xFFFFFF30)).opacity(pressed_opacity))
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .on_hover(move |hovered, _, cx| set_hovered(cx, id, *hovered))
        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            // 全屏页整体可拖动窗口；按钮自己吞掉按下事件，避免拖动窗口。
            cx.stop_propagation();
        })
        .child(icon.w(px(glyph)).h(px(glyph)).text_color(fg))
        .into_any_element()
}

/// 沉浸页音量浮层：开关按钮、百分比文本、竖向水条与圆形滑块都属于这个
/// 独立 Entity。父视图只负责把它放进信息行，不再读取音量值。
pub(super) struct ImmersiveVolumeView {
    shared: Entity<SharedState>,
    volume: Entity<VolumeState>,
    /// 缓存子视图不会因“读取的普通 Entity” notify 而失效，必须显式观察。
    _volume_subscription: Subscription,
    _shared_subscription: Subscription,
}

impl ImmersiveVolumeView {
    pub(super) fn new(
        cx: &mut Context<Self>,
        shared: Entity<SharedState>,
        volume: Entity<VolumeState>,
    ) -> Self {
        let volume_subscription = cx.observe(&volume, |_, _, cx| cx.notify());
        let shared_subscription = cx.observe(&shared, |_, _, cx| cx.notify());
        Self {
            shared,
            volume,
            _volume_subscription: volume_subscription,
            _shared_subscription: shared_subscription,
        }
    }
}

impl gpui::Render for ImmersiveVolumeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = |value: f32| m::text_px(value);
        let (open, volume_fraction, percent) = {
            let shared = self.shared.read(cx);
            let volume = self.volume.read(cx);
            (
                shared.immersive_volume_open(),
                // 用连续比例：拖动时水条与滑块跟手，不等内核回传。
                volume.ratio().clamp(0.0, 1.0),
                volume.percent(),
            )
        };

        // 对齐 HTML：音量浮层 180ms 淡入/淡出，并轻微上浮 6px。
        let popover_progress = transition(
            ("immersive-volume", "popover"),
            if open { 1.0_f32 } else { 0.0_f32 },
            Transition::new(Duration::from_millis(180)).easing(Easing::CubicBezier {
                x1: 0.25,
                y1: 0.1,
                x2: 0.25,
                y2: 1.0,
            }),
            window,
            cx,
        );

        let toggle = immersive_icon_button(
            "immersive-volume-toggle",
            Icon::new(volume_icon(percent)),
            19.0,
            36.0,
            m::alpha(0xFFFFFFC2),
            false,
            t!("player.volume", volume = percent).to_string(),
            |this: &mut ImmersiveVolumeView, _, cx| {
                let open = !this.shared.read(cx).immersive_volume_open();
                this.shared.update(cx, |shared, cx| {
                    shared.set_immersive_volume_open(open);
                    cx.notify();
                });
            },
            window,
            cx,
        );

        let pointer = self.volume.clone();
        // 悬停视觉依赖 transition 插值；缓存子树必须被自己的 hover 通知，
        // 否则 `set_hovered` 只改了快照而不会重新渲染。
        let toggle = div()
            .id("immersive-volume-hover")
            .on_hover(cx.listener(|_, _: &bool, _, cx| cx.notify()))
            .child(toggle);
        div()
            .relative()
            .size_full()
            .child(toggle)
            .when(popover_progress > 0.0, move |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(-16.0))
                        .bottom(px(46.0 + (1.0 - popover_progress) * 6.0))
                        .w(px(68.0))
                        .v_flex()
                        .items_center()
                        .gap(px(9.0))
                        .p(px(8.0))
                        .pt(px(12.0))
                        .pb(px(9.0))
                        .rounded(m::radius_lg())
                        .bg(m::color(0x2C2C2E))
                        .shadow_xs()
                        .opacity(popover_progress)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .text_size(text(10.0))
                                .font_weight(FontWeight(600.0))
                                .text_color(m::alpha(0xFFFFFF99))
                                .child(format!("{percent}%")),
                        )
                        .child(
                            div()
                                .relative()
                                .w(px(18.0))
                                .h(px(VOLUME_TRACK_HEIGHT))
                                .child(
                                    div()
                                        .absolute()
                                        .top(px(0.0))
                                        .left(px(7.0))
                                        .w(px(4.0))
                                        .h_full()
                                        .rounded_full()
                                        .bg(m::alpha(0xFFFFFF38)),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .bottom(px(0.0))
                                        .left(px(7.0))
                                        .w(px(4.0))
                                        .h(px(VOLUME_TRACK_HEIGHT * volume_fraction))
                                        .rounded_full()
                                        .bg(m::immersive_text()),
                                )
                                .child(
                                    // 圆心落在水面线上（HTML `translate(-50%, 50%)`）。
                                    div()
                                        .absolute()
                                        .left(px(3.0))
                                        .bottom(px(VOLUME_TRACK_HEIGHT * volume_fraction - 6.0))
                                        .w(px(12.0))
                                        .h(px(12.0))
                                        .rounded_full()
                                        .bg(m::immersive_text()),
                                )
                                .child({
                                    let volume = pointer.clone();
                                    canvas(
                                        move |bounds, window, _| {
                                            window.insert_hitbox(bounds, HitboxBehavior::Normal)
                                        },
                                        move |_, hitbox, window, _| {
                                            register_immersive_volume_pointer(
                                                window, &volume, &hitbox,
                                            );
                                        },
                                    )
                                    .absolute()
                                    .inset_0()
                                }),
                        ),
                )
            })
    }
}

impl super::AppShell {
    /// 当前曲目封面主色。优先使用播放条/卡片已经解码的缩略图，避免沉浸页
    /// 大图尚未加载时背景退回纯中性色；大图作为最后的兜底。
    pub(super) fn cover_tint(&mut self, cx: &mut Context<Self>) -> Option<Hsla> {
        let art_url = {
            let shared = self.shared.read(cx);
            shared
                .player()
                .track()
                .and_then(|track| track.art_url())
                .map(str::to_owned)
        }?;
        let candidates: [SharedString; 3] = {
            let mut cached = self.cover_tint_urls.borrow_mut();
            match cached.as_ref() {
                Some((url, candidates)) if url == &art_url => candidates.clone(),
                _ => {
                    let candidates = [
                        SharedString::from(super::image_url::row(&art_url)),
                        SharedString::from(super::image_url::card(&art_url)),
                        SharedString::from(super::image_url::hero(&art_url)),
                    ];
                    *cached = Some((art_url.clone(), candidates.clone()));
                    candidates
                }
            }
        };
        self.images.update(cx, |cache, _| {
            candidates
                .iter()
                .find_map(|url| cache.cover_tint(url.as_ref()))
        })
    }

    pub(super) fn render_fullscreen_lyrics(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        open_progress: f32,
        background: Hsla,
    ) -> impl IntoElement {
        let text = |value: f32| m::text_px(value);
        let viewport = window.viewport_size();
        let viewport_width = viewport.width.as_f32();
        let viewport_height = viewport.height.as_f32();
        // 布局方向仍以 900 为界：窄窗上下堆叠，其余左右双栏；数值尺寸在三档间连续插值。
        let narrow = viewport_width <= m::BREAKPOINT_IMMERSIVE_NARROW;
        let width_blend = immersive_width_blend(viewport_width);
        // 高度不足时收紧留白并允许滚动；720..800 之间随高度连续过渡。
        let short_weight = immersive_short_weight(viewport_height);
        let scrollable = narrow || short_weight > 0.0;
        let fullscreen_tooltip = if window.is_fullscreen() {
            t!("immersive.exit_fullscreen").to_string()
        } else {
            t!("immersive.enter_fullscreen").to_string()
        };
        // 歌词、进度与音量浮层都由独立子 Entity 渲染；这里不读取音量值。
        let player = {
            let shared = self.shared.read(cx);
            shared.player().clone()
        };
        let has_song = player.song_id().is_some();
        let favorite = favorite_for(player.song_id(), &self.liked.song_ids);
        let playing = player.state().is_playing();
        // 循环模式复用底部条的状态映射。
        let loop_mode = LoopMode::from_repeat(player.repeat());
        let loop_mode_tooltip = loop_mode.label();

        let title = player
            .track()
            .map(|track| track.title().to_string())
            .unwrap_or_default();
        let artist = player
            .track()
            .map(|track| track.artist().to_string())
            .unwrap_or_default();
        let artist_id = player.track().and_then(|track| track.artist_id());
        let initial = title
            .chars()
            .next()
            .map(|c| c.to_string())
            .unwrap_or_default();

        // 封面：窄档 400、中档 320、宽档按高度 240..400，三档间连续插值。
        let wide_art_side = (viewport_height * 0.56).clamp(240.0, 400.0);
        let art_side_value = width_blend.mix(400.0, 320.0, wide_art_side);
        let art_side = px(art_side_value);
        // 左栏宽 minmax(330, 440)；中档上限 360，宽档回到 440。
        let column_cap = width_blend.mix(440.0, 360.0, 440.0);
        let column_width = px((art_side_value + 40.0).min(column_cap));
        let ring = |fraction: f32, opacity: u32| -> AnyElement {
            div()
                .absolute()
                .left(relative((1.0 - fraction) / 2.0))
                .top(relative((1.0 - fraction) / 2.0))
                .w(relative(fraction))
                .h(relative(fraction))
                .rounded_full()
                .border(px(2.0))
                .border_color(m::alpha(opacity))
                .into_any_element()
        };
        let monogram_size = art_side.as_f32() * 0.24;
        let monogram = {
            let mark = initial.clone();
            move || -> AnyElement {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(monogram_size + 3.0))
                    .font_weight(FontWeight(700.0))
                    .text_color(m::alpha(0xFFFFFFF0))
                    .child(mark.clone())
                    .into_any_element()
            }
        };
        let artwork_frame = {
            let side = art_side;
            let radius = m::radius_lg();
            move || {
                div()
                    .relative()
                    .w(side)
                    .h(side)
                    // 对齐 HTML `--radius-lg: 17px` + 微阴影。
                    .rounded(radius)
                    .shadow(vec![BoxShadow {
                        color: m::alpha(0x00000029),
                        blur_radius: px(14.0),
                        spread_radius: px(0.0),
                        offset: point(px(0.0), px(4.0)),
                        inset: false,
                    }])
                    .overflow_hidden()
            }
        };

        let artwork: AnyElement = match player
            .track()
            .and_then(|track| track.art_url().map(|url| (track.id(), url.to_string())))
        {
            Some((id, url)) => artwork_frame()
                .child(ring(0.75, 0xFFFFFF33))
                .child(ring(0.47, 0xFFFFFF3D))
                .child(monogram())
                .child(
                    img(crate::image_url::hero(url))
                        .image_cache(&self.images)
                        .id(("immersive-cover", id))
                        .absolute()
                        .inset_0()
                        .w_full()
                        .h_full()
                        // ContentMask 只支持矩形，图片自己也要带上圆角。
                        .rounded(m::radius_lg())
                        .object_fit(ObjectFit::Cover)
                        .with_fallback(monogram),
                )
                .into_any_element(),
            None => artwork_frame()
                .child(ring(0.75, 0xFFFFFF33))
                .child(ring(0.47, 0xFFFFFF3D))
                .child(monogram())
                .into_any_element(),
        };

        let play_icon = if playing {
            IconName::Pause
        } else {
            IconName::Play
        };
        let play_tooltip = if playing {
            t!("player.pause").to_string()
        } else {
            t!("player.play").to_string()
        };
        let favorite_tooltip = if favorite {
            t!("player.remove_liked").to_string()
        } else {
            t!("player.add_liked").to_string()
        };

        let top_bar = div()
            .h(px(lerp_scalar(68.0, 62.0, width_blend.narrow)))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            })
            .child(immersive_icon_button(
                "immersive-expand",
                Icon::new(IconName::Fullscreen),
                19.0,
                38.0,
                m::alpha(0xFFFFFFB8),
                false,
                fullscreen_tooltip,
                |_, window, cx| {
                    window.toggle_fullscreen();
                    cx.notify();
                },
                window,
                cx,
            ))
            .child(immersive_icon_button(
                "immersive-close",
                Icon::new(IconName::ChevronDown),
                19.0,
                38.0,
                m::alpha(0xFFFFFFB8),
                false,
                t!("immersive.collapse").to_string(),
                |this, _, cx| {
                    this.shared.update(cx, |shared, cx| {
                        shared.set_show_lyrics(false);
                        cx.notify();
                    });
                },
                window,
                cx,
            ));

        let width_gap = lerp_scalar(48.0, 64.0, width_blend.wide);
        let gap = px(lerp_scalar(width_gap, 48.0, short_weight));
        let left = div()
            .flex_shrink_0()
            // 对齐 HTML 网格第一列 minmax(330px, 440px)：封面/信息 400 居中。
            .when(narrow, |el| el.w_full())
            .when(!narrow, |el| el.w(column_width))
            .v_flex()
            .items_center()
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            })
            .child(artwork)
            .child(
                h_flex()
                    .mt(px(24.0))
                    .w(art_side)
                    .items_center()
                    .gap(px(16.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .v_flex()
                            .items_start()
                            .child(
                                div()
                                    .w_full()
                                    .truncate()
                                    .text_size(text(23.0))
                                    .font_weight(FontWeight(650.0))
                                    .text_color(m::immersive_text())
                                    .child(title),
                            )
                            .child(match artist_id {
                                Some(id) if !artist.is_empty() => {
                                    let click_name = artist.clone();
                                    div()
                                        .id("immersive-artist-link")
                                        .mt(px(6.0))
                                        .max_w_full()
                                        .truncate()
                                        .text_size(text(13.0))
                                        .text_color(m::alpha(0xFFFFFF9E))
                                        .cursor_pointer()
                                        .hover(|style| style.text_color(m::immersive_text()))
                                        .active(|style| style.opacity(0.7))
                                        // 左栏整体按下用于拖动窗口；链接自己吞掉避免误拖。
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            // 先收起沉浸覆盖层，再跳转到艺人页。
                                            this.shared.update(cx, |shared, cx| {
                                                shared.set_show_lyrics(false);
                                                cx.notify();
                                            });
                                            this.go_to_artist(
                                                ArtistRef {
                                                    id,
                                                    name: click_name.clone(),
                                                    avatar_url: String::new(),
                                                },
                                                cx,
                                            );
                                        }))
                                        .child(artist.clone())
                                        .into_any_element()
                                }
                                _ => div()
                                    .mt(px(6.0))
                                    .max_w_full()
                                    .truncate()
                                    .text_size(text(13.0))
                                    .text_color(m::alpha(0xFFFFFF9E))
                                    .child(artist)
                                    .into_any_element(),
                            }),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(3.0))
                            .child(immersive_icon_button(
                                "immersive-loop-mode",
                                Icon::new(loop_mode.icon()),
                                19.0,
                                36.0,
                                m::alpha(0xFFFFFFC2),
                                false,
                                loop_mode_tooltip,
                                |this, _, cx| {
                                    let current = this.shared.read(cx).player().repeat();
                                    this.send_command(cycle_loop_command(current));
                                },
                                window,
                                cx,
                            ))
                            .child(
                                self.immersive_volume.clone().cached(
                                    StyleRefinement::default()
                                        .w(px(36.0))
                                        .h(px(36.0))
                                        .flex_shrink_0(),
                                ),
                            )
                            .when(has_song, |group| {
                                group.child(immersive_icon_button(
                                    "immersive-favorite",
                                    if favorite {
                                        Icon::new(IconName::Heart)
                                            .data(super::player::FILLED_HEART_SVG)
                                    } else {
                                        Icon::new(IconName::Heart)
                                    },
                                    19.0,
                                    36.0,
                                    if favorite {
                                        m::immersive_text()
                                    } else {
                                        m::alpha(0xFFFFFFC2)
                                    },
                                    false,
                                    favorite_tooltip,
                                    |this, _, cx| {
                                        this.toggle_like(cx);
                                    },
                                    window,
                                    cx,
                                ))
                            })
                            .child(immersive_icon_button(
                                "immersive-add-to-queue",
                                Icon::new(IconName::ListPlus),
                                19.0,
                                36.0,
                                m::alpha(0xFFFFFFC2),
                                !has_song,
                                t!("immersive.add_to_playlist").to_string(),
                                |this, _, cx| {
                                    this.open_add_to_playlist_dialog(cx);
                                },
                                window,
                                cx,
                            )),
                    ),
            )
            // 进度条与时间由独立 Entity 渲染，父视图不再读取 ProgressState。
            .child(
                div()
                    .mt(px(29.0))
                    .w(art_side)
                    .child(self.immersive_progress.clone()),
            )
            .child(
                h_flex()
                    .mt(px(22.0))
                    .w(art_side)
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .child(immersive_icon_button(
                        "immersive-seek-back",
                        Icon::new(IconName::Rewind),
                        19.0,
                        36.0,
                        m::alpha(0xFFFFFFA3),
                        !has_song,
                        t!("player.seek_back").to_string(),
                        move |this, _, cx| {
                            if has_song {
                                let target = {
                                    let progress = this.progress.read(cx);
                                    progress.position().saturating_sub(TRANSPORT_SEEK_STEP)
                                };
                                this.send_command(PlayerControllerCommand::Seek {
                                    position: target,
                                });
                            }
                        },
                        window,
                        cx,
                    ))
                    .child(immersive_icon_button(
                        "immersive-previous",
                        Icon::new(IconName::SkipBack),
                        19.0,
                        36.0,
                        m::alpha(0xFFFFFFA3),
                        !has_song,
                        t!("player.previous").to_string(),
                        move |this, _, _| {
                            if has_song {
                                this.send_command(PlayerControllerCommand::Previous);
                            }
                        },
                        window,
                        cx,
                    ))
                    .child(immersive_icon_button(
                        "immersive-play-toggle",
                        Icon::new(play_icon),
                        22.0,
                        52.0,
                        m::immersive_text(),
                        !has_song,
                        play_tooltip,
                        move |this, _, cx| {
                            if has_song {
                                this.toggle_playback(cx);
                            }
                        },
                        window,
                        cx,
                    ))
                    .child(immersive_icon_button(
                        "immersive-next",
                        Icon::new(IconName::SkipForward),
                        19.0,
                        36.0,
                        m::alpha(0xFFFFFFA3),
                        !has_song,
                        t!("player.next").to_string(),
                        move |this, _, _| {
                            if has_song {
                                this.send_command(PlayerControllerCommand::Next);
                            }
                        },
                        window,
                        cx,
                    ))
                    .child(immersive_icon_button(
                        "immersive-seek-forward",
                        Icon::new(IconName::FastForward),
                        19.0,
                        36.0,
                        m::alpha(0xFFFFFFA3),
                        !has_song,
                        t!("player.seek_forward").to_string(),
                        move |this, _, cx| {
                            if has_song {
                                let target = {
                                    let progress = this.progress.read(cx);
                                    let position = progress.position();
                                    let duration = progress.duration();
                                    if duration.is_zero() {
                                        None
                                    } else {
                                        Some((position + TRANSPORT_SEEK_STEP).min(duration))
                                    }
                                };
                                if let Some(target) = target {
                                    this.send_command(PlayerControllerCommand::Seek {
                                        position: target,
                                    });
                                }
                            }
                        },
                        window,
                        cx,
                    )),
            );

        // 歌词列与跟随动画都在独立 Entity 中，父视图只负责外壳布局。
        let lyrics_list = self.immersive_lyrics.clone();

        let mut right = div().min_w_0().v_flex();
        right = if narrow {
            // 参考稿 `.immersive-lyrics`：窄窗口在封面下方另起一块，顶部细分割线。
            right
                .w_full()
                .pt(px(28.0))
                .pb(px(10.0))
                .border_t(px(1.0))
                .border_color(m::alpha(0xFFFFFF29))
        } else {
            // 高度跟随布局行（而不是窗口视口），否则会超出覆盖层被裁掉。
            right
                .flex_1()
                .h_full()
                .justify_center()
                .py(px(12.0))
                .pl(px(10.0))
        };
        let right = right.child(lyrics_list);

        // 外层负责把限宽的内容块水平居中（相当于 HTML `margin: 0 auto`）。
        let mut content = div()
            .w_full()
            .max_w(px(width_blend.mix(430.0, 1000.0, 1160.0)))
            .flex();
        let content_pt = lerp_scalar(20.0, 18.0, width_blend.narrow);
        let content_pb = lerp_scalar(34.0, 30.0, width_blend.narrow);
        content = if narrow {
            content
                .flex_col()
                .items_center()
                .justify_start()
                .gap(gap)
                .pt(px(content_pt))
                .pb(px(content_pb))
        } else {
            content
                .h_full()
                .items_center()
                .justify_center()
                .gap(gap)
                .pt(px(content_pt))
                .pb(px(content_pb))
        };

        let overlay = div()
            .id("immersive-overlay-scroll")
            .absolute()
            .left_0()
            .right_0()
            // 从底部滑入：进度 0 时整体位于父容器下缘之外。用百分比位移
            // 而不是窗口高度，展开完成后正好与根视图同尺寸，圆角才能对齐。
            .top(relative(1.0 - open_progress))
            .h_full()
            .flex()
            .flex_col()
            // 窄窗口或低高度时整页可滚动（对齐参考稿 `overflow: auto`）。
            .when(scrollable, |el| {
                el.overflow_y_scroll()
                    .track_scroll(&self.scroll.fullscreen_overlay_scroll)
            })
            .when(!scrollable, |el| el.overflow_hidden())
            // 对齐 HTML `.now-playing-overlay` 的水平内边距；里面的 1160 区块自己居中。
            .px(px(width_blend.mix(20.0, 40.0, 48.0)))
            .bg(background)
            .text_color(m::immersive_text())
            // 遮住标题栏/侧边栏/内容/播放条，避免点击穿透到背后。
            .occlude()
            .child(top_bar)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(narrow, |el| el.flex_none())
                    .when(!narrow, |el| el.flex_1().min_h_0())
                    .child(if has_song {
                        content.child(left).child(right).into_any_element()
                    } else {
                        content
                            .h_full()
                            .items_center()
                            .justify_center()
                            .child(immersive_empty_state(
                                &t!("player.nothing_playing"),
                                &t!("immersive.choose_song"),
                                true,
                            ))
                            .into_any_element()
                    }),
            );
        // 覆盖层也要与窗口圆角一致（对应 HTML 桌面容器的 overflow: hidden）。
        super::window_rounding::round_untiled(overlay, window)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        immersive_short_weight, immersive_width_blend, lyric_display_state, lyric_row_role,
        split_lyric_line, LyricDisplayState, LyricRowRole, LyricsRowMetrics,
    };
    use reyalpcisum_core::library::model::{Lyric, LyricChar, LyricLine};
    use reyalpcisum_core::player::model::LyricState;
    use std::sync::Arc;
    use std::time::Duration;

    fn metrics(active_index: Option<usize>, line_count: usize) -> LyricsRowMetrics {
        LyricsRowMetrics {
            inactive_height: 30.0,
            active_height: 40.0,
            gap: 19.0,
            padding: 280.0,
            active_index,
            line_count,
        }
    }

    fn narrow_metrics(active_index: Option<usize>, line_count: usize) -> LyricsRowMetrics {
        LyricsRowMetrics {
            gap: 17.0,
            padding: 4.0,
            ..metrics(active_index, line_count)
        }
    }

    #[test]
    fn immersive_sizes_follow_window_in_ranges_and_clamp() {
        let narrow = immersive_width_blend(800.0);
        assert_eq!((narrow.narrow, narrow.medium, narrow.wide), (1.0, 0.0, 0.0));
        let narrow_edge = immersive_width_blend(900.0);
        assert_eq!(
            (narrow_edge.narrow, narrow_edge.medium, narrow_edge.wide),
            (1.0, 0.0, 0.0)
        );
        // 900..1020 随宽度线性过渡到中档。
        let blend = immersive_width_blend(960.0);
        assert!((blend.narrow - 0.5).abs() < 0.001);
        assert!((blend.medium - 0.5).abs() < 0.001);
        assert_eq!(blend.wide, 0.0);
        // 1020..1120 固定中档。
        for width in [1020.0, 1080.0, 1120.0] {
            let blend = immersive_width_blend(width);
            assert!((blend.medium - 1.0).abs() < 0.001, "width {width}");
        }
        // 1120..1240 随宽度线性过渡到宽档。
        let blend = immersive_width_blend(1180.0);
        assert!((blend.medium - 0.5).abs() < 0.001);
        assert!((blend.wide - 0.5).abs() < 0.001);
        assert_eq!(blend.narrow, 0.0);
        // >=1240 固定宽档。
        for width in [1240.0, 1400.0] {
            let blend = immersive_width_blend(width);
            assert_eq!((blend.narrow, blend.medium, blend.wide), (0.0, 0.0, 1.0));
        }
        // 尺寸连续变化，无跨断点跳变。
        let mut previous: Option<f32> = None;
        for width in (800..=1400).step_by(10) {
            let blend = immersive_width_blend(width as f32);
            let sum = blend.narrow + blend.medium + blend.wide;
            assert!((sum - 1.0).abs() < 0.001);
            let art = blend.mix(400.0, 320.0, 360.0);
            if let Some(prev) = previous {
                assert!((art - prev).abs() <= 7.0, "art jumped at {width}");
            }
            previous = Some(art);
        }

        assert_eq!(immersive_short_weight(720.0), 1.0);
        assert_eq!(immersive_short_weight(700.0), 1.0);
        assert!((immersive_short_weight(760.0) - 0.5).abs() < 0.001);
        assert_eq!(immersive_short_weight(800.0), 0.0);
        assert_eq!(immersive_short_weight(900.0), 0.0);
    }

    #[test]
    fn lyric_display_state_covers_all_lifecycle_branches() {
        let lyrics = Lyric::new(vec![LyricLine::new(Duration::ZERO, "歌词")]);
        assert_eq!(
            lyric_display_state(&LyricState::Loading),
            LyricDisplayState::Loading
        );
        assert_eq!(
            lyric_display_state(&LyricState::Ready(Arc::new(lyrics))),
            LyricDisplayState::Lyrics
        );
        assert_eq!(
            lyric_display_state(&LyricState::Ready(Arc::new(Lyric::default()))),
            LyricDisplayState::Empty
        );
        assert_eq!(
            lyric_display_state(&LyricState::Empty),
            LyricDisplayState::Empty
        );
        assert_eq!(
            lyric_display_state(&LyricState::Failed("boom".to_string())),
            LyricDisplayState::Failed
        );
    }

    #[test]
    fn lyric_row_role_marks_active_and_immediate_neighbors() {
        assert_eq!(lyric_row_role(4, Some(4)), LyricRowRole::Active);
        assert_eq!(lyric_row_role(5, Some(4)), LyricRowRole::Next);
        assert_eq!(lyric_row_role(3, Some(4)), LyricRowRole::Previous);
        assert_eq!(lyric_row_role(2, Some(4)), LyricRowRole::Static);
        assert_eq!(lyric_row_role(6, Some(4)), LyricRowRole::Static);
    }

    #[test]
    fn lyric_row_role_handles_boundaries_and_missing_active_line() {
        assert_eq!(lyric_row_role(0, Some(0)), LyricRowRole::Active);
        assert_eq!(lyric_row_role(1, Some(0)), LyricRowRole::Next);
        assert_eq!(lyric_row_role(0, Some(1)), LyricRowRole::Previous);
        assert_eq!(lyric_row_role(usize::MAX, None), LyricRowRole::Static);
    }

    #[test]
    fn empty_lyrics_have_no_virtual_rows() {
        let metrics = metrics(None, 0);
        assert_eq!(metrics.content_height(), 0.0);
        assert!(metrics.item_sizes().is_empty());
    }

    #[test]
    fn single_line_owns_both_outer_paddings() {
        let metrics = narrow_metrics(Some(0), 1);
        assert_eq!(metrics.item_height(0), 40.0 + 4.0 + 4.0);
        assert_eq!(metrics.content_height(), metrics.item_height(0));
    }

    #[test]
    fn content_height_sums_rows_gap_and_outer_padding() {
        let metrics = metrics(Some(1), 3);
        let rows: f32 = (0..3).map(|ix| metrics.row_height(ix)).sum();
        assert_eq!(metrics.content_height(), rows + 2.0 * 280.0 + 2.0 * 19.0);
    }

    #[test]
    fn content_height_formula_matches_item_sum_for_all_active_positions() {
        for line_count in [0usize, 1, 2, 7, 100] {
            let candidates = [None, Some(0), Some(line_count.saturating_sub(1)), Some(999)];
            for active_index in candidates {
                for (inactive, active, gap, padding) in
                    [(30.0, 40.0, 19.0, 280.0), (22.5, 28.75, 17.0, 4.0)]
                {
                    let metrics = LyricsRowMetrics {
                        inactive_height: inactive,
                        active_height: active,
                        gap,
                        padding,
                        active_index,
                        line_count,
                    };
                    let legacy: f32 = (0..line_count)
                        .map(|index| metrics.item_height(index))
                        .sum::<f32>()
                        + gap * line_count.saturating_sub(1) as f32;
                    assert_eq!(metrics.content_height(), legacy);
                }
            }
        }
    }

    #[test]
    fn active_line_can_be_first_middle_or_last() {
        let first = metrics(Some(0), 5);
        let middle = metrics(Some(2), 5);
        let last = metrics(Some(4), 5);

        assert_eq!(first.row_height(0), 40.0);
        assert_eq!(first.row_height(1), 30.0);
        assert_eq!(middle.row_height(2), 40.0);
        assert_eq!(middle.row_height(1), 30.0);
        assert_eq!(last.row_height(4), 40.0);
        assert_eq!(last.row_height(3), 30.0);

        // 固定行数下只有一行是活跃行，内容总高与活跃行位置无关。
        assert_eq!(first.content_height(), middle.content_height());
        assert_eq!(middle.content_height(), last.content_height());
    }

    #[test]
    fn first_and_last_items_include_outer_padding() {
        let metrics = metrics(Some(2), 4);
        assert_eq!(metrics.item_height(0), metrics.row_height(0) + 280.0);
        assert_eq!(metrics.item_height(1), metrics.row_height(1));
        assert_eq!(metrics.item_height(2), metrics.row_height(2));
        assert_eq!(metrics.item_height(3), metrics.row_height(3) + 280.0);
    }

    fn yrc_line() -> LyricLine {
        LyricLine::with_chars(
            Duration::ZERO,
            "都 是",
            vec![
                LyricChar::new(Duration::ZERO, Duration::from_millis(1_000), 4),
                LyricChar::new(Duration::from_millis(1_200), Duration::from_millis(800), 3),
            ],
        )
    }

    #[test]
    fn split_lyric_line_uses_real_char_progress() {
        let line = yrc_line();

        // 当前字符刚开始：立即整段点亮，避免落后一个字。
        let (filled, pending, partial) = split_lyric_line(&line, Duration::ZERO).unwrap();
        assert_eq!(filled, "都 ");
        assert_eq!(pending, "是");
        assert_eq!(partial, 0.0);

        // 第一个字符内：当前字符整段点亮，剩余部分仍在 pending。
        let (filled, pending, partial) =
            split_lyric_line(&line, Duration::from_millis(500)).unwrap();
        assert_eq!(filled, "都 ");
        assert_eq!(pending, "是");
        assert!((partial - 0.5).abs() < 1e-3, "{partial}");

        // 字符间空隙：第一段已完成，partial 归零。
        let (filled, pending, partial) =
            split_lyric_line(&line, Duration::from_millis(1_100)).unwrap();
        assert_eq!(filled, "都 ");
        assert_eq!(pending, "是");
        assert_eq!(partial, 0.0);

        // 第二个字符内：整行已点亮，partial 仍保留给后续可能的字内效果。
        let (filled, pending, partial) =
            split_lyric_line(&line, Duration::from_millis(1_500)).unwrap();
        assert_eq!(filled, "都 是");
        assert_eq!(pending, "");
        assert!((partial - 0.375).abs() < 1e-3, "{partial}");

        // 整行完成。
        let (filled, pending, partial) =
            split_lyric_line(&line, Duration::from_millis(2_000)).unwrap();
        assert_eq!(filled, "都 是");
        assert_eq!(pending, "");
        assert_eq!(partial, 0.0);
    }

    #[test]
    fn split_lyric_line_without_char_times_returns_none() {
        let line = LyricLine::new(Duration::ZERO, "整行歌词");
        assert!(split_lyric_line(&line, Duration::from_secs(1)).is_none());
    }
}
