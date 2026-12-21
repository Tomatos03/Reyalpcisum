//! 自适应居中悬浮胶囊：几何计算、弹性动画与 ARGB 绘制。
//!
//! 工具栏是独立的 ARGB32 override-redirect 窗口，Z-Order 高于歌词卡片。视觉
//! 遵循 Apple Style：Apple 灰胶囊、黑白灰 + 蓝色点缀、大留白、柔和阴影、圆角。
//! 入场时 Y 位移与 opacity 共用 cubic-bezier(0.34, 1.56, 0.64, 1) 弹性曲线。

use std::time::Duration;

use cosmic_text::{Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache};

use crate::{
    config, icons,
    render::{
        blend, fill_rounded_rect_aa, PixelOrder, PixelRect, ToolbarButton, ToolbarHit,
        ToolbarState, CARD_Y,
    },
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
/// 工具栏位于卡片下方时，胶囊顶边与卡片底边的距离。
const GAP_BELOW: i32 = 14;
/// 胶囊与屏幕边缘之间保留的安全边距。
const SCREEN_MARGIN: i32 = 8;
/// 当前位于下方时，上方胶囊顶部需恢复到该位置才切回上方（滞回阈值）。
const RESTORE_MARGIN: i32 = 24;
const ICON: u32 = 18;
/// 胶囊在工具栏窗口内的顶部偏移。窗口上方这段空间保持透明，胶囊的屏幕
/// 位置由它决定；它不再用于在按钮上方预留 tooltip。
const TOOLTIP_TOP: i32 = 38;
/// tooltip 与胶囊下沿的间距。
const TOOLTIP_GAP: i32 = 6;
/// tooltip 容器高度。
const TOOLTIP_HEIGHT: i32 = 30;
/// tooltip 容器圆角：微圆角矩形，而非胶囊形。
const TOOLTIP_RADIUS: i32 = 6;
/// tooltip 左右内边距。
const TOOLTIP_PAD_X: i32 = 10;
/// tooltip 左右边缘距窗口边缘的最小留白。
const TOOLTIP_MARGIN: i32 = 4;
/// 胶囊下方预留的柔和阴影空间。
const SHADOW_PAD: i32 = 10;
/// 入场起点相对目标位置上移的距离：窗口自上方 10px 滑入。
const REVEAL_OFFSET: i32 = 10;
/// 穿透模式悬停带在阴影之下额外延伸的高度：覆盖歌词卡片上沿内侧，
/// 并保证窗口隐藏（整体上移 10px）时视觉把手仍落在输入区内。
const BAND_PAD: i32 = 30;

const REVEAL_MS: u64 = 320;
const HIDE_MS: u64 = 220;
/// 鼠标移出后的宽限时间：期间重新进入任一窗口都会取消隐藏。
pub const LEAVE_GRACE: Duration = Duration::from_millis(200);

/// 工具栏背景（胶囊与 tooltip）的固定不透明度（百分比）。
/// 设置页的透明度只作用于歌词卡片，不改变工具栏观感。
pub const TOOLBAR_BG_OPACITY: u8 = 92;

/// 主图标色：来自 `config` 的统一调色板，不在本模块维护亮暗常量。
fn ink() -> &'static str {
    config::ink_hex()
}
/// 弱化图标色：来自 `config` 的统一调色板。
fn muted() -> &'static str {
    config::muted_hex()
}

/// 工具栏背景不透明度（百分比），供窗口内容键复用。
pub fn background_opacity() -> u8 {
    TOOLBAR_BG_OPACITY
}
/// 分隔线与 hover / 按压圆底：使用调色板的 outline 颜色。
fn outline_color(alpha: u8) -> Color {
    let (r, g, b) = config::theme_palette().outline;
    Color::rgba(r, g, b, alpha)
}

const BUTTONS: [ToolbarButton; 10] = [
    ToolbarButton::SyncEarlier,
    ToolbarButton::Prev,
    ToolbarButton::PlayPause,
    ToolbarButton::Next,
    ToolbarButton::SyncLater,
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

/// 分隔线中心：落在相邻两个按钮之间的空隙正中。
///
/// 若按「按钮中心 → 下一按钮左边」取中点，落点会偏进左侧按钮矩形，
/// 而 hover / 按压圆底绘制在静态图层之上，会把这根线盖住。取间隙正中
/// 可保证分隔线永远不被按钮悬停背景遮挡。
fn separator_x() -> i16 {
    let hits = hits();
    let sep = BUTTONS
        .iter()
        .position(|button| *button == ToolbarButton::SyncLater)
        .expect("分隔线需要 SyncLater 按钮");
    let left = hits[sep].x + hits[sep].width as i16;
    let right = hits[sep + 1].x;
    (left + right) / 2
}

pub fn capsule_height() -> u16 {
    (ACTION + 2 * PAD_Y) as u16
}

pub fn window_height() -> u16 {
    (TOOLTIP_TOP + ACTION + 2 * PAD_Y + SHADOW_PAD + BAND_PAD) as u16
}

/// 工具栏相对歌词卡片的展示侧。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ToolbarPlacement {
    #[default]
    Above,
    Below,
}

/// 穿透模式悬停带的基础几何（相对窗口，展开态）。
///
/// 它是穿透模式下的事件 / 拖拽输入带，不再直接代表“歌词 UI 上沿”的唤出
/// 触发；是否唤出工具栏由歌词窗口侧的把手命中区（`render::grip_hit_rect`）决定。
/// 它仍与胶囊同属一个窗口且与胶囊输入区无缝衔接，因此鼠标在「悬停带 → 胶囊」
/// 之间移动不会产生跨窗口 Enter/Leave，避免宽限期误判。
///
/// - `Above`：从胶囊底边延伸到窗口底部，屏幕位置上覆盖胶囊下方的间隙与
///   歌词卡片上沿；
/// - `Below`：窗口顶部透明区（胶囊上方），屏幕位置上覆盖卡片底边附近。
///
/// 实际输入区请用 [`hover_band_input`] 做动画位移补偿。
pub fn hover_band(placement: ToolbarPlacement) -> PixelRect {
    match placement {
        ToolbarPlacement::Above => PixelRect {
            x: 0,
            y: (TOOLTIP_TOP + ACTION + 2 * PAD_Y) as i16,
            width: width(),
            height: (SHADOW_PAD + BAND_PAD) as u16,
        },
        ToolbarPlacement::Below => PixelRect {
            x: 0,
            y: 0,
            width: width(),
            height: TOOLTIP_TOP as u16,
        },
    }
}

/// 穿透模式实际使用的输入区：把悬停带**面向胶囊的那条边**固定在展开态位置。
///
/// 动画期间窗口整体位移 `offset`（`Above` 隐藏时 -10px，`Below` 隐藏时 +10px）。
/// 若输入区跟着窗口走，光标停在该边缘附近会被移出输入区，触发 Leave → 收起
/// → 再 Enter 的循环。这里用 `-offset` 抵消位移，使锚定边在屏幕上保持不动；
/// 另一侧随窗口收缩，收缩只会让可悬停范围变小，不会把光标「扫进」输入区。
///
/// `offset` = 当前窗口 Y − 目标 Y（0 表示已展开）。
pub fn hover_band_input(offset: i32, placement: ToolbarPlacement) -> PixelRect {
    let base = hover_band(placement);
    match placement {
        ToolbarPlacement::Above => {
            let y = base.y as i32 - offset;
            PixelRect {
                x: base.x,
                y: y as i16,
                width: base.width,
                height: (window_height() as i32 - y) as u16,
            }
        }
        ToolbarPlacement::Below => {
            // 悬停带位于窗口顶部：屏幕下沿固定，窗口隐藏（+10px）时只从顶部收缩。
            let height = (base.height as i32 - offset).max(0);
            PixelRect {
                x: base.x,
                y: 0,
                width: base.width,
                height: height as u16,
            }
        }
    }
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

/// 胶囊的输入区：屏幕范围锚定在「隐藏态胶囊顶部 → 展开态胶囊底部」。
///
/// 与悬停带同理，入场/退场时窗口整体位移不能让输入区从指针下方滑走。
/// `Above` 时上沿比展开态高 `REVEAL_OFFSET`，下沿与悬停带衔接；`Below` 时
/// 锚定边换到胶囊顶部（与顶部悬停带衔接），下沿向窗口底部扩展。因此光标
/// 停在正在移动的胶囊边缘也不会掉出输入区。`offset` = 当前窗口 Y − 目标 Y。
pub fn capsule_input(offset: i32, placement: ToolbarPlacement) -> PixelRect {
    let base = capsule_rect();
    let grow = REVEAL_OFFSET;
    match placement {
        ToolbarPlacement::Above => PixelRect {
            x: base.x,
            y: (base.y as i32 - grow - offset) as i16,
            width: base.width,
            height: (base.height as i32 + grow) as u16,
        },
        ToolbarPlacement::Below => PixelRect {
            x: base.x,
            y: (base.y as i32 - offset) as i16,
            width: base.width,
            height: (base.height as i32 + grow) as u16,
        },
    }
}

/// 依据歌词窗口与屏幕高度选择工具栏展示侧。
///
/// 判断对象是胶囊本体（真正可点击的区域），不是工具栏窗口顶部的透明内边距。
/// 上方胶囊进入屏幕顶部 `SCREEN_MARGIN` 就切到下方；当前在下方时，只有上方
/// 胶囊顶部恢复到 `RESTORE_MARGIN` 才切回上方，形成滞回，避免拖动时反复翻转。
/// 两侧都不满足时保持 `current`，由 [`geometry`] 做屏幕内夹取。
pub fn choose_placement(
    lyrics_y: i32,
    card_height: i32,
    screen_height: i32,
    current: ToolbarPlacement,
) -> ToolbarPlacement {
    let capsule = capsule_height() as i32;
    let card_top = lyrics_y + CARD_Y;
    let above_top = card_top - GAP_ABOVE - capsule;
    let above_bottom = above_top + capsule;
    let below_top = card_top + card_height + GAP_BELOW;
    let below_bottom = below_top + capsule;
    let limit = screen_height - SCREEN_MARGIN;

    let above_ok = above_top >= SCREEN_MARGIN && above_bottom <= limit;
    let below_ok = below_top >= SCREEN_MARGIN && below_bottom <= limit;

    match current {
        ToolbarPlacement::Above => {
            if above_top < SCREEN_MARGIN && below_ok {
                ToolbarPlacement::Below
            } else if !above_ok && below_ok {
                ToolbarPlacement::Below
            } else {
                ToolbarPlacement::Above
            }
        }
        ToolbarPlacement::Below => {
            if above_top >= RESTORE_MARGIN && above_ok {
                ToolbarPlacement::Above
            } else if !below_ok && above_ok {
                ToolbarPlacement::Above
            } else {
                ToolbarPlacement::Below
            }
        }
    }
}

/// 水平居中；垂直按 `placement` 置于卡片上方或下方。窗口顶部含 tooltip 空间，
/// 因此两侧都整体上移 `TOOLTIP_TOP`，使胶囊屏幕位置与「窗口顶部即胶囊顶部」
/// 时完全一致。最后做兜底夹取，保证屏幕过矮时胶囊至少可见可操作。
/// X = X_lyrics + (W_lyrics - W_toolbar)/2
pub fn geometry(
    lyrics_x: i32,
    lyrics_y: i32,
    lyrics_width: u16,
    card_height: i32,
    screen_height: i32,
    placement: ToolbarPlacement,
) -> (i32, i32) {
    let x = lyrics_x + (lyrics_width as i32 - width() as i32) / 2;
    let card_top = lyrics_y + CARD_Y;
    let capsule = capsule_height() as i32;
    let mut y = match placement {
        ToolbarPlacement::Above => card_top - GAP_ABOVE - capsule - TOOLTIP_TOP,
        // 胶囊顶边位于卡片底边下方 GAP_BELOW；窗口顶部透明区仍在胶囊上方。
        ToolbarPlacement::Below => card_top + card_height + GAP_BELOW - TOOLTIP_TOP,
    };

    let mut capsule_top = y + TOOLTIP_TOP;
    if capsule_top < SCREEN_MARGIN {
        y += SCREEN_MARGIN - capsule_top;
        capsule_top = y + TOOLTIP_TOP;
    }
    let capsule_bottom = capsule_top + capsule;
    let limit = screen_height - SCREEN_MARGIN;
    if capsule_bottom > limit {
        y -= capsule_bottom - limit;
    }
    (x, y)
}

/// 入场起点：在目标位置、面向歌词卡片的一侧外移 10px，随后滑入淡入。
/// `Above` 从上方、`Below` 从下方进入，避免「崩出来」的突兀感。
pub fn hidden_y(target_y: i32, placement: ToolbarPlacement) -> i32 {
    match placement {
        ToolbarPlacement::Above => target_y - REVEAL_OFFSET,
        ToolbarPlacement::Below => target_y + REVEAL_OFFSET,
    }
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

    /// 进度尚未到达目标：主循环需要按 60Hz 继续 tick。
    pub fn is_animating(&self) -> bool {
        self.value != self.to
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
    buffer: Buffer,
    /// 静态图层：固定不透明度的胶囊底色与分隔线，始终绘制。
    base: Vec<u8>,
    /// 复用的输出缓冲：动画期间零分配。
    scratch: Vec<u8>,
    /// (background opacity, dark) 变化时重建静态图层；与歌词透明配置无关。
    base_key: (u8, bool),
}

impl ToolbarRenderer {
    /// 复用歌词卡片渲染器的 `FontSystem`，不再单独创建字体数据库。
    pub fn new(font_system: &mut FontSystem) -> Self {
        let buffer = Buffer::new(font_system, Metrics::new(11.0, 15.0));
        let size = width() as usize * window_height() as usize * 4;
        let mut renderer = Self {
            buffer,
            base: vec![0u8; size],
            scratch: vec![0u8; size],
            base_key: (u8::MAX, false),
        };
        renderer.rebuild_base();
        renderer
    }

    /// 胶囊底色与分隔线始终按固定工具栏不透明度绘制，与歌词卡片的透明度、
    /// 完全透明状态和虚线辅助边框完全解耦；颜色只随明暗主题变化。
    fn rebuild_base(&mut self) {
        let opacity = background_opacity();
        let palette = config::theme_palette();
        let width = width();
        let height = window_height();
        let capsule = capsule_height() as i32;
        let radius = capsule / 2;
        let base = &mut self.base;
        base.fill(0);

        // 单层 tint 底色，与歌词卡片共用同一主题调色板。
        let (r, g, b) = palette.background;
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
            PixelOrder::Rgba,
        );

        // 分隔线属于胶囊本身，任何歌词状态下都保留。
        // 放在「歌词延后」与「收藏」之间，将播放控制与状态控制分组。
        let mid = separator_x();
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
            PixelOrder::Rgba,
        );

        self.base_key = (opacity, palette.dark);
    }

    /// 生成满不透明度的 ARGB 帧缓冲。整体淡入淡出交给 XRender 遮罩完成，
    /// 因此动画期间不需要重绘图标，也不需要上传大块像素。
    pub fn render(
        &mut self,
        font_system: &mut FontSystem,
        cache: &mut SwashCache,
        frame: &OsdFrame,
        hovered: Option<ToolbarButton>,
        pressed: Option<ToolbarButton>,
    ) -> &[u8] {
        let bg_opacity = background_opacity();
        let palette = config::theme_palette();
        if self.base_key != (bg_opacity, palette.dark) {
            self.rebuild_base();
        }
        let ink = ink();
        let muted = muted();
        let width = width();
        let height = window_height();
        // 一帧只用一份状态快照：图标选择与 tooltip 文案都从这里读取，
        // 保证点击后同一帧内两者同步切换。
        let state = ToolbarState {
            playing: frame.playing,
            liked: config::liked(),
            locked: config::locked(),
            passthrough: config::passthrough(),
        };
        self.scratch.copy_from_slice(&self.base);
        let alpha = 1.0f32;

        for hit in &hits() {
            let (name, color) = match hit.button {
                ToolbarButton::Prev => ("prev", ink),
                ToolbarButton::PlayPause => {
                    if state.playing {
                        ("pause", ink)
                    } else {
                        ("play", ink)
                    }
                }
                ToolbarButton::Next => ("next", ink),
                ToolbarButton::SyncEarlier => ("earlier", ink),
                ToolbarButton::SyncLater => ("later", ink),
                ToolbarButton::Like => {
                    if state.liked {
                        ("liked", ink)
                    } else {
                        ("like", muted)
                    }
                }
                ToolbarButton::Lock => {
                    if state.locked {
                        ("lock", ink)
                    } else {
                        ("unlock", muted)
                    }
                }
                ToolbarButton::Through => {
                    if state.passthrough {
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
                    PixelOrder::Rgba,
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

        // 标准 tooltip：位于按钮下方 / 胶囊下沿下方 6px，水平对准按钮中心。
        // 容器为微圆角矩形，靠近窗口左右边缘时自动向内收敛，不溢出窗口。
        if let Some(button) = hovered {
            let label = button.tooltip(state);
            let label_width = measure_label(font_system, &mut self.buffer, label) as i32;
            let box_width = label_width + 2 * TOOLTIP_PAD_X;
            let rect = tooltip_rect(hit_center(button), box_width);

            let (r, g, b) = palette.background;
            // tooltip 与胶囊使用同一固定不透明度，不随歌词透明配置变化。
            let fill_alpha = ((bg_opacity as u32 * 255) / 100).min(255) as u8;
            fill_rounded_rect_aa(
                &mut self.scratch,
                width,
                height,
                rect.x as i32,
                rect.y as i32,
                rect.width as i32,
                rect.height as i32,
                TOOLTIP_RADIUS,
                Color::rgba(r, g, b, fill_alpha),
                PixelOrder::Rgba,
            );
            draw_label_centered(
                font_system,
                cache,
                &mut self.buffer,
                &mut self.scratch,
                label,
                rect,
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
                PixelOrder::Rgba,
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

/// tooltip 容器矩形：位于胶囊下沿下方 `TOOLTIP_GAP` 处，水平以按钮中心
/// 对齐，并在窗口左右各留 `TOOLTIP_MARGIN` 内收敛，保证不溢出窗口。
fn tooltip_rect(center_x: i32, box_width: i32) -> PixelRect {
    let window_width = width() as i32;
    let max_x = (window_width - TOOLTIP_MARGIN - box_width).max(TOOLTIP_MARGIN);
    let x = (center_x - box_width / 2).clamp(TOOLTIP_MARGIN, max_x);
    let y = TOOLTIP_TOP + capsule_height() as i32 + TOOLTIP_GAP;
    PixelRect {
        x: x as i16,
        y: y as i16,
        width: box_width as u16,
        height: TOOLTIP_HEIGHT as u16,
    }
}

/// 使文本行盒在容器内垂直居中所需的基线 y。
///
/// cosmic-text 的 `LayoutGlyph::physical` 原点 y 是**基线**（其内部
/// `glyph.y` 为行内相对 0），不是行顶；因此要把`行内基线偏移`
/// （`line_y - line_top`）加回去，不能直接减 `line_top`。
fn centered_baseline(
    box_y: i32,
    box_height: i32,
    line_height: f32,
    line_top: f32,
    line_y: f32,
) -> f32 {
    box_y as f32 + (box_height as f32 - line_height) / 2.0 + (line_y - line_top)
}

/// 在容器内水平、垂直居中绘制文本。
fn draw_label_centered(
    font_system: &mut FontSystem,
    cache: &mut SwashCache,
    buffer: &mut Buffer,
    pixels: &mut [u8],
    text: &str,
    rect: PixelRect,
    alpha: f32,
) {
    prepare(font_system, buffer, text);
    let label_width: f32 = buffer
        .layout_runs()
        .flat_map(|run| run.glyphs.iter())
        .map(|glyph| glyph.w)
        .sum();
    let (line_height, line_top, line_y) = buffer
        .layout_runs()
        .next()
        .map(|run| (run.line_height, run.line_top, run.line_y))
        .unwrap_or_else(|| {
            // 无排版结果时的合理回退：不会 panic，基线取行高的 0.8 倍。
            let metrics = Metrics::new(11.0, 15.0);
            (metrics.line_height, 0.0, metrics.line_height * 0.8)
        });

    let box_width = rect.width as i32;
    let box_height = rect.height as i32;
    let text_x = rect.x as i32 + (box_width - label_width.round() as i32) / 2;
    let text_y = centered_baseline(rect.y as i32, box_height, line_height, line_top, line_y);

    let (tr, tg, tb) = config::theme_palette().text;
    let ink = Color::rgba(tr, tg, tb, 0xFF);
    for run in buffer.layout_runs() {
        for glyph in run.glyphs.iter() {
            let physical = glyph.physical((text_x as f32, text_y), 1.0);
            cache.with_pixels(font_system, physical.cache_key, ink, |gx, gy, pixel| {
                let px = physical.x as i32 + gx as i32;
                let py = physical.y as i32 + gy as i32;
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
                    PixelOrder::Rgba,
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
    use crate::render::CARD_HEIGHT;

    #[test]
    fn clearing_glyph_cache_preserves_toolbar_pixels() {
        let _lock = crate::config::display_mode_test_lock();
        let mut renderer =
            crate::render::Renderer::new(crate::render::WIDTH, crate::render::HEIGHT);
        let mut toolbar = ToolbarRenderer::new(renderer.font_system_mut());
        let frame = OsdFrame {
            playing: true,
            ..OsdFrame::default()
        };

        let (font_system, cache) = renderer.font_system_and_cache();
        let before = toolbar
            .render(
                font_system,
                cache,
                &frame,
                Some(ToolbarButton::PlayPause),
                None,
            )
            .to_vec();
        assert!(
            renderer.glyph_cache_entries() > 0,
            "工具栏 tooltip 应写入字形缓存"
        );

        renderer.clear_glyph_cache();
        assert_eq!(renderer.glyph_cache_entries(), 0);

        let (font_system, cache) = renderer.font_system_and_cache();
        let after = toolbar
            .render(
                font_system,
                cache,
                &frame,
                Some(ToolbarButton::PlayPause),
                None,
            )
            .to_vec();
        assert_eq!(before, after, "工具栏清理字形缓存前后像素必须一致");
    }

    #[test]
    fn background_opacity_is_fixed() {
        // 工具栏背景与设置页歌词透明度解耦，固定 92%。
        assert_eq!(background_opacity(), TOOLBAR_BG_OPACITY);
        assert_eq!(TOOLBAR_BG_OPACITY, 92);
    }

    #[test]
    fn toolbar_background_ignores_lyrics_transparency() {
        // 本测试临时改写全局透明度 / 虚线开关；渲染测试同样读取这些全局状态，
        // 并行执行时会看到中间值，因此共用同一个测试锁串行化。
        let _lock = crate::config::display_mode_test_lock();
        let original_opacity = config::opacity();
        let original_guide = config::transparent_guide();
        config::set_opacity(0);

        // 胶囊内部的稳定采样点：避开圆角与中部分隔线。
        let x = width() as usize / 4;
        let y = TOOLTIP_TOP as usize + capsule_height() as usize / 2;
        let expected = ((TOOLBAR_BG_OPACITY as u32 * 255) / 100) as i32;

        for guide in [true, false] {
            config::set_transparent_guide(guide);
            let mut font_system = FontSystem::new();
            let renderer = ToolbarRenderer::new(&mut font_system);
            let alpha = renderer.base[(y * width() as usize + x) * 4 + 3] as i32;

            assert!(
                alpha > 0,
                "歌词完全透明（虚线开关 = {guide}）时工具栏仍应有底色"
            );
            assert!(
                (alpha - expected).abs() <= 2,
                "工具栏底色应固定为 92% 不透明度，实际 alpha = {alpha}"
            );
        }

        config::set_opacity(original_opacity);
        config::set_transparent_guide(original_guide);
    }

    #[test]
    fn width_follows_button_count_formula() {
        let n = BUTTONS.len() as i32;
        let expected = 2 * PAD_X + n * ACTION + (n - 1) * GAP;
        assert_eq!(width() as i32, expected);
        // 10 个按钮时宽度从 408px 增至 504px。
        assert_eq!(width(), 504);
    }

    #[test]
    fn buttons_order_and_separator_placement() {
        use ToolbarButton::*;
        assert_eq!(
            BUTTONS,
            [
                SyncEarlier,
                Prev,
                PlayPause,
                Next,
                SyncLater,
                Like,
                Lock,
                Through,
                Settings,
                Close,
            ]
        );

        // 两个校准按钮分居播放控制组两侧：左「提前」，右「延后」。
        assert_eq!(BUTTONS[0], SyncEarlier, "提前应在上一首左侧");
        assert_eq!(BUTTONS[1], Prev);
        assert_eq!(BUTTONS[2], PlayPause);
        assert_eq!(BUTTONS[3], Next);
        assert_eq!(BUTTONS[4], SyncLater, "延后应在下一首右侧");

        // 分隔线位于 SyncLater 与 Like 之间，且不依赖硬编码索引。
        let sep = BUTTONS
            .iter()
            .position(|button| *button == SyncLater)
            .expect("SyncLater 应存在");
        assert_eq!(
            BUTTONS[sep + 1],
            Like,
            "分隔线应位于 SyncLater 与 Like 之间"
        );

        // 分隔线落在两按钮间隙内，不落入任何按钮矩形，避免被 hover 圆底覆盖。
        let hits = hits();
        let x = separator_x();
        assert!(
            x >= hits[sep].x + hits[sep].width as i16,
            "分隔线应在 SyncLater 右侧的空隙"
        );
        assert!(x <= hits[sep + 1].x, "分隔线应在 Like 左侧的空隙");
        for hit in &hits {
            assert!(
                !(x >= hit.x && x < hit.x + hit.width as i16),
                "分隔线不应落在按钮矩形内"
            );
        }
    }

    #[test]
    fn capsule_is_centered_above_lyrics() {
        let lyrics_width: i32 = 940;
        let (x, _) = geometry(
            100,
            200,
            lyrics_width as u16,
            CARD_HEIGHT,
            1080,
            ToolbarPlacement::Above,
        );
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
        let (_, target_y) = geometry(
            100,
            lyrics_y,
            940,
            CARD_HEIGHT,
            1080,
            ToolbarPlacement::Above,
        );
        let hidden = hidden_y(target_y, ToolbarPlacement::Above);
        assert_eq!(hidden, target_y - 10, "入场起点应在目标上方 10px");
    }

    #[test]
    fn hidden_position_is_below_target_for_below_placement() {
        let (_, target_y) = geometry(100, 0, 940, CARD_HEIGHT, 1080, ToolbarPlacement::Below);
        assert_eq!(
            hidden_y(target_y, ToolbarPlacement::Below),
            target_y + REVEAL_OFFSET,
            "下方布局的入场起点应在目标下方 10px"
        );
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

    #[test]
    fn hover_band_is_pinned_on_screen_during_reveal() {
        let base = hover_band(ToolbarPlacement::Above);
        // offset 为「当前窗口 Y − 目标 Y」：隐藏时 -10，展开时 0。
        for offset in [-10, -5, 0] {
            let band = hover_band_input(offset, ToolbarPlacement::Above);
            // 当前窗口整体偏移 offset，输入区需反向补偿，屏幕上沿才不动。
            assert_eq!(band.y as i32 + offset, base.y as i32);
            assert_eq!(
                band.y as i32 + band.height as i32,
                window_height() as i32,
                "输入区应一直延伸到窗口底部"
            );
        }
    }

    #[test]
    fn below_hover_band_keeps_screen_bottom_pinned() {
        let base = hover_band(ToolbarPlacement::Below);
        assert_eq!(base.y, 0, "下方布局的悬停带位于窗口顶部");
        assert_eq!(base.height as i32, TOOLTIP_TOP);
        // Below 隐藏时窗口下移 10px：offset = +10。
        for offset in [0, 5, 10] {
            let band = hover_band_input(offset, ToolbarPlacement::Below);
            assert_eq!(band.y, 0, "窗口隐藏时只从顶部收缩");
            assert_eq!(
                band.y as i32 + band.height as i32 + offset,
                base.height as i32,
                "悬停带的屏幕下沿应固定在展开态位置"
            );
        }
    }

    #[test]
    fn tooltip_sits_below_capsule_and_stays_inside_window() {
        let expected_y = TOOLTIP_TOP + capsule_height() as i32 + TOOLTIP_GAP;
        // 用最宽提示文本的容器宽度覆盖边界情况。
        let box_width = 86;
        for hit in hits() {
            let center = hit.x as i32 + hit.width as i32 / 2;
            let rect = tooltip_rect(center, box_width);
            let left = rect.x as i32;
            let right = left + rect.width as i32;
            let bottom = rect.y as i32 + rect.height as i32;

            assert_eq!(rect.y as i32, expected_y, "提示框应在胶囊下沿下方");
            assert!(
                rect.y as i32 >= TOOLTIP_TOP + capsule_height() as i32,
                "提示框不得覆盖胶囊本体"
            );
            assert!(left >= TOOLTIP_MARGIN, "左侧溢出: {left}");
            assert!(
                right <= width() as i32 - TOOLTIP_MARGIN,
                "右侧溢出: {right}"
            );
            assert!(bottom <= window_height() as i32, "底部溢出: {bottom}");
        }
    }

    #[test]
    fn tooltip_text_baseline_centers_the_line_box() {
        // 行盒顶部应落在容器垂直居中的位置：(box_height - line_height) / 2。
        for (box_y, line_top, line_y) in [(100, 0.0, 12.0), (100, 5.0, 17.0)] {
            let baseline = centered_baseline(box_y, TOOLTIP_HEIGHT, 15.0, line_top, line_y);
            let drawn_top = baseline - (line_y - line_top);
            let expected = box_y as f32 + (TOOLTIP_HEIGHT as f32 - 15.0) / 2.0;
            assert!(
                (drawn_top - expected).abs() < 1e-6,
                "行盒应垂直居中: drawn_top = {drawn_top}, expected = {expected}"
            );
        }
    }

    #[test]
    fn tooltip_clamps_at_both_edges() {
        let box_width = 86;
        let left = tooltip_rect(0, box_width);
        assert_eq!(left.x as i32, TOOLTIP_MARGIN, "左侧应向内收敛");

        let right = tooltip_rect(width() as i32, box_width);
        assert_eq!(
            right.x as i32 + right.width as i32,
            width() as i32 - TOOLTIP_MARGIN,
            "右侧应向内收敛"
        );
    }

    #[test]
    fn capsule_input_is_pinned_and_meets_hover_band() {
        let base = capsule_rect();
        for offset in [-10, -5, 0] {
            let capsule = capsule_input(offset, ToolbarPlacement::Above);
            let band = hover_band_input(offset, ToolbarPlacement::Above);
            // 屏幕上沿固定在隐藏态位置，下沿固定在展开态位置。
            assert_eq!(capsule.y as i32 + offset, base.y as i32 - REVEAL_OFFSET);
            assert_eq!(
                capsule.y as i32 + capsule.height as i32 + offset,
                (base.y + base.height as i16) as i32
            );
            // 胶囊与悬停带在窗口坐标里无缝衔接，避免跨区移动产生 Leave。
            assert_eq!(capsule.y as i32 + capsule.height as i32, band.y as i32);
        }
    }

    #[test]
    fn below_capsule_input_is_pinned_and_meets_hover_band() {
        let base = capsule_rect();
        // Below 隐藏时 offset = +10。
        for offset in [0, 5, 10] {
            let capsule = capsule_input(offset, ToolbarPlacement::Below);
            let band = hover_band_input(offset, ToolbarPlacement::Below);
            // 胶囊顶部（面向悬停带一侧）锚定在屏幕固定位置。
            assert_eq!(capsule.y as i32 + offset, base.y as i32);
            assert_eq!(
                capsule.y as i32 + capsule.height as i32 + offset,
                (base.y + base.height as i16) as i32 + REVEAL_OFFSET
            );
            // 顶部悬停带与胶囊输入区在窗口坐标与屏幕坐标上都无缝衔接。
            assert_eq!(band.y as i32 + band.height as i32, capsule.y as i32);
            assert_eq!(
                band.y as i32 + band.height as i32 + offset,
                capsule.y as i32 + offset
            );
        }
    }

    #[test]
    fn placement_prefers_above_when_there_is_room() {
        // 歌词在屏幕中部，上方完全放得下。
        let placement = choose_placement(300, CARD_HEIGHT, 1080, ToolbarPlacement::Above);
        assert_eq!(placement, ToolbarPlacement::Above);
    }

    #[test]
    fn placement_switches_below_when_above_overflows() {
        // 歌词拖出顶部：上方胶囊顶部 = lyrics_y + 32px 落到 8px 安全边距内，
        // 下方空间充足。
        let placement = choose_placement(-30, CARD_HEIGHT, 1080, ToolbarPlacement::Above);
        assert_eq!(placement, ToolbarPlacement::Below);
    }

    #[test]
    fn placement_hysteresis_keeps_below_until_restore_margin() {
        // 上方胶囊顶部 = lyrics_y + CARD_Y - GAP_ABOVE - capsule。
        // lyrics_y = -20 时顶部为 12px：越过 8px 但未回到 24px，保持下方。
        let keep = choose_placement(-20, CARD_HEIGHT, 1080, ToolbarPlacement::Below);
        assert_eq!(keep, ToolbarPlacement::Below, "未达滞回阈值不得切回上方");

        // lyrics_y = 0 时顶部为 32px（>= 24）：切回上方。
        let back = choose_placement(0, CARD_HEIGHT, 1080, ToolbarPlacement::Below);
        assert_eq!(back, ToolbarPlacement::Above);
    }

    #[test]
    fn placement_keeps_current_side_when_screen_is_too_short() {
        // 屏幕比「卡片 + 上下两侧胶囊」还矮，两侧都无法完整容纳。
        let screen = 400;
        for current in [ToolbarPlacement::Above, ToolbarPlacement::Below] {
            let placement = choose_placement(320, CARD_HEIGHT, screen, current);
            assert_eq!(placement, current, "两侧都放不下时保持当前侧");
        }
    }

    #[test]
    fn below_geometry_places_capsule_below_card() {
        let lyrics_y = 0;
        let card_height = CARD_HEIGHT;
        let (_, y) = geometry(
            100,
            lyrics_y,
            940,
            card_height,
            1080,
            ToolbarPlacement::Below,
        );
        let capsule_top = y + TOOLTIP_TOP;
        let card_bottom = lyrics_y + CARD_Y + card_height;
        assert_eq!(capsule_top - card_bottom, GAP_BELOW);
    }

    #[test]
    fn above_geometry_is_unchanged() {
        let card_top = 300 + CARD_Y;
        let (_, y) = geometry(100, 300, 940, CARD_HEIGHT, 1080, ToolbarPlacement::Above);
        assert_eq!(
            y,
            card_top - GAP_ABOVE - capsule_height() as i32 - TOOLTIP_TOP
        );
    }

    #[test]
    fn geometry_clamps_capsule_into_screen() {
        let screen = 500;
        let capsule = capsule_height() as i32;
        let cases = [
            (0, ToolbarPlacement::Above),
            (0, ToolbarPlacement::Below),
            (-400, ToolbarPlacement::Below),
            (400, ToolbarPlacement::Above),
            (400, ToolbarPlacement::Below),
        ];
        for (lyrics_y, placement) in cases {
            let (_, y) = geometry(0, lyrics_y, 940, CARD_HEIGHT, screen, placement);
            let top = y + TOOLTIP_TOP;
            assert!(top >= SCREEN_MARGIN, "胶囊顶部越出上边界: {top}");
            assert!(
                top + capsule <= screen - SCREEN_MARGIN,
                "胶囊底部越出下边界: {}",
                top + capsule
            );
        }
    }
}
