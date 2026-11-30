//! OSD 歌词卡片渲染：cosmic-text 字形 + X11 ARGB 像素缓冲。
//!
//! 本模块只负责「歌词卡片」这一层。悬浮工具栏是独立的 X11 窗口，几何与绘制
//! 在 `toolbar` 模块中完成；两层各自持有 ARGB32 像素缓冲，由合成器完成圆角与
//! 半透明混合。文字占用矩形用于 XShape input region 扣除，让文字区域保持穿透。

use cosmic_text::{Attrs, Buffer, Color, FontSystem, Metrics, Shaping, SwashCache};

use crate::config;

pub const WIDTH: u16 = 940;
pub const HEIGHT: u16 = 260;
pub const MIN_WIDTH: u16 = 360;
pub const PADDING: i32 = 24;
/// 歌词卡片在窗口内的顶部偏移：上方空间留给独立的工具栏窗口。
pub const CARD_Y: i32 = 100;
pub const CARD_HEIGHT: i32 = 140;
const CARD_RADIUS: i32 = 16;

const LINE_HEIGHT: f32 = 38.0;
const FONT_SIZE: f32 = 28.0;

/// 主题相关的文字/描边色，由 `config` 在渲染时解析。
fn ink_color(alpha: u8) -> Color {
    let (r, g, b) = config::text_ink();
    Color::rgba(r, g, b, alpha)
}

/// 透明模式下 hover 轮廓：亮色主题用近黑，暗色主题用近白。
fn outline_color(dark: bool, alpha: u8) -> Color {
    if dark {
        Color::rgba(0xFF, 0xFF, 0xFF, alpha)
    } else {
        Color::rgba(0x1D, 0x1D, 0x1F, alpha)
    }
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
    Like,
    Lock,
    Through,
    Settings,
    Close,
}

impl ToolbarButton {
    pub fn tooltip(self, playing: bool) -> &'static str {
        match self {
            Self::Prev => "上一首",
            Self::PlayPause => {
                if playing {
                    "暂停"
                } else {
                    "播放"
                }
            }
            Self::Next => "下一首",
            Self::Like => "收藏 / 取消收藏",
            Self::Lock => "锁定 / 解锁位置",
            Self::Through => "鼠标穿透",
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
pub fn ui_region(width: u16) -> PixelRect {
    PixelRect {
        x: PADDING as i16,
        y: CARD_Y as i16,
        width: (width as i32 - 2 * PADDING) as u16,
        height: CARD_HEIGHT as u16,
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
pub fn drag_handle_region(width: u16) -> PixelRect {
    PixelRect {
        x: PADDING as i16,
        y: (CARD_Y + CARD_HEIGHT - 30) as i16,
        width: (width / 6).min(120),
        height: 26,
    }
}

pub struct RenderOutput {
    pub pixels: Vec<u8>,
}

pub struct Renderer {
    font_system: FontSystem,
    cache: SwashCache,
    buffer: Buffer,
    width: u16,
    height: u16,
    /// 静态图层预先合成，渲染时只做一次 memcpy。
    base_idle: Vec<u8>,
    base_hover: Vec<u8>,
    base_key: (u8, bool, bool),
}

impl Renderer {
    pub fn new(width: u16, height: u16) -> Self {
        let mut font_system = FontSystem::new();
        let buffer = Buffer::new(&mut font_system, Metrics::new(FONT_SIZE, LINE_HEIGHT));
        let mut renderer = Self {
            font_system,
            cache: SwashCache::new(),
            buffer,
            width,
            height,
            base_idle: Vec::new(),
            base_hover: Vec::new(),
            base_key: (u8::MAX, false, false),
        };
        renderer.rebuild_bases();
        renderer
    }

    fn rebuild_bases(&mut self) {
        let no_bg = config::no_background();
        let opacity = if no_bg { 0 } else { config::opacity() };
        let dark = config::resolved_dark();
        let size = self.width as usize * self.height as usize * 4;
        let mut idle = vec![0u8; size];
        fill_card_background(&mut idle, self.width, self.height, opacity);

        let mut hovered = idle.clone();
        if no_bg {
            // 完全透明模式：hover 时给极淡底色 + 连续抗锯齿外边框，
            // 辅助用户在复杂壁纸上识别歌词 UI 区域；颜色随主题明暗切换。
            fill_rounded_rect(
                &mut hovered,
                self.width,
                self.height,
                PADDING,
                CARD_Y,
                self.width as i32 - 2 * PADDING,
                CARD_HEIGHT,
                CARD_RADIUS,
                outline_color(dark, 16),
            );
            stroke_rounded_rect_aa(
                &mut hovered,
                self.width,
                self.height,
                PADDING,
                CARD_Y,
                self.width as i32 - 2 * PADDING,
                CARD_HEIGHT,
                CARD_RADIUS,
                1,
                outline_color(dark, 88),
            );
        }

        self.base_idle = idle;
        self.base_hover = hovered;
        self.base_key = (opacity, no_bg, dark);
    }

    pub fn render(&mut self, frame: &super::OsdFrame, card_hover: bool) -> RenderOutput {
        let no_bg = config::no_background();
        let opacity = if no_bg { 0 } else { config::opacity() };
        let dark = config::resolved_dark();
        if self.base_key != (opacity, no_bg, dark) {
            self.rebuild_bases();
        }
        let base = if card_hover {
            &self.base_hover
        } else {
            &self.base_idle
        };
        let mut pixels = base.clone();

        let (cr, cg, cb) = config::color();
        let active = Color::rgba(cr, cg, cb, 0xFF);
        let font = config::font_size();

        let base_y = CARD_Y + 22;
        // 大字号下压缩行距，保证第二行始终留在卡片内。
        let line_step = ((font * 1.55) as i32).min(52);
        let first_width = self.measure_line_with(&frame.first, font) as i32;
        let second_width = frame
            .second
            .as_ref()
            .map(|line| self.measure_line_with(line, font) as i32)
            .unwrap_or(0);
        let max_width = first_width.max(second_width);
        let base_x = match config::alignment() {
            1 => PADDING + 8,
            2 => (self.width as i32 - PADDING - 8 - max_width).max(PADDING + 8),
            _ => ((self.width as i32 - max_width) / 2).max(PADDING + 8),
        };
        let single = config::display_mode() == 1 || frame.second.is_none();
        if !single {
            let second = frame.second.as_ref().expect("checked above");
            self.draw_line_with(&mut pixels, &frame.first, base_x, base_y, font, active);
            self.draw_line_with(
                &mut pixels,
                second,
                base_x,
                base_y + line_step,
                font,
                ink_color(0xB8),
            );
        } else {
            self.draw_line_with(
                &mut pixels,
                &frame.first,
                base_x,
                base_y + line_step / 2,
                font,
                active,
            );
        }

        RenderOutput { pixels }
    }

    fn measure_line_with(&mut self, line: &super::OsdLine, font: f32) -> f32 {
        self.measure_span(&line.current, font) + self.measure_span(&line.pending, font)
    }

    fn draw_line_with(
        &mut self,
        pixels: &mut [u8],
        line: &super::OsdLine,
        x: i32,
        y: i32,
        font: f32,
        active: Color,
    ) {
        let next = self.draw_span(pixels, &line.current, active, x, y, font);
        self.draw_span(pixels, &line.pending, ink_color(0xF2), next, y, font);
    }

    fn measure_span(&mut self, text: &str, size: f32) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        self.prepare(text, size);
        self.buffer
            .layout_runs()
            .flat_map(|run| run.glyphs.iter())
            .map(|glyph| glyph.w)
            .sum()
    }

    fn draw_span(
        &mut self,
        pixels: &mut [u8],
        text: &str,
        color: Color,
        origin_x: i32,
        origin_y: i32,
        size: f32,
    ) -> i32 {
        if text.is_empty() {
            return origin_x;
        }
        self.prepare(text, size);

        let mut max_x = i32::MIN;

        // 完全透明模式下自绘两层偏移投影，保证复杂壁纸上的可读性。
        let shadow = config::no_background();
        let layers: [(i32, i32, Color); 3] = [
            (0, 2, Color::rgba(0, 0, 0, 0x4C)),
            (0, 1, Color::rgba(0, 0, 0, 0x3C)),
            (0, 0, color),
        ];
        for run in self.buffer.layout_runs() {
            for glyph in run.glyphs.iter() {
                let physical = glyph.physical((0.0, 0.0), 1.0);
                let base_x = origin_x + physical.x;
                let base_y = origin_y + physical.y;
                for &(dx, dy, layer) in &layers[if shadow { 0 } else { 2 }..] {
                    let is_text = dx == 0 && dy == 0;
                    self.cache.with_pixels(
                        &mut self.font_system,
                        physical.cache_key,
                        layer,
                        |x, y, pixel| {
                            let px = base_x + x + dx;
                            let py = base_y + y + dy;
                            if px < 0
                                || py < 0
                                || px >= self.width as i32
                                || py >= self.height as i32
                            {
                                return;
                            }
                            if is_text {
                                max_x = max_x.max(px);
                            }
                            let (r, g, b, a) = pixel.as_rgba_tuple();
                            blend(pixels, self.width, px as usize, py as usize, r, g, b, a);
                        },
                    );
                }
            }
        }

        // 字形的像素右边界可能落在 origin 左侧（负 left side bearing），
        // 用 saturating 避免有符号减法下溢。
        max_x.max(origin_x).saturating_add(1)
    }

    fn prepare(&mut self, text: &str, size: f32) {
        self.buffer.set_metrics(Metrics::new(size, size * 1.32));
        self.buffer
            .set_size(Some(self.width as f32), Some(self.height as f32));
        {
            let mut borrowed = self.buffer.borrow_with(&mut self.font_system);
            borrowed.set_text(text, &Attrs::new(), Shaping::Advanced, None);
            borrowed.shape_until_scroll(false);
        }
    }
}

fn fill_card_background(pixels: &mut [u8], width: u16, height: u16, opacity: u8) {
    if opacity == 0 {
        return;
    }
    // 单层 tint 背景：亮色基于 Apple 白/灰，暗色基于黑灰，避免双层叠加的边缘色偏。
    let (r, g, b) = config::background_tint();
    let a = ((opacity as u32 * 255) / 100).min(255) as u8;
    fill_rounded_rect(
        pixels,
        width,
        height,
        PADDING,
        CARD_Y,
        width as i32 - 2 * PADDING,
        CARD_HEIGHT,
        CARD_RADIUS,
        Color::rgba(r, g, b, a),
    );
}

pub(crate) fn fill_rounded_rect(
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
    for row in y..y + box_height {
        for col in x..x + box_width {
            if inside_rounded_rect(col - x, row - y, box_width, box_height, radius) {
                paint(pixels, width, height, col, row, color);
            }
        }
    }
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
            blend(pixels, width, col as usize, row as usize, r, g, b, alpha);
        }
    }
}

/// 抗锯齿圆角描边：用「外圆覆盖率 − 内圆覆盖率」得到连续、等宽的边框，
/// 避免逐像素边界判断在圆角处产生断裂的点线。
fn stroke_rounded_rect_aa(
    pixels: &mut [u8],
    width: u16,
    height: u16,
    x: i32,
    y: i32,
    box_width: i32,
    box_height: i32,
    radius: i32,
    thickness: i32,
    color: Color,
) {
    let outer_radius = radius + thickness;
    let (r, g, b, a) = color.as_rgba_tuple();
    for row in y - thickness..y + box_height + thickness {
        for col in x - thickness..x + box_width + thickness {
            if col < 0 || row < 0 || col >= width as i32 || row >= height as i32 {
                continue;
            }
            let outer = rounded_rect_coverage(
                x - thickness,
                y - thickness,
                box_width + 2 * thickness,
                box_height + 2 * thickness,
                outer_radius,
                col,
                row,
            );
            let inner = rounded_rect_coverage(x, y, box_width, box_height, radius, col, row);
            let coverage = (outer - inner).max(0.0);
            if coverage <= 0.0 {
                continue;
            }
            let alpha = ((a as f32 * coverage) as u8).min(a);
            blend(pixels, width, col as usize, row as usize, r, g, b, alpha);
        }
    }
}

fn inside_rounded_rect(x: i32, y: i32, w: i32, h: i32, radius: i32) -> bool {
    let radius = radius.min(w / 2).min(h / 2);
    let cx = x.min(w - radius - 1).max(radius);
    let cy = y.min(h - radius - 1).max(radius);
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= radius * radius
}

pub(crate) fn paint(
    pixels: &mut [u8],
    surface_width: u16,
    surface_height: u16,
    x: i32,
    y: i32,
    color: Color,
) {
    if x < 0 || y < 0 || x >= surface_width as i32 || y >= surface_height as i32 {
        return;
    }
    let (r, g, b, a) = color.as_rgba_tuple();
    blend(pixels, surface_width, x as usize, y as usize, r, g, b, a);
}

/// X11 ZPixmap 的 RGBA 字节按 little-endian 写入；X server 在 x86 Linux 下同序。
pub(crate) fn blend(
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
    let dst_a = pixels[index + 3] as u32;
    let src_a32 = src_a as u32;
    if src_a32 == 0 {
        return;
    }
    if src_a32 == 255 || dst_a == 0 {
        pixels[index] = src_r;
        pixels[index + 1] = src_g;
        pixels[index + 2] = src_b;
        pixels[index + 3] = src_a;
        return;
    }
    let out_a = src_a32 + dst_a * (255 - src_a32) / 255;
    let blend = |dst: u8, src: u8| -> u8 {
        ((src as u32 * src_a32 + dst as u32 * dst_a * (255 - src_a32) / 255) / out_a.max(1)) as u8
    };
    pixels[index] = blend(pixels[index], src_r);
    pixels[index + 1] = blend(pixels[index + 1], src_g);
    pixels[index + 2] = blend(pixels[index + 2], src_b);
    pixels[index + 3] = out_a as u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_glyphs_with_negative_bearing_without_panic() {
        let mut renderer = Renderer::new(WIDTH, HEIGHT);
        let frame = crate::OsdFrame {
            first: crate::OsdLine {
                current: "正在加载歌曲".to_string(),
                pending: "阴雨天呢".to_string(),
            },
            second: Some(crate::OsdLine {
                current: "编曲: 薛琳可".to_string(),
                pending: String::new(),
            }),
            playing: false,
        };
        let output = renderer.render(&frame, false);
        assert_eq!(output.pixels.len(), WIDTH as usize * HEIGHT as usize * 4);
    }
}
