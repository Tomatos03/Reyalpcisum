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
/// 0 = 当前两行逐字推进；1 = 单行；2 = 卡拉 OK 三行；3 = 三行静态。
static DISPLAY_MODE: AtomicU8 = AtomicU8::new(0);
static FONT_SIZE: AtomicU8 = AtomicU8::new(28);
static OPACITY: AtomicU8 = AtomicU8::new(85);
static NO_BACKGROUND: AtomicBool = AtomicBool::new(false);
/// 0 = 居中；1 = 左；2 = 右。
static ALIGNMENT: AtomicU8 = AtomicU8::new(0);
static COLOR: AtomicU32 = AtomicU32::new(0x0071_E3);
static BLUR: AtomicU8 = AtomicU8::new(12);
static OFFSET_MS: AtomicI32 = AtomicI32::new(0);
static LOCKED: AtomicBool = AtomicBool::new(true);
static PASSTHROUGH: AtomicBool = AtomicBool::new(false);
static FOLLOW_PLAYBACK: AtomicBool = AtomicBool::new(true);
static HIDE_WHEN_PAUSED: AtomicBool = AtomicBool::new(false);
static LIKED: AtomicBool = AtomicBool::new(false);
/// i32::MIN 表示未保存过位置。
static WINDOW_X: AtomicI32 = AtomicI32::new(i32::MIN);
static WINDOW_Y: AtomicI32 = AtomicI32::new(i32::MIN);

static INIT: OnceLock<()> = OnceLock::new();
static SAVE_LOCK: Mutex<()> = Mutex::new(());

fn config_path() -> Option<PathBuf> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("reyalpcisum").join("desktop-lyrics.conf"))
}

fn ensure_init() {
    INIT.get_or_init(load);
}

fn load() {
    let Some(path) = config_path() else { return };
    let Ok(contents) = fs::read_to_string(path) else {
        return;
    };
    for line in contents.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "theme" => parse_u8(value, |v| THEME.store(v.min(2), Ordering::Release)),
            "display_mode" => parse_u8(value, |v| DISPLAY_MODE.store(v.min(3), Ordering::Release)),
            "font_size" => parse_u8(value, |v| {
                FONT_SIZE.store(v.clamp(16, 48), Ordering::Release)
            }),
            "opacity" => parse_u8(value, |v| OPACITY.store(v.min(100), Ordering::Release)),
            "no_background" => parse_bool(value, |v| NO_BACKGROUND.store(v, Ordering::Release)),
            "alignment" => parse_u8(value, |v| ALIGNMENT.store(v.min(2), Ordering::Release)),
            "color" => {
                if let Ok(packed) = u32::from_str_radix(value, 16) {
                    COLOR.store(packed, Ordering::Release);
                }
            }
            "blur" => parse_u8(value, |v| BLUR.store(v.min(24), Ordering::Release)),
            "offset_ms" => parse_i32(value, |v| {
                OFFSET_MS.store(v.clamp(-800, 800), Ordering::Release)
            }),
            "locked" => parse_bool(value, |v| LOCKED.store(v, Ordering::Release)),
            "passthrough" => parse_bool(value, |v| PASSTHROUGH.store(v, Ordering::Release)),
            "follow_playback" => parse_bool(value, |v| FOLLOW_PLAYBACK.store(v, Ordering::Release)),
            "hide_when_paused" => {
                parse_bool(value, |v| HIDE_WHEN_PAUSED.store(v, Ordering::Release))
            }
            "window_x" => parse_i32(value, |v| WINDOW_X.store(v, Ordering::Release)),
            "window_y" => parse_i32(value, |v| WINDOW_Y.store(v, Ordering::Release)),
            _ => {}
        }
    }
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

fn save() {
    let _guard = match SAVE_LOCK.lock() {
        Ok(guard) => guard,
        Err(_) => return,
    };
    let Some(path) = config_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let contents = format!(
        "theme={}\ndisplay_mode={}\nfont_size={}\nopacity={}\nno_background={}\nalignment={}\ncolor={:06x}\nblur={}\noffset_ms={}\nlocked={}\npassthrough={}\nfollow_playback={}\nhide_when_paused={}\nwindow_x={}\nwindow_y={}\n",
        THEME.load(Ordering::Relaxed),
        DISPLAY_MODE.load(Ordering::Relaxed),
        FONT_SIZE.load(Ordering::Relaxed),
        OPACITY.load(Ordering::Relaxed),
        NO_BACKGROUND.load(Ordering::Relaxed),
        ALIGNMENT.load(Ordering::Relaxed),
        COLOR.load(Ordering::Relaxed),
        BLUR.load(Ordering::Relaxed),
        OFFSET_MS.load(Ordering::Relaxed),
        LOCKED.load(Ordering::Relaxed),
        PASSTHROUGH.load(Ordering::Relaxed),
        FOLLOW_PLAYBACK.load(Ordering::Relaxed),
        HIDE_WHEN_PAUSED.load(Ordering::Relaxed),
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
    DISPLAY_MODE.store(value.min(3), Ordering::Release);
    save();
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
pub fn no_background() -> bool {
    ensure_init();
    NO_BACKGROUND.load(Ordering::Acquire)
}
pub fn set_no_background(value: bool) {
    ensure_init();
    NO_BACKGROUND.store(value, Ordering::Release);
    save();
}
pub fn alignment() -> u8 {
    ensure_init();
    ALIGNMENT.load(Ordering::Acquire)
}
pub fn set_alignment(value: u8) {
    ensure_init();
    ALIGNMENT.store(value.min(2), Ordering::Release);
    save();
}
pub fn color() -> (u8, u8, u8) {
    ensure_init();
    let packed = COLOR.load(Ordering::Acquire);
    (
        ((packed >> 16) & 0xFF) as u8,
        ((packed >> 8) & 0xFF) as u8,
        (packed & 0xFF) as u8,
    )
}
pub fn set_color(r: u8, g: u8, b: u8) {
    ensure_init();
    COLOR.store(
        ((r as u32) << 16) | ((g as u32) << 8) | b as u32,
        Ordering::Release,
    );
    save();
}
pub fn blur() -> u8 {
    ensure_init();
    BLUR.load(Ordering::Acquire)
}
pub fn set_blur(value: u8) {
    ensure_init();
    BLUR.store(value.min(24), Ordering::Release);
    save();
}
pub fn offset_ms() -> i32 {
    ensure_init();
    OFFSET_MS.load(Ordering::Acquire)
}
pub fn set_offset_ms(value: i32) {
    ensure_init();
    OFFSET_MS.store(value.clamp(-800, 800), Ordering::Release);
    save();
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
pub fn follow_playback() -> bool {
    ensure_init();
    FOLLOW_PLAYBACK.load(Ordering::Acquire)
}
pub fn set_follow_playback(value: bool) {
    ensure_init();
    FOLLOW_PLAYBACK.store(value, Ordering::Release);
    save();
}
pub fn hide_when_paused() -> bool {
    ensure_init();
    HIDE_WHEN_PAUSED.load(Ordering::Acquire)
}
pub fn set_hide_when_paused(value: bool) {
    ensure_init();
    HIDE_WHEN_PAUSED.store(value, Ordering::Release);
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
    SYSTEM_DARK.store(dark, Ordering::Release);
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

/// 歌词背景配色：亮色基于 Apple 白/灰，暗色基于黑灰。
/// 遵守 Apple Style：只用黑白灰三个无彩色，强调色单独由 `color()` 提供。
pub fn background_tint() -> (u8, u8, u8) {
    if resolved_dark() {
        (0x1C, 0x1C, 0x1E)
    } else {
        (0xF5, 0xF5, 0xF7)
    }
}

/// 文本主色：亮色主题用近黑，暗色主题用近白。
pub fn text_ink() -> (u8, u8, u8) {
    if resolved_dark() {
        (0xF5, 0xF5, 0xF7)
    } else {
        (0x1D, 0x1D, 0x1F)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_theme_overrides_system() {
        set_system_dark(true);
        set_theme(1);
        assert!(!resolved_dark(), "light 应覆盖系统暗色");
        assert_eq!(background_tint(), (0xF5, 0xF5, 0xF7));
        assert_eq!(text_ink(), (0x1D, 0x1D, 0x1F));

        set_theme(2);
        assert!(resolved_dark(), "dark 应覆盖系统亮色");
        assert_eq!(background_tint(), (0x1C, 0x1C, 0x1E));

        set_theme(0);
        assert!(resolved_dark(), "auto 应回到系统值");
        set_system_dark(false);
        assert!(!resolved_dark(), "auto 应跟随系统亮色");
        set_theme(0);
        set_system_dark(true);
    }
}
