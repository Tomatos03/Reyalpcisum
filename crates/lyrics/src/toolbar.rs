//! 自适应居中悬浮胶囊：几何计算、弹性动画与 ARGB 绘制。
//!
//! 工具栏是独立的 ARGB32 override-redirect 窗口，Z-Order 高于歌词卡片。视觉
//! 遵循 Apple Style：Apple 灰胶囊、黑白灰 + 蓝色点缀、大留白、柔和阴影、圆角。
//! 入场时 Y 位移与 opacity 共用 cubic-bezier(0.34, 1.56, 0.64, 1) 弹性曲线。

use std::time::Duration;

use cosmic_text::{Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache};

use crate::{
    config, icons,
    render::{blend, fill_rounded_rect_aa, PixelRect, ToolbarButton, ToolbarHit, CARD_Y},
    OsdFrame,
};

/// 胶囊左右内边距（留白）。
const PAD_X: i32 = 18;
/// 胶囊上下内边距。
const PAD_Y: i32 = 9;
/// 单个按钮的边长。
const ACTION: i32 = 36;
/// 相邻按钮间距：比按钮间距更宽松，避免拥挤。
const GAP: i32 = 12;
/// 胶囊底边与歌词卡片顶边的距离。
const GAP_ABOVE: i32 = 14;
const ICON: u32 = 18;
/// 窗口顶部预留给 tooltip 的空间：提示框位于按钮正上方。
const TOOLTIP_TOP: i32 = 38;
/// 胶囊下方预留的柔和阴影空间。
const SHADOW_PAD: i32 = 10;

const REVEAL_MS: u64 = 320;
const HIDE_MS: u64 = 220;
/// 鼠标移出后的宽限时间：期间重新进入任一窗口都会取消隐藏。
pub const LEAVE_GRACE: Duration = Duration::from_millis(200);

/// 单色配色：激活态用主题前景色 + 实心图标，未激活用灰色描边图标。
/// 背景与歌词卡片共用 tint，跟随明暗主题，保持克制的单色视觉。
const INK_DARK: &str = "#f5f5f7";
const INK_LIGHT: &str = "#1d1d1f";
const MUTED_DARK: &str = "#98989e";
const MUTED_LIGHT: &str = "#6e6e73";

fn ink() -> &'static str {
    if config::resolved_dark() {
        INK_DARK
    } else {
        INK_LIGHT
    }
}
fn muted() -> &'static str {
    if config::resolved_dark() {
        MUTED_DARK
    } else {
        MUTED_LIGHT
    }
}
fn outline_color(alpha: u8) -> Color {
    if config::resolved_dark() {
        Color::rgba(0xFF, 0xFF, 0xFF, alpha)
    } else {
        Color::rgba(0x1D, 0x1D, 0x1F, alpha)
    }
}

const BUTTONS: [ToolbarButton; 8] = [
    ToolbarButton::Prev,
    ToolbarButton::PlayPause,
    ToolbarButton::Next,
    ToolbarButton::Like,
    ToolbarButton::Lock,
    ToolbarButton::Through,
    ToolbarButton::Settings,
    ToolbarButton::Close,
];

/// W = Padding_left + Padding_right + n × ButtonWidth + (n-1) × Gap
pub fn width() -> u16 {
    let n = BUTTONS.len() as i32;
    (2 * PAD_X + n * ACTION + (n - 1) * GAP) as u16
}

pub fn capsule_height() -> u16 {
    (ACTION + 2 * PAD_Y) as u16
}

pub fn window_height() -> u16 {
    (TOOLTIP_TOP + ACTION + 2 * PAD_Y + SHADOW_PAD) as u16
}

/// 按钮命中区，坐标相对于工具栏窗口左上角。
pub fn hits() -> Vec<ToolbarHit> {
    let mut x = PAD_X;
    let mut result = Vec::with_capacity(BUTTONS.len());
    for button in BUTTONS {
        result.push(ToolbarHit {
            button,
            x: x as i16,
            y: (TOOLTIP_TOP + PAD_Y) as i16,
            width: ACTION as u16,
            height: ACTION as u16,
        });
        x += ACTION + GAP;
    }
    result
}

pub fn capsule_rect() -> PixelRect {
    PixelRect {
        x: 0,
        y: TOOLTIP_TOP as i16,
        width: width(),
        height: capsule_height(),
    }
}

/// 水平居中、垂直置于卡片正上方。窗口顶部含 tooltip 空间，因此整体上移，
/// 使胶囊屏幕位置与「窗口顶部即胶囊顶部」时完全一致。
/// X = X_lyrics + (W_lyrics - W_toolbar)/2
pub fn geometry(lyrics_x: i32, lyrics_y: i32, lyrics_width: u16) -> (i32, i32) {
    let x = lyrics_x + (lyrics_width as i32 - width() as i32) / 2;
    let card_top = lyrics_y + CARD_Y;
    let y = card_top - GAP_ABOVE - capsule_height() as i32 - TOOLTIP_TOP;
    (x, y)
}

/// 入场起点：就在目标位置上方 10px，随后轻微下滑淡入。
/// 不再从歌词卡片内部弹出，避免「崩出来」的突兀感。
pub fn hidden_y(lyrics_y: i32) -> i32 {
    lyrics_y + CARD_Y - GAP_ABOVE - capsule_height() as i32 - TOOLTIP_TOP - 10
}

/// 柔和的减速曲线 cubic-bezier(0.25, 1, 0.5, 1)，无超调、无回弹，
/// 避免动画末端抖动。
pub fn spring(t: f32) -> f32 {
    cubic_bezier(t, 0.25, 1.0, 0.5, 1.0)
}

fn bezier(u: f32, first: f32, second: f32) -> f32 {
    let v = 1.0 - u;
    3.0 * v * v * u * first + 3.0 * v * u * u * second + u * u * u
}

fn bezier_slope(u: f32, first: f32, second: f32) -> f32 {
    let v = 1.0 - u;
    3.0 * v * v * first + 6.0 * v * u * (second - first) + 3.0 * u * u * (1.0 - second)
}

fn cubic_bezier(t: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let mut u = t;
    for _ in 0..8 {
        let error = bezier(u, x1, x2) - t;
        if error.abs() < 1e-6 {
            break;
        }
        let slope = bezier_slope(u, x1, x2);
        if slope.abs() < 1e-6 {
            break;
        }
        u = (u - error / slope).clamp(0.0, 1.0);
    }
    bezier(u, y1, y2)
}

/// 显示/隐藏的统一进度。Y 位移与 opacity 共用同一条曲线，保证同步。
pub struct Reveal {
    value: f32,
    from: f32,
    to: f32,
    elapsed: Duration,
    duration: Duration,
}

impl Reveal {
    pub fn new() -> Self {
        Self {
            value: 0.0,
            from: 0.0,
            to: 0.0,
            elapsed: Duration::ZERO,
            duration: Duration::from_millis(REVEAL_MS),
        }
    }

    pub fn value(&self) -> f32 {
        self.value
    }

    pub fn set_target(&mut self, target: f32) {
        let target = target.clamp(0.0, 1.0);
        if (self.to - target).abs() < 0.001 {
            return;
        }
        self.from = self.value;
        self.to = target;
        self.elapsed = Duration::ZERO;
        self.duration = Duration::from_millis(if target > self.from {
            REVEAL_MS
        } else {
            HIDE_MS
        });
    }

    /// 返回 true 表示本帧进度发生变化，需要移动窗口并重绘。
    pub fn tick(&mut self, delta: Duration) -> bool {
        if self.value == self.to {
            return false;
        }
        self.elapsed = (self.elapsed + delta).min(self.duration);
        let ratio = self.elapsed.as_secs_f32() / self.duration.as_secs_f32();
        let eased = spring(ratio.min(1.0));
        self.value = (self.from + (self.to - self.from) * eased).clamp(0.0, 1.0);
        if ratio >= 1.0 {
            self.value = self.to;
        }
        true
    }
}

pub struct ToolbarRenderer {
    font_system: FontSystem,
    cache: SwashCache,
    buffer: Buffer,
    /// 静态图层：阴影 + 与歌词卡片同配色的胶囊 + 分隔线。
    base: Vec<u8>,
    /// 复用的输出缓冲：动画期间零分配。
    scratch: Vec<u8>,
    /// (background opacity, transparent mode) 变化时重建静态图层。
    base_key: (u8, bool, bool),
}

impl ToolbarRenderer {
    pub fn new() -> Self {
        let mut font_system = FontSystem::new();
        let buffer = Buffer::new(&mut font_system, Metrics::new(11.0, 15.0));
        let size = width() as usize * window_height() as usize * 4;
        let mut renderer = Self {
            font_system,
            cache: SwashCache::new(),
            buffer,
            base: vec![0u8; size],
            scratch: vec![0u8; size],
            base_key: (u8::MAX, false, false),
        };
        renderer.rebuild_base();
        renderer
    }

    /// 背景完全复用歌词卡片的配色规则：同一 tint、同一 opacity、同一透明模式。
    fn rebuild_base(&mut self) {
        let no_bg = config::no_background();
        let opacity = if no_bg { 0 } else { config::opacity() };
        let dark = config::resolved_dark();
        let width = width();
        let height = window_height();
        let capsule = capsule_height() as i32;
        let radius = capsule / 2;
        let base = &mut self.base;
        base.fill(0);

        if !no_bg {
            // 单层 tint 底色，与歌词卡片共用同一主题配色。
            let (r, g, b) = config::background_tint();
            let alpha = ((opacity as u32 * 255) / 100).min(255) as u8;
            fill_rounded_rect_aa(
                base,
                width,
                height,
                0,
                TOOLTIP_TOP,
                width as i32,
                capsule,
                radius,
                Color::rgba(r, g, b, alpha),
            );
        } else {
            // 透明模式：极淡底色 + 细轮廓标出热区（与卡片 hover 一致）。
            fill_rounded_rect_aa(
                base,
                width,
                height,
                0,
                TOOLTIP_TOP,
                width as i32,
                capsule,
                radius,
                outline_color(10),
            );
            fill_rounded_rect_aa(
                base,
                width,
                height,
                0,
                TOOLTIP_TOP,
                width as i32,
                1,
                0,
                outline_color(30),
            );
            fill_rounded_rect_aa(
                base,
                width,
                height,
                0,
                TOOLTIP_TOP + capsule - 1,
                width as i32,
                1,
                0,
                outline_color(30),
            );
            fill_rounded_rect_aa(
                base,
                width,
                height,
                0,
                TOOLTIP_TOP,
                1,
                capsule,
                0,
                outline_color(30),
            );
            fill_rounded_rect_aa(
                base,
                width,
                height,
                width as i32 - 1,
                TOOLTIP_TOP,
                1,
                capsule,
                0,
                outline_color(30),
            );
        }

        let hits = hits();
        let mid = (hits[2].x + hits[2].width as i16 / 2 + hits[3].x) / 2;
        fill_rounded_rect_aa(
            base,
            width,
            height,
            mid as i32,
            TOOLTIP_TOP + PAD_Y + 8,
            1,
            ACTION - 16,
            0,
            outline_color(40),
        );

        self.base_key = (opacity, no_bg, dark);
    }

    /// 生成满不透明度的 ARGB 帧缓冲。整体淡入淡出交给 XRender 遮罩完成，
    /// 因此动画期间不需要重绘图标，也不需要上传大块像素。
    pub fn render(
        &mut self,
        frame: &OsdFrame,
        hovered: Option<ToolbarButton>,
        pressed: Option<ToolbarButton>,
    ) -> &[u8] {
        let no_bg = config::no_background();
        let theme_opacity = if no_bg { 0 } else { config::opacity() };
        let dark = config::resolved_dark();
        if self.base_key != (theme_opacity, no_bg, dark) {
            self.rebuild_base();
        }
        let ink = ink();
        let muted = muted();
        let width = width();
        let height = window_height();
        self.scratch.copy_from_slice(&self.base);
        let alpha = 1.0f32;

        for hit in &hits() {
            let (name, color) = match hit.button {
                ToolbarButton::Prev => ("prev", ink),
                ToolbarButton::PlayPause => {
                    if frame.playing {
                        ("pause", ink)
                    } else {
                        ("play", ink)
                    }
                }
                ToolbarButton::Next => ("next", ink),
                ToolbarButton::Like => {
                    if config::liked() {
                        ("liked", ink)
                    } else {
                        ("like", muted)
                    }
                }
                ToolbarButton::Lock => {
                    if config::locked() {
                        ("lock", ink)
                    } else {
                        ("unlock", muted)
                    }
                }
                ToolbarButton::Through => {
                    if config::passthrough() {
                        ("through", ink)
                    } else {
                        ("through", muted)
                    }
                }
                ToolbarButton::Settings => ("settings", muted),
                ToolbarButton::Close => ("close", ink),
            };

            // 悬停 / 按压只改变底色：图标始终按原始栅格绘制，不做逐帧缩放，
            // 避免最近邻重采样在 hover 过程中产生像素跳动。
            if hovered == Some(hit.button) {
                let alpha_circle = if pressed == Some(hit.button) { 62 } else { 38 };
                fill_rounded_rect_aa(
                    &mut self.scratch,
                    width,
                    height,
                    hit.x as i32,
                    hit.y as i32,
                    hit.width as i32,
                    hit.height as i32,
                    hit.width as i32 / 2,
                    outline_color(alpha_circle),
                );
            }

            let inset = (ACTION - ICON as i32) / 2;
            draw_icon_scaled(
                &mut self.scratch,
                width,
                name,
                color,
                hit.x as i32 + inset,
                hit.y as i32 + inset,
                alpha,
                ICON,
                1.0,
            );
        }

        // 标准 tooltip：位于按钮正上方、与胶囊留 6px 间距。它完全落在窗口
        // 顶部的预留区内，既不会压到歌词卡片，也不会与胶囊形状粘连。
        if let Some(button) = hovered {
            let label = button.tooltip(frame.playing);
            let label_width = measure_label(&mut self.font_system, &mut self.buffer, label) as i32;
            let box_width = label_width + 20;
            let box_height = 30;
            let center = hit_center(button);
            let x = (center - box_width / 2).clamp(4, width as i32 - box_width - 4);
            let y = TOOLTIP_TOP - box_height;

            let (r, g, b) = config::background_tint();
            let fill_alpha = if config::no_background() {
                210
            } else {
                ((config::opacity() as u32 * 255) / 100).min(255) as u8
            };
            fill_rounded_rect_aa(
                &mut self.scratch,
                width,
                height,
                x,
                y,
                box_width,
                box_height,
                8,
                Color::rgba(r, g, b, fill_alpha),
            );
            draw_label(
                &mut self.font_system,
                &mut self.cache,
                &mut self.buffer,
                &mut self.scratch,
                label,
                x + 10,
                y + 10,
                alpha,
            );
        }

        &self.scratch
    }
}

/// 按 scale 缩放字形位图；scale>1 时以中心为锚点做轻微放大（悬停微放大）。
fn draw_icon_scaled(
    pixels: &mut [u8],
    width: u16,
    name: &str,
    color: &str,
    x: i32,
    y: i32,
    alpha: f32,
    size: u32,
    scale: f32,
) {
    let icon = icons::get(name, color, size);
    let source = size as i32;
    let target = (size as f32 * scale).round().max(1.0) as i32;
    let offset = (source - target) / 2;
    for row in 0..target {
        for col in 0..target {
            let sx = (col as f32 * source as f32 / target as f32) as i32;
            let sy = (row as f32 * source as f32 / target as f32) as i32;
            let index = ((sy * source + sx) * 4) as usize;
            let a = ((icon.pixels[index + 3] as f32) * alpha) as u8;
            if a == 0 {
                continue;
            }
            let px = x + offset + col;
            let py = y + offset + row;
            if px < 0 || py < 0 || px >= width as i32 || py >= window_height() as i32 {
                continue;
            }
            blend(
                pixels,
                width,
                px as usize,
                py as usize,
                icon.pixels[index],
                icon.pixels[index + 1],
                icon.pixels[index + 2],
                a,
            );
        }
    }
}

fn prepare(font_system: &mut FontSystem, buffer: &mut Buffer, text: &str) {
    buffer.set_metrics(Metrics::new(11.0, 15.0));
    buffer.set_size(Some(width() as f32), Some(window_height() as f32));
    let mut borrowed = buffer.borrow_with(font_system);
    borrowed.set_text(
        text,
        &Attrs::new().family(Family::Name("SF Pro Text")),
        Shaping::Advanced,
        None,
    );
    borrowed.shape_until_scroll(false);
}

fn measure_label(font_system: &mut FontSystem, buffer: &mut Buffer, text: &str) -> f32 {
    prepare(font_system, buffer, text);
    buffer
        .layout_runs()
        .flat_map(|run| run.glyphs.iter())
        .map(|glyph| glyph.w)
        .sum()
}

fn draw_label(
    font_system: &mut FontSystem,
    cache: &mut SwashCache,
    buffer: &mut Buffer,
    pixels: &mut [u8],
    text: &str,
    x: i32,
    y: i32,
    alpha: f32,
) {
    prepare(font_system, buffer, text);
    let (tr, tg, tb) = config::text_ink();
    let ink = Color::rgba(tr, tg, tb, 0xFF);
    for run in buffer.layout_runs() {
        for glyph in run.glyphs.iter() {
            let physical = glyph.physical((0.0, 0.0), 1.0);
            cache.with_pixels(font_system, physical.cache_key, ink, |gx, gy, pixel| {
                let px = x + physical.x as i32 + gx as i32;
                let py = y + physical.y as i32 + gy as i32;
                if px < 0 || py < 0 || px >= width() as i32 || py >= window_height() as i32 {
                    return;
                }
                let (r, g, b, a) = pixel.as_rgba_tuple();
                blend(
                    pixels,
                    width(),
                    px as usize,
                    py as usize,
                    r,
                    g,
                    b,
                    ((a as f32) * alpha) as u8,
                );
            });
        }
    }
}

fn hit_center(button: ToolbarButton) -> i32 {
    hits()
        .into_iter()
        .find(|hit| hit.button == button)
        .map(|hit| hit.x as i32 + hit.width as i32 / 2)
        .unwrap_or(width() as i32 / 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_follows_button_count_formula() {
        let expected = 2 * PAD_X + 8 * ACTION + 7 * GAP;
        assert_eq!(width() as i32, expected);
    }

    #[test]
    fn capsule_is_centered_above_lyrics() {
        let lyrics_width: i32 = 940;
        let (x, _) = geometry(100, 200, lyrics_width as u16);
        assert_eq!(x, 100 + (lyrics_width - width() as i32) / 2);
    }

    #[test]
    fn spring_is_smooth_without_overshoot() {
        assert!((spring(0.0) - 0.0).abs() < 1e-6);
        assert!((spring(1.0) - 1.0).abs() < 1e-6);
        let mut previous = 0.0f32;
        for i in 0..=100 {
            let value = spring(i as f32 / 100.0);
            assert!(value >= previous - 1e-6, "曲线必须单调");
            assert!(value <= 1.0 + 1e-6, "曲线不应超调");
            previous = value;
        }
    }

    #[test]
    fn hidden_position_is_above_target() {
        let lyrics_y = 300;
        let (_, target_y) = geometry(100, lyrics_y, 940);
        let hidden = hidden_y(lyrics_y);
        assert_eq!(hidden, target_y - 10, "入场起点应在目标上方 10px");
    }

    #[test]
    fn reveal_reaches_target() {
        let mut reveal = Reveal::new();
        reveal.set_target(1.0);
        for _ in 0..40 {
            reveal.tick(Duration::from_millis(16));
        }
        assert_eq!(reveal.value(), 1.0);
    }
}
