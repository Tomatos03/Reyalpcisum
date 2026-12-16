//! 桌面歌词全局配置：设置页写入，OSD 线程每帧读取。

use std::env;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};

/// 主题选择：0 = 跟随系统（auto）；1 = 亮色（light）；2 = 暗色（dark）。
static THEME: AtomicU8 = AtomicU8::new(0);
/// auto 模式下由 X11 侧解析出的实际明暗（0 = 亮色，1 = 暗色）。
/// 未解析前默认暗色，与既有桌面歌词外观一致。
static SYSTEM_DARK: AtomicBool = AtomicBool::new(true);
/// 显示模式：0 = 双行；1 = 单行。
static DISPLAY_MODE: AtomicU8 = AtomicU8::new(0);
/// 双行样式：0 = 交错；1 = 滚动。仅在显示模式为双行时生效。
pub const TWO_LINE_STYLE_ALTERNATE: u8 = 0;
pub const TWO_LINE_STYLE_SCROLL: u8 = 1;
static TWO_LINE_STYLE: AtomicU8 = AtomicU8::new(TWO_LINE_STYLE_ALTERNATE);
static FONT_SIZE: AtomicU8 = AtomicU8::new(28);
static OPACITY: AtomicU8 = AtomicU8::new(85);
/// 背景完全透明时，是否在歌词卡片边缘绘制虚线辅助边框。
static TRANSPARENT_GUIDE: AtomicBool = AtomicBool::new(true);
/// 虚线辅助边框颜色：0 = 灰黑；1 = 白色。
/// 与歌词主题解耦，切换 Light/Dark/Follow system 不改变虚线颜色。
pub const GUIDE_COLOR_GRAY_BLACK: u8 = 0;
pub const GUIDE_COLOR_WHITE: u8 = 1;
pub const GUIDE_RGB_GRAY_BLACK: (u8, u8, u8) = (0x1D, 0x1D, 0x1F);
pub const GUIDE_RGB_WHITE: (u8, u8, u8) = (0xFF, 0xFF, 0xFF);
static TRANSPARENT_GUIDE_COLOR: AtomicU8 = AtomicU8::new(GUIDE_COLOR_WHITE);

/// 尚未演唱的歌词文字颜色；默认白色、完全不透明。
pub const DEFAULT_BASE_RGBA: (u8, u8, u8, u8) = (0xFF, 0xFF, 0xFF, 0xFF);
/// 已演唱 / 当前行活跃文字颜色；默认 Apple 蓝、完全不透明。
pub const DEFAULT_ACTIVE_RGBA: (u8, u8, u8, u8) = (0x00, 0x71, 0xE3, 0xFF);

/// 两个歌词文字颜色都按 `(r << 24) | (g << 16) | (b << 8) | a` 打包，
/// 读写只需一次原子操作；RGB 通道顺序与 [`cosmic_text::Color::rgba`] 一致。
static BASE_RGBA: AtomicU32 = AtomicU32::new(pack_rgba(DEFAULT_BASE_RGBA));
static ACTIVE_RGBA: AtomicU32 = AtomicU32::new(pack_rgba(DEFAULT_ACTIVE_RGBA));

const fn pack_rgba((r, g, b, a): (u8, u8, u8, u8)) -> u32 {
    ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | a as u32
}

const fn unpack_rgba(packed: u32) -> (u8, u8, u8, u8) {
    (
        (packed >> 24) as u8,
        (packed >> 16) as u8,
        (packed >> 8) as u8,
        packed as u8,
    )
}

/// 解析颜色配置：可选 `#` + 6 位（Alpha 视为 255）或 8 位十六进制。
/// 其余输入（长度不符、含非十六进制字符）返回 `None`，由调用方保留默认值。
fn parse_hex_rgba(value: &str) -> Option<(u8, u8, u8, u8)> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    let channel = |index: usize| u8::from_str_radix(hex.get(index..index + 2)?, 16).ok();
    match hex.len() {
        6 => Some((channel(0)?, channel(2)?, channel(4)?, 0xFF)),
        8 => Some((channel(0)?, channel(2)?, channel(4)?, channel(6)?)),
        _ => None,
    }
}

/// 按配置文件的输出规则格式化：Alpha 为 255 时 6 位，否则 8 位小写。
fn hex_rgba_string((r, g, b, a): (u8, u8, u8, u8)) -> String {
    if a == 0xFF {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}
/// 歌词偏移范围（毫秒）。正值让歌词提前，负值让歌词延后。
pub const OFFSET_MIN_MS: i32 = -1000;
pub const OFFSET_MAX_MS: i32 = 1000;
/// 工具栏校准按钮每次点击的微调步进（毫秒）。
pub const OFFSET_STEP_MS: i32 = 100;
static OFFSET_MS: AtomicI32 = AtomicI32::new(0);
static LOCKED: AtomicBool = AtomicBool::new(true);
static PASSTHROUGH: AtomicBool = AtomicBool::new(false);
static LIKED: AtomicBool = AtomicBool::new(false);
/// i32::MIN 表示未保存过位置。
static WINDOW_X: AtomicI32 = AtomicI32::new(i32::MIN);
static WINDOW_Y: AtomicI32 = AtomicI32::new(i32::MIN);

static INIT: OnceLock<()> = OnceLock::new();
static SAVE_LOCK: Mutex<()> = Mutex::new(());
/// UI 子进程不写配置文件：外观快照由 service 统一落盘，避免覆盖 OSD 位置等运行时状态。
static PERSIST: AtomicBool = AtomicBool::new(true);
/// 外观配置版本号：任何会改变渲染结果的 setter 都会递增并唤醒 OSD。
/// 主循环比较版本号即可感知设置页改动，无需每个调用点单独推送命令。
static REVISION: AtomicU32 = AtomicU32::new(0);

fn config_path() -> Option<PathBuf> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("reyalpcisum").join("desktop-lyrics.conf"))
}

fn ensure_init() {
    INIT.get_or_init(load);
}

/// 当前外观版本号。OSD 每帧比较它来发现设置页 / 外部写入的配置变化。
pub fn revision() -> u32 {
    ensure_init();
    REVISION.load(Ordering::Acquire)
}

/// 透明度相关的解析结果，与文件 IO 分离，便于在测试中直接验证。
#[derive(Debug, Default)]
struct TransparencyConfig {
    opacity: Option<u8>,
    transparent_guide: Option<bool>,
}

impl TransparencyConfig {
    fn opacity(&self) -> Option<u8> {
        self.opacity.map(|value| value.min(100))
    }

    /// 缺省时默认开启虚线辅助。
    fn guide(&self) -> bool {
        self.transparent_guide.unwrap_or(true)
    }
}

fn parse_transparency(contents: &str) -> TransparencyConfig {
    let mut parsed = TransparencyConfig::default();
    for line in contents.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "opacity" => {
                if let Ok(value) = value.parse::<u8>() {
                    parsed.opacity = Some(value);
                }
            }
            "transparent_guide" => {
                if let Ok(value) = value.parse::<bool>() {
                    parsed.transparent_guide = Some(value);
                }
            }
            _ => {}
        }
    }
    parsed
}

fn load() {
    let Some(path) = config_path() else { return };
    let Ok(contents) = fs::read_to_string(path) else {
        return;
    };
    let transparency = parse_transparency(&contents);
    for line in contents.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "theme" => parse_u8(value, |v| THEME.store(v.min(2), Ordering::Release)),
            "display_mode" => {
                if let Some(mode) = parse_display_mode(value) {
                    DISPLAY_MODE.store(mode, Ordering::Release);
                }
            }
            "two_line_style" => {
                parse_u8(value, |v| TWO_LINE_STYLE.store(v.min(1), Ordering::Release))
            }
            "font_size" => parse_u8(value, |v| {
                FONT_SIZE.store(v.clamp(16, 48), Ordering::Release)
            }),
            // 透明度相关键统一由 `parse_transparency` 处理。
            "opacity" | "transparent_guide" => {}
            // 缺少该键时保持默认白色；非法值 clamp 到 0..=1。
            "transparent_guide_color" => parse_u8(value, |v| {
                TRANSPARENT_GUIDE_COLOR.store(v.min(GUIDE_COLOR_WHITE), Ordering::Release)
            }),
            // 两个歌词文字颜色独立于主题；解析失败或缺失时保留默认值。
            "base_color" => {
                if let Some(rgba) = parse_hex_rgba(value) {
                    BASE_RGBA.store(pack_rgba(rgba), Ordering::Release);
                }
            }
            "active_color" => {
                if let Some(rgba) = parse_hex_rgba(value) {
                    ACTIVE_RGBA.store(pack_rgba(rgba), Ordering::Release);
                }
            }
            "offset_ms" => parse_i32(value, |v| {
                OFFSET_MS.store(v.clamp(OFFSET_MIN_MS, OFFSET_MAX_MS), Ordering::Release)
            }),
            "locked" => parse_bool(value, |v| LOCKED.store(v, Ordering::Release)),
            "passthrough" => parse_bool(value, |v| PASSTHROUGH.store(v, Ordering::Release)),
            "window_x" => parse_i32(value, |v| WINDOW_X.store(v, Ordering::Release)),
            "window_y" => parse_i32(value, |v| WINDOW_Y.store(v, Ordering::Release)),
            _ => {}
        }
    }
    if let Some(opacity) = transparency.opacity() {
        OPACITY.store(opacity, Ordering::Release);
    }
    TRANSPARENT_GUIDE.store(transparency.guide(), Ordering::Release);
}

fn parse_u8(value: &str, apply: impl Fn(u8)) {
    if let Ok(parsed) = value.parse::<u8>() {
        apply(parsed);
    }
}
fn parse_i32(value: &str, apply: impl Fn(i32)) {
    if let Ok(parsed) = value.parse::<i32>() {
        apply(parsed);
    }
}
fn parse_bool(value: &str, apply: impl Fn(bool)) {
    if let Ok(parsed) = value.parse::<bool>() {
        apply(parsed);
    }
}

/// 解析 `display_mode`：0 = 双行，1 = 单行，其他值一律按单行处理。
fn parse_display_mode(value: &str) -> Option<u8> {
    Some(value.parse::<u8>().ok()?.min(1))
}

/// 递增外观版本号并唤醒 OSD：设置页直接写 config，没有命令通道。
fn bump_revision() {
    REVISION.fetch_add(1, Ordering::Release);
    crate::wakeup::wake();
}

fn save() {
    bump_revision();
    if !PERSIST.load(Ordering::Acquire) {
        return;
    }
    let _guard = match SAVE_LOCK.lock() {
        Ok(guard) => guard,
        Err(_) => return,
    };
    let Some(path) = config_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let contents = format!(
        "theme={}\ndisplay_mode={}\ntwo_line_style={}\nfont_size={}\nopacity={}\ntransparent_guide={}\ntransparent_guide_color={}\nbase_color={}\nactive_color={}\noffset_ms={}\nlocked={}\npassthrough={}\nwindow_x={}\nwindow_y={}\n",
        THEME.load(Ordering::Relaxed),
        DISPLAY_MODE.load(Ordering::Relaxed),
        TWO_LINE_STYLE.load(Ordering::Relaxed),
        FONT_SIZE.load(Ordering::Relaxed),
        OPACITY.load(Ordering::Relaxed),
        TRANSPARENT_GUIDE.load(Ordering::Relaxed),
        TRANSPARENT_GUIDE_COLOR.load(Ordering::Relaxed),
        hex_rgba_string(unpack_rgba(BASE_RGBA.load(Ordering::Relaxed))),
        hex_rgba_string(unpack_rgba(ACTIVE_RGBA.load(Ordering::Relaxed))),
        OFFSET_MS.load(Ordering::Relaxed),
        LOCKED.load(Ordering::Relaxed),
        PASSTHROUGH.load(Ordering::Relaxed),
        WINDOW_X.load(Ordering::Relaxed),
        WINDOW_Y.load(Ordering::Relaxed),
    );
    let tmp = path.with_extension("conf.tmp");
    if fs::write(&tmp, contents).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

pub fn display_mode() -> u8 {
    ensure_init();
    DISPLAY_MODE.load(Ordering::Acquire)
}
pub fn set_display_mode(value: u8) {
    ensure_init();
    DISPLAY_MODE.store(value.min(1), Ordering::Release);
    save();
}

/// 双行样式：0 = 交错，1 = 滚动。只在双行模式下参与渲染。
pub fn two_line_style() -> u8 {
    ensure_init();
    TWO_LINE_STYLE.load(Ordering::Acquire).min(1)
}
pub fn set_two_line_style(value: u8) {
    ensure_init();
    TWO_LINE_STYLE.store(value.min(1), Ordering::Release);
    save();
}

/// 测试中串行访问全局显示模式：并行测试若同时改写会让彼此的断言失效。
#[cfg(test)]
pub(crate) fn display_mode_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 测试中串行访问全局歌词文字颜色，避免与其他配置测试竞争。
#[cfg(test)]
pub(crate) fn color_test_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}
/// 控制本进程是否把设置写回磁盘。
///
/// 拆分模式下 UI 只修改本地原子值并把快照发给 service；唯一写盘方是 service，
/// 否则 UI 的旧 `window_x/window_y` 会覆盖 OSD 刚保存的位置。
/// 必须在任何 setter 之前调用。
pub fn set_persist(value: bool) {
    PERSIST.store(value, Ordering::Release);
}

pub fn font_size() -> f32 {
    ensure_init();
    FONT_SIZE.load(Ordering::Acquire) as f32
}
pub fn set_font_size(value: u8) {
    ensure_init();
    FONT_SIZE.store(value.clamp(16, 48), Ordering::Release);
    save();
}
pub fn opacity() -> u8 {
    ensure_init();
    OPACITY.load(Ordering::Acquire).min(100)
}
pub fn set_opacity(value: u8) {
    ensure_init();
    OPACITY.store(value.min(100), Ordering::Release);
    save();
}
/// 背景是否完全透明：由透明度滑块 100% 决定。
pub fn fully_transparent() -> bool {
    opacity() == 0
}

/// 完全透明时是否绘制虚线辅助边框。
pub fn transparent_guide() -> bool {
    ensure_init();
    TRANSPARENT_GUIDE.load(Ordering::Acquire)
}

pub fn set_transparent_guide(value: bool) {
    ensure_init();
    TRANSPARENT_GUIDE.store(value, Ordering::Release);
    save();
}

/// 虚线辅助边框的颜色选择（0 = 灰黑；1 = 白色）。
pub fn transparent_guide_color() -> u8 {
    ensure_init();
    TRANSPARENT_GUIDE_COLOR.load(Ordering::Acquire)
}

/// 写入虚线颜色；非法值 clamp 到 0..=1 后持久化。
pub fn set_transparent_guide_color(value: u8) {
    ensure_init();
    TRANSPARENT_GUIDE_COLOR.store(value.min(GUIDE_COLOR_WHITE), Ordering::Release);
    save();
}

/// 把颜色选项映射为 RGB；非 0 值统一按白色处理（与 setter / load 的 clamp 一致）。
pub fn guide_rgb_for(value: u8) -> (u8, u8, u8) {
    match value.min(GUIDE_COLOR_WHITE) {
        GUIDE_COLOR_GRAY_BLACK => GUIDE_RGB_GRAY_BLACK,
        _ => GUIDE_RGB_WHITE,
    }
}

/// 当前虚线颜色对应的 RGB。
pub fn transparent_guide_rgb() -> (u8, u8, u8) {
    guide_rgb_for(transparent_guide_color())
}
/// 尚未演唱的歌词文字颜色（RGBA），包括当前行未演唱部分、另一行与滚动下一行。
pub fn base_color() -> (u8, u8, u8, u8) {
    ensure_init();
    unpack_rgba(BASE_RGBA.load(Ordering::Acquire))
}

/// 写入歌词底色；Alpha 原样保留并持久化。
pub fn set_base_color(rgba: (u8, u8, u8, u8)) {
    ensure_init();
    BASE_RGBA.store(pack_rgba(rgba), Ordering::Release);
    save();
}

/// 已演唱 / 当前行活跃歌词文字颜色（RGBA）。
pub fn active_color() -> (u8, u8, u8, u8) {
    ensure_init();
    unpack_rgba(ACTIVE_RGBA.load(Ordering::Acquire))
}

/// 写入活跃歌词颜色；Alpha 原样保留并持久化。
pub fn set_active_color(rgba: (u8, u8, u8, u8)) {
    ensure_init();
    ACTIVE_RGBA.store(pack_rgba(rgba), Ordering::Release);
    save();
}

/// 设置页可修改的完整桌面歌词外观快照。
///
/// OSD 位置/锁定/校准等运行时状态不在其中，由 service 进程私有维护。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LyricsAppearance {
    pub theme: u8,
    pub opacity: u8,
    pub base: (u8, u8, u8, u8),
    pub active: (u8, u8, u8, u8),
    pub display_mode: u8,
    pub two_line_style: u8,
    pub font_size: u8,
    pub transparent_guide: bool,
    pub transparent_guide_color: u8,
}

/// 一次性应用设置页快照。
///
/// 拆分进程后 UI 是唯一的外观写端，service 收到整份快照后只落盘一次；
/// 拖动透明度滑块时避免每帧多次重写配置文件。
/// OSD 位置/锁定/校准等运行时状态仍由 service 私有，不在此快照内。
pub fn apply_appearance(appearance: LyricsAppearance) {
    ensure_init();
    THEME.store(appearance.theme.min(2), Ordering::Release);
    OPACITY.store(appearance.opacity.min(100), Ordering::Release);
    BASE_RGBA.store(pack_rgba(appearance.base), Ordering::Release);
    ACTIVE_RGBA.store(pack_rgba(appearance.active), Ordering::Release);
    DISPLAY_MODE.store(appearance.display_mode.min(1), Ordering::Release);
    TWO_LINE_STYLE.store(appearance.two_line_style.min(1), Ordering::Release);
    FONT_SIZE.store(appearance.font_size.clamp(16, 48), Ordering::Release);
    TRANSPARENT_GUIDE.store(appearance.transparent_guide, Ordering::Release);
    TRANSPARENT_GUIDE_COLOR.store(
        appearance
            .transparent_guide_color
            .min(GUIDE_COLOR_WHITE),
        Ordering::Release,
    );
    save();
}
pub fn offset_ms() -> i32 {
    ensure_init();
    OFFSET_MS.load(Ordering::Acquire)
}
pub fn set_offset_ms(value: i32) {
    ensure_init();
    OFFSET_MS.store(value.clamp(OFFSET_MIN_MS, OFFSET_MAX_MS), Ordering::Release);
    save();
}
/// 在当前全局偏移上增加 `delta_ms`，夹取到范围后保存并返回新值。
/// 工具栏校准按钮统一走这里，避免各处重复实现夹取逻辑。
pub fn adjust_offset_ms(delta_ms: i32) -> i32 {
    ensure_init();
    let next = OFFSET_MS
        .load(Ordering::Acquire)
        .saturating_add(delta_ms)
        .clamp(OFFSET_MIN_MS, OFFSET_MAX_MS);
    OFFSET_MS.store(next, Ordering::Release);
    save();
    next
}
pub fn locked() -> bool {
    ensure_init();
    LOCKED.load(Ordering::Acquire)
}
pub fn set_locked(value: bool) {
    ensure_init();
    LOCKED.store(value, Ordering::Release);
    save();
}
pub fn passthrough() -> bool {
    ensure_init();
    PASSTHROUGH.load(Ordering::Acquire)
}
pub fn set_passthrough(value: bool) {
    ensure_init();
    PASSTHROUGH.store(value, Ordering::Release);
    save();
}
pub fn liked() -> bool {
    LIKED.load(Ordering::Acquire)
}

pub fn window_position() -> Option<(i32, i32)> {
    ensure_init();
    let x = WINDOW_X.load(Ordering::Acquire);
    let y = WINDOW_Y.load(Ordering::Acquire);
    if x == i32::MIN || y == i32::MIN {
        None
    } else {
        Some((x, y))
    }
}

pub fn set_window_position(x: i32, y: i32) {
    ensure_init();
    WINDOW_X.store(x, Ordering::Release);
    WINDOW_Y.store(y, Ordering::Release);
    save();
}
pub fn set_liked(value: bool) {
    LIKED.store(value, Ordering::Release);
    bump_revision();
}

/// 主题选择：0 = auto，1 = light，2 = dark。
pub fn theme() -> u8 {
    ensure_init();
    THEME.load(Ordering::Acquire)
}

pub fn set_theme(value: u8) {
    ensure_init();
    THEME.store(value.min(2), Ordering::Release);
    save();
}

/// 由 X11 侧写入系统明暗（auto 模式使用）。
pub fn set_system_dark(dark: bool) {
    ensure_init();
    SYSTEM_DARK.store(dark, Ordering::Release);
    bump_revision();
}

/// 解析后的实际明暗：显式主题优先，auto 跟随系统。
pub fn resolved_dark() -> bool {
    ensure_init();
    match THEME.load(Ordering::Acquire) {
        1 => false,
        2 => true,
        _ => SYSTEM_DARK.load(Ordering::Acquire),
    }
}

/// 桌面歌词主题调色板：亮/暗两套颜色，全部随 [`resolved_dark`] 解析。
/// 歌词卡片与工具栏都从这里取色，避免各自维护一套亮暗常量。
///
/// 遵守 Apple Style：只用黑白灰三个无彩色；歌词文字颜色由
/// [`base_color`] / [`active_color`] 单独提供，与本主题无关。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemePalette {
    pub dark: bool,
    /// 歌词卡片 / 工具栏胶囊 / tooltip 底色。
    pub background: (u8, u8, u8),
    /// 主文本与主图标色。
    pub text: (u8, u8, u8),
    /// 弱化图标色。
    pub muted: (u8, u8, u8),
    /// 虚线辅助边框 / 分隔线 / hover 圆底色。
    pub outline: (u8, u8, u8),
}

// 同一组亮/暗常量：调色板与十六进制访问器都从这里派生，避免两处颜色漂移。
// 底色 / 虚线色只用于测试比对预解析常量，供色板测试使用。
#[cfg(test)]
const BG_DARK_HEX: &str = "#1c1c1e";
#[cfg(test)]
const BG_LIGHT_HEX: &str = "#f5f5f7";
const TEXT_DARK_HEX: &str = "#f5f5f7";
const TEXT_LIGHT_HEX: &str = "#1d1d1f";
const MUTED_DARK_HEX: &str = "#98989e";
const MUTED_LIGHT_HEX: &str = "#6e6e73";
#[cfg(test)]
const OUTLINE_DARK_HEX: &str = "#ffffff";
#[cfg(test)]
const OUTLINE_LIGHT_HEX: &str = "#1d1d1f";

// 预解析的 RGB：渲染路径每帧多次取调色板，不能每次再做十六进制解析。
// 与上面的 hex 常量必须保持一致。
const BG_DARK: (u8, u8, u8) = (0x1C, 0x1C, 0x1E);
const BG_LIGHT: (u8, u8, u8) = (0xF5, 0xF5, 0xF7);
const TEXT_DARK: (u8, u8, u8) = (0xF5, 0xF5, 0xF7);
const TEXT_LIGHT: (u8, u8, u8) = (0x1D, 0x1D, 0x1F);
const MUTED_DARK: (u8, u8, u8) = (0x98, 0x98, 0x9E);
const MUTED_LIGHT: (u8, u8, u8) = (0x6E, 0x6E, 0x73);
const OUTLINE_DARK: (u8, u8, u8) = (0xFF, 0xFF, 0xFF);
const OUTLINE_LIGHT: (u8, u8, u8) = (0x1D, 0x1D, 0x1F);

/// 解析 `#rrggbb` 为 RGB 三元组；无法解析时回落到黑色。
#[cfg(test)]
fn hex_rgb(hex: &str) -> (u8, u8, u8) {
    let hex = hex.strip_prefix('#').unwrap_or(hex);
    let channel = |index: usize| {
        hex.get(index..index + 2)
            .and_then(|pair| u8::from_str_radix(pair, 16).ok())
            .unwrap_or(0)
    };
    (channel(0), channel(2), channel(4))
}

/// 当前明暗下解析出的桌面歌词调色板。
/// 显式 Light/Dark 覆盖系统；auto 跟随 [`SYSTEM_DARK`]（由 OS 外观写入）。
pub fn theme_palette() -> ThemePalette {
    let dark = resolved_dark();
    if dark {
        ThemePalette {
            dark,
            background: BG_DARK,
            text: TEXT_DARK,
            muted: MUTED_DARK,
            outline: OUTLINE_DARK,
        }
    } else {
        ThemePalette {
            dark,
            background: BG_LIGHT,
            text: TEXT_LIGHT,
            muted: MUTED_LIGHT,
            outline: OUTLINE_LIGHT,
        }
    }
}

/// 主图标色（`#rrggbb`），供工具栏 SVG 栅格化使用，与 `theme_palette().text` 同源。
pub fn ink_hex() -> &'static str {
    if resolved_dark() {
        TEXT_DARK_HEX
    } else {
        TEXT_LIGHT_HEX
    }
}

/// 弱化图标色（`#rrggbb`），与 `theme_palette().muted` 同源。
pub fn muted_hex() -> &'static str {
    if resolved_dark() {
        MUTED_DARK_HEX
    } else {
        MUTED_LIGHT_HEX
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_theme_overrides_system() {
        let _lock = display_mode_test_lock();
        set_system_dark(true);
        set_theme(1);
        assert!(!resolved_dark(), "light 应覆盖系统暗色");
        let light = theme_palette();
        assert!(!light.dark);
        assert_eq!(light.background, (0xF5, 0xF5, 0xF7));
        assert_eq!(light.text, (0x1D, 0x1D, 0x1F));
        assert_eq!(light.muted, (0x6E, 0x6E, 0x73));
        assert_eq!(light.outline, (0x1D, 0x1D, 0x1F));
        assert_eq!(ink_hex(), "#1d1d1f");
        assert_eq!(muted_hex(), "#6e6e73");

        // 显式 Light 不受系统明暗写入影响。
        set_system_dark(false);
        set_system_dark(true);
        assert_eq!(theme_palette(), light, "显式 Light 不应被系统明暗改变");

        set_theme(2);
        assert!(resolved_dark(), "dark 应覆盖系统亮色");

        let dark = theme_palette();
        assert!(dark.dark);
        assert_eq!(dark.background, (0x1C, 0x1C, 0x1E));
        assert_eq!(dark.text, (0xF5, 0xF5, 0xF7));
        assert_eq!(dark.muted, (0x98, 0x98, 0x9E));
        assert_eq!(dark.outline, (0xFF, 0xFF, 0xFF));
        assert_eq!(ink_hex(), "#f5f5f7");
        assert_eq!(muted_hex(), "#98989e");

        // 显式 Dark 同样不受系统明暗写入影响。
        set_system_dark(true);
        set_system_dark(false);
        assert_eq!(theme_palette(), dark, "显式 Dark 不应被系统明暗改变");

        set_system_dark(true);
        set_theme(0);
        assert!(resolved_dark(), "auto 应回到系统值");
        set_system_dark(false);
        assert!(!resolved_dark(), "auto 应跟随系统亮色");
        assert_eq!(theme_palette().background, (0xF5, 0xF5, 0xF7));
        set_theme(0);
        set_system_dark(true);
    }

    #[test]
    fn palette_constants_match_hex_sources() {
        assert_eq!(hex_rgb(BG_DARK_HEX), BG_DARK);
        assert_eq!(hex_rgb(BG_LIGHT_HEX), BG_LIGHT);
        assert_eq!(hex_rgb(TEXT_DARK_HEX), TEXT_DARK);
        assert_eq!(hex_rgb(TEXT_LIGHT_HEX), TEXT_LIGHT);
        assert_eq!(hex_rgb(MUTED_DARK_HEX), MUTED_DARK);
        assert_eq!(hex_rgb(MUTED_LIGHT_HEX), MUTED_LIGHT);
        assert_eq!(hex_rgb(OUTLINE_DARK_HEX), OUTLINE_DARK);
        assert_eq!(hex_rgb(OUTLINE_LIGHT_HEX), OUTLINE_LIGHT);
    }

    #[test]
    fn hex_channel_parsing() {
        assert_eq!(hex_rgb("#1c1c1e"), (0x1C, 0x1C, 0x1E));
        assert_eq!(hex_rgb("98989e"), (0x98, 0x98, 0x9E));
        assert_eq!(hex_rgb("bad"), (0xBA, 0x00, 0x00));
    }

    #[test]
    fn display_mode_clamps_to_known_values() {
        assert_eq!(parse_display_mode("0"), Some(0));
        assert_eq!(parse_display_mode("1"), Some(1));
        assert_eq!(parse_display_mode("2"), Some(1));
        assert_eq!(parse_display_mode("9"), Some(1));
        assert_eq!(parse_display_mode("bad"), None);
    }

    #[test]
    fn set_display_mode_clamps_to_single() {
        let _lock = display_mode_test_lock();
        let original = display_mode();
        set_display_mode(9);
        assert_eq!(display_mode(), 1);
        set_display_mode(0);
        assert_eq!(display_mode(), 0);
        set_display_mode(original);
    }

    #[test]
    fn two_line_style_defaults_to_alternate_and_clamps() {
        assert_eq!(TWO_LINE_STYLE_ALTERNATE, 0);
        let _lock = display_mode_test_lock();
        let original = two_line_style();
        set_two_line_style(9);
        assert_eq!(two_line_style(), 1);
        set_two_line_style(0);
        assert_eq!(two_line_style(), 0);
        set_two_line_style(original);
    }

    #[test]
    fn adjust_offset_ms_steps_and_clamps() {
        let original = offset_ms();

        set_offset_ms(0);
        assert_eq!(adjust_offset_ms(OFFSET_STEP_MS), OFFSET_STEP_MS);
        assert_eq!(offset_ms(), OFFSET_STEP_MS);
        assert_eq!(adjust_offset_ms(-OFFSET_STEP_MS), 0);

        // 上边界：连续加不会超出范围。
        set_offset_ms(OFFSET_MAX_MS - 10);
        assert_eq!(adjust_offset_ms(OFFSET_STEP_MS), OFFSET_MAX_MS);
        assert_eq!(adjust_offset_ms(OFFSET_STEP_MS), OFFSET_MAX_MS);

        // 下边界同理。
        set_offset_ms(OFFSET_MIN_MS + 10);
        assert_eq!(adjust_offset_ms(-OFFSET_STEP_MS), OFFSET_MIN_MS);
        assert_eq!(adjust_offset_ms(-OFFSET_STEP_MS), OFFSET_MIN_MS);

        set_offset_ms(original);
    }

    #[test]
    fn transparent_guide_defaults_on_and_toggles() {
        let _lock = display_mode_test_lock();
        assert!(parse_transparency("").guide(), "无配置时默认开启虚线辅助");

        let original = transparent_guide();
        set_transparent_guide(false);
        assert!(!transparent_guide());
        set_transparent_guide(true);
        assert!(transparent_guide());
        set_transparent_guide(original);
    }

    #[test]
    fn transparency_parses_opacity_and_guide() {
        let parsed = parse_transparency("opacity=85\ntransparent_guide=false\n");
        assert_eq!(parsed.opacity(), Some(85));
        assert!(!parsed.guide());

        // 缺少键时使用默认值。
        let parsed = parse_transparency("");
        assert_eq!(parsed.opacity(), None);
        assert!(parsed.guide());
    }

    #[test]
    fn guide_color_defaults_white_and_clamps() {
        let _lock = display_mode_test_lock();
        let original = transparent_guide_color();

        assert_eq!(guide_rgb_for(GUIDE_COLOR_GRAY_BLACK), GUIDE_RGB_GRAY_BLACK);
        assert_eq!(guide_rgb_for(GUIDE_COLOR_WHITE), GUIDE_RGB_WHITE);
        // 非 0/1 统一按白色处理，与 setter / load 的 clamp 一致。
        assert_eq!(guide_rgb_for(2), GUIDE_RGB_WHITE);
        assert_eq!(guide_rgb_for(255), GUIDE_RGB_WHITE);

        set_transparent_guide_color(2);
        assert_eq!(transparent_guide_color(), GUIDE_COLOR_WHITE);
        set_transparent_guide_color(GUIDE_COLOR_GRAY_BLACK);
        assert_eq!(transparent_guide_color(), GUIDE_COLOR_GRAY_BLACK);
        assert_eq!(transparent_guide_rgb(), GUIDE_RGB_GRAY_BLACK);
        set_transparent_guide_color(GUIDE_COLOR_WHITE);
        assert_eq!(transparent_guide_rgb(), GUIDE_RGB_WHITE);

        set_transparent_guide_color(original);
    }

    #[test]
    fn parse_hex_rgba_accepts_six_and_eight_digits() {
        assert_eq!(parse_hex_rgba("#ffffff"), Some((0xFF, 0xFF, 0xFF, 0xFF)));
        assert_eq!(parse_hex_rgba("#0071E3"), Some((0x00, 0x71, 0xE3, 0xFF)));
        assert_eq!(parse_hex_rgba("#0071e380"), Some((0x00, 0x71, 0xE3, 0x80)));
        assert_eq!(parse_hex_rgba("FFFFFF80"), Some((0xFF, 0xFF, 0xFF, 0x80)));
        // 非法输入一律回退，不 panic。
        assert_eq!(parse_hex_rgba("#fff"), None);
        assert_eq!(parse_hex_rgba("#fffff"), None);
        assert_eq!(parse_hex_rgba("#fffffff"), None);
        assert_eq!(parse_hex_rgba("#gggggg"), None);
        assert_eq!(parse_hex_rgba("#"), None);
        assert_eq!(parse_hex_rgba(""), None);
    }

    #[test]
    fn hex_rgba_string_omits_opaque_alpha() {
        assert_eq!(hex_rgba_string((0xFF, 0xFF, 0xFF, 0xFF)), "#ffffff");
        assert_eq!(hex_rgba_string((0x00, 0x71, 0xE3, 0xFF)), "#0071e3");
        assert_eq!(hex_rgba_string((0x00, 0x71, 0xE3, 0x80)), "#0071e380");
        assert_eq!(hex_rgba_string((0x00, 0x71, 0xE3, 0x00)), "#0071e300");
    }

    #[test]
    fn set_colors_round_trip_including_alpha() {
        let _lock = color_test_lock();
        let base = base_color();
        let active = active_color();

        set_base_color((0x12, 0x34, 0x56, 0x78));
        assert_eq!(base_color(), (0x12, 0x34, 0x56, 0x78));
        set_active_color((0x9A, 0xBC, 0xDE, 0x01));
        assert_eq!(active_color(), (0x9A, 0xBC, 0xDE, 0x01));

        set_base_color(base);
        set_active_color(active);
    }

    #[test]
    fn apply_appearance_writes_all_fields_and_clamps() {
        let _lock = display_mode_test_lock();
        let _color_lock = color_test_lock();
        let original = LyricsAppearance {
            theme: theme(),
            opacity: opacity(),
            base: base_color(),
            active: active_color(),
            display_mode: display_mode(),
            two_line_style: two_line_style(),
            font_size: font_size() as u8,
            transparent_guide: transparent_guide(),
            transparent_guide_color: transparent_guide_color(),
        };

        apply_appearance(LyricsAppearance {
            theme: 9,
            opacity: 255,
            base: (0x12, 0x34, 0x56, 0x78),
            active: (0x9A, 0xBC, 0xDE, 0x01),
            display_mode: 9,
            two_line_style: 9,
            font_size: 1,
            transparent_guide: false,
            transparent_guide_color: 255,
        });
        assert_eq!(theme(), 2);
        assert_eq!(opacity(), 100);
        assert_eq!(base_color(), (0x12, 0x34, 0x56, 0x78));
        assert_eq!(active_color(), (0x9A, 0xBC, 0xDE, 0x01));
        assert_eq!(display_mode(), 1);
        assert_eq!(two_line_style(), 1);
        assert_eq!(font_size(), 16.0);
        assert!(!transparent_guide());
        assert_eq!(transparent_guide_color(), GUIDE_COLOR_WHITE);

        apply_appearance(LyricsAppearance {
            theme: 0,
            opacity: 0,
            base: DEFAULT_BASE_RGBA,
            active: DEFAULT_ACTIVE_RGBA,
            display_mode: 0,
            two_line_style: 0,
            font_size: 255,
            transparent_guide: true,
            transparent_guide_color: 0,
        });
        assert_eq!(theme(), 0);
        assert_eq!(opacity(), 0);
        assert_eq!(base_color(), DEFAULT_BASE_RGBA);
        assert_eq!(active_color(), DEFAULT_ACTIVE_RGBA);
        assert_eq!(display_mode(), 0);
        assert_eq!(two_line_style(), 0);
        assert_eq!(font_size(), 48.0);
        assert!(transparent_guide());
        assert_eq!(transparent_guide_color(), GUIDE_COLOR_GRAY_BLACK);

        let before_restore = revision();
        apply_appearance(original);
        assert_eq!(theme(), original.theme);
        assert_eq!(opacity(), original.opacity);
        assert_eq!(base_color(), original.base);
        assert_eq!(active_color(), original.active);
        assert_eq!(display_mode(), original.display_mode);
        assert_eq!(two_line_style(), original.two_line_style);
        assert_eq!(font_size(), original.font_size as f32);
        assert_eq!(transparent_guide(), original.transparent_guide);
        assert_eq!(
            transparent_guide_color(),
            original.transparent_guide_color
        );
        assert_ne!(revision(), before_restore, "apply_appearance 应递增 revision");
    }
}
