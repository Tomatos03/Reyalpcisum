//! 全屏歌词覆盖层：对齐参考 HTML 的 `.now-playing-overlay`。
//!
//! 返回值是绝对定位的不透明覆盖层；调用方应把它作为根视图的最后一个 child，
//! 以盖住导航栏和底部播放条。

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::{
    h_flex, transition, v_virtual_list, Easing, Interpolate, StyledExt as _, Transition,
    TransitionState, VirtualListScrollHandle,
};
use gpui::component::{tooltip::Tooltip, Icon};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    canvas, div, img, point, px, relative, size, AnyElement, App, Context, DispatchPhase,
    ElementId, Entity, FontWeight, Hitbox, HitboxBehavior, Hsla, InteractiveElement as _,
    IntoElement, MouseButton, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent,
    ObjectFit, ParentElement as _, SharedString, Size, StatefulInteractiveElement as _,
    StyleRefinement, Styled as _, StyledImage as _, Subscription, WeakEntity, Window,
};
use reyalpcisum_core::library::model::Lyric;
use reyalpcisum_core::player::controller::PlayerControllerCommand;
use reyalpcisum_core::player::model::LyricState;

use crate::playback::PlaybackCommand;
use tokio::sync::mpsc::UnboundedSender;

use super::component::text::measure_text_width;
use super::host::ActiveView;
use super::metrics as m;
use super::motion::{motion, set_hovered_and_notify};
use super::perf::{self, RenderKind};
use super::settings_store::ImmersiveViewMode;
use super::smooth_scroll::SmoothScroll;
use super::state::{ArtistRef, ProgressState, SharedState};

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
/// 紧凑模式纯歌词 ↔ 播放信息切换时长与轻微水平位移幅度。
const IMMERSIVE_COMPACT_TRANSITION_MS: u64 = 240;
const IMMERSIVE_COMPACT_SHIFT_PX: f32 = 12.0;
const IMMERSIVE_COMPACT_EDGE_EPSILON: f32 = 0.0001;
/// 紧凑模式顶部栏切换按钮与收起按钮之间的间距。
const IMMERSIVE_TOP_BAR_ACTION_GAP: f32 = 4.0;
/// 歌词全高尺寸规则（紧凑纯歌词与宽窗共用）。
const IMMERSIVE_LYRICS_FULL_HEIGHT_RATIO: f32 = 0.68;
const IMMERSIVE_LYRICS_FULL_MAX_HEIGHT: f32 = 570.0;

/// 窄窗紧凑模式下互斥展示的视图，仅保存于内存。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ImmersiveCompactView {
    #[default]
    Lyrics,
    Details,
}

impl ImmersiveCompactView {
    fn toggled(self) -> Self {
        match self {
            Self::Lyrics => Self::Details,
            Self::Details => Self::Lyrics,
        }
    }

    fn target_progress(self) -> f32 {
        match self {
            Self::Lyrics => 0.0,
            Self::Details => 1.0,
        }
    }
}

/// 紧凑模式切换时两层的透明度与水平位移：`progress` 0 为歌词、1 为播放信息。
#[derive(Clone, Copy, Debug, PartialEq)]
struct CompactLayerMotion {
    lyrics_opacity: f32,
    lyrics_shift: f32,
    details_opacity: f32,
    details_shift: f32,
}

fn compact_layer_motion(progress: f32) -> CompactLayerMotion {
    let progress = progress.clamp(0.0, 1.0);
    CompactLayerMotion {
        lyrics_opacity: 1.0 - progress,
        lyrics_shift: IMMERSIVE_COMPACT_SHIFT_PX * progress,
        details_opacity: progress,
        details_shift: -IMMERSIVE_COMPACT_SHIFT_PX * (1.0 - progress),
    }
}

/// 紧凑视图切换/进入动画统一使用的 240ms 缓动。
fn immersive_compact_transition() -> Transition {
    Transition::new(Duration::from_millis(IMMERSIVE_COMPACT_TRANSITION_MS)).easing(
        Easing::CubicBezier {
            x1: 0.25,
            y1: 0.1,
            x2: 0.25,
            y2: 1.0,
        },
    )
}

/// 过渡期间两层叠放；到达端点后只保留活动层，避免非活动层接收事件或撑高滚动区。
fn compact_layer_visibility(progress: f32) -> (bool, bool) {
    let progress = progress.clamp(0.0, 1.0);
    (
        progress < 1.0 - IMMERSIVE_COMPACT_EDGE_EPSILON,
        progress > IMMERSIVE_COMPACT_EDGE_EPSILON,
    )
}

/// 缩窄到窄档上限（900px，较原 1120px 约缩小 20%）时进入紧凑模式；
/// 无歌曲时保留居中空状态。
const IMMERSIVE_COMPACT_MAX_WIDTH: f32 = m::BREAKPOINT_IMMERSIVE_NARROW;

fn immersive_compact_active(viewport_width: f32, has_song: bool) -> bool {
    viewport_width <= IMMERSIVE_COMPACT_MAX_WIDTH && has_song
}

/// 单栏设置是否开启（有歌曲且非默认双栏）；开启时跨 900px 边界跳过双栏过渡。
fn immersive_single_setting(has_song: bool, mode: ImmersiveViewMode) -> bool {
    has_song && mode != ImmersiveViewMode::Both
}

/// 宽窗（>900px）单栏模式实际展示的单栏视图；默认双栏、无歌曲或窄窗时为 None。
fn immersive_wide_single_view(
    viewport_width: f32,
    has_song: bool,
    mode: ImmersiveViewMode,
) -> Option<ImmersiveCompactView> {
    if !has_song || viewport_width <= IMMERSIVE_COMPACT_MAX_WIDTH {
        return None;
    }
    match mode {
        ImmersiveViewMode::Both => None,
        ImmersiveViewMode::Lyrics => Some(ImmersiveCompactView::Lyrics),
        ImmersiveViewMode::Details => Some(ImmersiveCompactView::Details),
    }
}

/// 沉浸页主布局：窄窗紧凑模式与宽窗单栏复用同一紧凑几何，其余沿用原布局。
fn immersive_page_layout(
    viewport_width: f32,
    viewport_height: f32,
    has_song: bool,
    mode: ImmersiveViewMode,
) -> ImmersiveLayout {
    if immersive_compact_active(viewport_width, has_song)
        || immersive_wide_single_view(viewport_width, has_song, mode).is_some()
    {
        immersive_compact_layout(viewport_width, viewport_height)
    } else {
        immersive_layout(viewport_width, viewport_height)
    }
}

/// 紧凑模式下播放信息已等比缩放到舞台内，不再启用页面滚动；
/// 仅无歌曲的窄窗空态保留页面滚动兜底。
fn immersive_page_scrollable(viewport_width: f32, viewport_height: f32, has_song: bool) -> bool {
    let layout = immersive_layout(viewport_width, viewport_height);
    layout.scrollable && layout.narrow && !has_song
}

fn immersive_lyrics_full_max_height(viewport_height: f32) -> f32 {
    (viewport_height * IMMERSIVE_LYRICS_FULL_HEIGHT_RATIO).min(IMMERSIVE_LYRICS_FULL_MAX_HEIGHT)
}

/// 紧凑（及宽窗单栏）纯歌词高度：沿用全高规则，并限制在紧凑布局 stage 可视高度内，
/// 使歌词视口本身能在 stage 内垂直居中。
fn immersive_compact_lyrics_height(viewport_width: f32, viewport_height: f32) -> f32 {
    immersive_lyrics_full_max_height(viewport_height)
        .min(immersive_compact_layout(viewport_width, viewport_height).stage_inner_height())
}

/// 非紧凑宽窗的歌词视口与左栏/内容区等高，使上下边界对齐；
/// 窄窗紧凑与宽窗单栏（`single_column`）复用紧凑纯歌词高度规则，窄窗空态沿用原高度规则。
fn immersive_lyrics_viewport_height(
    viewport_width: f32,
    viewport_height: f32,
    narrow_blend: f32,
    single_column: bool,
) -> f32 {
    if single_column {
        return immersive_compact_lyrics_height(viewport_width, viewport_height);
    }
    if let Some(content_height) =
        immersive_layout(viewport_width, viewport_height).fixed_content_height
    {
        return content_height;
    }
    let narrow_max_height = (viewport_height * 0.5).clamp(260.0, 480.0);
    lerp_scalar(
        immersive_lyrics_full_max_height(viewport_height),
        narrow_max_height,
        narrow_blend,
    )
}

/// 歌词行槽位几何：所有行使用同一槽位高度并微调行间距，使视口恰好容纳
/// 整数行完整歌词；滚动偏移按槽位对齐，容器上下边缘不会切到半行文字。
#[derive(Clone, Copy, Debug, PartialEq)]
struct LyricsSlotLayout {
    row_height: f32,
    gap: f32,
    visible_rows: usize,
}

impl LyricsSlotLayout {
    fn pitch(self) -> f32 {
        self.row_height + self.gap
    }
}

/// 计算恰好放入视口的整数行布局。
///
/// VirtualList 会把每行高度和 gap 吸附到设备像素；这里同样按设备像素整数
/// 选择行数/行距，并向下取整，保证整块歌词高度不超过视口，剩余不足一行的
/// 余量留作空白，不会裁切最后一行。
fn lyrics_slot_layout(
    viewport_height: f32,
    base_row_height: f32,
    preferred_gap: f32,
    scale_factor: f32,
) -> LyricsSlotLayout {
    let scale = scale_factor.max(0.01);
    let height = viewport_height.max(0.0);
    let h_dev = (height * scale + 1e-4).floor().max(0.0) as i64;
    let row_dev = (base_row_height * scale).round().max(1.0) as i64;
    let preferred_gap_dev = (preferred_gap * scale).round().max(0.0) as i64;
    if h_dev <= row_dev || preferred_gap_dev <= 0 {
        return LyricsSlotLayout {
            row_height: h_dev as f32 / scale,
            gap: 0.0,
            visible_rows: 1,
        };
    }
    let ideal = (h_dev + preferred_gap_dev) as f32 / (row_dev + preferred_gap_dev) as f32;
    let floor = ideal.floor().max(1.0) as usize;
    let mut best: Option<(f32, LyricsSlotLayout)> = None;
    for rows in [floor, floor + 1] {
        if rows < 2 {
            continue;
        }
        let remaining = h_dev - rows as i64 * row_dev;
        if remaining < 0 {
            continue;
        }
        let gap_dev = remaining / (rows as i64 - 1);
        let score = (gap_dev - preferred_gap_dev).abs() as f32;
        if best
            .as_ref()
            .is_none_or(|(best_score, _)| score < *best_score)
        {
            best = Some((
                score,
                LyricsSlotLayout {
                    row_height: row_dev as f32 / scale,
                    gap: gap_dev as f32 / scale,
                    visible_rows: rows,
                },
            ));
        }
    }
    best.map(|(_, layout)| layout).unwrap_or(LyricsSlotLayout {
        row_height: h_dev as f32 / scale,
        gap: 0.0,
        visible_rows: 1,
    })
}
/// 歌词自动跟随目标（槽位对齐）：
/// - 开头：活跃歌词从顶部逐行下移；
/// - 中段：固定在中间槽位滚动；
/// - 结尾：到达最大滚动距离后继续逐行下移，最后一行贴住视口底部。
fn lyrics_follow_target(
    active_index: usize,
    total_rows: usize,
    visible_rows: usize,
    pitch: f32,
    content_height: f32,
    viewport_height: f32,
) -> f32 {
    if pitch <= 0.0 || total_rows == 0 {
        return 0.0;
    }
    let max_top = total_rows.saturating_sub(visible_rows);
    let center_slot = visible_rows.saturating_sub(1) / 2;
    let top_row = active_index.saturating_sub(center_slot).min(max_top);
    let max_scroll = (content_height - viewport_height).max(0.0);
    let offset = -(top_row as f32 * pitch);
    offset.max(-max_scroll)
}

/// 手动滚动停止后，把偏移吸附到最近的完整歌词行边界。
fn lyrics_snap_offset(
    offset: f32,
    pitch: f32,
    total_rows: usize,
    visible_rows: usize,
    content_height: f32,
    viewport_height: f32,
) -> f32 {
    if pitch <= 0.0 || total_rows == 0 {
        return 0.0;
    }
    let max_top = total_rows.saturating_sub(visible_rows);
    let top = (-offset / pitch).round().clamp(0.0, max_top as f32);
    let max_scroll = (content_height - viewport_height).max(0.0);
    let offset = -(top * pitch);
    offset.max(-max_scroll)
}

/// 把一次滚轮输入换算成整行步数：
/// - 离散滚轮（Lines）按系统行数换算为歌词行；
/// - 像素/触控板输入按歌词槽位间距累计，满半行步进一行，快速连续输入可一次多行。
fn wheel_row_steps(
    accum_rows: &mut f32,
    direction: &mut f32,
    delta_y: f32,
    pitch: f32,
    discrete_lines: bool,
) -> i32 {
    if pitch <= 0.0 || delta_y == 0.0 {
        return 0;
    }
    if discrete_lines {
        return delta_y.round() as i32;
    }
    if *direction != 0.0 && direction.signum() != delta_y.signum() {
        *accum_rows = 0.0;
    }
    *direction = delta_y.signum();
    *accum_rows += delta_y / pitch;
    let steps = accum_rows.round() as i32;
    if steps != 0 {
        *accum_rows -= steps as f32;
    }
    steps
}

/// 紧凑纯歌词沿用宽档的行距/留白/居中基准；非紧凑仍按窄档堆叠规则插值。
fn immersive_lyrics_line_blend(base_narrow_blend: f32, compact: bool) -> f32 {
    if compact {
        0.0
    } else {
        base_narrow_blend
    }
}

/// 过渡期歌词矩形：在真实宽窗右栏矩形与紧凑全宽歌词矩形之间线性插值。
fn lyrics_transition_rect(
    wide: &ImmersiveLayout,
    compact: &ImmersiveLayout,
    viewport_height: f32,
    progress: f32,
) -> (f32, f32, f32, f32) {
    let wide_height = wide.fixed_content_height.unwrap_or(0.0);
    let content_x = wide.padding_x + (wide.stage_width - wide.content_width) / 2.0;
    let left_x = content_x + wide.content_padding_x;
    let right_x = left_x + wide.left_width + wide.gap + IMMERSIVE_RIGHT_PAD_LEFT;
    let wide_rect = (
        right_x,
        (viewport_height - wide_height) / 2.0,
        (wide.right_width - IMMERSIVE_RIGHT_PAD_LEFT).max(0.0),
        wide_height,
    );
    let compact_height =
        immersive_lyrics_full_max_height(viewport_height).min(compact.stage_inner_height());
    let compact_rect = (
        compact.padding_x,
        (viewport_height - compact_height) / 2.0,
        compact.stage_width,
        compact_height,
    );
    let p = progress.clamp(0.0, 1.0);
    (
        lerp_scalar(wide_rect.0, compact_rect.0, p),
        lerp_scalar(wide_rect.1, compact_rect.1, p),
        lerp_scalar(wide_rect.2, compact_rect.2, p),
        lerp_scalar(wide_rect.3, compact_rect.3, p),
    )
}

/// 过渡期歌曲信息容器矩形：在实时宽窗左栏（按基准比例缩放并居中于左栏）
/// 与实时紧凑信息块矩形（舞台内居中）之间线性插值。
/// 两端都由当前视口实时计算，窗口继续缩放时矩形（含封面/文本缩放）同步线性变化。
fn details_transition_rect(
    wide: &ImmersiveLayout,
    compact: &ImmersiveLayout,
    viewport_height: f32,
    progress: f32,
) -> (f32, f32, f32, f32) {
    let wide_height = IMMERSIVE_COMPACT_DETAILS_HEIGHT * wide.details_scale;
    let wide_width = IMMERSIVE_COMPACT_DETAILS_WIDTH * wide.details_scale;
    let content_x = wide.padding_x + (wide.stage_width - wide.content_width) / 2.0;
    let left_x = content_x + wide.content_padding_x;
    let wide_rect = (
        left_x + (wide.left_width - wide_width) / 2.0,
        (viewport_height - wide_height) / 2.0,
        wide_width,
        wide_height,
    );

    let compact_height = IMMERSIVE_COMPACT_DETAILS_HEIGHT * compact.details_scale;
    let compact_width = IMMERSIVE_COMPACT_DETAILS_WIDTH * compact.details_scale;
    let compact_rect = (
        compact.padding_x + (compact.stage_width - compact_width) / 2.0,
        (viewport_height - compact_height) / 2.0,
        compact_width,
        compact_height,
    );

    let p = progress.clamp(0.0, 1.0);
    (
        lerp_scalar(wide_rect.0, compact_rect.0, p),
        lerp_scalar(wide_rect.1, compact_rect.1, p),
        lerp_scalar(wide_rect.2, compact_rect.2, p),
        lerp_scalar(wide_rect.3, compact_rect.3, p),
    )
}

/// 离开紧凑模式后到动画结束前，双栏布局中左栏淡入、歌词列右移。
fn compact_leave_active(compact: bool, narrow: bool, has_song: bool, progress: f32) -> bool {
    !compact && !narrow && has_song && progress > IMMERSIVE_COMPACT_EDGE_EPSILON
}

/// 离开紧凑过渡中歌词行的对齐权重：返回左右空 spacer 的 flex_grow。
/// `align_progress` 1 表示起始居中（两侧等宽），0 表示左对齐（空间全在右侧）；
/// 居中偏移占行内剩余宽度的比例为 `p / 2`。
fn lyrics_alignment_spacers(align_progress: f32) -> (f32, f32) {
    let p = align_progress.clamp(0.0, 1.0);
    (p, 2.0 - p)
}

/// 把容器矩形进度重参数化为行内对齐权重进度。
/// 过渡矩形左移/收窄时，若对齐权重直接跟随线性进度，较长/较短行都可能先左移再右移；
/// 乘以 `compact_width / transition_width` 后，歌词左边缘随进度 1→0 单调右移。
fn lyrics_alignment_progress(
    compact_progress: f32,
    compact_width: f32,
    transition_width: f32,
) -> f32 {
    let p = compact_progress.clamp(0.0, 1.0);
    if compact_width <= 0.0 || transition_width <= 0.0 {
        return p;
    }
    (compact_width * p / transition_width).clamp(0.0, 1.0)
}

/// 由实时视口与紧凑进入进度推导歌词过渡环境：
/// 返回（是否处于过渡、过渡歌词视口高度、离开紧凑时的对齐进度）。
fn lyrics_transition_env(
    viewport_width: f32,
    viewport_height: f32,
    has_song: bool,
    compact_enter_progress: f32,
    enter_allowed: bool,
) -> (bool, f32, f32) {
    let compact = immersive_compact_active(viewport_width, has_song);
    let narrow = immersive_layout(viewport_width, viewport_height).narrow;
    let enter_active =
        compact && enter_allowed && compact_enter_progress < 1.0 - IMMERSIVE_COMPACT_EDGE_EPSILON;
    let leave_active = compact_leave_active(compact, narrow, has_song, compact_enter_progress);
    if !enter_active && !leave_active {
        return (false, 0.0, 0.0);
    }
    let enter_clamped = compact_enter_progress.clamp(0.0, 1.0);
    let wide = immersive_wide_layout(viewport_width, viewport_height);
    let compact_layout = immersive_compact_layout(viewport_width, viewport_height);
    let rect = lyrics_transition_rect(&wide, &compact_layout, viewport_height, enter_clamped);
    let align_progress =
        lyrics_alignment_progress(enter_clamped, compact_layout.stage_width, rect.2);
    (true, rect.3, align_progress)
}

/// 歌词行实际渲染字号/字重：活跃行 24+3、700，其余行 21+3、580。
const IMMERSIVE_LYRIC_ACTIVE_FONT: f32 = 24.0;
const IMMERSIVE_LYRIC_FONT: f32 = 21.0;
const IMMERSIVE_LYRIC_FONT_SIZE_BUMP: f32 = 3.0;
const IMMERSIVE_LYRIC_ACTIVE_WEIGHT: f32 = 700.0;
/// 手动滚动停止后吸附到最近完整歌词行的时长。
const IMMERSIVE_LYRIC_SNAP_MS: u64 = 140;

/// 宽窗 content 内部左右固定留白。
const IMMERSIVE_CONTENT_PADDING_X: f32 = 40.0;
/// 左右两栏之间的固定间距。
const IMMERSIVE_CONTENT_GAP: f32 = 48.0;
/// content 高度随窗口高度线性变化的比例；高度不足时以顶部栏上下对称边界收口。
const IMMERSIVE_CONTENT_HEIGHT_RATIO: f32 = 0.78;
/// 宽窗左栏除封面外固定内容的高度（信息行 74 + 进度 46 + 播放控制 52 + 间距 75，
/// 约 247px，额外留少量余量），用于给弹性间距保留非负空间，避免矮窗时溢出。
const IMMERSIVE_LEFT_CHROME_HEIGHT: f32 = 252.0;

/// 窗口宽高综合权重：宽度 1120..1600、高度 720..960 线性归一化后取平均。
fn immersive_viewport_weight(viewport_width: f32, viewport_height: f32) -> f32 {
    let width_t = unit_clamp(viewport_width, m::BREAKPOINT_IMMERSIVE_MEDIUM, 1600.0);
    let height_t = unit_clamp(viewport_height, IMMERSIVE_SHORT_MAX_HEIGHT, 960.0);
    (width_t + height_t) * 0.5
}

/// 控件组间距随窗口宽高仅做微弱的线性变化（基准值上下浮动 5%）。
fn immersive_section_gap(base: f32, viewport_width: f32, viewport_height: f32) -> f32 {
    base * lerp_scalar(
        0.95,
        1.05,
        immersive_viewport_weight(viewport_width, viewport_height),
    )
}

/// 歌词字号随窗口宽高做轻微线性变化（基准值上下浮动 5%）。
fn immersive_lyric_font_scale(viewport_width: f32, viewport_height: f32) -> f32 {
    lerp_scalar(
        0.95,
        1.05,
        immersive_viewport_weight(viewport_width, viewport_height),
    )
}
/// 紧凑播放信息基准尺寸：列宽 430、封面 400，随可用舞台等比线性缩放。
const IMMERSIVE_COMPACT_DETAILS_WIDTH: f32 = 430.0;
const IMMERSIVE_COMPACT_DETAILS_ART: f32 = 400.0;
const IMMERSIVE_COMPACT_DETAILS_HEIGHT: f32 =
    IMMERSIVE_COMPACT_DETAILS_ART + IMMERSIVE_LEFT_CHROME_HEIGHT;
/// 信息行文字区右侧的按钮区宽度：4 个 36px 按钮、按钮间 3 个 3px 间距及 16px 文字区间距。
const IMMERSIVE_INFO_ACTIONS_WIDTH: f32 = 4.0 * 36.0 + 3.0 * 3.0 + 16.0;
/// 右栏内部左侧留白（与 `.pl(px(10.0))` 一致）。
const IMMERSIVE_RIGHT_PAD_LEFT: f32 = 10.0;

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

/// 沉浸页内容区在 stage 内的对称安全留白（取原上下留白的平均值）。
const IMMERSIVE_STAGE_PADDING_Y_WIDE: f32 = 27.0;
const IMMERSIVE_STAGE_PADDING_Y_NARROW: f32 = 24.0;

/// 沉浸页主内容的纯布局结果：尺寸、间距与滚动判定集中在这里，便于测试。
#[derive(Clone, Copy, Debug, PartialEq)]
struct ImmersiveLayout {
    narrow: bool,
    scrollable: bool,
    padding_x: f32,
    top_bar_height: f32,
    stage_width: f32,
    stage_height: f32,
    stage_padding_y: f32,
    gap: f32,
    content_padding_x: f32,
    fixed_content_height: Option<f32>,
    art_side: f32,
    left_width: f32,
    right_width: f32,
    content_width: f32,
    content_max_width: f32,
    /// 左栏内容整体等比缩放系数：紧凑模式按舞台适配，宽窗极矮时等比兜底，其余为 1。
    details_scale: f32,
}

/// 宽窗下 content 宽高为随窗口线性变化的固定值；内部左右两栏等分剩余宽度。
fn immersive_layout(viewport_width: f32, viewport_height: f32) -> ImmersiveLayout {
    immersive_layout_inner(viewport_width, viewport_height, 0)
}

/// 过渡动画使用的宽窗布局：即使宽度已进入紧凑档，也按当前窗口尺寸计算
/// 真实双栏左栏/右栏几何，让过渡容器仍随窗口线性变化。
fn immersive_wide_layout(viewport_width: f32, viewport_height: f32) -> ImmersiveLayout {
    immersive_layout_inner(viewport_width, viewport_height, 1)
}

/// 过渡动画使用的紧凑布局目标：即使宽度已超出紧凑档，也按紧凑几何计算终点。
fn immersive_compact_layout(viewport_width: f32, viewport_height: f32) -> ImmersiveLayout {
    immersive_layout_inner(viewport_width, viewport_height, 2)
}

fn immersive_layout_inner(viewport_width: f32, viewport_height: f32, mode: u8) -> ImmersiveLayout {
    let narrow = match mode {
        1 => false,
        2 => true,
        _ => viewport_width <= IMMERSIVE_COMPACT_MAX_WIDTH,
    };
    // 紧凑档冻结窄窗尺寸，避免 900..1020 之间的挤压中间态。
    let width_blend = if narrow {
        ImmersiveWidthBlend {
            narrow: 1.0,
            medium: 0.0,
            wide: 0.0,
        }
    } else {
        immersive_width_blend(viewport_width)
    };
    let short_weight = immersive_short_weight(viewport_height);
    let scrollable = narrow || short_weight > 0.0;
    let padding_x = width_blend.mix(20.0, 40.0, 48.0);
    let top_bar_height = lerp_scalar(68.0, 62.0, width_blend.narrow);
    let stage_width = (viewport_width - 2.0 * padding_x).max(0.0);
    let stage_height = (viewport_height - top_bar_height).max(0.0);
    let stage_padding_y = lerp_scalar(
        IMMERSIVE_STAGE_PADDING_Y_WIDE,
        IMMERSIVE_STAGE_PADDING_Y_NARROW,
        width_blend.narrow,
    );
    // 舞台内容盒高度：顶部栏与上下对称留白之间，紧凑播放信息在此范围内等比缩放。
    let stage_inner_height =
        (stage_height - stage_padding_y - (top_bar_height + stage_padding_y)).max(0.0);
    // 非窄档布局的容器宽度只随中/宽档线性变化，不因窗口进入窄档权重而整体塌缩；
    // 这样 900..1020 区间收窄时容器保持线性衔接，并与阈值处的紧凑全宽一致。
    let content_max_width = if narrow {
        430.0
    } else {
        950.0 * (width_blend.narrow + width_blend.medium) + 1100.0 * width_blend.wide
    };
    let content_width = stage_width.min(content_max_width);
    let gap = IMMERSIVE_CONTENT_GAP;
    let inner_width = (content_width - 2.0 * IMMERSIVE_CONTENT_PADDING_X).max(0.0);
    let column_width = ((inner_width - gap) / 2.0).max(0.0);
    // 歌曲信息块采用统一基准比例（430 × 652）；宽窗与紧凑模式都按可用宽高等比线性缩放。
    let (fixed_content_height, left_width, right_width, details_scale) = if narrow {
        let scale = (stage_width / IMMERSIVE_COMPACT_DETAILS_WIDTH)
            .min(stage_inner_height / IMMERSIVE_COMPACT_DETAILS_HEIGHT)
            .max(0.0);
        // 紧凑模式：播放信息保留左栏宽度并居中，歌词占满整个 stage 可用宽度。
        (None, content_width, stage_width, scale)
    } else {
        let max_content_height = (viewport_height * IMMERSIVE_CONTENT_HEIGHT_RATIO)
            .min((viewport_height - 2.0 * top_bar_height).max(0.0));
        let scale = (column_width / IMMERSIVE_COMPACT_DETAILS_WIDTH)
            .min(max_content_height / IMMERSIVE_COMPACT_DETAILS_HEIGHT)
            .max(0.0);
        let content_height = IMMERSIVE_COMPACT_DETAILS_HEIGHT * scale;
        (Some(content_height), column_width, column_width, scale)
    };
    let art_side = IMMERSIVE_COMPACT_DETAILS_ART * details_scale;
    ImmersiveLayout {
        narrow,
        scrollable,
        padding_x,
        top_bar_height,
        stage_width,
        stage_height,
        stage_padding_y,
        gap,
        content_padding_x: IMMERSIVE_CONTENT_PADDING_X,
        fixed_content_height,
        art_side,
        left_width,
        right_width,
        content_width,
        content_max_width,
        details_scale,
    }
}

impl ImmersiveLayout {
    /// stage 底部额外预留顶部栏高度，让内容在整窗内垂直居中，
    /// 同时滚动区域的顶部仍从顶部栏下方开始。
    fn stage_padding_bottom(&self) -> f32 {
        self.top_bar_height + self.stage_padding_y
    }

    /// stage 内容盒高度（扣除上下留白）；滚动区域高度与之一致。
    fn stage_inner_height(&self) -> f32 {
        (self.stage_height - self.stage_padding_y - self.stage_padding_bottom()).max(0.0)
    }
}

#[cfg(test)]
impl ImmersiveLayout {
    /// stage 的可用内容盒：左右为覆盖层内边距内区域，上下从顶部栏下方开始并预留底部对称区域。
    fn stage_rect(&self) -> LayoutRect {
        LayoutRect {
            x: self.padding_x,
            y: self.top_bar_height + self.stage_padding_y,
            width: self.stage_width,
            height: self.stage_inner_height(),
        }
    }

    fn content_height(&self, left_height: f32, right_height: f32) -> f32 {
        if let Some(height) = self.fixed_content_height {
            return height;
        }
        left_height.max(right_height)
    }

    /// content 在 stage（或滚动内容）中的纵向位置。
    fn content_top(&self, content_height: f32) -> f32 {
        let inner = self.stage_inner_height();
        if self.narrow && self.scrollable && content_height > inner {
            self.top_bar_height + self.stage_padding_y
        } else {
            let viewport_height = self.stage_height + self.top_bar_height;
            viewport_height / 2.0 - content_height / 2.0
        }
    }

    fn scroll_max_y(&self, content_height: f32) -> f32 {
        (content_height - self.stage_inner_height()).max(0.0)
    }

    fn content_rect(&self, left_height: f32, right_height: f32) -> LayoutRect {
        let height = self.content_height(left_height, right_height);
        LayoutRect {
            x: self.padding_x + (self.stage_width - self.content_width) / 2.0,
            y: self.content_top(height),
            width: self.content_width,
            height,
        }
    }

    fn left_rect(&self, left_height: f32, right_height: f32) -> LayoutRect {
        let content = self.content_rect(left_height, right_height);
        LayoutRect {
            x: content.x + self.content_padding_x,
            y: content.y,
            width: self.left_width,
            height: content.height,
        }
    }

    fn right_rect(&self, left_height: f32, right_height: f32) -> LayoutRect {
        let content = self.content_rect(left_height, right_height);
        LayoutRect {
            x: content.x + self.content_padding_x + self.left_width + self.gap,
            y: content.y,
            width: self.right_width,
            height: content.height,
        }
    }

    /// 紧凑纯歌词占满 stage 可用宽度，在 stage 内水平、垂直居中。
    fn compact_lyrics_rect(&self, lyrics_height: f32) -> LayoutRect {
        assert!(self.narrow);
        LayoutRect {
            x: self.padding_x,
            y: self.content_top(lyrics_height),
            width: self.stage_width,
            height: lyrics_height,
        }
    }

    /// 紧凑播放信息按基准尺寸等比线性缩放后，在 stage 内水平、垂直居中。
    fn compact_details_rect(&self) -> LayoutRect {
        assert!(self.narrow);
        let width = IMMERSIVE_COMPACT_DETAILS_WIDTH * self.details_scale;
        let height = IMMERSIVE_COMPACT_DETAILS_HEIGHT * self.details_scale;
        LayoutRect {
            x: self.padding_x + (self.stage_width - width) / 2.0,
            y: self.content_top(height),
            width,
            height,
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
struct LayoutRect {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

#[cfg(test)]
impl LayoutRect {
    fn center_x(self) -> f32 {
        self.x + self.width / 2.0
    }

    fn center_y(self) -> f32 {
        self.y + self.height / 2.0
    }
}

/// 活跃歌词换行时的一次平滑重定位；状态归 ImmersiveLyricsView 所有。
#[derive(Clone, Copy)]
struct LyricsFollowAnim {
    from: f32,
    to: f32,
    started_at: Instant,
    duration: Duration,
}

/// 歌词行虚拟列表几何：行高按目标字号计算，180ms 字号/字重过渡只影响绘制。
///
/// 首行只包含顶部留白（当前为 0，让最早歌词从顶部开始），末行包含底部留白，
/// 中间行之间由 VirtualList 的 gap 提供 17/19 间距。
#[derive(Clone, Copy, Debug, PartialEq)]
struct LyricsRowMetrics {
    inactive_height: f32,
    active_height: f32,
    gap: f32,
    padding_top: f32,
    padding_bottom: f32,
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
            + if index == 0 { self.padding_top } else { 0.0 }
            + if index + 1 == self.line_count {
                self.padding_bottom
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
            + self.padding_top
            + self.padding_bottom
            + self.gap * self.line_count.saturating_sub(1) as f32
            + active_extra
    }

    fn item_sizes(self) -> Vec<Size<gpui::Pixels>> {
        (0..self.line_count)
            .map(|ix| size(px(0.0), px(self.item_height(ix))))
            .collect()
    }
}

/// 歌词虚拟列表行高缓存键；生产几何中活跃/非活跃行高相同，
/// 换活跃行只需改样式，不应重建 item_sizes。
#[derive(Clone, Copy, Debug, PartialEq)]
struct LyricsRowMetricsKey {
    inactive_height: f32,
    active_height: f32,
    gap: f32,
    padding_top: f32,
    padding_bottom: f32,
    line_count: usize,
}

impl From<LyricsRowMetrics> for LyricsRowMetricsKey {
    fn from(metrics: LyricsRowMetrics) -> Self {
        Self {
            inactive_height: metrics.inactive_height,
            active_height: metrics.active_height,
            gap: metrics.gap,
            padding_top: metrics.padding_top,
            padding_bottom: metrics.padding_bottom,
            line_count: metrics.line_count,
        }
    }
}

/// 沉浸页每帧文案缓存：静态翻译按 locale 复用，曲目相关文本按来源值复用。
#[derive(Default)]
pub(crate) struct ImmersiveCopyCache {
    locale: SharedString,
    texts: HashMap<&'static str, SharedString>,
    track_id: Option<u64>,
    title: SharedString,
    artist: SharedString,
    /// 曲目首字母；封面兜底 monogram 复用同一份字符串。
    initial: SharedString,
    art_url: SharedString,
    hero_url: SharedString,
}

impl ImmersiveCopyCache {
    fn sync_locale(&mut self, locale: &str) {
        if self.locale.as_ref() != locale {
            self.locale = SharedString::from(locale.to_owned());
            self.texts.clear();
        }
    }

    fn text(&mut self, key: &'static str) -> SharedString {
        if let Some(text) = self.texts.get(key) {
            return text.clone();
        }
        let text = SharedString::from(t!(key));
        self.texts.insert(key, text.clone());
        text
    }

    fn sync_track(
        &mut self,
        song_id: Option<u64>,
        title: &str,
        artist: &str,
        art_url: Option<&str>,
    ) {
        let art_url = art_url.unwrap_or_default();
        if self.track_id == song_id
            && self.title.as_ref() == title
            && self.artist.as_ref() == artist
            && self.art_url.as_ref() == art_url
        {
            return;
        }
        self.track_id = song_id;
        self.title = SharedString::from(title.to_owned());
        self.artist = SharedString::from(artist.to_owned());
        self.initial = SharedString::from(
            title
                .chars()
                .next()
                .map(|c| c.to_string())
                .unwrap_or_default(),
        );
        self.art_url = SharedString::from(art_url.to_owned());
        self.hero_url = if art_url.is_empty() {
            SharedString::default()
        } else {
            SharedString::from(crate::image_url::hero(art_url))
        };
    }

    fn loop_mode_tooltip(&mut self, mode: LoopMode) -> SharedString {
        let key = match mode {
            LoopMode::All => "player.mode_repeat_all",
            LoopMode::One => "player.mode_repeat_one",
            LoopMode::Sequential => "player.mode_sequential",
        };
        self.text(key)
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

/// 空态/加载/失败状态的文案与是否显示重试按钮；父视图测宽与子视图渲染共用。
fn lyric_status_copy(state: LyricDisplayState) -> (String, String, bool) {
    match state {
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
        LyricDisplayState::Lyrics => unreachable!("lyrics state has its own render branch"),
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

/// 单行某一帧的过渡快照；在视图 render 主体中采样，虚拟列表闭包只读取。
#[derive(Clone, Copy, Debug, PartialEq)]
struct LyricRowStyle {
    color: Hsla,
    shift: f32,
    size: f32,
    weight: f32,
}

impl Interpolate for LyricRowStyle {
    fn interpolate(&self, target: &Self, progress: f32) -> Self {
        Self {
            color: self.color.interpolate(&target.color, progress),
            shift: self.shift.interpolate(&target.shift, progress),
            size: self.size.interpolate(&target.size, progress),
            weight: self.weight.interpolate(&target.weight, progress),
        }
    }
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

/// 某行角色的目标样式；过渡由视图持有的 `TransitionState` 采样。
fn lyric_row_target(role: LyricRowRole, active_font: f32, lyric_font: f32) -> LyricRowStyle {
    let active = role == LyricRowRole::Active;
    let color = if active {
        m::immersive_text()
    } else if role == LyricRowRole::Next {
        m::alpha(0xFFFFFF70)
    } else {
        m::alpha(0xFFFFFF38)
    };
    LyricRowStyle {
        color,
        shift: if active { 4.0 } else { 0.0 },
        size: if active { active_font } else { lyric_font },
        weight: if active {
            IMMERSIVE_LYRIC_ACTIVE_WEIGHT
        } else {
            580.0
        },
    }
}

/// 进度观察过滤键：歌曲、歌词展示态、活跃行与歌词实例。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LyricsProgressKey {
    song_id: Option<u64>,
    display_state: LyricDisplayState,
    active_index: Option<usize>,
    lyric_ptr: usize,
}

fn lyrics_progress_key(shared: &SharedState, progress: &ProgressState) -> LyricsProgressKey {
    let player = shared.player();
    let lyric = player.lyric_arc();
    LyricsProgressKey {
        song_id: player.song_id(),
        display_state: lyric_display_state(player.lyric_state()),
        active_index: lyric.line_index_at(progress.display_position(shared)),
        lyric_ptr: Arc::as_ptr(&lyric) as usize,
    }
}

/// SharedState 歌词相关过滤键：展示开关、歌曲、展示态与歌词实例身份。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LyricsSharedKey {
    show_lyrics: bool,
    song_id: Option<u64>,
    display_state: LyricDisplayState,
    lyric_ptr: usize,
}

fn lyrics_shared_key(shared: &SharedState) -> LyricsSharedKey {
    let player = shared.player();
    LyricsSharedKey {
        show_lyrics: shared.show_lyrics(),
        song_id: player.song_id(),
        display_state: lyric_display_state(player.lyric_state()),
        lyric_ptr: Arc::as_ptr(&player.lyric_arc()) as usize,
    }
}

/// 父子视图共享的紧凑进入过渡状态；各自渲染期采样同一实例与目标。
pub(crate) struct ImmersiveTransition {
    compact_enter: TransitionState<f32>,
    /// 进入叠加过渡只在紧凑歌词页启用；紧凑信息页走 epoch keyed 过渡。
    enter_allowed: Cell<bool>,
    /// 宽窗单栏模式当前展示的单栏视图；默认双栏或窄窗紧凑时为 None。
    wide_single: Cell<Option<ImmersiveCompactView>>,
    /// 单栏设置是否开启；开启时跳过跨 900px 边界的双栏叠加过渡。
    single_setting: Cell<bool>,
}

impl Default for ImmersiveTransition {
    fn default() -> Self {
        Self {
            compact_enter: TransitionState::default(),
            enter_allowed: Cell::new(true),
            wide_single: Cell::new(None),
            single_setting: Cell::new(false),
        }
    }
}

impl ImmersiveTransition {
    pub(crate) fn compact_enter(&self) -> TransitionState<f32> {
        self.compact_enter.clone()
    }

    pub(crate) fn set_enter_allowed(&self, allowed: bool) {
        self.enter_allowed.set(allowed);
    }

    fn enter_allowed(&self) -> bool {
        self.enter_allowed.get()
    }

    fn set_single_column(&self, wide_single: Option<ImmersiveCompactView>, setting: bool) {
        self.wide_single.set(wide_single);
        self.single_setting.set(setting);
    }

    fn wide_single(&self) -> Option<ImmersiveCompactView> {
        self.wide_single.get()
    }

    fn single_setting(&self) -> bool {
        self.single_setting.get()
    }
}

/// 采样紧凑进入进度：紧凑档目标 1.0，其余 0.0。
/// 后续动画帧由 `TransitionState::sample` 内部的 request_animation_frame 驱动。
fn sample_compact_enter(
    state: &TransitionState<f32>,
    compact: bool,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    state
        .sample(
            if compact { 1.0 } else { 0.0 },
            immersive_compact_transition(),
            window,
            cx,
        )
        .value
}

fn build_line_texts(lyric: &Arc<Lyric>) -> Rc<Vec<SharedString>> {
    Rc::new(
        lyric
            .lines()
            .iter()
            .map(|line| SharedString::from(line.text().to_owned()))
            .collect::<Vec<_>>(),
    )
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
    _smooth_scroll_subscription: Subscription,
    /// 与父视图共享的紧凑进入过渡状态。
    immersive_transition: Entity<ImmersiveTransition>,
    /// 缓存的实时视口与缩放；由窗口 bounds observer 更新。
    viewport_size: Size<gpui::Pixels>,
    scale_factor: f32,
    _bounds_subscription: Subscription,
    centered_lyric: Option<usize>,
    active_lyric_index: Option<usize>,
    /// 上一帧的歌曲 ID，用于在切歌时重置滚动交互状态。
    lyric_song_id: Option<u64>,
    follow_anim: Option<LyricsFollowAnim>,
    /// 手动滚动后等待吸附；自动跟随时为 false。
    user_scrolled: bool,
    /// 上一帧的槽位几何（pitch、最大顶行）用于窗口缩放/高度变化时重新对齐。
    last_scroll_layout: Option<(u32, usize)>,
    /// 最近一帧的歌词槽位几何，供滚轮按整行步进使用。
    scroll_pitch: f32,
    scroll_max_top: usize,
    scroll_max_scroll: f32,
    /// 像素滚轮/触控板累计的未满一行滚动量（单位：行）及最近方向。
    wheel_accum_rows: f32,
    wheel_direction: f32,
    row_metrics_cache: Option<(LyricsRowMetricsKey, Rc<Vec<Size<gpui::Pixels>>>)>,
    line_texts_cache: Option<(Arc<Lyric>, Rc<Vec<SharedString>>)>,
    /// 最近一次响应/渲染的进度过滤键，避免同活跃行的 20Hz 进度触发重绘。
    last_lyrics_progress_key: Option<LyricsProgressKey>,
    /// 最近一次观察到的歌词相关 SharedState 过滤键。
    last_lyrics_shared_key: LyricsSharedKey,
    /// 活跃行及前后行的 caller-owned 过渡状态，按绝对行索引最多保留 3 条。
    lyric_row_transitions: HashMap<usize, TransitionState<LyricRowStyle>>,
}

impl ImmersiveLyricsView {
    pub(super) fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        shared: Entity<SharedState>,
        progress: Entity<ProgressState>,
        smooth_scroll: Entity<SmoothScroll>,
        immersive_transition: Entity<ImmersiveTransition>,
        commands: UnboundedSender<PlaybackCommand>,
    ) -> Self {
        let progress_subscription = cx.observe(&progress, |this, _, cx| {
            let key = {
                let shared = this.shared.read(cx);
                let progress = this.progress.read(cx);
                lyrics_progress_key(shared, progress)
            };
            if this.last_lyrics_progress_key != Some(key) {
                this.last_lyrics_progress_key = Some(key);
                cx.notify();
            }
        });
        let shared_subscription = cx.observe(&shared, |this, _, cx| {
            let key = lyrics_shared_key(this.shared.read(cx));
            if this.last_lyrics_shared_key != key {
                this.last_lyrics_shared_key = key;
                if !key.show_lyrics {
                    this.line_texts_cache = None;
                }
                cx.notify();
            }
        });
        let last_lyrics_shared_key = lyrics_shared_key(shared.read(cx));
        let smooth_scroll_subscription = cx.observe(&smooth_scroll, |_, _, cx| cx.notify());
        let viewport_size = m::window_content_size(window);
        let scale_factor = window.scale_factor();
        let bounds_subscription = cx.observe_window_bounds(window, |this, window, cx| {
            let viewport_size = m::window_content_size(window);
            let scale_factor = window.scale_factor();
            if this.viewport_size != viewport_size || this.scale_factor != scale_factor {
                this.viewport_size = viewport_size;
                this.scale_factor = scale_factor;
                cx.notify();
            }
        });
        Self {
            shared,
            progress,
            _progress_subscription: progress_subscription,
            _shared_subscription: shared_subscription,
            commands,
            scroll: VirtualListScrollHandle::new(),
            smooth_scroll,
            _smooth_scroll_subscription: smooth_scroll_subscription,
            immersive_transition,
            viewport_size,
            scale_factor,
            _bounds_subscription: bounds_subscription,
            centered_lyric: None,
            active_lyric_index: None,
            lyric_song_id: None,
            follow_anim: None,
            user_scrolled: false,
            last_scroll_layout: None,
            scroll_pitch: 0.0,
            scroll_max_top: 0,
            scroll_max_scroll: 0.0,
            wheel_accum_rows: 0.0,
            wheel_direction: 0.0,
            row_metrics_cache: None,
            line_texts_cache: None,
            last_lyrics_progress_key: None,
            last_lyrics_shared_key,
            lyric_row_transitions: HashMap::new(),
        }
    }

    fn cached_item_sizes(&mut self, metrics: LyricsRowMetrics) -> Rc<Vec<Size<gpui::Pixels>>> {
        let key = LyricsRowMetricsKey::from(metrics);
        if let Some((cached, sizes)) = &self.row_metrics_cache {
            if *cached == key {
                return Rc::clone(sizes);
            }
        }
        let sizes = Rc::new(metrics.item_sizes());
        self.row_metrics_cache = Some((key, Rc::clone(&sizes)));
        sizes
    }

    fn cached_line_texts(&mut self, lyric: &Arc<Lyric>) -> Rc<Vec<SharedString>> {
        if let Some((cached, texts)) = &self.line_texts_cache {
            if Arc::ptr_eq(cached, lyric) {
                return Rc::clone(texts);
            }
        }
        let texts = build_line_texts(lyric);
        self.line_texts_cache = Some((Arc::clone(lyric), Rc::clone(&texts)));
        texts
    }

    /// 供 AppShell 每帧统一注册可滚动区域，共享同一 `ScrollHandle` 状态与最新 bounds。
    pub(super) fn scroll_handle(&self) -> gpui::ScrollHandle {
        self.scroll.base_handle().clone()
    }

    /// 用户滚动/按下歌词时中断自动居中；程序化 set_offset 不会产生 ScrollEvent。
    pub(super) fn interrupt_follow(&mut self) {
        self.follow_anim = None;
        self.centered_lyric = self.active_lyric_index;
        self.user_scrolled = true;
    }

    /// 歌词区滚轮按整行步进：离散滚轮一格一行，像素/触控板累计到半行后移动一行。
    /// 快速连续滚动会基于尚未完成的目标行继续累加，不会丢步或停在半行。
    pub(super) fn scroll_by_wheel(
        &mut self,
        delta_y: f32,
        discrete_lines: bool,
        cx: &mut Context<Self>,
    ) {
        let pitch = self.scroll_pitch;
        if pitch <= 0.0 || delta_y == 0.0 {
            return;
        }
        // GPUI 滚轮增量与滚动偏移同向（正增量向上滚），换算成行号时取反。
        let delta_y = -delta_y;
        let was_user = self.user_scrolled;
        let actual_offset = self.scroll.offset().y.as_f32();
        let base_row = if was_user {
            self.follow_anim
                .map(|anim| (-anim.to / pitch).round())
                .unwrap_or_else(|| (-actual_offset / pitch).round())
        } else {
            (-actual_offset / pitch).round()
        };
        self.user_scrolled = true;
        self.centered_lyric = self.active_lyric_index;
        if !was_user {
            self.follow_anim = None;
        }
        let steps = wheel_row_steps(
            &mut self.wheel_accum_rows,
            &mut self.wheel_direction,
            delta_y,
            pitch,
            discrete_lines,
        );
        if steps == 0 {
            return;
        }
        let max_top = self.scroll_max_top as i32;
        let target_row = (base_row as i32 + steps).clamp(0, max_top);
        let target = (-(target_row as f32 * pitch)).max(-self.scroll_max_scroll);
        let current = self.scroll.offset().y.as_f32();
        let target_changed = self
            .follow_anim
            .map_or(true, |anim| (anim.to - target).abs() > 0.01);
        if (current - target).abs() > 0.01 && target_changed {
            let rows_moved = (target_row - base_row as i32).abs().max(1) as u64;
            self.follow_anim = Some(LyricsFollowAnim {
                from: current,
                to: target,
                started_at: Instant::now(),
                duration: Duration::from_millis((150 + rows_moved * 24).clamp(150, 300)),
            });
        }
        cx.notify();
    }
}

impl gpui::Render for ImmersiveLyricsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        perf::note_render(RenderKind::ImmersiveLyrics);
        let viewport = self.viewport_size;
        let viewport_width = viewport.width.as_f32();
        let viewport_height = viewport.height.as_f32();
        let base_narrow_blend = immersive_width_blend(viewport_width).narrow;
        let position = {
            let progress = self.progress.read(cx);
            let shared = self.shared.read(cx);
            progress.display_position(&shared)
        };
        // 借用的 guard 必须在这里释放，后面 transition 需要可变 cx。
        let (lyric, display_state, song_id, show_lyrics) = {
            let shared = self.shared.read(cx);
            let player = shared.player();
            (
                player.lyric_arc(),
                lyric_display_state(player.lyric_state()),
                player.song_id(),
                shared.show_lyrics(),
            )
        };
        let song_changed = self.lyric_song_id != song_id;
        if song_changed || display_state != LyricDisplayState::Lyrics || !show_lyrics {
            self.line_texts_cache = None;
        }

        let active_index = lyric.line_index_at(position);
        // 与进度 observer 使用同一过滤键，render 主动更新防止误判。
        self.last_lyrics_progress_key = Some(LyricsProgressKey {
            song_id,
            display_state,
            active_index,
            lyric_ptr: Arc::as_ptr(&lyric) as usize,
        });
        let font_scale = immersive_lyric_font_scale(viewport_width, viewport_height);
        let active_font = IMMERSIVE_LYRIC_ACTIVE_FONT * font_scale;
        let lyric_font = IMMERSIVE_LYRIC_FONT * font_scale;
        let font_bump = IMMERSIVE_LYRIC_FONT_SIZE_BUMP * font_scale;
        let compact = immersive_compact_active(viewport_width, song_id.is_some());
        let (compact_enter_state, enter_allowed, wide_single, single_setting) = {
            let transition = self.immersive_transition.read(cx);
            (
                transition.compact_enter(),
                transition.enter_allowed(),
                transition.wide_single(),
                transition.single_setting(),
            )
        };
        // 窄窗紧凑模式与宽窗单栏共用居中单栏样式。
        let single_column = compact || wide_single.is_some();
        let compact_enter_progress =
            sample_compact_enter(&compact_enter_state, compact, window, cx);
        let (lyrics_transition_active, transition_height, transition_align_progress) =
            if single_setting {
                (false, 0.0, 0.0)
            } else {
                lyrics_transition_env(
                    viewport_width,
                    viewport_height,
                    song_id.is_some(),
                    compact_enter_progress,
                    enter_allowed,
                )
            };
        // 紧凑纯歌词使用全宽/全高布局：行距、首末留白与居中基准都沿用宽档规则。
        let narrow_blend = immersive_lyrics_line_blend(base_narrow_blend, single_column);
        let lyrics_max_height = if lyrics_transition_active {
            transition_height
        } else {
            immersive_lyrics_viewport_height(
                viewport_width,
                viewport_height,
                narrow_blend,
                single_column,
            )
        };
        // 离开紧凑过渡期间用行内 spacer 连续插值居中 → 左对齐；
        // 进入紧凑与静态紧凑仍保持原来的居中渲染路径。
        let leave_align_progress = (!compact && lyrics_transition_active)
            .then(|| transition_align_progress.clamp(0.0, 1.0));
        let static_centered = single_column && leave_align_progress.is_none();
        let line_count = lyric.lines().len();
        let preferred_gap = lerp_scalar(19.0, 17.0, narrow_blend);
        // 所有歌词行共用同一槽位高度，并微调行间距让视口恰好容纳整数行，
        // 保证容器上下边缘始终切在完整行边界上。
        let base_row_height = active_font * 1.5 + 4.0;
        let slots = lyrics_slot_layout(
            lyrics_max_height,
            base_row_height,
            preferred_gap,
            self.scale_factor,
        );
        let pitch = slots.pitch();
        let max_top = line_count.saturating_sub(slots.visible_rows);
        self.scroll_pitch = pitch;
        self.scroll_max_top = max_top;
        let metrics = LyricsRowMetrics {
            inactive_height: slots.row_height,
            active_height: slots.row_height,
            gap: slots.gap,
            padding_top: 0.0,
            padding_bottom: 0.0,
            active_index,
            line_count,
        };
        let content_height = metrics.content_height();
        self.scroll_max_scroll = (content_height - lyrics_max_height).max(0.0);

        let layout_key = Some((pitch.to_bits(), max_top));
        let geometry_changed = self.last_scroll_layout != layout_key;
        self.last_scroll_layout = layout_key;
        self.active_lyric_index = active_index;
        self.lyric_song_id = song_id;
        if song_changed || display_state != LyricDisplayState::Lyrics {
            self.centered_lyric = None;
            self.follow_anim = None;
            self.user_scrolled = false;
            self.wheel_accum_rows = 0.0;
            self.wheel_direction = 0.0;
        }
        if active_index.is_none() {
            // 前奏阶段（第一句之前）保留手动滚动与吸附动画；
            // 无手动滚动时清除残留的自动居中动画，避免 seek 回前奏后继续驱动偏移。
            self.centered_lyric = None;
            if !self.user_scrolled {
                self.follow_anim = None;
            }
        } else if let Some(index) = active_index {
            let active_changed = self.centered_lyric != Some(index);
            if active_changed {
                self.centered_lyric = Some(index);
                self.user_scrolled = false;
                self.wheel_accum_rows = 0.0;
                self.wheel_direction = 0.0;
            }
            if active_changed || (geometry_changed && !self.user_scrolled) {
                let target = lyrics_follow_target(
                    index,
                    line_count,
                    slots.visible_rows,
                    pitch,
                    content_height,
                    lyrics_max_height,
                );
                if active_changed {
                    self.follow_anim = Some(LyricsFollowAnim {
                        from: self.scroll.offset().y.as_f32(),
                        to: target,
                        started_at: Instant::now(),
                        duration: Duration::from_millis(380),
                    });
                } else {
                    // 窗口高度变化时槽位几何逐帧变化，直接对齐到新的行边界，
                    // 避免重复启动动画停在半行位置导致首/末行闪现。
                    self.follow_anim = None;
                    self.scroll.set_offset(point(px(0.0), px(target)));
                }
            }
        }
        // 手动滚动惯性结束后，吸附到最近完整行边界（不改变用户滚动到的位置语义）。
        let smooth_animating = self
            .smooth_scroll
            .read(cx)
            .is_animating("immersive-lyrics-lines");
        if self.follow_anim.is_none() && self.user_scrolled && !smooth_animating {
            let current = self.scroll.offset().y.as_f32();
            let snapped = lyrics_snap_offset(
                current,
                pitch,
                line_count,
                slots.visible_rows,
                content_height,
                lyrics_max_height,
            );
            if geometry_changed {
                // 窗口高度变化时手动滚动位置也直接对齐到新的行边界。
                if (current - snapped).abs() > 0.01 {
                    self.scroll.set_offset(point(px(0.0), px(snapped)));
                }
            } else if (current - snapped).abs() > 1.0 {
                self.follow_anim = Some(LyricsFollowAnim {
                    from: current,
                    to: snapped,
                    started_at: Instant::now(),
                    duration: Duration::from_millis(IMMERSIVE_LYRIC_SNAP_MS),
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
        // 行过渡状态归视图所有，避免 cached 视图跳过渲染时 keyed 状态被回收；
        // 虚拟列表闭包只读取本帧快照，每帧采样固定 3 行。
        let motion = active_index.map(|index| {
            let mut sample_row = |row_index: usize, role: LyricRowRole| {
                let target = lyric_row_target(role, active_font, lyric_font);
                self.lyric_row_transitions
                    .entry(row_index)
                    .or_default()
                    .sample(target, lyric_transition.clone(), window, cx)
                    .value
            };
            let active = sample_row(index, LyricRowRole::Active);
            let next = (index + 1 < line_count).then(|| sample_row(index + 1, LyricRowRole::Next));
            let previous = index
                .checked_sub(1)
                .map(|previous| sample_row(previous, LyricRowRole::Previous));
            drop(sample_row);
            // 只保留活跃行与前后行的状态，最多 3 条。
            self.lyric_row_transitions
                .retain(|row_index, _| row_index.abs_diff(index) <= 1);
            LyricsMotion {
                active_index: index,
                active,
                next,
                previous,
            }
        });
        if active_index.is_none() {
            self.lyric_row_transitions.clear();
        }
        let content: AnyElement = if display_state != LyricDisplayState::Lyrics {
            let (title, detail, can_retry) = lyric_status_copy(display_state);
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
            let line_texts = if show_lyrics {
                self.cached_line_texts(&lyric)
            } else {
                // 关闭过渡期间不再保留上一首的文本缓存。
                build_line_texts(&lyric)
            };
            let list_height = content_height.min(lyrics_max_height);
            let item_sizes = self.cached_item_sizes(metrics);
            v_virtual_list(
                cx.entity(),
                "immersive-lyrics-lines",
                item_sizes,
                move |this, visible_range, _window, _cx| {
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
                        // 绝对行索引保证虚拟列表滚动时身份稳定，且不会与窗口内
                        // 相对下标或重复文本/时间戳冲突。
                        let id = ElementId::named_usize("immersive-lyric", ix);
                        let commands = commands.clone();
                        let seek = line.time();
                        let row_inner = div()
                            .id(id)
                            .w_full()
                            .h_full()
                            .flex()
                            .items_center()
                            .when(static_centered, |el| el.justify_center())
                            .py(px(2.0))
                            .pl(px(shift))
                            .when(static_centered, |el| el.text_center())
                            .rounded(m::radius_sm())
                            .text_size(px(size + font_bump))
                            .line_height(px(size * 1.5))
                            .font_weight(FontWeight(weight))
                            .text_color(color)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .hover(|style| style.text_color(m::alpha(0xFFFFFF9E)))
                            .active(|style| style.opacity(0.85))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, _, _| {
                                let _ = commands.send(PlaybackCommand::Player(
                                    PlayerControllerCommand::Seek { position: seek },
                                ));
                            });
                        // 所有行（包括活跃行）整行渲染，活跃行整行统一高亮。
                        // 离开紧凑过渡中左右空 spacer 按进度分配剩余宽度，
                        // 使短行/长行都从紧凑居中位置连续右移到宽窗左对齐位置。
                        let row_inner = if let Some(progress) = leave_align_progress {
                            let (left_grow, right_grow) = lyrics_alignment_spacers(progress);
                            row_inner
                                .child(div().flex_grow(left_grow).flex_basis(relative(0.0)))
                                .child(
                                    div()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(line_texts[ix].clone()),
                                )
                                .child(div().flex_grow(right_grow).flex_basis(relative(0.0)))
                        } else {
                            row_inner.child(
                                div()
                                    .w_full()
                                    .when(static_centered, |el| el.text_center())
                                    .child(line_texts[ix].clone()),
                            )
                        };
                        rows.push(
                            div()
                                .w_full()
                                .h(px(metrics.item_height(ix)))
                                .when(ix == 0, |el| el.pt(px(metrics.padding_top)))
                                .when(ix + 1 == line_count, |el| el.pb(px(metrics.padding_bottom)))
                                .child(row_inner),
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

        // 外层只负责事件；宽窗时铺满右栏高度，歌词视口与内容区上下边界对齐。
        // 紧凑模式（含进入过渡）使用与过渡目标一致的完整歌词容器高度并垂直居中内容，
        // 保证过渡结束与静态紧凑渲染无缝衔接。
        let shell = div().id("immersive-lyrics-shell").w_full();
        let shell = if single_column {
            shell
                .when(lyrics_transition_active, |el| el.h_full())
                .when(!lyrics_transition_active, |el| el.h(px(lyrics_max_height)))
                .flex()
                .flex_col()
                .justify_center()
        } else {
            shell.h_full().flex().flex_col()
        };
        shell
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

/// 按显示秒数缓存 `MM:SS` 文本；秒数未变时复用同一份 SharedString。
fn cached_clock_text(cache: &mut Option<(u64, SharedString)>, value: Duration) -> SharedString {
    let secs = value.as_secs();
    if let Some((cached_secs, text)) = cache {
        if *cached_secs == secs {
            return text.clone();
        }
    }
    let text = SharedString::from(super::player::clock(Duration::from_secs(secs)));
    *cache = Some((secs, text.clone()));
    text
}

/// 沉浸页进度条与时间：同样只依赖高频进度，独立渲染。
pub(super) struct ImmersiveProgressView {
    shared: Entity<SharedState>,
    progress: Entity<ProgressState>,
    /// 缓存子视图不会因“读取的普通 Entity” notify 而失效，必须显式观察。
    _progress_subscription: Subscription,
    _shared_subscription: Subscription,
    /// 构造时解析一次，渲染帧内不再加锁读取 ActiveView。
    active_view: Option<WeakEntity<super::AppShell>>,
    /// 最近一次读取的拖动预览与缩放，用于过滤 shared 通知。
    last_scrub_preview: Option<(f32, Duration)>,
    last_details_scale: f32,
    shown_clock: Option<(u64, SharedString)>,
    duration_clock: Option<(u64, SharedString)>,
}

impl ImmersiveProgressView {
    pub(super) fn new(
        cx: &mut Context<Self>,
        shared: Entity<SharedState>,
        progress: Entity<ProgressState>,
        active_view: ActiveView,
    ) -> Self {
        let progress_subscription = cx.observe(&progress, |_, _, cx| cx.notify());
        let shared_subscription = cx.observe(&shared, |this, _, cx| {
            let (scrub_preview, details_scale) = {
                let shared = this.shared.read(cx);
                (shared.scrub_preview(), shared.immersive_details_scale())
            };
            if this.last_scrub_preview != scrub_preview || this.last_details_scale != details_scale
            {
                this.last_scrub_preview = scrub_preview;
                this.last_details_scale = details_scale;
                cx.notify();
            }
        });
        let (last_scrub_preview, last_details_scale) = {
            let shared = shared.read(cx);
            (shared.scrub_preview(), shared.immersive_details_scale())
        };
        let active_view = active_view.lock().ok().and_then(|guard| guard.clone());
        Self {
            shared,
            progress,
            _progress_subscription: progress_subscription,
            _shared_subscription: shared_subscription,
            active_view,
            last_scrub_preview,
            last_details_scale,
            shown_clock: None,
            duration_clock: None,
        }
    }
}

impl gpui::Render for ImmersiveProgressView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        perf::note_render(RenderKind::ImmersiveProgress);
        let text = |value: f32| m::text_px(value);
        let (position, duration, scrub, scale) = {
            let progress = self.progress.read(cx);
            let shared = self.shared.read(cx);
            (
                progress.display_position(&shared),
                progress.duration(),
                shared.scrub_preview(),
                shared.immersive_details_scale(),
            )
        };
        // 父视图同步缩放后再渲染本视图，更新基线避免后续 shared 通知重复刷新。
        self.last_scrub_preview = scrub;
        self.last_details_scale = scale;
        let progress_ratio = match scrub {
            Some((fraction, _)) => fraction,
            None if duration.is_zero() => 0.0,
            None => (position.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0) as f32,
        };
        let shown_position = scrub.map(|(_, target)| target).unwrap_or(position);
        let shown_text = cached_clock_text(&mut self.shown_clock, shown_position);
        let duration_text = cached_clock_text(&mut self.duration_clock, duration);

        div()
            .w_full()
            .v_flex()
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(16.0 * scale))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(px(6.0 * scale))
                            .h(px(4.0 * scale))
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
                        let view = self.active_view.clone();
                        canvas(
                            move |bounds, window, _| {
                                window.insert_hitbox(bounds, HitboxBehavior::Normal)
                            },
                            move |_, hitbox, window, _| {
                                if let Some(view) = view.as_ref() {
                                    super::player::register_scrub_pointer(window, view, &hitbox);
                                }
                            },
                        )
                        .absolute()
                        .inset_0()
                    }),
            )
            .child(
                div()
                    .mt(px(7.0 * scale))
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(text(11.0).as_f32() * scale))
                    .text_color(m::alpha(0xFFFFFF9E))
                    .child(shown_text)
                    .child(duration_text),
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
    tooltip: SharedString,
    action: F,
    window: &mut Window,
    cx: &mut Context<V>,
) -> AnyElement
where
    V: 'static,
    F: Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
{
    let pressed_opacity = if dim { 0.38 } else { 0.92 };
    let hover_target = window.current_view();
    let hovered = crate::motion::hovered_page(id);
    // 静态元组 key 避免每个按钮每帧格式化 String。
    let hover_t = transition(
        (id, "hover"),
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
        .on_hover(move |hovered, _, cx| set_hovered_and_notify(cx, hover_target, id, *hovered))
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
    /// 最近一次观察到的音量浮层展示依赖，用于过滤 shared 通知。
    last_immersive_volume_open: bool,
    last_details_scale: f32,
}

impl ImmersiveVolumeView {
    pub(super) fn new(
        cx: &mut Context<Self>,
        shared: Entity<SharedState>,
        volume: Entity<VolumeState>,
    ) -> Self {
        let volume_subscription = cx.observe(&volume, |_, _, cx| cx.notify());
        let shared_subscription = cx.observe(&shared, |this, _, cx| {
            let (open, details_scale) = {
                let shared = this.shared.read(cx);
                (
                    shared.immersive_volume_open(),
                    shared.immersive_details_scale(),
                )
            };
            if this.last_immersive_volume_open != open || this.last_details_scale != details_scale {
                this.last_immersive_volume_open = open;
                this.last_details_scale = details_scale;
                cx.notify();
            }
        });
        let (last_immersive_volume_open, last_details_scale) = {
            let shared = shared.read(cx);
            (
                shared.immersive_volume_open(),
                shared.immersive_details_scale(),
            )
        };
        Self {
            shared,
            volume,
            _volume_subscription: volume_subscription,
            _shared_subscription: shared_subscription,
            last_immersive_volume_open,
            last_details_scale,
        }
    }
}

impl gpui::Render for ImmersiveVolumeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        perf::note_render(RenderKind::ImmersiveVolume);
        let text = |value: f32| m::text_px(value);
        let (open, volume_fraction, percent, scale) = {
            let shared = self.shared.read(cx);
            let volume = self.volume.read(cx);
            (
                shared.immersive_volume_open(),
                // 用连续比例：拖动时水条与滑块跟手，不等内核回传。
                volume.ratio().clamp(0.0, 1.0),
                volume.percent(),
                shared.immersive_details_scale(),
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
            19.0 * scale,
            36.0 * scale,
            m::alpha(0xFFFFFFC2),
            false,
            SharedString::from(t!("player.volume", volume = percent)),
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
                        .left(px(-16.0 * scale))
                        .bottom(px((46.0 + (1.0 - popover_progress) * 6.0) * scale))
                        .w(px(68.0 * scale))
                        .v_flex()
                        .items_center()
                        .gap(px(9.0 * scale))
                        .p(px(8.0 * scale))
                        .pt(px(12.0 * scale))
                        .pb(px(9.0 * scale))
                        .rounded(px(m::radius_lg().as_f32() * scale))
                        .bg(m::color(0x2C2C2E))
                        .shadow_xs()
                        .opacity(popover_progress)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            div()
                                .text_size(px(text(10.0).as_f32() * scale))
                                .font_weight(FontWeight(600.0))
                                .text_color(m::alpha(0xFFFFFF99))
                                .child(format!("{percent}%")),
                        )
                        .child(
                            div()
                                .relative()
                                .w(px(18.0 * scale))
                                .h(px(VOLUME_TRACK_HEIGHT * scale))
                                .child(
                                    div()
                                        .absolute()
                                        .top(px(0.0))
                                        .left(px(7.0 * scale))
                                        .w(px(4.0 * scale))
                                        .h_full()
                                        .rounded_full()
                                        .bg(m::alpha(0xFFFFFF38)),
                                )
                                .child(
                                    div()
                                        .absolute()
                                        .bottom(px(0.0))
                                        .left(px(7.0 * scale))
                                        .w(px(4.0 * scale))
                                        .h(px(VOLUME_TRACK_HEIGHT * scale * volume_fraction))
                                        .rounded_full()
                                        .bg(m::immersive_text()),
                                )
                                .child(
                                    // 圆心落在水面线上（HTML `translate(-50%, 50%)`）。
                                    div()
                                        .absolute()
                                        .left(px(3.0 * scale))
                                        .bottom(px(
                                            (VOLUME_TRACK_HEIGHT * volume_fraction - 6.0) * scale
                                        ))
                                        .w(px(12.0 * scale))
                                        .h(px(12.0 * scale))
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
        let dark = m::is_dark();
        let art_url = {
            let shared = self.shared.read(cx);
            let Some(url) = shared.player().track().and_then(|track| track.art_url()) else {
                return None;
            };
            if let Some((cached_url, cached_dark, tint)) = self.cover_tint_cache.borrow().as_ref() {
                if cached_url == url && *cached_dark == dark {
                    return *tint;
                }
            }
            url.to_owned()
        };
        {
            let mut cached = self.cover_tint_urls.borrow_mut();
            if !matches!(cached.as_ref(), Some((url, _)) if url == &art_url) {
                *cached = Some((
                    art_url.clone(),
                    [
                        SharedString::from(super::image_url::row(&art_url)),
                        SharedString::from(super::image_url::card(&art_url)),
                        SharedString::from(super::image_url::hero(&art_url)),
                    ],
                ));
            }
        }
        let tint = {
            let cached = self.cover_tint_urls.borrow();
            let (_, candidates) = cached.as_ref().expect("cover tint candidates");
            self.images.update(cx, |cache, _| {
                let mut resolved = false;
                let mut pending = false;
                let mut tint = None;
                for url in candidates {
                    match cache.cover_tint_state(url) {
                        super::image_cache::CoverTintState::Ready(Some(color)) => {
                            resolved = true;
                            tint = Some(color);
                            break;
                        }
                        super::image_cache::CoverTintState::Ready(None) => resolved = true,
                        super::image_cache::CoverTintState::Pending => pending = true,
                        super::image_cache::CoverTintState::Missing => {}
                    }
                }
                (tint.is_some() || (resolved && !pending)).then_some(tint)
            })
        };
        if let Some(tint) = tint {
            *self.cover_tint_cache.borrow_mut() = Some((art_url, dark, tint));
            tint
        } else {
            // 候选缩略图尚未解码完成：不缓存未决结果，等图片加载通知后重查。
            None
        }
    }

    fn immersive_transport_controls(
        &mut self,
        has_song: bool,
        play_icon: IconName,
        play_tooltip: SharedString,
        scale: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (seek_back_tooltip, previous_tooltip, next_tooltip, seek_forward_tooltip) = {
            let mut copy = self.immersive_copy.borrow_mut();
            (
                copy.text("player.seek_back"),
                copy.text("player.previous"),
                copy.text("player.next"),
                copy.text("player.seek_forward"),
            )
        };
        h_flex()
            .w_full()
            .items_center()
            .justify_center()
            .gap(px(10.0 * scale))
            .child(immersive_icon_button(
                "immersive-seek-back",
                Icon::new(IconName::Rewind),
                19.0 * scale,
                36.0 * scale,
                m::alpha(0xFFFFFFA3),
                !has_song,
                seek_back_tooltip,
                move |this, _, cx| {
                    if has_song {
                        let target = {
                            let shared = this.shared.read(cx);
                            let progress = this.progress.read(cx);
                            progress
                                .display_position(&shared)
                                .saturating_sub(TRANSPORT_SEEK_STEP)
                        };
                        this.send_command(PlayerControllerCommand::Seek { position: target });
                    }
                },
                window,
                cx,
            ))
            .child(immersive_icon_button(
                "immersive-previous",
                Icon::new(IconName::SkipBack),
                19.0 * scale,
                36.0 * scale,
                m::alpha(0xFFFFFFA3),
                !has_song,
                previous_tooltip,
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
                22.0 * scale,
                52.0 * scale,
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
                19.0 * scale,
                36.0 * scale,
                m::alpha(0xFFFFFFA3),
                !has_song,
                next_tooltip,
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
                19.0 * scale,
                36.0 * scale,
                m::alpha(0xFFFFFFA3),
                !has_song,
                seek_forward_tooltip,
                move |this, _, cx| {
                    if has_song {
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
                            this.send_command(PlayerControllerCommand::Seek { position: target });
                        }
                    }
                },
                window,
                cx,
            ))
            .into_any_element()
    }

    pub(super) fn render_fullscreen_lyrics(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        open_progress: f32,
        background: Hsla,
    ) -> impl IntoElement {
        let viewport = m::window_content_size(window);
        let viewport_width = viewport.width.as_f32();
        let viewport_height = viewport.height.as_f32();
        // 歌词、进度与音量浮层都由独立子 Entity 渲染；父视图只负责固定容器布局。
        let player = {
            let shared = self.shared.read(cx);
            shared.player().clone()
        };
        let locale = rust_i18n::locale();
        let (
            title,
            artist,
            initial,
            hero_url,
            fullscreen_tooltip,
            add_to_playlist_tooltip,
            collapse_tooltip,
        ) = {
            let mut copy = self.immersive_copy.borrow_mut();
            copy.sync_locale(&locale);
            let track = player.track();
            copy.sync_track(
                player.song_id(),
                track.map(|track| track.title()).unwrap_or_default(),
                track.map(|track| track.artist()).unwrap_or_default(),
                track.and_then(|track| track.art_url()),
            );
            let fullscreen_key = if window.is_fullscreen() {
                "immersive.exit_fullscreen"
            } else {
                "immersive.enter_fullscreen"
            };
            (
                copy.title.clone(),
                copy.artist.clone(),
                copy.initial.clone(),
                copy.hero_url.clone(),
                copy.text(fullscreen_key),
                copy.text("immersive.add_to_playlist"),
                copy.text("immersive.collapse"),
            )
        };
        let has_song = player.song_id().is_some();
        let compact = immersive_compact_active(viewport_width, has_song);
        let view_mode = self.immersive_view_mode();
        let single_setting = immersive_single_setting(has_song, view_mode);
        let wide_single = immersive_wide_single_view(viewport_width, has_song, view_mode);
        let single_column = compact || wide_single.is_some();
        // 布局方向仍以 900 为界：窄窗有歌曲时进入紧凑模式，宽窗单栏复用紧凑几何，
        // 其余保持默认双栏/空态。
        let layout = immersive_page_layout(viewport_width, viewport_height, has_song, view_mode);
        let narrow = viewport_width <= IMMERSIVE_COMPACT_MAX_WIDTH;
        if self.immersive_compact_mode != compact {
            self.immersive_compact_mode = compact;
            self.reset_immersive_compact_view();
        } else if !compact && self.immersive_compact_view != ImmersiveCompactView::Lyrics {
            self.reset_immersive_compact_view();
        }
        let compact_view = self.immersive_compact_view;
        let compact_progress = if compact {
            transition(
                ElementId::named_usize(
                    "immersive-compact-view",
                    self.immersive_compact_transition_epoch,
                ),
                compact_view.target_progress(),
                immersive_compact_transition(),
                window,
                cx,
            )
        } else {
            0.0
        };
        // 跨 900px 进入紧凑纯歌词：父子视图共享同一进入进度，各自渲染期采样。
        // 单栏设置开启时跳过双栏/紧凑叠加过渡，直接落到单栏布局。
        let enter_allowed = compact_view == ImmersiveCompactView::Lyrics;
        self.immersive_transition
            .read(cx)
            .set_enter_allowed(enter_allowed);
        self.immersive_transition
            .read(cx)
            .set_single_column(wide_single, single_setting);
        let compact_enter_state = self.immersive_transition.read(cx).compact_enter();
        let compact_enter_progress =
            sample_compact_enter(&compact_enter_state, compact, window, cx);
        let leave_active = !single_setting
            && compact_leave_active(compact, narrow, has_song, compact_enter_progress);
        let (transition_active, transition_lyrics_height, _) = if single_setting {
            (false, 0.0, 0.0)
        } else {
            lyrics_transition_env(
                viewport_width,
                viewport_height,
                has_song,
                compact_enter_progress,
                enter_allowed,
            )
        };
        let enter_clamped = compact_enter_progress.clamp(0.0, 1.0);
        // 过渡时两端几何都按实时视口计算；窗口继续缩放时容器随窗口线性变化，
        // 不会停留在触发过渡时的画面。宽窗端使用不塌陷的宽/中档线性几何。
        let wide_transition =
            transition_active.then(|| immersive_wide_layout(viewport_width, viewport_height));
        let compact_transition =
            transition_active.then(|| immersive_compact_layout(viewport_width, viewport_height));
        let transition_lyrics_rect =
            if let (Some(wide), Some(compact_layout)) = (&wide_transition, &compact_transition) {
                let (x, y, width, _) =
                    lyrics_transition_rect(wide, compact_layout, viewport_height, enter_clamped);
                Some((x, y, width, transition_lyrics_height))
            } else {
                None
            };
        let (overlay_padding_x, top_bar_height) =
            if let (Some(wide), Some(compact)) = (&wide_transition, &compact_transition) {
                (
                    lerp_scalar(wide.padding_x, compact.padding_x, enter_clamped),
                    lerp_scalar(wide.top_bar_height, compact.top_bar_height, enter_clamped),
                )
            } else {
                (layout.padding_x, layout.top_bar_height)
            };
        // 窄窗紧凑模式沿用来回切换进度；宽窗单栏直接取当前选中视图的静态端点。
        let selection_progress = if compact {
            compact_progress
        } else {
            wide_single.map_or(0.0, |view| view.target_progress())
        };
        let (show_lyrics_layer, show_details_layer) = if single_column {
            compact_layer_visibility(selection_progress)
        } else {
            (true, true)
        };
        let single_motion = compact_layer_motion(selection_progress);
        let lyrics_layer_opacity = single_motion.lyrics_opacity;
        let lyrics_layer_shift = single_motion.lyrics_shift;
        let details_layer_opacity = single_motion.details_opacity;
        let details_layer_shift = single_motion.details_shift;
        let favorite = self.liked.current_favorite();
        let playing = player.state().is_playing();
        // 循环模式复用底部条的状态映射。
        let loop_mode = LoopMode::from_repeat(player.repeat());
        let loop_mode_tooltip = self
            .immersive_copy
            .borrow_mut()
            .loop_mode_tooltip(loop_mode);
        let artist_id = player.track().and_then(|track| track.artist_id());

        // 左栏内容与内部独立子视图（进度、音量）共用同一缩放系数。
        let details_scale =
            if let (Some(wide), Some(compact)) = (&wide_transition, &compact_transition) {
                lerp_scalar(wide.details_scale, compact.details_scale, enter_clamped)
            } else {
                layout.details_scale
            };
        let art_side = px(IMMERSIVE_COMPACT_DETAILS_ART * details_scale);
        self.shared
            .read(cx)
            .set_immersive_details_scale(details_scale);
        let ring = |fraction: f32, opacity: u32| -> AnyElement {
            div()
                .absolute()
                .left(relative((1.0 - fraction) / 2.0))
                .top(relative((1.0 - fraction) / 2.0))
                .w(relative(fraction))
                .h(relative(fraction))
                .rounded_full()
                .border(px(2.0 * details_scale))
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
                    .text_size(px(monogram_size + 3.0 * details_scale))
                    .font_weight(FontWeight(700.0))
                    .text_color(m::alpha(0xFFFFFFF0))
                    .child(mark.clone())
                    .into_any_element()
            }
        };
        let artwork_frame = {
            let side = art_side;
            let radius = px(m::radius_lg().as_f32() * details_scale);
            move || {
                div()
                    .relative()
                    .w(side)
                    .h(side)
                    // 与参考稿圆角一致；封面不再叠加外阴影，避免出现一层外部容器。
                    .rounded(radius)
                    .overflow_hidden()
            }
        };

        let artwork: AnyElement = match player
            .track()
            .and_then(|track| track.art_url().map(|_| track.id()))
        {
            Some(id) => artwork_frame()
                // 有封面时不再把圆环/首字母兜底垫在图片下面，
                // 避免过渡动画的半透明让兜底图案透过封面显示。
                .child(
                    img(hero_url)
                        .image_cache(&self.images)
                        .id(("immersive-cover", id))
                        .absolute()
                        .inset_0()
                        .w_full()
                        .h_full()
                        // ContentMask 只支持矩形，图片自己也要带上圆角。
                        .rounded(px(m::radius_lg().as_f32() * details_scale))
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
        let (play_tooltip, favorite_tooltip) = {
            let mut copy = self.immersive_copy.borrow_mut();
            (
                copy.text(if playing {
                    "player.pause"
                } else {
                    "player.play"
                }),
                copy.text(if favorite {
                    "player.remove_liked"
                } else {
                    "player.add_liked"
                }),
            )
        };

        let toggle_opacity = if transition_active {
            enter_clamped
        } else {
            1.0
        };
        let compact_toggle = (compact || leave_active).then(|| {
            let (icon, tooltip_key) = match compact_view {
                ImmersiveCompactView::Lyrics => {
                    (IconName::GalleryVerticalEnd, "immersive.show_now_playing")
                }
                ImmersiveCompactView::Details => (IconName::ScrollText, "immersive.show_lyrics"),
            };
            let tooltip = self.immersive_copy.borrow_mut().text(tooltip_key);
            div().opacity(toggle_opacity).child(immersive_icon_button(
                "immersive-compact-toggle",
                Icon::new(icon),
                19.0,
                38.0,
                m::alpha(0xFFFFFFB8),
                false,
                tooltip,
                |this, _, cx| {
                    this.immersive_compact_view = this.immersive_compact_view.toggled();
                    this.scroll
                        .fullscreen_overlay_scroll
                        .set_offset(point(px(0.0), px(0.0)));
                    cx.notify();
                },
                window,
                cx,
            ))
        });

        let top_bar = div()
            .h(px(top_bar_height))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            })
            .child(immersive_icon_button(
                "immersive-expand",
                Icon::new(if window.is_fullscreen() {
                    IconName::Minimize2
                } else {
                    IconName::Maximize2
                }),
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
            .child(
                h_flex()
                    .items_center()
                    .gap(px(IMMERSIVE_TOP_BAR_ACTION_GAP))
                    .when_some(compact_toggle, |group, toggle| group.child(toggle))
                    .child(immersive_icon_button(
                        "immersive-close",
                        Icon::new(IconName::ChevronDown),
                        19.0,
                        38.0,
                        m::alpha(0xFFFFFFB8),
                        false,
                        collapse_tooltip,
                        |this, _, cx| {
                            this.shared.update(cx, |shared, cx| {
                                shared.set_show_lyrics(false);
                                cx.notify();
                            });
                        },
                        window,
                        cx,
                    )),
            );

        let gap = px(layout.gap);
        // 过渡时仍需要真实宽窗左栏参与动画；单栏 Lyrics 常规状态不渲染信息栏。
        let need_left =
            has_song && (transition_active || (!single_column && !narrow) || show_details_layer);
        let left_wide_style = transition_active || (!single_column && !narrow);
        let left_scale = details_scale;
        let scaled_px = move |value: f32| px(value * left_scale);
        let scaled_text = move |value: f32| px(m::text_px(value).as_f32() * left_scale);
        // 控件组间距只随窗口宽高做微弱线性变化，不吞掉全部剩余高度。
        let info_gap = immersive_section_gap(24.0, viewport_width, viewport_height);
        let progress_gap = immersive_section_gap(29.0, viewport_width, viewport_height);
        let transport_gap = immersive_section_gap(22.0, viewport_width, viewport_height);
        let mut left: Option<AnyElement> = if need_left {
            // 文字区宽度 = 信息块宽度扣除按钮区；仅在实测文字超出时挂 tooltip。
            let info_text_width =
                px((IMMERSIVE_COMPACT_DETAILS_WIDTH - IMMERSIVE_INFO_ACTIONS_WIDTH) * left_scale)
                    .max(px(0.0));
            let title_truncated = !title.is_empty()
                && measure_text_width(&title, scaled_text(23.0), FontWeight(650.0), window)
                    > info_text_width;
            let artist_truncated = !artist.is_empty()
                && measure_text_width(&artist, scaled_text(13.0), FontWeight::NORMAL, window)
                    > info_text_width;
            Some(
                div()
                    // 歌曲信息块始终按同一基准比例缩放，宽度由 details_scale 决定。
                    .w(px(IMMERSIVE_COMPACT_DETAILS_WIDTH * left_scale))
                    .when(!left_wide_style, |el| el.flex_none())
                    // 宽窗与紧凑信息块统一使用基准高度，纵向铺满并把极小余量分摊到组间距；
                    // 过渡插值矩形与静态两种布局因此保持同一容器尺寸。
                    .h(px(IMMERSIVE_COMPACT_DETAILS_HEIGHT * left_scale))
                    .justify_between()
                    .v_flex()
                    .items_center()
                    .on_mouse_down(MouseButton::Left, |_, window, _| {
                        window.start_window_move();
                    })
                    .child(artwork)
                    .child(
                        h_flex()
                            .mt(scaled_px(info_gap))
                            .w_full()
                            .items_center()
                            .gap(scaled_px(16.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .v_flex()
                                    .items_start()
                                    .child(
                                        div()
                                            .id("immersive-title")
                                            .w_full()
                                            .truncate()
                                            .text_size(scaled_text(23.0))
                                            .font_weight(FontWeight(650.0))
                                            .text_color(m::immersive_text())
                                            .when(title_truncated, |el| {
                                                let full = title.clone();
                                                el.tooltip(move |window, cx| {
                                                    Tooltip::new(full.clone()).build(window, cx)
                                                })
                                            })
                                            .child(title),
                                    )
                                    .child(match artist_id {
                                        Some(id) if !artist.is_empty() => {
                                            let click_name = artist.clone();
                                            div()
                                                .id("immersive-artist-link")
                                                .mt(scaled_px(6.0))
                                                .max_w_full()
                                                .truncate()
                                                .text_size(scaled_text(13.0))
                                                .text_color(m::alpha(0xFFFFFF9E))
                                                .cursor_pointer()
                                                .hover(|style| {
                                                    style.text_color(m::immersive_text())
                                                })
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
                                                            name: click_name.to_string(),
                                                            avatar_url: String::new(),
                                                        },
                                                        cx,
                                                    );
                                                }))
                                                .when(artist_truncated, |el| {
                                                    let full = artist.clone();
                                                    el.tooltip(move |window, cx| {
                                                        Tooltip::new(full.clone()).build(window, cx)
                                                    })
                                                })
                                                .child(artist.clone())
                                                .into_any_element()
                                        }
                                        _ => div()
                                            .id("immersive-artist")
                                            .mt(scaled_px(6.0))
                                            .max_w_full()
                                            .truncate()
                                            .text_size(scaled_text(13.0))
                                            .text_color(m::alpha(0xFFFFFF9E))
                                            .when(artist_truncated, |el| {
                                                let full = artist.clone();
                                                el.tooltip(move |window, cx| {
                                                    Tooltip::new(full.clone()).build(window, cx)
                                                })
                                            })
                                            .child(artist)
                                            .into_any_element(),
                                    }),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(scaled_px(3.0))
                                    .child(immersive_icon_button(
                                        "immersive-loop-mode",
                                        Icon::new(loop_mode.icon()),
                                        19.0 * left_scale,
                                        36.0 * left_scale,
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
                                                .w(scaled_px(36.0))
                                                .h(scaled_px(36.0))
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
                                            19.0 * left_scale,
                                            36.0 * left_scale,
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
                                        19.0 * left_scale,
                                        36.0 * left_scale,
                                        m::alpha(0xFFFFFFC2),
                                        !has_song,
                                        add_to_playlist_tooltip,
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
                            .mt(scaled_px(progress_gap))
                            .w_full()
                            .child(self.immersive_progress.clone()),
                    )
                    // 播放控制始终属于左栏信息，紧凑 Details 页面也完整展示。
                    .child(div().mt(scaled_px(transport_gap)).child(
                        self.immersive_transport_controls(
                            has_song,
                            play_icon,
                            play_tooltip,
                            left_scale,
                            window,
                            cx,
                        ),
                    ))
                    .into_any_element(),
            )
        } else {
            None
        };

        // 宽/紧凑几何过渡期间不渲染普通两套 content，改由过渡叠加层按插值矩形绘制。
        let content: AnyElement = if transition_active {
            div().into_any_element()
        } else if single_column {
            // cached 子视图按固定高度布局，与子视图内部 shell 使用同一紧凑歌词高度公式。
            let compact_lyrics_height =
                immersive_compact_lyrics_height(viewport_width, viewport_height);
            let mut stack = div()
                .id("immersive-compact-stage")
                .grid()
                .grid_cols(1)
                .grid_rows_max_content(1)
                .items_center()
                .w_full();
            if show_lyrics_layer {
                stack = stack.child(
                    div()
                        .row_start(1)
                        .col_start(1)
                        .w_full()
                        .opacity(lyrics_layer_opacity)
                        .child(
                            div()
                                .relative()
                                .left(px(lyrics_layer_shift))
                                .w_full()
                                .h(px(compact_lyrics_height))
                                .child(
                                    self.immersive_lyrics
                                        .clone()
                                        .cached(StyleRefinement::default().size_full()),
                                ),
                        ),
                );
            }
            if show_details_layer {
                stack = stack.child(
                    div()
                        .row_start(1)
                        .col_start(1)
                        .w_full()
                        .opacity(details_layer_opacity)
                        .child(
                            div()
                                .relative()
                                .left(px(details_layer_shift))
                                .w_full()
                                .flex()
                                .justify_center()
                                .child(left.take().expect("compact details requires left column")),
                        ),
                );
            }
            stack.into_any_element()
        } else {
            let lyrics_list = self.immersive_lyrics.clone();
            let mut right = div().min_w_0().v_flex();
            right = if narrow {
                // 参考稿 `.immersive-lyrics`：无歌曲窄窗空态保持原布局。
                right
                    .w_full()
                    .flex_none()
                    .pt(px(28.0))
                    .pb(px(10.0))
                    .border_t(px(1.0))
                    .border_color(m::alpha(0xFFFFFF29))
            } else {
                // 与左栏按 1:1 平分去掉固定 padding 与 gap 后的剩余宽度。
                right.flex_1().h_full().pl(px(IMMERSIVE_RIGHT_PAD_LEFT))
            };
            // cached 歌词视图需要确定 bounds：宽窗铺满右栏，窄窗空态用显式高度公式。
            let right = if narrow {
                let narrow_lyrics_height = immersive_lyrics_viewport_height(
                    viewport_width,
                    viewport_height,
                    immersive_lyrics_line_blend(
                        immersive_width_blend(viewport_width).narrow,
                        false,
                    ),
                    false,
                );
                right.child(
                    div()
                        .w_full()
                        .h(px(narrow_lyrics_height))
                        .child(lyrics_list.cached(StyleRefinement::default().size_full())),
                )
            } else {
                right.child(
                    div()
                        .size_full()
                        .child(lyrics_list.cached(StyleRefinement::default().size_full())),
                )
            };

            // content：固定宽高并随窗口线性变化；内部左右等分，剩余空间由子项铺满。
            let content = div()
                .flex()
                .flex_none()
                .when(narrow, |el| el.flex_col())
                .items_center()
                .justify_center()
                .gap(gap)
                .w(px(layout.content_width))
                .max_w(px(layout.content_max_width))
                .when(!narrow, |el| {
                    el.h(px(layout.fixed_content_height.unwrap_or_default()))
                        .px(px(layout.content_padding_x))
                });
            let content = if has_song {
                let left_column = div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .justify_center()
                    .child(left.take().expect("wide layout requires left column"));
                content.child(left_column).child(right)
            } else {
                content.child(immersive_empty_state(
                    &t!("player.nothing_playing"),
                    &t!("immersive.choose_song"),
                    true,
                ))
            };
            content.into_any_element()
        };

        // stage 占据顶部栏下方剩余区域，content 在其内水平、垂直居中。
        let page_scrollable = immersive_page_scrollable(viewport_width, viewport_height, has_song);
        let stage = div()
            .w_full()
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .pt(px(layout.stage_padding_y))
            .pb(px(layout.stage_padding_bottom()));
        let stage = if page_scrollable {
            stage.child(
                div()
                    .id("immersive-stage-scroll")
                    .w_full()
                    .h_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll.fullscreen_overlay_scroll)
                    .child(
                        // 至少铺满可视高度：内容不足一屏时居中，超出时从顶部正常滚动。
                        div()
                            .w_full()
                            .min_h(px(layout.stage_inner_height()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(content),
                    ),
            )
        } else {
            stage.child(content)
        };

        // 背景单独铺在当前可见的底部区域：内容整体上滑时不会带着背景一起平移；
        // 窗口圆角由窗口级圆角裁剪统一处理。
        let backdrop = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(relative(open_progress))
            .bg(background);
        let overlay = div()
            .id("immersive-overlay-scroll")
            .absolute()
            .left_0()
            .right_0()
            // 从底部滑入：进度 0 时整体位于父容器下缘之外。用百分比位移
            // 而不是窗口高度，展开完成后正好与根视图同尺寸。
            .top(relative(1.0 - open_progress))
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            // 对齐 HTML `.now-playing-overlay` 的水平内边距；里面的 1100 区块自己居中。
            .px(px(overlay_padding_x))
            .text_color(m::immersive_text())
            // 遮住标题栏/侧边栏/内容/播放条，避免点击穿透到背后。
            .occlude()
            .child(top_bar)
            .child(stage);
        let mut layer = div().relative().size_full().child(backdrop).child(overlay);
        // 过渡叠加层：信息块在实时宽窗左栏与实时紧凑信息块矩形之间连续插值并淡出/淡入，
        // 封面与文本缩放随窗口尺寸线性变化，结束后与紧凑信息模式尺寸一致。
        if let (Some(wide), Some(compact), Some(left_block)) = (
            wide_transition.as_ref(),
            compact_transition.as_ref(),
            left.take(),
        ) {
            let (left_x, left_y, width, height) =
                details_transition_rect(wide, compact, viewport_height, enter_clamped);
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(left_x))
                    .top(px(left_y))
                    .w(px(width))
                    .h(px(height))
                    .flex()
                    .justify_center()
                    .opacity(1.0 - enter_clamped)
                    .child(left_block),
            );
        }
        // 歌词层在真实右栏矩形与紧凑全宽矩形之间连续插值，居中混合在最后阶段完成。
        if let Some((x, y, width, height)) = transition_lyrics_rect {
            layer = layer.child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(width))
                    .h(px(height))
                    .child(div().size_full().child(self.immersive_lyrics.clone())),
            );
        }
        layer.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        compact_layer_motion, compact_layer_visibility, compact_leave_active,
        details_transition_rect, immersive_compact_active, immersive_compact_layout,
        immersive_compact_lyrics_height, immersive_layout, immersive_lyric_font_scale,
        immersive_lyrics_full_max_height, immersive_lyrics_line_blend,
        immersive_lyrics_viewport_height, immersive_page_layout, immersive_section_gap,
        immersive_short_weight, immersive_single_setting, immersive_wide_layout,
        immersive_wide_single_view, immersive_width_blend, lyric_display_state, lyric_row_role,
        lyrics_alignment_progress, lyrics_alignment_spacers, lyrics_follow_target,
        lyrics_slot_layout, lyrics_snap_offset, lyrics_transition_env, lyrics_transition_rect,
        wheel_row_steps, ImmersiveCompactView, LyricDisplayState, LyricRowRole, LyricsRowMetrics,
    };
    use crate::settings_store::ImmersiveViewMode;
    use reyalpcisum_core::library::model::{Lyric, LyricLine};
    use reyalpcisum_core::player::model::LyricState;
    use std::sync::Arc;
    use std::time::Duration;

    fn metrics(active_index: Option<usize>, line_count: usize) -> LyricsRowMetrics {
        LyricsRowMetrics {
            inactive_height: 30.0,
            active_height: 40.0,
            gap: 19.0,
            padding_top: 0.0,
            padding_bottom: 0.0,
            active_index,
            line_count,
        }
    }

    fn narrow_metrics(active_index: Option<usize>, line_count: usize) -> LyricsRowMetrics {
        LyricsRowMetrics {
            gap: 17.0,
            padding_top: 4.0,
            padding_bottom: 4.0,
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
    fn wide_layout_container_scales_linearly_without_narrow_collapse() {
        // 非紧凑区间收窄时内容容器宽度分段线性变化，不因窄档权重而整体塌缩。
        for (width, expected) in [
            (1240.0_f32, 1100.0_f32),
            (1180.0, 1025.0),
            (1120.0, 950.0),
            (1030.0, 950.0),
            (1020.0, 940.0),
            (960.0, 900.0),
            (901.0, 861.0),
        ] {
            let layout = immersive_layout(width, 900.0);
            assert!(!layout.narrow, "width {width}");
            assert!(
                (layout.content_width - expected).abs() < 1.0,
                "width {width}: content {} != {expected}",
                layout.content_width
            );
        }

        // 阈值两侧的容器宽度衔接：901 的双栏内容宽度与 900 的紧凑全宽一致。
        let wide_edge = immersive_layout(901.0, 900.0);
        let compact_edge = immersive_layout(900.0, 900.0);
        assert!(compact_edge.narrow);
        assert!(
            (wide_edge.content_width - compact_edge.stage_width).abs() < 1.0,
            "wide {} vs compact {}",
            wide_edge.content_width,
            compact_edge.stage_width
        );
    }

    #[test]
    fn wide_layout_uses_fixed_content_and_equal_columns() {
        for (width, height, content_width, content_height, column_width) in [
            (1440.0_f32, 900.0_f32, 1100.0_f32, 702.0_f32, 486.0_f32),
            (1300.0, 850.0, 1100.0, 663.0, 486.0),
        ] {
            let layout = immersive_layout(width, height);
            assert!(!layout.narrow, "{width}x{height}");
            assert!(!layout.scrollable, "{width}x{height}");
            assert!(
                (layout.content_width - content_width).abs() < 0.001,
                "{width}x{height}"
            );
            assert!(
                (layout.fixed_content_height.unwrap() - content_height).abs() < 0.01,
                "{width}x{height}"
            );
            assert!((layout.left_width - column_width).abs() < 0.001);
            assert!((layout.right_width - column_width).abs() < 0.001);
            assert!((layout.left_width - layout.right_width).abs() < 0.001);
            assert!((layout.gap - 48.0).abs() < 0.001);
            assert!((layout.content_padding_x - 40.0).abs() < 0.001);
            // 固定高度扣除信息/控制区后约束封面，同时左右栏宽一致。
            assert!(layout.art_side <= column_width + 0.001);
            assert!(layout.art_side > 0.0);

            let left = layout.left_rect(621.0, 594.0);
            let right = layout.right_rect(621.0, 594.0);
            let content = layout.content_rect(621.0, 594.0);

            // content 整体在窗口水平、垂直居中。
            assert!((content.center_x() - width / 2.0).abs() < 0.01);
            assert!((content.center_y() - height / 2.0).abs() < 0.01);

            // 左右容器 1:1，内部固定 padding + 固定 gap。
            assert!((left.width - right.width).abs() < 0.001);
            assert!((left.x - (content.x + layout.content_padding_x)).abs() < 0.001);
            assert!((right.x - (left.x + left.width + layout.gap)).abs() < 0.001);
            assert!(
                ((content.x + content.width - layout.content_padding_x) - (right.x + right.width))
                    .abs()
                    < 0.001
            );
            // 左右容器纵向铺满 content 高度。
            assert!((left.height - content.height).abs() < 0.001);
            assert!((right.height - content.height).abs() < 0.001);
            // 内部空间被两栏完整占据：2 * column + gap + 2 * padding = content 宽。
            assert!(
                (2.0 * column_width + layout.gap + 2.0 * layout.content_padding_x
                    - layout.content_width)
                    .abs()
                    < 0.001
            );
        }

        // content 高度随窗口高度线性变化；矮窗按顶部栏边界收口。
        let layout = immersive_layout(1440.0, 600.0);
        assert_eq!(layout.top_bar_height, 68.0);
        assert!((layout.fixed_content_height.unwrap() - 464.0).abs() < 0.01);
    }

    #[test]
    fn wide_lyrics_viewport_spans_left_column_height() {
        // 宽窗歌词视口与左栏/内容区等高，上下边界对齐。
        for (width, height) in [(1440.0_f32, 900.0_f32), (1300.0, 850.0), (1121.0, 900.0)] {
            let layout = immersive_layout(width, height);
            assert!(!layout.narrow);
            let content_height = layout.fixed_content_height.unwrap();
            let blend = immersive_width_blend(width).narrow;
            let viewport_height = immersive_lyrics_viewport_height(width, height, blend, false);
            assert!(
                (viewport_height - content_height).abs() < 0.001,
                "{width}x{height}: viewport {viewport_height}, content {content_height}"
            );
            let left = layout.left_rect(621.0, 594.0);
            let right = layout.right_rect(621.0, 594.0);
            assert!((right.y - left.y).abs() < 0.001);
            assert!((right.y + right.height - (left.y + left.height)).abs() < 0.001);
        }
        // 紧凑模式仍沿用全高上限 / stage 可视高度规则。
        assert!((immersive_lyrics_viewport_height(800.0, 900.0, 0.0, true) - 570.0).abs() < 0.001);
        assert!(
            (immersive_lyrics_viewport_height(800.0, 520.0, 0.0, true)
                - immersive_compact_lyrics_height(800.0, 520.0))
            .abs()
                < 0.001
        );
    }

    #[test]
    fn details_scale_follows_available_box_linearly() {
        for (width, height) in [
            (400.0_f32, 900.0_f32),
            (800.0, 520.0),
            (800.0, 600.0),
            (800.0, 900.0),
            (900.0, 900.0),
        ] {
            let layout = immersive_layout(width, height);
            assert!(layout.narrow);
            let scale = layout.details_scale;
            assert!(scale > 0.0);
            let details = layout.compact_details_rect();
            assert!(
                details.width <= layout.stage_width + 0.001,
                "{width}x{height}: width {} > stage {}",
                details.width,
                layout.stage_width
            );
            assert!(
                details.height <= layout.stage_inner_height() + 0.001,
                "{width}x{height}: height {} > inner {}",
                details.height,
                layout.stage_inner_height()
            );
            assert_eq!(layout.scroll_max_y(details.height), 0.0);
            assert!((details.width - super::IMMERSIVE_COMPACT_DETAILS_WIDTH * scale).abs() < 0.001);
        }

        // 高度受限时缩放系数随高度线性变化，且宽窗保持 1。
        let scales: Vec<f32> = [600.0_f32, 700.0, 800.0]
            .into_iter()
            .map(|height| immersive_layout(800.0, height).details_scale)
            .collect();
        let first_step = scales[1] - scales[0];
        let second_step = scales[2] - scales[1];
        assert!((first_step - second_step).abs() < 0.001);
        assert!(first_step > 0.0);
    }

    #[test]
    fn wide_cover_leaves_non_negative_slack_for_left_chrome() {
        // 宽窗左栏用弹性间距铺满 content；封面加固定信息区不能超过 content 高度。
        for (width, height) in [
            (1121.0_f32, 900.0_f32),
            (1200.0, 600.0),
            (1249.0, 628.0),
            (1300.0, 850.0),
            (1440.0, 900.0),
            (1440.0, 600.0),
            (1440.0, 480.0),
            (1600.0, 1000.0),
        ] {
            let layout = immersive_layout(width, height);
            assert!(!layout.narrow);
            let content_height = layout.fixed_content_height.unwrap();
            let chrome = super::IMMERSIVE_LEFT_CHROME_HEIGHT * layout.details_scale;
            assert!(
                layout.art_side + chrome <= content_height + 0.001,
                "{width}x{height}: art {} + chrome {chrome} > content {content_height}",
                layout.art_side
            );
            // 内容整体落在顶部栏之间，不被容器遮住。
            let content_top = (height - content_height) / 2.0;
            assert!(content_top >= layout.top_bar_height - 0.001);
            assert!(content_top + content_height <= height - layout.top_bar_height + 0.001);
        }
    }

    #[test]
    fn section_gaps_vary_only_weakly_and_linearly_with_window() {
        // 基准尺寸两端分别对应 -5% / +5%，中点为原基准值。
        let low = immersive_section_gap(24.0, 1120.0, 720.0);
        let mid = immersive_section_gap(24.0, 1360.0, 840.0);
        let high = immersive_section_gap(24.0, 1600.0, 960.0);
        assert!((low - 24.0 * 0.95).abs() < 0.001);
        assert!((mid - 24.0).abs() < 0.001);
        assert!((high - 24.0 * 1.05).abs() < 0.001);
        // 变化幅度最多只占基准值 ±5%。
        assert!((high - low) <= 24.0 * 0.1 + 0.001);
        // 固定宽度、高度线性变化时，间距也线性变化。
        let h1 = immersive_section_gap(29.0, 1360.0, 720.0);
        let h2 = immersive_section_gap(29.0, 1360.0, 840.0);
        let h3 = immersive_section_gap(29.0, 1360.0, 960.0);
        assert!(((h2 - h1) - (h3 - h2)).abs() < 0.001);
    }

    #[test]
    fn lyric_font_scale_variation_is_weak_and_linear() {
        // 窗口小于下限时为 0.95，大于上限时为 1.05，中间线性插值。
        assert!((immersive_lyric_font_scale(0.0, 0.0) - 0.95).abs() < 0.001);
        assert!((immersive_lyric_font_scale(1120.0, 720.0) - 0.95).abs() < 0.001);
        assert!((immersive_lyric_font_scale(1600.0, 960.0) - 1.05).abs() < 0.001);
        assert!((immersive_lyric_font_scale(1360.0, 840.0) - 1.0).abs() < 0.001);
        // 固定一边时随另一边线性变化。
        let w_mid = immersive_lyric_font_scale(1360.0, 840.0);
        assert!((immersive_lyric_font_scale(1120.0, 840.0) - (w_mid - 0.05 * 0.5)).abs() < 0.001);
        assert!((immersive_lyric_font_scale(1600.0, 840.0) - (w_mid + 0.05 * 0.5)).abs() < 0.001);
        let h_mid = immersive_lyric_font_scale(1360.0, 840.0);
        assert!((immersive_lyric_font_scale(1360.0, 720.0) - (h_mid - 0.05 * 0.5)).abs() < 0.001);
        assert!((immersive_lyric_font_scale(1360.0, 960.0) - (h_mid + 0.05 * 0.5)).abs() < 0.001);
        // 变化幅度最多 ±5%，始终轻微。
        let low = immersive_lyric_font_scale(500.0, 400.0);
        let high = immersive_lyric_font_scale(2000.0, 1200.0);
        assert!((high - low - 0.1).abs() < 0.001);
    }

    #[test]
    fn wide_song_info_keeps_base_aspect_ratio_when_window_grows() {
        // 很高的窗口下，歌曲信息块按列宽受限缩放，保持 430 × 652 的基准比例，
        // 封面不会和进度条等宽，也不会因高度限制被单独压小。
        let layout = immersive_layout(1440.0, 1200.0);
        assert!(!layout.narrow);
        let expected_column = (1100.0 - 2.0 * 40.0 - 48.0) / 2.0;
        assert!((layout.left_width - expected_column).abs() < 0.001);
        let expected_scale = expected_column / super::IMMERSIVE_COMPACT_DETAILS_WIDTH;
        assert!((layout.details_scale - expected_scale).abs() < 0.001);
        let content_height = layout.fixed_content_height.unwrap();
        assert!(
            (content_height - super::IMMERSIVE_COMPACT_DETAILS_HEIGHT * expected_scale).abs()
                < 0.001
        );
        assert!(
            (layout.art_side - super::IMMERSIVE_COMPACT_DETAILS_ART * expected_scale).abs() < 0.001
        );
        // 封面宽 / 信息块宽始终为 400 / 430，小于进度条等宽块。
        assert!(layout.art_side < layout.left_width);
        assert!(
            (layout.art_side / (super::IMMERSIVE_COMPACT_DETAILS_WIDTH * layout.details_scale)
                - super::IMMERSIVE_COMPACT_DETAILS_ART / super::IMMERSIVE_COMPACT_DETAILS_WIDTH)
                .abs()
                < 1e-4
        );
        // 左右仍对齐同一 content 高度。
        let left = layout.left_rect(600.0, 600.0);
        let right = layout.right_rect(600.0, 600.0);
        assert!((left.height - content_height).abs() < 0.001);
        assert!((right.height - content_height).abs() < 0.001);
    }

    #[test]
    fn wide_short_window_scales_linearly_without_page_scroll() {
        // 宽度 1249、高度 628 的矮窗：内容高度收口到顶部栏之间，封面线性缩小，控制完整可见。
        let short = immersive_layout(1249.0, 628.0);
        assert!(!short.narrow);
        let content_height = short.fixed_content_height.unwrap();
        assert!((content_height - 489.84).abs() < 0.01);
        let expected_scale = 489.84 / super::IMMERSIVE_COMPACT_DETAILS_HEIGHT;
        assert!((short.details_scale - expected_scale).abs() < 0.001);
        assert!(
            (short.art_side - super::IMMERSIVE_COMPACT_DETAILS_ART * expected_scale).abs() < 0.01
        );
        // 信息块整体缩放：封面不会相对进度条过小，比例保持 400 / 430。
        assert!(
            (short.art_side / (super::IMMERSIVE_COMPACT_DETAILS_WIDTH * expected_scale)
                - super::IMMERSIVE_COMPACT_DETAILS_ART / super::IMMERSIVE_COMPACT_DETAILS_WIDTH)
                .abs()
                < 1e-4
        );
        assert!(!super::immersive_page_scrollable(1249.0, 628.0, true));

        // 高度再大幅缩小时左栏整体等比缩放，仍完整落在 content 内。
        let tiny = immersive_layout(1440.0, 480.0);
        assert!(!tiny.narrow);
        let tiny_content = tiny.fixed_content_height.unwrap();
        assert!((tiny_content - 344.0).abs() < 0.01);
        assert!(tiny.details_scale < 1.0);
        let tiny_chrome = super::IMMERSIVE_LEFT_CHROME_HEIGHT * tiny.details_scale;
        assert!(tiny.art_side + tiny_chrome <= tiny_content + 0.001);
        assert!(
            (tiny.art_side + tiny_chrome - tiny_content).abs() < 0.001,
            "等比缩放后刚好铺满"
        );
        let top = (480.0 - tiny_content) / 2.0;
        assert!(top >= tiny.top_bar_height - 0.001);
        assert!(top + tiny_content <= 480.0 - tiny.top_bar_height + 0.001);
    }

    #[test]
    fn compact_mode_boundary_defaults_to_full_width_lyrics() {
        // 紧凑模式默认歌词，两层切换互斥且在过渡期间叠放。
        assert_eq!(
            ImmersiveCompactView::default(),
            ImmersiveCompactView::Lyrics
        );
        assert_eq!(
            ImmersiveCompactView::Lyrics.toggled(),
            ImmersiveCompactView::Details
        );
        assert_eq!(
            ImmersiveCompactView::Details.toggled(),
            ImmersiveCompactView::Lyrics
        );
        assert_eq!(ImmersiveCompactView::Lyrics.target_progress(), 0.0);
        assert_eq!(ImmersiveCompactView::Details.target_progress(), 1.0);
        assert_eq!(compact_layer_visibility(0.0), (true, false));
        assert_eq!(compact_layer_visibility(0.5), (true, true));
        assert_eq!(compact_layer_visibility(1.0), (false, true));
        // 过渡末端的浮点残差也不应让非活动层残留。
        assert_eq!(compact_layer_visibility(0.00005), (true, false));
        assert_eq!(compact_layer_visibility(0.99995), (false, true));

        let start = compact_layer_motion(0.0);
        assert_eq!(start.lyrics_opacity, 1.0);
        assert_eq!(start.lyrics_shift, 0.0);
        assert_eq!(start.details_opacity, 0.0);
        assert_eq!(start.details_shift, -12.0);
        let middle = compact_layer_motion(0.5);
        assert_eq!(middle.lyrics_opacity, 0.5);
        assert_eq!(middle.lyrics_shift, 6.0);
        assert_eq!(middle.details_opacity, 0.5);
        assert_eq!(middle.details_shift, -6.0);
        let end = compact_layer_motion(1.0);
        assert_eq!(end.lyrics_opacity, 0.0);
        assert_eq!(end.lyrics_shift, 12.0);
        assert_eq!(end.details_opacity, 1.0);
        assert_eq!(end.details_shift, 0.0);

        // 过渡矩形从真实宽窗右栏连续插值到紧凑全宽，不再先右移再左移。
        let wide = immersive_wide_layout(1120.0, 900.0);
        let compact = immersive_compact_layout(1120.0, 900.0);
        let start_rect = lyrics_transition_rect(&wide, &compact, 900.0, 0.0);
        let middle_rect = lyrics_transition_rect(&wide, &compact, 900.0, 0.5);
        let end_rect = lyrics_transition_rect(&wide, &compact, 900.0, 1.0);
        let expected_start_x = wide.padding_x
            + (wide.stage_width - wide.content_width) / 2.0
            + wide.content_padding_x
            + wide.left_width
            + wide.gap
            + super::IMMERSIVE_RIGHT_PAD_LEFT;
        let expected_start_width = wide.right_width - super::IMMERSIVE_RIGHT_PAD_LEFT;
        assert!((start_rect.0 - expected_start_x).abs() < 0.001);
        assert!((start_rect.2 - expected_start_width).abs() < 0.001);
        assert!((start_rect.3 - wide.fixed_content_height.unwrap()).abs() < 0.001);
        assert!((end_rect.0 - compact.padding_x).abs() < 0.001);
        assert!((end_rect.2 - compact.stage_width).abs() < 0.001);
        assert!((middle_rect.0 - (start_rect.0 + end_rect.0) / 2.0).abs() < 0.001);
        assert!((middle_rect.2 - (start_rect.2 + end_rect.2) / 2.0).abs() < 0.001);

        assert!(compact_leave_active(false, false, true, 1.0));
        assert!(compact_leave_active(false, false, true, 0.5));
        assert!(!compact_leave_active(false, false, true, 0.0));
        assert!(!compact_leave_active(true, true, true, 0.5));
        assert!(!compact_leave_active(false, true, true, 0.5));
        assert!(!compact_leave_active(false, false, false, 0.5));

        // <=900 直接进入紧凑纯歌词；901 保持双栏布局；无歌曲不进入紧凑模式。
        assert!(immersive_compact_active(900.0, true));
        assert!(immersive_compact_active(800.0, true));
        assert!(!immersive_compact_active(900.0, false));
        assert!(!immersive_compact_active(901.0, true));

        let at_900 = immersive_layout(900.0, 900.0);
        assert!(at_900.narrow);
        assert!((at_900.padding_x - 20.0).abs() < 0.001);
        assert!((at_900.content_width - 430.0).abs() < 0.001);
        let lyrics_height = immersive_lyrics_full_max_height(900.0);
        assert!((lyrics_height - 570.0).abs() < 0.001);
        // 紧凑纯歌词不继承窄窗堆叠的行距/留白插值。
        assert_eq!(immersive_lyrics_line_blend(1.0, true), 0.0);
        assert_eq!(immersive_lyrics_line_blend(1.0, false), 1.0);
        let lyrics = at_900.compact_lyrics_rect(lyrics_height);
        assert!((lyrics.width - at_900.stage_width).abs() < 0.001);
        assert!((lyrics.width - at_900.right_width).abs() < 0.001);
        assert!((lyrics.x - at_900.padding_x).abs() < 0.001);
        assert!(lyrics.width > at_900.content_width);
        assert!(lyrics_height > (900.0_f32 * 0.5).clamp(260.0, 480.0));

        let at_901 = immersive_layout(901.0, 900.0);
        assert!(!at_901.narrow);
        assert!(at_901.fixed_content_height.is_some());
        assert!((at_901.left_width - at_901.right_width).abs() < 0.001);
        // 刚过窄窗阈值时列宽受限，歌曲信息块按基准比例整体缩放。
        let scale_901 = at_901.left_width / super::IMMERSIVE_COMPACT_DETAILS_WIDTH;
        assert!(
            (at_901.fixed_content_height.unwrap()
                - super::IMMERSIVE_COMPACT_DETAILS_HEIGHT * scale_901)
                .abs()
                < 0.01
        );
        assert!((at_901.art_side - super::IMMERSIVE_COMPACT_DETAILS_ART * scale_901).abs() < 0.01);
    }

    #[test]
    fn wide_single_view_follows_setting_and_window_width() {
        assert!(!immersive_single_setting(true, ImmersiveViewMode::Both));
        assert!(!immersive_single_setting(false, ImmersiveViewMode::Lyrics));
        assert!(immersive_single_setting(true, ImmersiveViewMode::Lyrics));
        assert!(immersive_single_setting(true, ImmersiveViewMode::Details));

        // 宽窗默认仍为双栏；单栏设置分别映射到歌词/信息单栏。
        assert_eq!(
            immersive_wide_single_view(901.0, true, ImmersiveViewMode::Both),
            None
        );
        assert_eq!(
            immersive_wide_single_view(901.0, true, ImmersiveViewMode::Lyrics),
            Some(ImmersiveCompactView::Lyrics)
        );
        assert_eq!(
            immersive_wide_single_view(1440.0, true, ImmersiveViewMode::Details),
            Some(ImmersiveCompactView::Details)
        );
        // 900 及以下属于窄窗紧凑模式，无歌曲保持空态，均不启用宽窗单栏。
        assert_eq!(
            immersive_wide_single_view(900.0, true, ImmersiveViewMode::Lyrics),
            None
        );
        assert_eq!(
            immersive_wide_single_view(1440.0, false, ImmersiveViewMode::Details),
            None
        );
    }

    #[test]
    fn wide_single_layout_reuses_compact_geometry() {
        let (width, height) = (1440.0_f32, 900.0_f32);
        // 默认双栏仍沿用原宽窗布局。
        let both = immersive_page_layout(width, height, true, ImmersiveViewMode::Both);
        assert_eq!(both, immersive_layout(width, height));
        assert!(!both.narrow);
        assert!(both.fixed_content_height.is_some());
        // 宽窗单栏与紧凑布局一致，并复用紧凑歌词/信息几何。
        for mode in [ImmersiveViewMode::Lyrics, ImmersiveViewMode::Details] {
            let layout = immersive_page_layout(width, height, true, mode);
            assert_eq!(layout, immersive_compact_layout(width, height));
            assert!(layout.narrow);
            assert!(layout.fixed_content_height.is_none());
            assert!((layout.padding_x - 20.0).abs() < 0.001);
            assert!((layout.stage_width - (width - 40.0)).abs() < 0.001);
        }
        let layout = immersive_page_layout(width, height, true, ImmersiveViewMode::Lyrics);
        let lyrics_height = immersive_compact_lyrics_height(width, height);
        assert!(lyrics_height <= layout.stage_inner_height() + 0.001);
        let lyrics = layout.compact_lyrics_rect(lyrics_height);
        assert!((lyrics.width - layout.stage_width).abs() < 0.001);
        assert!((lyrics.center_x() - (layout.padding_x + layout.stage_width / 2.0)).abs() < 0.001);
        // 矮窗下高度收紧到 stage 可视高度，不再溢出。
        let short = immersive_compact_lyrics_height(width, 520.0);
        let short_layout = immersive_page_layout(width, 520.0, true, ImmersiveViewMode::Lyrics);
        assert!((short - short_layout.stage_inner_height()).abs() < 0.001);

        let details = layout.compact_details_rect();
        let expected_scale = (layout.stage_width / super::IMMERSIVE_COMPACT_DETAILS_WIDTH)
            .min(layout.stage_inner_height() / super::IMMERSIVE_COMPACT_DETAILS_HEIGHT);
        assert!((layout.details_scale - expected_scale).abs() < 0.001);
        assert!(
            (details.height - super::IMMERSIVE_COMPACT_DETAILS_HEIGHT * expected_scale).abs()
                < 0.001
        );
        assert!((details.center_x() - (layout.padding_x + layout.stage_width / 2.0)).abs() < 0.001);
        assert!(details.height <= layout.stage_inner_height() + 0.001);
    }

    /// 离开紧凑过渡中单行文本的水平左边缘：过渡矩形内歌词列表右侧留白 8px，
    /// 行内左侧 padding 为 shift，左右空 spacer 按进度分配文本之外的剩余宽度。
    fn transition_line_left_edge(
        wide: &super::ImmersiveLayout,
        compact: &super::ImmersiveLayout,
        viewport_height: f32,
        compact_progress: f32,
        text_width: f32,
        shift: f32,
    ) -> f32 {
        let (x, _, width, _) =
            lyrics_transition_rect(wide, compact, viewport_height, compact_progress);
        let align_progress =
            lyrics_alignment_progress(compact_progress, compact.stage_width, width);
        let available = (width - 8.0 - shift).max(0.0);
        let text_width = text_width.min(available);
        let remaining = (available - text_width).max(0.0);
        let (left_grow, right_grow) = lyrics_alignment_spacers(align_progress);
        x + shift + remaining * (left_grow / (left_grow + right_grow))
    }

    #[test]
    fn leave_compact_alignment_spacers_interpolate_center_to_left() {
        // 进度 1：左右等权重，居中偏移占剩余宽度 1/2。
        let (left, right) = lyrics_alignment_spacers(1.0);
        assert!((left - 1.0).abs() < 0.001);
        assert!((right - 1.0).abs() < 0.001);
        assert!((left / (left + right) - 0.5).abs() < 0.001);

        // 进度 0.5：左侧权重 0.5、右侧 1.5，居中偏移占 1/4。
        let (left, right) = lyrics_alignment_spacers(0.5);
        assert!((left - 0.5).abs() < 0.001);
        assert!((right - 1.5).abs() < 0.001);
        assert!((left / (left + right) - 0.25).abs() < 0.001);

        // 进度 0：空间全部分配到右侧，文本左对齐。
        let (left, right) = lyrics_alignment_spacers(0.0);
        assert!(left.abs() < 0.001);
        assert!((right - 2.0).abs() < 0.001);
        assert!(left / (left + right) < 0.001);

        // 越界进度被夹紧到端点。
        assert_eq!(lyrics_alignment_spacers(-1.0), (0.0, 2.0));
        assert_eq!(lyrics_alignment_spacers(2.0), (1.0, 1.0));

        // 重参数化后端点仍为 1/0，中间值被拉向居中侧以保证全局单调右移。
        let compact_width = 1080.0;
        let wide_width = 400.0;
        assert!((lyrics_alignment_progress(1.0, compact_width, compact_width) - 1.0).abs() < 0.001);
        assert!((lyrics_alignment_progress(0.0, compact_width, wide_width)).abs() < 0.001);
        let transition_width = wide_width + (compact_width - wide_width) * 0.5;
        let mid = lyrics_alignment_progress(0.5, compact_width, transition_width);
        assert!(mid > 0.5 && mid < 1.0, "mid {mid}");
        assert!((mid - compact_width * 0.5 / transition_width).abs() < 0.001);
    }

    #[test]
    fn leave_compact_lyrics_move_monotonically_from_center_to_left() {
        let viewport_height = 900.0_f32;
        for viewport_width in [1121.0_f32, 1240.0, 1600.0] {
            let wide = immersive_wide_layout(viewport_width, viewport_height);
            let compact = immersive_compact_layout(viewport_width, viewport_height);
            let wide_rect = lyrics_transition_rect(&wide, &compact, viewport_height, 0.0);
            let compact_rect = lyrics_transition_rect(&wide, &compact, viewport_height, 1.0);

            // 终点容器矩形与真实宽窗右栏（扣除右栏左侧 10px 留白）一致。
            let wide_right = wide.right_rect(0.0, 0.0);
            assert!(
                (wide_rect.0 - (wide_right.x + super::IMMERSIVE_RIGHT_PAD_LEFT)).abs() < 0.001,
                "width {viewport_width}: end x"
            );
            assert!(
                (wide_rect.2 - (wide_right.width - super::IMMERSIVE_RIGHT_PAD_LEFT)).abs() < 0.001,
                "width {viewport_width}: end width"
            );
            assert!(
                (wide_rect.3 - wide.fixed_content_height.unwrap()).abs() < 0.001,
                "width {viewport_width}: end height"
            );

            // 起点容器矩形与紧凑纯歌词全宽矩形一致。
            let compact_lyrics = compact.compact_lyrics_rect(immersive_compact_lyrics_height(
                viewport_width,
                viewport_height,
            ));
            assert!((compact_rect.0 - compact_lyrics.x).abs() < 0.001);
            assert!((compact_rect.2 - compact_lyrics.width).abs() < 0.001);

            for text_width in [80.0_f32, 200.0, 340.0] {
                for shift in [0.0_f32, 4.0] {
                    // 起点等于紧凑居中位置：容器扣除右侧 8px 与行内 shift 后居中，
                    // 等价于 (可用宽度 - 文本宽度) / 2 + shift / 2。
                    let expected_start =
                        compact_rect.0 + (compact_rect.2 - 8.0 - text_width) / 2.0 + shift / 2.0;
                    // 终点等于宽窗右栏左对齐位置。
                    let expected_end = wide_rect.0 + shift;
                    let start = transition_line_left_edge(
                        &wide,
                        &compact,
                        viewport_height,
                        1.0,
                        text_width,
                        shift,
                    );
                    assert!(
                        (start - expected_start).abs() < 0.001,
                        "width {viewport_width}, text {text_width}, shift {shift}: start {start} != {expected_start}"
                    );

                    let mut previous = start;
                    for step in 1..=20 {
                        let progress = 1.0 - step as f32 / 20.0;
                        let left = transition_line_left_edge(
                            &wide,
                            &compact,
                            viewport_height,
                            progress,
                            text_width,
                            shift,
                        );
                        assert!(
                            left > previous,
                            "width {viewport_width}, text {text_width}, shift {shift}, progress {progress}: {left} <= {previous}"
                        );
                        previous = left;
                    }
                    assert!(
                        (previous - expected_end).abs() < 0.001,
                        "width {viewport_width}, text {text_width}, shift {shift}: end {previous} != {expected_end}"
                    );
                }
            }
        }
    }

    #[test]
    fn lyrics_transition_env_covers_enter_leave_steady_and_narrow_empty() {
        let viewport_height = 900.0_f32;

        // 进入紧凑：宽窗进入 ≤900 且进度未到 1，高度与对齐进度取自同一过渡矩形。
        let enter_width = 800.0_f32;
        let enter_progress = 0.5_f32;
        let (active, height, align) =
            lyrics_transition_env(enter_width, viewport_height, true, enter_progress, true);
        assert!(active);
        let wide = immersive_wide_layout(enter_width, viewport_height);
        let compact = immersive_compact_layout(enter_width, viewport_height);
        let rect = lyrics_transition_rect(&wide, &compact, viewport_height, enter_progress);
        assert!((height - rect.3).abs() < 0.001);
        let expected_align = lyrics_alignment_progress(enter_progress, compact.stage_width, rect.2);
        assert!((align - expected_align).abs() < 0.001);
        assert!(align > 0.0 && align <= 1.0);
        // 紧凑信息页不启用歌词进入叠加过渡，父子必须得到同一结果。
        assert_eq!(
            lyrics_transition_env(enter_width, viewport_height, true, enter_progress, false),
            (false, 0.0, 0.0)
        );
        assert_eq!(
            lyrics_transition_env(enter_width, viewport_height, true, 1.0, true),
            (false, 0.0, 0.0)
        );

        // 离开紧凑：非紧凑宽窗且进度从 1 回落仍在过渡；归零后结束。
        let leave_width = 1120.0_f32;
        let leave_progress = 0.5_f32;
        let (active, height, align) =
            lyrics_transition_env(leave_width, viewport_height, true, leave_progress, true);
        assert!(active);
        let wide = immersive_wide_layout(leave_width, viewport_height);
        let compact = immersive_compact_layout(leave_width, viewport_height);
        let rect = lyrics_transition_rect(&wide, &compact, viewport_height, leave_progress);
        assert!((height - rect.3).abs() < 0.001);
        let expected_align = lyrics_alignment_progress(leave_progress, compact.stage_width, rect.2);
        assert!((align - expected_align).abs() < 0.001);
        assert_eq!(
            lyrics_transition_env(leave_width, viewport_height, true, 0.0, true),
            (false, 0.0, 0.0)
        );

        // 稳态宽窗：进度停在 0，不进入任何过渡。
        assert_eq!(
            lyrics_transition_env(1240.0, viewport_height, true, 0.0, true),
            (false, 0.0, 0.0)
        );

        // 窄窗无歌曲：即使进度残留，也不进入过渡。
        assert_eq!(
            lyrics_transition_env(800.0, viewport_height, false, 0.5, true),
            (false, 0.0, 0.0)
        );
    }

    #[test]
    fn compact_enter_transition_scales_live_with_viewport() {
        let viewport_height = 900.0_f32;
        let live_widths = [900.0_f32, 800.0, 700.0, 600.0];
        let mut mid_widths = Vec::with_capacity(live_widths.len());
        let mut mid_xs = Vec::with_capacity(live_widths.len());
        for &live_width in &live_widths {
            let wide = immersive_wide_layout(live_width, viewport_height);
            let compact = immersive_compact_layout(live_width, viewport_height);
            let start = lyrics_transition_rect(&wide, &compact, viewport_height, 0.0);
            let end = lyrics_transition_rect(&wide, &compact, viewport_height, 1.0);

            // 进度 0：等于实时宽窗右栏矩形（窗口缩小时持续线性变化，不塌陷也不冻结）。
            let wide_right = wide.right_rect(0.0, 0.0);
            assert!(
                (start.0 - (wide_right.x + super::IMMERSIVE_RIGHT_PAD_LEFT)).abs() < 0.001,
                "live {live_width}: start x"
            );
            assert!(
                (start.1 - (viewport_height - wide.fixed_content_height.unwrap()) / 2.0).abs()
                    < 0.001,
                "live {live_width}: start y"
            );
            assert!(
                (start.2 - (wide.right_width - super::IMMERSIVE_RIGHT_PAD_LEFT)).abs() < 0.001,
                "live {live_width}: start width"
            );
            assert!(
                (start.3 - wide.fixed_content_height.unwrap()).abs() < 0.001,
                "live {live_width}: start height"
            );

            // 进度 1：等于当前实时紧凑布局的静态歌词矩形。
            let static_layout = immersive_layout(live_width, viewport_height);
            let static_lyrics = static_layout
                .compact_lyrics_rect(immersive_compact_lyrics_height(live_width, viewport_height));
            assert!(
                (end.0 - static_lyrics.x).abs() < 0.001,
                "live {live_width}: end x"
            );
            assert!(
                (end.1 - static_lyrics.y).abs() < 0.001,
                "live {live_width}: end y"
            );
            assert!(
                (end.2 - static_lyrics.width).abs() < 0.001,
                "live {live_width}: end width"
            );
            assert!(
                (end.3 - static_lyrics.height).abs() < 0.001,
                "live {live_width}: end height"
            );

            for &progress in &[0.25_f32, 0.5, 0.75] {
                let mid = lyrics_transition_rect(&wide, &compact, viewport_height, progress);
                for (label, got, expected) in [
                    ("x", mid.0, start.0 + (end.0 - start.0) * progress),
                    ("y", mid.1, start.1 + (end.1 - start.1) * progress),
                    ("w", mid.2, start.2 + (end.2 - start.2) * progress),
                    ("h", mid.3, start.3 + (end.3 - start.3) * progress),
                ] {
                    assert!(
                        (got - expected).abs() < 0.001,
                        "live {live_width}, progress {progress}, {label}: {got} != {expected}"
                    );
                }
            }

            let mid = lyrics_transition_rect(&wide, &compact, viewport_height, 0.5);
            mid_widths.push(mid.2);
            mid_xs.push(mid.0);
        }

        // 固定进度下两端都随实时窗口线性变化，过渡容器不会定格在触发帧。
        for i in 0..live_widths.len() - 1 {
            assert!(
                mid_widths[i] > mid_widths[i + 1],
                "mid widths should change with live width: {mid_widths:?}"
            );
            assert!(
                mid_xs[i] > mid_xs[i + 1],
                "mid x should move linearly with live width: {mid_xs:?}"
            );
        }
        // 紧凑档内宽窗右栏随窗口线性变化（斜率 0.5）、紧凑目标随窗口 1:1 变化，
        // 中点宽度斜率 = (1 - p) * 0.5 + p * 1.0 = 0.75。
        for (i, widths) in live_widths.windows(2).enumerate() {
            let slope = (mid_widths[i + 1] - mid_widths[i]) / (widths[1] - widths[0]);
            assert!(
                (slope - 0.75).abs() < 0.001,
                "mid width slope {slope} != 0.75, widths {mid_widths:?}"
            );
        }
    }

    #[test]
    fn compact_enter_details_transition_matches_compact_details_layout() {
        let viewport_height = 900.0_f32;
        let live_widths = [900.0_f32, 800.0, 700.0, 600.0];
        for &live_width in &live_widths {
            let wide = immersive_wide_layout(live_width, viewport_height);
            let compact = immersive_compact_layout(live_width, viewport_height);
            let start = details_transition_rect(&wide, &compact, viewport_height, 0.0);
            let end = details_transition_rect(&wide, &compact, viewport_height, 1.0);

            // 起点在实时宽窗左栏内居中，尺寸按宽窗 details_scale 计算。
            let wide_width = super::IMMERSIVE_COMPACT_DETAILS_WIDTH * wide.details_scale;
            let content_x = wide.padding_x + (wide.stage_width - wide.content_width) / 2.0;
            let left_x = content_x + wide.content_padding_x;
            assert!(
                (start.0 - (left_x + (wide.left_width - wide_width) / 2.0)).abs() < 0.001,
                "live {live_width}: start x"
            );
            assert!(
                (start.2 - wide_width).abs() < 0.001,
                "live {live_width}: start width"
            );
            assert!(
                (start.3 - super::IMMERSIVE_COMPACT_DETAILS_HEIGHT * wide.details_scale).abs()
                    < 0.001,
                "live {live_width}: start height"
            );

            // 终点与固定紧凑布局的播放信息块完全一致。
            let layout = immersive_layout(live_width, viewport_height);
            let expected = layout.compact_details_rect();
            assert!(
                (end.0 - expected.x).abs() < 0.001,
                "live {live_width}: end x"
            );
            assert!(
                (end.1 - expected.y).abs() < 0.001,
                "live {live_width}: end y"
            );
            assert!(
                (end.2 - expected.width).abs() < 0.001,
                "live {live_width}: end width"
            );
            assert!(
                (end.3 - expected.height).abs() < 0.001,
                "live {live_width}: end height"
            );
            let end_scale = end.2 / super::IMMERSIVE_COMPACT_DETAILS_WIDTH;
            assert!(
                (end_scale - layout.details_scale).abs() < 0.001,
                "live {live_width}: end scale {end_scale} != {}",
                layout.details_scale
            );

            // 中点尺寸等于两端线性插值，封面/文本缩放同源。
            let mid = details_transition_rect(&wide, &compact, viewport_height, 0.5);
            for (label, got, expected) in [
                ("x", mid.0, (start.0 + end.0) / 2.0),
                ("y", mid.1, (start.1 + end.1) / 2.0),
                ("w", mid.2, (start.2 + end.2) / 2.0),
                ("h", mid.3, (start.3 + end.3) / 2.0),
            ] {
                assert!(
                    (got - expected).abs() < 0.001,
                    "live {live_width}, {label}: {got} != {expected}"
                );
            }
        }

        // 实时改变窗口高度时，紧凑目标的信息块按高度线性缩放并参与过渡，不会定格。
        let mut mid_heights = Vec::new();
        for height in [900.0_f32, 720.0, 600.0, 520.0] {
            let wide = immersive_wide_layout(800.0, height);
            let compact = immersive_compact_layout(800.0, height);
            let mid = details_transition_rect(&wide, &compact, height, 0.5);
            let end = details_transition_rect(&wide, &compact, height, 1.0);
            let layout = immersive_layout(800.0, height);
            let expected = layout.compact_details_rect();
            assert!((end.0 - expected.x).abs() < 0.001, "height {height}: end x");
            assert!((end.1 - expected.y).abs() < 0.001, "height {height}: end y");
            assert!(
                (end.2 - expected.width).abs() < 0.001,
                "height {height}: end width"
            );
            assert!(
                (end.3 - expected.height).abs() < 0.001,
                "height {height}: end height"
            );
            mid_heights.push(mid.3);
        }
        for pair in mid_heights.windows(2) {
            assert!(
                pair[0] > pair[1],
                "mid heights should shrink with height: {mid_heights:?}"
            );
        }
    }

    #[test]
    fn compact_enter_transition_end_matches_static_compact_layout() {
        for (width, height) in [
            (900.0_f32, 900.0_f32),
            (800.0, 720.0),
            (700.0, 600.0),
            (600.0, 520.0),
        ] {
            let wide = immersive_wide_layout(width, height);
            let compact = immersive_compact_layout(width, height);
            let end = lyrics_transition_rect(&wide, &compact, height, 1.0);
            let layout = immersive_layout(width, height);
            assert!(layout.narrow, "{width}x{height}");
            let lyrics_height = immersive_compact_lyrics_height(width, height);
            // 矮窗下紧凑歌词高度受 stage 可视高度收紧。
            assert!(
                lyrics_height <= layout.stage_inner_height() + 0.001,
                "{width}x{height}: {lyrics_height} > {}",
                layout.stage_inner_height()
            );
            let expected = layout.compact_lyrics_rect(lyrics_height);
            assert!((end.0 - expected.x).abs() < 0.001, "{width}x{height}: x");
            assert!((end.1 - expected.y).abs() < 0.001, "{width}x{height}: y");
            assert!(
                (end.2 - expected.width).abs() < 0.001,
                "{width}x{height}: width"
            );
            assert!(
                (end.3 - expected.height).abs() < 0.001,
                "{width}x{height}: height"
            );
        }

        // 实时改变高度时，宽窗端与紧凑端都随当前高度变化，矮窗下紧凑目标线性收紧。
        let tall_wide = immersive_wide_layout(900.0, 900.0);
        let tall_compact = immersive_compact_layout(900.0, 900.0);
        let tall_rect = lyrics_transition_rect(&tall_wide, &tall_compact, 900.0, 0.5);
        let short_wide = immersive_wide_layout(900.0, 520.0);
        let short_compact = immersive_compact_layout(900.0, 520.0);
        let short_rect = lyrics_transition_rect(&short_wide, &short_compact, 520.0, 0.5);
        assert!(short_rect.3 < tall_rect.3);
        let short_start_width = short_wide.right_width - super::IMMERSIVE_RIGHT_PAD_LEFT;
        assert!(
            (short_rect.2 - (short_start_width + short_compact.stage_width) / 2.0).abs() < 0.001
        );
    }

    #[test]
    fn compact_layout_centers_lyrics_and_details_independently() {
        let layout = immersive_layout(800.0, 900.0);
        assert!(layout.narrow);
        assert!(layout.scrollable);
        assert!(layout.fixed_content_height.is_none());
        let stage = layout.stage_rect();
        let center_y = stage.center_y();

        // 纯歌词占满 stage 可用宽度，并在 stage 内水平、垂直居中。
        let lyrics_height = immersive_compact_lyrics_height(800.0, 900.0);
        assert!((lyrics_height - 570.0).abs() < 0.001);
        let lyrics = layout.compact_lyrics_rect(lyrics_height);
        assert!((lyrics.center_x() - stage.center_x()).abs() < 0.01);
        assert!((lyrics.center_y() - center_y).abs() < 0.01);
        assert!((lyrics.width - stage.width).abs() < 0.001);
        assert!(lyrics.width > layout.content_width);
        assert_eq!(layout.scroll_max_y(lyrics.height), 0.0);

        // 播放信息按基准尺寸等比线性填满 stage 内容盒并居中，不再需要页面滚动。
        assert!(layout.details_scale > 0.0);
        let details = layout.compact_details_rect();
        let expected_width = super::IMMERSIVE_COMPACT_DETAILS_WIDTH * layout.details_scale;
        assert!((details.width - expected_width).abs() < 0.001);
        assert!((details.center_x() - stage.center_x()).abs() < 0.01);
        assert!((details.center_y() - center_y).abs() < 0.01);
        assert!(details.y >= stage.y - 0.001);
        assert_eq!(layout.scroll_max_y(details.height), 0.0);
        assert!(!super::immersive_page_scrollable(800.0, 900.0, true));
    }

    #[test]
    fn compact_views_fit_and_scroll_in_short_windows() {
        let layout = immersive_layout(800.0, 600.0);
        assert!(layout.narrow);
        assert!(layout.scrollable);

        // 600 高时紧凑歌词高度收紧到 stage 可视高度，并在其中垂直居中。
        let inner = layout.stage_inner_height();
        let lyrics_height = immersive_compact_lyrics_height(800.0, 600.0);
        assert!((lyrics_height - immersive_lyrics_full_max_height(600.0)).abs() < 0.001);
        assert!(lyrics_height <= inner + 0.001);
        let lyrics = layout.compact_lyrics_rect(lyrics_height);
        assert_eq!(layout.scroll_max_y(lyrics.height), 0.0);
        assert!((lyrics.center_y() - 300.0).abs() < 0.01);
        assert!((lyrics.center_x() - 400.0).abs() < 0.01);

        // 播放信息在矮窗中等比缩小，完整落入 stage 且不启用页面滚动。
        let details = layout.compact_details_rect();
        assert!(layout.details_scale < 1.0);
        assert!(details.width <= layout.stage_width + 0.001);
        assert!(details.height <= inner + 0.001);
        assert_eq!(layout.scroll_max_y(details.height), 0.0);
        assert!((details.center_x() - 400.0).abs() < 0.01);
        assert!((details.center_y() - 300.0).abs() < 0.01);
        assert!(details.y >= layout.top_bar_height + layout.stage_padding_y - 0.001);
        assert!(!super::immersive_page_scrollable(800.0, 600.0, true));
        // 宽窗矮屏同样通过线性缩放适配，不再启用页面滚动。
        assert!(!super::immersive_page_scrollable(1440.0, 600.0, true));

        // 更矮窗口下纯歌词取全高规则与可视高度的较小值，并保持水平、垂直居中。
        let shorter = immersive_layout(800.0, 520.0);
        let short_lyrics_height = immersive_compact_lyrics_height(800.0, 520.0);
        assert!(
            (short_lyrics_height
                - super::immersive_lyrics_full_max_height(520.0).min(shorter.stage_inner_height()))
            .abs()
                < 0.001
        );
        let short_lyrics = shorter.compact_lyrics_rect(short_lyrics_height);
        assert_eq!(shorter.scroll_max_y(short_lyrics.height), 0.0);
        assert!((short_lyrics.center_x() - 400.0).abs() < 0.01);
        assert!((short_lyrics.center_y() - 260.0).abs() < 0.01);
        assert!(short_lyrics.y >= shorter.top_bar_height + shorter.stage_padding_y - 0.001);
    }

    #[test]
    fn short_layout_fits_without_clipping_top_or_exceeding_bottom() {
        let layout = immersive_layout(1440.0, 600.0);
        assert!(!layout.narrow);
        assert!(!super::immersive_page_scrollable(1440.0, 600.0, true));

        let content = layout.content_rect(560.0, 420.0);
        // 内容上下边界落在顶部栏之间，不被舞台或窗口裁切。
        assert!(content.y >= layout.top_bar_height - 0.001);
        assert!(content.y + content.height <= 600.0 - layout.top_bar_height + 0.001);
        // content 仍在窗口内垂直居中。
        assert!((content.center_y() - 300.0).abs() < 0.01);
        // 水平仍居中。
        assert!((content.center_x() - 720.0).abs() < 0.01);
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
        assert_eq!(metrics.content_height(), rows + 2.0 * 19.0);
    }

    #[test]
    fn content_height_formula_matches_item_sum_for_all_active_positions() {
        for line_count in [0usize, 1, 2, 7, 100] {
            let candidates = [None, Some(0), Some(line_count.saturating_sub(1)), Some(999)];
            for active_index in candidates {
                for (inactive, active, gap, padding_top, padding_bottom) in
                    [(30.0, 40.0, 19.0, 0.0, 0.0), (22.5, 28.75, 17.0, 4.0, 4.0)]
                {
                    let metrics = LyricsRowMetrics {
                        inactive_height: inactive,
                        active_height: active,
                        gap,
                        padding_top,
                        padding_bottom,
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
        assert_eq!(
            metrics.item_height(0),
            metrics.row_height(0) + metrics.padding_top
        );
        assert_eq!(metrics.item_height(1), metrics.row_height(1));
        assert_eq!(metrics.item_height(2), metrics.row_height(2));
        assert_eq!(
            metrics.item_height(3),
            metrics.row_height(3) + metrics.padding_bottom
        );
    }

    #[test]
    fn lyrics_slots_fit_integer_rows_without_clipping() {
        for (height, base_row, preferred_gap) in [
            (738.0_f32, 40.0_f32, 19.0_f32),
            (570.0, 40.0, 19.0),
            (450.0, 40.0, 19.0),
            (100.0, 40.0, 19.0),
            (30.0, 40.0, 19.0),
        ] {
            let slots = lyrics_slot_layout(height, base_row, preferred_gap, 1.0);
            assert!(slots.visible_rows >= 1);
            let rows = slots.visible_rows as f32;
            let total = rows * slots.row_height + (rows - 1.0) * slots.gap;
            assert!(
                total <= height + 0.001 && height - total < slots.pitch() + 1.0,
                "height {height}: rows {} row {} gap {} total {total}",
                slots.visible_rows,
                slots.row_height,
                slots.gap
            );
            if slots.visible_rows >= 2 {
                assert!((slots.gap - preferred_gap).abs() < 9.0);
            }
        }
    }

    #[test]
    fn wheel_steps_are_row_based_for_slow_fast_and_discrete_inputs() {
        let pitch = 55.0;
        // 离散滚轮一格一行，快速滚轮一次多行。
        let mut accum = 0.0;
        let mut direction = 0.0;
        assert_eq!(
            wheel_row_steps(&mut accum, &mut direction, 1.0, pitch, true),
            1
        );
        assert_eq!(
            wheel_row_steps(&mut accum, &mut direction, -3.0, pitch, true),
            -3
        );
        assert_eq!(
            wheel_row_steps(&mut accum, &mut direction, 12.0, pitch, true),
            12
        );
        // 像素输入：慢速累计未满半行不移动，满半行后整行步进并保留余量。
        let mut accum = 0.0;
        let mut direction = 0.0;
        assert_eq!(
            wheel_row_steps(&mut accum, &mut direction, 15.0, pitch, false),
            0
        );
        assert_eq!(
            wheel_row_steps(&mut accum, &mut direction, 20.0, pitch, false),
            1
        );
        assert!(accum < 0.0);
        // 方向反转时清空反向余量。
        assert_eq!(
            wheel_row_steps(&mut accum, &mut direction, -5.0, pitch, false),
            0
        );
        assert!((accum + 5.0 / pitch).abs() < 1e-4);
        // 快速像素输入一次换算为多行。
        let mut accum = 0.0;
        let mut direction = 0.0;
        assert_eq!(
            wheel_row_steps(&mut accum, &mut direction, 6.0 * pitch, pitch, false),
            6
        );
        assert!(accum.abs() < 1e-4);
    }

    #[test]
    fn lyrics_follow_and_snap_align_to_row_boundaries() {
        let height = 738.0;
        let slots = lyrics_slot_layout(height, 40.0, 19.0, 1.0);
        let pitch = slots.pitch();
        let visible = slots.visible_rows;
        let line_count = 40usize;
        let max_top = line_count - visible;
        let content_height =
            line_count as f32 * slots.row_height + (line_count - 1) as f32 * slots.gap;
        let center_slot = (visible - 1) / 2;
        let top_row = |index: usize| index.saturating_sub(center_slot).min(max_top);

        // 开头活跃行从顶部逐行下移。
        for index in 0..=center_slot {
            let target =
                lyrics_follow_target(index, line_count, visible, pitch, content_height, height);
            assert_eq!(target, -(top_row(index) as f32 * pitch));
            if index <= center_slot {
                assert_eq!(top_row(index), 0, "index {index}");
            }
        }
        // 中段固定在中间槽位。
        for index in center_slot..30 {
            let target =
                lyrics_follow_target(index, line_count, visible, pitch, content_height, height);
            let slot = (target / -pitch).round() as usize;
            assert_eq!(index - slot, center_slot, "index {index}");
        }
        // 末尾到达最大滚动距离后，活跃行继续下移，最后一行贴底。
        let last = line_count - 1;
        let last_target =
            lyrics_follow_target(last, line_count, visible, pitch, content_height, height);
        let max_scroll = (content_height - height).max(0.0);
        assert!((last_target + max_scroll.min(max_top as f32 * pitch)).abs() < 0.001);
        assert_eq!(last - max_top, visible - 1);
        // 手动滚动偏移吸附到最近行边界并限制在合法范围。
        assert!(
            (lyrics_snap_offset(
                -3.0 * pitch - 0.4 * pitch,
                pitch,
                line_count,
                visible,
                content_height,
                height,
            ) + 3.0 * pitch)
                .abs()
                < 0.001
        );
        assert!(
            (lyrics_snap_offset(
                -3.0 * pitch - 0.6 * pitch,
                pitch,
                line_count,
                visible,
                content_height,
                height,
            ) + 4.0 * pitch)
                .abs()
                < 0.001
        );
        assert!(
            (lyrics_snap_offset(50.0, pitch, line_count, visible, content_height, height)).abs()
                < 0.001
        );
        assert!(
            (lyrics_snap_offset(-9999.0, pitch, line_count, visible, content_height, height,)
                + max_scroll)
                .abs()
                < 0.001
        );
    }
}
