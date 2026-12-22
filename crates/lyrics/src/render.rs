//! OSD 歌词卡片渲染：cosmic-text 字形 + X11 ARGB 像素缓冲。
//!
//! 本模块只负责「歌词卡片」这一层。悬浮工具栏是独立的 X11 窗口，几何与绘制
//! 在 `toolbar` 模块中完成；两层各自持有 ARGB32 像素缓冲。像素统一使用
//! **预乘 alpha**（RGB × A / 255），与 X11 合成器的约定一致，半透明边缘不会
//! 被二次乘 alpha 而产生白边。

use std::f32::consts::{FRAC_PI_2, PI};
use std::sync::Arc;

use cosmic_text::{
    Attrs, Buffer, CacheKey, Color, FontSystem, Metrics, Shaping, SwashCache, SwashContent, Weight,
    Wrap,
};

use crate::{config, OsdSlot};

pub const WIDTH: u16 = 940;
/// 窗口高度：容纳最大字号下的滚动双行卡片（`CARD_Y + card_height`）。
pub const HEIGHT: u16 = 340;
pub const MIN_WIDTH: u16 = 360;
pub const PADDING: i32 = 24;
/// 歌词卡片在窗口内的顶部偏移：上方空间留给独立的工具栏窗口。
pub const CARD_Y: i32 = 100;
/// 双行 / 单行卡片高度；滚动双行按字号自适应，但不小于该值。
pub const CARD_HEIGHT: i32 = 140;
const CARD_RADIUS: i32 = 16;

/// 穿透模式可视把手的尺寸；不可见命中区在其基础上向外扩展。
const GRIP_W: i32 = 44;
const GRIP_H: i32 = 4;
/// 不可见命中区在可视把手基础上向外扩展的边距。
const GRIP_HIT_PAD_X: i32 = 22;
const GRIP_HIT_PAD_Y: i32 = 6;

/// 滚动双行：卡片上下内边距、行槽间距。
const SCROLL_LINE_PAD: f32 = 12.0;
const SCROLL_LINE_GAP: f32 = 6.0;
/// 下一行字号比例；与沉浸页的主次层级保持一致。
const SCROLL_SIDE_RATIO: f32 = 0.8;
const SCROLL_SIDE_MIN: f32 = 14.0;

/// 卡片内文字的水平内缩：随字号缩放，并限制在 12..=24px。
const SLOT_X_INSET_MIN: i32 = 12;
const SLOT_X_INSET_MAX: i32 = 24;
/// 双行模式期望的上下外边距，以及字号过大时的收缩下限。
const SLOT_V_PAD: f32 = 16.0;
const SLOT_V_PAD_MIN: f32 = 4.0;
/// 双行之间至少保留的视觉留白。
const SLOT_V_GAP_MIN: f32 = 8.0;
/// 无实测排版时的顶部槽位回退偏移。
const SLOT_TOP_OFFSET: i32 = 22;
/// 无实测排版时的底部槽位留白。
const SLOT_BOTTOM_INSET: i32 = 16;

/// 完全透明时虚线辅助边框的样式：6px 虚线 + 6px 间隔，1px 线宽。
const DASH_LEN: f32 = 6.0;
const DASH_GAP: f32 = 6.0;
const DASH_ALPHA: u8 = 0x59;
/// 沿圆角矩形周长采样的最大步长；越小圆弧越平滑。
const DASH_SAMPLE_STEP: f32 = 0.5;

const LINE_HEIGHT: f32 = 38.0;
const FONT_SIZE: f32 = 28.0;

/// 画布的目标字节序，不是源颜色语义。
///
/// `Rgba`：内存字节为 R,G,B,A；`Bgra`：内存字节为 B,G,R,A。
/// 两者都保持预乘 alpha，仅改变通道在字节流中的位置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PixelOrder {
    Rgba,
    Bgra,
}

#[inline(always)]
const fn order_from_bgra<const BGRA: bool>() -> PixelOrder {
    if BGRA {
        PixelOrder::Bgra
    } else {
        PixelOrder::Rgba
    }
}

/// 长行自适应缩小的下限系数：不低于用户字号的 70%，且不低于 16px。
const FIT_MIN_RATIO: f32 = 0.7;
const FIT_MIN_FONT: f32 = 16.0;
/// 省略号与其左侧可见文本的间距。
const ELLIPSIS_GAP: f32 = 2.0;
const ELLIPSIS: &str = "…";
/// 长行适配缓存上限；逐字推进时同一完整行只测量一次。
const FIT_CACHE_CAP: usize = 64;
/// 绘制布局缓存上限：可见行只有 2~3 行，留出测量与滑出行的余量即可。
const LAYOUT_CACHE_CAP: usize = 12;
/// SwashCache 字形位图与轮廓命令合计条目的硬上限。
///
/// 稳态下可见歌词、滚动双行与工具栏文字只占数百条，4096 留出充足余量；
/// 仅在长会话积累到上限时于渲染周期边界整体回收，不会每帧重光栅化。
pub(crate) const MAX_SWASH_GLYPH_CACHE_ENTRIES: usize = 4096;
/// 拖动上传条带在活跃行墨迹上下预留的像素，覆盖投影与抗锯齿边缘。
const DRAG_UPLOAD_PAD: i32 = 4;
/// 横向上传范围在活跃行可见宽度两侧预留的 1em 安全边距。
const UPLOAD_X_PAD_RATIO: f32 = 1.0;
/// 安全边距的最小像素数。
const UPLOAD_X_PAD_MIN: i32 = 1;
/// 亚像素填充覆盖率的指纹量化级数（1/16 px）。
const FILL_COVER_STEPS: f32 = 16.0;

/// 穿透模式把手的主题色，由 `config` 在渲染时解析。
/// 歌词文字颜色已独立配置，这里不再用于任何歌词文字。
fn grip_color(alpha: u8) -> Color {
    let (r, g, b) = config::theme_palette().text;
    Color::rgba(r, g, b, alpha)
}

/// 完全透明模式的虚线辅助边框色：由用户配置决定（灰黑 / 白色），
/// 不再读取歌词主题的 outline 色，因此切换 Light/Dark 不会改变虚线颜色。
fn guide_outline_color(choice: u8, alpha: u8) -> Color {
    let (r, g, b) = config::guide_rgb_for(choice);
    Color::rgba(r, g, b, alpha)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PixelRect {
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolbarButton {
    Prev,
    PlayPause,
    Next,
    SyncEarlier,
    SyncLater,
    Like,
    Lock,
    Through,
    Settings,
    Close,
}

/// 单帧工具栏状态快照：图标选择与 tooltip 文案都从同一份快照读取，
/// 避免同一帧内出现「图标已切换、提示仍是旧文案」的不一致。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolbarState {
    pub playing: bool,
    pub liked: bool,
    pub locked: bool,
    pub passthrough: bool,
}

impl ToolbarButton {
    pub fn tooltip(self, state: ToolbarState) -> &'static str {
        match self {
            Self::Prev => "上一首",
            Self::PlayPause => {
                if state.playing {
                    "暂停"
                } else {
                    "播放"
                }
            }
            Self::Next => "下一首",
            Self::SyncEarlier => "歌词提前 0.1s",
            Self::SyncLater => "歌词延后 0.1s",
            Self::Like => {
                if state.liked {
                    "取消收藏"
                } else {
                    "收藏"
                }
            }
            Self::Lock => {
                if state.locked {
                    "解锁位置"
                } else {
                    "锁定位置"
                }
            }
            Self::Through => {
                if state.passthrough {
                    "关闭鼠标穿透"
                } else {
                    "开启鼠标穿透"
                }
            }
            Self::Settings => "桌面歌词设置",
            Self::Close => "关闭歌词窗口",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ToolbarHit {
    pub button: ToolbarButton,
    pub x: i16,
    pub y: i16,
    pub width: u16,
    pub height: u16,
}

/// 歌词卡片本体：只有卡片区域接收输入（工具栏由独立窗口负责）。
pub fn ui_region(width: u16, card_height: i32) -> PixelRect {
    PixelRect {
        x: PADDING as i16,
        y: CARD_Y as i16,
        width: (width as i32 - 2 * PADDING) as u16,
        height: card_height as u16,
    }
}

/// 未 hover 时保留一个透明热点；点击可唤出工具条，但不绘制任何内容。
pub fn peek_region(width: u16) -> PixelRect {
    PixelRect {
        x: (width as i32 / 2 - 13) as i16,
        y: (CARD_Y - 18) as i16,
        width: 26,
        height: 10,
    }
}

/// 卡片底部的拖拽把手区域；其余非文字区域同样可拖动。
pub fn drag_handle_region(width: u16, card_height: i32) -> PixelRect {
    PixelRect {
        x: PADDING as i16,
        y: (CARD_Y + card_height - 30) as i16,
        width: (width / 6).min(120),
        height: 26,
    }
}

/// 穿透模式的视觉把手：卡片上沿或下沿居中的细胶囊。
///
/// 它必须落在 `toolbar::hover_band_input` 的屏幕范围内（隐藏时面向胶囊的一侧
/// 仍锚定在展开态位置，覆盖到卡片边缘内侧约 16px）。`at_bottom` 为 true 时
/// 把手移到卡片底部，对应工具栏位于卡片下方的布局。
pub fn grip_rect(width: u16, card_height: i32, at_bottom: bool) -> PixelRect {
    let y = if at_bottom {
        CARD_Y + card_height - 12
    } else {
        CARD_Y + 8
    };
    PixelRect {
        x: ((width as i32 - GRIP_W) / 2) as i16,
        y: y as i16,
        width: GRIP_W as u16,
        height: GRIP_H as u16,
    }
}

/// 穿透模式把手的不可见命中区，坐标与 [`grip_rect`] 相同（相对歌词窗口）。
///
/// 可视把手本身太细（`44 × 4`），难以稳定悬停；这里向外扩展 `22px`（左右）与
/// `6px`（上下）得到 `88 × 16` 的透明热区。命中区与可视把手同中心，并随选边
/// 镜像到卡片顶部或底部。它只用于收窄「是否唤出工具栏」的判定，不改变任何
/// 输入区或拖拽热区。
pub fn grip_hit_rect(width: u16, card_height: i32, at_bottom: bool) -> PixelRect {
    let grip = grip_rect(width, card_height, at_bottom);
    PixelRect {
        x: grip.x - GRIP_HIT_PAD_X as i16,
        y: grip.y - GRIP_HIT_PAD_Y as i16,
        width: (GRIP_W + 2 * GRIP_HIT_PAD_X) as u16,
        height: (GRIP_H + 2 * GRIP_HIT_PAD_Y) as u16,
    }
}

/// 文字绘制裁剪区：只允许落在歌词卡片内部，长文本/大字号不会越界。
#[derive(Clone, Copy)]
struct ClipRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

fn card_clip(width: u16, card_height: i32) -> ClipRect {
    ClipRect {
        left: PADDING,
        top: CARD_Y,
        right: width as i32 - PADDING,
        bottom: CARD_Y + card_height,
    }
}

/// 把相对 `CARD_Y` 的条带规范化为卡片内有效的 `(top, height)`。
///
/// 空条带或完全落在卡片外时返回 `None`，调用方据此回退完整渲染。
fn normalize_clear_band(top: i32, height: i32, card_height: i32) -> Option<(i32, i32)> {
    if height <= 0 || top < 0 || top >= card_height {
        return None;
    }
    let bottom = top.saturating_add(height).min(card_height);
    (bottom > top).then_some((top, bottom - top))
}

/// 卡片内文字的水平内缩：小字号保底 12px，大字号最多 24px。
fn slot_inset_x(font: f32) -> i32 {
    (font * 0.55)
        .round()
        .clamp(SLOT_X_INSET_MIN as f32, SLOT_X_INSET_MAX as f32) as i32
}

/// 左上槽位：固定从卡片左上区域开始。
fn slot_first_x(font: f32) -> i32 {
    PADDING + slot_inset_x(font)
}

/// 无实测排版时的顶部槽位 y（文字顶部）。
fn slot_top_y() -> i32 {
    CARD_Y + SLOT_TOP_OFFSET
}

/// 无实测排版时的底部槽位 y（文字顶部）。
fn slot_bottom_y(font: f32) -> i32 {
    let font_px = font.round() as i32;
    let bottom = CARD_Y + CARD_HEIGHT - SLOT_BOTTOM_INSET - font_px;
    // 极端字号下也不与顶部槽位重叠。
    bottom.max(slot_top_y() + font_px)
}

/// 右下槽位：按实际测量宽度右对齐，超宽时 clamp 到卡片左侧并由裁剪区截断。
fn slot_second_x(width: u16, measured: f32, font: f32) -> i32 {
    let right = width as i32 - PADDING - slot_inset_x(font);
    (right - measured.round() as i32).max(slot_first_x(font))
}

/// 行内可用宽度：固定使用基础字号对应的内缩，避免缩放与内缩互相迭代。
fn line_available_width(width: u16, base_font: f32) -> f32 {
    let inset = slot_inset_x(base_font);
    (width as i32 - 2 * PADDING - 2 * inset).max(0) as f32
}

/// 单行水平位置：在卡片内按实际文本宽度居中，并保留字号相关内缩。
fn single_line_x(width: u16, font: f32, measured: f32) -> i32 {
    let inset = slot_inset_x(font);
    let left = PADDING + inset;
    let right = width as i32 - PADDING - inset;
    let text_width = measured.round() as i32;
    left + (right - left - text_width).max(0) / 2
}

/// 单行垂直位置：让视觉行盒（ascent + descent）的中心落在卡片中心。
/// 返回值是**基线** y，与 `blit_glyph` 的 origin_y 约定一致。
fn centered_baseline(ascent: f32, descent: f32, card_height: i32) -> i32 {
    let text_height = ascent + descent;
    (CARD_Y as f32 + (card_height as f32 - text_height) / 2.0 + ascent).round() as i32
}

/// 基线 + 字体上下伸 → 墨迹的整数像素范围 `(top, bottom)`（窗口坐标）。
/// 上边界向下取整、下边界向上取整，保证条带覆盖所有抗锯齿边缘像素。
fn ink_bounds(baseline: i32, ascent: f32, descent: f32) -> (i32, i32) {
    (
        (baseline as f32 - ascent).floor() as i32,
        (baseline as f32 + descent).ceil() as i32,
    )
}

/// 双行上下外边距：优先 16px；字号 48 时自动收缩到 4px，保证两行不重叠。
fn two_line_pad(ascent: f32, descent: f32) -> f32 {
    let text_height = ascent + descent;
    ((CARD_HEIGHT as f32 - 2.0 * text_height - SLOT_V_GAP_MIN) / 2.0)
        .clamp(SLOT_V_PAD_MIN, SLOT_V_PAD)
}

/// 双行基线：第一行锚定顶部留白，第二行锚定底部留白。
fn two_line_baselines(ascent: f32, descent: f32) -> (i32, i32) {
    let pad = two_line_pad(ascent, descent);
    (
        (CARD_Y as f32 + pad + ascent).round() as i32,
        (CARD_Y as f32 + CARD_HEIGHT as f32 - pad - descent).round() as i32,
    )
}

/// 单行模式：水平居中 + 基于真实 ascent/descent 的垂直居中。
fn single_line_origin(
    width: u16,
    font: f32,
    measured: f32,
    ascent: f32,
    descent: f32,
    card_height: i32,
) -> (i32, i32) {
    (
        single_line_x(width, font, measured),
        centered_baseline(ascent, descent, card_height),
    )
}

/// 合并两行的垂直度量：同字号下通常一致，取最大值防止字体回退导致偏差。
fn merge_v_metrics(
    first: Option<(f32, f32, f32)>,
    second: Option<(f32, f32, f32)>,
) -> Option<(f32, f32, f32)> {
    match (first, second) {
        (Some((a1, d1, h1)), Some((a2, d2, h2))) => Some((a1.max(a2), d1.max(d2), h1.max(h2))),
        (Some(metrics), None) | (None, Some(metrics)) => Some(metrics),
        (None, None) => None,
    }
}

/// 滚动双行下一行字号：当前行的 80%，但不小于 14px。
pub(crate) fn scroll_side_font(active_font: f32) -> f32 {
    (active_font * SCROLL_SIDE_RATIO).max(SCROLL_SIDE_MIN)
}

/// 滚动双行卡片高度：上下内边距 + 主行槽 + 两个副行槽及间距，不小于双行卡片。
fn scroll_card_height(active_height: f32, side_height: f32) -> i32 {
    let raw = 2.0 * SCROLL_LINE_PAD + active_height + 2.0 * (side_height + SCROLL_LINE_GAP);
    (raw.round() as i32).max(CARD_HEIGHT)
}

/// 滚动双行的行槽顶部 y：只返回活跃行与下一行（不绘制上一行）。
///
/// 卡片高度被抬到双行高度时，整个双行块在卡片内垂直居中，
/// 从而保证活跃行始终落在卡片垂直中心。
fn scroll_tops(card_height: i32, active_height: f32, side_height: f32) -> (f32, f32) {
    let raw = 2.0 * SCROLL_LINE_PAD + active_height + 2.0 * (side_height + SCROLL_LINE_GAP);
    let block_top = CARD_Y as f32 + (card_height as f32 - raw) / 2.0;
    let active_top = block_top + SCROLL_LINE_PAD + side_height + SCROLL_LINE_GAP;
    let next_top = active_top + active_height + SCROLL_LINE_GAP;
    (active_top, next_top)
}

/// 行槽基线：槽内按视觉行盒（ascent + descent）垂直居中。
fn slot_baseline(top: f32, slot_height: f32, ascent: f32, descent: f32, offset: i32) -> i32 {
    (top + (slot_height - (ascent + descent)) / 2.0 + ascent).round() as i32 + offset
}

/// 歌词卡片静态图层的内容键：透明度 / 完全透明 / 虚线辅助 / 虚线颜色 / 主题 / 卡片高度。
/// `dark` 仍参与缓存键，使主题切换时重建背景填充；卡片高度变化时
/// 背景与虚线矩形必须一起重建。
type CardBaseKey = (u8, bool, bool, u8, bool, i32);

fn card_base_key(card_height: i32) -> CardBaseKey {
    (
        config::opacity(),
        config::fully_transparent(),
        config::transparent_guide(),
        config::transparent_guide_color(),
        config::resolved_dark(),
        card_height,
    )
}

/// 是否使用虚线辅助层：只有指针位于歌词 UI 上、完全透明且辅助开启时才成立。
/// 其余情况使用 `idle`：不透明时两层内容一致，完全透明时 `idle` 恒为全 0。
fn use_guide_layer(guide_hover: bool, key: CardBaseKey) -> bool {
    guide_hover && key.1 && key.2
}

/// 稳态画面的像素级指纹。
///
/// 只在没有 cross-fade / 换行滚动 / 占位呼吸时使用：键相同即可证明下一帧
/// 的像素与当前画布完全一致，可以跳过排版后的绘制、编码与上传。
///
/// 逐字推进时 `partial` 是连续变化的，但真正影响像素的只是当前字符内的
/// 亚像素填充边界（`cut_px` + `fill_cover`）；覆盖度按 1/16 px 量化，
/// 同一子像素内的变化不会触发重绘。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PaintKey {
    base: CardBaseKey,
    guide_hover: bool,
    grip_at_bottom: bool,
    passthrough: bool,
    /// 虚线辅助层是否生效（完全透明 + 辅助开启 + 指针位于卡片上）。
    guide_layer: bool,
    base_color: (u8, u8, u8, u8),
    active_color: (u8, u8, u8, u8),
    font_bits: u32,
    mode: u8,
    style: u8,
    centered_hint: bool,
    active_slot: OsdSlot,
    two_lines: bool,
    lines: [Option<LinePaint>; 2],
    offset_px: i32,
    hint_alpha: u8,
    /// 活跃行墨迹范围（窗口坐标，含字体 ascent / descent）。
    /// 拖动时据此收窄上传条带；不参与绘制，只由已有输入推导得出。
    active_ink: Option<InkRect>,
}

/// 活跃行墨迹在窗口坐标中的包围盒；`right` / `bottom` 为开区间。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct InkRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

impl PaintKey {
    /// 交错双行时活跃槽位所在半区的上传范围（相对 `CARD_Y`）。
    ///
    /// 是否真的可以只传半区由 [`Self::only_active_line_changed`] 判定：
    /// 交错双行里非活跃槽位展示的是下一行，逐字推进时完全静止。
    pub(crate) fn active_half(&self) -> Option<(i32, i32)> {
        if self.mode != 0
            || self.style != config::TWO_LINE_STYLE_ALTERNATE
            || !self.two_lines
            || self.centered_hint
            || self.offset_px != 0
        {
            return None;
        }
        let card_height = self.base.5;
        let half = card_height / 2;
        // 上下半区在行间留白处重叠 4px，字形外扩与投影不会跨区留下旧像素。
        const OVERLAP: i32 = 4;
        match self.active_slot {
            OsdSlot::First => Some((0, (half + OVERLAP).min(card_height))),
            OsdSlot::Second => {
                let top = (half - OVERLAP).max(0);
                Some((top, card_height - top))
            }
        }
    }

    /// 拖动中的上传条带（相对 `CARD_Y` 的 `(top, height)`）。
    ///
    /// 与 [`Self::active_half`] 不同，这里按活跃行的实际墨迹包围盒裁切，
    /// 上下各留 4px 覆盖投影与抗锯齿边缘；任何全局输入变化或滚动换行
    /// 都回退到整卡上传，避免残留旧像素。
    pub(crate) fn drag_upload_band(&self, previous: &Self) -> Option<(i32, i32)> {
        if !self.only_active_line_changed(previous) {
            return None;
        }
        // 占位提示忽略显示模式，按单行墨迹计算。
        if self.centered_hint {
            return self.active_ink_band();
        }
        // 滚动双行：换行块覆盖多行，且既有滚动动画会平移整块，上传整卡。
        if self.mode == 0 && self.style == config::TWO_LINE_STYLE_SCROLL {
            return None;
        }
        // 交错双行：沿用现有半区上传。
        if self.mode == 0 && self.style == config::TWO_LINE_STYLE_ALTERNATE && self.two_lines {
            return self.active_half();
        }
        self.active_ink_band()
    }

    /// 活跃行墨迹条带：上下各留 `DRAG_UPLOAD_PAD`，并裁剪到卡片范围内。
    pub(crate) fn active_ink_band(&self) -> Option<(i32, i32)> {
        let ink = self.active_ink?;
        let card_top = CARD_Y;
        let card_bottom = CARD_Y + self.base.5;
        let top = ink
            .top
            .saturating_sub(DRAG_UPLOAD_PAD)
            .clamp(card_top, card_bottom);
        let bottom = ink
            .bottom
            .saturating_add(DRAG_UPLOAD_PAD)
            .clamp(top, card_bottom);
        Some((top - card_top, bottom - top))
    }

    /// 活跃行的水平上传范围（窗口坐标，`right` 为开区间）。
    pub(crate) fn active_upload_x(&self) -> Option<(i32, i32)> {
        let ink = self.active_ink?;
        (ink.right > ink.left).then_some((ink.left, ink.right))
    }

    /// 与上一帧相比，是否只有活跃行的逐字进度不同。
    ///
    /// 只有这种情况才能只上传活跃半区；任何全局输入（颜色 / 主题 / 字号 /
    /// hover / 穿透 / 非活跃行内容）的变化都必须整卡上传。
    pub(crate) fn only_active_line_changed(&self, previous: &Self) -> bool {
        if self.base != previous.base
            || self.guide_hover != previous.guide_hover
            || self.grip_at_bottom != previous.grip_at_bottom
            || self.passthrough != previous.passthrough
            || self.guide_layer != previous.guide_layer
            || self.base_color != previous.base_color
            || self.active_color != previous.active_color
            || self.font_bits != previous.font_bits
            || self.mode != previous.mode
            || self.style != previous.style
            || self.centered_hint != previous.centered_hint
            || self.active_slot != previous.active_slot
            || self.two_lines != previous.two_lines
            || self.offset_px != previous.offset_px
            || self.hint_alpha != previous.hint_alpha
        {
            return false;
        }
        for (current, previous) in self.lines.iter().zip(previous.lines.iter()) {
            match (current, previous) {
                (None, None) => {}
                (Some(current), Some(previous)) => {
                    // 文本 / 字号 / 字重 / 截断状态必须一致。进度字段（current_len /
                    // cut_px / fill_cover / partial_full）只影响活跃行的分色与字内
                    // 填充；非活跃行当前与待唱同用基础色，进度变化不改变像素。
                    // 因此任意槽位的进度推进都允许只更新活跃行条带。
                    if !current.text.same_content(&previous.text)
                        || current.font_bits != previous.font_bits
                        || current.weight != previous.weight
                        || current.ellipsis != previous.ellipsis
                    {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        true
    }
}

/// 不分配的行文本指纹。
///
/// `content` 覆盖 `current` 与 `pending` 顺序拼接后的完整文本，`len` 保存
/// 完整文本字节数；`split` 额外覆盖两段之间的分界，使同一内容的不同拆分
/// 也得到不同指纹。逐字推进只改变 `current_len` / 进度字段时，文本内容
/// 不变，仍可只更新活跃行。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct TextFingerprint {
    len: usize,
    content: u64,
    split: u64,
}

impl TextFingerprint {
    fn new(current: &str, pending: &str) -> Self {
        const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
        const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
        let mut content = FNV_OFFSET;
        for &byte in current.as_bytes() {
            content = (content ^ u64::from(byte)).wrapping_mul(FNV_PRIME);
        }
        for &byte in pending.as_bytes() {
            content = (content ^ u64::from(byte)).wrapping_mul(FNV_PRIME);
        }
        let mut split = FNV_OFFSET ^ 0x9e37_79b9_7f4a_7c15;
        for &byte in current.as_bytes() {
            split = (split ^ u64::from(byte)).wrapping_mul(FNV_PRIME);
        }
        for &byte in &(current.len() as u64).to_le_bytes() {
            split = (split ^ u64::from(byte)).wrapping_mul(FNV_PRIME);
        }
        for &byte in pending.as_bytes() {
            split = (split ^ u64::from(byte)).wrapping_mul(FNV_PRIME);
        }
        Self {
            len: current.len() + pending.len(),
            content,
            split,
        }
    }

    /// 仅比较完整文本内容（忽略 current/pending 分界）。
    fn same_content(&self, other: &Self) -> bool {
        self.len == other.len && self.content == other.content
    }
}

/// 参与绘制的单行指纹。
#[derive(Clone, Debug, PartialEq, Eq)]
struct LinePaint {
    text: TextFingerprint,
    font_bits: u32,
    weight: u16,
    /// `current` 的字节边界（与绘制使用的分界完全一致）。
    current_len: usize,
    /// 当前字符内已点亮的整数像素宽度（仅作指纹，不参与裁剪）。
    cut_px: i32,
    /// 填充边界的亚像素余量，按 1/16 px 量化。
    fill_cover: u8,
    /// `partial >= 1.0` 时整字按 current 画，阴影层与叠加层的结果不同。
    partial_full: bool,
    ellipsis: bool,
}

pub struct Renderer {
    font_system: FontSystem,
    cache: SwashCache,
    buffer: Buffer,
    width: u16,
    height: u16,
    /// 所有静态层与动态画布共用的目标字节序。
    pixel_order: PixelOrder,
    /// 静态图层预先合成，渲染时只做一次 memcpy。
    base_idle: Vec<u8>,
    /// 虚线辅助层：仅在完全透明 + 辅助开启且指针悬停时按需生成；
    /// 其它场景保持 `None`，避免常驻整窗缓冲。
    base_guide: Option<Vec<u8>>,
    base_key: CardBaseKey,
    /// 复用缓冲：每行 `full_text` 只拼接一次，避免逐帧分配。
    line_text: String,
    /// 字号 → 字体级稳定垂直度量，避免换行时两行同时上下跳。
    metrics_cache: Vec<(u32, (f32, f32, f32))>,
    /// 长行适配缓存：完整行文本 + 字号 + 字重 + 可用宽度 → 缩放 / 截断结果。
    fit_cache: Vec<(FitKey, FittedLine)>,
    /// 绘制布局缓存：逐字推进时整行文本不变，只排版一次。
    layout_cache: Vec<LayoutEntry>,
    /// 布局缓存单调时钟，用于 LRU 驱逐。
    layout_seq: u64,
    /// 复用的整窗画布：每帧只做一次 `copy_from_slice`，不再重新分配。
    canvas: Vec<u8>,
    /// cross-fade 的 `from` 帧缓存：转场期间旧帧通常完全静态，
    /// 键未变化时只渲染一次，之后每帧只复制 / 混合。
    /// 首次缓存 miss 时才按整窗尺寸分配。
    crossfade_from: Vec<u8>,
    /// `crossfade_from` 的像素指纹（含文本、字号、颜色、主题等全部输入）。
    crossfade_from_key: Option<PaintKey>,
    #[cfg(test)]
    crossfade_from_renders: u32,
    /// 字形掩码 → 最终 alpha 的查表缓存；键为 `(alpha_scale, 墨色 alpha)`。
    /// 同一帧内所有字形共用，只有呼吸 / 转场时才需要重建。
    mask_lut: [u8; 256],
    mask_lut_key: (u8, u8),
    /// 穿透模式把手位置：false = 卡片顶部（工具栏在上方），true = 底部。
    grip_at_bottom: bool,
}

/// 布局缓存条目：完整行文本 + 字号 + 字重 → 排版结果。
struct LayoutEntry {
    text: String,
    size_bits: u32,
    weight: u16,
    used: u64,
    layout: Arc<LineLayout>,
}

/// 一次 `full_text` 排版得到的完整布局快照。
///
/// 同一行的宽度、垂直度量、字形位置和绘制都只使用这份快照，
/// 不再分别测量 `current` / `pending`，从而消除逐字切分带来的 1px 抖动。
struct LineLayout {
    width: f32,
    ascent: f32,
    descent: f32,
    line_height: f32,
    glyphs: Vec<GlyphBox>,
}

/// 字形在行内的物理位置与字节范围。
#[derive(Clone, Copy, Debug, PartialEq)]
struct GlyphBox {
    /// 相对行起点的整数像素 x（与绘制使用同一值）。
    x: i32,
    /// 相对基线的整数像素 y。
    y: i32,
    cache_key: CacheKey,
    /// 在 `full_text` 中的 cluster 字节范围。
    start: usize,
    end: usize,
    /// 排版 advance；字符内裁剪只使用这个值。
    advance: f32,
}

/// 一行长文本在给定可用宽度下的适配结果。
#[derive(Clone, Debug, PartialEq)]
struct FittedLine {
    font: f32,
    /// 完整行文本的可见字节边界；等于文本长度表示未截断。
    cut: usize,
    /// 可见文本宽度（不含省略号）。
    visible_width: f32,
    /// 省略号宽度；未截断时为 0。
    ///
    /// 记录它是为了方便测试与调试，`total_width` 已经在构造时计入。
    #[allow(dead_code)]
    ellipsis_width: f32,
    /// 可见文本 + 间距 + 省略号的总宽度。
    total_width: f32,
    ellipsis: bool,
}

/// 适配缓存键：完整行文本 + 基础字号 + 字重 + 可用宽度。
///
/// 刻意不包含 `current` / `pending` / `partial`：同一完整行在逐字推进时
/// 只需测量一次，分段变化不会使缓存失效。
#[derive(Clone, Debug, PartialEq, Eq)]
struct FitKey {
    text: String,
    base_font_bits: u32,
    weight: u16,
    available_width: i32,
}

/// 字体级垂直度量的参考文本：覆盖默认字体栈里的 CJK 与拉丁字形。
/// 同一字号只排版一次，结果与具体歌词内容无关。
const METRICS_REFERENCE: &str = "国Ag";

/// 逐字进度：未截断时保持原值；截断后可见边界取 `cut` 且关闭字内分割。
fn line_progress(line: &super::OsdLine, fit: &FittedLine) -> (usize, f32) {
    if fit.ellipsis {
        (line.current.len().min(fit.cut), 0.0)
    } else {
        (line.current.len(), line.partial)
    }
}

/// 滚动双行换行时额外绘制的滑出旧行。
///
/// `slot < 0` 表示正向换行时向上滑出的旧活跃行；`slot > 0` 表示反向换行时
/// 向下滑出的旧下一行。`alpha` 从 1 平滑降到 0。
pub struct OutgoingLine<'a> {
    pub text: &'a str,
    pub slot: i32,
    /// 旧活跃行用当前字号；旧下一行用副行字号。
    pub font: f32,
    /// true = 旧活跃行，使用活跃歌词颜色；false = 旧下一行，使用歌词底色。
    pub active: bool,
    pub alpha: f32,
}

impl Renderer {
    pub fn new(width: u16, height: u16) -> Self {
        Self::with_pixel_order(width, height, PixelOrder::Rgba)
    }

    /// 按 X11 visual 的目标字节序构造；所有持久画布与静态层都使用同一序。
    pub fn with_pixel_order(width: u16, height: u16, pixel_order: PixelOrder) -> Self {
        let mut font_system = FontSystem::new();
        let mut buffer = Buffer::new(&mut font_system, Metrics::new(FONT_SIZE, LINE_HEIGHT));
        // 歌词行始终单行绘制；超宽部分由卡片裁剪区截断，避免自动换行后与另一槽位重叠。
        buffer.set_wrap(Wrap::None);
        let mut renderer = Self {
            font_system,
            cache: SwashCache::new(),
            buffer,
            width,
            height,
            pixel_order,
            base_idle: Vec::new(),
            base_guide: None,
            base_key: (u8::MAX, false, false, 0, false, 0),
            line_text: String::new(),
            metrics_cache: Vec::new(),
            fit_cache: Vec::new(),
            layout_cache: Vec::new(),
            layout_seq: 0,
            canvas: vec![0; width as usize * height as usize * 4],
            crossfade_from: Vec::new(),
            crossfade_from_key: None,
            #[cfg(test)]
            crossfade_from_renders: 0,
            mask_lut: [0; 256],
            mask_lut_key: (0, 0),
            grip_at_bottom: false,
        };
        renderer.rebuild_bases();
        renderer
    }

    /// 穿透模式把手是否绘制在卡片底部（工具栏切到卡片下方时）。
    pub fn set_grip_at_bottom(&mut self, value: bool) {
        self.grip_at_bottom = value;
    }

    /// 工具栏渲染共用同一套字体数据库。
    pub(crate) fn font_system_mut(&mut self) -> &mut FontSystem {
        &mut self.font_system
    }

    /// 工具栏渲染共用同一套字体数据库与字形缓存。
    pub(crate) fn font_system_and_cache(&mut self) -> (&mut FontSystem, &mut SwashCache) {
        // 工具栏渲染是独立的一帧绘制入口，在此之前检查字形缓存硬上限。
        self.enforce_glyph_cache_limit();
        (&mut self.font_system, &mut self.cache)
    }

    /// 清空 SwashCache 的字形位图与轮廓命令缓存。
    ///
    /// `&mut self` 借用保证不会在正在借用 `SwashCache` 绘制字形的调用栈中途
    /// 执行；重复调用或缓存为空时同样安全。
    pub(crate) fn clear_glyph_cache(&mut self) {
        self.cache.image_cache.clear();
        self.cache.outline_command_cache.clear();
    }

    /// SwashCache 两个 map 当前的条目总数。
    pub(crate) fn glyph_cache_entries(&self) -> usize {
        self.cache.image_cache.len() + self.cache.outline_command_cache.len()
    }

    /// 渲染周期边界的硬容量保护：只有超过上限才整体清空，
    /// 稳态复用不受影响，也不会每帧触发重光栅化。
    fn enforce_glyph_cache_limit(&mut self) {
        if self.glyph_cache_entries() > MAX_SWASH_GLYPH_CACHE_ENTRIES {
            self.clear_glyph_cache();
        }
    }

    /// 当前显示模式下的卡片高度：双行 / 单行固定 140；滚动双行按字号自适应。
    pub fn card_height(&mut self) -> i32 {
        if config::display_mode() == 0 && config::two_line_style() == config::TWO_LINE_STYLE_SCROLL
        {
            let active = self.stable_v_metrics(config::font_size());
            let side = self.stable_v_metrics(scroll_side_font(config::font_size()));
            scroll_card_height(active.2, side.2)
        } else {
            CARD_HEIGHT
        }
    }

    /// 滚动双行相邻槽位的视觉中心距离，供换行动画作为滚动步长。
    pub fn scroll_step(&mut self) -> f32 {
        let active = self.stable_v_metrics(config::font_size());
        let side = self.stable_v_metrics(scroll_side_font(config::font_size()));
        (active.2 + side.2) / 2.0 + SCROLL_LINE_GAP
    }

    fn rebuild_bases(&mut self) {
        let card_height = self.card_height();
        let key = card_base_key(card_height);
        self.base_idle = card_idle_base(self.width, self.height, key, self.pixel_order);
        // 键变化后旧虚线层可能对应不同透明度 / 颜色 / 高度，必须重新生成。
        self.base_guide = None;
        self.base_key = key;
    }

    /// 确保虚线辅助层按当前 `base_key` 生成；调用方保证此时确实使用 guide。
    fn ensure_guide_base(&mut self, key: CardBaseKey) {
        if self.base_guide.is_none() {
            self.base_guide = Some(card_guide_base(
                self.width,
                self.height,
                key,
                self.pixel_order,
            ));
        }
    }

    #[cfg(test)]
    fn ensure_crossfade_from_buffer(&mut self) {
        let size = self.width as usize * self.height as usize * 4;
        if self.crossfade_from.len() != size {
            self.crossfade_from.resize(size, 0);
        }
    }

    pub fn render(&mut self, frame: &super::OsdFrame, guide_hover: bool) -> &[u8] {
        self.render_into_canvas(frame, guide_hover, 0.0, None, 1.0, None)
    }

    /// 只重绘卡片内 `clear_band` 指定的行区间（相对 `CARD_Y` 的
    /// `(top, height)`），条带外保留上一帧像素。
    ///
    /// 只有稳态逐字推进才应使用；占位提示 / 滚动双行 / 换行偏移 / 滑出旧行
    /// 以及无效条带都会自动回退到完整渲染。
    pub fn render_with_partial(
        &mut self,
        frame: &super::OsdFrame,
        guide_hover: bool,
        clear_band: Option<(i32, i32)>,
    ) -> &[u8] {
        self.render_into_canvas(frame, guide_hover, 0.0, None, 1.0, clear_band)
    }

    /// 占位文字带呼吸透明度时的绘制入口。
    pub fn render_hint(
        &mut self,
        frame: &super::OsdFrame,
        guide_hover: bool,
        hint_alpha: f32,
    ) -> &[u8] {
        self.render_into_canvas(frame, guide_hover, 0.0, None, hint_alpha, None)
    }

    /// 滚动双行换行动画：只把绘制整体平移 `offset` 像素，不改裁剪区与输入区。
    pub fn render_with_offset(
        &mut self,
        frame: &super::OsdFrame,
        guide_hover: bool,
        offset: f32,
    ) -> &[u8] {
        self.render_into_canvas(frame, guide_hover, offset, None, 1.0, None)
    }

    /// 滚动双行换行动画 + 正在滑出的旧行。
    pub fn render_with_scroll(
        &mut self,
        frame: &super::OsdFrame,
        guide_hover: bool,
        offset: f32,
        outgoing: Option<OutgoingLine<'_>>,
    ) -> &[u8] {
        self.render_into_canvas(frame, guide_hover, offset, outgoing, 1.0, None)
    }

    /// 卡片条带 cross-fade：以同一画布与卡片底图分别渲染两帧，再在卡片
    /// 条带内按预乘 alpha 逐通道整数混合。`t` 为 0 时条带内等于 `from`，
    /// 为 1 时等于 `to`；条带外始终保留 `to` 的渲染结果。
    ///
    /// `from` 在转场期间是静态的：用 [`PaintKey`] 作为像素指纹缓存，键未变
    /// 时只渲染一次，避免拖动 / 换行瞬间每帧重复绘制整帧旧画面。
    #[allow(clippy::chunks_exact_to_as_chunks)]
    pub fn render_crossfade(
        &mut self,
        from: &super::OsdFrame,
        to: &super::OsdFrame,
        guide_hover: bool,
        t: f32,
        from_card_height: i32,
    ) -> &[u8] {
        let from_key = self.paint_key(from, guide_hover);
        if self.crossfade_from_key.as_ref() != Some(&from_key) {
            let mut pixels = std::mem::take(&mut self.crossfade_from);
            let size = self.width as usize * self.height as usize * 4;
            if pixels.len() != size {
                pixels.resize(size, 0);
            }
            self.render_into(&mut pixels, from, guide_hover, 0.0, None, 1.0, None);
            self.crossfade_from = pixels;
            self.crossfade_from_key = Some(from_key);
            #[cfg(test)]
            {
                self.crossfade_from_renders += 1;
            }
        }
        let mut to_pixels = std::mem::take(&mut self.canvas);
        self.render_into(&mut to_pixels, to, guide_hover, 0.0, None, 1.0, None);
        let t = t.clamp(0.0, 1.0);
        let w_to = (t * 256.0).round() as u32;
        let w_from = 256 - w_to;
        let card_height = self.card_height();
        let top = CARD_Y.clamp(0, self.height as i32) as usize;
        let bottom = CARD_Y
            .saturating_add(card_height.max(from_card_height))
            .clamp(0, self.height as i32) as usize;
        let row_bytes = self.width as usize * 4;
        for row in top..bottom {
            let start = row * row_bytes;
            let end = start + row_bytes;
            for (dst, src) in to_pixels[start..end]
                .chunks_exact_mut(4)
                .zip(self.crossfade_from[start..end].chunks_exact(4))
            {
                for channel in 0..4 {
                    dst[channel] =
                        ((dst[channel] as u32 * w_to + src[channel] as u32 * w_from + 128) >> 8)
                            as u8;
                }
            }
        }
        self.canvas = to_pixels;
        &self.canvas
    }

    /// 测试专用：`from` 帧实际渲染次数（缓存命中时不增加）。
    #[cfg(test)]
    fn crossfade_from_renders(&self) -> u32 {
        self.crossfade_from_renders
    }

    /// 稳态画面指纹：覆盖所有会影响像素的输入。
    ///
    /// 调用方只在没有 cross-fade / 换行滚动 / 占位呼吸时使用；键相同表示
    /// 下一帧与当前画布逐像素一致。
    pub(crate) fn paint_key(&mut self, frame: &super::OsdFrame, guide_hover: bool) -> PaintKey {
        let card_height = self.card_height();
        let font = config::font_size();
        let mode = config::display_mode();
        let style = config::two_line_style();
        let available = line_available_width(self.width, font);
        let mut lines = [None, None];
        let mut two_lines = false;

        if frame.centered_hint {
            lines[0] = self.line_paint_key(frame.active_line(), font, Weight::NORMAL, None);
        } else if mode == 0 && style == config::TWO_LINE_STYLE_SCROLL {
            if let Some(view) = frame.scroll_two_line.as_ref() {
                lines[0] = self.line_paint_key(&view.active, font, Weight::SEMIBOLD, None);
                lines[1] = view.next.as_deref().map(|text| {
                    let side = scroll_side_font(font);
                    LinePaint {
                        text: TextFingerprint::new(text, ""),
                        font_bits: side.to_bits(),
                        weight: Weight::NORMAL.0,
                        current_len: text.len(),
                        cut_px: 0,
                        fill_cover: 0,
                        partial_full: false,
                        ellipsis: false,
                    }
                });
            }
        } else if mode == 1 {
            lines[0] =
                self.line_paint_key(frame.active_line(), font, Weight::NORMAL, Some(available));
        } else {
            two_lines = frame.second.is_some();
            lines[0] = self.line_paint_key(&frame.first, font, Weight::NORMAL, Some(available));
            if let Some(second) = frame.second.as_ref() {
                lines[1] = self.line_paint_key(second, font, Weight::NORMAL, Some(available));
            }
        }

        PaintKey {
            base: card_base_key(card_height),
            guide_hover,
            grip_at_bottom: self.grip_at_bottom,
            passthrough: config::passthrough(),
            guide_layer: use_guide_layer(guide_hover, card_base_key(card_height)),
            base_color: config::base_color(),
            active_color: config::active_color(),
            font_bits: font.to_bits(),
            mode,
            style,
            centered_hint: frame.centered_hint,
            active_slot: frame.active_slot,
            two_lines,
            lines,
            offset_px: 0,
            hint_alpha: 0xFF,
            active_ink: self.active_ink_bounds(frame, card_height, font, mode, style),
        }
    }

    /// 活跃行的墨迹垂直范围（窗口坐标）：用于拖动时的窄条带上限。
    ///
    /// 与 `render_into` 使用同一套字号适配、基线与垂直度量，确保条带
    /// 覆盖字形本体、省略号以及上下伸部分。
    fn active_ink_bounds(
        &mut self,
        frame: &super::OsdFrame,
        card_height: i32,
        font: f32,
        mode: u8,
        style: u8,
    ) -> Option<InkRect> {
        if frame.centered_hint {
            let layout = self.layout_line(frame.active_line(), font)?;
            let (origin_x, baseline) = single_line_origin(
                self.width,
                font,
                layout.width,
                layout.ascent,
                layout.descent,
                card_height,
            );
            return self.active_ink_rect(
                origin_x,
                layout.width,
                baseline,
                layout.ascent,
                layout.descent,
                font,
                card_height,
            );
        }
        // 滚动双行会整体平移多个行槽，无法用单条墨迹带安全覆盖。
        if mode == 0 && style == config::TWO_LINE_STYLE_SCROLL {
            return None;
        }
        if mode == 1 {
            let line = frame.active_line();
            let available = line_available_width(self.width, font);
            let (fit, layout) = self.fit_line_layout(line, font, Weight::NORMAL, available);
            let metrics = self.fit_v_metrics(&fit, layout.as_ref());
            let (ascent, descent, baseline) = match metrics {
                Some((ascent, descent, _)) => (
                    ascent,
                    descent,
                    centered_baseline(ascent, descent, card_height),
                ),
                None => {
                    let (ascent, descent, _) = self.stable_v_metrics(fit.font);
                    (
                        ascent,
                        descent,
                        CARD_Y + (card_height - fit.font.round() as i32).max(0) / 2,
                    )
                }
            };
            let origin_x = single_line_x(self.width, fit.font, fit.total_width);
            return self.active_ink_rect(
                origin_x,
                fit.total_width,
                baseline,
                ascent,
                descent,
                font,
                card_height,
            );
        }

        // 交错双行：按与绘制相同的方式推导两行基线，再取活跃槽位。
        let first_active = frame.active_slot == OsdSlot::First || frame.second.is_none();
        let available = line_available_width(self.width, font);
        let (first_fit, first_layout) =
            self.fit_line_layout(&frame.first, font, Weight::NORMAL, available);
        let (second_fit, second_layout) = match frame.second.as_ref() {
            Some(line) => {
                let (fit, layout) = self.fit_line_layout(line, font, Weight::NORMAL, available);
                (Some(fit), layout)
            }
            None => (None, None),
        };
        let first_metrics = self.fit_v_metrics(&first_fit, first_layout.as_ref());
        let second_metrics = match second_fit.as_ref() {
            Some(fit) => self.fit_v_metrics(fit, second_layout.as_ref()),
            None => None,
        };
        let metrics = merge_v_metrics(first_metrics, second_metrics);
        let baseline = if frame.second.is_none() {
            match metrics {
                Some((ascent, descent, _)) => centered_baseline(ascent, descent, card_height),
                None => slot_top_y(),
            }
        } else {
            let (first_y, second_y) = match metrics {
                Some((ascent, descent, _)) => two_line_baselines(ascent, descent),
                None => (slot_top_y(), slot_bottom_y(font)),
            };
            if first_active {
                first_y
            } else {
                second_y
            }
        };
        let (ascent, descent) = match metrics {
            Some((ascent, descent, _)) => (ascent, descent),
            None => {
                let (ascent, descent, _) = self.stable_v_metrics(font);
                (ascent, descent)
            }
        };
        let (active_fit, origin_x) = if first_active {
            (&first_fit, slot_first_x(first_fit.font))
        } else {
            let fit = second_fit.as_ref()?;
            (fit, slot_second_x(self.width, fit.total_width, fit.font))
        };
        self.active_ink_rect(
            origin_x,
            active_fit.total_width,
            baseline,
            ascent,
            descent,
            font,
            card_height,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn active_ink_rect(
        &self,
        origin_x: i32,
        width: f32,
        baseline: i32,
        ascent: f32,
        descent: f32,
        font: f32,
        card_height: i32,
    ) -> Option<InkRect> {
        if !width.is_finite() || width <= 0.0 {
            return None;
        }
        let margin = ((font * UPLOAD_X_PAD_RATIO).round() as i32).max(UPLOAD_X_PAD_MIN);
        let clip = card_clip(self.width, card_height);
        let left = origin_x.saturating_sub(margin).clamp(clip.left, clip.right);
        let right = origin_x
            .saturating_add(width.round() as i32)
            .saturating_add(margin)
            .clamp(left, clip.right);
        if right <= left {
            return None;
        }
        let (top, bottom) = ink_bounds(baseline, ascent, descent);
        Some(InkRect {
            left,
            top,
            right,
            bottom,
        })
    }

    /// 单行指纹：文本、最终字号、字重、分界字节与亚像素填充边界。
    ///
    /// `available_width` 为 `None` 表示不参与长行适配（占位提示 / 滚动模式），
    /// 与 `render_into` 的对应分支保持一致。
    fn line_paint_key(
        &mut self,
        line: &super::OsdLine,
        font: f32,
        weight: Weight,
        available_width: Option<f32>,
    ) -> Option<LinePaint> {
        if line.current.is_empty() && line.pending.is_empty() {
            return None;
        }
        let fingerprint = TextFingerprint::new(&line.current, &line.pending);

        let (font_bits, ellipsis, current_len, partial, layout) = match available_width {
            Some(available) => {
                let (fit, layout) = self.fit_line_layout(line, font, weight, available);
                let (current_len, partial) = line_progress(line, &fit);
                (
                    fit.font.to_bits(),
                    fit.ellipsis,
                    current_len,
                    partial,
                    layout,
                )
            }
            None => {
                // 复用 `line_text` 缓冲拼接完整行，避免每帧临时 String。
                let layout = self.layout_line_weighted(line, font, weight);
                (
                    font.to_bits(),
                    false,
                    line.current.len(),
                    line.partial,
                    layout,
                )
            }
        };
        let partial = if partial.is_finite() {
            partial.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let partial_full = partial >= 1.0;
        // 与 `draw_layout_alpha` 使用完全相同的亚像素填充边界：整数部分
        // 作为 `cut_px`，余数按 1/16 px 量化进 `fill_cover`。任一变化都
        // 会改变分界列覆盖率，必须触发重绘。
        let (cut_px, fill_cover) = if partial > 0.0 && !partial_full {
            layout
                .as_ref()
                .and_then(|layout| {
                    layout
                        .glyphs
                        .iter()
                        .find(|glyph| glyph.start == current_len && glyph.end > current_len)
                })
                .map(|glyph| {
                    let fill = glyph.advance * partial;
                    let whole = fill.floor();
                    let cover = ((fill - whole) * FILL_COVER_STEPS)
                        .round()
                        .clamp(0.0, FILL_COVER_STEPS);
                    (whole as i32, cover as u8)
                })
                .unwrap_or((0, 0))
        } else {
            (0, 0)
        };

        Some(LinePaint {
            text: fingerprint,
            font_bits,
            weight: weight.0,
            current_len,
            cut_px,
            fill_cover,
            partial_full,
            ellipsis,
        })
    }

    /// 渲染到复用的整窗画布，返回借用视图；调用方在同一时刻只能持有一份。
    fn render_into_canvas(
        &mut self,
        frame: &super::OsdFrame,
        guide_hover: bool,
        offset: f32,
        outgoing: Option<OutgoingLine<'_>>,
        hint_alpha: f32,
        partial: Option<(i32, i32)>,
    ) -> &[u8] {
        let mut canvas = std::mem::take(&mut self.canvas);
        self.render_into(
            &mut canvas,
            frame,
            guide_hover,
            offset,
            outgoing,
            hint_alpha,
            partial,
        );
        self.canvas = canvas;
        &self.canvas
    }

    #[allow(clippy::too_many_arguments)]
    fn render_into(
        &mut self,
        pixels: &mut [u8],
        frame: &super::OsdFrame,
        guide_hover: bool,
        offset: f32,
        outgoing: Option<OutgoingLine<'_>>,
        hint_alpha: f32,
        partial: Option<(i32, i32)>,
    ) {
        // 每次渲染周期开始前检查 SwashCache 硬上限；超过时才整体清空，
        // 正常情况下保持稳态复用。
        self.enforce_glyph_cache_limit();
        let card_height = self.card_height();
        let key = card_base_key(card_height);
        if self.base_key != key {
            self.rebuild_bases();
        }
        // 条带只适用于稳态普通歌词；其余动画 / 占位 / 滚动场景一律完整渲染。
        let mut partial = partial;
        if frame.centered_hint
            || (config::display_mode() == 0
                && config::two_line_style() == config::TWO_LINE_STYLE_SCROLL)
            || offset.abs() > f32::EPSILON
            || outgoing.is_some()
        {
            partial = None;
        }
        let mut partial =
            partial.and_then(|(top, height)| normalize_clear_band(top, height, card_height));
        // 穿透把手不在条带内绘制：若条带覆盖把手，跳过绘制会擦掉上一帧的
        // 把手像素，与完整渲染不一致，因此回退到完整渲染。
        if partial.is_some() && config::passthrough() {
            let grip = grip_rect(self.width, card_height, self.grip_at_bottom);
            if let Some((top, height)) = partial {
                let band_top = CARD_Y + top;
                let band_bottom = band_top + height;
                let grip_top = grip.y as i32;
                let grip_bottom = grip_top + grip.height as i32;
                if grip_top < band_bottom && grip_bottom > band_top {
                    partial = None;
                }
            }
        }
        // 背景永远使用静态 idle 层；只有完全透明 + 辅助开启 + 指针位于
        // 歌词 UI 上时才按需生成 / 使用虚线层。hover 本身不再改变底色或描边。
        let base = if use_guide_layer(guide_hover, key) {
            self.ensure_guide_base(key);
            self.base_guide
                .as_ref()
                .expect("guide base was just ensured")
        } else {
            // 非辅助场景不保留 guide 缓冲，避免常驻整窗内存。
            self.base_guide = None;
            &self.base_idle
        };
        debug_assert_eq!(pixels.len(), base.len());
        match partial {
            Some((top, height)) => {
                let row_bytes = self.width as usize * 4;
                let start = (CARD_Y as usize + top as usize) * row_bytes;
                let end = start + height as usize * row_bytes;
                debug_assert!(end <= base.len());
                pixels[start..end].copy_from_slice(&base[start..end]);
            }
            None => pixels.copy_from_slice(base),
        }
        let pixel_order = self.pixel_order;

        // 穿透模式：卡片面向工具栏的一侧画一个细微把手，作为「悬停唤出工具栏」
        // 的可视提示。悬停歌词 UI 时略微加亮，提供类似按钮的触觉反馈。
        if config::passthrough() && partial.is_none() {
            let grip = grip_rect(self.width, card_height, self.grip_at_bottom);
            let alpha = if guide_hover { 0x73 } else { 0x38 };
            fill_rounded_rect_aa(
                pixels,
                self.width,
                self.height,
                grip.x as i32,
                grip.y as i32,
                grip.width as i32,
                grip.height as i32,
                grip.height as i32 / 2,
                grip_color(alpha),
                pixel_order,
            );
        }

        let (ar, ag, ab, aa) = config::active_color();
        let active = Color::rgba(ar, ag, ab, aa);
        let (br, bg, bb, ba) = config::base_color();
        let base = Color::rgba(br, bg, bb, ba);
        let font = config::font_size();
        let mut clip = card_clip(self.width, card_height);
        if let Some((top, height)) = partial {
            clip.top = clip.top.max(CARD_Y + top);
            clip.bottom = clip.bottom.min(CARD_Y + top + height);
        }
        // 完全透明模式才自绘投影；阴影开关显式传给每一行，
        // 字符内叠加层可以单独关闭，避免重复叠加。
        let shadow = config::fully_transparent();

        if frame.centered_hint {
            // 占位提示：忽略显示模式、第二槽位与活跃槽位双行布局，
            // 只取活跃行，按单行规则在**当前卡片高度**内水平、垂直居中。
            let line = frame.active_line();
            let layout = self.layout_line(line, font);
            let (x, y) = match layout.as_ref() {
                Some(layout) => single_line_origin(
                    self.width,
                    font,
                    layout.width,
                    layout.ascent,
                    layout.descent,
                    card_height,
                ),
                // 空提示不绘制；仅为占位布局计算位置。
                None => (
                    single_line_x(self.width, font, 0.0),
                    CARD_Y + (card_height - font.round() as i32).max(0) / 2,
                ),
            };
            if let Some(layout) = layout.as_ref() {
                // 加载呼吸：占位文字的墨色 alpha 乘以动画系数。
                let alpha_scale = (hint_alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
                self.draw_layout_alpha(
                    pixels,
                    layout,
                    line.current.len(),
                    line.partial,
                    x,
                    y,
                    active,
                    base,
                    clip,
                    shadow,
                    alpha_scale,
                    pixel_order,
                );
            }
        } else if config::display_mode() == 0
            && config::two_line_style() == config::TWO_LINE_STYLE_SCROLL
        {
            if let Some(view) = frame.scroll_two_line.as_ref() {
                self.draw_scroll_two_line(
                    pixels,
                    view,
                    offset,
                    outgoing.as_ref(),
                    active,
                    base,
                    clip,
                    shadow,
                    pixel_order,
                );
            }
        } else if config::display_mode() == 1 {
            // 单行：只显示活跃行。超宽时先缩小字号，缩到下限仍放不下再截断并加省略号。
            let line = frame.active_line();
            let available = line_available_width(self.width, font);
            let (fit, layout) = self.fit_line_layout(line, font, Weight::NORMAL, available);
            let x = single_line_x(self.width, fit.font, fit.total_width);
            let y = match layout.as_ref() {
                Some(layout) => centered_baseline(layout.ascent, layout.descent, card_height),
                // 仅剩省略号时用字号级度量垂直居中。
                None if fit.ellipsis => {
                    let (ascent, descent, _) = self.stable_v_metrics(fit.font);
                    centered_baseline(ascent, descent, card_height)
                }
                // 空行不会绘制；仅为占位布局计算位置。
                None => CARD_Y + (card_height - fit.font.round() as i32).max(0) / 2,
            };
            if let Some(layout) = layout.as_ref() {
                let (current_len, partial) = line_progress(line, &fit);
                self.draw_layout(
                    pixels,
                    layout,
                    current_len,
                    partial,
                    x,
                    y,
                    active,
                    base,
                    clip,
                    shadow,
                    pixel_order,
                );
            }
            if fit.ellipsis {
                self.draw_ellipsis(pixels, &fit, x, y, active, clip, shadow, pixel_order);
            }
        } else {
            // 双行交错：活跃行在左上/右下之间切换，另一槽展示下一行。
            // 两行各自独立适配：只有超宽的那一行才缩小 / 截断，互不影响。
            let first_active = frame.active_slot == OsdSlot::First || frame.second.is_none();
            let first_current = if first_active { active } else { base };
            let available = line_available_width(self.width, font);
            let (first_fit, first_layout) =
                self.fit_line_layout(&frame.first, font, Weight::NORMAL, available);
            let (second_fit, second_layout) = match frame.second.as_ref() {
                Some(line) => {
                    let (fit, layout) = self.fit_line_layout(line, font, Weight::NORMAL, available);
                    (Some(fit), layout)
                }
                None => (None, None),
            };
            let first_metrics = self.fit_v_metrics(&first_fit, first_layout.as_ref());
            let second_metrics = match second_fit.as_ref() {
                Some(fit) => self.fit_v_metrics(fit, second_layout.as_ref()),
                None => None,
            };
            let metrics = merge_v_metrics(first_metrics, second_metrics);
            let first_x = slot_first_x(first_fit.font);
            // 部分重绘只画活跃槽位；非活跃槽位的像素沿用上一帧，
            // 但布局与垂直度量仍按完整渲染计算，保证活跃行位置一致。
            let draw_first = partial.is_none() || first_active;
            let draw_second = partial.is_none() || !first_active;

            if frame.second.is_none() {
                // 只剩一行：不再贴顶，按单行规则垂直居中，水平保持左上对齐。
                let y = match metrics {
                    Some((ascent, descent, _)) => centered_baseline(ascent, descent, card_height),
                    None => slot_top_y(),
                };
                if draw_first {
                    if let Some(layout) = first_layout.as_ref() {
                        let (current_len, partial) = line_progress(&frame.first, &first_fit);
                        self.draw_layout(
                            pixels,
                            layout,
                            current_len,
                            partial,
                            first_x,
                            y,
                            first_current,
                            base,
                            clip,
                            shadow,
                            pixel_order,
                        );
                    }
                    if first_fit.ellipsis {
                        self.draw_ellipsis(
                            pixels,
                            &first_fit,
                            first_x,
                            y,
                            first_current,
                            clip,
                            shadow,
                            pixel_order,
                        );
                    }
                }
            } else {
                let (first_y, second_y) = match metrics {
                    Some((ascent, descent, _)) => two_line_baselines(ascent, descent),
                    // 两行都没有可测量文本时不会绘制；沿用旧位置。
                    None => (slot_top_y(), slot_bottom_y(font)),
                };
                if draw_first {
                    if let Some(layout) = first_layout.as_ref() {
                        let (current_len, partial) = line_progress(&frame.first, &first_fit);
                        self.draw_layout(
                            pixels,
                            layout,
                            current_len,
                            partial,
                            first_x,
                            first_y,
                            first_current,
                            base,
                            clip,
                            shadow,
                            pixel_order,
                        );
                    }
                    if first_fit.ellipsis {
                        self.draw_ellipsis(
                            pixels,
                            &first_fit,
                            first_x,
                            first_y,
                            first_current,
                            clip,
                            shadow,
                            pixel_order,
                        );
                    }
                }

                if draw_second {
                    if let (Some(second), Some(layout), Some(fit)) = (
                        frame.second.as_ref(),
                        second_layout.as_ref(),
                        second_fit.as_ref(),
                    ) {
                        let x = slot_second_x(self.width, fit.total_width, fit.font);
                        let second_current = if first_active { base } else { active };
                        let (current_len, partial) = line_progress(second, fit);
                        self.draw_layout(
                            pixels,
                            layout,
                            current_len,
                            partial,
                            x,
                            second_y,
                            second_current,
                            base,
                            clip,
                            shadow,
                            pixel_order,
                        );
                        if fit.ellipsis {
                            self.draw_ellipsis(
                                pixels,
                                fit,
                                x,
                                second_y,
                                second_current,
                                clip,
                                shadow,
                                pixel_order,
                            );
                        }
                    }
                }
            }
        }
    }

    /// 滚动双行：当前行居中，下一行在下方（副行字号）；不绘制上一行。
    /// `offset` 只平移双行块，不改变裁剪区；`outgoing` 是滑出的旧行。
    #[allow(clippy::too_many_arguments)]
    fn draw_scroll_two_line(
        &mut self,
        pixels: &mut [u8],
        view: &super::ScrollTwoLineView,
        offset: f32,
        outgoing: Option<&OutgoingLine<'_>>,
        active: Color,
        base: Color,
        clip: ClipRect,
        shadow: bool,
        pixel_order: PixelOrder,
    ) {
        let active_font = config::font_size();
        let side_font = scroll_side_font(active_font);
        let (a_ascent, a_descent, a_height) = self.stable_v_metrics(active_font);
        let (s_ascent, s_descent, s_height) = self.stable_v_metrics(side_font);
        let card_height = self.card_height();
        let (active_top, next_top) = scroll_tops(card_height, a_height, s_height);
        let step = (a_height + s_height) / 2.0 + SCROLL_LINE_GAP;
        let offset_px = offset.round() as i32;
        let next_color = base;

        if let Some(text) = view.next.as_deref() {
            if let Some(layout) = self.layout_str(text, side_font) {
                let x = single_line_x(self.width, side_font, layout.width);
                let y = slot_baseline(next_top, s_height, s_ascent, s_descent, offset_px);
                self.draw_layout_alpha(
                    pixels,
                    &layout,
                    text.len(),
                    0.0,
                    x,
                    y,
                    next_color,
                    next_color,
                    clip,
                    shadow,
                    0xFF,
                    pixel_order,
                );
            }
        }

        if let Some(layout) = self.layout_line_weighted(&view.active, active_font, Weight::SEMIBOLD)
        {
            let x = single_line_x(self.width, active_font, layout.width);
            let y = slot_baseline(active_top, a_height, a_ascent, a_descent, offset_px);
            self.draw_layout(
                pixels,
                &layout,
                view.active.current.len(),
                view.active.partial,
                x,
                y,
                active,
                base,
                clip,
                shadow,
                pixel_order,
            );
        }

        if let Some(out) = outgoing {
            let alpha = out.alpha.clamp(0.0, 1.0);
            if alpha > 0.0 {
                let top = if out.slot < 0 {
                    active_top - step
                } else {
                    next_top + step
                };
                let (o_ascent, o_descent, o_height) = self.stable_v_metrics(out.font);
                if let Some(layout) = self.layout_str(out.text, out.font) {
                    let x = single_line_x(self.width, out.font, layout.width);
                    let y = slot_baseline(top, o_height, o_ascent, o_descent, offset_px);
                    let color = if out.active { active } else { base };
                    let faded_alpha = (255.0 * alpha).round() as u8;
                    self.draw_layout_alpha(
                        pixels,
                        &layout,
                        out.text.len(),
                        0.0,
                        x,
                        y,
                        color,
                        color,
                        clip,
                        false,
                        faded_alpha,
                        pixel_order,
                    );
                }
            }
        }
    }

    /// 对整行 `current + pending` 只排版一次，返回宽度、垂直度量与全部字形。
    ///
    /// 这是本行唯一的布局来源：`render` 中的定位、测量与绘制都使用这份快照。
    /// 空行（两段都为空）返回 `None`，由调用方回退到旧位置。
    fn layout_line(&mut self, line: &super::OsdLine, size: f32) -> Option<Arc<LineLayout>> {
        self.layout_line_weighted(line, size, Weight::NORMAL)
    }

    /// 带字重的整行排版：滚动双行用粗体强化当前行。
    fn layout_line_weighted(
        &mut self,
        line: &super::OsdLine,
        size: f32,
        weight: Weight,
    ) -> Option<Arc<LineLayout>> {
        if line.current.is_empty() && line.pending.is_empty() {
            return None;
        }
        // 复用缓冲：full_text 每帧只拼接一次，不重新分配。
        let mut text = std::mem::take(&mut self.line_text);
        text.clear();
        text.push_str(&line.current);
        text.push_str(&line.pending);
        let layout = self.layout_str_weighted(&text, size, weight);
        self.line_text = text;
        layout
    }

    /// 对一段现成文本排版；相邻行（上一行 / 下一行）直接复用这段文本，
    /// 无需再拼接到 `line_text` 缓冲。
    fn layout_str(&mut self, text: &str, size: f32) -> Option<Arc<LineLayout>> {
        self.layout_str_weighted(text, size, Weight::NORMAL)
    }

    /// 缓存化的排版入口。
    ///
    /// 逐字推进时 `current + pending` 整行文本不变，命中的布局直接复用，
    /// 不再每帧重新 shaping（这是 OSD 线程最主要的 CPU 开销）。
    fn layout_str_weighted(
        &mut self,
        text: &str,
        size: f32,
        weight: Weight,
    ) -> Option<Arc<LineLayout>> {
        if text.is_empty() {
            return None;
        }
        let size_bits = size.to_bits();
        let weight_bits = weight.0;
        self.layout_seq += 1;
        let used = self.layout_seq;
        if let Some(entry) = self.layout_cache.iter_mut().find(|entry| {
            entry.size_bits == size_bits && entry.weight == weight_bits && entry.text == text
        }) {
            entry.used = used;
            return Some(entry.layout.clone());
        }

        let layout = Arc::new(self.shape_layout(text, size, weight));
        if self.layout_cache.len() >= LAYOUT_CACHE_CAP {
            // 驱逐最久未用条目；测量中间字号不会挤掉正在绘制的行。
            if let Some(index) = self
                .layout_cache
                .iter()
                .enumerate()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(index, _)| index)
            {
                self.layout_cache.swap_remove(index);
            }
        }
        self.layout_cache.push(LayoutEntry {
            text: text.to_owned(),
            size_bits,
            weight: weight_bits,
            used,
            layout: layout.clone(),
        });
        Some(layout)
    }

    /// 实际执行 shaping；只有缓存 miss 时调用。
    fn shape_layout(&mut self, text: &str, size: f32, weight: Weight) -> LineLayout {
        // 字体级稳定度量：同一字号与行内容无关，换行时两行不会同时上下跳。
        let (ascent, descent, line_height) = self.stable_v_metrics(size);
        self.prepare_weighted(text, size, weight);

        let mut width = 0.0f32;
        let mut glyphs = Vec::new();
        for run in self.buffer.layout_runs() {
            for glyph in run.glyphs {
                let physical = glyph.physical((0.0, 0.0), 1.0);
                width += glyph.w;
                glyphs.push(GlyphBox {
                    x: physical.x,
                    y: physical.y,
                    cache_key: physical.cache_key,
                    start: glyph.start,
                    end: glyph.end,
                    advance: glyph.w,
                });
            }
        }

        LineLayout {
            width,
            ascent,
            descent,
            line_height,
            glyphs,
        }
    }

    /// 只测量宽度，不保留字形：适配与二分截断使用。
    ///
    /// 刻意不走布局缓存：适配会尝试多个中间字号，写入缓存只会挤掉
    /// 真正用于绘制的条目；而 `fit_line` 自身已对完整行缓存结果。
    fn measure_str_width(&mut self, text: &str, size: f32, weight: Weight) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        self.shape_layout(text, size, weight).width
    }

    /// 计算一行文本在可用宽度下的适配结果：先按比例缩小字号，缩到下限仍放不下
    /// 则按字符边界截断并在右侧追加省略号。
    ///
    /// 结果按「完整行文本 + 基础字号 + 字重 + 可用宽度」缓存，逐字推进时命中。
    fn fit_line(
        &mut self,
        text: &str,
        base_font: f32,
        weight: Weight,
        available_width: f32,
    ) -> FittedLine {
        if text.is_empty() {
            return FittedLine {
                font: base_font,
                cut: 0,
                visible_width: 0.0,
                ellipsis_width: 0.0,
                total_width: 0.0,
                ellipsis: false,
            };
        }
        let available = available_width.max(0.0);
        let base_font_bits = base_font.to_bits();
        let weight_key = weight.0;
        let available_key = available.round() as i32;
        // 命中时不分配：直接逐字段比较完整行文本。
        if let Some((_, fitted)) = self.fit_cache.iter().find(|(key, _)| {
            key.base_font_bits == base_font_bits
                && key.weight == weight_key
                && key.available_width == available_key
                && key.text == text
        }) {
            return fitted.clone();
        }
        let fitted = self.compute_fit(text, base_font, weight, available);
        if self.fit_cache.len() >= FIT_CACHE_CAP {
            self.fit_cache.remove(0);
        }
        self.fit_cache.push((
            FitKey {
                text: text.to_owned(),
                base_font_bits,
                weight: weight_key,
                available_width: available_key,
            },
            fitted.clone(),
        ));
        fitted
    }

    fn compute_fit(
        &mut self,
        text: &str,
        base_font: f32,
        weight: Weight,
        available: f32,
    ) -> FittedLine {
        let base_width = self.measure_str_width(text, base_font, weight);
        if base_width <= available {
            return FittedLine {
                font: base_font,
                cut: text.len(),
                visible_width: base_width,
                ellipsis_width: 0.0,
                total_width: base_width,
                ellipsis: false,
            };
        }

        // 缩放下限：不低于用户字号的 70%，且不低于 16px，上限为用户字号。
        let min_font = (base_font * FIT_MIN_RATIO).max(FIT_MIN_FONT).min(base_font);
        let scale = (available / base_width).clamp(min_font / base_font, 1.0);
        let mut font = (base_font * scale).clamp(min_font, base_font);
        let mut measured = self.measure_str_width(text, font, weight);
        // 二次测量通常已收敛；仍超宽时最多再迭代 3 次。
        let mut iterations = 0;
        while measured > available && font > min_font && iterations < 3 {
            font = (font * available / measured).clamp(min_font, font);
            measured = self.measure_str_width(text, font, weight);
            iterations += 1;
        }
        // 未收敛时直接压到下限，再判定是否需要截断。
        if measured > available && font > min_font {
            font = min_font;
            measured = self.measure_str_width(text, font, weight);
        }
        if measured <= available {
            return FittedLine {
                font,
                cut: text.len(),
                visible_width: measured,
                ellipsis_width: 0.0,
                total_width: measured,
                ellipsis: false,
            };
        }

        // 缩到下限仍放不下：按字符边界截断，并为 `…` 预留宽度与间距。
        let ellipsis_width = self.measure_str_width(ELLIPSIS, font, weight);
        let budget = (available - ellipsis_width - ELLIPSIS_GAP).max(0.0);
        let (cut, visible_width) = self.largest_fitting_prefix(text, font, weight, budget);
        FittedLine {
            font,
            cut,
            visible_width,
            ellipsis_width,
            total_width: visible_width + ELLIPSIS_GAP + ellipsis_width,
            ellipsis: true,
        }
    }

    /// 在 `font` 下找到最大的字符边界前缀，使其排版宽度不超过 `budget`。
    ///
    /// 只在 `char` 边界上取值，绝不从中间切开一个多字节字符。
    fn largest_fitting_prefix(
        &mut self,
        text: &str,
        font: f32,
        weight: Weight,
        budget: f32,
    ) -> (usize, f32) {
        let mut boundaries: Vec<usize> = text.char_indices().map(|(index, _)| index).collect();
        boundaries.push(text.len());
        let mut best = (0usize, 0.0f32);
        let mut lo = 0usize;
        let mut hi = boundaries.len();
        while lo < hi {
            let mid = (lo + hi) / 2;
            let width = self.measure_str_width(&text[..boundaries[mid]], font, weight);
            if width <= budget {
                best = (boundaries[mid], width);
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        best
    }

    /// 适配一行并排版其可见部分：返回适配结果与可见文本布局（空可见文本为 `None`）。
    fn fit_line_layout(
        &mut self,
        line: &super::OsdLine,
        base_font: f32,
        weight: Weight,
        available: f32,
    ) -> (FittedLine, Option<Arc<LineLayout>>) {
        // 复用缓冲：完整行文本每帧只拼接一次。
        let mut text = std::mem::take(&mut self.line_text);
        text.clear();
        text.push_str(&line.current);
        text.push_str(&line.pending);
        let fit = self.fit_line(&text, base_font, weight, available);
        let layout = self.layout_str_weighted(&text[..fit.cut], fit.font, weight);
        self.line_text = text;
        (fit, layout)
    }

    /// 行适配后的垂直度量：优先使用可见布局；仅剩省略号时回退到字号级度量。
    fn fit_v_metrics(
        &mut self,
        fit: &FittedLine,
        layout: Option<&Arc<LineLayout>>,
    ) -> Option<(f32, f32, f32)> {
        match layout {
            Some(layout) => Some((layout.ascent, layout.descent, layout.line_height)),
            None if fit.ellipsis => Some(self.stable_v_metrics(fit.font)),
            None => None,
        }
    }

    /// 在可见文本右侧绘制省略号；省略号使用该行主色，不参与逐字填充。
    #[allow(clippy::too_many_arguments)]
    fn draw_ellipsis(
        &mut self,
        pixels: &mut [u8],
        fit: &FittedLine,
        origin_x: i32,
        origin_y: i32,
        color: Color,
        clip: ClipRect,
        shadow: bool,
        pixel_order: PixelOrder,
    ) {
        if let Some(layout) = self.layout_str_weighted(ELLIPSIS, fit.font, Weight::NORMAL) {
            let x = origin_x + fit.visible_width.round() as i32 + ELLIPSIS_GAP as i32;
            self.draw_layout(
                pixels,
                &layout,
                ELLIPSIS.len(),
                0.0,
                x,
                origin_y,
                color,
                color,
                clip,
                shadow,
                pixel_order,
            );
        }
    }

    /// 字体级稳定垂直度量：`(ascent, descent, line_height)`。
    ///
    /// 内容相关的 ascent/descent 会因字体回退在行间变化，若两行取 max，
    /// 换行时两行会同时上下跳。这里对固定参考文本按字号缓存一次，
    /// 保证同一字号下所有行使用同一组垂直度量。
    fn stable_v_metrics(&mut self, size: f32) -> (f32, f32, f32) {
        let key = size.to_bits();
        if let Some(&(_, metrics)) = self.metrics_cache.iter().find(|(k, _)| *k == key) {
            return metrics;
        }
        self.prepare(METRICS_REFERENCE, size);
        let metrics = self
            .buffer
            .layout_runs()
            .next()
            .map(|run| {
                (
                    run.line_y - run.line_top,
                    run.line_top + run.line_height - run.line_y,
                    run.line_height,
                )
            })
            .unwrap_or((size, size * 0.32, size * 1.32));
        // 字号数量很少（16/28/48…），缓存不会无限增长。
        if self.metrics_cache.len() >= 8 {
            self.metrics_cache.clear();
        }
        self.metrics_cache.push((key, metrics));
        metrics
    }

    /// 基于同一份整行排版绘制：按字节分界为字形分色，字符内过渡也从同一
    /// 排版的 advance 计算裁剪边界。
    ///
    /// 阴影层只在基础绘制时叠一次；字符内叠加层不画投影，避免分割处变暗。
    #[allow(clippy::too_many_arguments)]
    fn draw_layout(
        &mut self,
        pixels: &mut [u8],
        layout: &LineLayout,
        current_len: usize,
        partial: f32,
        origin_x: i32,
        origin_y: i32,
        current_color: Color,
        pending_color: Color,
        clip: ClipRect,
        shadow: bool,
        pixel_order: PixelOrder,
    ) {
        self.draw_layout_alpha(
            pixels,
            layout,
            current_len,
            partial,
            origin_x,
            origin_y,
            current_color,
            pending_color,
            clip,
            shadow,
            0xFF,
            pixel_order,
        );
    }

    /// 同 [`Self::draw_layout`]，但额外把整行（含阴影）的墨色 alpha 乘以
    /// `alpha_scale`。
    ///
    /// `cosmic-text 0.19` 的 `SwashCache::with_pixels` 对 `Content::Mask` 只取
    /// 颜色 RGB，忽略颜色 alpha，因此透明度必须在这里自行施加。
    #[allow(clippy::too_many_arguments)]
    fn draw_layout_alpha(
        &mut self,
        pixels: &mut [u8],
        layout: &LineLayout,
        current_len: usize,
        partial: f32,
        origin_x: i32,
        origin_y: i32,
        current_color: Color,
        pending_color: Color,
        clip: ClipRect,
        shadow: bool,
        alpha_scale: u8,
        pixel_order: PixelOrder,
    ) {
        match pixel_order {
            PixelOrder::Rgba => self.draw_layout_alpha_impl::<false>(
                pixels,
                layout,
                current_len,
                partial,
                origin_x,
                origin_y,
                current_color,
                pending_color,
                clip,
                shadow,
                alpha_scale,
            ),
            PixelOrder::Bgra => self.draw_layout_alpha_impl::<true>(
                pixels,
                layout,
                current_len,
                partial,
                origin_x,
                origin_y,
                current_color,
                pending_color,
                clip,
                shadow,
                alpha_scale,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_layout_alpha_impl<const BGRA: bool>(
        &mut self,
        pixels: &mut [u8],
        layout: &LineLayout,
        current_len: usize,
        partial: f32,
        origin_x: i32,
        origin_y: i32,
        current_color: Color,
        pending_color: Color,
        clip: ClipRect,
        shadow: bool,
        alpha_scale: u8,
    ) {
        let partial = if partial.is_finite() {
            partial.clamp(0.0, 1.0)
        } else {
            0.0
        };
        // 非活跃行 current/pending 同色，不需要叠加（半透明同色重叠会抬高 alpha）。
        let split_color = current_color != pending_color;
        // 字符内过渡必须与分界字节严格对齐；cluster 跨分界（如连字）时
        // 整块按 current 处理，不回退到分段重新测量。
        let partial_glyph = if split_color && partial > 0.0 {
            layout
                .glyphs
                .iter()
                .position(|glyph| glyph.start == current_len && glyph.end > current_len)
        } else {
            None
        };

        for (index, glyph) in layout.glyphs.iter().enumerate() {
            // cluster 跨分界时确定性地归入 current，避免逐帧重新测量。
            let straddles = glyph.start < current_len && current_len < glyph.end;
            let mut color = if glyph.end <= current_len || straddles {
                current_color
            } else {
                pending_color
            };

            if Some(index) == partial_glyph {
                if partial >= 1.0 {
                    // 整字完成：直接按 current 画满，覆盖字形外扩部分。
                    color = current_color;
                } else {
                    // 先按 pending 画整字（含阴影），再按亚像素覆盖叠加左侧。
                    self.blit_glyph_impl::<BGRA>(
                        pixels,
                        glyph,
                        pending_color,
                        origin_x,
                        origin_y,
                        clip,
                        shadow,
                        alpha_scale,
                        None,
                    );
                    let fill_x = origin_x.saturating_add(glyph.x) as f32 + glyph.advance * partial;
                    if fill_x > origin_x.saturating_add(glyph.x) as f32 {
                        self.blit_glyph_impl::<BGRA>(
                            pixels,
                            glyph,
                            current_color,
                            origin_x,
                            origin_y,
                            clip,
                            false,
                            alpha_scale,
                            Some(fill_x),
                        );
                    }
                    continue;
                }
            }

            self.blit_glyph_impl::<BGRA>(
                pixels,
                glyph,
                color,
                origin_x,
                origin_y,
                clip,
                shadow,
                alpha_scale,
                None,
            );
        }
    }

    /// `origin_y` 是**基线** y（不是文字顶部）：字形位图的行坐标由
    /// `placement.top` 推出，叠加后得到实际行坐标。
    ///
    /// 直接读取 `SwashCache` 的字形位图并整行写入，不再使用
    /// `with_pixels` 的逐像素回调：后者每个像素都要跨 crate 调用一次闭包，
    /// 是整帧绘制里最贵的部分。
    /// `fill_x` 为亚像素填充边界（画布 x 坐标）：`Some` 时按列计算覆盖率，
    /// 边界左侧整列覆盖、边界所在列按像素中心部分覆盖，右侧不绘制。
    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    fn blit_glyph(
        &mut self,
        pixels: &mut [u8],
        glyph: &GlyphBox,
        color: Color,
        origin_x: i32,
        origin_y: i32,
        clip: ClipRect,
        shadow: bool,
        alpha_scale: u8,
        fill_x: Option<f32>,
        pixel_order: PixelOrder,
    ) {
        match pixel_order {
            PixelOrder::Rgba => self.blit_glyph_impl::<false>(
                pixels,
                glyph,
                color,
                origin_x,
                origin_y,
                clip,
                shadow,
                alpha_scale,
                fill_x,
            ),
            PixelOrder::Bgra => self.blit_glyph_impl::<true>(
                pixels,
                glyph,
                color,
                origin_x,
                origin_y,
                clip,
                shadow,
                alpha_scale,
                fill_x,
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn blit_glyph_impl<const BGRA: bool>(
        &mut self,
        pixels: &mut [u8],
        glyph: &GlyphBox,
        color: Color,
        origin_x: i32,
        origin_y: i32,
        clip: ClipRect,
        shadow: bool,
        alpha_scale: u8,
        fill_x: Option<f32>,
    ) {
        let base_x = origin_x.saturating_add(glyph.x);
        let base_y = origin_y.saturating_add(glyph.y);
        // 用户颜色自带的 Alpha 也必须随阴影一起淡出，否则 Alpha=0 时
        // 只剩两层黑色投影。cosmic-text 忽略基色 Alpha，由回调补乘。
        let text_alpha = color.a();
        // 完全透明模式下自绘两层偏移投影，保证复杂壁纸上的可读性。
        let layers: [(i32, i32, Color, u8); 3] = [
            (0, 2, Color::rgba(0, 0, 0, 0x4C), text_alpha),
            (0, 1, Color::rgba(0, 0, 0, 0x3C), text_alpha),
            (0, 0, color, text_alpha),
        ];
        // 掩码 → 最终 alpha：在借用 SwashCache 之前取好查表，避免字段借用冲突。
        // 当前三层都乘同一个墨色 alpha，因此一帧只需要一张表。
        let alpha_lut = self.mask_lut_for(alpha_scale, text_alpha);
        // 边界列覆盖：像素中心在线左侧时 `cover = fill_x - center`，因此
        // 整列覆盖的右开边界是 `fill_x - 0.5` 的整数部分，余数即边界列覆盖率。
        let (fill_full, fill_cover) = match fill_x {
            Some(fill_x) if fill_x.is_finite() => {
                let edge = fill_x - 0.5;
                let full = edge.floor();
                let fraction = (edge - full).clamp(0.0, 1.0);
                (full as i32, (fraction * 255.0).round() as u32)
            }
            _ => (i32::MAX, 255),
        };
        let Some(image) = self.cache.get_image(&mut self.font_system, glyph.cache_key) else {
            return;
        };
        let placement = image.placement;
        if placement.width == 0 || placement.height == 0 {
            return;
        }
        let canvas_width = self.width as i32;
        let canvas_height = self.height as i32;
        let image_width = placement.width as i32;
        let image_height = placement.height as i32;
        debug_assert!(pixels.len() >= canvas_width as usize * canvas_height as usize * 4);

        for &(dx, dy, layer, _) in &layers[if shadow { 0 } else { 2 }..] {
            let (r, g, b, _) = layer.as_rgba_tuple();
            // 水平边界整行预计算，内层循环不再逐像素裁剪。
            let origin = base_x + dx + placement.left;
            let left = origin.max(clip.left);
            let mut right = (origin + image_width).min(clip.right);
            if fill_x.is_some() {
                // 部分覆盖列是边界左侧最近的一列；右侧列完全不绘制。
                let edge_right = fill_full.saturating_add(i32::from(fill_cover > 0));
                right = right.min(edge_right);
            }
            if right <= left {
                continue;
            }
            let col_start = (left - origin) as usize;
            let cols = (right - left) as usize;
            let top = base_y + dy - placement.top;
            for row in 0..image_height {
                let y = top + row;
                if y < clip.top || y >= clip.bottom {
                    continue;
                }
                debug_assert!(y < canvas_height);
                let source_start = row as usize * image_width as usize + col_start;
                let dest_start = (y as usize * canvas_width as usize + left as usize) * 4;
                let dest_row = &mut pixels[dest_start..dest_start + cols * 4];
                let full_cols = (fill_full - left).clamp(0, cols as i32) as usize;
                match image.content {
                    SwashContent::Mask => {
                        let source = &image.data[source_start..source_start + cols];
                        let (full_src, rest_src) = source.split_at(full_cols);
                        let (full_dst, rest_dst) = dest_row.split_at_mut(full_cols * 4);
                        for (dst, &mask) in full_dst.chunks_exact_mut(4).zip(full_src) {
                            blend_pixel::<BGRA>(dst, r, g, b, alpha_lut[mask as usize]);
                        }
                        if fill_cover > 0 && full_cols < cols {
                            // 边界列：覆盖率直接乘到查表 alpha 上，左右各列
                            // 仍保持各自的 mask 抗锯齿，不会出现 1px 硬竖线。
                            let mask = rest_src[0];
                            let alpha = (alpha_lut[mask as usize] as u32 * fill_cover + 127) / 255;
                            blend_pixel::<BGRA>(&mut rest_dst[..4], r, g, b, alpha as u8);
                        }
                    }
                    SwashContent::Color => {
                        let source = &image.data[source_start * 4..(source_start + cols) * 4];
                        let (full_src, rest_src) = source.split_at(full_cols * 4);
                        let (full_dst, rest_dst) = dest_row.split_at_mut(full_cols * 4);
                        for (dst, src) in full_dst.chunks_exact_mut(4).zip(full_src.chunks_exact(4))
                        {
                            blend_pixel::<BGRA>(
                                dst,
                                src[0],
                                src[1],
                                src[2],
                                alpha_lut[src[3] as usize],
                            );
                        }
                        if fill_cover > 0 && full_cols < cols {
                            let src = &rest_src[..4];
                            let alpha =
                                (alpha_lut[src[3] as usize] as u32 * fill_cover + 127) / 255;
                            blend_pixel::<BGRA>(
                                &mut rest_dst[..4],
                                src[0],
                                src[1],
                                src[2],
                                alpha as u8,
                            );
                        }
                    }
                    SwashContent::SubpixelMask => {}
                }
            }
        }
    }

    /// 当前 `(alpha_scale, layer_alpha)` 对应的掩码 → alpha 查表。
    ///
    /// 返回值是拷贝（256B），避免与 `SwashCache` 的字段借用冲突；只有
    /// 键变化时才真正重算，一帧内所有字形共用。
    fn mask_lut_for(&mut self, alpha_scale: u8, layer_alpha: u8) -> [u8; 256] {
        let key = (alpha_scale, layer_alpha);
        if self.mask_lut_key != key {
            let scale = alpha_scale as u32;
            let layer = layer_alpha as u32;
            const DENOMINATOR: u32 = 255 * 255;
            const ROUND: u32 = DENOMINATOR / 2;
            // 一次性四舍五入到最终 alpha：先乘后除，避免先按 255 截断再乘
            // 第二层时把低覆盖率边缘（mask=1/2/3）压成 0。
            for (mask, slot) in self.mask_lut.iter_mut().enumerate() {
                let out = (mask as u32 * scale * layer + ROUND) / DENOMINATOR;
                *slot = out.min(255) as u8;
            }
            self.mask_lut_key = key;
        }
        self.mask_lut
    }

    /// 整行宽度：与 `layout_line` 使用同一次排版，不再分段求和。
    #[cfg(test)]
    fn measure_line_with(&mut self, line: &super::OsdLine, font: f32) -> f32 {
        self.layout_line(line, font)
            .map_or(0.0, |layout| layout.width)
    }

    /// 整行垂直度量：与 `layout_line` 同源，不再分别取样 `current` / `pending`。
    #[cfg(test)]
    fn line_v_metrics(&mut self, line: &super::OsdLine, size: f32) -> Option<(f32, f32, f32)> {
        self.layout_line(line, size)
            .map(|layout| (layout.ascent, layout.descent, layout.line_height))
    }

    fn prepare(&mut self, text: &str, size: f32) {
        self.prepare_weighted(text, size, Weight::NORMAL);
    }

    fn prepare_weighted(&mut self, text: &str, size: f32, weight: Weight) {
        self.buffer.set_metrics(Metrics::new(size, size * 1.32));
        self.buffer
            .set_size(Some(self.width as f32), Some(self.height as f32));
        {
            let mut borrowed = self.buffer.borrow_with(&mut self.font_system);
            borrowed.set_text(text, &Attrs::new().weight(weight), Shaping::Advanced, None);
            borrowed.shape_until_scroll(false);
        }
    }
}

fn fill_card_background(
    pixels: &mut [u8],
    width: u16,
    height: u16,
    opacity: u8,
    card_height: i32,
    pixel_order: PixelOrder,
) {
    match pixel_order {
        PixelOrder::Rgba => {
            fill_card_background_impl::<false>(pixels, width, height, opacity, card_height)
        }
        PixelOrder::Bgra => {
            fill_card_background_impl::<true>(pixels, width, height, opacity, card_height)
        }
    }
}

fn fill_card_background_impl<const BGRA: bool>(
    pixels: &mut [u8],
    width: u16,
    height: u16,
    opacity: u8,
    card_height: i32,
) {
    if opacity == 0 {
        return;
    }
    // 单层 tint 背景：亮色基于 Apple 白/灰，暗色基于黑灰，避免双层叠加的边缘色偏。
    // 使用抗锯齿填充，圆角与胶囊保持一致，不会出现硬边像素。
    let (r, g, b) = config::theme_palette().background;
    let a = ((opacity as u32 * 255) / 100).min(255) as u8;
    fill_rounded_rect_aa_impl::<BGRA>(
        pixels,
        width,
        height,
        PADDING,
        CARD_Y,
        width as i32 - 2 * PADDING,
        card_height,
        CARD_RADIUS,
        Color::rgba(r, g, b, a),
    );
}

/// 圆角矩形在像素中心处的覆盖率（0..1），用于抗锯齿边缘。
pub(crate) fn rounded_rect_coverage(
    x: i32,
    y: i32,
    box_width: i32,
    box_height: i32,
    radius: i32,
    px: i32,
    py: i32,
) -> f32 {
    let radius = radius.min(box_width / 2).min(box_height / 2);
    if radius <= 0 {
        return if px >= x && px < x + box_width && py >= y && py < y + box_height {
            1.0
        } else {
            0.0
        };
    }
    let lx = px - x;
    let ly = py - y;
    let cx = (lx as f32 + 0.5).clamp(radius as f32 - 0.5, box_width as f32 - radius as f32 - 0.5);
    let cy = (ly as f32 + 0.5).clamp(radius as f32 - 0.5, box_height as f32 - radius as f32 - 0.5);
    let dx = lx as f32 + 0.5 - cx;
    let dy = ly as f32 + 0.5 - cy;
    (radius as f32 + 0.5 - (dx * dx + dy * dy).sqrt()).clamp(0.0, 1.0)
}

/// 带像素覆盖率的圆角矩形：胶囊边缘由覆盖率产生抗锯齿，避免 X11 的硬边。
pub(crate) fn fill_rounded_rect_aa(
    pixels: &mut [u8],
    width: u16,
    height: u16,
    x: i32,
    y: i32,
    box_width: i32,
    box_height: i32,
    radius: i32,
    color: Color,
    pixel_order: PixelOrder,
) {
    match pixel_order {
        PixelOrder::Rgba => fill_rounded_rect_aa_impl::<false>(
            pixels, width, height, x, y, box_width, box_height, radius, color,
        ),
        PixelOrder::Bgra => fill_rounded_rect_aa_impl::<true>(
            pixels, width, height, x, y, box_width, box_height, radius, color,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rounded_rect_aa_impl<const BGRA: bool>(
    pixels: &mut [u8],
    width: u16,
    height: u16,
    x: i32,
    y: i32,
    box_width: i32,
    box_height: i32,
    radius: i32,
    color: Color,
) {
    let radius = radius.min(box_width / 2).min(box_height / 2);
    let (r, g, b, a) = color.as_rgba_tuple();
    for row in y..y + box_height {
        for col in x..x + box_width {
            if col < 0 || row < 0 || col >= width as i32 || row >= height as i32 {
                continue;
            }
            let coverage = rounded_rect_coverage(x, y, box_width, box_height, radius, col, row);
            if coverage <= 0.0 {
                continue;
            }
            let alpha = ((a as f32 * coverage) as u8).min(a);
            let index = (row as usize * width as usize + col as usize) * 4;
            blend_pixel::<BGRA>(&mut pixels[index..index + 4], r, g, b, alpha);
        }
    }
}

/// 虚线描边采样器：沿圆角矩形周长按固定步长采样，并把覆盖率以双线性方式
/// 累加到像素网格；最后统一混合，避免同一像素被多次叠加而变亮。
struct DashSampler<'a> {
    coverage: &'a mut [f32],
    width: i32,
    height: i32,
    card_left: i32,
    card_top: i32,
    card_right: i32,
    card_bottom: i32,
    dash: f32,
    gap: f32,
    distance: f32,
}

impl DashSampler<'_> {
    fn emit(&mut self, px: f32, py: f32, weight: f32, distance: f32) {
        let period = self.dash + self.gap;
        if period <= 0.0 || distance % period >= self.dash {
            return;
        }

        let fx = px - 0.5;
        let fy = py - 0.5;
        let x0 = fx.floor() as i32;
        let y0 = fy.floor() as i32;
        let tx = fx - x0 as f32;
        let ty = fy - y0 as f32;
        let splats = [
            (0, 0, (1.0 - tx) * (1.0 - ty)),
            (1, 0, tx * (1.0 - ty)),
            (0, 1, (1.0 - tx) * ty),
            (1, 1, tx * ty),
        ];

        for (dx, dy, factor) in splats {
            if factor <= 0.0 {
                continue;
            }
            let x = x0 + dx;
            let y = y0 + dy;
            if x < 0
                || y < 0
                || x >= self.width
                || y >= self.height
                || x < self.card_left
                || y < self.card_top
                || x >= self.card_right
                || y >= self.card_bottom
            {
                continue;
            }
            self.coverage[(y * self.width + x) as usize] += weight * factor;
        }
    }

    fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        let len = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
        if len <= f32::EPSILON {
            return;
        }
        let steps = (len / DASH_SAMPLE_STEP).ceil().max(1.0) as usize;
        let step = len / steps as f32;
        let start = self.distance;
        for i in 0..steps {
            let t = i as f32 / steps as f32;
            self.emit(
                x0 + (x1 - x0) * t,
                y0 + (y1 - y0) * t,
                step,
                start + len * t,
            );
        }
        self.distance = start + len;
    }

    fn arc(&mut self, cx: f32, cy: f32, radius: f32, start: f32, end: f32) {
        let len = radius * (end - start).abs();
        if len <= f32::EPSILON {
            return;
        }
        let steps = (len / DASH_SAMPLE_STEP).ceil().max(1.0) as usize;
        let step = len / steps as f32;
        let distance = self.distance;
        for i in 0..steps {
            let t = i as f32 / steps as f32;
            let angle = start + (end - start) * t;
            self.emit(
                cx + radius * angle.cos(),
                cy + radius * angle.sin(),
                step,
                distance + len * t,
            );
        }
        self.distance = distance + len;
    }
}

/// 沿圆角矩形边缘绘制 1px 抗锯齿虚线。
///
/// 路径中心线向内缩进 0.5px，使 1px 描边完整落在卡片边界内；采样步长
/// 不超过 [`DASH_SAMPLE_STEP`]，圆弧处不会出现断点。
#[allow(clippy::too_many_arguments)]
fn stroke_dashed_rounded_rect_aa(
    pixels: &mut [u8],
    width: u16,
    height: u16,
    x: i32,
    y: i32,
    box_width: i32,
    box_height: i32,
    radius: i32,
    dash: f32,
    gap: f32,
    color: Color,
    pixel_order: PixelOrder,
) {
    match pixel_order {
        PixelOrder::Rgba => stroke_dashed_rounded_rect_aa_impl::<false>(
            pixels, width, height, x, y, box_width, box_height, radius, dash, gap, color,
        ),
        PixelOrder::Bgra => stroke_dashed_rounded_rect_aa_impl::<true>(
            pixels, width, height, x, y, box_width, box_height, radius, dash, gap, color,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_dashed_rounded_rect_aa_impl<const BGRA: bool>(
    pixels: &mut [u8],
    width: u16,
    height: u16,
    x: i32,
    y: i32,
    box_width: i32,
    box_height: i32,
    radius: i32,
    dash: f32,
    gap: f32,
    color: Color,
) {
    if dash <= 0.0 || box_width <= 0 || box_height <= 0 || width == 0 || height == 0 {
        return;
    }

    let radius = radius.min(box_width / 2).min(box_height / 2).max(0) as f32;
    let left = x as f32 + 0.5;
    let top = y as f32 + 0.5;
    let right = (x + box_width) as f32 - 0.5;
    let bottom = (y + box_height) as f32 - 0.5;
    let corner = (radius - 0.5).clamp(0.0, ((right - left) / 2.0).min((bottom - top) / 2.0));

    let mut coverage = vec![0.0f32; width as usize * height as usize];
    {
        let mut sampler = DashSampler {
            coverage: &mut coverage,
            width: width as i32,
            height: height as i32,
            card_left: x,
            card_top: y,
            card_right: x + box_width,
            card_bottom: y + box_height,
            dash,
            gap: gap.max(0.0),
            distance: 0.0,
        };

        if corner > 0.0 {
            sampler.line(left + corner, top, right - corner, top);
            sampler.arc(right - corner, top + corner, corner, -FRAC_PI_2, 0.0);
            sampler.line(right, top + corner, right, bottom - corner);
            sampler.arc(right - corner, bottom - corner, corner, 0.0, FRAC_PI_2);
            sampler.line(right - corner, bottom, left + corner, bottom);
            sampler.arc(left + corner, bottom - corner, corner, FRAC_PI_2, PI);
            sampler.line(left, bottom - corner, left, top + corner);
            sampler.arc(left + corner, top + corner, corner, PI, 3.0 * FRAC_PI_2);
        } else {
            sampler.line(left, top, right, top);
            sampler.line(right, top, right, bottom);
            sampler.line(right, bottom, left, bottom);
            sampler.line(left, bottom, left, top);
        }
    }

    let (r, g, b, a) = color.as_rgba_tuple();
    for (index, coverage) in coverage.iter().enumerate() {
        if *coverage <= 0.0 {
            continue;
        }
        let alpha = (a as f32 * coverage.min(1.0)) as u8;
        if alpha == 0 {
            continue;
        }
        let px = index % width as usize;
        let py = index / width as usize;
        let pixel_index = (py * width as usize + px) * 4;
        blend_pixel::<BGRA>(&mut pixels[pixel_index..pixel_index + 4], r, g, b, alpha);
    }
}

/// 合成歌词卡片的两个静态图层。
///
/// - `idle`：无 hover 时的背景。完全透明时恒为全 0；否则为正常背景填充。
/// - `guide`：完全透明 + 辅助开启时绘制虚线边框；其它组合与 `idle` 相同
///   （不透明背景时为同一份填充，完全透明但辅助关闭时同为全 0）。
///
/// hover 不再产生独立底色或实线外框；是否叠加虚线由 [`use_guide_layer`] 决定。
#[cfg(test)]
fn card_bases(
    width: u16,
    height: u16,
    key: CardBaseKey,
    pixel_order: PixelOrder,
) -> (Vec<u8>, Vec<u8>) {
    let idle = card_idle_base(width, height, key, pixel_order);
    let guide = if key.1 {
        card_guide_base(width, height, key, pixel_order)
    } else {
        idle.clone()
    };
    (idle, guide)
}

fn card_idle_base(width: u16, height: u16, key: CardBaseKey, pixel_order: PixelOrder) -> Vec<u8> {
    match pixel_order {
        PixelOrder::Rgba => card_idle_base_impl::<false>(width, height, key),
        PixelOrder::Bgra => card_idle_base_impl::<true>(width, height, key),
    }
}

fn card_idle_base_impl<const BGRA: bool>(width: u16, height: u16, key: CardBaseKey) -> Vec<u8> {
    let (opacity, fully_transparent, _transparent_guide, _guide_color, _dark, card_height) = key;
    let mut idle = vec![0u8; width as usize * height as usize * 4];
    if !fully_transparent {
        fill_card_background(
            &mut idle,
            width,
            height,
            opacity,
            card_height,
            order_from_bgra::<BGRA>(),
        );
    }
    idle
}

/// 完全透明时的虚线辅助层：仅 `transparent_guide` 开启时绘制虚线边框。
fn card_guide_base(width: u16, height: u16, key: CardBaseKey, pixel_order: PixelOrder) -> Vec<u8> {
    match pixel_order {
        PixelOrder::Rgba => card_guide_base_impl::<false>(width, height, key),
        PixelOrder::Bgra => card_guide_base_impl::<true>(width, height, key),
    }
}

fn card_guide_base_impl<const BGRA: bool>(width: u16, height: u16, key: CardBaseKey) -> Vec<u8> {
    let (_opacity, _fully_transparent, transparent_guide, guide_color, _dark, card_height) = key;
    let mut guide = vec![0u8; width as usize * height as usize * 4];
    if transparent_guide {
        stroke_dashed_rounded_rect_aa(
            &mut guide,
            width,
            height,
            PADDING,
            CARD_Y,
            width as i32 - 2 * PADDING,
            card_height,
            CARD_RADIUS,
            DASH_LEN,
            DASH_GAP,
            guide_outline_color(guide_color, DASH_ALPHA),
            order_from_bgra::<BGRA>(),
        );
    }
    guide
}

/// 把直通 alpha 的源色合成到 **预乘 alpha** 的 ARGB 缓冲区。
///
/// X11 的 32 位 ARGB visual 与合成器（Mutter / XRender `PictOp::OVER`）都把
/// 像素视为预乘 alpha：RGB 已乘以 alpha。若这里写入直通 alpha，半透明边缘会
/// 被再次当成「已经乘过 alpha」的亮色叠到桌面上，形成一圈白边；整块背景也会
/// 比设定值偏亮。因此输出统一存储 `RGB × A / 255`。
pub(crate) fn blend(
    pixels: &mut [u8],
    width: u16,
    x: usize,
    y: usize,
    src_r: u8,
    src_g: u8,
    src_b: u8,
    src_a: u8,
    pixel_order: PixelOrder,
) {
    match pixel_order {
        PixelOrder::Rgba => blend_at::<false>(pixels, width, x, y, src_r, src_g, src_b, src_a),
        PixelOrder::Bgra => blend_at::<true>(pixels, width, x, y, src_r, src_g, src_b, src_a),
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn blend_at<const BGRA: bool>(
    pixels: &mut [u8],
    width: u16,
    x: usize,
    y: usize,
    src_r: u8,
    src_g: u8,
    src_b: u8,
    src_a: u8,
) {
    let index = (y * width as usize + x) * 4;
    blend_pixel::<BGRA>(&mut pixels[index..index + 4], src_r, src_g, src_b, src_a);
}

/// 把直通 alpha 的源色合成到 4 字节预乘 alpha 像素。
///
/// 字形 blit 已按行截好边界，内层循环直接操作 4 字节切片，不再做坐标换算
/// 与边界检查。
#[inline(always)]
fn blend_pixel<const BGRA: bool>(dst: &mut [u8], src_r: u8, src_g: u8, src_b: u8, src_a: u8) {
    let src_a32 = src_a as u32;
    if src_a32 == 0 {
        return;
    }
    if src_a32 == 255 {
        if BGRA {
            dst[0] = src_b;
            dst[2] = src_r;
        } else {
            dst[0] = src_r;
            dst[2] = src_b;
        }
        dst[1] = src_g;
        dst[3] = 255;
        return;
    }
    let (dst_r, dst_g, dst_b) = if BGRA {
        (dst[2], dst[1], dst[0])
    } else {
        (dst[0], dst[1], dst[2])
    };
    let dst_a = dst[3] as u32;
    let inv = 255 - src_a32;
    let out_a = (src_a32 + dst_a * inv / 255).min(255);
    // 目标缓冲已是预乘值，因此直接按 alpha 加权求和，无需再除以 out_a。
    let channel = |src: u8, dst: u8| -> u8 {
        ((src as u32 * src_a32 + dst as u32 * inv) / 255).min(out_a) as u8
    };
    let out_r = channel(src_r, dst_r);
    let out_g = channel(src_g, dst_g);
    let out_b = channel(src_b, dst_b);
    if BGRA {
        dst[0] = out_b;
        dst[2] = out_r;
    } else {
        dst[0] = out_r;
        dst[2] = out_b;
    }
    dst[1] = out_g;
    dst[3] = out_a as u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试用静态图层键：卡片高度默认取双行高度。
    fn base_key(opacity: u8, fully: bool, guide: bool, color: u8, dark: bool) -> CardBaseKey {
        (opacity, fully, guide, color, dark, CARD_HEIGHT)
    }

    #[test]
    fn renders_glyphs_with_negative_bearing_without_panic() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let frame = crate::OsdFrame {
            first: crate::OsdLine {
                current: "正在加载歌曲".to_string(),
                pending: "阴雨天呢".to_string(),
                partial: 0.0,
            },
            second: Some(crate::OsdLine {
                current: "编曲: 薛琳可".to_string(),
                pending: String::new(),
                partial: 0.0,
            }),
            active_slot: crate::OsdSlot::First,
            playing: false,
            centered_hint: false,
            scroll_two_line: None,
        };
        let output = renderer.render(&frame, false);
        assert_eq!(output.len(), WIDTH as usize * HEIGHT as usize * 4);
    }

    fn sample_line() -> crate::OsdLine {
        crate::OsdLine {
            current: "Ag国".to_string(),
            pending: "，".to_string(),
            partial: 0.0,
        }
    }

    fn real_v_metrics(renderer: &mut Renderer, font: f32) -> (f32, f32, f32) {
        renderer
            .line_v_metrics(&sample_line(), font)
            .expect("non-empty line should yield layout metrics")
    }

    #[test]
    fn single_line_is_centered_inside_card() {
        let measured = 200.0;
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        for font in [16.0, 28.0, 48.0] {
            let (ascent, descent, _) = real_v_metrics(&mut renderer, font);
            let (x, y) = single_line_origin(WIDTH, font, measured, ascent, descent, CARD_HEIGHT);
            let text_width = measured.round() as i32;
            let inset = slot_inset_x(font);

            assert!(x >= PADDING + inset);
            assert!(x + text_width <= WIDTH as i32 - PADDING - inset);

            let visual_top = y as f32 - ascent;
            let visual_bottom = y as f32 + descent;
            let card_top = CARD_Y as f32;
            let card_bottom = (CARD_Y + CARD_HEIGHT) as f32;
            assert!(
                visual_top >= card_top,
                "font {font}: 文字顶部 {visual_top} 越出卡片"
            );
            assert!(
                visual_bottom <= card_bottom,
                "font {font}: 文字底部 {visual_bottom} 越出卡片"
            );

            // 视觉行盒中心必须与卡片中心重合（允许 1px 取整误差）。
            let visual_center = (visual_top + visual_bottom) / 2.0;
            let card_center = (card_top + card_bottom) / 2.0;
            assert!(
                (visual_center - card_center).abs() <= 1.0,
                "font {font}: 视觉中心 {visual_center}, 卡片中心 {card_center}"
            );
        }
    }

    #[test]
    fn two_line_anchors_stay_inside_card() {
        let measured = 320.0;
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        for font in [16.0, 28.0, 48.0] {
            let (ascent, descent, _) = real_v_metrics(&mut renderer, font);
            let (first_y, second_y) = two_line_baselines(ascent, descent);
            let inset = slot_inset_x(font);
            let first_x = slot_first_x(font);
            let second_x = slot_second_x(WIDTH, measured, font);

            assert!(first_x >= PADDING + inset);
            assert!(second_x >= PADDING + inset);
            assert!(second_x + measured as i32 <= WIDTH as i32 - PADDING - inset);

            let top_margin = first_y as f32 - ascent - CARD_Y as f32;
            let bottom_margin = (CARD_Y + CARD_HEIGHT) as f32 - (second_y as f32 + descent);
            assert!(
                (top_margin - bottom_margin).abs() <= 1.0,
                "font {font}: 上留白 {top_margin}, 下留白 {bottom_margin}"
            );
            assert!(
                (SLOT_V_PAD_MIN - 0.5..=SLOT_V_PAD + 0.5).contains(&top_margin),
                "font {font}: 上留白 {top_margin} 超出预期范围"
            );
            assert!(
                (SLOT_V_PAD_MIN - 0.5..=SLOT_V_PAD + 0.5).contains(&bottom_margin),
                "font {font}: 下留白 {bottom_margin} 超出预期范围"
            );

            // 两行视觉行盒不重叠。
            let first_bottom = first_y as f32 + descent;
            let second_top = second_y as f32 - ascent;
            assert!(
                second_top >= first_bottom,
                "font {font}: 两行重叠, first_bottom {first_bottom}, second_top {second_top}"
            );
        }
    }

    #[test]
    fn two_line_single_row_is_vertically_centered() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        for font in [16.0, 28.0, 48.0] {
            let (ascent, descent, _) = real_v_metrics(&mut renderer, font);
            let y = centered_baseline(ascent, descent, CARD_HEIGHT);
            let visual_center = y as f32 - ascent + (ascent + descent) / 2.0;
            let card_center = CARD_Y as f32 + CARD_HEIGHT as f32 / 2.0;

            assert!(
                (visual_center - card_center).abs() <= 1.0,
                "font {font}: 单行视觉中心 {visual_center}, 卡片中心 {card_center}"
            );
            assert!(
                y as f32 - ascent >= CARD_Y as f32,
                "font {font}: 单行仍贴住卡片顶部"
            );
            // 与单行模式使用完全相同的垂直基线。
            assert_eq!(
                y,
                single_line_origin(WIDTH, font, 0.0, ascent, descent, CARD_HEIGHT).1
            );
        }
    }

    /// 显示模式是全局配置，测试之间串行修改并在退出时恢复原值。
    fn lock_display_mode() -> std::sync::MutexGuard<'static, ()> {
        config::display_mode_test_lock()
    }

    struct DisplayModeGuard {
        original_mode: u8,
        original_style: u8,
    }

    impl DisplayModeGuard {
        /// 设置显示模式，并把双行样式重置为交错，保证交错 / 单行测试确定。
        fn set(mode: u8) -> Self {
            let original_mode = config::display_mode();
            let original_style = config::two_line_style();
            config::set_display_mode(mode);
            config::set_two_line_style(config::TWO_LINE_STYLE_ALTERNATE);
            Self {
                original_mode,
                original_style,
            }
        }

        /// 双行 + 滚动样式。
        fn set_scroll() -> Self {
            let original_mode = config::display_mode();
            let original_style = config::two_line_style();
            config::set_display_mode(0);
            config::set_two_line_style(config::TWO_LINE_STYLE_SCROLL);
            Self {
                original_mode,
                original_style,
            }
        }
    }

    impl Drop for DisplayModeGuard {
        fn drop(&mut self) {
            config::set_display_mode(self.original_mode);
            config::set_two_line_style(self.original_style);
        }
    }

    /// 临时固定全局字号，退出时恢复；与 `DisplayModeGuard` 一起串行使用。
    struct FontSizeGuard(u8);

    impl FontSizeGuard {
        fn set(value: u8) -> Self {
            let original = config::font_size() as u8;
            config::set_font_size(value);
            Self(original)
        }
    }

    impl Drop for FontSizeGuard {
        fn drop(&mut self) {
            config::set_font_size(self.0);
        }
    }

    /// 与空帧逐像素对比，返回占位文本墨迹（含投影）的边界。
    fn ink_bounds(before: &[u8], after: &[u8]) -> Option<(i32, i32, i32, i32)> {
        let mut bounds: Option<(i32, i32, i32, i32)> = None;
        for (index, (a, b)) in before
            .chunks_exact(4)
            .zip(after.chunks_exact(4))
            .enumerate()
        {
            if a == b {
                continue;
            }
            let x = (index % WIDTH as usize) as i32;
            let y = (index / WIDTH as usize) as i32;
            bounds = Some(match bounds {
                Some((left, top, right, bottom)) => {
                    (left.min(x), top.min(y), right.max(x), bottom.max(y))
                }
                None => (x, y, x, y),
            });
        }
        bounds
    }

    fn diff_bounds(width: u16, before: &[u8], after: &[u8]) -> Option<(i32, i32, i32, i32)> {
        let mut bounds: Option<(i32, i32, i32, i32)> = None;
        for (index, (a, b)) in before
            .chunks_exact(4)
            .zip(after.chunks_exact(4))
            .enumerate()
        {
            if a == b {
                continue;
            }
            let x = (index % width as usize) as i32;
            let y = (index / width as usize) as i32;
            bounds = Some(match bounds {
                Some((left, top, right, bottom)) => {
                    (left.min(x), top.min(y), right.max(x), bottom.max(y))
                }
                None => (x, y, x, y),
            });
        }
        bounds
    }

    fn card_center() -> (f32, f32) {
        (
            PADDING as f32 + (WIDTH as f32 - 2.0 * PADDING as f32) / 2.0,
            CARD_Y as f32 + CARD_HEIGHT as f32 / 2.0,
        )
    }

    fn assert_placeholder_is_centered(mode: u8) {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(mode);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let background = renderer.render(&crate::OsdFrame::default(), false).to_vec();
        let frame = crate::OsdFrame::placeholder("等待播放歌曲");
        let output = renderer.render(&frame, false);
        let (left, top, right, bottom) =
            ink_bounds(&background, output).expect("占位提示应绘制墨迹");
        let (card_cx, card_cy) = card_center();
        let ink_cx = (left + right) as f32 / 2.0;
        let ink_cy = (top + bottom) as f32 / 2.0;
        assert!(
            (ink_cx - card_cx).abs() <= 2.0,
            "display_mode={mode}: 占位墨迹水平中心 {ink_cx}, 卡片中心 {card_cx}"
        );
        assert!(
            (ink_cy - card_cy).abs() <= 4.0,
            "display_mode={mode}: 占位墨迹垂直中心 {ink_cy}, 卡片中心 {card_cy}"
        );
    }

    #[test]
    fn centered_hint_is_centered_in_two_line_mode() {
        assert_placeholder_is_centered(0);
    }

    #[test]
    fn centered_hint_is_centered_in_single_line_mode() {
        assert_placeholder_is_centered(1);
    }

    #[test]
    fn centered_hint_ignores_the_second_slot() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let plain = crate::OsdFrame::placeholder("正在加载歌曲");
        let mut with_second = plain.clone();
        with_second.second = Some(crate::OsdLine {
            current: "不应显示".to_string(),
            pending: String::new(),
            partial: 0.0,
        });
        let without = renderer.render(&plain, false).to_vec();
        let with = renderer.render(&with_second, false);
        assert_eq!(without, with, "占位帧必须忽略第二槽位，只绘制居中提示");
    }

    #[test]
    fn ordinary_last_line_keeps_top_left_position() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let background = renderer.render(&crate::OsdFrame::default(), false).to_vec();
        let frame = crate::OsdFrame {
            first: crate::OsdLine {
                current: "最后一行".to_string(),
                pending: String::new(),
                partial: 0.0,
            },
            second: None,
            active_slot: crate::OsdSlot::First,
            playing: false,
            centered_hint: false,
            scroll_two_line: None,
        };
        let output = renderer.render(&frame, false);
        let (left, top, right, bottom) =
            ink_bounds(&background, output).expect("普通歌词应绘制墨迹");
        let (card_cx, card_cy) = card_center();
        let expected_x = slot_first_x(config::font_size());
        assert!(
            (left - expected_x).abs() <= 3,
            "普通最后一行应左上对齐: 墨迹左边 {left}, 期望 {expected_x}"
        );
        assert!(
            ((left + right) as f32 / 2.0) < card_cx - 100.0,
            "普通最后一行不应被误改为水平居中"
        );
        assert!(
            (((top + bottom) as f32 / 2.0) - card_cy).abs() <= 4.0,
            "普通最后一行应保持垂直居中"
        );
    }

    #[test]
    fn empty_centered_hint_does_not_panic() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let output = renderer.render(&crate::OsdFrame::placeholder(""), false);
        assert_eq!(output.len(), WIDTH as usize * HEIGHT as usize * 4);
    }

    #[test]
    fn horizontal_inset_scales_with_font_and_has_floor() {
        assert_eq!(slot_inset_x(16.0), SLOT_X_INSET_MIN);
        assert_eq!(slot_inset_x(28.0), 15);
        assert_eq!(slot_inset_x(48.0), SLOT_X_INSET_MAX);

        for font in [16.0, 28.0, 48.0] {
            let inset = slot_inset_x(font);
            assert!((SLOT_X_INSET_MIN..=SLOT_X_INSET_MAX).contains(&inset));
            let x = single_line_x(WIDTH, font, 200.0);
            assert!(x >= PADDING + inset);
            assert!(x + 200 <= WIDTH as i32 - PADDING - inset);
        }
    }

    fn alpha_at(pixels: &[u8], width: u16, x: i32, y: i32) -> u8 {
        pixels[((y as usize) * width as usize + x as usize) * 4 + 3]
    }

    #[test]
    fn transparent_guide_draws_dashed_outline_only_when_enabled() {
        let (idle, guide) = card_bases(
            WIDTH,
            HEIGHT,
            base_key(0, true, true, 1, false),
            PixelOrder::Rgba,
        );
        assert!(
            idle.iter().all(|&byte| byte == 0),
            "完全透明的 idle 必须全 0（不得有 hover 底色或实线）"
        );

        let start = PADDING + CARD_RADIUS + 2;
        let end = WIDTH as i32 - PADDING - CARD_RADIUS - 2;
        let alphas: Vec<u8> = (start..end)
            .map(|x| alpha_at(&guide, WIDTH, x, CARD_Y))
            .collect();

        assert!(alphas.iter().any(|&a| a >= 0x40), "应存在虚线像素");
        assert!(alphas.iter().any(|&a| a == 0), "虚线之间应有间隔");
        let transitions = alphas
            .windows(2)
            .filter(|pair| (pair[0] == 0) != (pair[1] == 0))
            .count();
        assert!(transitions >= 4, "虚线交替次数不足: {transitions}");

        // 辅助关闭：完全透明的 idle 与 guide 都必须为空。
        let (idle, guide) = card_bases(
            WIDTH,
            HEIGHT,
            base_key(0, true, false, 1, false),
            PixelOrder::Rgba,
        );
        assert!(idle.iter().all(|&byte| byte == 0));
        assert!(guide.iter().all(|&byte| byte == 0));

        // 不透明背景：两个图层一致，且不含虚线。
        let (idle, guide) = card_bases(
            WIDTH,
            HEIGHT,
            base_key(85, false, true, 1, false),
            PixelOrder::Rgba,
        );
        assert_eq!(idle, guide, "不透明背景的 guide 层应与 idle 一致");
    }

    /// 取卡片上沿虚线中第一个足够不透明的像素：(R, G, B, A)。
    fn first_dash_pixel(pixels: &[u8], width: u16) -> (u8, u8, u8, u8) {
        let start = PADDING + CARD_RADIUS + 2;
        let end = width as i32 - PADDING - CARD_RADIUS - 2;
        for x in start..end {
            let index = (CARD_Y as usize * width as usize + x as usize) * 4;
            let a = pixels[index + 3];
            if a >= 0x40 {
                return (pixels[index], pixels[index + 1], pixels[index + 2], a);
            }
        }
        panic!("未找到虚线像素");
    }

    #[test]
    fn guide_color_white_draws_white_dashes() {
        let (_, guide) = card_bases(
            WIDTH,
            HEIGHT,
            base_key(0, true, true, crate::config::GUIDE_COLOR_WHITE, true),
            PixelOrder::Rgba,
        );
        let (r, g, b, a) = first_dash_pixel(&guide, WIDTH);
        // 预乘 alpha 下白色像素的 R/G/B 应等于 alpha。
        for (name, channel) in [("R", r), ("G", g), ("B", b)] {
            assert!(
                (channel as i16 - a as i16).abs() <= 1,
                "白色虚线 {name} 通道 {channel} 应≈ alpha {a}"
            );
        }
    }

    #[test]
    fn guide_color_gray_black_draws_gray_dashes() {
        let (_, guide) = card_bases(
            WIDTH,
            HEIGHT,
            base_key(0, true, true, crate::config::GUIDE_COLOR_GRAY_BLACK, true),
            PixelOrder::Rgba,
        );
        let (r, g, b, a) = first_dash_pixel(&guide, WIDTH);
        // 预乘 alpha：通道 ≈ 源色 × alpha / 255。
        let expected_r = (0x1Du32 * a as u32 / 255) as i16;
        let expected_b = (0x1Fu32 * a as u32 / 255) as i16;
        assert!(
            (r as i16 - expected_r).abs() <= 1 && (g as i16 - expected_r).abs() <= 1,
            "灰黑虚线 R/G ({r}, {g}) 应≈ {expected_r}"
        );
        assert!(
            (b as i16 - expected_b).abs() <= 1,
            "灰黑虚线 B {b} 应≈ {expected_b}"
        );
        assert!(
            (r as i16 - b as i16).abs() <= 2,
            "灰黑虚线三个通道应接近: ({r}, {g}, {b})"
        );
    }

    #[test]
    fn guide_color_does_not_follow_theme() {
        let light = card_bases(
            WIDTH,
            HEIGHT,
            base_key(0, true, true, 1, false),
            PixelOrder::Rgba,
        )
        .1;
        let dark = card_bases(
            WIDTH,
            HEIGHT,
            base_key(0, true, true, 1, true),
            PixelOrder::Rgba,
        )
        .1;
        assert_eq!(light, dark, "主题明暗不得改变虚线颜色");

        let gray_light = card_bases(
            WIDTH,
            HEIGHT,
            base_key(0, true, true, 0, false),
            PixelOrder::Rgba,
        )
        .1;
        let gray_dark = card_bases(
            WIDTH,
            HEIGHT,
            base_key(0, true, true, 0, true),
            PixelOrder::Rgba,
        )
        .1;
        assert_eq!(gray_light, gray_dark, "灰黑虚线同样不受主题影响");
        assert_ne!(light, gray_light, "两种颜色选项应产生不同像素");
    }

    #[test]
    fn lazy_guide_base_matches_card_bases_and_invalidates_on_key_change() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(1);
        let _config = BenchConfigGuard::new(28, 0);
        let _guide = TransparentGuideGuard::set(true);
        let _passthrough = PassthroughGuard::set(false);
        let frame = crate::OsdFrame::default();
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        assert!(
            renderer.base_guide.is_none(),
            "构造时不得预分配 guide 整窗缓冲"
        );
        let card_height = renderer.card_height();
        let key = card_base_key(card_height);
        let (_, expected_guide) = card_bases(WIDTH, HEIGHT, key, renderer.pixel_order);

        let idle_pixels = renderer.render(&frame, false).to_vec();
        assert!(renderer.base_guide.is_none(), "未悬停时不得分配 guide 缓冲");
        assert_eq!(idle_pixels, renderer.base_idle);

        let hovered_pixels = renderer.render(&frame, true).to_vec();
        assert_eq!(
            renderer.base_guide.as_deref(),
            Some(expected_guide.as_slice()),
            "hover 虚线层必须与 card_bases 的 guide 输出逐字节一致"
        );
        assert_eq!(hovered_pixels, expected_guide);

        renderer.render(&frame, true);
        assert_eq!(
            renderer.base_guide.as_deref(),
            Some(expected_guide.as_slice()),
            "同一 base_key 下缓存的 guide 应复用"
        );

        let idle_again = renderer.render(&frame, false).to_vec();
        assert!(
            renderer.base_guide.is_none(),
            "离开辅助场景后不得保留 guide 缓冲"
        );
        assert_eq!(idle_again, idle_pixels);

        // 虚线颜色参与 base_key：变化后必须重建，不得复用旧颜色像素。
        let _color = GuideColorGuard::set(crate::config::GUIDE_COLOR_GRAY_BLACK);
        let changed_pixels = renderer.render(&frame, true).to_vec();
        let (_, changed_expected) = card_bases(
            WIDTH,
            HEIGHT,
            card_base_key(card_height),
            renderer.pixel_order,
        );
        assert_eq!(
            renderer.base_guide.as_deref(),
            Some(changed_expected.as_slice())
        );
        assert_eq!(changed_pixels, changed_expected);
        assert_ne!(changed_expected, expected_guide);
    }

    #[test]
    fn non_transparent_mode_never_allocates_guide_base() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(1);
        let _config = BenchConfigGuard::new(28, 85);
        let _guide = TransparentGuideGuard::set(true);
        let _passthrough = PassthroughGuard::set(false);
        let frame = crate::OsdFrame::default();
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let card_height = renderer.card_height();
        let (expected_idle, _) = card_bases(
            WIDTH,
            HEIGHT,
            card_base_key(card_height),
            renderer.pixel_order,
        );

        let pixels = renderer.render(&frame, true).to_vec();
        assert!(
            renderer.base_guide.is_none(),
            "非完全透明模式即使 hover 也不得分配 guide 缓冲"
        );
        assert_eq!(pixels, expected_idle);
    }

    #[test]
    fn guide_disabled_hover_does_not_change_any_pixel() {
        let key = base_key(0, true, false, 1, false);
        let (idle, guide) = card_bases(WIDTH, HEIGHT, key, PixelOrder::Rgba);
        assert_eq!(idle, guide, "辅助关闭时 hover 前后图层必须完全一致");
        assert!(
            idle.iter().all(|&byte| byte == 0),
            "辅助关闭时应保持完全透明"
        );
        assert!(!use_guide_layer(true, key), "辅助关闭时不得切换到虚线层");
        assert!(
            use_guide_layer(true, base_key(0, true, true, 1, false)),
            "完全透明 + 辅助开启 + hover 才使用虚线层"
        );
        assert!(
            !use_guide_layer(false, base_key(0, true, true, 1, false)),
            "未 hover 时不得使用虚线层"
        );
        assert!(
            !use_guide_layer(true, base_key(85, false, true, 1, false)),
            "非完全透明时不得使用虚线层"
        );
    }

    #[test]
    fn opaque_background_has_no_dashed_outline() {
        let (idle, guide) = card_bases(
            WIDTH,
            HEIGHT,
            base_key(85, false, true, 1, false),
            PixelOrder::Rgba,
        );
        assert_eq!(idle, guide, "不透明背景的 guide 层应与 idle 一致");

        let start = PADDING + CARD_RADIUS + 2;
        let end = WIDTH as i32 - PADDING - CARD_RADIUS - 2;
        let expected = ((85u32 * 255) / 100) as u8;
        let alphas: Vec<u8> = (start..end)
            .map(|x| alpha_at(&idle, WIDTH, x, CARD_Y))
            .collect();
        assert!(
            alphas.iter().all(|&a| a == expected),
            "不透明背景不应出现虚线: {alphas:?}"
        );
    }

    #[test]
    fn dashed_outline_stays_inside_card_at_min_width() {
        let (_, guide) = card_bases(
            MIN_WIDTH,
            HEIGHT,
            base_key(0, true, true, 1, true),
            PixelOrder::Rgba,
        );
        let width = MIN_WIDTH as usize;

        for y in 0..HEIGHT as usize {
            for x in 0..PADDING as usize {
                assert_eq!(guide[(y * width + x) * 4 + 3], 0, "左侧越界: ({x}, {y})");
            }
            for x in width - PADDING as usize..width {
                assert_eq!(guide[(y * width + x) * 4 + 3], 0, "右侧越界: ({x}, {y})");
            }
        }
        for y in 0..CARD_Y as usize {
            for x in 0..width {
                assert_eq!(guide[(y * width + x) * 4 + 3], 0, "顶部越界: ({x}, {y})");
            }
        }
        for y in (CARD_Y + CARD_HEIGHT) as usize..HEIGHT as usize {
            for x in 0..width {
                assert_eq!(guide[(y * width + x) * 4 + 3], 0, "底部越界: ({x}, {y})");
            }
        }
    }

    #[test]
    fn empty_text_falls_back_without_panic() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let empty = crate::OsdLine::default();
        assert!(renderer.line_v_metrics(&empty, 28.0).is_none());

        let frame = crate::OsdFrame {
            first: empty.clone(),
            second: Some(empty),
            active_slot: crate::OsdSlot::First,
            playing: false,
            centered_hint: false,
            scroll_two_line: None,
        };
        let output = renderer.render(&frame, false);
        assert_eq!(output.len(), WIDTH as usize * HEIGHT as usize * 4);
    }

    #[test]
    fn overlong_second_line_clamps_to_left_and_clips() {
        let x = slot_second_x(WIDTH, WIDTH as f32 * 2.0, 28.0);
        assert_eq!(x, PADDING + slot_inset_x(28.0));
        let clip = card_clip(WIDTH, CARD_HEIGHT);
        assert_eq!(clip.left, PADDING);
        assert_eq!(clip.right, WIDTH as i32 - PADDING);
    }

    #[test]
    fn blend_stores_premultiplied_alpha() {
        // 透明画布上的半透明红色：存储的 RGB 必须已经乘以 alpha，
        // 否则 X 合成器会把它当成预乘值，叠加出一圈偏白的亮边。
        let mut pixels = [0u8; 4];
        blend(&mut pixels, 1, 0, 0, 255, 0, 0, 128, PixelOrder::Rgba);
        assert_eq!(pixels, [128, 0, 0, 128]);

        // 叠到不透明灰底上：结果仍是不透明的直通颜色。
        let mut pixels = [128, 128, 128, 255];
        blend(&mut pixels, 1, 0, 0, 255, 0, 0, 128, PixelOrder::Rgba);
        assert_eq!(pixels[3], 255);
        assert!((pixels[0] as i32 - 191).abs() <= 1, "{pixels:?}");
        assert!((pixels[1] as i32 - 63).abs() <= 1, "{pixels:?}");
        assert!((pixels[2] as i32 - 63).abs() <= 1, "{pixels:?}");
    }

    #[test]
    fn antialiased_edges_do_not_create_a_bright_fringe() {
        // 深色半透明胶囊叠在深色桌面上时，边缘的合成结果不应比背景更亮。
        // 若缓冲存的是直通 alpha，低覆盖率像素会被合成器再乘一次 alpha，
        // 产生用户看到的 1px 白边。
        let mut pixels = vec![0u8; 40 * 40 * 4];
        fill_rounded_rect_aa(
            &mut pixels,
            40,
            40,
            5,
            5,
            30,
            30,
            15,
            Color::rgba(28, 28, 30, 128),
            PixelOrder::Rgba,
        );
        let background = 44.0f32;
        for pixel in pixels.chunks_exact(4) {
            let alpha = pixel[3] as f32 / 255.0;
            let red = pixel[0] as f32 + (1.0 - alpha) * background;
            assert!(red <= background + 1.0, "边缘出现亮边: {red}");
        }
    }

    /// 逐字过渡的构造：`pending` 只有一个字，便于按列切分检查。
    fn partial_line(partial: f32) -> crate::OsdLine {
        crate::OsdLine {
            current: String::new(),
            pending: "国".to_string(),
            partial,
        }
    }

    /// 用红=活跃、绿=待唱画一行，返回到像素缓冲、亚像素填充边界、字形起点和裁剪右界。
    fn render_partial(partial: f32) -> (Vec<u8>, f32, f32, i32) {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let font = 28.0;
        let line = partial_line(partial);
        let layout = renderer
            .layout_line(&line, font)
            .expect("单字行应有排版度量");
        let y = centered_baseline(layout.ascent, layout.descent, CARD_HEIGHT);
        let x = PADDING + 40;
        let clip = card_clip(WIDTH, CARD_HEIGHT);
        let mut pixels = vec![0u8; WIDTH as usize * HEIGHT as usize * 4];
        renderer.draw_layout(
            &mut pixels,
            &layout,
            line.current.len(),
            line.partial,
            x,
            y,
            Color::rgba(0xFF, 0x00, 0x00, 0xFF),
            Color::rgba(0x00, 0xFF, 0x00, 0xFF),
            clip,
            false,
            PixelOrder::Rgba,
        );
        let glyph = layout.glyphs.first().expect("单字行应有字形");
        let base_x = (x + glyph.x) as f32;
        let fill_x = base_x + glyph.advance * partial.clamp(0.0, 1.0);
        (pixels, fill_x, base_x, clip.right)
    }

    /// 某一列是否存在高 alpha 且红绿两通道都可见的混合像素（含预乘）。
    fn column_has_mixed(pixels: &[u8], column: i32, threshold: u8) -> bool {
        pixels
            .chunks_exact(4)
            .enumerate()
            .filter(|(index, _)| (index % WIDTH as usize) as i32 == column)
            .any(|(_, pixel)| pixel[3] > 0 && pixel[0] >= threshold && pixel[1] >= threshold)
    }

    /// 统计横向区间内偏红 / 偏绿的墨迹像素数（使用预乘 RGB，比值不受 alpha 影响）。
    fn ink_dominance(pixels: &[u8], from: i32, to: i32) -> (usize, usize) {
        let width = WIDTH as usize;
        let mut red = 0;
        let mut green = 0;
        for (index, pixel) in pixels.chunks_exact(4).enumerate() {
            if pixel[3] <= 0x40 {
                continue;
            }
            let x = (index % width) as i32;
            if x < from || x >= to {
                continue;
            }
            match pixel[0].cmp(&pixel[1]) {
                std::cmp::Ordering::Greater => red += 1,
                std::cmp::Ordering::Less => green += 1,
                std::cmp::Ordering::Equal => {}
            }
        }
        (red, green)
    }

    #[test]
    fn partial_zero_keeps_the_first_char_pending() {
        let (pixels, fill_x, base_x, right) = render_partial(0.0);
        let (red, green) = ink_dominance(&pixels, PADDING, right);
        assert_eq!(red, 0, "partial=0 不应出现活跃色");
        assert!(green > 0, "partial=0 应保留待唱色");
        assert_eq!(fill_x, base_x, "partial=0 时分割线应在字形起点");
    }

    #[test]
    fn partial_half_splits_the_first_char() {
        let (pixels, fill_x, _, right) = render_partial(0.5);
        let partial_col = (fill_x - 0.5).floor() as i32;
        let (left_red, left_green) = ink_dominance(&pixels, PADDING, partial_col);
        let (right_red, right_green) = ink_dominance(&pixels, partial_col + 1, right);
        assert!(left_red > 0, "左半应有活跃色");
        assert_eq!(left_green, 0, "左侧远端不应出现待唱色主导");
        assert!(right_green > 0, "右半应保留待唱色");
        assert_eq!(right_red, 0, "右侧远端不应出现活跃色主导");
    }

    #[test]
    fn partial_boundary_is_subpixel_blended() {
        // 分界列不再是整数硬切：高对比红/绿下，边界列必须同时保留两种颜色。
        for partial in [0.25, 0.5, 0.75] {
            let (pixels, fill_x, base_x, right) = render_partial(partial);
            let partial_col = (fill_x - 0.5).floor() as i32;
            assert!(fill_x > base_x, "partial={partial} 应有正向边界");
            assert!(
                column_has_mixed(&pixels, partial_col, 64),
                "partial={partial} 的边界列 {partial_col} 应存在红绿混合像素"
            );
            let (left_red, left_green) = ink_dominance(&pixels, PADDING, partial_col);
            assert!(left_red > 0, "partial={partial} 左侧应有活跃色");
            assert_eq!(left_green, 0, "partial={partial} 左侧远端不应被待唱色主导");
            let (right_red, right_green) = ink_dominance(&pixels, partial_col + 1, right);
            assert!(right_green > 0, "partial={partial} 右侧应保留待唱色");
            assert_eq!(right_red, 0, "partial={partial} 右侧远端不应被活跃色主导");
        }
    }

    #[test]
    fn partial_one_fills_the_first_char() {
        let (pixels, _, _, right) = render_partial(1.0);
        let (red, green) = ink_dominance(&pixels, PADDING, right);
        assert!(red > 0, "partial=1 应完全点亮");
        assert_eq!(green, 0, "partial=1 不应残留待唱色");
    }

    #[test]
    fn partial_overlay_does_not_double_draw_shadows() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let font = 28.0;
        let clip = card_clip(WIDTH, CARD_HEIGHT);
        let x = PADDING + 40;
        let line = partial_line(0.5);
        let layout = renderer
            .layout_line(&line, font)
            .expect("单字行应有排版度量");
        let y = centered_baseline(layout.ascent, layout.descent, CARD_HEIGHT);
        let size = WIDTH as usize * HEIGHT as usize * 4;
        let pending_color = Color::rgba(0x00, 0xCC, 0x00, 0xFF);
        let current_color = Color::rgba(0xCC, 0x00, 0x00, 0xFF);

        // 基准：完全透明模式下全部按 pending 绘制（两层阴影 + 待唱色）。
        let mut base = vec![0u8; size];
        renderer.draw_layout(
            &mut base,
            &layout,
            line.current.len(),
            0.0,
            x,
            y,
            current_color,
            pending_color,
            clip,
            true,
            PixelOrder::Rgba,
        );

        // 叠加层自身的字形掩码（不画投影）。
        let mut overlay_mask = vec![0u8; size];
        let glyph = layout.glyphs.first().expect("单字行应有字形");
        renderer.blit_glyph(
            &mut overlay_mask,
            glyph,
            current_color,
            x,
            y,
            clip,
            false,
            0xFF,
            None,
            PixelOrder::Rgba,
        );
        assert!(
            overlay_mask.chunks_exact(4).any(|pixel| pixel[3] > 0),
            "叠加层应绘制字形"
        );

        let mut overlaid = vec![0u8; size];
        renderer.draw_layout(
            &mut overlaid,
            &layout,
            line.current.len(),
            0.5,
            x,
            y,
            current_color,
            pending_color,
            clip,
            true,
            PixelOrder::Rgba,
        );

        let mut shadow_pixels = 0;
        for (index, mask) in overlay_mask.chunks_exact(4).enumerate() {
            if mask[3] != 0 {
                continue;
            }
            let at = index * 4;
            if base[at + 3] > 0 && base[at + 3] < 0xFF {
                shadow_pixels += 1;
            }
            assert_eq!(
                &base[at..at + 4],
                &overlaid[at..at + 4],
                "叠加层改动了字形外像素 ({}, {})",
                index as i32 % WIDTH as i32,
                index as i32 / WIDTH as i32,
            );
        }
        assert!(shadow_pixels > 0, "测试需覆盖阴影像素");
    }

    #[test]
    fn partial_overlay_stays_inside_card_for_long_lines() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let font = 28.0;
        let clip = card_clip(WIDTH, CARD_HEIGHT);
        let line = crate::OsdLine {
            current: "国".repeat(64),
            pending: "国国".to_string(),
            partial: 0.5,
        };
        let layout = renderer.layout_line(&line, font).expect("长行应有排版度量");
        let y = centered_baseline(layout.ascent, layout.descent, CARD_HEIGHT);
        let x = slot_first_x(font);
        let mut pixels = vec![0u8; WIDTH as usize * HEIGHT as usize * 4];
        renderer.draw_layout(
            &mut pixels,
            &layout,
            line.current.len(),
            line.partial,
            x,
            y,
            Color::rgba(0xFF, 0x00, 0x00, 0xFF),
            Color::rgba(0x00, 0xFF, 0x00, 0xFF),
            clip,
            false,
            PixelOrder::Rgba,
        );

        let width = WIDTH as usize;
        for (index, pixel) in pixels.chunks_exact(4).enumerate() {
            let px = (index % width) as i32;
            if px < clip.left || px >= clip.right {
                assert_eq!(pixel[3], 0, "超出卡片水平边界: x={px}");
            }
        }
        assert!(
            pixels.chunks_exact(4).any(|pixel| pixel[3] > 0),
            "长行应在卡片内绘制"
        );
    }

    fn split_line(text: &str, split: usize) -> crate::OsdLine {
        let (current, pending) = text.split_at(split);
        crate::OsdLine {
            current: current.to_string(),
            pending: pending.to_string(),
            partial: 0.0,
        }
    }

    fn char_boundaries(text: &str) -> Vec<usize> {
        (0..=text.len())
            .filter(|&index| text.is_char_boundary(index))
            .collect()
    }

    /// 同一整行在所有字符切分点上必须得到相同的宽度、垂直度量与字形位置。
    #[test]
    fn line_metrics_are_stable_across_every_split_point() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let texts = [
            "AV",
            "To",
            "fi",
            "AV To fi",
            "国Ag，。",
            " AV 国 To ",
            "🙂AV国",
            "AVATAR To fi 国Ag，。",
        ];
        for text in texts {
            for font in [16.0, 28.0, 48.0] {
                let reference = renderer
                    .layout_line(&split_line(text, 0), font)
                    .expect("非空行应有排版");
                for split in char_boundaries(text) {
                    let line = split_line(text, split);
                    let width = renderer.measure_line_with(&line, font);
                    assert!(
                        (width - reference.width).abs() < 1e-3,
                        "{text:?} @{font} split {split}: 宽度 {width} != {}",
                        reference.width
                    );
                    let metrics = renderer
                        .line_v_metrics(&line, font)
                        .expect("非空行应有度量");
                    assert!(
                        (metrics.0 - reference.ascent).abs() < 1e-3
                            && (metrics.1 - reference.descent).abs() < 1e-3
                            && (metrics.2 - reference.line_height).abs() < 1e-3,
                        "{text:?} @{font} split {split}: 垂直度量 {metrics:?} 不稳定"
                    );
                    // 同一排版的所有字形像素位置都必须完全一致。
                    let layout = renderer.layout_line(&line, font).expect("非空行应有排版");
                    assert_eq!(
                        layout.glyphs, reference.glyphs,
                        "{text:?} @{font} split {split}: 字形位置发生变化"
                    );
                }
            }
        }
    }

    /// partial 只推进裁剪边界，不改变行起点、基线或行宽。
    #[test]
    fn partial_only_moves_the_fill_boundary() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        for text in ["AV", "To", "fi", "国Ag"] {
            for font in [16.0, 28.0, 48.0] {
                let base_line = crate::OsdLine {
                    current: String::new(),
                    pending: text.to_string(),
                    partial: 0.0,
                };
                let layout = renderer
                    .layout_line(&base_line, font)
                    .expect("非空行应有排版");
                let origin = single_line_origin(
                    WIDTH,
                    font,
                    layout.width,
                    layout.ascent,
                    layout.descent,
                    CARD_HEIGHT,
                );
                let advance = layout.glyphs.first().map_or(0.0, |glyph| glyph.advance);
                let mut previous_cut = -1;
                for partial in [0.0f32, 0.25, 0.5, 0.75, 1.0] {
                    let line = crate::OsdLine {
                        partial,
                        ..base_line.clone()
                    };
                    let current_layout = renderer.layout_line(&line, font).expect("非空行应有排版");
                    let current_origin = single_line_origin(
                        WIDTH,
                        font,
                        current_layout.width,
                        current_layout.ascent,
                        current_layout.descent,
                        CARD_HEIGHT,
                    );
                    assert_eq!(
                        current_origin, origin,
                        "{text:?} @{font}: partial={partial} 改变了行起点/基线"
                    );
                    assert_eq!(current_layout.width, layout.width);
                    let cut = (advance * partial).round() as i32;
                    assert!(cut >= previous_cut, "裁剪边界必须单调向前推进");
                    previous_cut = cut;
                }
                assert_eq!(previous_cut, advance.round() as i32);
            }
        }
    }

    /// 同一字号下不同行内容必须使用相同的垂直度量，换行时两行不会同时上下跳。
    #[test]
    fn vertical_metrics_are_font_level_stable() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        for font in [16.0, 28.0, 48.0] {
            let reference = renderer
                .line_v_metrics(&split_line("国Ag", 0), font)
                .expect("参考行应有度量");
            for text in ["AV", "国", "🙂", "𝔘", "AV国🙂", "Hello, 世界"] {
                let metrics = renderer
                    .line_v_metrics(&split_line(text, 0), font)
                    .expect("非空行应有度量");
                assert_eq!(metrics, reference, "{text:?} @{font}: 垂直度量随行内容变化");
            }
        }
    }

    #[test]
    fn tooltip_text_follows_state_snapshot() {
        let playing = ToolbarState {
            playing: true,
            liked: true,
            locked: true,
            passthrough: true,
        };
        let paused = ToolbarState {
            playing: false,
            liked: false,
            locked: false,
            passthrough: false,
        };

        assert_eq!(ToolbarButton::PlayPause.tooltip(playing), "暂停");
        assert_eq!(ToolbarButton::PlayPause.tooltip(paused), "播放");
        assert_eq!(ToolbarButton::Like.tooltip(playing), "取消收藏");
        assert_eq!(ToolbarButton::Like.tooltip(paused), "收藏");
        assert_eq!(ToolbarButton::Lock.tooltip(playing), "解锁位置");
        assert_eq!(ToolbarButton::Lock.tooltip(paused), "锁定位置");
        assert_eq!(ToolbarButton::Through.tooltip(playing), "关闭鼠标穿透");
        assert_eq!(ToolbarButton::Through.tooltip(paused), "开启鼠标穿透");

        // 固定文案不受状态影响。
        for state in [playing, paused] {
            assert_eq!(ToolbarButton::Prev.tooltip(state), "上一首");
            assert_eq!(ToolbarButton::Next.tooltip(state), "下一首");
            assert_eq!(ToolbarButton::SyncEarlier.tooltip(state), "歌词提前 0.1s");
            assert_eq!(ToolbarButton::SyncLater.tooltip(state), "歌词延后 0.1s");
            assert_eq!(ToolbarButton::Settings.tooltip(state), "桌面歌词设置");
            assert_eq!(ToolbarButton::Close.tooltip(state), "关闭歌词窗口");
        }
    }

    fn scroll_frame(active: &str, next: Option<&str>) -> crate::OsdFrame {
        let line = crate::OsdLine {
            current: active.to_string(),
            pending: String::new(),
            partial: 0.0,
        };
        crate::OsdFrame {
            first: line.clone(),
            second: None,
            active_slot: crate::OsdSlot::First,
            playing: false,
            centered_hint: false,
            scroll_two_line: Some(crate::ScrollTwoLineView {
                active: line,
                next: next.map(str::to_string),
                active_index: 1,
                active_time: std::time::Duration::ZERO,
            }),
        }
    }

    #[test]
    fn scroll_card_height_scales_with_font() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let height_for = |renderer: &mut Renderer, font: f32| {
            let (_, _, active) = real_v_metrics(renderer, font);
            let (_, _, side) = real_v_metrics(renderer, scroll_side_font(font));
            scroll_card_height(active, side)
        };

        let small = height_for(&mut renderer, 16.0);
        let medium = height_for(&mut renderer, 28.0);
        let large = height_for(&mut renderer, 48.0);

        assert!(small >= CARD_HEIGHT, "滚动双行卡片不得矮于双行卡片");
        assert!(medium >= CARD_HEIGHT);
        assert!(large > medium, "大字号应让滚动双行卡片变高");
        assert!(
            CARD_Y + large <= HEIGHT as i32,
            "font 48 的滚动双行卡片越出窗口: {}",
            CARD_Y + large
        );
    }

    #[test]
    fn scroll_slots_do_not_overlap_and_active_is_centered() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        for font in [16.0, 28.0, 48.0] {
            let (a_ascent, a_descent, a_height) = real_v_metrics(&mut renderer, font);
            let side_font = scroll_side_font(font);
            let (s_ascent, s_descent, s_height) = real_v_metrics(&mut renderer, side_font);
            let card_height = scroll_card_height(a_height, s_height);

            let (active_top, next_top) = scroll_tops(card_height, a_height, s_height);
            let active_y = slot_baseline(active_top, a_height, a_ascent, a_descent, 0);
            let next_y = slot_baseline(next_top, s_height, s_ascent, s_descent, 0);

            assert!(
                active_y as f32 + a_descent <= next_y as f32 - s_ascent + 0.5,
                "font {font}: 当前行与下一行重叠"
            );
            assert!(
                next_y as f32 + s_descent <= (CARD_Y + card_height) as f32,
                "font {font}: 下一行越出卡片"
            );

            let active_center = active_y as f32 - a_ascent + (a_ascent + a_descent) / 2.0;
            let card_center = CARD_Y as f32 + card_height as f32 / 2.0;
            assert!(
                (active_center - card_center).abs() <= 1.5,
                "font {font}: 当前行中心 {active_center}, 卡片中心 {card_center}"
            );
        }
    }

    #[test]
    fn scroll_two_line_without_next_renders_without_panic() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set_scroll();
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        for next in [None, Some("下一行")] {
            let frame = scroll_frame("当前行", next);
            let output = renderer.render(&frame, false);
            assert_eq!(output.len(), WIDTH as usize * HEIGHT as usize * 4);
        }
    }

    #[test]
    fn centered_hint_is_centered_in_scroll_mode() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set_scroll();
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let background = renderer.render(&crate::OsdFrame::default(), false).to_vec();
        let frame = crate::OsdFrame::placeholder("等待播放歌曲");
        let output = renderer.render(&frame, false);
        let (left, top, right, bottom) =
            ink_bounds(&background, output).expect("占位提示应绘制墨迹");
        let card_height = renderer.card_height();
        let card_cx = PADDING as f32 + (WIDTH as f32 - 2.0 * PADDING as f32) / 2.0;
        let card_cy = CARD_Y as f32 + card_height as f32 / 2.0;
        let ink_cx = (left + right) as f32 / 2.0;
        let ink_cy = (top + bottom) as f32 / 2.0;
        assert!(
            (ink_cx - card_cx).abs() <= 2.0,
            "滚动双行占位水平中心 {ink_cx}, 卡片中心 {card_cx}"
        );
        assert!(
            (ink_cy - card_cy).abs() <= 4.0,
            "滚动双行占位垂直中心 {ink_cy}, 卡片中心 {card_cy}"
        );
    }

    #[test]
    fn scroll_offset_moves_ink_without_leaving_the_card() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set_scroll();
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let background = renderer.render(&crate::OsdFrame::default(), false).to_vec();
        // 只有当前行，避免下一行在卡片边缘被裁剪，便于精确比较位移。
        let frame = scroll_frame("当前行", None);
        let plain = renderer.render(&frame, false).to_vec();
        let shifted = renderer.render_with_offset(&frame, false, -20.0);

        let (_, top0, _, bottom0) = ink_bounds(&background, &plain).expect("当前行应有墨迹");
        let (_, top1, _, bottom1) = ink_bounds(&background, shifted).expect("偏移后仍有墨迹");

        assert!(
            ((top0 - top1) as f32 - 20.0).abs() <= 2.0,
            "墨迹顶部应上移 20px: {top0} -> {top1}"
        );
        assert!(
            ((bottom0 - bottom1) as f32 - 20.0).abs() <= 2.0,
            "墨迹底部应上移 20px: {bottom0} -> {bottom1}"
        );

        let card_height = renderer.card_height();
        assert!(top1 >= CARD_Y, "偏移后墨迹越出卡片顶部: {top1}");
        assert!(
            bottom1 <= CARD_Y + card_height,
            "偏移后墨迹越出卡片底部: {bottom1}"
        );
    }

    #[test]
    fn rows_below_short_card_are_transparent() {
        // 滚动双行（高卡片）切到单行（矮卡片）时，窗口下方必须靠一次更高
        // 的上传清除旧像素；前提是矮卡片的渲染结果在卡片下方为全透明。
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(1);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let frame = crate::OsdFrame {
            first: crate::OsdLine {
                current: "当前行".to_string(),
                pending: String::new(),
                partial: 0.0,
            },
            ..crate::OsdFrame::default()
        };
        let card_height = renderer.card_height();
        let output = renderer.render(&frame, false);
        let start = (CARD_Y + card_height) as usize * WIDTH as usize * 4;
        assert!(
            output[start..].iter().all(|&byte| byte == 0),
            "卡片下方必须全透明，否则清屏上传会留下旧像素"
        );
    }

    #[test]
    fn blit_glyph_applies_alpha_scale() {
        // cosmic-text 的 with_pixels 会忽略颜色 alpha，渲染层必须自己乘。
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let line = crate::OsdLine {
            current: "国".to_string(),
            pending: String::new(),
            partial: 0.0,
        };
        let layout = renderer.layout_line(&line, 28.0).expect("单字行应有排版");
        let glyph = layout.glyphs.first().expect("单字行应有字形");
        let clip = card_clip(WIDTH, CARD_HEIGHT);
        let color = Color::rgba(255, 255, 255, 255);
        let size = WIDTH as usize * HEIGHT as usize * 4;
        let max_alpha = |pixels: &[u8]| {
            pixels
                .chunks_exact(4)
                .map(|pixel| pixel[3])
                .max()
                .unwrap_or(0)
        };

        let mut full = vec![0u8; size];
        renderer.blit_glyph(
            &mut full,
            glyph,
            color,
            400,
            150,
            clip,
            false,
            0xFF,
            None,
            PixelOrder::Rgba,
        );
        let mut dim = vec![0u8; size];
        renderer.blit_glyph(
            &mut dim,
            glyph,
            color,
            400,
            150,
            clip,
            false,
            0x3E,
            None,
            PixelOrder::Rgba,
        );

        let full_alpha = max_alpha(&full);
        let dim_alpha = max_alpha(&dim);
        assert!(full_alpha > 0, "基准字形应绘制墨迹");
        assert!(
            dim_alpha < full_alpha / 2,
            "alpha 缩放未生效: full={full_alpha}, dim={dim_alpha}"
        );
    }

    #[test]
    fn blit_glyph_applies_color_alpha() {
        // 用户颜色自带的 Alpha 也必须生效：同一字形用 0xFF / 0x80 绘制，
        // 合成 Alpha 应随基色 Alpha 成比例下降。
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let line = crate::OsdLine {
            current: "国".to_string(),
            pending: String::new(),
            partial: 0.0,
        };
        let layout = renderer.layout_line(&line, 28.0).expect("单字行应有排版");
        let glyph = layout.glyphs.first().expect("单字行应有字形");
        let clip = card_clip(WIDTH, CARD_HEIGHT);
        let size = WIDTH as usize * HEIGHT as usize * 4;
        let max_alpha = |pixels: &[u8]| {
            pixels
                .chunks_exact(4)
                .map(|pixel| pixel[3])
                .max()
                .unwrap_or(0)
        };

        let mut full = vec![0u8; size];
        renderer.blit_glyph(
            &mut full,
            glyph,
            Color::rgba(255, 255, 255, 0xFF),
            400,
            150,
            clip,
            false,
            0xFF,
            None,
            PixelOrder::Rgba,
        );
        let mut half = vec![0u8; size];
        renderer.blit_glyph(
            &mut half,
            glyph,
            Color::rgba(255, 255, 255, 0x80),
            400,
            150,
            clip,
            false,
            0xFF,
            None,
            PixelOrder::Rgba,
        );

        let full_alpha = max_alpha(&full);
        let half_alpha = max_alpha(&half);
        assert!(full_alpha > 0, "基准字形应绘制墨迹");
        assert!(half_alpha > 0, "半透明字形仍应可见");
        let expected = (full_alpha as f32 * 0x80 as f32 / 255.0).round() as i32;
        assert!(
            (half_alpha as i32 - expected).abs() <= 2,
            "基色 alpha 未生效: full={full_alpha}, half={half_alpha}, expected={expected}"
        );
    }

    #[test]
    fn color_alpha_zero_draws_nothing() {
        // Alpha=0 时不仅文字不可见，自绘阴影也不能留下黑色残影。
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let line = crate::OsdLine {
            current: "国".to_string(),
            pending: String::new(),
            partial: 0.0,
        };
        let layout = renderer.layout_line(&line, 28.0).expect("单字行应有排版");
        let glyph = layout.glyphs.first().expect("单字行应有字形");
        let clip = card_clip(WIDTH, CARD_HEIGHT);
        let mut pixels = vec![0u8; WIDTH as usize * HEIGHT as usize * 4];
        renderer.blit_glyph(
            &mut pixels,
            glyph,
            Color::rgba(255, 255, 255, 0),
            400,
            150,
            clip,
            true,
            0xFF,
            None,
            PixelOrder::Rgba,
        );
        assert!(
            pixels.iter().all(|&byte| byte == 0),
            "Alpha=0 不应留下文字或阴影像素"
        );
    }

    fn crossfade_frame(text: &str) -> crate::OsdFrame {
        crate::OsdFrame {
            first: crate::OsdLine {
                current: text.to_string(),
                pending: String::new(),
                partial: 0.0,
            },
            ..crate::OsdFrame::default()
        }
    }

    fn expected_blend(from: u8, to: u8, w_to: u32) -> u8 {
        let w_from = 256 - w_to;
        ((from as u32 * w_from + to as u32 * w_to + 128) >> 8) as u8
    }

    /// 条带内逐通道匹配整数混合，条带外逐字节保留 `to`。
    fn assert_crossfade_window(out: &[u8], from: &[u8], to: &[u8], band_height: i32, w_to: u32) {
        assert_eq!(out.len(), to.len());
        assert_eq!(from.len(), to.len());
        let row_bytes = WIDTH as usize * 4;
        let band_top = CARD_Y.clamp(0, HEIGHT as i32) as usize;
        let band_bottom = CARD_Y.saturating_add(band_height).clamp(0, HEIGHT as i32) as usize;
        for y in 0..HEIGHT as usize {
            let start = y * row_bytes;
            let end = start + row_bytes;
            if y < band_top || y >= band_bottom {
                assert_eq!(
                    &out[start..end],
                    &to[start..end],
                    "第 {y} 行位于混合条带外，必须逐字节等于 to"
                );
                continue;
            }
            for index in start..end {
                let expected = expected_blend(from[index], to[index], w_to);
                let diff = (out[index] as i32 - expected as i32).abs();
                assert!(
                    diff <= 1,
                    "y={y} channel={} 混合误差 {diff}: out={} expected={expected}",
                    index % 4,
                    out[index]
                );
            }
        }
    }

    #[test]
    fn crossfade_endpoints_match_single_frames() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(1);
        let _font = FontSizeGuard::set(48);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let from = crossfade_frame("旧歌词从");
        let to = crossfade_frame("新歌词到");
        let card_height = renderer.card_height();

        let from_only = renderer.render(&from, false).to_vec();
        let to_only = renderer.render(&to, false).to_vec();
        assert_ne!(from_only, to_only, "端点测试的两帧必须有不同像素");

        let at_zero = renderer
            .render_crossfade(&from, &to, false, 0.0, card_height)
            .to_vec();
        let at_one = renderer
            .render_crossfade(&from, &to, false, 1.0, card_height)
            .to_vec();

        assert_eq!(at_zero, from_only);
        assert_eq!(at_one, to_only);

        // t 超出 [0, 1] 时必须 clamp 到对应端点。
        let above = renderer
            .render_crossfade(&from, &to, false, 2.0, card_height)
            .to_vec();
        let below = renderer
            .render_crossfade(&from, &to, false, -1.0, card_height)
            .to_vec();
        assert_eq!(above, to_only);
        assert_eq!(below, from_only);
    }

    #[test]
    fn crossfade_midpoint_blends_only_the_card_band() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(1);
        let _font = FontSizeGuard::set(48);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let from = crossfade_frame("旧歌词从");
        let to = crossfade_frame("新歌词到");
        let card_height = renderer.card_height();

        let from_only = renderer.render(&from, false).to_vec();
        let to_only = renderer.render(&to, false).to_vec();
        let mid = renderer
            .render_crossfade(&from, &to, false, 0.5, card_height)
            .to_vec();

        assert_crossfade_window(&mid, &from_only, &to_only, card_height, 128);
    }

    #[test]
    fn crossfade_band_extends_to_from_card_height() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(1);
        let _font = FontSizeGuard::set(48);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let from = crossfade_frame("旧歌词从");
        let to = crossfade_frame("新歌词到");
        let card_height = renderer.card_height();
        let from_card_height = card_height + 48;
        assert!(from_card_height > card_height);
        assert!(
            CARD_Y + from_card_height <= HEIGHT as i32,
            "扩展条带越出窗口"
        );

        let to_only = renderer.render(&to, false).to_vec();

        // 直接填充 `from` 缓存，模拟旧画面在更高卡片内留下的像素；
        // 缓存键保持真实帧的指纹，确保 cross-fade 不会重绘它。
        let from_key = renderer.paint_key(&from, false);
        renderer.ensure_crossfade_from_buffer();
        let (from_pixels, _) = renderer.crossfade_from.as_chunks_mut::<4>();
        for (index, pixel) in from_pixels.iter_mut().enumerate() {
            let value = (index as u8).wrapping_mul(37).wrapping_add(11);
            pixel.copy_from_slice(&[value, value.wrapping_add(1), value.wrapping_add(2), 0xFF]);
        }
        renderer.crossfade_from_key = Some(from_key);
        let from_cache = renderer.crossfade_from.clone();

        let mid = renderer
            .render_crossfade(&from, &to, false, 0.5, from_card_height)
            .to_vec();
        assert_eq!(
            renderer.crossfade_from_renders(),
            0,
            "缓存命中时不得重绘 from"
        );
        assert_crossfade_window(&mid, &from_cache, &to_only, from_card_height, 128);

        // 当前卡片下沿到 `from_card_height` 之间的扩展区必须真的参与混合，
        // 而不是简单地保留 `to`（该区域 `to` 为全透明）。
        let row_bytes = WIDTH as usize * 4;
        let extension = (CARD_Y + card_height) as usize * row_bytes
            ..(CARD_Y + from_card_height) as usize * row_bytes;
        assert!(
            mid[extension].iter().any(|&byte| byte != 0),
            "扩展条带没有参与混合"
        );
    }

    #[test]
    fn crossfade_from_buffer_is_allocated_lazily_and_reused() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        assert!(
            renderer.crossfade_from.is_empty(),
            "构造时不得预分配 crossfade_from 整窗像素"
        );
        let from = crate::OsdFrame::placeholder("加载中");
        let to = crate::OsdFrame::placeholder("暂无歌词");
        let card_height = renderer.card_height();

        renderer.render_crossfade(&from, &to, false, 0.2, card_height);
        assert_eq!(
            renderer.crossfade_from.len(),
            WIDTH as usize * HEIGHT as usize * 4
        );
        assert_eq!(renderer.crossfade_from_renders(), 1);
        let ptr = renderer.crossfade_from.as_ptr();

        // 缓存命中：复用同一块整窗缓冲，不重新渲染 from。
        renderer.render_crossfade(&from, &to, false, 0.7, card_height);
        assert_eq!(
            renderer.crossfade_from.len(),
            WIDTH as usize * HEIGHT as usize * 4
        );
        assert_eq!(renderer.crossfade_from.as_ptr(), ptr);
        assert_eq!(renderer.crossfade_from_renders(), 1);

        // from 变化：失效重绘，缓冲继续复用同一容量。
        let other = crate::OsdFrame::placeholder("正在播放");
        renderer.render_crossfade(&other, &to, false, 0.7, card_height);
        assert_eq!(
            renderer.crossfade_from.len(),
            WIDTH as usize * HEIGHT as usize * 4
        );
        assert_eq!(renderer.crossfade_from.as_ptr(), ptr);
        assert_eq!(renderer.crossfade_from_renders(), 2);
    }

    #[test]
    fn crossfade_from_cache_reuses_pixels() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let from = crate::OsdFrame::placeholder("加载中");
        let to = crate::OsdFrame::placeholder("暂无歌词");

        let card_height = renderer.card_height();
        let warm = renderer
            .render_crossfade(&from, &to, false, 0.2, card_height)
            .to_vec();
        assert_eq!(renderer.crossfade_from_renders(), 1);
        // 相同 `from` 的后续帧不得重复渲染旧帧。
        renderer.render_crossfade(&from, &to, false, 0.6, card_height);
        renderer.render_crossfade(&from, &to, false, 0.9, card_height);
        assert_eq!(renderer.crossfade_from_renders(), 1);

        // `from` 内容变化：缓存必须失效并重绘。
        let other = crate::OsdFrame::placeholder("正在播放");
        renderer.render_crossfade(&other, &to, false, 0.6, card_height);
        assert_eq!(renderer.crossfade_from_renders(), 2);

        // 缓存命中与冷启动结果一致：重新构造 renderer 对比同一进度。
        let mut fresh = Renderer::new(WIDTH, HEIGHT);
        let fresh_card_height = fresh.card_height();
        fresh.render_crossfade(&from, &to, false, 0.2, fresh_card_height);
        assert_eq!(
            fresh.render_crossfade(&from, &to, false, 0.2, fresh_card_height),
            warm
        );
    }

    #[test]
    fn mask_lut_preserves_faint_edges() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        for (scale, layer) in [(255u8, 255u8), (128, 255), (255, 128), (128, 128)] {
            let lut = renderer.mask_lut_for(scale, layer);
            assert_eq!(lut[0], 0, "mask=0 必须完全透明");
            for mask in 1..256 {
                assert!(
                    lut[mask] >= lut[mask - 1],
                    "({scale}, {layer}) 查表必须单调: mask={mask}"
                );
            }
            // 一次性四舍五入：与精确公式逐项一致。
            for (mask, &value) in lut.iter().enumerate() {
                let expected =
                    ((mask as u32 * scale as u32 * layer as u32 + 32512) / 65025).min(255) as u8;
                assert_eq!(value, expected, "({scale}, {layer}) mask={mask}");
            }
            // 精确值达到 0.5 的边缘像素不得被错误压成 0。
            for mask in 1..=4u32 {
                let exact = mask as f32 * scale as f32 * layer as f32 / 65025.0;
                if exact >= 0.5 {
                    assert!(
                        lut[mask as usize] > 0,
                        "({scale}, {layer}) mask={mask} 被压成 0"
                    );
                }
            }
        }
        // 旧实现会在第一次 255 截断时把该像素压成 0。
        let lut = renderer.mask_lut_for(128, 255);
        assert_eq!(lut[1], 1, "mask=1, scale=128, layer=255 必须保留为 1");
    }

    #[test]
    fn hint_alpha_scales_placeholder_ink() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let frame = crate::OsdFrame::placeholder("加载中");

        let full = renderer.render(&frame, false).to_vec();
        let dim = renderer.render_hint(&frame, false, 0.5);
        assert_ne!(full, dim);
    }

    #[test]
    fn grip_rect_follows_toolbar_side() {
        let card_height = CARD_HEIGHT;
        let top = grip_rect(WIDTH, card_height, false);
        let bottom = grip_rect(WIDTH, card_height, true);
        // 上方布局：把手在卡片顶部。
        assert_eq!(top.y as i32, CARD_Y + 8);
        // 下方布局：把手镜像到卡片底部边缘内侧。
        assert_eq!(bottom.y as i32, CARD_Y + card_height - 12);
        assert!(bottom.y > top.y);
        // 水平居中与尺寸不变。
        assert_eq!(top.x, bottom.x);
        assert_eq!(top.width, bottom.width);
        assert_eq!(top.height, bottom.height);
    }

    #[test]
    fn grip_hit_rect_wraps_the_visible_grip() {
        let card_height = CARD_HEIGHT;
        for at_bottom in [false, true] {
            let grip = grip_rect(WIDTH, card_height, at_bottom);
            let hit = grip_hit_rect(WIDTH, card_height, at_bottom);
            // 尺寸固定为 88 × 16。
            assert_eq!(hit.width, 88);
            assert_eq!(hit.height, 16);
            // 与可视把手同中心。
            assert_eq!(
                hit.x as i32 + hit.width as i32 / 2,
                grip.x as i32 + grip.width as i32 / 2
            );
            assert_eq!(
                hit.y as i32 + hit.height as i32 / 2,
                grip.y as i32 + grip.height as i32 / 2
            );
            // 完整包含可视把手。
            assert!(hit.x <= grip.x);
            assert!(hit.y <= grip.y);
            assert!(hit.x as i32 + hit.width as i32 >= grip.x as i32 + grip.width as i32);
            assert!(hit.y as i32 + hit.height as i32 >= grip.y as i32 + grip.height as i32);
            // 不越出歌词窗口。
            assert!(hit.x >= 0);
            assert!(hit.y >= 0);
            assert!(hit.x as i32 + hit.width as i32 <= WIDTH as i32);
        }
    }

    #[test]
    fn grip_hit_rect_follows_toolbar_side() {
        let card_height = CARD_HEIGHT;
        let top = grip_hit_rect(WIDTH, card_height, false);
        let bottom = grip_hit_rect(WIDTH, card_height, true);
        // 上方布局：命中区在卡片顶部；下方布局：镜像到卡片底部。
        assert_eq!(top.y as i32, CARD_Y + 8 - GRIP_HIT_PAD_Y);
        assert_eq!(bottom.y as i32, CARD_Y + card_height - 12 - GRIP_HIT_PAD_Y);
        assert!(bottom.y > top.y);
        assert_eq!(top.x, bottom.x);
    }

    // ---- 长行自适应缩小 / 截断 ----

    fn long_frame(text: &str) -> crate::OsdFrame {
        crate::OsdFrame {
            first: crate::OsdLine {
                current: text.to_string(),
                pending: String::new(),
                partial: 0.0,
            },
            second: None,
            active_slot: crate::OsdSlot::First,
            playing: false,
            centered_hint: false,
            scroll_two_line: None,
        }
    }

    /// 按当前字体度量构造宽度约为 `factor × available` 的重复行，
    /// 使测试不依赖某一固定字宽。
    fn text_filling(renderer: &mut Renderer, base: f32, available: f32, factor: f32) -> String {
        let unit = renderer
            .measure_str_width("国", base, Weight::NORMAL)
            .max(1.0);
        let count = (((available * factor) / unit).ceil() as usize).max(1);
        "国".repeat(count)
    }

    #[test]
    fn fit_line_short_text_keeps_base_font() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let available = line_available_width(WIDTH, 28.0);
        let fit = renderer.fit_line("短句", 28.0, Weight::NORMAL, available);
        assert_eq!(fit.font, 28.0);
        assert_eq!(fit.cut, "短句".len());
        assert!(!fit.ellipsis);
        assert_eq!(fit.ellipsis_width, 0.0);
    }

    #[test]
    fn fit_line_scales_within_floor() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let base = 28.0;
        let available = line_available_width(WIDTH, base);
        let min_font = (base * FIT_MIN_RATIO).max(FIT_MIN_FONT).min(base);
        let text = text_filling(&mut renderer, base, available, 1.15);
        let fit = renderer.fit_line(&text, base, Weight::NORMAL, available);
        assert!(fit.font < base, "应缩小字号: {}", fit.font);
        assert!(fit.font >= min_font - 1e-3, "不得低于下限: {}", fit.font);
        assert!(!fit.ellipsis, "应缩得下，不应截断");
        assert_eq!(fit.cut, text.len());
        assert!(
            fit.total_width <= available + 0.5,
            "总宽 {} > 可用 {}",
            fit.total_width,
            available
        );
    }

    #[test]
    fn fit_line_truncates_at_floor() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let base = 28.0;
        let available = line_available_width(WIDTH, base);
        let min_font = (base * FIT_MIN_RATIO).max(FIT_MIN_FONT).min(base);
        let text = text_filling(&mut renderer, base, available, 6.0);
        let fit = renderer.fit_line(&text, base, Weight::NORMAL, available);
        assert!(fit.ellipsis, "极长行应截断并加省略号");
        assert!(
            (fit.font - min_font).abs() < 1e-3,
            "应缩到下限: {} vs {}",
            fit.font,
            min_font
        );
        assert!(fit.cut < text.len());
        assert!(fit.ellipsis_width > 0.0);
        assert!(
            fit.total_width <= available + 0.5,
            "总宽 {} > 可用 {}",
            fit.total_width,
            available
        );
    }

    #[test]
    fn fit_line_cut_lands_on_char_boundary() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let base = 28.0;
        let available = line_available_width(WIDTH, base);
        let text = "A🙂国".repeat(200);
        let fit = renderer.fit_line(&text, base, Weight::NORMAL, available);
        assert!(fit.ellipsis);
        assert!(
            text.is_char_boundary(fit.cut),
            "cut {} 不在字符边界",
            fit.cut
        );
    }

    #[test]
    fn fit_line_cache_hits_across_segments() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let base = 28.0;
        let available = line_available_width(WIDTH, base);
        let full = "国".repeat(40);
        let split = full.char_indices().nth(20).unwrap().0;
        let segmented = crate::OsdLine {
            current: full[..split].to_string(),
            pending: full[split..].to_string(),
            partial: 0.0,
        };
        let whole = crate::OsdLine {
            current: full.clone(),
            pending: String::new(),
            partial: 0.0,
        };
        let (fit_a, _) = renderer.fit_line_layout(&segmented, base, Weight::NORMAL, available);
        assert_eq!(renderer.fit_cache.len(), 1);
        let (fit_b, _) = renderer.fit_line_layout(&whole, base, Weight::NORMAL, available);
        assert_eq!(renderer.fit_cache.len(), 1, "同一完整行应命中缓存");
        assert_eq!(fit_a, fit_b);
    }

    #[test]
    fn single_line_overflow_scales_and_stays_inside_clip() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(1);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let background = renderer.render(&crate::OsdFrame::default(), false).to_vec();
        let frame = long_frame(&"非常非常冗长的歌词句子".repeat(20));
        let output = renderer.render(&frame, false);
        let (left, top, right, bottom) = ink_bounds(&background, output).expect("长行应绘制墨迹");
        let clip = card_clip(WIDTH, CARD_HEIGHT);
        assert!(
            left >= clip.left && right < clip.right,
            "水平越界: {left}..{right}"
        );
        assert!(
            top >= clip.top && bottom < clip.bottom,
            "垂直越界: {top}..{bottom}"
        );
        let (card_cx, _) = card_center();
        let ink_cx = (left + right) as f32 / 2.0;
        assert!(
            (ink_cx - card_cx).abs() <= 2.0,
            "长行应水平居中: {ink_cx} vs {card_cx}"
        );
        // 截断后省略号应靠近卡片右侧。
        assert!(
            right >= clip.right - 40,
            "省略号应靠近右侧: right {right}, clip.right {}",
            clip.right
        );
    }

    #[test]
    fn two_line_fits_each_line_independently() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let base = 28.0;
        let available = line_available_width(WIDTH, base);
        let long = crate::OsdLine {
            current: "国".repeat(400),
            pending: String::new(),
            partial: 0.0,
        };
        let short = crate::OsdLine {
            current: "短句".to_string(),
            pending: String::new(),
            partial: 0.0,
        };
        let (long_fit, _) = renderer.fit_line_layout(&long, base, Weight::NORMAL, available);
        let (short_fit, _) = renderer.fit_line_layout(&short, base, Weight::NORMAL, available);
        assert!(
            long_fit.ellipsis || long_fit.font < base,
            "超长行应缩小或截断"
        );
        assert_eq!(short_fit.font, base, "较短行应保持用户字号");
        assert!(!short_fit.ellipsis);
    }

    #[test]
    fn two_line_long_second_stays_inside_clip() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let background = renderer.render(&crate::OsdFrame::default(), false).to_vec();
        let frame = crate::OsdFrame {
            first: crate::OsdLine {
                current: "主行".to_string(),
                pending: String::new(),
                partial: 0.0,
            },
            second: Some(crate::OsdLine {
                current: "第二行很长的歌词".repeat(40),
                pending: String::new(),
                partial: 0.0,
            }),
            active_slot: crate::OsdSlot::First,
            playing: false,
            centered_hint: false,
            scroll_two_line: None,
        };
        let output = renderer.render(&frame, false);
        let (left, top, right, bottom) = ink_bounds(&background, output).expect("双行应绘制墨迹");
        let clip = card_clip(WIDTH, CARD_HEIGHT);
        assert!(
            left >= clip.left && right < clip.right,
            "水平越界: {left}..{right}"
        );
        assert!(
            top >= clip.top && bottom < clip.bottom,
            "垂直越界: {top}..{bottom}"
        );
    }

    #[test]
    fn single_line_overflow_at_min_width_keeps_ellipsis_inside_clip() {
        let mut renderer = Renderer::new(MIN_WIDTH, HEIGHT);
        let base = config::font_size();
        let available = line_available_width(MIN_WIDTH, base);
        let text = "极长的歌词".repeat(50);
        let fit = renderer.fit_line(&text, base, Weight::NORMAL, available);
        assert!(fit.ellipsis, "极窄窗口下的极长行应截断");
        assert!(
            fit.total_width <= available + 0.5,
            "总宽 {} > 可用 {}",
            fit.total_width,
            available
        );
        let x = single_line_x(MIN_WIDTH, fit.font, fit.total_width);
        let clip = card_clip(MIN_WIDTH, CARD_HEIGHT);
        assert!(x >= clip.left, "起点越出卡片左侧: {x} < {}", clip.left);
        assert!(
            x + fit.total_width.round() as i32 <= clip.right,
            "省略号块越出卡片右侧: {} > {}",
            x + fit.total_width.round() as i32,
            clip.right
        );
    }

    #[test]
    fn truncated_progress_caps_current_and_disables_partial() {
        let fit = FittedLine {
            font: 20.0,
            cut: 9,
            visible_width: 100.0,
            ellipsis_width: 10.0,
            total_width: 112.0,
            ellipsis: true,
        };
        let line = crate::OsdLine {
            current: "国国国国".to_string(),
            pending: "国国".to_string(),
            partial: 0.75,
        };
        let (current_len, partial) = line_progress(&line, &fit);
        assert_eq!(current_len, 9, "current 应被截断到 cut");
        assert_eq!(partial, 0.0, "截断后必须关闭字内分割");
    }

    #[test]
    fn layout_cache_reuses_identical_lines() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let a = renderer.layout_str("同一行歌词", 28.0).expect("非空行");
        let b = renderer.layout_str("同一行歌词", 28.0).expect("非空行");
        assert!(Arc::ptr_eq(&a, &b), "整行文本不变时应命中布局缓存");
        assert_eq!(a.width, b.width);

        let other = renderer.layout_str("另一行歌词", 28.0).expect("非空行");
        assert!(!Arc::ptr_eq(&a, &other));
        let bigger = renderer.layout_str("同一行歌词", 32.0).expect("非空行");
        assert!(!Arc::ptr_eq(&a, &bigger), "字号变化必须重新排版");
    }

    #[test]
    fn layout_cache_evicts_least_recently_used() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        for index in 0..LAYOUT_CACHE_CAP + 4 {
            let text = format!("第 {index} 行");
            renderer.layout_str(&text, 28.0).expect("非空行");
        }
        assert!(renderer.layout_cache.len() <= LAYOUT_CACHE_CAP);
        // 缓存仍然可用：最近的行命中。
        let text = format!("第 {} 行", LAYOUT_CACHE_CAP + 3);
        assert!(renderer.layout_cache.iter().any(|entry| entry.text == text));
    }

    /// 在一个字形缓存键基础上生成互不相同的键：同时改变字号位与 glyph_id。
    fn distinct_cache_key(base: CacheKey, index: usize) -> CacheKey {
        CacheKey {
            glyph_id: index as u16,
            font_size_bits: index as u32,
            ..base
        }
    }

    #[test]
    fn clear_glyph_cache_empties_both_maps() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        // 新渲染器缓存本来就为空：清理必须安全。
        assert_eq!(renderer.glyph_cache_entries(), 0);
        renderer.clear_glyph_cache();
        assert!(renderer.cache.image_cache.is_empty());
        assert!(renderer.cache.outline_command_cache.is_empty());

        let frame = crate::OsdFrame {
            first: split_line("夜色渐浓", 0),
            second: Some(split_line("灯火映出谁的侧脸", 0)),
            active_slot: OsdSlot::First,
            ..crate::OsdFrame::default()
        };
        renderer.render(&frame, false);
        assert!(
            !renderer.cache.image_cache.is_empty(),
            "渲染后应缓存字形位图"
        );

        let key = *renderer
            .cache
            .image_cache
            .keys()
            .next()
            .expect("渲染后应至少有一个字形缓存键");
        renderer.cache.outline_command_cache.insert(key, None);
        assert!(!renderer.cache.outline_command_cache.is_empty());

        renderer.clear_glyph_cache();
        assert!(renderer.cache.image_cache.is_empty(), "image_cache 必须被清空");
        assert!(
            renderer.cache.outline_command_cache.is_empty(),
            "outline_command_cache 必须被清空"
        );
        assert_eq!(renderer.glyph_cache_entries(), 0);

        // 空缓存重复清理同样安全。
        renderer.clear_glyph_cache();
        assert_eq!(renderer.glyph_cache_entries(), 0);
    }

    #[test]
    fn glyph_cache_limit_clears_both_maps_only_when_exceeded() {
        let _lock = lock_display_mode();
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let frame = crate::OsdFrame {
            first: crate::OsdLine {
                current: "国".to_string(),
                pending: String::new(),
                partial: 0.0,
            },
            ..crate::OsdFrame::default()
        };
        renderer.render(&frame, false);
        let base = *renderer
            .cache
            .image_cache
            .keys()
            .next()
            .expect("渲染后应至少有一个字形缓存键");

        // 恰好等于上限时不得清空。
        renderer.clear_glyph_cache();
        for index in 0..MAX_SWASH_GLYPH_CACHE_ENTRIES {
            renderer
                .cache
                .image_cache
                .insert(distinct_cache_key(base, index), None);
        }
        assert_eq!(renderer.glyph_cache_entries(), MAX_SWASH_GLYPH_CACHE_ENTRIES);
        renderer.enforce_glyph_cache_limit();
        assert_eq!(
            renderer.glyph_cache_entries(),
            MAX_SWASH_GLYPH_CACHE_ENTRIES,
            "未超过上限时不得清空，保持稳态复用"
        );

        // 两 map 合计超过上限：两个 map 必须一起清空。
        let split = MAX_SWASH_GLYPH_CACHE_ENTRIES / 2;
        renderer.clear_glyph_cache();
        for index in 0..split {
            renderer
                .cache
                .image_cache
                .insert(distinct_cache_key(base, index), None);
        }
        for index in 0..=MAX_SWASH_GLYPH_CACHE_ENTRIES - split {
            renderer
                .cache
                .outline_command_cache
                .insert(distinct_cache_key(base, index), None);
        }
        assert!(renderer.glyph_cache_entries() > MAX_SWASH_GLYPH_CACHE_ENTRIES);
        renderer.enforce_glyph_cache_limit();
        assert_eq!(renderer.glyph_cache_entries(), 0);
        assert!(renderer.cache.image_cache.is_empty());
        assert!(renderer.cache.outline_command_cache.is_empty());

        // 渲染周期边界同样会触发清理，清理后只保留当前帧重新光栅化的条目。
        for index in 0..=MAX_SWASH_GLYPH_CACHE_ENTRIES {
            renderer
                .cache
                .image_cache
                .insert(distinct_cache_key(base, index), None);
        }
        assert!(renderer.glyph_cache_entries() > MAX_SWASH_GLYPH_CACHE_ENTRIES);
        let output = renderer.render(&frame, false).to_vec();
        assert!(renderer.glyph_cache_entries() <= MAX_SWASH_GLYPH_CACHE_ENTRIES);
        assert!(renderer.cache.outline_command_cache.is_empty());
        assert_eq!(
            output,
            renderer.render(&frame, false).to_vec(),
            "清理后重新渲染的像素必须一致"
        );
    }

    #[test]
    fn steady_render_reuses_glyph_cache_without_clearing() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let _font = FontSizeGuard::set(28);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let frame = crate::OsdFrame {
            first: split_line("夜色渐浓", 0),
            second: Some(split_line("灯火映出谁的侧脸", 0)),
            active_slot: OsdSlot::First,
            ..crate::OsdFrame::default()
        };

        renderer.render(&frame, false);
        let entries = renderer.glyph_cache_entries();
        assert!(entries > 0);
        let keys: Vec<CacheKey> = renderer.cache.image_cache.keys().copied().collect();
        renderer.render(&frame, false);
        assert!(renderer.glyph_cache_entries() >= entries);
        assert!(
            entries <= MAX_SWASH_GLYPH_CACHE_ENTRIES,
            "单帧稳态缓存应远低于硬上限"
        );
        for key in keys {
            assert!(
                renderer.cache.image_cache.contains_key(&key),
                "未超上限时稳态重绘不得清空已有字形缓存"
            );
        }
    }

    #[test]
    fn clearing_glyph_cache_preserves_rendered_pixels() {
        let _lock = lock_display_mode();

        // 普通双行歌词。
        {
            let _guard = DisplayModeGuard::set(0);
            let _font = FontSizeGuard::set(48);
            let mut renderer = Renderer::new(WIDTH, HEIGHT);
            let frame = crate::OsdFrame {
                first: split_line("夜色渐浓灯火映出谁的侧脸", "夜色渐浓".len()),
                second: Some(split_line("晚风轻拂旧日旋律就在耳边", 0)),
                active_slot: OsdSlot::First,
                ..crate::OsdFrame::default()
            };
            let before = renderer.render(&frame, false).to_vec();
            assert!(renderer.glyph_cache_entries() > 0);
            renderer.clear_glyph_cache();
            assert_eq!(renderer.glyph_cache_entries(), 0);
            let after = renderer.render(&frame, false).to_vec();
            assert_eq!(before, after, "普通双行歌词清理前后像素必须一致");
        }

        // 滚动双行（含下一行）。
        {
            let _guard = DisplayModeGuard::set_scroll();
            let _font = FontSizeGuard::set(28);
            let mut renderer = Renderer::new(WIDTH, HEIGHT);
            let frame = scroll_frame("当前行", Some("下一行歌词"));
            let before = renderer.render(&frame, false).to_vec();
            assert!(renderer.glyph_cache_entries() > 0);
            renderer.clear_glyph_cache();
            assert_eq!(renderer.glyph_cache_entries(), 0);
            let after = renderer.render(&frame, false).to_vec();
            assert_eq!(before, after, "滚动双行清理前后像素必须一致");
        }

        // 占位提示。
        {
            let _guard = DisplayModeGuard::set(0);
            let _font = FontSizeGuard::set(28);
            let mut renderer = Renderer::new(WIDTH, HEIGHT);
            let frame = crate::OsdFrame::placeholder("等待播放歌曲");
            let before = renderer.render(&frame, false).to_vec();
            assert!(renderer.glyph_cache_entries() > 0);
            renderer.clear_glyph_cache();
            assert_eq!(renderer.glyph_cache_entries(), 0);
            let after = renderer.render(&frame, false).to_vec();
            assert_eq!(before, after, "占位提示清理前后像素必须一致");
        }
    }

    #[test]
    fn paint_key_tracks_subpixel_progress() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let mut frame = crate::OsdFrame {
            first: crate::OsdLine {
                current: "国".to_string(),
                pending: "国国国".to_string(),
                partial: 0.5,
            },
            ..crate::OsdFrame::default()
        };

        // 完全静止：同一输入连续取键必须一致，稳态才能跳过重绘。
        let a = renderer.paint_key(&frame, false);
        assert_eq!(a, renderer.paint_key(&frame, false));
        assert_eq!(
            renderer.render(&frame, false).to_vec(),
            renderer.render(&frame, false).to_vec(),
            "同一输入必须产生相同像素"
        );

        // 同一整数像素内，填充边界余量变化也必须重绘。
        frame.first.partial = 0.51;
        let b = renderer.paint_key(&frame, false);
        frame.first.partial = 0.52;
        let c = renderer.paint_key(&frame, false);
        assert_ne!(b, c, "同一像素内覆盖度变化必须触发重绘");
        let b_line = b.lines[0].as_ref().expect("活跃行应有指纹");
        let c_line = c.lines[0].as_ref().expect("活跃行应有指纹");
        assert_eq!(b_line.cut_px, c_line.cut_px, "测试需固定同一整数像素");
        assert_ne!(b_line.fill_cover, c_line.fill_cover);
        assert_ne!(
            renderer.render(&frame, false).to_vec(),
            {
                frame.first.partial = 0.51;
                renderer.render(&frame, false).to_vec()
            },
            "覆盖度变化必须反映到像素"
        );

        // 跨过整数像素：键继续变化。
        frame.first.partial = 0.9;
        assert_ne!(a, renderer.paint_key(&frame, false));
    }

    #[test]
    fn paint_key_tracks_visible_inputs() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let mut frame = crate::OsdFrame {
            first: crate::OsdLine {
                current: "第一行".to_string(),
                pending: String::new(),
                partial: 0.0,
            },
            second: Some(crate::OsdLine {
                current: "第二行".to_string(),
                pending: String::new(),
                partial: 0.0,
            }),
            ..crate::OsdFrame::default()
        };
        let base = renderer.paint_key(&frame, false);
        assert_eq!(base, renderer.paint_key(&frame, false));

        // hover 改变虚线层 / 把手亮度。
        assert_ne!(base, renderer.paint_key(&frame, true));

        // 第二行文本变化。
        frame.second.as_mut().unwrap().current = "另一行".to_string();
        assert_ne!(base, renderer.paint_key(&frame, false));

        // 活跃槽位切换会改变主/次颜色归属。
        frame.active_slot = crate::OsdSlot::Second;
        assert_ne!(base, renderer.paint_key(&frame, false));

        // 模式切换。
        drop(_guard);
        let _next_guard = DisplayModeGuard::set(1);
        assert_ne!(base, renderer.paint_key(&frame, false));
    }

    #[test]
    fn line_text_fingerprint_distinguishes_content_and_split() {
        let base = TextFingerprint::new("夜色", "渐浓");
        assert_eq!(base, TextFingerprint::new("夜色", "渐浓"));

        // 同一拼接文本的不同 current/pending 拆分：完整指纹不同，但内容比较一致。
        let split = TextFingerprint::new("夜", "色渐浓");
        assert_eq!(base.len, split.len);
        assert_eq!(base.content, split.content);
        assert!(base.same_content(&split));
        assert_ne!(base, split, "不同拆分必须得到不同完整指纹");

        // 同字节长度的内容变化也必须改变内容指纹。
        let changed = TextFingerprint::new("夜黑", "渐浓");
        assert_eq!(base.len, changed.len);
        assert_ne!(base, changed);
        assert!(!base.same_content(&changed));
    }

    #[test]
    fn paint_key_tracks_active_and_base_colors() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let color_lock = config::color_test_lock();
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let frame = crate::OsdFrame::placeholder("颜色");

        let active = config::active_color();
        let base = config::base_color();
        let first = renderer.paint_key(&frame, false);
        config::set_active_color((0x12, 0x34, 0x56, 0xFF));
        assert_ne!(first, renderer.paint_key(&frame, false));
        let second = renderer.paint_key(&frame, false);
        config::set_base_color((0x65, 0x43, 0x21, 0xFF));
        assert_ne!(second, renderer.paint_key(&frame, false));

        config::set_active_color(active);
        config::set_base_color(base);
        drop(color_lock);
    }

    #[test]
    fn alternate_inactive_half_is_static_while_progressing() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let _config = BenchConfigGuard::new(28, 85);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let text = "国国国国国国";
        let next = "下一行歌词";
        let mut frame = crate::OsdFrame {
            first: crate::OsdLine {
                current: String::new(),
                pending: text.to_string(),
                partial: 0.0,
            },
            second: Some(crate::OsdLine {
                current: String::new(),
                pending: next.to_string(),
                partial: 0.0,
            }),
            active_slot: crate::OsdSlot::First,
            ..crate::OsdFrame::default()
        };
        let before = renderer.render(&frame, false).to_vec();
        frame.first.current = text.to_string();
        frame.first.pending.clear();
        let after = renderer.render(&frame, false).to_vec();
        let row = WIDTH as usize * 4;
        let mid = (CARD_Y as usize + CARD_HEIGHT as usize / 2 + 4) * row;
        assert_eq!(before[mid..], after[mid..], "活跃行在上方时下半区必须不变");

        // 活跃行在右下：上半区必须不变。
        let mut frame = crate::OsdFrame {
            first: crate::OsdLine {
                current: String::new(),
                pending: next.to_string(),
                partial: 0.0,
            },
            second: Some(crate::OsdLine {
                current: String::new(),
                pending: text.to_string(),
                partial: 0.0,
            }),
            active_slot: crate::OsdSlot::Second,
            ..crate::OsdFrame::default()
        };
        let before = renderer.render(&frame, false).to_vec();
        frame.second.as_mut().unwrap().current = text.to_string();
        frame.second.as_mut().unwrap().pending.clear();
        let after = renderer.render(&frame, false).to_vec();
        let mid = (CARD_Y as usize + CARD_HEIGHT as usize / 2 - 4) * row;
        assert_eq!(before[..mid], after[..mid], "活跃行在下方时上半区必须不变");
    }

    #[test]
    fn active_half_covers_the_active_slot_only() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let _config = BenchConfigGuard::new(28, 85);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let text = "国国".to_string();
        let mut frame = crate::OsdFrame {
            first: crate::OsdLine {
                current: String::new(),
                pending: text.clone(),
                partial: 0.0,
            },
            second: Some(crate::OsdLine {
                current: String::new(),
                pending: text.clone(),
                partial: 0.0,
            }),
            active_slot: crate::OsdSlot::First,
            ..crate::OsdFrame::default()
        };
        let half = CARD_HEIGHT / 2;
        assert_eq!(
            renderer.paint_key(&frame, false).active_half(),
            Some((0, half + 4)),
            "活跃行在上方时只传上半区"
        );
        frame.active_slot = crate::OsdSlot::Second;
        assert_eq!(
            renderer.paint_key(&frame, false).active_half(),
            Some((half - 4, CARD_HEIGHT - (half - 4))),
            "活跃行在下方时只传下半区"
        );
        // 单行 / 无下一行时没有半区可言。
        frame.second = None;
        assert_eq!(renderer.paint_key(&frame, false).active_half(), None);
    }

    #[test]
    fn drag_upload_band_covers_changed_pixels() {
        let _lock = lock_display_mode();
        for font in [16u8, 28, 48] {
            let _config = BenchConfigGuard::new(font, 0);
            // 0 = 交错双行，1 = 单行。
            for mode in [0u8, 1] {
                let _mode = DisplayModeGuard::set(mode);
                let mut renderer = Renderer::new(WIDTH, HEIGHT);
                let mut frame = crate::OsdFrame {
                    first: crate::OsdLine {
                        current: "国".to_string(),
                        pending: "国国".to_string(),
                        partial: 0.0,
                    },
                    second: (mode == 0).then(|| crate::OsdLine {
                        current: String::new(),
                        pending: "下一行歌词".to_string(),
                        partial: 0.0,
                    }),
                    active_slot: crate::OsdSlot::First,
                    ..crate::OsdFrame::default()
                };
                let previous_key = renderer.paint_key(&frame, false);
                let before = renderer.render(&frame, false).to_vec();

                frame.first.current = "国国".to_string();
                frame.first.pending = "国".to_string();
                frame.first.partial = 0.5;
                let key = renderer.paint_key(&frame, false);
                let (top, height) = key
                    .drag_upload_band(&previous_key)
                    .unwrap_or_else(|| panic!("font={font} mode={mode} 应有拖动条带"));
                assert!(height > 0, "font={font} mode={mode} 条带不能为空");
                assert!(
                    height < CARD_HEIGHT,
                    "font={font} mode={mode} 条带高度 {height} 应小于卡高"
                );

                let after = renderer.render(&frame, false).to_vec();
                let expected_top = CARD_Y + top;
                let expected_bottom = expected_top + height;
                for (index, (a, b)) in before
                    .chunks_exact(4)
                    .zip(after.chunks_exact(4))
                    .enumerate()
                {
                    if a == b {
                        continue;
                    }
                    let y = (index / WIDTH as usize) as i32;
                    assert!(
                        y >= expected_top && y < expected_bottom,
                        "font={font} mode={mode} 变化像素 y={y} 超出条带 [{expected_top}, {expected_bottom})"
                    );
                }
            }
        }
    }

    #[test]
    fn drag_upload_band_falls_back_to_full_card() {
        let _lock = lock_display_mode();
        let _config = BenchConfigGuard::new(28, 85);

        // 滚动双行：换行块覆盖多行，必须整卡上传。
        {
            let _scroll = DisplayModeGuard::set_scroll();
            let mut renderer = Renderer::new(WIDTH, HEIGHT);
            let mut frame = crate::OsdFrame {
                scroll_two_line: Some(crate::ScrollTwoLineView {
                    active: crate::OsdLine {
                        current: "国".to_string(),
                        pending: "国国".to_string(),
                        partial: 0.0,
                    },
                    next: Some("下一行歌词".to_string()),
                    active_index: 1,
                    active_time: std::time::Duration::ZERO,
                }),
                ..crate::OsdFrame::default()
            };
            let previous = renderer.paint_key(&frame, false);
            frame.scroll_two_line.as_mut().unwrap().active.partial = 0.5;
            let current = renderer.paint_key(&frame, false);
            assert!(current.only_active_line_changed(&previous));
            assert_eq!(current.drag_upload_band(&previous), None);
        }

        // 交错双行：全局输入（hover）变化必须整卡。
        {
            let _alternate = DisplayModeGuard::set(0);
            let mut renderer = Renderer::new(WIDTH, HEIGHT);
            let mut frame = crate::OsdFrame {
                first: crate::OsdLine {
                    current: "国".to_string(),
                    pending: "国国".to_string(),
                    partial: 0.0,
                },
                second: Some(crate::OsdLine {
                    current: String::new(),
                    pending: "下一行".to_string(),
                    partial: 0.0,
                }),
                ..crate::OsdFrame::default()
            };
            let previous = renderer.paint_key(&frame, false);
            frame.first.current = "国国".to_string();
            frame.first.pending = "国".to_string();
            frame.first.partial = 0.5;
            let current = renderer.paint_key(&frame, false);
            assert!(current.drag_upload_band(&previous).is_some());
            let hovered = renderer.paint_key(&frame, true);
            assert_eq!(hovered.drag_upload_band(&previous), None);
        }
    }

    /// 穿透模式是全局配置：测试串行修改并在退出时恢复原值。
    struct PassthroughGuard(bool);

    impl PassthroughGuard {
        fn set(value: bool) -> Self {
            let original = config::passthrough();
            config::set_passthrough(value);
            Self(original)
        }
    }

    impl Drop for PassthroughGuard {
        fn drop(&mut self) {
            config::set_passthrough(self.0);
        }
    }

    /// 完全透明虚线辅助开关也是全局配置：测试串行修改并在退出时恢复。
    struct TransparentGuideGuard(bool);

    impl TransparentGuideGuard {
        fn set(value: bool) -> Self {
            let original = config::transparent_guide();
            config::set_transparent_guide(value);
            Self(original)
        }
    }

    impl Drop for TransparentGuideGuard {
        fn drop(&mut self) {
            config::set_transparent_guide(self.0);
        }
    }

    /// 虚线辅助颜色同为全局配置：测试串行修改并在退出时恢复。
    struct GuideColorGuard(u8);

    impl GuideColorGuard {
        fn set(value: u8) -> Self {
            let original = config::transparent_guide_color();
            config::set_transparent_guide_color(value);
            Self(original)
        }
    }

    impl Drop for GuideColorGuard {
        fn drop(&mut self) {
            config::set_transparent_guide_color(self.0);
        }
    }

    fn render_into_pixels(
        renderer: &mut Renderer,
        frame: &crate::OsdFrame,
        offset: f32,
        outgoing: Option<OutgoingLine<'_>>,
        hint_alpha: f32,
        partial: Option<(i32, i32)>,
    ) -> Vec<u8> {
        let mut pixels = vec![0u8; WIDTH as usize * HEIGHT as usize * 4];
        renderer.render_into(
            &mut pixels,
            frame,
            false,
            offset,
            outgoing,
            hint_alpha,
            partial,
        );
        pixels
    }

    fn set_active_progress(frame: &mut crate::OsdFrame, text: &str, filled: usize, partial: f32) {
        let chars: Vec<char> = text.chars().collect();
        let line = match frame.active_slot {
            OsdSlot::First => &mut frame.first,
            OsdSlot::Second => frame.second.as_mut().expect("活跃行必须在第二槽位"),
        };
        line.current = chars[..filled].iter().collect();
        line.pending = chars[filled..].iter().collect();
        line.partial = partial;
    }

    /// 部分重绘结果必须与同一帧完整渲染逐像素一致。
    fn assert_partial_matches_full(
        renderer: &mut Renderer,
        frame: &crate::OsdFrame,
        band: Option<(i32, i32)>,
        context: &str,
    ) {
        let partial = renderer.render_with_partial(frame, false, band).to_vec();
        let full = renderer.render(frame, false).to_vec();
        assert_eq!(partial, full, "{context}");
    }

    fn bgra_to_rgba(pixels: &[u8]) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(pixels.len());
        let (pixels, _) = pixels.as_chunks::<4>();
        for pixel in pixels {
            rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], pixel[3]]);
        }
        rgba
    }

    #[test]
    fn blend_bgra_matches_rgba_after_reorder() {
        for (src_a, expected) in [
            (0u8, [0u8, 0, 0, 0]),
            (128, [128, 0, 0, 128]),
            (255, [255, 0, 0, 255]),
        ] {
            let mut rgba = [0u8, 0, 0, 0];
            blend(&mut rgba, 1, 0, 0, 255, 0, 0, src_a, PixelOrder::Rgba);
            let mut bgra = [0u8, 0, 0, 0];
            blend(&mut bgra, 1, 0, 0, 255, 0, 0, src_a, PixelOrder::Bgra);
            assert_eq!(bgra_to_rgba(&bgra), rgba);
            assert_eq!(rgba, expected);
        }
    }

    #[test]
    fn bgra_renderer_matches_rgba_for_guide_and_partial() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let _config = BenchConfigGuard::new(48, 0);
        let _guide = TransparentGuideGuard::set(true);
        let _passthrough = PassthroughGuard::set(false);
        let mut rgba = Renderer::new(WIDTH, HEIGHT);
        let mut bgra = Renderer::with_pixel_order(WIDTH, HEIGHT, PixelOrder::Bgra);
        let text = "夜色渐浓灯火";
        let mut frame = crate::OsdFrame {
            first: split_line(text, 0),
            second: Some(split_line("晚风轻拂旧日", 0)),
            active_slot: OsdSlot::First,
            ..crate::OsdFrame::default()
        };

        let rgba_full = rgba.render(&frame, true).to_vec();
        let bgra_full = bgra.render(&frame, true).to_vec();
        assert_eq!(bgra_to_rgba(&bgra_full), rgba_full);

        set_active_progress(&mut frame, text, 3, 0.5);
        let band = rgba
            .paint_key(&frame, true)
            .active_ink_band()
            .expect("活跃行应有墨迹条带");
        let rgba_partial = rgba.render_with_partial(&frame, true, Some(band)).to_vec();
        let bgra_partial = bgra.render_with_partial(&frame, true, Some(band)).to_vec();
        assert_eq!(bgra_to_rgba(&bgra_partial), rgba_partial);
    }

    #[test]
    fn bgra_crossfade_matches_rgba_after_reorder() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(1);
        let _config = BenchConfigGuard::new(48, 0);
        let mut rgba = Renderer::new(WIDTH, HEIGHT);
        let mut bgra = Renderer::with_pixel_order(WIDTH, HEIGHT, PixelOrder::Bgra);
        let from = crossfade_frame("旧歌词从");
        let to = crossfade_frame("新歌词到");
        let height = rgba.card_height();

        let rgba_mid = rgba
            .render_crossfade(&from, &to, false, 0.37, height)
            .to_vec();
        let bgra_mid = bgra
            .render_crossfade(&from, &to, false, 0.37, height)
            .to_vec();
        assert_eq!(bgra_to_rgba(&bgra_mid), rgba_mid);
    }

    #[test]
    fn bgra_scroll_matches_rgba_after_reorder() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set_scroll();
        let _config = BenchConfigGuard::new(28, 85);
        let mut rgba = Renderer::new(WIDTH, HEIGHT);
        let mut bgra = Renderer::with_pixel_order(WIDTH, HEIGHT, PixelOrder::Bgra);
        let frame = scroll_frame("当前行", Some("下一行歌词"));
        let outgoing = || OutgoingLine {
            text: "旧行歌词",
            slot: -1,
            font: 28.0,
            active: true,
            alpha: 0.5,
        };
        let rgba_out = rgba
            .render_with_scroll(&frame, false, 8.0, Some(outgoing()))
            .to_vec();
        let bgra_out = bgra
            .render_with_scroll(&frame, false, 8.0, Some(outgoing()))
            .to_vec();
        assert_eq!(bgra_to_rgba(&bgra_out), rgba_out);
    }

    #[test]
    fn active_upload_x_covers_partial_diff_for_all_layouts() {
        let _lock = lock_display_mode();
        let _passthrough = PassthroughGuard::set(false);
        let long =
            "极长的歌词极长的歌词极长的歌词极长的歌词极长的歌词极长的歌词极长的歌词极长的歌词";
        let cases = [
            (
                0u8,
                OsdSlot::First,
                28u8,
                85u8,
                WIDTH,
                "编曲: 薛琳可",
                4usize,
            ),
            (0, OsdSlot::Second, 48, 0, WIDTH, "编曲: 薛琳可", 5),
            (1, OsdSlot::First, 28, 85, WIDTH, "短句", 1),
            (1, OsdSlot::First, 48, 0, MIN_WIDTH, long, 8),
            (0, OsdSlot::Second, 28, 85, MIN_WIDTH, long, 6),
        ];

        for (mode, active_slot, font, opacity, width, text, filled) in cases {
            let _mode = DisplayModeGuard::set(mode);
            let _config = BenchConfigGuard::new(font, opacity);
            let mut renderer = Renderer::new(width, HEIGHT);
            let inactive = "上一行歌词";
            let mut frame = if mode == 0 {
                match active_slot {
                    OsdSlot::First => crate::OsdFrame {
                        first: split_line(text, 0),
                        second: Some(split_line(inactive, 0)),
                        active_slot,
                        ..crate::OsdFrame::default()
                    },
                    OsdSlot::Second => crate::OsdFrame {
                        first: split_line(inactive, 0),
                        second: Some(split_line(text, 0)),
                        active_slot,
                        ..crate::OsdFrame::default()
                    },
                }
            } else {
                crate::OsdFrame {
                    first: split_line(text, 0),
                    second: None,
                    active_slot,
                    ..crate::OsdFrame::default()
                }
            };
            let previous = renderer.paint_key(&frame, false);
            let before = renderer.render(&frame, false).to_vec();

            // 一次跨过多个字符，覆盖丢帧 / seek 后进度跳跃的场景。
            set_active_progress(&mut frame, text, filled.min(text.chars().count()), 0.5);
            let key = renderer.paint_key(&frame, false);
            assert!(
                key.only_active_line_changed(&previous),
                "mode={mode} slot={active_slot:?} 应只有活跃行变化"
            );
            let (left, right) = key
                .active_upload_x()
                .unwrap_or_else(|| panic!("mode={mode} slot={active_slot:?} 应有横向范围"));
            if mode == 1 {
                assert_eq!(key.active_half(), None, "单行没有半区上传，但仍有横向范围");
            }
            let (band_top, band_height) = key
                .active_ink_band()
                .unwrap_or_else(|| panic!("mode={mode} slot={active_slot:?} 应有纵向条带"));
            let legacy_height = key.active_half().map_or(CARD_HEIGHT, |(_, height)| height);
            assert!(
                band_height < legacy_height,
                "mode={mode} slot={active_slot:?}: active_ink_band={band_height} \
                 应短于 legacy={legacy_height}"
            );

            let after = renderer.render(&frame, false).to_vec();
            let (diff_left, diff_top, diff_right, diff_bottom) =
                diff_bounds(width, &before, &after)
                    .unwrap_or_else(|| panic!("mode={mode} slot={active_slot:?} 应有像素变化"));
            assert!(
                left <= diff_left && right > diff_right,
                "mode={mode} slot={active_slot:?} font={font} width={width}: \
                 范围 [{left}, {right}) 未覆盖变化 [{diff_left}, {diff_right}]"
            );
            let band_top = CARD_Y + band_top;
            let band_bottom = band_top + band_height;
            assert!(
                band_top <= diff_top && band_bottom > diff_bottom,
                "mode={mode} slot={active_slot:?} font={font} width={width}: \
                 纵向条带 [{band_top}, {band_bottom}) 未覆盖变化 [{diff_top}, {diff_bottom}]"
            );
            assert!(right - left < width as i32, "应真正收窄横向范围");
        }
    }

    #[test]
    fn active_upload_x_covers_ellipsis_and_negative_bearing() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(1);
        let _config = BenchConfigGuard::new(48, 0);
        let _passthrough = PassthroughGuard::set(false);
        let text = "极长的歌词".repeat(50);
        let mut renderer = Renderer::new(MIN_WIDTH, HEIGHT);
        let frame = crate::OsdFrame {
            first: split_line(&text, 0),
            second: None,
            active_slot: OsdSlot::First,
            ..crate::OsdFrame::default()
        };
        let key = renderer.paint_key(&frame, false);
        let (left, right) = key.active_upload_x().expect("长行应有横向范围");
        let available = line_available_width(MIN_WIDTH, 48.0);
        let (fit, _) =
            renderer.fit_line_layout(frame.active_line(), 48.0, Weight::NORMAL, available);
        assert!(fit.ellipsis, "测试需触发省略号");
        let origin = single_line_x(MIN_WIDTH, fit.font, fit.total_width);
        assert!(
            left <= origin && right >= origin + fit.total_width.round() as i32,
            "省略号横向范围不足: [{left}, {right}) origin={origin} width={}",
            fit.total_width
        );
    }

    #[test]
    fn alternate_partial_matches_full_at_48px_transparent() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let _config = BenchConfigGuard::new(48, 0);
        let _passthrough = PassthroughGuard::set(false);
        let text = "夜色渐浓灯火";
        let next = "晚风轻拂旧日";
        let substeps = [0.0f32, 0.34, 0.67, 0.97, 1.0];

        for active_slot in [OsdSlot::First, OsdSlot::Second] {
            let mut renderer = Renderer::new(WIDTH, HEIGHT);
            let mut frame = crate::OsdFrame {
                first: split_line(next, 0),
                second: Some(split_line(next, 0)),
                active_slot,
                ..crate::OsdFrame::default()
            };
            renderer.render(&frame, false);

            let chars = text.chars().count();
            for filled in 0..=chars {
                let steps: &[f32] = if filled == chars { &[0.0] } else { &substeps };
                for &partial in steps {
                    set_active_progress(&mut frame, text, filled, partial);
                    let band = renderer
                        .paint_key(&frame, false)
                        .active_ink_band()
                        .unwrap_or_else(|| {
                            panic!("slot={active_slot:?} filled={filled} partial={partial} 应能计算墨迹条带")
                        });
                    assert_partial_matches_full(
                        &mut renderer,
                        &frame,
                        Some(band),
                        &format!(
                            "slot={active_slot:?} filled={filled} partial={partial} band={band:?}"
                        ),
                    );
                }
            }
        }
    }

    #[test]
    fn single_line_partial_matches_full_while_progressing() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(1);
        let _config = BenchConfigGuard::new(48, 0);
        let _passthrough = PassthroughGuard::set(false);
        let text = "夜色渐浓灯火";
        let substeps = [0.0f32, 0.34, 0.67, 0.97, 1.0];
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let mut frame = crate::OsdFrame {
            first: split_line(text, 0),
            second: None,
            active_slot: OsdSlot::First,
            ..crate::OsdFrame::default()
        };
        renderer.render(&frame, false);

        let chars = text.chars().count();
        for filled in 0..=chars {
            let steps: &[f32] = if filled == chars { &[0.0] } else { &substeps };
            for &partial in steps {
                set_active_progress(&mut frame, text, filled, partial);
                let band = renderer
                    .paint_key(&frame, false)
                    .active_ink_band()
                    .unwrap_or_else(|| {
                        panic!("filled={filled} partial={partial} 应能计算墨迹条带")
                    });
                assert_partial_matches_full(
                    &mut renderer,
                    &frame,
                    Some(band),
                    &format!("filled={filled} partial={partial} band={band:?}"),
                );
            }
        }
    }

    #[test]
    fn partial_really_keeps_pixels_outside_the_clear_band() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let _config = BenchConfigGuard::new(48, 0);
        let _passthrough = PassthroughGuard::set(false);
        let text = "夜色渐浓灯火";
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let mut frame = crate::OsdFrame {
            first: split_line(text, 0),
            second: Some(split_line("晚风轻拂旧日", 0)),
            active_slot: OsdSlot::First,
            ..crate::OsdFrame::default()
        };
        renderer.render(&frame, false);
        set_active_progress(&mut frame, text, 3, 0.5);
        let (top, height) = renderer
            .paint_key(&frame, false)
            .active_ink_band()
            .expect("应有活跃行墨迹条带");
        assert!(
            top > 0 || CARD_Y + top + height < CARD_Y + CARD_HEIGHT,
            "测试需要条带小于整卡: {top} {height}"
        );

        // 条带外写入哨兵；若 render_with_partial 偷偷整卡 copy_from_slice(base)，
        // 这些像素会被覆盖，测试立即失败。
        let row_bytes = WIDTH as usize * 4;
        let band_top = CARD_Y + top;
        let band_bottom = band_top + height;
        for y in 0..HEIGHT as i32 {
            if y >= band_top && y < band_bottom {
                continue;
            }
            let start = y as usize * row_bytes;
            renderer.canvas[start..start + row_bytes].fill(0x5A);
        }

        let output = renderer
            .render_with_partial(&frame, false, Some((top, height)))
            .to_vec();
        for y in 0..HEIGHT as i32 {
            if y >= band_top && y < band_bottom {
                continue;
            }
            let start = y as usize * row_bytes;
            assert!(
                output[start..start + row_bytes]
                    .iter()
                    .all(|&byte| byte == 0x5A),
                "条带外第 {y} 行被部分重绘覆盖"
            );
        }
    }

    #[test]
    fn partial_matches_full_with_guide_hover() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let _config = BenchConfigGuard::new(48, 0);
        let _guide = TransparentGuideGuard::set(true);
        let _passthrough = PassthroughGuard::set(false);
        let text = "夜色渐浓灯火";
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let mut frame = crate::OsdFrame {
            first: split_line(text, 0),
            second: Some(split_line("晚风轻拂旧日", 0)),
            active_slot: OsdSlot::First,
            ..crate::OsdFrame::default()
        };
        renderer.render(&frame, true);
        set_active_progress(&mut frame, text, 3, 0.5);
        let band = renderer
            .paint_key(&frame, true)
            .active_ink_band()
            .expect("应有活跃行墨迹条带");
        let partial = renderer
            .render_with_partial(&frame, true, Some(band))
            .to_vec();
        let full = renderer.render(&frame, true).to_vec();
        assert_eq!(partial, full, "guide hover 下部分重绘必须保留辅助虚线");
    }

    #[test]
    fn partial_matches_full_at_min_width_with_ellipsis() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let _config = BenchConfigGuard::new(48, 0);
        let _passthrough = PassthroughGuard::set(false);
        let text = "极长的歌词".repeat(30);
        let mut renderer = Renderer::new(MIN_WIDTH, HEIGHT);
        let mut frame = crate::OsdFrame {
            first: split_line("上一行歌词", 0),
            second: Some(split_line(&text, 0)),
            active_slot: OsdSlot::Second,
            ..crate::OsdFrame::default()
        };
        renderer.render(&frame, false);
        set_active_progress(&mut frame, &text, 3, 0.97);
        let key = renderer.paint_key(&frame, false);
        let band = key.active_ink_band().expect("应有活跃行墨迹条带");
        assert!(
            key.lines[1].as_ref().is_some_and(|line| line.ellipsis),
            "最小窗口下的长活跃行必须触发省略号"
        );
        let partial = renderer
            .render_with_partial(&frame, false, Some(band))
            .to_vec();
        let full = renderer.render(&frame, false).to_vec();
        let (partial_pixels, _) = partial.as_chunks::<4>();
        let (full_pixels, _) = full.as_chunks::<4>();
        if let Some(index) = partial_pixels
            .iter()
            .zip(full_pixels)
            .position(|(a, b)| a != b)
        {
            let x = index % MIN_WIDTH as usize;
            let y = index / MIN_WIDTH as usize;
            panic!(
                "最小窗口省略号场景不一致: first diff pixel=({x},{y}) partial={:?} full={:?} band={band:?}",
                partial_pixels[index],
                full_pixels[index]
            );
        }
    }

    #[test]
    fn second_active_partial_keeps_first_line_pixels() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let _config = BenchConfigGuard::new(48, 0);
        let _passthrough = PassthroughGuard::set(false);
        let first_text = "夜色渐浓";
        let second_text = "晚风轻拂旧日旋律";
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let mut frame = crate::OsdFrame {
            first: split_line(first_text, first_text.len()),
            second: Some(split_line(second_text, 0)),
            active_slot: OsdSlot::Second,
            ..crate::OsdFrame::default()
        };
        let before = renderer.render(&frame, false).to_vec();
        let row_bytes = WIDTH as usize * 4;
        let half = CARD_HEIGHT / 2;
        let first_line_end = (CARD_Y + half) as usize * row_bytes;
        assert!(
            before[..first_line_end]
                .iter()
                .skip(3)
                .step_by(4)
                .any(|&alpha| alpha > 0),
            "测试需要第一行墨迹"
        );

        set_active_progress(&mut frame, second_text, 3, 0.5);
        let band = renderer
            .paint_key(&frame, false)
            .active_ink_band()
            .expect("第二行应有墨迹条带");
        let after = renderer
            .render_with_partial(&frame, false, Some(band))
            .to_vec();
        assert_eq!(
            &before[..first_line_end],
            &after[..first_line_end],
            "第二行推进不应清掉上半区的第一行像素"
        );
        // 上传半区在行间留白处重叠 4px，这段也必须保持原样。
        let overlap_start = (CARD_Y + half - 4) as usize * row_bytes;
        assert_eq!(
            &before[overlap_start..first_line_end],
            &after[overlap_start..first_line_end],
            "active_half 的 4px 重叠区不应被清掉"
        );
    }

    #[test]
    fn partial_falls_back_for_hint_scroll_offset_and_outgoing() {
        let _lock = lock_display_mode();
        let _config = BenchConfigGuard::new(48, 0);
        let _passthrough = PassthroughGuard::set(false);
        let band = Some((40, 40));

        // 占位提示。
        {
            let _mode = DisplayModeGuard::set(0);
            let mut renderer = Renderer::new(WIDTH, HEIGHT);
            let frame = crate::OsdFrame::placeholder("正在加载歌曲");
            renderer.render(&frame, false);
            assert_partial_matches_full(&mut renderer, &frame, band, "centered hint");
        }

        // 滚动双行。
        {
            let _mode = DisplayModeGuard::set_scroll();
            let mut renderer = Renderer::new(WIDTH, HEIGHT);
            let frame = crate::OsdFrame {
                scroll_two_line: Some(crate::ScrollTwoLineView {
                    active: crate::OsdLine {
                        current: "国".to_string(),
                        pending: "国国".to_string(),
                        partial: 0.5,
                    },
                    next: Some("下一行歌词".to_string()),
                    active_index: 1,
                    active_time: std::time::Duration::ZERO,
                }),
                ..crate::OsdFrame::default()
            };
            renderer.render(&frame, false);
            assert_partial_matches_full(&mut renderer, &frame, band, "scroll two line");
        }

        // 非零换行偏移：直接走私有入口。
        {
            let _mode = DisplayModeGuard::set(0);
            let mut renderer = Renderer::new(WIDTH, HEIGHT);
            let frame = crate::OsdFrame {
                first: split_line("夜色渐浓", 3),
                second: Some(split_line("晚风轻拂", 0)),
                active_slot: OsdSlot::First,
                ..crate::OsdFrame::default()
            };
            let full = render_into_pixels(&mut renderer, &frame, 12.0, None, 1.0, None);
            let partial = render_into_pixels(&mut renderer, &frame, 12.0, None, 1.0, band);
            assert_eq!(partial, full, "offset fallback");
        }

        // 无效 / 空条带同样回退完整渲染。
        {
            let _mode = DisplayModeGuard::set(0);
            let mut renderer = Renderer::new(WIDTH, HEIGHT);
            let frame = crate::OsdFrame {
                first: split_line("夜色渐浓", 3),
                second: Some(split_line("晚风轻拂", 0)),
                active_slot: OsdSlot::First,
                ..crate::OsdFrame::default()
            };
            let full = render_into_pixels(&mut renderer, &frame, 0.0, None, 1.0, None);
            for invalid in [
                Some((0, 0)),
                Some((-1, 10)),
                Some((CARD_HEIGHT, 4)),
                Some((0, -1)),
            ] {
                let partial = render_into_pixels(&mut renderer, &frame, 0.0, None, 1.0, invalid);
                assert_eq!(partial, full, "invalid band {invalid:?} fallback");
            }
        }

        // 正在滑出的旧行：滚动样式下才会真正绘制，仍必须完整回退。
        {
            let _mode = DisplayModeGuard::set_scroll();
            let mut renderer = Renderer::new(WIDTH, HEIGHT);
            let frame = crate::OsdFrame {
                scroll_two_line: Some(crate::ScrollTwoLineView {
                    active: crate::OsdLine {
                        current: "国".to_string(),
                        pending: "国国".to_string(),
                        partial: 0.5,
                    },
                    next: Some("下一行歌词".to_string()),
                    active_index: 1,
                    active_time: std::time::Duration::ZERO,
                }),
                ..crate::OsdFrame::default()
            };
            let outgoing = || OutgoingLine {
                text: "旧行歌词",
                slot: -1,
                font: 48.0,
                active: true,
                alpha: 0.5,
            };
            let full = render_into_pixels(&mut renderer, &frame, 0.0, Some(outgoing()), 1.0, None);
            let partial =
                render_into_pixels(&mut renderer, &frame, 0.0, Some(outgoing()), 1.0, band);
            assert_eq!(partial, full, "outgoing fallback");
        }
    }

    #[test]
    fn passthrough_grip_intersection_falls_back_to_full() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let _config = BenchConfigGuard::new(48, 0);
        let _passthrough = PassthroughGuard::set(true);
        let text = "夜色渐浓灯火";

        // 上把手 + 第一槽位活跃；下把手 + 第二槽位活跃。
        for (active_slot, grip_at_bottom) in [(OsdSlot::First, false), (OsdSlot::Second, true)] {
            let mut renderer = Renderer::new(WIDTH, HEIGHT);
            renderer.set_grip_at_bottom(grip_at_bottom);
            let mut frame = crate::OsdFrame {
                first: split_line("晚风轻拂旧日", 0),
                second: Some(split_line("晚风轻拂旧日", 0)),
                active_slot,
                ..crate::OsdFrame::default()
            };
            renderer.render(&frame, false);
            set_active_progress(&mut frame, text, 3, 0.5);
            let band = renderer
                .paint_key(&frame, false)
                .active_ink_band()
                .expect("应有墨迹条带");
            let grip = grip_rect(WIDTH, CARD_HEIGHT, grip_at_bottom);
            let band_top = CARD_Y + band.0;
            let band_bottom = band_top + band.1;
            let grip_top = grip.y as i32;
            let grip_bottom = grip_top + grip.height as i32;
            assert!(
                grip_top < band_bottom && grip_bottom > band_top,
                "测试需要条带与把手相交: slot={active_slot:?} band={band:?} grip={:?}",
                (grip_top, grip_bottom)
            );
            assert_partial_matches_full(
                &mut renderer,
                &frame,
                Some(band),
                &format!("passthrough grip slot={active_slot:?}"),
            );
        }
    }

    #[test]
    fn half_upload_requires_only_progress_to_change() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let mut frame = crate::OsdFrame {
            first: crate::OsdLine {
                current: "国".to_string(),
                pending: "国国".to_string(),
                partial: 0.0,
            },
            second: Some(crate::OsdLine {
                current: String::new(),
                pending: "下一行".to_string(),
                partial: 0.0,
            }),
            active_slot: crate::OsdSlot::First,
            ..crate::OsdFrame::default()
        };
        let previous = renderer.paint_key(&frame, false);
        assert_eq!(previous.active_half(), Some((0, CARD_HEIGHT / 2 + 4)));

        // 只有活跃行推进 → 可以只传活跃半区。
        frame.first.current = "国国".to_string();
        frame.first.pending = "国".to_string();
        frame.first.partial = 0.4;
        let current = renderer.paint_key(&frame, false);
        assert!(current.only_active_line_changed(&previous));

        // 非活跃行文本变化 → 必须整卡。
        let mut changed_next = frame.clone();
        changed_next.second.as_mut().unwrap().pending = "另一行".to_string();
        let next_key = renderer.paint_key(&changed_next, false);
        assert!(!next_key.only_active_line_changed(&current));

        // 非活跃行只有进度推进（文本不变）→ 像素不变，仍只更新活跃行。
        let mut progressed_next = frame.clone();
        progressed_next.second.as_mut().unwrap().current = "下".to_string();
        progressed_next.second.as_mut().unwrap().pending = "一行".to_string();
        progressed_next.second.as_mut().unwrap().partial = 0.3;
        let progressed_key = renderer.paint_key(&progressed_next, false);
        assert!(progressed_key.only_active_line_changed(&current));

        // 活跃行整行文本变化 → 必须整卡。
        let mut changed_active = frame.clone();
        changed_active.first.pending.push('国');
        let active_key = renderer.paint_key(&changed_active, false);
        assert!(!active_key.only_active_line_changed(&current));

        // 全局输入变化（hover）→ 必须整卡。
        let hovered = renderer.paint_key(&frame, true);
        assert!(!hovered.only_active_line_changed(&current));
    }

    #[test]
    fn untruncated_progress_is_unchanged() {
        let fit = FittedLine {
            font: 28.0,
            cut: 12,
            visible_width: 100.0,
            ellipsis_width: 0.0,
            total_width: 100.0,
            ellipsis: false,
        };
        let line = crate::OsdLine {
            current: "国国国国".to_string(),
            pending: String::new(),
            partial: 0.6,
        };
        let (current_len, partial) = line_progress(&line, &fit);
        assert_eq!(current_len, line.current.len());
        assert_eq!(partial, 0.6);
    }

    /// 基准用配置：显式固定字号 / 透明度，退出时恢复原值。
    ///
    /// 渲染成本对字号与「完全透明→双层阴影」非常敏感，不固定配置就
    /// 无法比较前后结果。恢复时也一并写回，不污染用户配置。
    struct BenchConfigGuard {
        font: u8,
        opacity: u8,
    }

    impl BenchConfigGuard {
        fn new(font: u8, opacity: u8) -> Self {
            let guard = Self {
                font: config::font_size() as u8,
                opacity: config::opacity(),
            };
            config::set_font_size(font);
            config::set_opacity(opacity);
            guard
        }
    }

    impl Drop for BenchConfigGuard {
        fn drop(&mut self) {
            config::set_font_size(self.font);
            config::set_opacity(self.opacity);
        }
    }

    /// 基准：空帧（只复制静态底图，不绘制文字）。
    #[test]
    #[ignore = "performance benchmark"]
    fn bench_render_empty_frame() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let _config = BenchConfigGuard::new(48, 0);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let frame = crate::OsdFrame::default();
        for _ in 0..200 {
            renderer.render(&frame, false);
        }
        const FRAMES: u32 = 2_000;
        let start = std::time::Instant::now();
        for _ in 0..FRAMES {
            renderer.render(&frame, false);
        }
        println!("render empty frame: {:?}/frame", start.elapsed() / FRAMES);
    }

    /// 基准：布局缓存命中时的单行排版开销。
    #[test]
    #[ignore = "performance benchmark"]
    fn bench_layout_cache_hit() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let line = super::super::OsdLine {
            current: "夜色渐浓".to_string(),
            pending: "灯火映出谁的侧脸".to_string(),
            partial: 0.5,
        };
        for _ in 0..100 {
            renderer.layout_line(&line, 28.0);
        }
        const ROUNDS: u32 = 100_000;
        let start = std::time::Instant::now();
        let mut sum = 0.0f32;
        for _ in 0..ROUNDS {
            if let Some(layout) = renderer.layout_line(&line, 28.0) {
                sum += layout.width;
            }
        }
        println!(
            "layout cache hit: {:?}/call (checksum {sum})",
            start.elapsed() / ROUNDS
        );
    }

    /// 基准：真实主循环的稳态去重效果（60fps，逐字推进）。
    ///
    /// 输出每帧平均耗时与真正渲染的帧占比；跳过帧只剩投影与指纹比较。
    #[test]
    #[ignore = "performance benchmark"]
    fn bench_steady_loop_with_dedupe() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let text = "夜色渐浓灯火映出谁的侧脸";
        let chars: Vec<char> = text.chars().collect();
        for (font, opacity, frames_per_char) in [(48u8, 0u8, 60u32), (48, 85, 60), (28, 85, 30)] {
            let _config = BenchConfigGuard::new(font, opacity);
            let mut renderer = Renderer::new(WIDTH, HEIGHT);
            let mut frame = crate::OsdFrame {
                first: crate::OsdLine::default(),
                second: Some(crate::OsdLine {
                    current: "下一行歌词内容".to_string(),
                    pending: String::new(),
                    partial: 0.0,
                }),
                active_slot: crate::OsdSlot::First,
                playing: true,
                centered_hint: false,
                scroll_two_line: None,
            };
            let total = frames_per_char * chars.len() as u32;
            let mut last: Option<PaintKey> = None;
            let mut rendered = 0u32;
            let start = std::time::Instant::now();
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
                if last.as_ref() != Some(&key) {
                    renderer.render(&frame, false);
                    last = Some(key);
                    rendered += 1;
                }
            }
            println!(
                "dedupe loop font={font} opacity={opacity}: {:?}/frame, rendered {rendered}/{total}",
                start.elapsed() / total
            );
        }
    }

    /// 基准：逐字推进时整帧渲染的每帧成本。
    ///
    /// 不参与常规测试，比较优化前后时手动运行：
    /// ```text
    /// cargo test -p reyalpcisum-desktop-lyrics --release -- \
    ///   --ignored --nocapture --test-threads=1 bench_
    /// ```
    #[test]
    #[ignore = "performance benchmark"]
    fn bench_render_progress_frames() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        // 与最初记录基线时的环境一致：48px + 完全透明（双层阴影）。
        let _config = BenchConfigGuard::new(48, 0);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let mut frame = crate::OsdFrame {
            first: crate::OsdLine {
                current: "夜色渐浓".to_string(),
                pending: "灯火映出谁的侧脸".to_string(),
                partial: 0.5,
            },
            second: Some(crate::OsdLine {
                current: "晚风轻拂".to_string(),
                pending: "旧日旋律还在耳边".to_string(),
                partial: 0.0,
            }),
            active_slot: crate::OsdSlot::First,
            playing: true,
            centered_hint: false,
            scroll_two_line: None,
        };
        let split = "夜色渐浓".len();
        for _ in 0..200 {
            renderer.render(&frame, false);
        }
        const FRAMES: u32 = 2_000;
        let start = std::time::Instant::now();
        for index in 0..FRAMES {
            let partial = (index % 250) as f32 / 250.0;
            frame.first.partial = partial;
            // 让边界也移动，模拟真实的逐字推进。
            let filled = (partial * 4.0) as usize;
            let text = "夜色渐浓灯火映出谁的侧脸";
            let mut cut = split;
            for _ in 0..filled.min(4) {
                cut += text[cut..].chars().next().map_or(0, char::len_utf8);
            }
            frame.first.current = text[..cut].to_string();
            frame.first.pending = text[cut..].to_string();
            renderer.render(&frame, false);
        }
        let per_frame = start.elapsed() / FRAMES;
        println!("render steady frame: {per_frame:?}/frame ({FRAMES} frames)");
    }

    /// 基准：同一稳态帧的完整渲染 vs 活跃行墨迹条带部分渲染。
    #[test]
    #[ignore = "performance benchmark"]
    fn bench_partial_render_vs_full() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let _config = BenchConfigGuard::new(48, 0);
        let _passthrough = PassthroughGuard::set(false);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let frame = crate::OsdFrame {
            first: crate::OsdLine {
                current: "夜色渐浓灯火".to_string(),
                pending: "映出谁的侧脸".to_string(),
                partial: 0.5,
            },
            second: Some(crate::OsdLine {
                current: "晚风轻拂旧日".to_string(),
                pending: "旋律还在耳边".to_string(),
                partial: 0.0,
            }),
            active_slot: OsdSlot::First,
            ..crate::OsdFrame::default()
        };
        renderer.render(&frame, false);
        let band = renderer
            .paint_key(&frame, false)
            .active_ink_band()
            .expect("稳态交错双行应有墨迹条带");
        const FRAMES: u32 = 2_000;

        let start = std::time::Instant::now();
        for _ in 0..FRAMES {
            std::hint::black_box(renderer.render_with_partial(&frame, false, Some(band)));
        }
        let partial = start.elapsed() / FRAMES;

        let start = std::time::Instant::now();
        for _ in 0..FRAMES {
            std::hint::black_box(renderer.render(&frame, false));
        }
        let full = start.elapsed() / FRAMES;
        println!(
            "render steady frame: partial={partial:?}/frame band={band:?}, full={full:?}/frame"
        );
    }

    /// 基准：换行瞬间（布局缓存必然 miss）的整帧渲染成本。
    #[test]
    #[ignore = "performance benchmark"]
    fn bench_render_line_change() {
        let _lock = lock_display_mode();
        let _guard = DisplayModeGuard::set(0);
        let _config = BenchConfigGuard::new(48, 0);
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let lines = [
            "夜色渐浓灯火映出谁的侧脸",
            "晚风轻拂旧日旋律还在耳边",
            "时间停在那一刻没有走远",
            "我们却已走向不同的明天",
        ];
        let frame = |index: usize| crate::OsdFrame {
            first: crate::OsdLine {
                current: lines[index % lines.len()].to_string(),
                pending: String::new(),
                partial: 0.0,
            },
            second: Some(crate::OsdLine {
                current: lines[(index + 1) % lines.len()].to_string(),
                pending: String::new(),
                partial: 0.0,
            }),
            active_slot: crate::OsdSlot::First,
            playing: true,
            centered_hint: false,
            scroll_two_line: None,
        };
        for index in 0..50 {
            renderer.render(&frame(index), false);
        }
        const FRAMES: u32 = 1_000;
        let start = std::time::Instant::now();
        for index in 0..FRAMES as usize {
            renderer.render(&frame(index), false);
        }
        let per_frame = start.elapsed() / FRAMES;
        println!("render line change: {per_frame:?}/frame ({FRAMES} frames)");
    }
}
