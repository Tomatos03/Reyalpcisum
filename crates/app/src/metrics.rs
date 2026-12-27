//! 参考 HTML 的样式 token：色值、圆角与透明度统一在此声明。

use std::cell::Cell;

use gpui::{px, rgb, rgba, Decorations, Hsla, Pixels, Rgba, Size, Window};

thread_local! {
    /// 当前是否使用暗色主题；由 `AppShell` 按「跟随系统」等设置切换。
    static DARK_THEME: Cell<bool> = const { Cell::new(false) };
}

#[derive(Clone, PartialEq)]
pub struct Layout {
    pub fullscreen: bool,
    /// 实际窗口宽度（逻辑像素），同时用于响应式断点与内容宽度计算。
    pub viewport_width: f32,
    pub sidebar_width: f32,
    pub titlebar_height: f32,
    pub content_padding_x: f32,
    pub content_padding_top: f32,
    /// 内容区底部留白 = 播放条当前高度 + `PLAYER_BOTTOM_GAP`。
    pub content_padding_bottom: f32,
    /// 悬浮播放条的当前高度（逻辑像素），内容留白由它派生。
    pub player_bar_height: f32,
    /// 窄内容区使用紧凑 hero/单列版式；由内容宽度而非窗口宽度决定。
    pub small: bool,
    /// 用户设置：曲目列表使用紧凑行高。只影响列表密度，不缩放版式。
    pub compact_list: bool,
}

/// 真实内容区尺寸：从窗口整体视口尺寸扣除客户端装饰在内容外追加的透明阴影内边距。
///
/// 规则与 gpui-component `WindowBorder` 的内容 padding 保持一致：
/// - 仅 `Decorations::Client` 时扣减；`Server` 等非客户端装饰直接返回原视口；
/// - `client_inset()` 为 `None` 时不扣减；
/// - `tiling` 中已贴边的方向不绘制阴影内边距，对应方向不扣减；
/// - 扣减结果逐轴 clamp 到不小于 0。
pub fn content_size(
    viewport: Size<Pixels>,
    inset: Option<Pixels>,
    decorations: Decorations,
) -> Size<Pixels> {
    let Decorations::Client { tiling } = decorations else {
        return viewport;
    };
    let Some(inset) = inset else {
        return viewport;
    };
    let horizontal =
        (if tiling.left { px(0.0) } else { inset }) + (if tiling.right { px(0.0) } else { inset });
    let vertical =
        (if tiling.top { px(0.0) } else { inset }) + (if tiling.bottom { px(0.0) } else { inset });
    Size {
        width: (viewport.width - horizontal).max(px(0.0)),
        height: (viewport.height - vertical).max(px(0.0)),
    }
}

/// 当前窗口的真实内容区尺寸（不含客户端装饰阴影内边距）。
pub fn window_content_size(window: &Window) -> Size<Pixels> {
    content_size(
        window.viewport_size(),
        window.client_inset(),
        window.window_decorations(),
    )
}

impl Layout {
    pub fn from_window(window: &Window) -> Self {
        let viewport = window_content_size(window);
        Self::from_size(
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            window.is_fullscreen(),
        )
    }

    /// 内容区可用宽度（逻辑像素，已扣除侧栏与左右留白）。
    pub fn content_width(&self) -> f32 {
        (self.viewport_width - self.sidebar_width - 2.0 * self.content_padding_x).max(0.0)
    }

    /// 内容区可用宽度，再叠加页面的最大宽度。
    pub fn content_width_capped(&self, max_content_width: f32) -> f32 {
        self.content_width().min(max_content_width.max(0.0))
    }

    /// 封面/歌单/快捷入口网格：按最小卡片宽度推导列数，再把剩余宽度均分给卡片。
    pub fn cover_grid(&self, max_content_width: f32) -> GridMetrics {
        let content = self.content_width_capped(max_content_width);
        // 窄内容区的最小卡片更小，让最小窗口也能放下 3 列。
        let min_card_width = if content < COVER_NARROW_MIN_CARD_MAX_WIDTH {
            COVER_MIN_CARD_WIDTH_NARROW
        } else {
            COVER_MIN_CARD_WIDTH
        };
        GridMetrics::fit(content, min_card_width, GRID_MAX_COLUMNS)
    }

    /// 专辑网格（首页「音乐库中的专辑」与专辑列表页共用）：宽屏沿用自然列数，
    /// 缩窄后按三阶段规则先缩卡片、触底再减列。
    pub fn album_grid(&self, max_content_width: f32) -> GridMetrics {
        album_grid_metrics(self.content_width_capped(max_content_width))
    }

    /// MV 网格：16:9 卡片比封面更宽，使用独立最小卡片宽度。
    /// 详情页 980px 内容宽度下按 240px 最小宽度最多排 3 列。
    pub fn mv_grid(&self, max_content_width: f32) -> GridMetrics {
        GridMetrics::fit(
            self.content_width_capped(max_content_width),
            MV_MIN_CARD_WIDTH,
            GRID_MAX_COLUMNS,
        )
    }

    /// 按窗口尺寸计算版式。抽成纯函数方便验证断点。
    pub fn from_size(viewport_width: f32, viewport_height: f32, fullscreen: bool) -> Self {
        let chrome_small = viewport_width <= BREAKPOINT_SMALL;
        let compact_sidebar = viewport_width <= BREAKPOINT_COMPACT_SIDEBAR;
        let medium_sidebar = viewport_width <= BREAKPOINT_MEDIUM_SIDEBAR;
        let sidebar_width = sidebar_width_for(viewport_width);
        let content_padding_x = if chrome_small {
            18.0
        } else if compact_sidebar {
            25.0
        } else if medium_sidebar {
            34.0
        } else {
            48.0
        };
        let content_width = (viewport_width - sidebar_width - 2.0 * content_padding_x).max(0.0);
        let player_bar_height = player_bar_height(viewport_height);

        Self {
            fullscreen,
            viewport_width,
            sidebar_width,
            titlebar_height: if chrome_small { 50.0 } else { 54.0 },
            content_padding_x,
            content_padding_top: if chrome_small {
                25.0
            } else if compact_sidebar {
                30.0
            } else {
                39.0
            },
            // 底部留白永远跟着播放条走，避免悬浮条盖住最后一行内容。
            content_padding_bottom: player_bar_height + PLAYER_BOTTOM_GAP,
            player_bar_height,
            // 页面是否走紧凑版式由内容宽度决定，而不是窗口宽度：
            // 侧栏展开后窗口变宽不代表内容区变宽。
            small: content_width < PAGE_SMALL_MAX_WIDTH,
            compact_list: false,
        }
    }

    /// 曲目行是否使用紧凑密度：窄窗口自动紧凑，或用户主动开启紧凑列表。
    pub fn compact_song_rows(&self) -> bool {
        self.small || self.compact_list
    }
}

/// 播放条与内容区底部之间的固定安全间距（逻辑像素）。
pub const PLAYER_BOTTOM_GAP: f32 = 12.0;

/// 窗口小于等于该宽度时，标题栏和外层留白切到紧凑版式。
pub const BREAKPOINT_SMALL: f32 = 800.0;
/// 侧栏保持图标紧凑档的窗口上限：保证侧栏展开时内容区仍能维持同样的列数。
pub const BREAKPOINT_COMPACT_SIDEBAR: f32 = 1030.0;
/// 侧栏从 205 档切到 229 档的窗口上限。
pub const BREAKPOINT_MEDIUM_SIDEBAR: f32 = 1341.0;
/// 沉浸页从上下堆叠切到左右双栏的窗口上限。
pub const BREAKPOINT_IMMERSIVE_NARROW: f32 = 900.0;
/// 沉浸页左右双栏的中间档上限。
pub const BREAKPOINT_IMMERSIVE_MEDIUM: f32 = 1120.0;
/// 播放条使用紧凑控件的高度上限。
pub const BREAKPOINT_PLAYER_COMPACT: f32 = 960.0;
/// 页面内容宽度小于该值时使用紧凑 hero / 单列图表等版式。
pub const PAGE_SMALL_MAX_WIDTH: f32 = 740.0;

/// 网格列间距（逻辑像素）。
pub const GRID_GAP: f32 = 19.0;
/// 封面类卡片（专辑/歌单/快捷入口）的最小宽度；列数确定后卡片会均分剩余宽度。
pub const COVER_MIN_CARD_WIDTH: f32 = 220.0;
/// 单行不足列数、卡片放大占满整行时的宽度上限。
///
/// 不设上限时只有一两张卡片的区块会铺成整行巨幅封面；270 接近常见
/// 自然列宽，也低于卡片缩略图的 320px 请求尺寸，放大后不会糊。
pub const COVER_MAX_CARD_WIDTH: f32 = 270.0;
/// 窄内容区的最小封面卡片宽度：让最小窗口也能放下 3 列。
pub const COVER_MIN_CARD_WIDTH_NARROW: f32 = 200.0;
/// 内容宽度低于该值时改用更小的最小卡片宽度；220px 三列需要 698px。
pub const COVER_NARROW_MIN_CARD_MAX_WIDTH: f32 = 698.0;
/// 专辑网格卡片的三阶段缩放下限：卡片宽度缩到该值后才减少一列。
pub const ALBUM_MIN_CARD_WIDTH: f32 = 170.0;
/// 专辑网格「保持 5 列继续缩卡片」阶段的列数上限。
///
/// 宽屏仍沿用自然列数（6/7/8 列）；窄于自然 5 列后不再回退到自然列数，
/// 而是冻结在 5 列直到卡片缩到 `ALBUM_MIN_CARD_WIDTH`，再逐列下降。
const ALBUM_STAGE_MAX_COLUMNS: usize = 5;
/// 专辑单行不足自然列数时的卡片宽度上限（比 270 更克制，避免一两张铺成巨幅封面）。
pub const ALBUM_SINGLE_ROW_MAX_CARD_WIDTH: f32 = 220.0;
/// 专辑单行按 4 列槽位线性缩放：内容区越窄卡片越小，到 170 后停止。
const ALBUM_SINGLE_ROW_SLOTS: usize = 4;
/// MV 卡片的最小宽度；列数确定后同样均分剩余宽度。
///
/// 980px 详情内容宽度下按此阈值最多排 3 列；缩窄时先缩小卡片，
/// 降到该值后再减少列数，避免 2 列大卡片在中等宽度下留下右侧空白。
pub const MV_MIN_CARD_WIDTH: f32 = 240.0;
/// 网格最大列数，避免超宽屏无限增列。
pub const GRID_MAX_COLUMNS: usize = 8;
/// 网格型页面的最大内容宽度；2560 宽下仍可容纳 8 列。
pub const PAGE_MAX_WIDTH: f32 = 2080.0;
/// 详情页等文本页面的最大内容宽度。
pub const DETAIL_MAX_WIDTH: f32 = 980.0;
/// 设置/个人页的最大内容宽度。
pub const PROFILE_MAX_WIDTH: f32 = 760.0;
/// 登录页卡片的最大宽度。
pub const LOGIN_MAX_WIDTH: f32 = 340.0;

/// 一次网格布局：列数、均分后的卡片宽度与整体宽度。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridMetrics {
    pub columns: usize,
    pub card_width: f32,
    /// 所有列与间距的总宽度；用于容量校验与测试。
    pub width: f32,
}

impl GridMetrics {
    /// 按可用宽度与最小卡片宽度推导列数，再把剩余宽度均分给卡片，避免右侧留白。
    pub fn fit(content_width: f32, min_card_width: f32, max_columns: usize) -> Self {
        let content = content_width.max(0.0);
        // 极端窄的可用宽度下让单卡收进内容区。
        let min_card = min_card_width.max(1.0).min(content.max(1.0));
        let columns = (((content + GRID_GAP) / (min_card + GRID_GAP)).floor() as usize)
            .clamp(1, max_columns.max(1));
        let card =
            ((content - GRID_GAP * columns.saturating_sub(1) as f32) / columns as f32).max(1.0);
        Self {
            columns,
            card_width: card,
            width: grid_width(columns, card, GRID_GAP),
        }
    }
}

/// 专辑网格尺寸（纯函数）：宽屏自然列数 → 5 列缩卡片阶段 → 逐列下降。
///
/// - 宽屏阶段：沿用现有自然列数（最小 220px 卡片、最多 8 列）。
/// - 缩卡片阶段：自然列数不足 5 列后冻结为 5 列，卡片宽度随内容宽度线性缩小；
///   当卡片缩到 `ALBUM_MIN_CARD_WIDTH` 时减少一列并重新均分整行，4 列及以下同理。
/// - 极窄内容区：列数不低于 1，卡片宽度不低于 1px，且不超出可用宽度。
pub fn album_grid_metrics(content_width: f32) -> GridMetrics {
    let content = content_width.max(0.0);
    let natural = (((content + GRID_GAP) / (COVER_MIN_CARD_WIDTH + GRID_GAP)).floor() as usize)
        .clamp(1, GRID_MAX_COLUMNS);
    // 按 170 下限推导的最大列数，只允许在 5 列及以下阶段生效。
    let staged = (((content + GRID_GAP) / (ALBUM_MIN_CARD_WIDTH + GRID_GAP)).floor() as usize)
        .clamp(1, ALBUM_STAGE_MAX_COLUMNS);
    let columns = natural.max(staged).min(GRID_MAX_COLUMNS);
    let card = ((content - GRID_GAP * columns.saturating_sub(1) as f32) / columns as f32).max(1.0);
    GridMetrics {
        columns,
        card_width: card,
        width: grid_width(columns, card, GRID_GAP),
    }
}

/// 解析专辑网格单行不足自然列数时的实际列数与卡片宽度。
///
/// 只有少量专辑时仍收窄列数组成单行，但卡片不再固定放大到旧上限：
/// 宽度按 4 列槽位随内容宽度线性缩小，落在 `[ALBUM_MIN_CARD_WIDTH,
/// ALBUM_SINGLE_ROW_MAX_CARD_WIDTH]` 之间；极窄内容区仍保证不溢出。
pub fn album_single_row_metrics(grid: GridMetrics, item_count: usize, gap: f32) -> (usize, f32) {
    let natural_columns = grid.columns.max(1);
    if item_count == 0 || item_count >= natural_columns {
        return (natural_columns, grid.card_width);
    }
    let content = grid.width.max(0.0);
    let fill = ((content - gap * item_count.saturating_sub(1) as f32) / item_count as f32).max(1.0);
    let slot = ((content - gap * ALBUM_SINGLE_ROW_SLOTS.saturating_sub(1) as f32)
        / ALBUM_SINGLE_ROW_SLOTS as f32)
        .max(1.0);
    let min_card = ALBUM_MIN_CARD_WIDTH.min(fill).max(1.0);
    let card = slot
        .min(ALBUM_SINGLE_ROW_MAX_CARD_WIDTH)
        .max(min_card)
        .min(fill)
        .max(1.0);
    (item_count, card)
}

/// 指定列数下的网格总宽度。
pub fn grid_width(columns: usize, card_width: f32, gap: f32) -> f32 {
    let columns = columns.max(1);
    columns as f32 * card_width.max(1.0) + columns.saturating_sub(1) as f32 * gap.max(0.0)
}

/// 播放条完整高度与随窗口高度开始收缩的阈值。
pub const PLAYER_BAR_HEIGHT: f32 = 84.0;
pub const PLAYER_BAR_SHRINK_MAX_HEIGHT: f32 = 720.0;

/// 悬浮播放条的高度（逻辑像素）；不随窗口宽度变化，
/// 仅当窗口高度低于阈值时随窗口高度线性缩小。
pub fn player_bar_height(viewport_height: f32) -> f32 {
    let scale = (viewport_height / PLAYER_BAR_SHRINK_MAX_HEIGHT).clamp(0.0, 1.0);
    PLAYER_BAR_HEIGHT * scale
}

/// 侧栏三档宽度（逻辑像素），比参考稿各宽 5。
pub const SIDEBAR_COMPACT_WIDTH: f32 = 81.0;
pub const SIDEBAR_MEDIUM_WIDTH: f32 = 205.0;
pub const SIDEBAR_WIDE_WIDTH: f32 = 229.0;
/// 用户手动折叠后的图标栏宽度：比自动紧凑档再窄 5px。
pub const SIDEBAR_COLLAPSED_WIDTH: f32 = 76.0;

/// 按窗口宽度计算基础侧栏宽度。
///
/// 紧凑档固定 81px；中档在 205–229px 之间随窗口宽度连续线性变化；
/// 宽屏档固定 229px。保留浮点精度，拖动窗口时宽度连续变化。
pub fn sidebar_width_for(viewport_width: f32) -> f32 {
    if viewport_width <= BREAKPOINT_COMPACT_SIDEBAR {
        SIDEBAR_COMPACT_WIDTH
    } else if viewport_width <= BREAKPOINT_MEDIUM_SIDEBAR {
        let t = ((viewport_width - BREAKPOINT_COMPACT_SIDEBAR)
            / (BREAKPOINT_MEDIUM_SIDEBAR - BREAKPOINT_COMPACT_SIDEBAR))
            .clamp(0.0, 1.0);
        SIDEBAR_MEDIUM_WIDTH + (SIDEBAR_WIDE_WIDTH - SIDEBAR_MEDIUM_WIDTH) * t
    } else {
        SIDEBAR_WIDE_WIDTH
    }
}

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
/// 名称字号（逻辑像素）。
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
    px(profile_avatar_size(small, card_width))
        + px(PROFILE_AVATAR_NAME_GAP)
        + line_px(PROFILE_NAME_TEXT_SIZE)
        + px(PROFILE_NAME_BUTTON_GAP)
        + px(PROFILE_BUTTON_HEIGHT)
        + px(PROFILE_ROW_GAP)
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

/// 榜单预览前三名的序号色：金、银、铜。
pub fn rank_gold() -> Hsla {
    themed(color(0xA16A00), color(0xFFC857))
}

pub fn rank_silver() -> Hsla {
    themed(color(0x5F6B7A), color(0xC5CEDB))
}

pub fn rank_bronze() -> Hsla {
    themed(color(0x9A562C), color(0xE39A68))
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

/// 危险操作按钮前景：浅色保留原白字，深色同样为纯白。
pub fn button_destructive_foreground() -> Hsla {
    themed(destructive(), button_foreground())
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

/// 字号在参考稿基础上的整体抬高量（逻辑像素）。
///
/// 视觉验收需要统一调整字号时只改这一个常量。
const FONT_BASE_BUMP: f32 = 3.0;
/// 行高相对字号的倍率。
const LINE_HEIGHT_RATIO: f32 = 1.35;

/// 参考稿字号 → 固定逻辑字号。
pub fn text_px(value: f32) -> Pixels {
    px(value + FONT_BASE_BUMP)
}

/// 与 `text_px` 配套的固定行高。
pub fn line_px(value: f32) -> Pixels {
    px((value + FONT_BASE_BUMP) * LINE_HEIGHT_RATIO)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(width: f32) -> Layout {
        Layout::from_size(width, 900.0, false)
    }

    fn tiling(top: bool, left: bool, right: bool, bottom: bool) -> Decorations {
        Decorations::Client {
            tiling: gpui::Tiling {
                top,
                left,
                right,
                bottom,
            },
        }
    }

    #[test]
    fn content_size_deducts_client_shadow_padding_only_on_untiled_sides() {
        let viewport = gpui::size(px(1419.0), px(817.0));
        let inset = Some(px(20.0));

        // 未贴边的客户端装饰：四边各扣 20（阴影内边距）。
        let untitled = tiling(false, false, false, false);
        assert_eq!(
            content_size(viewport, inset, untitled),
            gpui::size(px(1379.0), px(777.0))
        );

        // 仅左贴边：只扣右、上、下三边。
        assert_eq!(
            content_size(viewport, inset, tiling(false, true, false, false)),
            gpui::size(px(1399.0), px(777.0))
        );
        // 贴上、左：仅扣右、下。
        assert_eq!(
            content_size(viewport, inset, tiling(true, true, false, false)),
            gpui::size(px(1399.0), px(797.0))
        );
        // 贴右、下：仅扣左、上。
        assert_eq!(
            content_size(viewport, inset, tiling(false, false, true, true)),
            gpui::size(px(1399.0), px(797.0))
        );

        // 四边全贴边：不扣减。
        assert_eq!(
            content_size(viewport, inset, tiling(true, true, true, true)),
            viewport
        );
        assert_eq!(
            content_size(
                viewport,
                inset,
                Decorations::Client {
                    tiling: gpui::Tiling::tiled(),
                }
            ),
            viewport
        );

        // 尚未设置 client_inset 或服务端装饰：直接返回原视口。
        assert_eq!(content_size(viewport, None, untitled), viewport);
        assert_eq!(content_size(viewport, inset, Decorations::Server), viewport);

        // 扣减后不为负。
        let tiny = gpui::size(px(25.0), px(10.0));
        assert_eq!(
            content_size(tiny, inset, untitled),
            gpui::size(px(0.0), px(0.0))
        );
        assert_eq!(
            content_size(gpui::size(px(30.0), px(50.0)), inset, untitled),
            gpui::size(px(0.0), px(10.0))
        );
    }

    #[test]
    fn layout_from_real_content_size_matches_reference_geometry() {
        // 1419×817 surface 扣 2×20 阴影后真实内容区为 1379×777。
        let viewport = content_size(
            gpui::size(px(1419.0), px(817.0)),
            Some(px(20.0)),
            tiling(false, false, false, false),
        );
        let layout = Layout::from_size(viewport.width.as_f32(), viewport.height.as_f32(), false);
        assert_eq!(viewport.width.as_f32(), 1379.0);
        assert_eq!(viewport.height.as_f32(), 777.0);
        assert_eq!(layout.sidebar_width, 229.0);
        assert!((layout.viewport_width - layout.sidebar_width - 1150.0).abs() < 0.01);
        // 设置页 760 最大宽度可在内容区内居中（内容宽度足够）。
        assert_eq!(
            layout.content_width_capped(PROFILE_MAX_WIDTH),
            PROFILE_MAX_WIDTH
        );
    }

    #[test]
    fn layout_breakpoints_match_the_reference() {
        let wide = layout(1480.0);
        assert_eq!(wide.sidebar_width, 229.0);
        assert!((wide.viewport_width - 1480.0).abs() < 0.01);
        assert!(!wide.small);

        let medium = layout(1100.0);
        assert!((medium.sidebar_width - 210.402).abs() < 0.01);
        assert_eq!(medium.content_padding_x, 34.0);

        let compact = layout(900.0);
        assert_eq!(compact.sidebar_width, 81.0);
        assert_eq!(compact.content_padding_x, 25.0);

        let small = layout(800.0);
        assert_eq!(small.sidebar_width, 81.0);
        assert_eq!(small.titlebar_height, 50.0);
        assert_eq!(small.content_padding_x, 18.0);
        assert!(small.small);

        // 侧栏切档的边界：内容宽度不下降，列数保持 3。
        let before_medium = layout(1030.0);
        let after_medium = layout(1031.0);
        assert_eq!(before_medium.sidebar_width, 81.0);
        assert!((after_medium.sidebar_width - 205.077).abs() < 0.01);
        assert!(before_medium.cover_grid(PAGE_MAX_WIDTH).columns >= 3);
        assert_eq!(
            after_medium.cover_grid(PAGE_MAX_WIDTH).columns,
            before_medium.cover_grid(PAGE_MAX_WIDTH).columns
        );

        let before_wide = layout(1341.0);
        let after_wide = layout(1342.0);
        assert_eq!(before_wide.sidebar_width, 229.0);
        assert_eq!(after_wide.sidebar_width, 229.0);
        assert_eq!(
            after_wide.cover_grid(PAGE_MAX_WIDTH).columns,
            before_wide.cover_grid(PAGE_MAX_WIDTH).columns
        );
    }

    #[test]
    fn sidebar_width_shrinks_linearly_across_medium_range() {
        assert_eq!(layout(1000.0).sidebar_width, SIDEBAR_COMPACT_WIDTH);
        assert_eq!(layout(1030.0).sidebar_width, SIDEBAR_COMPACT_WIDTH);

        let at_1031 = layout(1031.0).sidebar_width;
        assert!((at_1031 - 205.077).abs() < 0.001);
        assert!(at_1031 > SIDEBAR_MEDIUM_WIDTH);

        let at_1100 = layout(1100.0).sidebar_width;
        assert!((at_1100 - 210.402).abs() < 0.001);

        assert_eq!(layout(1341.0).sidebar_width, SIDEBAR_WIDE_WIDTH);
        assert_eq!(layout(1342.0).sidebar_width, SIDEBAR_WIDE_WIDTH);

        // 中档范围内每增加 1px 窗口宽度，侧栏宽度按恒定斜率线性增加。
        // 1030→1031 是从紧凑档 81px 切入中档的断点跳变，不参与斜率检查。
        let slope = (SIDEBAR_WIDE_WIDTH - SIDEBAR_MEDIUM_WIDTH)
            / (BREAKPOINT_MEDIUM_SIDEBAR - BREAKPOINT_COMPACT_SIDEBAR);
        let mut previous = at_1031;
        for width in 1032..=(BREAKPOINT_MEDIUM_SIDEBAR as usize) {
            let current = layout(width as f32).sidebar_width;
            assert!(current > previous, "sidebar width did not grow at {width}");
            assert!(
                ((current - previous) - slope).abs() < 0.005,
                "non-linear sidebar step at {width}: {} vs {slope}",
                current - previous
            );
            previous = current;
        }
        assert_eq!(previous, SIDEBAR_WIDE_WIDTH);
    }

    #[test]
    fn grid_metrics_fill_content_width_with_auto_columns() {
        // 1480：内容宽 1155，4 列，卡片均分剩余宽度到 274.5。
        let wide = layout(1480.0);
        let cover = wide.cover_grid(PAGE_MAX_WIDTH);
        assert_eq!(cover.columns, 4);
        assert!((cover.card_width - 274.5).abs() < 0.01);
        assert!((cover.width - wide.content_width()).abs() < 0.01);

        // 1920：内容宽 1595，6 列，卡片 250。
        let hd = layout(1920.0);
        let cover_hd = hd.cover_grid(PAGE_MAX_WIDTH);
        assert_eq!(cover_hd.columns, 6);
        assert!((cover_hd.card_width - 250.0).abs() < 0.01);
        assert!((cover_hd.width - hd.content_width()).abs() < 0.01);

        // 2560：页面 cap 2080 内 8 列，卡片继续均分。
        let uhd = layout(2560.0).cover_grid(PAGE_MAX_WIDTH);
        assert_eq!(uhd.columns, 8);
        assert!(uhd.width <= PAGE_MAX_WIDTH);
        assert!((uhd.width - PAGE_MAX_WIDTH).abs() < 0.01);

        // 800：最小窗口 3 列，卡片均分 683 的内容宽度。
        let small_layout = layout(800.0);
        let small = small_layout.cover_grid(PAGE_MAX_WIDTH);
        assert_eq!(small.columns, 3);
        assert!((small.card_width - 215.0).abs() < 0.01);
        assert!((small.width - small_layout.content_width()).abs() < 0.01);

        // 901：紧凑侧栏下内容仍有 770，MV 网格 3 列并占满。
        let compact = layout(901.0);
        assert_eq!(compact.sidebar_width, SIDEBAR_COMPACT_WIDTH);
        let mv = compact.mv_grid(PAGE_MAX_WIDTH);
        assert_eq!(mv.columns, 3);
        assert!((mv.card_width - 244.0).abs() < 0.01);
        assert!((mv.width - compact.content_width()).abs() < 0.01);

        // 980 的详情页内容：4 列 230.75，右边缘不再留白。
        let detail = layout(1480.0);
        let detail_grid = GridMetrics::fit(
            detail.content_width_capped(DETAIL_MAX_WIDTH),
            COVER_MIN_CARD_WIDTH,
            GRID_MAX_COLUMNS,
        );
        assert_eq!(detail_grid.columns, 4);
        assert!((detail_grid.width - DETAIL_MAX_WIDTH).abs() < 0.01);

        // 极端窄的内容区：单卡收进可用宽度，不产生水平溢出。
        let tiny = GridMetrics::fit(120.0, COVER_MIN_CARD_WIDTH, GRID_MAX_COLUMNS);
        assert_eq!(tiny.columns, 1);
        assert!(tiny.width <= 120.0);
    }

    #[test]
    fn album_grid_uses_natural_columns_on_wide_windows() {
        // 1501 是宽屏布局下自然进入 5 列的边界：内容宽 1176，5 列卡片 220。
        let five_start = layout(1501.0).album_grid(PAGE_MAX_WIDTH);
        assert_eq!(five_start.columns, 5);
        assert!((five_start.card_width - 220.0).abs() < 0.01);
        assert!((five_start.width - layout(1501.0).content_width()).abs() < 0.01);

        // 1920 自然 6 列 250；2560 在页面 cap 2080 内 8 列。
        let hd = layout(1920.0).album_grid(PAGE_MAX_WIDTH);
        assert_eq!(hd.columns, 6);
        assert!((hd.card_width - 250.0).abs() < 0.01);
        let uhd = layout(2560.0).album_grid(PAGE_MAX_WIDTH);
        assert_eq!(uhd.columns, 8);
        assert!((uhd.width - PAGE_MAX_WIDTH).abs() < 0.01);

        // 宽屏自然列数边界：6*220 + 5*19 = 1415，1740 内容 1415 进入 6 列（卡片 220），
        // 1739 内容 1414 仍是自然 5 列。
        let six_start = layout(1740.0).album_grid(PAGE_MAX_WIDTH);
        assert_eq!(six_start.columns, 6);
        assert!((six_start.card_width - 220.0).abs() < 0.01);
        let below_six = layout(1739.0).album_grid(PAGE_MAX_WIDTH);
        assert_eq!(below_six.columns, 5);
        assert!((below_six.card_width - 267.6).abs() < 0.01);
    }

    #[test]
    fn album_grid_shrinks_five_columns_linearly_then_drops_to_four() {
        // 5 列阶段（宽屏布局）：窗口 1500→1400，内容宽度每减 50，卡片线性减 10。
        let w1500 = layout(1500.0).album_grid(PAGE_MAX_WIDTH);
        let w1450 = layout(1450.0).album_grid(PAGE_MAX_WIDTH);
        let w1400 = layout(1400.0).album_grid(PAGE_MAX_WIDTH);
        assert_eq!((w1500.columns, w1450.columns, w1400.columns), (5, 5, 5));
        assert!((w1500.card_width - 219.8).abs() < 0.01);
        assert!((w1450.card_width - 209.8).abs() < 0.01);
        assert!((w1400.card_width - 199.8).abs() < 0.01);
        assert!(((w1500.card_width - w1450.card_width) - 10.0).abs() < 0.01);
        assert!(((w1450.card_width - w1400.card_width) - 10.0).abs() < 0.01);

        // 1214 窗口处于中档线性侧栏（约 219.20px），内容宽约 926.80：
        // 5 列卡片约 170.16；1213 内容约 925.88，降为 4 列并重新均分。
        let w1214 = layout(1214.0).album_grid(PAGE_MAX_WIDTH);
        assert_eq!(w1214.columns, 5);
        assert!((w1214.card_width - 170.16).abs() < 0.01);
        let w1213 = layout(1213.0).album_grid(PAGE_MAX_WIDTH);
        assert_eq!(w1213.columns, 4);
        assert!((w1213.card_width - 217.22).abs() < 0.01);

        // 纯函数边界：内容宽度 926 为 5 列 170，925 降为 4 列 217。
        let five_bottom = album_grid_metrics(926.0);
        assert_eq!(five_bottom.columns, 5);
        assert!((five_bottom.card_width - 170.0).abs() < 0.01);
        let four_start = album_grid_metrics(925.0);
        assert_eq!(four_start.columns, 4);
        assert!((four_start.card_width - 217.0).abs() < 0.01);
    }

    #[test]
    fn album_grid_repeats_min_width_drop_for_four_three_two_and_one_columns() {
        // 4 列缩到 170 后降 3 列：4*170 + 3*19 = 737。
        let four_bottom = album_grid_metrics(737.0);
        assert_eq!(four_bottom.columns, 4);
        assert!((four_bottom.card_width - 170.0).abs() < 0.01);
        let three_start = album_grid_metrics(736.0);
        assert_eq!(three_start.columns, 3);
        assert!((three_start.card_width - 232.6667).abs() < 0.01);

        // 3 列缩到 170 后降 2 列：3*170 + 2*19 = 548。
        let three_bottom = album_grid_metrics(548.0);
        assert_eq!(three_bottom.columns, 3);
        assert!((three_bottom.card_width - 170.0).abs() < 0.01);
        let two_start = album_grid_metrics(547.0);
        assert_eq!(two_start.columns, 2);
        assert!((two_start.card_width - 264.0).abs() < 0.01);

        // 2 列缩到 170 后降 1 列：2*170 + 19 = 359。
        let two_bottom = album_grid_metrics(359.0);
        assert_eq!(two_bottom.columns, 2);
        assert!((two_bottom.card_width - 170.0).abs() < 0.01);
        let one_start = album_grid_metrics(358.0);
        assert_eq!(one_start.columns, 1);
        assert!((one_start.card_width - 358.0).abs() < 0.01);

        // 最小窗口 800：内容 683，3 列卡片 215，未低于 170。
        let min_window = layout(800.0).album_grid(PAGE_MAX_WIDTH);
        assert_eq!(min_window.columns, 3);
        assert!((min_window.card_width - 215.0).abs() < 0.01);
    }

    #[test]
    fn album_grid_never_overflows_and_handles_tiny_widths() {
        // 从宽到窄连续扫描（内容宽度 2600 → 1）：列数只能持平或减少。
        let mut previous_columns = usize::MAX;
        for step in (2..=5200).rev() {
            let content = step as f32 * 0.5;
            let grid = album_grid_metrics(content);
            assert!(grid.columns >= 1, "columns must be at least 1 at {content}");
            assert!(grid.columns <= GRID_MAX_COLUMNS);
            assert!(grid.card_width >= 1.0, "card width < 1px at {content}");
            assert!(
                grid.width <= content + 0.01,
                "overflow at content {content}: columns={} card={} width={}",
                grid.columns,
                grid.card_width,
                grid.width
            );
            assert!(
                grid.columns <= previous_columns,
                "columns grew while shrinking at {content}: {previous_columns} -> {}",
                grid.columns
            );
            previous_columns = grid.columns;
        }

        // 极窄内容区：1 列、卡片收进可用宽度且至少 1px。
        let narrow = album_grid_metrics(120.0);
        assert_eq!(narrow.columns, 1);
        assert!((narrow.card_width - 120.0).abs() < 0.01);
        let tiny = album_grid_metrics(0.5);
        assert_eq!(tiny.columns, 1);
        assert!(tiny.card_width >= 1.0);
    }

    #[test]
    fn album_single_row_shrinks_linearly_and_uses_smaller_cap() {
        // 1 张专辑也随内容宽度线性缩小：737→170、837→195、937→220。
        let one = |content: f32| album_single_row_metrics(album_grid_metrics(content), 1, GRID_GAP);
        let (c0, w0) = one(737.0);
        let (c1, w1) = one(837.0);
        let (c2, w2) = one(937.0);
        assert_eq!((c0, c1, c2), (1, 1, 1));
        assert!((w0 - 170.0).abs() < 0.01);
        assert!((w1 - 195.0).abs() < 0.01);
        assert!((w2 - 220.0).abs() < 0.01);
        assert!(((w1 - w0) - 25.0).abs() < 0.01);
        assert!(((w2 - w1) - 25.0).abs() < 0.01);

        // 最小窗口 800（内容 683）：1 张和 2 张卡片都不低于 170，且明显小于旧 270。
        let min_grid = layout(800.0).album_grid(PAGE_MAX_WIDTH);
        assert_eq!(album_single_row_metrics(min_grid, 1, GRID_GAP), (1, 170.0));
        assert_eq!(album_single_row_metrics(min_grid, 2, GRID_GAP), (2, 170.0));

        // 宽屏单行封顶 220（旧上限 270），封面高度由 aspect_ratio 同步减小。
        let wide_grid = layout(2560.0).album_grid(PAGE_MAX_WIDTH);
        let (wide_columns, wide_card) = album_single_row_metrics(wide_grid, 1, GRID_GAP);
        assert_eq!(wide_columns, 1);
        assert!((wide_card - ALBUM_SINGLE_ROW_MAX_CARD_WIDTH).abs() < 0.01);
        assert!(wide_card < COVER_MAX_CARD_WIDTH);
    }

    #[test]
    fn album_single_row_never_overflows_narrow_content() {
        for content in [100.0_f32, 200.0, 359.0, 683.0, 760.0, 1200.0, 2080.0] {
            let grid = album_grid_metrics(content);
            for item_count in 1..=grid.columns.saturating_sub(1).min(3) {
                let (columns, card) = album_single_row_metrics(grid, item_count, GRID_GAP);
                assert_eq!(columns, item_count);
                assert!(card >= 1.0);
                let total = columns as f32 * card + (columns - 1) as f32 * GRID_GAP;
                assert!(
                    total <= content + 0.01,
                    "single row overflow at content {content}, items {item_count}: {total}"
                );
            }
            // 极窄内容区退化为自然单列，仍不溢出。
            if grid.columns == 1 {
                let (columns, card) = album_single_row_metrics(grid, 2, GRID_GAP);
                assert_eq!(columns, 1);
                assert!(columns as f32 * card <= content + 0.01);
            }
        }
        // 专辑数量达到自然列数时直接沿用常规网格结果。
        let grid = album_grid_metrics(1200.0);
        assert_eq!(
            album_single_row_metrics(grid, grid.columns, GRID_GAP),
            (grid.columns, grid.card_width)
        );
        assert_eq!(
            album_single_row_metrics(grid, 0, GRID_GAP),
            (grid.columns, grid.card_width)
        );
    }

    #[test]
    fn album_grid_window_width_columns_are_monotonic() {
        let mut previous = 0;
        for width in 800..=3000 {
            let current = Layout::from_size(width as f32, 900.0, false)
                .album_grid(PAGE_MAX_WIDTH)
                .columns;
            assert!(
                current >= previous,
                "album columns dropped at width {width}: {previous} -> {current}"
            );
            previous = current;
        }

        // 窗口缩小时列数单调不增，且始终选择同一公式结果。
        let mut previous_down = usize::MAX;
        for width in (800..=3000).rev() {
            let layout = Layout::from_size(width as f32, 900.0, false);
            let grid = layout.album_grid(PAGE_MAX_WIDTH);
            assert_eq!(
                grid,
                album_grid_metrics(layout.content_width_capped(PAGE_MAX_WIDTH))
            );
            assert!(grid.columns <= previous_down);
            previous_down = grid.columns;
        }
    }

    #[test]
    fn page_small_tracks_content_width_not_viewport() {
        // 800 内容 683 → 紧凑；801 内容 670 → 仍然紧凑。
        assert!(layout(800.0).small);
        assert!(layout(801.0).small);
        // 900 内容 769 → 不再紧凑，避免 901 的 hero 尺寸反向变大。
        assert!(!layout(900.0).small);
        // 740 是内容宽度阈值：870 内容 739 紧凑，871 内容 740 切换。
        assert!(layout(870.0).small);
        assert!(!layout(871.0).small);
    }

    #[test]
    fn grid_columns_are_monotonic_across_breakpoints() {
        // 各档位内部随窗口变宽列数单调不减；1030→1031 的紧凑切中档会因
        // 侧栏 81→205.077 与留白变化而重置内容宽度，允许跨断点回落。
        let mut cover_previous = 0;
        let mut mv_previous = 0;
        for width in 800..=3000 {
            if width == 1031 {
                cover_previous = 0;
                mv_previous = 0;
            }
            let layout = Layout::from_size(width as f32, 900.0, false);
            let cover = layout.cover_grid(PAGE_MAX_WIDTH).columns;
            let mv = layout.mv_grid(PAGE_MAX_WIDTH).columns;
            assert!(
                cover >= cover_previous,
                "cover columns dropped at width {width}: {cover_previous} -> {cover}"
            );
            assert!(
                mv >= mv_previous,
                "mv columns dropped at width {width}: {mv_previous} -> {mv}"
            );
            cover_previous = cover;
            mv_previous = mv;
        }
    }

    #[test]
    fn mv_grid_fills_detail_content_without_right_gap() {
        // 详情页宽度上限 980：3 列卡片应随内容宽度均分并精确铺满。
        let detail = Layout::from_size(1480.0, 900.0, false);
        let detail_grid = detail.mv_grid(DETAIL_MAX_WIDTH);
        assert_eq!(detail_grid.columns, 3);
        assert!((detail_grid.card_width - 314.0).abs() < 0.01);
        assert!((detail_grid.width - DETAIL_MAX_WIDTH).abs() < 0.01);

        // 1180 窗口处于中档线性侧栏（约 216.58px），内容宽约 895.42：3 列并铺满，
        // 不再退化为 2 列大卡片。
        let medium = Layout::from_size(1180.0, 900.0, false);
        let medium_content = medium.content_width_capped(DETAIL_MAX_WIDTH);
        let medium_grid = medium.mv_grid(DETAIL_MAX_WIDTH);
        assert!((medium.sidebar_width - 216.576).abs() < 0.01);
        assert_eq!(medium_grid.columns, 3);
        assert!((medium_grid.width - medium_content).abs() < 0.01);

        // 最小窗口 800 内容 683：2 列约 332，仍铺满内容区。
        let narrow = Layout::from_size(800.0, 900.0, false);
        let narrow_grid = narrow.mv_grid(DETAIL_MAX_WIDTH);
        assert_eq!(narrow_grid.columns, 2);
        assert!((narrow_grid.card_width - 332.0).abs() < 0.01);
        assert!((narrow_grid.width - 683.0).abs() < 0.01);

        // 3→2 列边界：内容 758 为 3 列 240；757 为 2 列 369。
        let three_bottom = Layout::from_size(889.0, 900.0, false);
        let three_grid = three_bottom.mv_grid(DETAIL_MAX_WIDTH);
        assert_eq!(three_grid.columns, 3);
        assert!((three_grid.card_width - 240.0).abs() < 0.01);
        let two_start = Layout::from_size(888.0, 900.0, false);
        let two_grid = two_start.mv_grid(DETAIL_MAX_WIDTH);
        assert_eq!(two_grid.columns, 2);
        assert!((two_grid.card_width - 369.0).abs() < 0.01);

        // 全宽度扫描：详情页列数在各档位内单调、网格铺满内容且不越界。
        // 1030→1031 紧凑切中档会重置内容宽度（3→2 列），之后继续单调回升到 3 列。
        let mut previous_columns = 0;
        for width in 800..=3000 {
            if width == 1031 {
                previous_columns = 0;
            }
            let layout = Layout::from_size(width as f32, 900.0, false);
            let content = layout.content_width_capped(DETAIL_MAX_WIDTH);
            let grid = layout.mv_grid(DETAIL_MAX_WIDTH);
            assert!(
                grid.columns >= previous_columns,
                "mv columns dropped at width {width}: {previous_columns} -> {}",
                grid.columns
            );
            assert!(
                (1..=3).contains(&grid.columns),
                "unexpected mv columns {} at width {width}",
                grid.columns
            );
            assert!(
                (grid.width - content).abs() < 0.01,
                "mv grid does not fill content at width {width}: {} vs {content}",
                grid.width
            );
            if grid.columns > 1 {
                assert!(
                    grid.card_width >= MV_MIN_CARD_WIDTH - 0.01,
                    "mv card below minimum at width {width}: {}",
                    grid.card_width
                );
            }
            previous_columns = grid.columns;
        }
    }

    #[test]
    fn content_padding_bottom_tracks_player_bar_height() {
        // 播放条高度不随窗口宽度变化。
        assert_eq!(player_bar_height(900.0), 84.0);
        assert_eq!(player_bar_height(720.0), 84.0);
        let wide = Layout::from_size(1480.0, 900.0, false);
        assert_eq!(wide.player_bar_height, 84.0);
        assert_eq!(wide.content_padding_bottom, 96.0);
        let narrow = Layout::from_size(800.0, 900.0, false);
        assert_eq!(narrow.player_bar_height, 84.0);
        assert_eq!(narrow.content_padding_bottom, 96.0);

        // 窗口高度低于阈值后按高度线性缩小。
        assert!((player_bar_height(660.0) - 77.0).abs() < 0.01);
        assert!((player_bar_height(600.0) - 70.0).abs() < 0.01);
        let short = Layout::from_size(800.0, 600.0, false);
        assert!((short.player_bar_height - 70.0).abs() < 0.01);
        assert!((short.content_padding_bottom - 82.0).abs() < 0.01);
    }

    #[test]
    fn fixed_tokens_do_not_depend_on_window_width() {
        assert_eq!(px(10.0), px(10.0));
        assert_eq!(text_px(10.0), px(13.0));
        assert_eq!(line_px(10.0), px(13.0 * 1.35));
    }

    #[test]
    fn profile_grid_metrics_follow_three_breakpoints() {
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
        assert_eq!(button_destructive_foreground(), color(0xFFFFFF));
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
        assert_eq!(button_destructive_foreground(), destructive());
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
