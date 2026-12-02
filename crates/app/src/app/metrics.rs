//! 参考 HTML 的样式 token：色值、圆角与透明度统一在此声明。

use std::cell::Cell;

use gpui::{px, rgb, rgba, Hsla, Pixels, Rgba, Window};

thread_local! {
    /// 当前主窗口的等比缩放系数，由 `AppView::render` 每帧写入。
    ///
    /// GPUI 没有整棵子树的缩放变换，所以主窗口各模块统一用 `sp` 把参考稿
    /// 像素换算成实际像素；`sp` 在这里读取本线程最后一次渲染的窗口尺寸。
    static WINDOW_SCALE: Cell<f32> = Cell::new(1.0);

    /// 当前是否使用暗色主题；由 `AppView` 按「跟随系统」等设置切换。
    static DARK_THEME: Cell<bool> = const { Cell::new(false) };
}

pub struct Layout {
    pub fullscreen: bool,
    /// 实际窗口宽度（用于参考稿的响应式断点）。
    pub viewport_width: f32,
    /// 参考稿单位下的宽度（已除掉缩放系数）。
    pub width: f32,
    pub sidebar_width: f32,
    pub titlebar_height: f32,
    pub content_padding_x: f32,
    pub content_padding_top: f32,
    /// 内容区底部留白 = 播放条当前高度 + `PLAYER_BOTTOM_GAP`。
    pub content_padding_bottom: f32,
    /// 悬浮播放条的当前高度（参考稿单位），内容留白由它派生。
    pub player_bar_height: f32,
    pub album_columns: usize,
    /// Discover 两个网格列数一致；窄窗口降到两列。
    pub playlist_columns: usize,
    pub quick_columns: usize,
    /// 窄窗口（≤650）时切到单列/精简版式，对齐参考稿的媒体查询。
    pub small: bool,
}

impl Layout {
    pub fn from_window(window: &Window) -> Self {
        let viewport = window.viewport_size();
        Self::from_size(viewport.width.as_f32(), window.is_fullscreen())
    }

    /// 内容区可用宽度（参考稿单位，已扣除侧栏与左右留白）。
    pub fn content_width(&self) -> f32 {
        (self.width - self.sidebar_width - 2.0 * self.content_padding_x).max(0.0)
    }

    /// 满列网格中单张卡片的宽度；条目不足一行时不会被拉伸成大图。
    pub fn card_width(&self) -> f32 {
        self.card_width_within(self.album_columns, f32::INFINITY)
    }

    /// 在指定最大内容宽度内计算卡片宽度。
    pub fn card_width_within(&self, columns: usize, max_content_width: f32) -> f32 {
        let columns = columns.max(1) as f32;
        let content = self.content_width().min(max_content_width);
        ((content - 19.0 * (columns - 1.0)) / columns).max(120.0)
    }

    /// 按窗口尺寸计算版式。抽成纯函数方便验证参考稿的各个断点。
    pub fn from_size(viewport_width: f32, fullscreen: bool) -> Self {
        let compact_sidebar = viewport_width <= 900.0;
        let small_window = viewport_width <= 650.0;
        let scale = scale_for_width(viewport_width);
        let player_bar_height = player_bar_height(viewport_width);

        Self {
            fullscreen,
            viewport_width,
            // 版式尺寸使用「参考稿单位」：窗口越大，缩放系数越大，
            // 于是这里的 1480 宽仍然填满窗口，标题栏/播放条也按比例定位。
            width: viewport_width / scale,
            sidebar_width: if compact_sidebar {
                SIDEBAR_COMPACT_WIDTH
            } else if viewport_width <= 1120.0 {
                SIDEBAR_MEDIUM_WIDTH
            } else {
                SIDEBAR_WIDE_WIDTH
            },
            titlebar_height: if small_window { 50.0 } else { 54.0 },
            content_padding_x: if small_window {
                18.0
            } else if compact_sidebar {
                25.0
            } else if viewport_width <= 1120.0 {
                34.0
            } else {
                48.0
            },
            content_padding_top: if small_window {
                25.0
            } else if compact_sidebar {
                30.0
            } else {
                39.0
            },
            // 底部留白永远跟着播放条走，避免悬浮条盖住最后一行内容。
            content_padding_bottom: player_bar_height + PLAYER_BOTTOM_GAP,
            player_bar_height,
            album_columns: if small_window || compact_sidebar {
                2
            } else {
                4
            },
            playlist_columns: if small_window || compact_sidebar {
                2
            } else {
                4
            },
            quick_columns: if small_window { 2 } else { 3 },
            small: small_window,
        }
    }
}

/// 播放条与内容区底部之间的固定安全间距（参考稿单位）。
pub const PLAYER_BOTTOM_GAP: f32 = 12.0;

/// 首页与专辑库共用的专辑网格卡片宽度（参考稿单位）。
/// 原满列卡片宽度为 274.5，此处直接取缩小后的 192.15。
pub const ALBUM_GRID_CARD_WIDTH: f32 = 192.15;

/// 悬浮播放条的高度（参考稿单位）；渲染与内容底部留白共用这一个来源。
pub fn player_bar_height(viewport_width: f32) -> f32 {
    if viewport_width <= 650.0 {
        76.0
    } else {
        84.0
    }
}

/// 侧栏三档宽度（参考稿单位），比参考稿各宽 5。
pub const SIDEBAR_COMPACT_WIDTH: f32 = 81.0;
pub const SIDEBAR_MEDIUM_WIDTH: f32 = 205.0;
pub const SIDEBAR_WIDE_WIDTH: f32 = 229.0;

// ---------------------------------------------------------------------------
// 圆形头像资料卡（搜索页歌手/用户）
// ---------------------------------------------------------------------------

/// 资料卡列间距。
pub const PROFILE_COLUMN_GAP: f32 = 20.0;
/// 资料卡行间距。
pub const PROFILE_ROW_GAP: f32 = 32.0;
/// 资料卡最小列宽；据此推导列数。
pub const PROFILE_MIN_COLUMN_WIDTH: f32 = 140.0;
/// 头像与名称之间的间距。
pub const PROFILE_AVATAR_NAME_GAP: f32 = 14.0;
/// 名称与关注按钮之间的间距。
pub const PROFILE_NAME_BUTTON_GAP: f32 = 14.0;
/// 关注按钮高度。
pub const PROFILE_BUTTON_HEIGHT: f32 = 30.0;
/// 名称字号（参考稿单位）。
pub const PROFILE_NAME_TEXT_SIZE: f32 = 15.0;

/// 按最小列宽 140、水平间距 20 推导列数；至少 2 列。
pub fn profile_columns(content_width: f32) -> usize {
    let width = content_width.max(0.0);
    let columns = ((width + PROFILE_COLUMN_GAP) / (PROFILE_MIN_COLUMN_WIDTH + PROFILE_COLUMN_GAP))
        .floor() as usize;
    columns.max(2)
}

/// 每列的实际宽度；最后一行不满列时卡片按此宽度绘制，不会被拉伸。
pub fn profile_card_width(content_width: f32, columns: usize) -> f32 {
    let columns = columns.max(1) as f32;
    let content = content_width.max(0.0);
    ((content - PROFILE_COLUMN_GAP * (columns - 1.0)) / columns).max(0.0)
}

/// 头像直径：窄屏固定 90；否则随卡片宽度在 100–120 之间收敛。
pub fn profile_avatar_size(small: bool, card_width: f32) -> f32 {
    if small {
        90.0
    } else {
        (card_width * 0.44).clamp(100.0, 120.0)
    }
}

/// 资料卡整行高度：头像 + 名称 + 按钮 + 行间距。
///
/// 组件内部的间距/字号必须引用上面同一组常量，虚拟滚动才不会错位。
/// 末端的 `PROFILE_ROW_GAP` 是相邻两行卡片之间的实际留白。
pub fn profile_card_row_height(small: bool, card_width: f32) -> Pixels {
    sp(profile_avatar_size(small, card_width))
        + sp(PROFILE_AVATAR_NAME_GAP)
        + line_px(PROFILE_NAME_TEXT_SIZE)
        + sp(PROFILE_NAME_BUTTON_GAP)
        + sp(PROFILE_BUTTON_HEIGHT)
        + sp(PROFILE_ROW_GAP)
}

pub fn color(hex: u32) -> Hsla {
    Hsla::from(rgb(hex))
}

pub fn alpha(hex: u32) -> Hsla {
    Hsla::from(rgba(hex))
}

pub fn set_dark(dark: bool) {
    DARK_THEME.with(|cell| cell.set(dark));
}

pub fn is_dark() -> bool {
    DARK_THEME.with(Cell::get)
}

/// 明暗主题下各选一个色值，调用方不需要自己写判断。
fn themed(light: Hsla, dark: Hsla) -> Hsla {
    if is_dark() {
        dark
    } else {
        light
    }
}

pub fn surface() -> Hsla {
    themed(color(0xF6F6F8), color(0x1B1C21))
}

pub fn sidebar() -> Hsla {
    themed(color(0xEEEEEF1), color(0x17181D))
}

pub fn surface_raised() -> Hsla {
    themed(color(0xFFFFFF), color(0x24252B))
}

pub fn surface_soft() -> Hsla {
    themed(color(0xE9E9ED), color(0x222329))
}

/// 在 sRGB 空间做颜色混合。
///
/// `Lerp for Hsla` 是逐通道插值，透明色 → 饱和色时会经过奇怪的中间色相
/// （例如淡蓝会短暂扫过绿色），做悬停/选中过渡时统一走这里。
pub fn mix(from: Hsla, to: Hsla, t: f32) -> Hsla {
    let t = t.clamp(0.0, 1.0);
    let from = Rgba::from(from);
    let to = Rgba::from(to);
    Rgba {
        r: from.r + (to.r - from.r) * t,
        g: from.g + (to.g - from.g) * t,
        b: from.b + (to.b - from.b) * t,
        a: from.a + (to.a - from.a) * t,
    }
    .into()
}

pub fn surface_group() -> Hsla {
    themed(color(0xEDEDF0), color(0x24252B))
}

pub fn surface_favorites() -> Hsla {
    themed(color(0xECECF0), color(0x222329))
}

pub fn surface_control() -> Hsla {
    themed(color(0xF1F1F4), color(0x292A31))
}

pub fn surface_hover() -> Hsla {
    themed(color(0xE4E4E8), color(0x34353D))
}

/// 按钮中性底色：暗色下必须明显亮于卡片 0x24252B，否则看起来像透明块。
pub fn button_neutral() -> Hsla {
    themed(color(0xF1F1F4), color(0x35363E))
}

/// 按钮中性悬停底色：在 `button_neutral` 上再亮一档，暗色下保持可见的抬升感。
pub fn button_neutral_hover() -> Hsla {
    themed(color(0xE4E4E8), color(0x3F4049))
}

/// 按钮中性按下底色：略暗于悬停态，提供物理按压的沉降反馈。
pub fn button_neutral_active() -> Hsla {
    themed(color(0xDCDCE0), color(0x2C2D34))
}

pub fn text() -> Hsla {
    themed(color(0x1D1D1F), color(0xF1F2F4))
}

pub fn secondary() -> Hsla {
    themed(color(0x626267), color(0xB2B4BD))
}

pub fn muted() -> Hsla {
    themed(color(0x89898F), color(0x888B95))
}

pub fn blue() -> Hsla {
    themed(color(0x0071E3), color(0x75ADFF))
}

pub fn blue_soft() -> Hsla {
    themed(alpha(0x0071E31A), alpha(0x75ADFF26))
}

pub fn blue_hover() -> Hsla {
    themed(color(0x0066CE), color(0x8BB9FF))
}

pub fn blue_active() -> Hsla {
    themed(color(0x005FBC), color(0x5E98E8))
}

pub fn blue_soft_active() -> Hsla {
    themed(alpha(0x0071E333), alpha(0x75ADFF40))
}

/// 选中/聚焦描边：暗色下使用更亮的蓝，保证深底上可见。
pub fn focus_ring() -> Hsla {
    themed(alpha(0x0071E338), alpha(0x75ADFF9E))
}

pub fn selection() -> Hsla {
    themed(alpha(0x0071E3B8), alpha(0x75ADFFB8))
}

pub fn scrollbar_thumb() -> Hsla {
    themed(alpha(0x00000033), alpha(0xFFFFFF24))
}

pub fn switch_thumb() -> Hsla {
    themed(color(0xFFFFFF), color(0xECEEF2))
}

/// 深色模式下所有带文字按钮的统一前景色；浅色下实心按钮同样保留白字。
/// 各中性/语义按钮的浅色原色由下面的入口分别保留，视图层不直接写色值。
pub fn button_foreground() -> Hsla {
    color(0xFFFFFF)
}

/// 中性按钮常态前景：浅色沿用次级文字色，深色为纯白。
pub fn button_neutral_foreground() -> Hsla {
    themed(muted(), button_foreground())
}

/// 中性按钮 hover/激活态及静态中性按钮前景：浅色沿用主文字色，深色为纯白。
/// 过渡两端同色可避免悬停瞬间出现灰字闪烁。
pub fn button_neutral_foreground_hover() -> Hsla {
    themed(text(), button_foreground())
}

/// 选中态按钮前景：浅色保留 Apple 蓝，深色为纯白。
pub fn button_accent_foreground() -> Hsla {
    themed(blue(), button_foreground())
}

/// 实心强调按钮的底色：承载纯白文字。
///
/// 浅色使用 Apple 蓝；深色下纯蓝过于饱和，会从灰蓝面板里“跳出来”，
/// 因此取强调蓝 `0x75ADFF` 向深色底过渡后的低饱和钢蓝。白字对比度
/// 仍保持在 4.7:1 以上，同时与侧栏、按钮中性灰保持同一色调。
pub fn button_accent_background() -> Hsla {
    themed(color(0x0071E3), color(0x4C6C9B))
}

pub fn button_accent_background_hover() -> Hsla {
    themed(color(0x0066CE), color(0x5274A6))
}

pub fn button_accent_background_active() -> Hsla {
    themed(color(0x005FBC), color(0x45618A))
}

/// 次级操作按钮前景：浅色保留次级文字色，深色为纯白。
pub fn button_subtle_foreground() -> Hsla {
    themed(secondary(), button_foreground())
}

/// 弱强调文字按钮前景：浅色保留次级文字色，深色为纯白。
pub fn button_muted_foreground() -> Hsla {
    themed(muted(), button_foreground())
}

/// 危险操作按钮前景：浅色保留原白字，深色同样为纯白。
pub fn button_destructive_foreground() -> Hsla {
    themed(destructive(), button_foreground())
}

/// 封面上的按钮文字：浅色沿用封面白，深色为纯白。
pub fn button_cover_foreground() -> Hsla {
    themed(cover_white(), button_foreground())
}

/// 蓝色实心按钮上的前景色。
pub fn primary_foreground() -> Hsla {
    button_foreground()
}

/// 扫码后等待手机确认时覆盖在二维码上的灰层。
pub fn qr_confirmation_overlay() -> Hsla {
    alpha(0x1D1D1FB8)
}

/// 二维码灰层上的提示文字。
pub fn qr_confirmation_foreground() -> Hsla {
    color(0xFFFFFF)
}

pub fn destructive() -> Hsla {
    themed(color(0xFF3B30), color(0xFF7770))
}

pub fn destructive_hover() -> Hsla {
    themed(color(0xE0352C), color(0xE5484D))
}

pub fn destructive_active() -> Hsla {
    themed(color(0xC92F27), color(0xC93B39))
}

pub fn destructive_soft() -> Hsla {
    themed(alpha(0xFF3B3014), alpha(0xFF5B5221))
}

pub fn destructive_soft_active() -> Hsla {
    themed(alpha(0xFF3B3021), alpha(0xFF5B5238))
}

pub fn destructive_foreground() -> Hsla {
    button_foreground()
}

/// 播放条内控件的悬停色（对齐 --surface-player-hover）。
pub fn player_surface_hover() -> Hsla {
    themed(color(0xBFBFC4), color(0x363740))
}

/// 标题栏用户头像底色与前景。
pub fn user_avatar() -> Hsla {
    themed(color(0xD8D8DC), color(0x3B3D46))
}

pub fn user_avatar_foreground() -> Hsla {
    themed(color(0x4C4C51), color(0xF1F2F4))
}

/// 搜索框清除按钮：暗色下是浅灰 chip + 深色字形。
pub fn search_clear() -> Hsla {
    themed(color(0xB8B8BD), color(0xAEB1BA))
}

pub fn search_clear_hover() -> Hsla {
    themed(color(0x9A9AA0), color(0xD0D2D8))
}

pub fn search_clear_foreground() -> Hsla {
    themed(color(0xFFFFFF), color(0x17181D))
}

pub fn hover_black() -> Hsla {
    themed(alpha(0x0000000B), alpha(0xFFFFFF11))
}

pub fn active_black() -> Hsla {
    themed(alpha(0x00000013), alpha(0xFFFFFF18))
}

pub fn soft_black() -> Hsla {
    themed(alpha(0x00000009), alpha(0xFFFFFF0B))
}

pub fn border_black() -> Hsla {
    themed(alpha(0x0000001A), alpha(0xFFFFFF13))
}

pub fn cover_default() -> Hsla {
    themed(color(0xD7D7DB), color(0x343640))
}

pub fn close_hover() -> Hsla {
    themed(color(0xE5484D), color(0xE5484D))
}

pub fn close_active() -> Hsla {
    themed(color(0xF1707A), color(0xEB6A6E))
}

pub fn cover_white() -> Hsla {
    themed(color(0xF6F6F8), color(0xF1F2F4))
}

pub fn dark_surface() -> Hsla {
    themed(color(0x29292D), color(0x42444D))
}

pub fn volume_empty() -> Hsla {
    themed(color(0x303035), color(0x17181D))
}

/// 播放条上中性图标的前景色（不随按钮底色变化）。
pub fn player_control() -> Hsla {
    themed(color(0x55555B), color(0xB2B4BD))
}

pub fn player_progress_remaining() -> Hsla {
    themed(color(0x303035), color(0x17181D))
}

/// 播放条底色（参考稿里是一条半透明浅灰）。
pub fn player_surface() -> Hsla {
    themed(alpha(0xDEDEE4B8), alpha(0x1B1C21E0))
}

/// 未开启的开关轨道颜色。
pub fn toggle_off() -> Hsla {
    themed(color(0xD1D1D6), color(0x50525C))
}

pub fn immersive_background() -> Hsla {
    themed(color(0x27272A), color(0x101115))
}

pub fn immersive_text() -> Hsla {
    themed(color(0xF5EEEE), color(0xFFFFFF))
}

/// 圆角档位（参考稿像素）：视图层只能组合这些 token，不写死圆角数值。
const RADIUS_XS: f32 = 4.0;
const RADIUS_SM: f32 = 9.0;
const RADIUS_MD: f32 = 13.0;
const RADIUS_LG: f32 = 17.0;
const RADIUS_XL: f32 = 20.0;
const RADIUS_2XL: f32 = 26.0;

pub fn radius_xs() -> Pixels {
    px(RADIUS_XS)
}

pub fn radius_sm() -> Pixels {
    px(RADIUS_SM)
}

pub fn radius_md() -> Pixels {
    px(RADIUS_MD)
}

pub fn radius_lg() -> Pixels {
    px(RADIUS_LG)
}

pub fn radius_xl() -> Pixels {
    px(RADIUS_XL)
}

pub fn radius_2xl() -> Pixels {
    px(RADIUS_2XL)
}

/// 以参考稿 1480×940 为基准的等比缩放系数（沉浸页用，两个方向都要装下）。
///
/// 窗口全屏/变大时整体等比放大（封面、字号、间距、控件），缩小时等比缩小，
/// 避免全屏后内容仍按小窗尺寸绘制。上下限防止在超高分屏或极小窗口里失控。
pub fn ui_scale(window: &Window) -> f32 {
    let viewport = window.viewport_size();
    (viewport.width.as_f32() / 1480.0)
        .min(viewport.height.as_f32() / 940.0)
        .clamp(0.82, 1.65)
}

/// 主窗口的等比缩放系数：只跟宽度走。
///
/// 内容区本身可纵向滚动，窗口变高时不需要放大字号；而横向变宽/变窄时，
/// 标题栏、侧栏、内容网格、播放条应一起等比变化。
pub fn window_scale(window: &Window) -> f32 {
    scale_for_width(window.viewport_size().width.as_f32())
}

/// 宽度对应的缩放系数（纯函数，方便测试）。
pub fn scale_for_width(width: f32) -> f32 {
    (width / 1480.0).clamp(0.85, 1.6)
}

pub fn set_window_scale(scale: f32) {
    WINDOW_SCALE.with(|cell| cell.set(scale));
}

pub fn window_scale_amount() -> f32 {
    WINDOW_SCALE.with(Cell::get)
}

/// 参考稿像素 → 当前窗口缩放后的实际像素。
///
/// 各渲染模块用 `use super::metrics::sp as px;` 别名引入，这样沿用参考稿的
/// `px(...)` 写法即可整体等比缩放，不需要逐个改尺寸。
pub fn sp(value: f32) -> Pixels {
    px(value * window_scale_amount())
}

/// 参考稿字号 → 当前窗口缩放后的实际像素，整体比参考稿放大 3px。
///
/// 只用于 `text_size`，不改变任何尺寸/间距；调用方传入的是参考稿字号。
pub fn text_px(value: f32) -> Pixels {
    px((value + 3.0) * window_scale_amount())
}

/// 与 `text_px` 配套的行高：按放大后的字号留足上下行距，避免中文下行被裁。
pub fn line_px(value: f32) -> Pixels {
    px((value + 3.0) * 1.35 * window_scale_amount())
}

/// 设计稿常量 → 缩放后的标量（用于事件换算等不走 `Pixels` 的地方）。
pub fn scaled(value: f32) -> f32 {
    value * window_scale_amount()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(width: f32) -> Layout {
        Layout::from_size(width, false)
    }

    #[test]
    fn layout_breakpoints_match_the_reference() {
        let wide = layout(1480.0);
        assert_eq!(wide.sidebar_width, 229.0);
        assert_eq!(wide.album_columns, 4);
        assert_eq!(wide.playlist_columns, 4);
        assert_eq!(wide.quick_columns, 3);
        assert!((wide.width - 1480.0).abs() < 0.01);
        assert!(!wide.small);
        // 4 列时约 274 宽。
        assert!((wide.card_width() - 274.5).abs() < 0.01);

        let medium = layout(1000.0);
        assert_eq!(medium.sidebar_width, 205.0);
        assert_eq!(medium.album_columns, 4);
        assert_eq!(medium.playlist_columns, 4);
        assert_eq!(medium.content_padding_x, 34.0);

        let compact = layout(900.0);
        assert_eq!(compact.sidebar_width, 81.0);
        assert_eq!(compact.album_columns, 2);
        assert_eq!(compact.playlist_columns, 2);
        assert_eq!(compact.content_padding_x, 25.0);

        let small = layout(640.0);
        assert_eq!(small.sidebar_width, 81.0);
        assert_eq!(small.album_columns, 2);
        assert_eq!(small.playlist_columns, 2);
        assert_eq!(small.quick_columns, 2);
        assert_eq!(small.titlebar_height, 50.0);
        assert_eq!(small.content_padding_x, 18.0);
        assert!(small.small);
    }

    #[test]
    fn discover_grid_columns_and_card_width_match() {
        for width in [1480.0, 1000.0, 900.0, 640.0] {
            let grid = layout(width);
            assert_eq!(grid.playlist_columns, grid.album_columns);
            assert_eq!(
                grid.card_width_within(grid.playlist_columns, f32::INFINITY),
                grid.card_width()
            );
        }
    }

    #[test]
    fn content_padding_bottom_tracks_player_bar_height() {
        // 宽窗口：84 高播放条 + 12 安全间距。
        assert_eq!(player_bar_height(1480.0), 84.0);
        let wide = layout(1480.0);
        assert_eq!(wide.player_bar_height, 84.0);
        assert_eq!(wide.content_padding_bottom, 96.0);

        // 紧凑窗口：76 高播放条 + 12 安全间距。
        assert_eq!(player_bar_height(640.0), 76.0);
        let small = layout(640.0);
        assert_eq!(small.player_bar_height, 76.0);
        assert_eq!(small.content_padding_bottom, 88.0);
    }

    #[test]
    fn window_scale_follows_width_and_clamps() {
        assert!((scale_for_width(1480.0) - 1.0).abs() < 0.001);
        assert!((scale_for_width(1920.0) - 1920.0 / 1480.0).abs() < 0.001);
        assert_eq!(scale_for_width(600.0), 0.85);
        assert_eq!(scale_for_width(4000.0), 1.6);
    }

    #[test]
    fn profile_grid_metrics_follow_three_breakpoints() {
        // 行高按参考稿单位断言，先把缩放固定为 1。
        set_window_scale(1.0);

        // 宽屏：7 列左右，头像收敛到下限 100。
        let wide = layout(1480.0);
        let wide_columns = profile_columns(wide.content_width());
        let wide_card = profile_card_width(wide.content_width(), wide_columns);
        assert!(wide_columns >= 2);
        assert!(wide_card >= PROFILE_MIN_COLUMN_WIDTH);
        assert_eq!(profile_avatar_size(false, wide_card), 100.0);
        assert!((profile_card_row_height(false, wide_card).as_f32() - 214.30).abs() < 0.01);
        // 满列时卡片宽度之和加间距恰好等于内容宽度，最后一行不拉伸。
        let filled =
            wide_card * wide_columns as f32 + PROFILE_COLUMN_GAP * (wide_columns - 1) as f32;
        assert!((filled - wide.content_width()).abs() < 0.01);

        // ≤900：紧凑侧栏，仍使用 100 的头像。
        let compact = layout(900.0);
        let compact_columns = profile_columns(compact.content_width());
        let compact_card = profile_card_width(compact.content_width(), compact_columns);
        assert!(compact_columns >= 2);
        assert!(compact_card >= PROFILE_MIN_COLUMN_WIDTH);
        assert_eq!(profile_avatar_size(false, compact_card), 100.0);
        assert!((profile_card_row_height(false, compact_card).as_f32() - 214.30).abs() < 0.01);

        // ≤650：走 small 版式，头像固定 90，行高整体少 10。
        let small = layout(640.0);
        let small_columns = profile_columns(small.content_width());
        let small_card = profile_card_width(small.content_width(), small_columns);
        assert!(small_columns >= 2);
        assert!(small_card >= PROFILE_MIN_COLUMN_WIDTH);
        assert_eq!(profile_avatar_size(true, small_card), 90.0);
        assert!((profile_card_row_height(true, small_card).as_f32() - 204.30).abs() < 0.01);
    }

    #[test]
    fn dark_palette_matches_reference() {
        set_dark(true);
        assert_eq!(surface(), color(0x1B1C21));
        assert_eq!(sidebar(), color(0x17181D));
        assert_eq!(text(), color(0xF1F2F4));
        assert_eq!(secondary(), color(0xB2B4BD));
        assert_eq!(blue(), color(0x75ADFF));
        assert_eq!(border_black(), alpha(0xFFFFFF13));

        set_dark(false);
        assert_eq!(blue(), color(0x0071E3));
    }

    #[test]
    fn button_foregrounds_are_white_in_dark_mode() {
        set_dark(true);
        assert_eq!(button_foreground(), color(0xFFFFFF));
        assert_eq!(button_neutral_foreground(), color(0xFFFFFF));
        assert_eq!(button_neutral_foreground_hover(), color(0xFFFFFF));
        assert_eq!(button_accent_foreground(), color(0xFFFFFF));
        assert_eq!(button_subtle_foreground(), color(0xFFFFFF));
        assert_eq!(button_muted_foreground(), color(0xFFFFFF));
        assert_eq!(button_destructive_foreground(), color(0xFFFFFF));
        assert_eq!(button_cover_foreground(), color(0xFFFFFF));
        assert_eq!(primary_foreground(), color(0xFFFFFF));
        assert_eq!(destructive_foreground(), color(0xFFFFFF));
        // hover 两端都必须是白色，否则过渡会出现灰字闪烁。
        assert_eq!(
            mix(
                button_neutral_foreground(),
                button_neutral_foreground_hover(),
                0.5
            ),
            color(0xFFFFFF)
        );

        set_dark(false);
        assert_eq!(button_foreground(), color(0xFFFFFF));
        assert_eq!(button_neutral_foreground(), muted());
        assert_eq!(button_neutral_foreground_hover(), text());
        assert_eq!(button_accent_foreground(), blue());
        assert_eq!(button_subtle_foreground(), secondary());
        assert_eq!(button_muted_foreground(), muted());
        assert_eq!(button_destructive_foreground(), destructive());
        assert_eq!(button_cover_foreground(), cover_white());
    }

    #[test]
    fn solid_accent_backgrounds_keep_white_text_readable() {
        // 深色下实心底色是低饱和钢蓝，既承载白字又不脱离灰蓝面板。
        set_dark(true);
        assert_eq!(button_accent_background(), color(0x4C6C9B));
        assert_eq!(button_accent_background_hover(), color(0x5274A6));
        assert_eq!(button_accent_background_active(), color(0x45618A));

        set_dark(false);
        assert_eq!(button_accent_background(), color(0x0071E3));
        assert_eq!(button_accent_background_hover(), color(0x0066CE));
        assert_eq!(button_accent_background_active(), color(0x005FBC));
    }
}
