//! 与参考 HTML 对齐的底部播放条：曲目卡片、进度、播放控制与歌词入口。
//!
//! 视觉 token 全部来自 `metrics`，交互只读取共享状态并向播放控制器发送命令。

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::{h_flex, transition, Easing, StyledExt as _, Transition};
use gpui::component::{
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    tooltip::Tooltip,
    Icon, Sizable as _,
};
use gpui::prelude::FluentBuilder as _;

use gpui::{
    canvas, div, img, point, relative, Animation, AnimationExt as _, AnyElement, Bounds, BoxShadow,
    Context, DispatchPhase, Entity, FontFeatures, FontWeight, Hitbox, HitboxBehavior, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent, MouseExitEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement as _, Path, PathBuilder, Pixels, Point,
    StatefulInteractiveElement as _, StyleRefinement, Styled as _, StyledImage as _, Subscription,
    WeakEntity, Window,
};
use reyalpcisum_core::library::queue::RepeatMode;
use reyalpcisum_core::player::controller::PlayerControllerCommand;
use reyalpcisum_core::player::model::LyricState;

use super::component::text::{measure_text_width, TextWidthMemo};
use super::metrics as m;
use super::motion::motion;
use super::volume::{ratio_from_y, VolumeDragSource, VolumeState};
use super::{
    metrics,
    state::{
        format_duration, ArtistRef, HeartbeatState, ProgressState, SharedState, View,
    },
    window_rounding,
};
use gpui::px;

/// 播放条采用紧凑控件（仅保留封面、缩小按钮）的窗口上限。
const PLAYER_COMPACT_MAX_WIDTH: f32 = m::BREAKPOINT_PLAYER_COMPACT;
/// 按钮被卡片完全遮挡、文本开始收窄的窗口宽度。
const PLAYER_CARD_FAVORITE_MIN_WIDTH: f32 = 1080.0;
/// 按钮固定并开始被卡片逐渐遮挡的窗口宽度。
const PLAYER_CARD_FULL_MIN_WIDTH: f32 = 1200.0;
/// 歌曲封面固定为 49×49 正方形，紧凑与否保持一致。
const PLAYER_CARD_ARTWORK_SIZE: f32 = 49.0;
/// 紧凑档播放条控件的统一高度；歌曲卡片上下边缘与这些容器对齐。
const PLAYER_COMPACT_CONTROL_HEIGHT: f32 = 58.0;
/// 紧凑档歌曲卡片为正方形，宽高与紧凑控件同高：49px 封面 + 上下左右各 4.5px 内边距。
const PLAYER_CARD_COMPACT_WIDTH: f32 = PLAYER_COMPACT_CONTROL_HEIGHT;
const PLAYER_CARD_COMPACT_PADDING: f32 =
    (PLAYER_CARD_COMPACT_WIDTH - PLAYER_CARD_ARTWORK_SIZE) / 2.0;
/// 播放条控件的宽度跟随系数：<=960 保持紧凑档尺寸，>=1240 保持宽档尺寸，
/// 中间随窗口宽度线性变化，不再依赖时间动画。
fn player_bar_control_scale(viewport_width: f32) -> f32 {
    ((viewport_width - PLAYER_COMPACT_MAX_WIDTH)
        / (PLAYER_WIDE_MIN_WIDTH - PLAYER_COMPACT_MAX_WIDTH))
        .clamp(0.0, 1.0)
}

/// 心动/喜欢按钮的固定宽高与间距。
const PLAYER_CARD_ACTION_SIZE: f32 = 29.0;
const PLAYER_CARD_ACTION_GAP: f32 = 2.0;
/// 播放条展示队列等完整控件的最小窗口宽度。
const PLAYER_WIDE_MIN_WIDTH: f32 = 1240.0;

/// 歌曲信息卡片随窗口宽度收窄的四阶段：
/// 完整 → 按钮固定并被容器逐渐遮挡 → 仅文本 → 仅封面。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlayerCardStage {
    Full,
    ActionsClipped,
    ArtworkText,
    Compact,
}

/// 在紧凑档与展开档之间插值卡片尺寸；目标值仍由四阶段断点决定。
fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

/// 歌曲卡片不含心动/喜欢按钮时的目标宽度。
///
/// 随窗口收窄单调不增：宽档（>=1240）在 1:2 分配基础上将完整卡片宽度上限
/// 提高 25%；在按钮仍可能显示的区间（1080..1240）保持宽档边缘的文本宽度，
/// 优先隐藏按钮而不是先省略歌曲名；两个按钮都隐藏后（<1080）才逐步收窄文本。
/// 控件隐藏释放的宽度交给进度条，卡片不再反向变宽，避免歌曲名从省略号重新
/// 变回完整显示。
fn player_card_base_width(viewport_width: f32) -> f32 {
    // 宽档固定控件占用：左右内边距 20 + 6 个间距 48 + 传输组 228
    // + 随机/循环/桌面歌词 172.8 + 右侧音量/队列/展开 188.8。
    const WIDE_FIXED_WIDTH: f32 = 657.6;
    const CARD_BASIS: f32 = 31.0;
    const FULL_ACTIONS_WIDTH: f32 = 2.0 * PLAYER_CARD_ACTION_SIZE + PLAYER_CARD_ACTION_GAP;
    const CARD_MIN_WIDTH: f32 = 145.0;
    const WIDE_CARD_WIDTH_SCALE: f32 = 1.25;

    let wide_base = |width: f32| {
        CARD_BASIS + (width - WIDE_FIXED_WIDTH - CARD_BASIS) / 3.0 - FULL_ACTIONS_WIDTH
    };
    // 到达宽档上限后卡片宽度固定，继续拉宽窗口只让进度条增长；
    // 上限按完整卡片宽度（含按钮区）在 1:2 分配结果上放大 25%。
    let capped_base = (wide_base(PLAYER_WIDE_MIN_WIDTH) + FULL_ACTIONS_WIDTH)
        * WIDE_CARD_WIDTH_SCALE
        - FULL_ACTIONS_WIDTH;
    if viewport_width >= PLAYER_CARD_FAVORITE_MIN_WIDTH {
        // 宽档及以上卡片保持上限宽度；按钮尚未完全遮挡的区间文本宽度也不变。
        capped_base
    } else if viewport_width > PLAYER_COMPACT_MAX_WIDTH {
        // 两个按钮都隐藏后再随窗口收窄文本宽度。
        let t = (viewport_width - PLAYER_COMPACT_MAX_WIDTH)
            / (PLAYER_CARD_FAVORITE_MIN_WIDTH - PLAYER_COMPACT_MAX_WIDTH);
        lerp(CARD_MIN_WIDTH, capped_base, t.clamp(0.0, 1.0))
    } else {
        CARD_MIN_WIDTH
    }
}

impl PlayerCardStage {
    fn from_viewport_width(width: f32) -> Self {
        if width <= PLAYER_COMPACT_MAX_WIDTH {
            Self::Compact
        } else if width < PLAYER_CARD_FAVORITE_MIN_WIDTH {
            Self::ArtworkText
        } else if width < PLAYER_CARD_FULL_MIN_WIDTH {
            Self::ActionsClipped
        } else {
            Self::Full
        }
    }

    fn shows_text(self) -> bool {
        !matches!(self, Self::Compact)
    }
}

/// 心动/喜欢按钮的完整布局宽度（按钮本身始终按固定尺寸排布，不做缩放动画）。
fn player_card_actions_natural_width(has_track: bool, has_song: bool) -> f32 {
    let buttons = (has_track as u8 + has_song as u8) as f32 * PLAYER_CARD_ACTION_SIZE;
    let gap = if has_track && has_song {
        PLAYER_CARD_ACTION_GAP
    } else {
        0.0
    };
    buttons + gap
}

/// 卡片中按钮可见区域的宽度：>=1240 固定为完整宽度，1080..1240 随窗口收窄线性缩小，
/// 由卡片 `overflow_hidden` 从右侧逐个遮挡按钮（可出现只露出一半按钮）。
fn player_card_actions_visible_width(viewport_width: f32, has_track: bool, has_song: bool) -> f32 {
    let natural = player_card_actions_natural_width(has_track, has_song);
    if natural <= 0.0 || viewport_width >= PLAYER_WIDE_MIN_WIDTH {
        natural
    } else if viewport_width <= PLAYER_CARD_FAVORITE_MIN_WIDTH {
        0.0
    } else {
        let t = (viewport_width - PLAYER_CARD_FAVORITE_MIN_WIDTH)
            / (PLAYER_WIDE_MIN_WIDTH - PLAYER_CARD_FAVORITE_MIN_WIDTH);
        natural * t.clamp(0.0, 1.0)
    }
}

/// 音量图标四级：0 静音、1..=33 低、34..=66 中、67..=100 高。
/// 播放条的水杯与沉浸页共用，保证同一个音量在两处显示相同状态。
pub(super) fn volume_icon(volume: u32) -> IconName {
    match volume.min(100) {
        0 => IconName::VolumeX,
        1..=33 => IconName::Volume,
        34..=66 => IconName::Volume1,
        _ => IconName::Volume2,
    }
}

/// `state::format_duration` pads minutes to two digits; the HTML footer shows `1:15`.
pub(super) fn clock(duration: Duration) -> String {
    let padded = format_duration(duration);
    padded
        .strip_prefix('0')
        .filter(|rest| rest.starts_with(':'))
        .unwrap_or(&padded)
        .to_string()
}

/// 播放条与沉浸页左右跳转按钮共用的步长。
pub(super) const TRANSPORT_SEEK_STEP: Duration = Duration::from_secs(10);

/// 时间文本使用等宽数字，避免 `1:09 → 1:10` 时整行抖动。
fn tabular_figures() -> FontFeatures {
    static FEATURES: std::sync::OnceLock<FontFeatures> = std::sync::OnceLock::new();
    FEATURES
        .get_or_init(|| FontFeatures(Arc::new(vec![("tnum".to_string(), 1)])))
        .clone()
}

/// 播放条进度条与时间：单独 Entity，让 20Hz 进度只重绘这一小块。
/// 父视图只传入布局尺寸，不在自己的 render 里读取进度。
pub(super) struct PlayerProgressView {
    shared: Entity<SharedState>,
    progress: Entity<ProgressState>,
    /// 缓存子视图不会因“读取的普通 Entity” notify 而失效，必须显式观察。
    _progress_subscription: Subscription,
    _shared_subscription: Subscription,
    control_height: f32,
    time_width: f32,
    time_padding: f32,
    time_font_size: f32,
    /// 指针悬停在进度条上的连续比例；`None` 表示不在条上。
    hover: Option<f32>,
    /// 右端时间在“总时长 / 剩余时间”之间切换。
    show_remaining: bool,
    /// 沉浸页展开时播放条透明，不注册悬停监听。
    immersive: bool,
    /// 上一次渲染的进度目标；用于识别 seek / 循环这类大跳变。
    last_target_ratio: f32,
}

impl PlayerProgressView {
    pub(super) fn new(
        cx: &mut Context<Self>,
        shared: Entity<SharedState>,
        progress: Entity<ProgressState>,
    ) -> Self {
        let progress_subscription = cx.observe(&progress, |_, _, cx| cx.notify());
        let shared_subscription = cx.observe(&shared, |_, _, cx| cx.notify());
        Self {
            shared,
            progress,
            _progress_subscription: progress_subscription,
            _shared_subscription: shared_subscription,
            control_height: 64.0,
            time_width: 34.0,
            time_padding: 0.0,
            time_font_size: 10.0,
            hover: None,
            show_remaining: false,
            immersive: false,
            last_target_ratio: 0.0,
        }
    }

    /// 父布局变化时更新尺寸；不需要 notify，因为父视图本来就在重绘。
    pub(super) fn set_metrics(
        &mut self,
        control_height: f32,
        time_width: f32,
        time_padding: f32,
        time_font_size: f32,
    ) {
        self.control_height = control_height;
        self.time_width = time_width;
        self.time_padding = time_padding;
        self.time_font_size = time_font_size;
    }

    /// 沉浸页展开时播放条整体透明，悬停气泡也一并停用。
    pub(super) fn set_immersive(&mut self, immersive: bool, cx: &mut Context<Self>) {
        if self.immersive == immersive {
            return;
        }
        self.immersive = immersive;
        self.hover = None;
        cx.notify();
    }
}

/// 进度条容器的圆角；剩余段路径与容器共用同一个半径，切出的圆角才能完全重合。
const PLAYER_PROGRESS_RADIUS: f32 = 15.0;

impl gpui::Render for PlayerProgressView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 集中取值后立即释放 Entity 的读锁，后面 transition 需要可变 cx。
        let (position, duration, scrub, scrub_dragging) = {
            let progress = self.progress.read(cx);
            let shared = self.shared.read(cx);
            (
                progress.display_position(&shared),
                progress.duration(),
                shared.scrub_preview(),
                shared.scrub_dragging(),
            )
        };
        let progress = match scrub {
            Some((fraction, _)) => fraction as f64,
            None if duration.is_zero() => 0.0_f64,
            None => (position.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0),
        };
        let shown_position = scrub.map(|(_, target)| target).unwrap_or(position);
        let progress_ratio = progress as f32;

        // 与 20Hz 进度 tick 对齐的插值：拖动时零延迟；seek / 循环这种大跳变直接跳，
        // 否则 48ms 的反向扫动会比跳变本身更显眼。
        let jumped = (progress_ratio - self.last_target_ratio).abs() > 0.08;
        self.last_target_ratio = progress_ratio;
        let fill_motion = if scrub_dragging || jumped {
            Transition::new(Duration::ZERO)
        } else {
            Transition::new(Duration::from_millis(48)).easing(Easing::CubicBezier {
                x1: 0.25,
                y1: 0.1,
                x2: 0.25,
                y2: 1.0,
            })
        };
        let fill_ratio = transition(
            ("player-progress", "fill"),
            progress_ratio,
            fill_motion,
            window,
            cx,
        );

        let hover_entity = cx.entity().downgrade();
        let immersive = self.immersive;
        let bubble = if immersive || duration.is_zero() {
            None
        } else if scrub_dragging {
            scrub.map(|(fraction, target)| (fraction, target))
        } else {
            self.hover
                .map(|fraction| (fraction, duration.mul_f32(fraction)))
        };
        let total_label = if self.show_remaining {
            format!("-{}", clock(duration.saturating_sub(shown_position)))
        } else {
            clock(duration)
        };
        let time_width = self.time_width;
        let time_padding = self.time_padding;
        let time_font_size = metrics::text_px(self.time_font_size);

        div()
            .absolute()
            .inset_0()
            // 剩余段由 canvas 按容器圆角切出；不再叠一个固定圆角的色块，
            // 剩余宽度小于两倍圆角时也不会在右上角顶出方形缺口。
            .child(
                canvas(
                    move |_, _, _| {},
                    move |bounds, _, window, _| {
                        paint_player_progress(window, bounds, fill_ratio, PLAYER_PROGRESS_RADIUS);
                        if !immersive {
                            register_progress_hover(window, &hover_entity, bounds);
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .font_features(tabular_figures())
                    .when(scrub_dragging, |el| el.opacity(0.4))
                    .child(
                        div()
                            .relative()
                            .w(px(time_width))
                            .flex_shrink_0()
                            .pl(px(time_padding))
                            .text_size(time_font_size)
                            .text_color(metrics::text())
                            .child(clock(shown_position)),
                    )
                    .child(
                        div()
                            .ml_auto()
                            .w(px(time_width))
                            .flex_shrink_0()
                            .pr(px(time_padding))
                            .flex()
                            .items_center()
                            .justify_end()
                            .text_size(time_font_size)
                            .text_color(metrics::text())
                            .child(
                                div()
                                    .id("player-progress-total")
                                    .cursor_pointer()
                                    // 只让时间文本吞掉鼠标命中，保留其余区域可拖动。
                                    .occlude()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_remaining = !this.show_remaining;
                                        cx.notify();
                                    }))
                                    .child(total_label),
                            ),
                    ),
            )
            .when_some(bubble, |el, (fraction, target)| {
                el.child(
                    div()
                        .absolute()
                        .top(px(-28.0))
                        .left(relative(fraction))
                        .ml(px(-26.0))
                        .w(px(52.0))
                        .h(px(22.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(metrics::cover_white())
                        .shadow(vec![BoxShadow {
                            color: metrics::alpha(0x00000024),
                            offset: point(px(0.0), px(4.0)),
                            blur_radius: px(12.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .text_size(metrics::text_px(11.0))
                        .font_weight(FontWeight(600.0))
                        .font_features(tabular_figures())
                        .text_color(metrics::color(0x1D1D1F))
                        .child(clock(target)),
                )
            })
    }
}

/// 播放条音量杯：独立 Entity，拖动/回传只重绘这一小块。
///
/// 父视图只负责布局位置与展开状态；连续比例、节流提交、过期回传
/// 全部由 `VolumeState` 与这里自己处理。
pub(super) struct VolumeControlView {
    shared: Entity<SharedState>,
    volume: Entity<VolumeState>,
    /// 缓存子视图不会因“读取的普通 Entity” notify 而失效，必须显式观察。
    _volume_subscription: Subscription,
    _shared_subscription: Subscription,
    icon_width: f32,
    control_height: f32,
    /// 沉浸页完全展开时播放条是透明的，不注册指针监听，避免抢同一次拖拽。
    immersive: bool,
}

impl VolumeControlView {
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
            icon_width: 57.6,
            control_height: 64.0,
            immersive: false,
        }
    }

    /// 父布局变化时同步尺寸；只有真正变化才通知，避免无意义重绘。
    pub(super) fn set_layout(
        &mut self,
        icon_width: f32,
        control_height: f32,
        immersive: bool,
        cx: &mut Context<Self>,
    ) {
        if self.icon_width == icon_width
            && self.control_height == control_height
            && self.immersive == immersive
        {
            return;
        }
        self.icon_width = icon_width;
        self.control_height = control_height;
        self.immersive = immersive;
        cx.notify();
    }
}

impl gpui::Render for VolumeControlView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.volume.read(cx);
        let ratio = state.ratio();
        let percent = state.percent();
        let dragging = state.dragging();
        let expanded = self.shared.read(cx).volume_expanded();

        // 与参考 HTML 一致：水位 240ms、杯子升降 380ms，统一 cubic-bezier(.25,.1,.25,1)。
        let cup_ease = Easing::CubicBezier {
            x1: 0.25,
            y1: 0.1,
            x2: 0.25,
            y2: 1.0,
        };
        let cup_expansion = transition(
            ("player-volume", "expansion"),
            if expanded { 1.0_f32 } else { 0.0 },
            Transition::new(Duration::from_millis(380)).easing(cup_ease.clone()),
            window,
            cx,
        );
        // 拖拽时直接跟手；静止时才让水位做缓动，避免松手后回跳。
        let level_motion = if dragging {
            Transition::new(Duration::ZERO)
        } else {
            Transition::new(Duration::from_millis(240)).easing(cup_ease)
        };
        let fill_ratio = transition(("player-volume", "level"), ratio, level_motion, window, cx);

        let icon_size = 16.0;
        let icon_bottom = (self.control_height - icon_size) / 2.0;
        let cup_height = self.control_height + (180.0 - self.control_height) * cup_expansion;
        let cup_radius = 15.0 + cup_expansion;
        let empty_height = (cup_height * (1.0 - fill_ratio)).max(0.0);
        let fill_height = (cup_height - empty_height).max(0.0);
        let icon_top = cup_height - icon_bottom - icon_size;
        let volume_t = hover_progress("player-volume", 260, window, cx);
        let transparent = metrics::alpha(0x00000000);
        let transform = self.volume.clone();
        let shared = self.shared.clone();
        let immersive = self.immersive;

        div().relative().size_full().child(
            Button::new("player-volume")
                .custom(hover_variant(
                    volume_t,
                    transparent,
                    transparent,
                    metrics::player_control(),
                    metrics::player_control(),
                    transparent,
                    cx,
                ))
                .child(
                    div()
                        .relative()
                        .size_full()
                        // 杯壁与水位由 canvas 按同一个圆角形状切分绘制：
                        // 两段各自的外轮廓只被抗锯齿裁剪一次，不会叠出暗边。
                        .child(
                            canvas(
                                move |bounds, window, _| {
                                    window.insert_hitbox(bounds, HitboxBehavior::Normal)
                                },
                                move |bounds, hitbox, window, _| {
                                    paint_volume_cup(window, bounds, fill_ratio, cup_radius);
                                    // 沉浸页展开时由按下处理拒绝开始拖拽；
                                    // 监听始终注册，避免中途展开时丢掉 MouseUp。
                                    register_volume_control_pointer(
                                        window, &transform, &shared, immersive, &hitbox,
                                    );
                                },
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .child(
                            // 水位以下：浅色水面上的图标用深色描绘。
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(px(fill_height))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .right_0()
                                        .bottom(px(icon_bottom))
                                        .flex()
                                        .justify_center()
                                        .child(
                                            Icon::new(volume_icon(percent))
                                                .with_size(px(icon_size))
                                                .text_color(metrics::player_control()),
                                        ),
                                ),
                        )
                        .child(
                            // 水位以上：深色杯壁上的图标用白色描绘。
                            div()
                                .absolute()
                                .left_0()
                                .right_0()
                                .top_0()
                                .h(px(empty_height))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .right_0()
                                        .top(px(icon_top))
                                        .flex()
                                        .justify_center()
                                        .child(
                                            Icon::new(volume_icon(percent))
                                                .with_size(px(icon_size))
                                                .text_color(metrics::cover_white()),
                                        ),
                                ),
                        ),
                )
                // 展开后不再显示 "Volume" 文本提示，避免遮挡长杯体。
                .when(!expanded, |button| {
                    button.tooltip(t!("player.volume", volume = percent))
                })
                .accessibility_label(t!("player.volume", volume = percent))
                .absolute()
                .left_0()
                .bottom_0()
                .w(px(self.icon_width))
                .h(px(cup_height))
                .min_w(px(self.icon_width))
                .p(px(0.0))
                .rounded(px(cup_radius))
                // 展开后杯体高出播放条，需要自己遮挡背景内容。
                .occlude()
                .on_mouse_down_out(cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                    if !this.shared.read(cx).volume_expanded() {
                        return;
                    }
                    this.shared.update(cx, |shared, cx| {
                        shared.set_volume_expanded(false);
                        cx.notify();
                    });
                }))
                .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                    let step = if event.keystroke.modifiers.shift {
                        10
                    } else {
                        2
                    };
                    match event.keystroke.key.as_str() {
                        "enter" | "space" => {
                            cx.stop_propagation();
                            let expanded = this.shared.read(cx).volume_expanded();
                            this.shared.update(cx, |shared, cx| {
                                shared.set_volume_expanded(!expanded);
                                cx.notify();
                            });
                        }
                        "up" | "right" => {
                            cx.stop_propagation();
                            let current = this.volume.read(cx).percent();
                            this.volume.update(cx, |state, cx| {
                                state.adjust(current.saturating_add(step).min(100), cx)
                            });
                        }
                        "down" | "left" => {
                            cx.stop_propagation();
                            let current = this.volume.read(cx).percent();
                            this.volume.update(cx, |state, cx| {
                                state.adjust(current.saturating_sub(step), cx)
                            });
                        }
                        "home" => {
                            cx.stop_propagation();
                            this.volume.update(cx, |state, cx| state.adjust(0, cx));
                        }
                        "end" => {
                            cx.stop_propagation();
                            this.volume.update(cx, |state, cx| state.adjust(100, cx));
                        }
                        _ => {}
                    }
                })),
        )
    }
}

/// 已喜欢状态用的实心爱心；形状与内置的 Heart 图标一致。
/// 播放条与沉浸页共用，避免两处视觉不一致。
pub(super) const FILLED_HEART_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M2 9.5a5.5 5.5 0 0 1 9.591-3.676.56.56 0 0 0 .818 0A5.49 5.49 0 0 1 22 9.5c0 2.29-1.5 4-3 5.5l-5.492 5.313a2 2 0 0 1-3 .019L5 15c-1.5-1.5-3-3.2-3-5.5" fill="currentColor"/></svg>"#;

/// 播放条每个控件用自身 id 读取悬停进度，避免多个按钮共用同一状态。
fn hover_progress<V>(key: &str, ms: u64, window: &mut Window, cx: &mut Context<V>) -> f32 {
    let hovered = super::motion::hovered_page(key);
    transition(
        format!("player-hover-{key}"),
        if hovered { 1.0_f32 } else { 0.0 },
        motion(ms),
        window,
        cx,
    )
}

/// 播放条与沉浸页共用的循环模式三态：循环播放 → 单曲循环 → 顺序播放。
/// 随机播放是独立开关，不参与这里的循环轮换。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LoopMode {
    All,
    One,
    Sequential,
}

impl LoopMode {
    pub(super) fn from_repeat(repeat: RepeatMode) -> Self {
        match repeat {
            RepeatMode::All => Self::All,
            RepeatMode::One => Self::One,
            RepeatMode::None => Self::Sequential,
        }
    }

    pub(super) fn next(self) -> Self {
        match self {
            Self::All => Self::One,
            Self::One => Self::Sequential,
            Self::Sequential => Self::All,
        }
    }

    pub(super) fn repeat(self) -> RepeatMode {
        match self {
            Self::All => RepeatMode::All,
            Self::One => RepeatMode::One,
            Self::Sequential => RepeatMode::None,
        }
    }

    pub(super) fn icon(self) -> IconName {
        match self {
            Self::All => IconName::Repeat,
            Self::One => IconName::Repeat1,
            Self::Sequential => IconName::ListOrdered,
        }
    }

    /// tooltip 与 accessibility label 共用当前模式名；沉浸页也复用这段文案。
    pub(super) fn label(self) -> String {
        match self {
            Self::All => t!("player.mode_repeat_all").to_string(),
            Self::One => t!("player.mode_repeat_one").to_string(),
            Self::Sequential => t!("player.mode_sequential").to_string(),
        }
    }
}

/// 随机按钮的 tooltip / accessibility label 同时说明当前可执行的动作。
pub(super) fn shuffle_mode_label(shuffle: bool) -> String {
    if shuffle {
        t!("player.mode_shuffle_off").to_string()
    } else {
        t!("player.mode_shuffle").to_string()
    }
}

/// 随机按钮只切换随机状态，不触碰循环模式。
pub(super) fn toggle_shuffle_command(current: bool) -> PlayerControllerCommand {
    PlayerControllerCommand::SetShuffle { enabled: !current }
}

/// 循环按钮只推进循环模式，不触碰随机状态。
pub(super) fn cycle_loop_command(current: RepeatMode) -> PlayerControllerCommand {
    PlayerControllerCommand::SetRepeat {
        mode: LoopMode::from_repeat(current).next().repeat(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ToggleButtonPalette {
    background: Hsla,
    background_hover: Hsla,
    background_active: Hsla,
    foreground: Hsla,
    foreground_hover: Hsla,
}

/// 随机与桌面歌词等开关按钮共用的主题感知配色。
///
/// 激活态以随机按钮的实心强调蓝为准，避免暗色主题下白图标落在浅蓝上。
fn toggle_button_palette(active: bool) -> ToggleButtonPalette {
    if active {
        ToggleButtonPalette {
            background: metrics::button_accent_background(),
            background_hover: metrics::button_accent_background_hover(),
            background_active: metrics::button_accent_background_active(),
            foreground: metrics::primary_foreground(),
            foreground_hover: metrics::primary_foreground(),
        }
    } else {
        ToggleButtonPalette {
            background: metrics::surface_control(),
            background_hover: metrics::player_surface_hover(),
            background_active: metrics::active_black(),
            foreground: metrics::player_control(),
            foreground_hover: metrics::text(),
        }
    }
}

/// 当前播放条标题与艺人的单条宽度记忆，仅保留最近一次文本指纹与宽度。
#[derive(Default)]
pub(crate) struct PlayerTextWidths {
    title: TextWidthMemo,
    artist: TextWidthMemo,
}

impl PlayerTextWidths {
    fn resolve(&mut self, title: &str, artist: &str, window: &Window) -> (Pixels, Pixels) {
        let title_width = self.title.resolve(title, || {
            measure_text_width(
                title,
                metrics::text_px(12.0),
                FontWeight(670.0),
                window,
            )
        });
        let artist_width = self.artist.resolve(artist, || {
            measure_text_width(
                artist,
                metrics::text_px(10.0),
                FontWeight::NORMAL,
                window,
            )
        });
        (title_width, artist_width)
    }
}

/// 试听文字：不铺容器背景，只用蓝色文字提示当前为试听片段。
fn trial_badge() -> impl IntoElement {
    div()
        .flex_none()
        .text_size(metrics::text_px(9.0))
        .font_weight(FontWeight(600.0))
        .text_color(metrics::blue())
        .child(t!("player.trial"))
}

/// ButtonCustomVariant 的 hover 层会覆盖 color，因此两层都写同一个插值结果。
fn hover_variant(
    t: f32,
    bg: Hsla,
    bg_hover: Hsla,
    fg: Hsla,
    fg_hover: Hsla,
    active: Hsla,
    cx: &mut gpui::App,
) -> ButtonCustomVariant {
    let bg = metrics::mix(bg, bg_hover, t);
    ButtonCustomVariant::new(cx)
        .color(bg)
        .hover(bg)
        .foreground(metrics::mix(fg, fg_hover, t))
        .active(active)
}

/// 打开沉浸页或桌面歌词时是否自动强制重拉一次失败歌词。
///
/// 仅当前歌曲处于 `Failed` 时触发；同一 UI 进程内同一 `song_id` 最多一次。
/// `Empty` 走按需加载，`Loading`、`Ready` 都不自动重试，避免无条件渲染路径反复发命令。
fn auto_reload_lyric_on_open(
    song_id: Option<u64>,
    lyric_state: &LyricState,
    attempted: &mut HashSet<u64>,
) -> Option<u64> {
    if !matches!(lyric_state, LyricState::Failed(_)) {
        return None;
    }
    let song_id = song_id?;
    attempted.insert(song_id).then_some(song_id)
}

/// 打开歌词展示入口时的按需加载决策。
///
/// `Empty`（应用重启后尚未加载或尚未请求）走普通加载并允许命中缓存；
/// `Failed` 保持每首歌最多一次强制重试；`Loading` / `Ready` 不重复发送。
pub(crate) fn auto_load_lyric_on_open(
    song_id: Option<u64>,
    lyric_state: &LyricState,
    attempted: &mut HashSet<u64>,
) -> Option<(u64, bool)> {
    let song_id = song_id?;
    match lyric_state {
        LyricState::Empty => Some((song_id, false)),
        LyricState::Failed(_) => {
            auto_reload_lyric_on_open(Some(song_id), lyric_state, attempted).map(|id| (id, true))
        }
        LyricState::Loading | LyricState::Ready(_) => None,
    }
}

impl super::AppShell {
    /// 打开沉浸页：切到歌词覆盖层；`Empty` 按需加载缓存，失败歌词每首歌最多重拉一次。
    pub(super) fn open_immersive_lyrics(&mut self, cx: &mut Context<Self>) {
        let (song_id, lyric_state) = {
            let shared = self.shared.read(cx);
            let player = shared.player();
            (player.song_id(), player.lyric_state().clone())
        };
        self.shared.update(cx, |shared, cx| {
            shared.set_show_lyrics(true);
            cx.notify();
        });
        if let Some((song_id, force)) =
            auto_load_lyric_on_open(song_id, &lyric_state, &mut self.auto_reload_lyric_attempted)
        {
            self.send_command(PlayerControllerCommand::ReloadLyric { song_id, force });
        }
        cx.notify();
    }

    /// 进度条按下/拖动：只更新预览，不改播放位置。
    pub(super) fn update_scrub(&self, fraction: f32, cx: &mut Context<Self>) {
        let duration = self.progress.read(cx).duration();
        if duration.is_zero() {
            return;
        }
        let fraction = fraction.clamp(0.0, 1.0);
        self.shared.update(cx, |shared, cx| {
            shared.set_scrub_preview(Some((fraction, duration.mul_f32(fraction))));
            shared.set_scrub_dragging(true);
            cx.notify();
        });
        if reyalpcisum_desktop_lyrics::enabled() {
            self.host.wake_osd();
        }
    }

    /// 松手：只在这里真正 seek，拖动过程不发命令。
    pub(super) fn finish_scrub(&self, cx: &mut Context<Self>) {
        let target = {
            let shared = self.shared.read(cx);
            if !shared.scrub_dragging() {
                return;
            }
            shared.scrub_preview().map(|(_, target)| target)
        };
        self.shared.update(cx, |shared, cx| {
            shared.set_scrub_dragging(false);
            cx.notify();
        });
        if let Some(position) = target {
            self.send_command(PlayerControllerCommand::Seek { position });
        }
    }

    pub(super) fn render_player_bar(
        &self,
        layout: &metrics::Layout,
        immersive: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let player = self.shared.read(cx).player().clone();
        let has_track = player.track().is_some();
        let has_song = player.song_id().is_some();
        let playing = has_track && player.state().is_playing();
        let favorite = self.liked.current_favorite();
        // 切歌期间 `track` 会短暂保留上一首；详情未到前不要把旧曲目标成试听。
        let trial = player.trial() && player.song_id() == player.track().map(|track| track.id());
        let shuffle = player.shuffle();
        let repeat = player.repeat();

        // 进度条与时间由 PlayerProgressView 独立渲染，
        // 20Hz 进度不会让这里连同标题栏、侧栏和当前页面一起重建。

        let title = player
            .track()
            .map(|track| track.title().to_string())
            .unwrap_or_else(|| t!("player.nothing_playing").to_string());
        let artist = player
            .track()
            .map(|track| track.artist().to_string())
            .unwrap_or_else(|| t!("player.start_hint").to_string());
        let artist_id = player.track().and_then(|track| track.artist_id());
        let monogram = player
            .track()
            .and_then(|track| track.title().chars().next())
            .unwrap_or('?')
            .to_string();
        let player_width = layout.viewport_width;
        // 歌曲卡片四阶段：>=1200 完整（封面/歌曲名/作者/心动/喜欢）；
        // 1080..1240 两个按钮固定在布局中，随卡片收窄被容器逐渐遮挡；
        // 960..1080 仅保留封面/文本；<=960 仅保留封面。
        // 进度、传输与开关的紧凑/宽档仍按原阈值切换，宽档再显示队列。
        let card_stage = PlayerCardStage::from_viewport_width(player_width);
        // 卡片文字与卡片宽度在紧凑档切换时走过渡，避免跨断点时瞬间跳变。
        let card_reveal = transition(
            ("player-card-reveal", "value"),
            if card_stage.shows_text() {
                1.0_f32
            } else {
                0.0_f32
            },
            motion(240),
            window,
            cx,
        );
        // 进度条与播放控制器直接跟随窗口宽度缩放（960..1240 区间），不驱动时间动画。
        let control_scale = player_bar_control_scale(player_width);
        let icon_width = lerp(52.2, 57.6, control_scale);
        // 三个区域等分播放条剩余空间，进度条只保留最小可读宽度。
        let progress_min_width = lerp(68.0, 140.0, control_scale);
        // 开关按钮宽高比固定 0.9 : 1（58 × 64，紧凑模式 52.2 × 58）。
        let lyrics_switch_width = icon_width;
        // 封面在紧凑/展开档都保持 49×49 正方形。
        let artwork_width = PLAYER_CARD_ARTWORK_SIZE;
        let artwork_height = PLAYER_CARD_ARTWORK_SIZE;

        let artwork: AnyElement = match player
            .track()
            .and_then(|track| track.art_url().map(|url| (track.id(), url.to_string())))
        {
            Some((id, url)) => img(crate::image_url::row(url))
                .image_cache(&self.images)
                .id(("player-artwork", id))
                .flex_none()
                .w(px(artwork_width))
                .h(px(artwork_height))
                .rounded(m::radius_md())
                .object_fit(ObjectFit::Cover)
                .with_fallback(move || {
                    div()
                        .flex_none()
                        .w(px(artwork_width))
                        .h(px(artwork_height))
                        .rounded(m::radius_md())
                        .bg(metrics::dark_surface())
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(metrics::text_px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(metrics::surface_raised())
                        .child(monogram.clone())
                        .into_any_element()
                })
                .into_any_element(),
            // 有歌曲但没有封面时退回首字母；完全没有歌曲时用中性音符占位。
            None if has_track => div()
                .flex_none()
                .w(px(artwork_width))
                .h(px(artwork_height))
                .rounded(m::radius_md())
                .bg(metrics::dark_surface())
                .flex()
                .items_center()
                .justify_center()
                .text_size(metrics::text_px(12.0))
                .font_weight(FontWeight::BOLD)
                .text_color(metrics::surface_raised())
                .child(monogram)
                .into_any_element(),
            None => div()
                .flex_none()
                .w(px(artwork_width))
                .h(px(artwork_height))
                .rounded(m::radius_md())
                .bg(metrics::dark_surface())
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::Music2)
                        .with_size(px(18.0))
                        .text_color(metrics::muted()),
                )
                .into_any_element(),
        };
        // 封面热区仅限 49×49 封面本身；有艺人 ID 时与艺人名称跳转同一详情页。
        let artwork = div()
            .id("player-artwork-link")
            .flex_none()
            .w(px(artwork_width))
            .h(px(artwork_height))
            .when_some(artist_id, |el, id| {
                let click_name = artist.clone();
                el.cursor_pointer()
                    .active(|style| style.opacity(0.7))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.go_to_artist(
                            ArtistRef {
                                id,
                                name: click_name.clone(),
                                avatar_url: String::new(),
                            },
                            cx,
                        );
                    }))
            })
            .child(artwork);

        // 参考稿：transport 组 180ms，其余 player-button / expand 260ms，
        // 收藏当前歌曲 220ms；每个按钮按自己的 id 读取独立悬停进度。
        let transparent = metrics::alpha(0x00000000);
        let prev_t = hover_progress("player-previous", 180, window, cx);
        let seek_back_t = hover_progress("player-seek-back", 180, window, cx);
        let play_t = hover_progress("player-play", 180, window, cx);
        let next_t = hover_progress("player-next", 180, window, cx);
        let seek_forward_t = hover_progress("player-seek-forward", 180, window, cx);
        let shuffle_t = hover_progress("player-shuffle", 260, window, cx);
        let loop_mode_t = hover_progress("player-loop-mode", 260, window, cx);
        let queue_t = hover_progress("player-queue", 260, window, cx);
        let desktop_lyrics_t = hover_progress("player-desktop-lyrics", 260, window, cx);
        let desktop_lyrics_active = self.shared.read(cx).osd_enabled();
        let expand_t = hover_progress("player-expand", 260, window, cx);
        let favorite_t = hover_progress("player-favorite", 220, window, cx);
        let heartbeat_t = hover_progress("player-heartbeat", 260, window, cx);
        let heartbeat_active = self.heartbeat.state == HeartbeatState::On;
        let heartbeat_pending = self.heartbeat.state == HeartbeatState::Pending;
        let heartbeat_base_fg = if heartbeat_active || heartbeat_pending {
            metrics::blue()
        } else {
            metrics::player_control()
        };
        let heartbeat_fg = metrics::mix(heartbeat_base_fg, metrics::blue(), heartbeat_t);
        let heartbeat_bg = if heartbeat_active || heartbeat_pending {
            metrics::blue_soft()
        } else {
            metrics::surface_control()
        };
        let heartbeat_icon = Icon::new(IconName::Sparkles)
            .with_size(px(15.0))
            .text_color(heartbeat_fg);
        // 待切换态接近已开启：图标做轻微呼吸，等待请求返回。
        let heartbeat_icon: AnyElement = if heartbeat_pending {
            div()
                .child(heartbeat_icon)
                .with_animation(
                    "player-heartbeat-pending",
                    Animation::new(Duration::from_millis(1200)).repeat(),
                    |el, t| el.opacity(0.7 + 0.3 * (t * std::f32::consts::PI).sin()),
                )
                .into_any_element()
        } else {
            heartbeat_icon.into_any_element()
        };
        let heartbeat_label = match self.heartbeat.state {
            HeartbeatState::Off => t!("player.heartbeat_enable"),
            HeartbeatState::Pending => t!("player.heartbeat_pending"),
            HeartbeatState::On => t!("player.heartbeat_disable"),
        }
        .to_string();
        let loop_mode = LoopMode::from_repeat(repeat);
        let loop_mode_label = loop_mode.label();
        let shuffle_label = shuffle_mode_label(shuffle);
        let shuffle_palette = toggle_button_palette(shuffle);
        let desktop_lyrics_palette = toggle_button_palette(desktop_lyrics_active);
        let desktop_lyrics_fg = if desktop_lyrics_active {
            metrics::primary_foreground()
        } else {
            metrics::player_control()
        };
        let desktop_lyrics_fg_hover = if desktop_lyrics_active {
            metrics::primary_foreground()
        } else {
            metrics::blue()
        };
        let favorite_base_fg = if favorite {
            metrics::blue()
        } else {
            metrics::muted()
        };
        let favorite_fg = metrics::mix(favorite_base_fg, metrics::blue(), favorite_t);
        let favorite_icon = if favorite {
            Icon::new(IconName::Heart).data(FILLED_HEART_SVG)
        } else {
            Icon::new(IconName::Heart)
        };

        // 播放条高度只随窗口高度变化（低于阈值后线性缩小），不随窗口宽度变化。
        let bar_height = layout.player_bar_height;
        let control_height = lerp(PLAYER_COMPACT_CONTROL_HEIGHT, 64.0, control_scale);
        let bar_py = ((bar_height - control_height) / 2.0).max(0.0);
        // 音量杯的展开动画与指针/键盘监听都在 VolumeControlView 内部；
        // 父视图只同步布局尺寸与低频的沉浸页开关。
        self.volume_control.update(cx, |view, cx| {
            view.set_layout(icon_width, control_height, immersive, cx);
        });
        // 播放控制组 5 个按钮的宽度比：1 : 2 : 3 : 2 : 1，基础宽度随窗口线性缩放。
        let transport_unit = lerp(18.0, 24.0, control_scale);
        let transport_seek_width = transport_unit;
        let transport_side_width = transport_unit * 2.0;
        let transport_play_width = transport_unit * 3.0;
        let transport_surface = |width: f32, background: Hsla, button: Button| -> AnyElement {
            div()
                .w(px(width))
                .h(px(control_height))
                .rounded(m::radius_lg())
                .bg(background)
                .child(button)
                .into_any_element()
        };
        // 卡片高度与播放条控件保持同一高度，保证上下边缘水平对齐；封面在卡片内垂直居中。
        let now_playing_height = control_height;
        let now_playing_pl = lerp(PLAYER_CARD_COMPACT_PADDING, 7.0, card_reveal);
        let now_playing_pr = lerp(PLAYER_CARD_COMPACT_PADDING, 9.0, card_reveal);
        let now_playing_py = ((now_playing_height - PLAYER_CARD_ARTWORK_SIZE) / 2.0).max(0.0);
        // 卡片宽度显式给出：展开态 = 单调文本基宽 + 按钮可见区域宽度；
        // 按钮区收缩时卡片同步收窄，内部按钮保持固定尺寸，由 overflow_hidden 逐渐遮挡。
        let actions_visible_width =
            player_card_actions_visible_width(player_width, has_track, has_song);
        let expanded_card_width = player_card_base_width(player_width) + actions_visible_width;
        let card_width = lerp(PLAYER_CARD_COMPACT_WIDTH, expanded_card_width, card_reveal);
        // 文本区可用宽度 = 卡片内容宽度扣除封面、左右内边距与按钮可见区域。
        let text_available_width = (card_width
            - now_playing_pl
            - now_playing_pr
            - artwork_width
            - actions_visible_width
            - 11.0)
            .max(0.0);
        let (title_truncated, artist_truncated) = if card_reveal > 0.0 {
            let (title_width, artist_width) = self
                .player_text_widths
                .borrow_mut()
                .resolve(&title, &artist, window);
            (
                title_width > px(text_available_width),
                artist_width > px(text_available_width),
            )
        } else {
            (false, false)
        };
        let time_width = lerp(39.0, 59.0, control_scale);
        let time_padding = lerp(7.0, 13.0, control_scale);
        let time_font_size = lerp(9.0, 10.0, control_scale);
        self.player_progress.update(cx, |view, cx| {
            view.set_metrics(control_height, time_width, time_padding, time_font_size);
            view.set_immersive(immersive, cx);
        });

        div()
            .w_full()
            .h(px(bar_height))
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(lerp(7.0, 8.0, control_scale)))
            .px(px(lerp(6.0, 10.0, control_scale)))
            .py(px(bar_py))
            .bg(metrics::player_surface())
            // 沉浸页完全展开时整体透明：避免覆盖层圆角的抗锯齿叠在浅色播放条上。
            .when(immersive, |el| el.opacity(0.0))
            // GPUI 在子元素之后绘制父级边框，音量杯放大后会被顶边横线穿过；
            // 保留 1px 边框占位，但改为透明，再用首个子元素画这条细线。
            .border_t_1()
            .border_color(metrics::alpha(0x00000000))
            .when(!layout.fullscreen, |el| {
                el.rounded_bl(window_rounding::radius())
                    .rounded_br(window_rounding::radius())
            })
            .text_color(metrics::text())
            // 播放条浮在内容之上：遮挡背后列表行的点击。
            .occlude()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(1.0))
                    .bg(metrics::border_black()),
            )
            // Now playing
            .child(
                div()
                    .flex_none()
                    .w(px(card_width))
                    .h(px(now_playing_height))
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .pl(px(now_playing_pl))
                    .pr(px(now_playing_pr))
                    .py(px(now_playing_py))
                    .rounded(m::radius_lg())
                    .bg(metrics::surface_control())
                    .hover(|style| style.bg(metrics::surface_hover()))
                    .child(artwork)
                    .when(card_reveal > 0.0, |now_playing| {
                        now_playing
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .pl(px(11.0))
                                    .opacity(card_reveal)
                                    .v_flex()
                                    .items_start()
                                    .child(
                                        div()
                                            .id("player-title")
                                            .max_w_full()
                                            .truncate()
                                            .text_size(metrics::text_px(12.0))
                                            .font_weight(FontWeight(670.0))
                                            .text_color(metrics::text())
                                            .when_some(artist_id, |el, id| {
                                                let click_name = artist.clone();
                                                el.cursor_pointer()
                                                    .active(|style| style.opacity(0.7))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.go_to_artist(
                                                            ArtistRef {
                                                                id,
                                                                name: click_name.clone(),
                                                                avatar_url: String::new(),
                                                            },
                                                            cx,
                                                        );
                                                    }))
                                            })
                                            .when(title_truncated, |el| {
                                                let full = title.clone();
                                                el.tooltip(move |window, cx| {
                                                    Tooltip::new(full.clone()).build(window, cx)
                                                })
                                            })
                                            .child(title),
                                    )
                                    .child(match artist_id {
                                        Some(id) => {
                                            let click_name = artist.clone();
                                            let artist_tooltip = artist.clone();
                                            div()
                                                .id("player-artist-link")
                                                .mt(px(4.0))
                                                .max_w_full()
                                                .truncate()
                                                .text_size(metrics::text_px(10.0))
                                                .text_color(metrics::muted())
                                                .cursor_pointer()
                                                .hover(|style| style.text_color(metrics::blue()))
                                                .active(|style| style.opacity(0.7))
                                                .when(artist_truncated, |el| {
                                                    let full = artist_tooltip.clone();
                                                    el.tooltip(move |window, cx| {
                                                        Tooltip::new(full.clone()).build(window, cx)
                                                    })
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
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
                                        None => {
                                            let artist_tooltip = artist.clone();
                                            div()
                                                .id("player-artist")
                                                .mt(px(4.0))
                                                .max_w_full()
                                                .truncate()
                                                .text_size(metrics::text_px(10.0))
                                                .text_color(metrics::muted())
                                                .when(artist_truncated, |el| {
                                                    let full = artist_tooltip.clone();
                                                    el.tooltip(move |window, cx| {
                                                        Tooltip::new(full.clone()).build(window, cx)
                                                    })
                                                })
                                                .child(artist)
                                                .into_any_element()
                                        }
                                    }),
                            )
                            .when(card_reveal > 0.0 && trial, |now_playing| {
                                now_playing.child(
                                    div()
                                        .flex_none()
                                        .ml(px(7.0))
                                        .mr(px(4.0))
                                        .opacity(card_reveal)
                                        .child(trial_badge()),
                                )
                            })
                            .when(actions_visible_width > 0.0, |now_playing| {
                                let actions_natural_width =
                                    player_card_actions_natural_width(has_track, has_song);
                                now_playing.child(
                                    // 遮挡容器：宽度随窗口收窄，从右侧逐个盖住按钮。
                                    div()
                                        .flex_none()
                                        .w(px(actions_visible_width))
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .flex_none()
                                                .w(px(actions_natural_width))
                                                .flex()
                                                .items_center()
                                                .gap(px(PLAYER_CARD_ACTION_GAP))
                                                .when(has_track, |group| {
                                                    group.child(
                                                        Button::new("player-heartbeat")
                                                            .custom(hover_variant(
                                                                heartbeat_t,
                                                                heartbeat_bg,
                                                                metrics::surface_hover(),
                                                                heartbeat_fg,
                                                                metrics::blue(),
                                                                metrics::active_black(),
                                                                cx,
                                                            ))
                                                            .child(heartbeat_icon)
                                                            .tooltip(heartbeat_label.clone())
                                                            .accessibility_label(heartbeat_label)
                                                            .with_size(px(20.0))
                                                            .w(px(PLAYER_CARD_ACTION_SIZE))
                                                            .h(px(PLAYER_CARD_ACTION_SIZE))
                                                            .min_w(px(PLAYER_CARD_ACTION_SIZE))
                                                            .p(px(0.0))
                                                            .rounded(m::radius_sm())
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.toggle_heartbeat(cx);
                                                                },
                                                            )),
                                                    )
                                                })
                                                .when(has_song, |group| {
                                                    group.child(
                                                        Button::new("player-favorite")
                                                            .custom(hover_variant(
                                                                favorite_t,
                                                                metrics::surface_control(),
                                                                metrics::surface_hover(),
                                                                favorite_base_fg,
                                                                metrics::blue(),
                                                                metrics::active_black(),
                                                                cx,
                                                            ))
                                                            .icon(
                                                                favorite_icon
                                                                    .with_size(px(15.0))
                                                                    .text_color(favorite_fg),
                                                            )
                                                            .tooltip(if favorite {
                                                                t!("player.remove_liked")
                                                            } else {
                                                                t!("player.add_liked")
                                                            })
                                                            .accessibility_label(if favorite {
                                                                t!("player.remove_liked")
                                                            } else {
                                                                t!("player.add_liked")
                                                            })
                                                            .with_size(px(20.0))
                                                            .w(px(PLAYER_CARD_ACTION_SIZE))
                                                            .h(px(PLAYER_CARD_ACTION_SIZE))
                                                            .min_w(px(PLAYER_CARD_ACTION_SIZE))
                                                            .p(px(0.0))
                                                            .rounded(m::radius_sm())
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.toggle_like(cx);
                                                                },
                                                            )),
                                                    )
                                                }),
                                        ),
                                )
                            })
                    }),
            )
            // The light base is played; the dark overlay is the remaining track.
            .child(
                div()
                    .id("player-progress")
                    .relative()
                    .cursor_pointer()
                    .flex_basis(relative(0.0))
                    .flex_grow(2.0)
                    .flex_shrink(1.0)
                    .min_w(px(progress_min_width))
                    .h(px(control_height))
                    .flex()
                    .items_center()
                    .rounded(px(PLAYER_PROGRESS_RADIUS))
                    .bg(metrics::surface_control())
                    .when(has_track, |el| {
                        el.hover(|style| style.bg(metrics::surface_hover()))
                    })
                    // 拖动热区先绘制：时间标签的命中区域才能盖在它上面，
                    // 点击右端时间只切换总时长 / 剩余时间，不会误触发 seek。
                    // 没有歌曲时不注册进度拖动热区，只显示空进度。
                    .when(has_track, |el| {
                        let view = cx.entity();
                        el.child(
                            canvas(
                                move |bounds, window, _| {
                                    window.insert_hitbox(bounds, HitboxBehavior::Normal)
                                },
                                move |_, hitbox, window, _| {
                                    // 沉浸页展开时播放条是透明的，不注册拖动监听：
                                    // 否则会和沉浸页的进度条抢同一次拖拽。
                                    if !immersive {
                                        register_scrub_pointer(window, &view.downgrade(), &hitbox);
                                    }
                                },
                            )
                            .absolute()
                            .inset_0(),
                        )
                    })
                    // 进度填充、时间与悬停气泡交给独立 Entity；父视图不读取 ProgressState。
                    .child(self.player_progress.clone()),
            )
            .child(
                div()
                    .h(px(control_height))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(1.0))
                    .px(px(4.0))
                    .rounded(m::radius_lg())
                    .bg(metrics::surface_control())
                    .child(
                        Button::new("player-seek-back")
                            .custom(hover_variant(
                                seek_back_t,
                                transparent,
                                metrics::surface_hover(),
                                metrics::player_control(),
                                metrics::text(),
                                metrics::active_black(),
                                cx,
                            ))
                            .icon(Icon::new(IconName::Rewind).with_size(px(15.0)))
                            .tooltip(t!("player.seek_back"))
                            .accessibility_label(t!("player.seek_back"))
                            .w(px(transport_seek_width))
                            .h(px(control_height))
                            .min_w(px(transport_seek_width))
                            .p(px(0.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let has_song = this.shared.read(cx).player().song_id().is_some();
                                if !has_song {
                                    this.show_no_track_hint(cx);
                                    return;
                                }
                                let target = {
                                    let shared = this.shared.read(cx);
                                    let progress = this.progress.read(cx);
                                    progress
                                        .display_position(&shared)
                                        .saturating_sub(TRANSPORT_SEEK_STEP)
                                };
                                this.send_command(PlayerControllerCommand::Seek {
                                    position: target,
                                });
                            })),
                    )
                    .child(
                        Button::new("player-previous")
                            .custom(hover_variant(
                                prev_t,
                                transparent,
                                metrics::surface_hover(),
                                metrics::player_control(),
                                metrics::text(),
                                metrics::active_black(),
                                cx,
                            ))
                            .icon(Icon::new(IconName::SkipBack).with_size(px(16.0)))
                            .tooltip(t!("player.previous"))
                            .accessibility_label(t!("player.previous"))
                            .w(px(transport_side_width))
                            .h(px(control_height))
                            .min_w(px(transport_side_width))
                            .p(px(0.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let has_song = this.shared.read(cx).player().song_id().is_some();
                                if !has_song {
                                    this.show_no_track_hint(cx);
                                    return;
                                }
                                this.send_command(PlayerControllerCommand::Previous);
                            })),
                    )
                    .child(
                        Button::new("player-play")
                            .custom(hover_variant(
                                play_t,
                                transparent,
                                metrics::surface_hover(),
                                metrics::text(),
                                metrics::text(),
                                metrics::active_black(),
                                cx,
                            ))
                            .icon(
                                Icon::new(if playing {
                                    IconName::Pause
                                } else {
                                    IconName::Play
                                })
                                .with_size(px(18.0)),
                            )
                            .tooltip(if playing {
                                t!("player.pause")
                            } else {
                                t!("player.play")
                            })
                            .accessibility_label(if playing {
                                t!("player.pause")
                            } else {
                                t!("player.play")
                            })
                            .with_size(px(24.0))
                            .w(px(transport_play_width))
                            .h(px(control_height))
                            .min_w(px(transport_play_width))
                            .p(px(0.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let has_song = this.shared.read(cx).player().song_id().is_some();
                                if !has_song {
                                    this.show_no_track_hint(cx);
                                    return;
                                }
                                this.toggle_playback(cx);
                            })),
                    )
                    .child(
                        Button::new("player-next")
                            .custom(hover_variant(
                                next_t,
                                transparent,
                                metrics::surface_hover(),
                                metrics::player_control(),
                                metrics::text(),
                                metrics::active_black(),
                                cx,
                            ))
                            .icon(Icon::new(IconName::SkipForward).with_size(px(16.0)))
                            .tooltip(t!("player.next"))
                            .accessibility_label(t!("player.next"))
                            .w(px(transport_side_width))
                            .h(px(control_height))
                            .min_w(px(transport_side_width))
                            .p(px(0.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let has_song = this.shared.read(cx).player().song_id().is_some();
                                if !has_song {
                                    this.show_no_track_hint(cx);
                                    return;
                                }
                                this.send_command(PlayerControllerCommand::Next);
                            })),
                    )
                    .child(
                        Button::new("player-seek-forward")
                            .custom(hover_variant(
                                seek_forward_t,
                                transparent,
                                metrics::surface_hover(),
                                metrics::player_control(),
                                metrics::text(),
                                metrics::active_black(),
                                cx,
                            ))
                            .icon(Icon::new(IconName::FastForward).with_size(px(15.0)))
                            .tooltip(t!("player.seek_forward"))
                            .accessibility_label(t!("player.seek_forward"))
                            .w(px(transport_seek_width))
                            .h(px(control_height))
                            .min_w(px(transport_seek_width))
                            .p(px(0.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let has_song = this.shared.read(cx).player().song_id().is_some();
                                if !has_song {
                                    this.show_no_track_hint(cx);
                                    return;
                                }
                                let target = {
                                    let shared = this.shared.read(cx);
                                    let progress = this.progress.read(cx);
                                    let position = progress.display_position(&shared);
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
                            })),
                    ),
            )
            .child(transport_surface(
                icon_width,
                shuffle_palette.background,
                Button::new("player-shuffle")
                    .custom(hover_variant(
                        shuffle_t,
                        shuffle_palette.background,
                        shuffle_palette.background_hover,
                        shuffle_palette.foreground,
                        shuffle_palette.foreground_hover,
                        shuffle_palette.background_active,
                        cx,
                    ))
                    .icon(Icon::new(IconName::Shuffle).with_size(px(16.0)))
                    .tooltip(shuffle_label.clone())
                    .accessibility_label(shuffle_label)
                    .w(px(icon_width))
                    .h(px(control_height))
                    .min_w(px(icon_width))
                    .p(px(0.0))
                    .rounded(m::radius_lg())
                    .on_click(cx.listener(|this, _, _, cx| {
                        let current = this.shared.read(cx).player().shuffle();
                        this.send_command(toggle_shuffle_command(current));
                    })),
            ))
            .child(transport_surface(
                icon_width,
                metrics::surface_control(),
                Button::new("player-loop-mode")
                    .custom(hover_variant(
                        loop_mode_t,
                        transparent,
                        metrics::player_surface_hover(),
                        metrics::player_control(),
                        metrics::text(),
                        metrics::active_black(),
                        cx,
                    ))
                    .icon(Icon::new(loop_mode.icon()).with_size(px(16.0)))
                    .tooltip(loop_mode_label.clone())
                    .accessibility_label(loop_mode_label)
                    .w(px(icon_width))
                    .h(px(control_height))
                    .min_w(px(icon_width))
                    .p(px(0.0))
                    .rounded(m::radius_lg())
                    .on_click(cx.listener(|this, _, _, cx| {
                        let current = this.shared.read(cx).player().repeat();
                        this.send_command(cycle_loop_command(current));
                    })),
            ))
            .child(transport_surface(
                lyrics_switch_width,
                desktop_lyrics_palette.background,
                Button::new("player-desktop-lyrics")
                    .custom(hover_variant(
                        desktop_lyrics_t,
                        desktop_lyrics_palette.background,
                        desktop_lyrics_palette.background_hover,
                        desktop_lyrics_fg,
                        desktop_lyrics_fg_hover,
                        desktop_lyrics_palette.background_active,
                        cx,
                    ))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight(600.0))
                            .text_color(metrics::mix(
                                desktop_lyrics_fg,
                                desktop_lyrics_fg_hover,
                                desktop_lyrics_t,
                            ))
                            .child("词"),
                    )
                    .tooltip(if desktop_lyrics_active {
                        t!("player.lyrics_off")
                    } else {
                        t!("player.lyrics_on")
                    })
                    .accessibility_label(if desktop_lyrics_active {
                        t!("player.lyrics_off")
                    } else {
                        t!("player.lyrics_on")
                    })
                    .w(px(lyrics_switch_width))
                    .h(px(control_height))
                    .min_w(px(lyrics_switch_width))
                    .p(px(0.0))
                    .rounded(m::radius_lg())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.host.toggle_desktop_lyrics(cx);
                    })),
            ))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .ml_auto()
                    .items_center()
                    .when(player_width > 640.0, |right| {
                        right.child(
                            self.volume_control.clone().cached(
                                StyleRefinement::default()
                                    .w(px(icon_width))
                                    .h(px(control_height))
                                    .flex_shrink_0(),
                            ),
                        )
                    })
                    .child(
                        // 队列按钮与其他图标按钮使用相同尺寸、图标大小和高度，
                        // 始终保留在播放条中，不随窗口变窄缩小或消失。
                        div().flex_none().ml(px(8.0)).child(transport_surface(
                            icon_width,
                            metrics::surface_control(),
                            Button::new("player-queue")
                                .custom(hover_variant(
                                    queue_t,
                                    transparent,
                                    metrics::surface_hover(),
                                    metrics::player_control(),
                                    metrics::text(),
                                    metrics::active_black(),
                                    cx,
                                ))
                                .icon(Icon::new(IconName::ListMusic).with_size(px(16.0)))
                                .tooltip(t!("player.queue"))
                                .accessibility_label(t!("player.queue"))
                                .w(px(icon_width))
                                .h(px(control_height))
                                .min_w(px(icon_width))
                                .p(px(0.0))
                                .rounded(m::radius_lg())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.push_view(View::Queue, cx);
                                })),
                        )),
                    )
                    .child(
                        div().flex_none().ml(px(8.0)).child(transport_surface(
                            icon_width,
                            metrics::surface_control(),
                            Button::new("player-expand")
                                .custom(hover_variant(
                                    expand_t,
                                    transparent,
                                    metrics::surface_hover(),
                                    metrics::player_control(),
                                    metrics::text(),
                                    metrics::active_black(),
                                    cx,
                                ))
                                .icon(Icon::new(IconName::ChevronUp).with_size(px(16.0)))
                                .tooltip(t!("player.expand"))
                                .accessibility_label(t!("player.expand"))
                                .w(px(icon_width))
                                .h(px(control_height))
                                .min_w(px(icon_width))
                                .p(px(0.0))
                                .rounded(m::radius_lg())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_immersive_lyrics(cx);
                                })),
                        )),
                    ),
            )
    }
}

/// 路径绘制接收端：生产环境写入 GPUI 的 `PathBuilder`，测试用记录器采样几何。
trait CupPathSink {
    fn move_to(&mut self, to: Point<Pixels>);
    fn line_to(&mut self, to: Point<Pixels>);
    fn arc_to(
        &mut self,
        radii: Point<Pixels>,
        x_rotation: Pixels,
        large_arc: bool,
        sweep: bool,
        to: Point<Pixels>,
    );
    fn close(&mut self);
}

impl CupPathSink for PathBuilder {
    fn move_to(&mut self, to: Point<Pixels>) {
        PathBuilder::move_to(self, to);
    }

    fn line_to(&mut self, to: Point<Pixels>) {
        PathBuilder::line_to(self, to);
    }

    fn arc_to(
        &mut self,
        radii: Point<Pixels>,
        x_rotation: Pixels,
        large_arc: bool,
        sweep: bool,
        to: Point<Pixels>,
    ) {
        PathBuilder::arc_to(self, radii, x_rotation, large_arc, sweep, to);
    }

    fn close(&mut self) {
        PathBuilder::close(self);
    }
}

/// 圆角矩形填充路径，用于杯壁与满杯时的水面。
///
/// `bounds` 与 `radius` 都是逻辑像素，所以这里直接用 gpui 的原始 `px`。
fn rounded_rect_path(bounds: Bounds<Pixels>, radius: f32) -> Path {
    let mut path = PathBuilder::fill();
    fill_rounded_rect_path(&mut path, bounds, radius);
    path.build().expect("volume cup path is valid")
}

fn fill_rounded_rect_path<S: CupPathSink>(path: &mut S, bounds: Bounds<Pixels>, radius: f32) {
    let px = gpui::px;
    let left = bounds.left().as_f32();
    let top = bounds.top().as_f32();
    let right = bounds.right().as_f32();
    let bottom = bounds.bottom().as_f32();
    let corner = point(px(radius), px(radius));

    path.move_to(point(px(left + radius), px(top)));
    path.line_to(point(px(right - radius), px(top)));
    path.arc_to(
        corner,
        px(0.0),
        false,
        true,
        point(px(right), px(top + radius)),
    );
    path.line_to(point(px(right), px(bottom - radius)));
    path.arc_to(
        corner,
        px(0.0),
        false,
        true,
        point(px(right - radius), px(bottom)),
    );
    path.line_to(point(px(left + radius), px(bottom)));
    path.arc_to(
        corner,
        px(0.0),
        false,
        true,
        point(px(left), px(bottom - radius)),
    );
    path.line_to(point(px(left), px(top + radius)));
    path.arc_to(
        corner,
        px(0.0),
        false,
        true,
        point(px(left + radius), px(top)),
    );
    path.close();
}

/// 水线处的水平内缩量，以及水线是否落在上方 / 下方圆角区内。
/// 直边段两个圆弧求出的内缩量都等于半径，取较小值即可。
fn cup_water_edges(top: f32, bottom: f32, water_top: f32, radius: f32) -> (f32, bool, bool) {
    let top_dy = (top + radius - water_top).clamp(0.0, radius);
    let bottom_dy = (water_top - (bottom - radius)).clamp(0.0, radius);
    let top_dx = (radius * radius - top_dy * top_dy).max(0.0).sqrt();
    let bottom_dx = (radius * radius - bottom_dy * bottom_dy).max(0.0).sqrt();
    (top_dx.min(bottom_dx), top_dy > 0.0, bottom_dy > 0.0)
}

/// 水位以下的部分：顶边平直，底角沿用杯子圆角。
/// 水线落在上方或下方圆弧区时，顶边的两端按圆弧交点内缩。
fn cup_water_path(bounds: Bounds<Pixels>, water_top: Pixels, radius: f32) -> Option<Path> {
    let mut path = PathBuilder::fill();
    fill_cup_water_path(&mut path, bounds, water_top, radius)?;
    Some(path.build().expect("volume water path is valid"))
}

fn fill_cup_water_path<S: CupPathSink>(
    path: &mut S,
    bounds: Bounds<Pixels>,
    water_top: Pixels,
    radius: f32,
) -> Option<()> {
    let px = gpui::px;
    let left = bounds.left().as_f32();
    let top = bounds.top().as_f32();
    let right = bounds.right().as_f32();
    let bottom = bounds.bottom().as_f32();
    let water_top = water_top.as_f32().clamp(top, bottom);

    if water_top <= top {
        fill_rounded_rect_path(path, bounds, radius);
        return Some(());
    }
    if water_top >= bottom {
        return None;
    }

    let (dx, top_arcs, bottom_arcs) = cup_water_edges(top, bottom, water_top, radius);
    let x_left = left + radius - dx;
    let x_right = right - radius + dx;
    let corner = point(px(radius), px(radius));

    path.move_to(point(px(x_left), px(water_top)));
    path.line_to(point(px(x_right), px(water_top)));
    if top_arcs {
        // 补完右上圆弧，再沿右边向下。
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(right), px(top + radius)),
        );
    }
    if !bottom_arcs {
        path.line_to(point(px(right), px(bottom - radius)));
    }
    path.arc_to(
        corner,
        px(0.0),
        false,
        true,
        point(px(right - radius), px(bottom)),
    );
    path.line_to(point(px(left + radius), px(bottom)));
    if bottom_arcs {
        // 水线在下方圆弧内：左边界直接沿左下圆弧回到水线。
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(x_left), px(water_top)),
        );
    } else {
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(left), px(bottom - radius)),
        );
        if top_arcs {
            path.line_to(point(px(left), px(top + radius)));
            path.arc_to(
                corner,
                px(0.0),
                false,
                true,
                point(px(x_left), px(water_top)),
            );
        } else {
            path.line_to(point(px(left), px(water_top)));
        }
    }
    path.close();
    Some(())
}

/// 水位以上的部分：底边就是水线，顶角沿用杯子圆角。
fn cup_air_path(bounds: Bounds<Pixels>, water_top: Pixels, radius: f32) -> Option<Path> {
    let mut path = PathBuilder::fill();
    fill_cup_air_path(&mut path, bounds, water_top, radius)?;
    Some(path.build().expect("volume air path is valid"))
}

fn fill_cup_air_path<S: CupPathSink>(
    path: &mut S,
    bounds: Bounds<Pixels>,
    water_top: Pixels,
    radius: f32,
) -> Option<()> {
    let px = gpui::px;
    let left = bounds.left().as_f32();
    let top = bounds.top().as_f32();
    let right = bounds.right().as_f32();
    let bottom = bounds.bottom().as_f32();
    let water_top = water_top.as_f32().clamp(top, bottom);

    if water_top <= top {
        return None;
    }
    if water_top >= bottom {
        fill_rounded_rect_path(path, bounds, radius);
        return Some(());
    }

    let (dx, top_arcs, bottom_arcs) = cup_water_edges(top, bottom, water_top, radius);
    let x_left = left + radius - dx;
    let x_right = right - radius + dx;
    let corner = point(px(radius), px(radius));

    path.move_to(point(px(left + radius), px(top)));
    path.line_to(point(px(right - radius), px(top)));
    if top_arcs {
        // 水线在上方圆弧内：右上圆弧只画到水线为止。
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(x_right), px(water_top)),
        );
        path.line_to(point(px(x_left), px(water_top)));
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(left + radius), px(top)),
        );
    } else {
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(right), px(top + radius)),
        );
        if bottom_arcs {
            // 水线在下方圆弧内：右下圆弧一直画到水线。
            path.line_to(point(px(right), px(bottom - radius)));
            path.arc_to(
                corner,
                px(0.0),
                false,
                true,
                point(px(x_right), px(water_top)),
            );
        } else {
            path.line_to(point(px(right), px(water_top)));
        }
        path.line_to(point(px(x_left), px(water_top)));
        if bottom_arcs {
            // 左下圆弧逆着外轮廓方向向上回到左边（顺时针遍历）。
            path.arc_to(
                corner,
                px(0.0),
                false,
                true,
                point(px(left), px(bottom - radius)),
            );
        }
        path.line_to(point(px(left), px(top + radius)));
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(left + radius), px(top)),
        );
    }
    path.close();
    Some(())
}

/// 先画水面再画杯壁：两段各自的圆角边只被抗锯齿裁剪一次，
/// 不会像两层色块叠放那样在杯角/水线处叠出暗边。
fn paint_volume_cup(window: &mut Window, bounds: Bounds<Pixels>, fill_ratio: f32, radius: f32) {
    let water_top = bounds.top() + bounds.size.height * (1.0 - fill_ratio.clamp(0.0, 1.0));
    if let Some(water) = cup_water_path(bounds, water_top, radius) {
        window.paint_path(water, metrics::surface_control());
    }
    if let Some(air) = cup_air_path(bounds, water_top, radius) {
        window.paint_path(air, metrics::volume_empty());
    }
}

/// 进度条剩余段：从 `x_cut` 到右边缘的圆角矩形切片。
///
/// 右端沿用容器的两个圆角，左端是垂直切边；切边落在左/右侧圆角区内时，
/// 顶/底两端按对应圆弧的交点内缩。这样即使剩余宽度小于两倍圆角，
/// 形状也只是圆角矩形里的一条切片，不会在切边或右上角顶出方形缺口。
fn progress_remaining_path(bounds: Bounds<Pixels>, x_cut: Pixels, radius: f32) -> Option<Path> {
    let px = gpui::px;
    let left = bounds.left().as_f32();
    let top = bounds.top().as_f32();
    let right = bounds.right().as_f32();
    let bottom = bounds.bottom().as_f32();
    let x_cut = x_cut.as_f32().clamp(left, right);

    if x_cut <= left {
        return Some(rounded_rect_path(bounds, radius));
    }
    if x_cut >= right {
        return None;
    }

    // 切边落在左/右侧圆角区内时，该侧顶/底边要按圆弧交点内缩。
    let left_inset = corner_inset(x_cut - left, radius);
    let right_inset = corner_inset(right - x_cut, radius);
    let inset = left_inset.max(right_inset);
    let y_top = top + inset;
    let y_bottom = bottom - inset;
    let left_arc = left_inset > 0.0;
    let right_arc = right_inset > 0.0;
    let corner = point(px(radius), px(radius));

    let mut path = PathBuilder::fill();
    path.move_to(point(px(x_cut), px(y_top)));
    if right_arc {
        // 切边已在右侧圆角内：沿右上圆弧直接走到右边缘。
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(right), px(top + radius)),
        );
    } else {
        if left_arc {
            // 左侧切边在圆角内：先沿左上圆弧补到顶边。
            path.arc_to(
                corner,
                px(0.0),
                false,
                true,
                point(px(left + radius), px(top)),
            );
        }
        path.line_to(point(px(right - radius), px(top)));
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(right), px(top + radius)),
        );
    }
    path.line_to(point(px(right), px(bottom - radius)));
    if right_arc {
        // 底边同理：右下圆弧只画到切边为止。
        path.arc_to(corner, px(0.0), false, true, point(px(x_cut), px(y_bottom)));
    } else {
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(right - radius), px(bottom)),
        );
        if left_arc {
            // 左下圆弧逆着外轮廓向上回到切边（顺时针遍历）。
            path.line_to(point(px(left + radius), px(bottom)));
            path.arc_to(corner, px(0.0), false, true, point(px(x_cut), px(y_bottom)));
        } else {
            path.line_to(point(px(x_cut), px(bottom)));
        }
    }
    path.close();
    Some(
        path.build()
            .expect("player progress remaining path is valid"),
    )
}

/// 切边距离某侧边缘 `distance` 时，顶/底边需要的内缩量；不在圆角区返回 0。
fn corner_inset(distance: f32, radius: f32) -> f32 {
    if distance >= radius {
        return 0.0;
    }
    let offset = radius - distance;
    radius - (radius * radius - offset * offset).max(0.0).sqrt()
}

/// 已播放部分由容器底色绘制，这里只盖住剩余段。
fn paint_player_progress(window: &mut Window, bounds: Bounds<Pixels>, progress: f32, radius: f32) {
    let progress = progress.clamp(0.0, 1.0);
    let x_cut = bounds.left() + bounds.size.width * progress;
    if let Some(remaining) = progress_remaining_path(bounds, x_cut, radius) {
        window.paint_path(remaining, metrics::player_progress_remaining());
    }
}

/// 悬停预览：只更新进度视图自己的 hover 比例，不写回 `SharedState`。
/// 监听随每帧重注册，指针离开窗口时也会清空。
fn register_progress_hover(
    window: &mut Window,
    view: &WeakEntity<PlayerProgressView>,
    bounds: Bounds<Pixels>,
) {
    let left = bounds.left().as_f32();
    let top = bounds.top().as_f32();
    let width = bounds.size.width.as_f32().max(1.0);
    let bottom = bounds.bottom().as_f32();

    let move_view = view.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let x = event.position.x.as_f32();
        let y = event.position.y.as_f32();
        let inside = x >= left && x < left + width && y >= top && y < bottom;
        let next = inside.then(|| ((x - left) / width).clamp(0.0, 1.0));
        let _ = move_view.update(cx, |this, cx| {
            let changed = match (this.hover, next) {
                (Some(a), Some(b)) => (a - b).abs() > f32::EPSILON,
                (None, None) => false,
                _ => true,
            };
            if changed {
                this.hover = next;
                cx.notify();
            }
        });
    });

    let exit_view = view.clone();
    window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        let _ = exit_view.update(cx, |this, cx| {
            if this.hover.take().is_some() {
                cx.notify();
            }
        });
    });
}

/// 与 HTML 的 `setPointerCapture` 等价：按下时开始拖拽，之后窗口里任何位置的
/// move/up 都继续作用于水位轨道，因此不需要额外覆盖整窗的捕获层。
/// 进度条拖动：按下开始预览，窗口内任意位置的 move 继续跟手，松手时才 seek。
pub(super) fn register_scrub_pointer(
    window: &mut Window,
    view: &WeakEntity<super::AppShell>,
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
        let dragging = move_view
            .read_with(cx, |this, app| this.shared.read(app).scrub_dragging())
            .unwrap_or(false);
        if phase != DispatchPhase::Bubble || !dragging {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            let _ = move_view.update(cx, |this, cx| this.finish_scrub(cx));
            return;
        }
        let fraction = fraction_at(event.position.x.as_f32());
        let _ = move_view.update(cx, |this, cx| this.update_scrub(fraction, cx));
    });

    let up_view = view.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        let dragging = up_view
            .read_with(cx, |this, app| this.shared.read(app).scrub_dragging())
            .unwrap_or(false);
        if phase != DispatchPhase::Bubble || event.button != MouseButton::Left || !dragging {
            return;
        }
        let fraction = fraction_at(event.position.x.as_f32());
        let _ = up_view.update(cx, |this, cx| {
            this.update_scrub(fraction, cx);
            this.finish_scrub(cx);
        });
    });
}

/// 播放条音量杯：按下先展开，再次按下拖动水位；Move/Up 在窗口任意位置跟手。
fn register_volume_control_pointer(
    window: &mut Window,
    volume: &Entity<VolumeState>,
    shared: &Entity<SharedState>,
    immersive: bool,
    hitbox: &Hitbox,
) {
    let top = hitbox.bounds.top().as_f32();
    let bottom = hitbox.bounds.bottom().as_f32();

    let down_hitbox = hitbox.clone();
    let down_volume = volume.clone();
    let down_shared = shared.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble
            || event.button != MouseButton::Left
            || !down_hitbox.is_hovered(window)
        {
            return;
        }
        // 沉浸页展开时播放条是透明的，不能和沉浸页抢同一次拖拽。
        if immersive {
            return;
        }

        let expanded = down_shared.read(cx).volume_expanded();
        if !expanded {
            down_shared.update(cx, |shared, cx| {
                shared.set_volume_expanded(true);
                cx.notify();
            });
            cx.stop_propagation();
            return;
        }

        // 参考 HTML：展开后底部 34px 是收起热区。
        if event.position.y.as_f32() >= bottom - 34.0 {
            down_shared.update(cx, |shared, cx| {
                shared.set_volume_expanded(false);
                cx.notify();
            });
            cx.stop_propagation();
            return;
        }

        let ratio = ratio_from_y(event.position.y.as_f32(), top, bottom);
        down_volume.update(cx, |state, cx| {
            state.begin_drag(VolumeDragSource::PlayerBar, ratio, cx)
        });
        cx.stop_propagation();
    });

    let move_volume = volume.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble || !move_volume.read(cx).dragging() {
            return;
        }
        // 拖动中丢失按下状态（焦点切换、窗口外松开）时立即收尾并提交。
        if event.pressed_button != Some(MouseButton::Left) {
            move_volume.update(cx, |state, cx| {
                state.end_drag(VolumeDragSource::PlayerBar, cx)
            });
            return;
        }
        let ratio = ratio_from_y(event.position.y.as_f32(), top, bottom);
        move_volume.update(cx, |state, cx| {
            state.drag_to(VolumeDragSource::PlayerBar, ratio, cx)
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
            state.drag_to(VolumeDragSource::PlayerBar, ratio, cx);
            state.end_drag(VolumeDragSource::PlayerBar, cx);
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

#[cfg(test)]
mod tests {
    use gpui::assets::IconName;
    use gpui::{point, px, size, Bounds, Pixels, Point};

    use reyalpcisum_core::library::queue::RepeatMode;

    use super::{
        auto_load_lyric_on_open, auto_reload_lyric_on_open, cup_water_edges, cycle_loop_command,
        fill_cup_air_path, fill_cup_water_path, player_bar_control_scale,
        player_card_actions_natural_width, player_card_actions_visible_width,
        player_card_base_width, toggle_button_palette, toggle_shuffle_command, volume_icon,
        CupPathSink, LoopMode, PlayerCardStage, PLAYER_CARD_ACTION_GAP, PLAYER_CARD_ACTION_SIZE,
        PLAYER_CARD_ARTWORK_SIZE, PLAYER_CARD_COMPACT_PADDING, PLAYER_CARD_COMPACT_WIDTH,
        PLAYER_CARD_FAVORITE_MIN_WIDTH, PLAYER_CARD_FULL_MIN_WIDTH, PLAYER_COMPACT_CONTROL_HEIGHT,
    };
    use crate::metrics;
    use crate::volume::ratio_from_y;
    use reyalpcisum_core::library::model::Lyric;
    use reyalpcisum_core::player::controller::PlayerControllerCommand;
    use reyalpcisum_core::player::model::LyricState;
    use std::collections::HashSet;
    use std::sync::Arc;

    #[test]
    fn player_card_stage_follows_four_tier_breakpoints() {
        let cases = [
            (800.0, PlayerCardStage::Compact),
            (960.0, PlayerCardStage::Compact),
            (961.0, PlayerCardStage::ArtworkText),
            (1079.0, PlayerCardStage::ArtworkText),
            (1080.0, PlayerCardStage::ActionsClipped),
            (1199.0, PlayerCardStage::ActionsClipped),
            (1200.0, PlayerCardStage::Full),
            (1240.0, PlayerCardStage::Full),
        ];
        for (width, expected) in cases {
            assert_eq!(
                PlayerCardStage::from_viewport_width(width),
                expected,
                "width {width}"
            );
        }

        // 文本可见性随宽度单调恢复，只在紧凑档隐藏。
        let stages: Vec<_> = cases
            .iter()
            .map(|(width, _)| PlayerCardStage::from_viewport_width(*width))
            .collect();
        for pair in stages.windows(2) {
            let (narrow, wide) = (pair[0], pair[1]);
            assert!(!(narrow.shows_text() && !wide.shows_text()));
        }
        assert!(!PlayerCardStage::Compact.shows_text());
        assert!(PlayerCardStage::ArtworkText.shows_text());
        assert!(PlayerCardStage::ActionsClipped.shows_text());
        assert!(PlayerCardStage::Full.shows_text());
    }

    #[test]
    fn player_card_actions_are_clipped_instead_of_animated() {
        let full = 2.0 * PLAYER_CARD_ACTION_SIZE + PLAYER_CARD_ACTION_GAP;
        assert_eq!(player_card_actions_natural_width(true, true), full);
        assert_eq!(
            player_card_actions_natural_width(true, false),
            PLAYER_CARD_ACTION_SIZE
        );
        assert_eq!(
            player_card_actions_natural_width(false, true),
            PLAYER_CARD_ACTION_SIZE
        );
        assert_eq!(player_card_actions_natural_width(false, false), 0.0);

        // 到达 1240 时按钮固定为完整宽度，之后随宽度线性被容器遮挡。
        assert_eq!(player_card_actions_visible_width(1240.0, true, true), full);
        let clipped = player_card_actions_visible_width(1239.0, true, true);
        assert!(clipped > 0.0 && clipped < full);
        // 1160 时恰好遮住一半容器宽度，可见区域会切过按钮。
        assert!((player_card_actions_visible_width(1160.0, true, true) - full / 2.0).abs() < 0.01);
        assert_eq!(player_card_actions_visible_width(1080.0, true, true), 0.0);
        assert_eq!(player_card_actions_visible_width(1000.0, true, true), 0.0);

        // 单按钮情况同样随同一窗口区间逐渐收起。
        assert_eq!(
            player_card_actions_visible_width(1240.0, false, true),
            PLAYER_CARD_ACTION_SIZE
        );
        let single_clipped = player_card_actions_visible_width(1160.0, false, true);
        assert!(single_clipped > 0.0 && single_clipped < PLAYER_CARD_ACTION_SIZE);
        assert_eq!(player_card_actions_visible_width(1080.0, false, true), 0.0);

        let widths = [1240.0, 1239.0, 1200.0, 1160.0, 1100.0, 1080.0, 961.0];
        let visible: Vec<_> = widths
            .iter()
            .map(|width| player_card_actions_visible_width(*width, true, true))
            .collect();
        for pair in visible.windows(2) {
            assert!(
                pair[1] <= pair[0],
                "actions area grew while shrinking: {pair:?}"
            );
        }
    }

    #[test]
    fn player_bar_controls_follow_window_width_then_clamp() {
        // <=960 固定紧凑档，960..1240 线性跟随窗口，>=1240 固定宽档。
        assert_eq!(player_bar_control_scale(800.0), 0.0);
        assert_eq!(player_bar_control_scale(960.0), 0.0);
        assert!((player_bar_control_scale(1100.0) - 0.5).abs() < 0.001);
        assert!((player_bar_control_scale(1240.0) - 1.0).abs() < 0.001);
        assert_eq!(player_bar_control_scale(1400.0), 1.0);
        let widths = [800.0, 960.0, 1000.0, 1100.0, 1200.0, 1240.0, 1400.0];
        let scales: Vec<_> = widths
            .iter()
            .map(|width| player_bar_control_scale(*width))
            .collect();
        for pair in scales.windows(2) {
            assert!(pair[1] >= pair[0]);
        }
    }

    #[test]
    fn player_card_base_width_never_grows_when_window_shrinks() {
        let widths = [
            1480.0, 1240.0, 1239.0, 1200.0, 1199.0, 1080.0, 1079.0, 961.0, 960.0, 800.0,
        ];
        let bases: Vec<_> = widths
            .iter()
            .map(|width| player_card_base_width(*width))
            .collect();
        for pair in bases.windows(2) {
            assert!(
                pair[1] <= pair[0],
                "card base width grew while shrinking: {pair:?}"
            );
        }
        // 宽档完整卡片宽度上限（含两个 29px 按钮与 2px 间距）在 1:2 分配基础上提高 25%。
        assert!((bases[1] + 60.0 - 268.5).abs() < 0.01);
        assert!((bases[1] - 208.5).abs() < 0.01);
        // 超过宽档阈值后卡片宽度固定，不再随窗口继续变长。
        assert_eq!(bases[0], bases[1]);
        assert_eq!(player_card_base_width(1600.0), bases[1]);
        // 按钮尚未全部隐藏时，文本宽度不随窗口收窄而减小。
        let base_at = |width: f32| player_card_base_width(width);
        assert!((base_at(1240.0) - base_at(1200.0)).abs() < 0.01);
        assert!((base_at(1200.0) - base_at(1080.0)).abs() < 0.01);
        // 两个按钮都隐藏后才开始收窄，且不低于原有最小宽度。
        assert!(base_at(1080.0) > base_at(961.0));
        for base in bases {
            assert!(base >= 145.0);
        }
    }

    #[test]
    fn player_card_breakpoints_and_compact_width_are_consistent() {
        assert_eq!(PLAYER_CARD_FAVORITE_MIN_WIDTH, 1080.0);
        assert_eq!(PLAYER_CARD_FULL_MIN_WIDTH, 1200.0);
        assert_eq!(PLAYER_CARD_COMPACT_WIDTH, 58.0);
        // 紧凑档卡片与封面都保持正方形，上下边缘与紧凑控件容器同高对齐。
        assert_eq!(PLAYER_CARD_COMPACT_WIDTH, PLAYER_COMPACT_CONTROL_HEIGHT);
        assert_eq!(
            PLAYER_CARD_COMPACT_WIDTH,
            PLAYER_CARD_ARTWORK_SIZE + PLAYER_CARD_COMPACT_PADDING * 2.0
        );
        assert_eq!(PLAYER_CARD_ARTWORK_SIZE, 49.0);
    }

    #[test]
    fn auto_reload_lyric_on_open_only_retries_failed_once_per_song() {
        let mut attempted = HashSet::new();
        let failed = LyricState::Failed("boom".to_string());

        assert_eq!(
            auto_reload_lyric_on_open(Some(7), &LyricState::Loading, &mut attempted),
            None
        );
        assert_eq!(
            auto_reload_lyric_on_open(Some(7), &LyricState::Empty, &mut attempted),
            None
        );
        assert_eq!(
            auto_reload_lyric_on_open(
                Some(7),
                &LyricState::Ready(Arc::new(Lyric::default())),
                &mut attempted
            ),
            None
        );
        assert_eq!(
            auto_reload_lyric_on_open(None, &failed, &mut attempted),
            None
        );
        assert!(attempted.is_empty());

        assert_eq!(
            auto_reload_lyric_on_open(Some(7), &failed, &mut attempted),
            Some(7)
        );
        // 同一 UI 进程内同一歌曲最多自动重试一次。
        assert_eq!(
            auto_reload_lyric_on_open(Some(7), &failed, &mut attempted),
            None
        );
        // 换歌后允许再次自动重试。
        assert_eq!(
            auto_reload_lyric_on_open(Some(8), &failed, &mut attempted),
            Some(8)
        );
    }

    #[test]
    fn auto_load_lyric_on_open_loads_empty_and_retries_failed_once() {
        let mut attempted = HashSet::new();
        let failed = LyricState::Failed("boom".to_string());

        assert_eq!(
            auto_load_lyric_on_open(Some(7), &LyricState::Empty, &mut attempted),
            Some((7, false))
        );
        assert_eq!(
            auto_load_lyric_on_open(Some(7), &LyricState::Loading, &mut attempted),
            None
        );
        assert_eq!(
            auto_load_lyric_on_open(
                Some(7),
                &LyricState::Ready(Arc::new(Lyric::default())),
                &mut attempted
            ),
            None
        );
        assert_eq!(
            auto_load_lyric_on_open(None, &LyricState::Empty, &mut attempted),
            None
        );
        assert_eq!(
            auto_load_lyric_on_open(Some(7), &failed, &mut attempted),
            Some((7, true))
        );
        assert_eq!(
            auto_load_lyric_on_open(Some(7), &failed, &mut attempted),
            None
        );
        assert_eq!(
            auto_load_lyric_on_open(Some(8), &failed, &mut attempted),
            Some((8, true))
        );
    }

    #[test]
    fn volume_icon_reflects_the_level() {
        assert!(matches!(volume_icon(0), IconName::VolumeX));
        assert!(matches!(volume_icon(1), IconName::Volume));
        assert!(matches!(volume_icon(33), IconName::Volume));
        assert!(matches!(volume_icon(34), IconName::Volume1));
        assert!(matches!(volume_icon(66), IconName::Volume1));
        assert!(matches!(volume_icon(67), IconName::Volume2));
        assert!(matches!(volume_icon(100), IconName::Volume2));
        assert!(matches!(volume_icon(120), IconName::Volume2));
    }

    #[test]
    fn loop_mode_maps_each_repeat_mode() {
        assert_eq!(LoopMode::from_repeat(RepeatMode::All), LoopMode::All);
        assert_eq!(LoopMode::from_repeat(RepeatMode::One), LoopMode::One);
        assert_eq!(
            LoopMode::from_repeat(RepeatMode::None),
            LoopMode::Sequential
        );
        for repeat in [RepeatMode::All, RepeatMode::One, RepeatMode::None] {
            assert_eq!(LoopMode::from_repeat(repeat).repeat(), repeat);
        }
    }

    #[test]
    fn loop_mode_cycles_all_one_sequential() {
        let mut mode = LoopMode::All;
        for expected in [LoopMode::One, LoopMode::Sequential, LoopMode::All] {
            mode = mode.next();
            assert_eq!(mode, expected);
        }
    }

    #[test]
    fn loop_mode_icons_are_distinct() {
        assert!(matches!(LoopMode::All.icon(), IconName::Repeat));
        assert!(matches!(LoopMode::One.icon(), IconName::Repeat1));
        assert!(matches!(LoopMode::Sequential.icon(), IconName::ListOrdered));
    }

    #[test]
    fn mode_buttons_emit_only_their_own_command() {
        assert_eq!(
            toggle_shuffle_command(false),
            PlayerControllerCommand::SetShuffle { enabled: true }
        );
        assert_eq!(
            toggle_shuffle_command(true),
            PlayerControllerCommand::SetShuffle { enabled: false }
        );
        assert_eq!(
            cycle_loop_command(RepeatMode::All),
            PlayerControllerCommand::SetRepeat {
                mode: RepeatMode::One
            }
        );
        assert_eq!(
            cycle_loop_command(RepeatMode::One),
            PlayerControllerCommand::SetRepeat {
                mode: RepeatMode::None
            }
        );
        assert_eq!(
            cycle_loop_command(RepeatMode::None),
            PlayerControllerCommand::SetRepeat {
                mode: RepeatMode::All
            }
        );
    }

    #[test]
    fn toggle_palette_uses_theme_accent_when_active() {
        let was_dark = metrics::is_dark();
        metrics::set_dark(false);
        let light_inactive = toggle_button_palette(false);
        let light_active = toggle_button_palette(true);
        let light_surface = metrics::surface_control();
        let light_accent = (
            metrics::button_accent_background(),
            metrics::button_accent_background_hover(),
            metrics::button_accent_background_active(),
            metrics::primary_foreground(),
        );
        metrics::set_dark(true);
        let dark_active = toggle_button_palette(true);
        let dark_accent = (
            metrics::button_accent_background(),
            metrics::button_accent_background_hover(),
            metrics::button_accent_background_active(),
            metrics::primary_foreground(),
        );
        let dark_blue = metrics::blue();
        metrics::set_dark(was_dark);

        assert_eq!(light_inactive.background, light_surface);
        assert_eq!(light_active.background, light_accent.0);
        assert_eq!(light_active.background_hover, light_accent.1);
        assert_eq!(light_active.background_active, light_accent.2);
        assert_eq!(light_active.foreground, light_accent.3);
        assert_eq!(dark_active.background, dark_accent.0);
        assert_eq!(dark_active.background_hover, dark_accent.1);
        assert_eq!(dark_active.background_active, dark_accent.2);
        assert_eq!(dark_active.foreground, dark_accent.3);
        assert_ne!(dark_active.background, dark_blue);
    }

    #[test]
    fn volume_drag_follows_track_position() {
        assert_eq!(ratio_from_y(100.0, 100.0, 280.0), 1.0);
        assert_eq!(ratio_from_y(90.0, 100.0, 280.0), 1.0);
        assert_eq!(ratio_from_y(280.0, 100.0, 280.0), 0.0);
        assert_eq!(ratio_from_y(300.0, 100.0, 280.0), 0.0);
        assert_eq!(ratio_from_y(190.0, 100.0, 280.0), 0.5);
        // 连续比例不再取整，视觉跟手且文本再四舍五入。
        assert!((ratio_from_y(203.7, 100.0, 280.0) - 0.423_889).abs() < 1e-5);
    }

    #[test]
    fn cup_water_line_insets_into_the_corner_arcs() {
        // 水线在直边上时左右不内缩。
        assert_eq!(
            cup_water_edges(0.0, 180.0, 120.0, 16.0),
            (16.0, false, false)
        );
        // 水线进入上方圆弧时按圆弧水平内缩。
        let (dx, top_arcs, bottom_arcs) = cup_water_edges(0.0, 180.0, 8.0, 16.0);
        assert!(top_arcs && !bottom_arcs);
        assert!((dx - 13.8564).abs() < 0.01);
        // 水线落在杯口时圆弧收成一点。
        assert_eq!(cup_water_edges(0.0, 180.0, 0.0, 16.0), (0.0, true, false));
        // 水线进入下方圆弧时同样按圆弧内缩。
        let (dx, top_arcs, bottom_arcs) = cup_water_edges(0.0, 180.0, 172.0, 16.0);
        assert!(!top_arcs && bottom_arcs);
        assert!((dx - 13.8564).abs() < 0.01);
        // 水线落在杯底。
        assert_eq!(cup_water_edges(0.0, 180.0, 180.0, 16.0), (0.0, false, true));
    }

    #[derive(Default)]
    struct RecordingPath {
        points: Vec<(f32, f32)>,
        current: Option<(f32, f32)>,
    }

    impl RecordingPath {
        fn push(&mut self, x: f32, y: f32) {
            self.points.push((x, y));
            self.current = Some((x, y));
        }
    }

    impl CupPathSink for RecordingPath {
        fn move_to(&mut self, to: Point<Pixels>) {
            self.push(to.x.as_f32(), to.y.as_f32());
        }

        fn line_to(&mut self, to: Point<Pixels>) {
            self.push(to.x.as_f32(), to.y.as_f32());
        }

        fn arc_to(
            &mut self,
            radii: Point<Pixels>,
            _x_rotation: Pixels,
            _large_arc: bool,
            _sweep: bool,
            to: Point<Pixels>,
        ) {
            // 杯中所有圆弧都是等半径、无旋转的圆弧；采样弧上点以覆盖曲边。
            let (x1, y1) = self.current.expect("arc requires a current point");
            let x2 = to.x.as_f32();
            let y2 = to.y.as_f32();
            let radius = radii.x.as_f32();
            let mx = (x1 + x2) * 0.5;
            let my = (y1 + y2) * 0.5;
            let dx = (x1 - x2) * 0.5;
            let dy = (y1 - y2) * 0.5;
            let d2 = dx * dx + dy * dy;
            if d2 > 1e-9 && radius > 0.0 {
                let factor = ((radius * radius - d2).max(0.0) / d2).sqrt();
                let cx = mx + dy * factor;
                let cy = my - dx * factor;
                let start = (y1 - cy).atan2(x1 - cx);
                let mut end = (y2 - cy).atan2(x2 - cx);
                while end <= start {
                    end += std::f32::consts::TAU;
                }
                let steps = 8;
                for step in 1..=steps {
                    let t = step as f32 / steps as f32;
                    let angle = start + (end - start) * t;
                    self.points
                        .push((cx + radius * angle.cos(), cy + radius * angle.sin()));
                }
            }
            self.push(x2, y2);
        }

        fn close(&mut self) {}
    }

    #[test]
    fn cup_paths_stay_inside_the_cup_for_every_level() {
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(58.0), px(180.0)),
        };
        for step in 0..=100 {
            let water_top = 180.0 * (1.0 - step as f32 / 100.0);
            let mut water = RecordingPath::default();
            let water =
                fill_cup_water_path(&mut water, bounds, px(water_top), 16.0).map(|()| water);
            let mut air = RecordingPath::default();
            let air = fill_cup_air_path(&mut air, bounds, px(water_top), 16.0).map(|()| air);
            let paths = [(water, true), (air, false)];
            for (path, is_water) in paths {
                let Some(path) = path else { continue };
                assert!(!path.points.is_empty(), "level {step} produced no geometry");
                for (x, y) in &path.points {
                    // 圆角矩形包含判定：把点夹到内矩形，到内矩形距离不得越过半径。
                    let nearest_x = x.clamp(16.0, 42.0);
                    let nearest_y = y.clamp(16.0, 164.0);
                    let distance = ((x - nearest_x).powi(2) + (y - nearest_y).powi(2)).sqrt();
                    assert!(
                        distance <= 16.15,
                        "level {step}: ({x}, {y}) is outside the cup silhouette"
                    );
                    // 水面不得漫到水线以上，杯壁不得压到水线以下：
                    // 这条不变量能拓出水位落在上下圆角区时的几何错误。
                    if is_water {
                        assert!(
                            *y >= water_top - 0.01,
                            "level {step}: water vertex y {y} above the water line {water_top}"
                        );
                    } else {
                        assert!(
                            *y <= water_top + 0.01,
                            "level {step}: air vertex y {y} below the water line {water_top}"
                        );
                    }
                }
            }
        }
    }
}
