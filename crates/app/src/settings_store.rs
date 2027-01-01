//! 应用偏好持久化：用 XDG 配置目录下的纯文本键值文件，避免引入序列化依赖。
//!
//! 关闭行为由 `CloseAction` 单独保存；桌面歌词外观由 lyrics crate 自己保存，
//! 最近开关状态单独写入独立文件以免与 settings 整文件重写互相覆盖。
//! 这里负责主窗口设置页里的开关、主题和加载方式。

use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use super::i18n::LocaleChoice;
use super::state::ThemeChoice;
use super::window_rounding;
use reyalpcisum_core::service::dto::AudioQuality;

// 只保留设置页实际提供、且代码会读取的开关。
// normalize/crossfade/history/clear-history/remember-close 此前既无 UI 也无读取方，
// 已从持久化中移除；关窗行为仍由 close-action 文件负责。
pub(super) const AUTOPLAY_QUEUE_KEY: &str = "settings-autoplay-queue";

pub(super) const DEFAULT_BOOLEANS: [(&'static str, bool); 4] = [
    (AUTOPLAY_QUEUE_KEY, false),
    ("settings-compact", false),
    ("settings-sidebar-collapsed", false),
    ("settings-smooth-scroll", true),
];

/// 启动时桌面歌词的行为：关闭 / 开启 / 跟随上次退出时的状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum DesktopLyricsStartup {
    #[default]
    Off,
    On,
    Remember,
}

impl DesktopLyricsStartup {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "on",
            Self::Remember => "remember",
        }
    }

    pub(super) fn from_str(value: &str) -> Self {
        match value {
            "on" => Self::On,
            "remember" => Self::Remember,
            _ => Self::Off,
        }
    }

    pub(super) fn index(self) -> usize {
        match self {
            Self::Off => 0,
            Self::On => 1,
            Self::Remember => 2,
        }
    }
}

/// 歌曲列表的展示方式：带封面的列表或带序号的列表。
///
/// 由「紧凑列表」开关派生：开启时用序号，关闭时始终用封面。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SongListStyle {
    Cover,
    Index,
}

/// 沉浸式播放页在宽窗（非紧凑模式）下展示的内容：双栏 / 仅歌词 / 仅歌曲信息。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ImmersiveViewMode {
    #[default]
    Both,
    Lyrics,
    Details,
}

impl ImmersiveViewMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Both => "both",
            Self::Lyrics => "lyrics",
            Self::Details => "details",
        }
    }

    pub(crate) fn from_str(value: &str) -> Self {
        match value {
            "lyrics" => Self::Lyrics,
            "details" => Self::Details,
            _ => Self::Both,
        }
    }

    pub(crate) fn index(self) -> usize {
        match self {
            Self::Both => 0,
            Self::Lyrics => 1,
            Self::Details => 2,
        }
    }
}

pub(super) struct StoredSettings {
    pub(super) booleans: HashMap<&'static str, bool>,
    pub(super) desktop_lyrics_startup: DesktopLyricsStartup,
    pub(super) immersive_view_mode: ImmersiveViewMode,
    pub(super) theme: ThemeChoice,
    pub(super) tray_theme: ThemeChoice,
    pub(super) load_more_on_scroll: bool,
    pub(super) output_device: String,
    pub(super) audio_quality: AudioQuality,
    pub(super) locale: LocaleChoice,
    pub(super) window_radius: u16,
}

impl StoredSettings {
    pub(super) fn load() -> Self {
        config_file()
            .map(|path| Self::load_from(&path))
            .unwrap_or_else(Self::default)
    }

    fn default() -> Self {
        Self {
            booleans: DEFAULT_BOOLEANS.iter().copied().collect(),
            desktop_lyrics_startup: DesktopLyricsStartup::Off,
            immersive_view_mode: ImmersiveViewMode::Both,
            theme: ThemeChoice::System,
            tray_theme: ThemeChoice::System,
            load_more_on_scroll: true,
            output_device: String::new(),
            audio_quality: AudioQuality::default(),
            locale: LocaleChoice::En,
            window_radius: window_rounding::DEFAULT_WINDOW_RADIUS,
        }
    }

    fn load_from(path: &std::path::Path) -> Self {
        let mut settings = Self::default();
        let Some(text) = fs::read_to_string(path).ok() else {
            return settings;
        };
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim();
            let value = value.trim();
            if let Some((known, _)) = DEFAULT_BOOLEANS.iter().find(|(name, _)| *name == key) {
                settings.booleans.insert(*known, value == "1");
            } else {
                match key {
                    "desktop-lyrics-on-start" => {
                        settings.desktop_lyrics_startup = DesktopLyricsStartup::from_str(value);
                    }
                    "immersive-view-mode" => {
                        settings.immersive_view_mode = ImmersiveViewMode::from_str(value);
                    }
                    "theme" => settings.theme = theme_from_str(value),
                    "tray-theme" => settings.tray_theme = theme_from_str(value),
                    "load-more" => settings.load_more_on_scroll = value != "button",
                    "output-device" => settings.output_device = value.to_string(),
                    "audio-quality" => settings.audio_quality = AudioQuality::from_level(value),
                    "locale" => settings.locale = LocaleChoice::from_code(value),
                    "window-radius" => settings.window_radius = window_radius_from_str(value),
                    _ => {}
                }
            }
        }
        settings
    }

    pub(super) fn save(&self) {
        if let Some(path) = config_file() {
            self.save_to(&path);
        }
    }

    fn save_to(&self, path: &std::path::Path) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let mut lines: Vec<String> = self
            .booleans
            .iter()
            .map(|(key, value)| format!("{key}={}", if *value { 1 } else { 0 }))
            .collect();
        lines.push(format!(
            "desktop-lyrics-on-start={}",
            self.desktop_lyrics_startup.as_str()
        ));
        lines.push(format!(
            "immersive-view-mode={}",
            self.immersive_view_mode.as_str()
        ));
        lines.push(format!("theme={}", theme_str(self.theme)));
        lines.push(format!("tray-theme={}", theme_str(self.tray_theme)));
        lines.push(format!(
            "load-more={}",
            if self.load_more_on_scroll {
                "scroll"
            } else {
                "button"
            }
        ));
        lines.push(format!("output-device={}", self.output_device));
        lines.push(format!("audio-quality={}", self.audio_quality.level()));
        lines.push(format!("locale={}", self.locale.code()));
        lines.push(format!("window-radius={}", self.window_radius));
        lines.sort();
        let _ = fs::write(path, lines.join("\n"));
    }
}

/// 启动时是否自动播放恢复的队列；默认关闭。
pub(super) fn autoplay_queue_on_start() -> bool {
    StoredSettings::load()
        .booleans
        .get(AUTOPLAY_QUEUE_KEY)
        .copied()
        .unwrap_or(false)
}

/// 启动时桌面歌词的模式；默认关闭。
pub(super) fn desktop_lyrics_startup() -> DesktopLyricsStartup {
    StoredSettings::load().desktop_lyrics_startup
}

/// 按启动模式与上次退出状态解析启动时是否开启桌面歌词。
pub(super) fn resolve_desktop_lyrics_on_start(
    mode: DesktopLyricsStartup,
    last_enabled: bool,
) -> bool {
    match mode {
        DesktopLyricsStartup::Off => false,
        DesktopLyricsStartup::On => true,
        DesktopLyricsStartup::Remember => last_enabled,
    }
}

/// 启动时是否应该开启桌面歌词；读取持久化设置与最近状态。
pub(super) fn desktop_lyrics_should_start() -> bool {
    resolve_desktop_lyrics_on_start(desktop_lyrics_startup(), desktop_lyrics_last_enabled())
}

/// 启动时托盘主题选择；service 在创建托盘前读取。
pub(super) fn tray_theme() -> ThemeChoice {
    StoredSettings::load().tray_theme
}

/// 托盘图标的最近实际明暗；System 模式 portal 不可用时兜底。
pub(super) fn tray_icon_dark_cached() -> Option<bool> {
    tray_icon_dark_file().and_then(|path| read_tray_icon_dark(&path))
}

/// 写入托盘图标实际明暗缓存；目录创建或写入失败时静默忽略。
pub(super) fn save_tray_icon_dark(dark: bool) {
    if let Some(path) = tray_icon_dark_file() {
        write_tray_icon_dark(&path, dark);
    }
}

fn read_tray_icon_dark(path: &Path) -> Option<bool> {
    match fs::read_to_string(path).ok()?.trim() {
        "1" => Some(true),
        "0" => Some(false),
        _ => None,
    }
}

fn write_tray_icon_dark(path: &Path, dark: bool) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, if dark { "1" } else { "0" });
}

/// 桌面歌词最近一次开关状态；独立于 settings 文件，避免 UI 整文件重写时覆盖。
pub(super) fn desktop_lyrics_last_enabled() -> bool {
    desktop_lyrics_state_file()
        .map(|path| read_desktop_lyrics_last_enabled(&path))
        .unwrap_or(false)
}

pub(super) fn save_desktop_lyrics_last_enabled(enabled: bool) {
    if let Some(path) = desktop_lyrics_state_file() {
        write_desktop_lyrics_last_enabled(&path, enabled);
    }
}

fn read_desktop_lyrics_last_enabled(path: &Path) -> bool {
    fs::read_to_string(path)
        .ok()
        .is_some_and(|text| text.trim() == "1")
}

fn write_desktop_lyrics_last_enabled(path: &Path, enabled: bool) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, if enabled { "1" } else { "0" });
}

pub(super) fn theme_index(choice: ThemeChoice) -> usize {
    match choice {
        ThemeChoice::Light => 0,
        ThemeChoice::Dark => 1,
        ThemeChoice::System => 2,
    }
}

fn theme_str(choice: ThemeChoice) -> &'static str {
    match choice {
        ThemeChoice::Light => "light",
        ThemeChoice::Dark => "dark",
        ThemeChoice::System => "system",
    }
}

fn theme_from_str(value: &str) -> ThemeChoice {
    match value {
        "light" => ThemeChoice::Light,
        "dark" => ThemeChoice::Dark,
        _ => ThemeChoice::System,
    }
}

/// 窗口圆角：解析整数并钳制到 0..=上限；缺失或非法值回退默认 16。
fn window_radius_from_str(value: &str) -> u16 {
    value
        .trim()
        .parse::<i64>()
        .map(|radius| radius.clamp(0, i64::from(window_rounding::MAX_WINDOW_RADIUS)) as u16)
        .unwrap_or(window_rounding::DEFAULT_WINDOW_RADIUS)
}

fn config_dir() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|base| base.join("reyalpcisum"))
}

fn config_file() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("settings"))
}

fn desktop_lyrics_state_file() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("desktop-lyrics-enabled"))
}

fn tray_icon_dark_file() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("tray-icon-dark"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_values_round_trip() {
        for choice in [ThemeChoice::Light, ThemeChoice::Dark, ThemeChoice::System] {
            assert_eq!(theme_from_str(theme_str(choice)), choice);
        }
        assert_eq!(theme_from_str("unknown"), ThemeChoice::System);
    }

    #[test]
    fn desktop_lyrics_startup_values_round_trip() {
        for mode in [
            DesktopLyricsStartup::Off,
            DesktopLyricsStartup::On,
            DesktopLyricsStartup::Remember,
        ] {
            assert_eq!(DesktopLyricsStartup::from_str(mode.as_str()), mode);
        }
        assert_eq!(
            DesktopLyricsStartup::from_str("invalid"),
            DesktopLyricsStartup::Off
        );
        assert_eq!(
            DesktopLyricsStartup::from_str(""),
            DesktopLyricsStartup::Off
        );
    }

    #[test]
    fn desktop_lyrics_startup_defaults_to_off() {
        assert_eq!(DesktopLyricsStartup::default(), DesktopLyricsStartup::Off);
        assert_eq!(
            StoredSettings::default().desktop_lyrics_startup,
            DesktopLyricsStartup::Off
        );
    }

    #[test]
    fn desktop_lyrics_startup_resolution() {
        for last in [false, true] {
            assert!(!resolve_desktop_lyrics_on_start(
                DesktopLyricsStartup::Off,
                last
            ));
            assert!(resolve_desktop_lyrics_on_start(
                DesktopLyricsStartup::On,
                last
            ));
            assert_eq!(
                resolve_desktop_lyrics_on_start(DesktopLyricsStartup::Remember, last),
                last
            );
        }
    }

    #[test]
    fn desktop_lyrics_last_enabled_round_trips() {
        let path = std::env::temp_dir().join(format!(
            "reyalpcisum-lyrics-state-test-{}-{}.txt",
            std::process::id(),
            std::thread::current().name().unwrap_or("test")
        ));
        let _ = fs::remove_file(&path);
        assert!(!read_desktop_lyrics_last_enabled(&path));

        write_desktop_lyrics_last_enabled(&path, true);
        assert!(read_desktop_lyrics_last_enabled(&path));
        write_desktop_lyrics_last_enabled(&path, false);
        assert!(!read_desktop_lyrics_last_enabled(&path));

        fs::write(&path, "garbage").unwrap();
        assert!(!read_desktop_lyrics_last_enabled(&path));
        fs::write(&path, "").unwrap();
        assert!(!read_desktop_lyrics_last_enabled(&path));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn tray_icon_dark_cache_round_trips_and_ignores_invalid() {
        let path = std::env::temp_dir().join(format!(
            "reyalpcisum-tray-icon-cache-test-{}.txt",
            std::process::id()
        ));
        let _ = fs::remove_file(&path);
        assert_eq!(read_tray_icon_dark(&path), None);

        write_tray_icon_dark(&path, true);
        assert_eq!(read_tray_icon_dark(&path), Some(true));
        write_tray_icon_dark(&path, false);
        assert_eq!(read_tray_icon_dark(&path), Some(false));

        for bad in ["", "garbage", "2", "true", "-1"] {
            fs::write(&path, bad).unwrap();
            assert_eq!(read_tray_icon_dark(&path), None, "content: {bad:?}");
        }
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn immersive_view_mode_values_round_trip() {
        for mode in [
            ImmersiveViewMode::Both,
            ImmersiveViewMode::Lyrics,
            ImmersiveViewMode::Details,
        ] {
            assert_eq!(ImmersiveViewMode::from_str(mode.as_str()), mode);
        }
        assert_eq!(
            ImmersiveViewMode::from_str("invalid"),
            ImmersiveViewMode::Both
        );
        assert_eq!(ImmersiveViewMode::from_str(""), ImmersiveViewMode::Both);
    }

    #[test]
    fn immersive_view_mode_defaults_to_both() {
        assert_eq!(ImmersiveViewMode::default(), ImmersiveViewMode::Both);
        assert_eq!(
            StoredSettings::default().immersive_view_mode,
            ImmersiveViewMode::Both
        );
    }

    #[test]
    fn immersive_view_mode_index_matches_select_order() {
        assert_eq!(ImmersiveViewMode::Both.index(), 0);
        assert_eq!(ImmersiveViewMode::Lyrics.index(), 1);
        assert_eq!(ImmersiveViewMode::Details.index(), 2);
    }

    #[test]
    fn immersive_view_mode_loads_values_and_falls_back_for_invalid() {
        let path = std::env::temp_dir().join(format!(
            "reyalpcisum-settings-immersive-view-mode-test-{}.txt",
            std::process::id()
        ));
        for (raw, expected) in [
            ("lyrics", ImmersiveViewMode::Lyrics),
            ("details", ImmersiveViewMode::Details),
            ("both", ImmersiveViewMode::Both),
            ("bogus", ImmersiveViewMode::Both),
            ("", ImmersiveViewMode::Both),
        ] {
            fs::write(&path, format!("immersive-view-mode={raw}\n")).unwrap();
            assert_eq!(
                StoredSettings::load_from(&path).immersive_view_mode,
                expected,
                "raw: {raw:?}"
            );
        }
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn settings_round_trip() {
        let path = std::env::temp_dir().join(format!(
            "reyalpcisum-settings-test-{}.txt",
            std::process::id()
        ));
        let original = StoredSettings {
            booleans: DEFAULT_BOOLEANS.iter().copied().collect(),
            desktop_lyrics_startup: DesktopLyricsStartup::Remember,
            immersive_view_mode: ImmersiveViewMode::Details,
            theme: ThemeChoice::Dark,
            tray_theme: ThemeChoice::Light,
            load_more_on_scroll: false,
            output_device: "alsa_output.usb-headphones".to_string(),
            audio_quality: AudioQuality::Lossless,
            locale: LocaleChoice::ZhCn,
            window_radius: 12,
        };
        original.save_to(&path);
        let loaded = StoredSettings::load_from(&path);
        let _ = fs::remove_file(&path);
        assert_eq!(loaded.booleans, original.booleans);
        assert_eq!(
            loaded.desktop_lyrics_startup,
            DesktopLyricsStartup::Remember
        );
        assert_eq!(loaded.immersive_view_mode, ImmersiveViewMode::Details);
        assert_eq!(loaded.theme, ThemeChoice::Dark);
        assert_eq!(loaded.tray_theme, ThemeChoice::Light);
        assert!(!loaded.load_more_on_scroll);
        assert_eq!(loaded.output_device, "alsa_output.usb-headphones");
        assert_eq!(loaded.audio_quality, AudioQuality::Lossless);
        assert_eq!(loaded.locale, LocaleChoice::ZhCn);
        assert_eq!(loaded.window_radius, 12);
    }

    #[test]
    fn window_radius_defaults_to_16() {
        assert_eq!(window_rounding::DEFAULT_WINDOW_RADIUS, 16);
        assert_eq!(window_rounding::MAX_WINDOW_RADIUS, 20);
        assert_eq!(
            StoredSettings::default().window_radius,
            window_rounding::DEFAULT_WINDOW_RADIUS
        );
        let path = std::env::temp_dir().join(format!(
            "reyalpcisum-settings-radius-default-test-{}.txt",
            std::process::id()
        ));
        fs::write(&path, "theme=dark\n").unwrap();
        let loaded = StoredSettings::load_from(&path);
        let _ = fs::remove_file(&path);
        assert_eq!(loaded.window_radius, 16);
    }

    #[test]
    fn window_radius_clamps_out_of_range_and_falls_back_on_invalid() {
        assert_eq!(window_radius_from_str("0"), 0);
        assert_eq!(window_radius_from_str("20"), 20);
        assert_eq!(window_radius_from_str("-5"), 0);
        assert_eq!(window_radius_from_str("999"), 20);
        assert_eq!(window_radius_from_str("abc"), 16);
        assert_eq!(window_radius_from_str(""), 16);

        let path = std::env::temp_dir().join(format!(
            "reyalpcisum-settings-radius-invalid-test-{}.txt",
            std::process::id()
        ));
        fs::write(&path, "window-radius=999\n").unwrap();
        assert_eq!(StoredSettings::load_from(&path).window_radius, 20);
        fs::write(&path, "window-radius=-3\n").unwrap();
        assert_eq!(StoredSettings::load_from(&path).window_radius, 0);
        fs::write(&path, "window-radius=bogus\n").unwrap();
        assert_eq!(StoredSettings::load_from(&path).window_radius, 16);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn defaults_cover_every_boolean_key() {
        let mut keys: Vec<_> = DEFAULT_BOOLEANS.iter().map(|(key, _)| *key).collect();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), DEFAULT_BOOLEANS.len());
    }

    #[test]
    fn autoplay_queue_is_disabled_by_default() {
        let settings = StoredSettings::default();
        assert_eq!(settings.booleans.get(AUTOPLAY_QUEUE_KEY), Some(&false));
    }

    #[test]
    fn invalid_desktop_lyrics_startup_falls_back_to_off() {
        let path = std::env::temp_dir().join(format!(
            "reyalpcisum-settings-invalid-test-{}.txt",
            std::process::id()
        ));
        fs::write(&path, "desktop-lyrics-on-start=bogus\n").unwrap();
        let loaded = StoredSettings::load_from(&path);
        let _ = fs::remove_file(&path);
        assert_eq!(loaded.desktop_lyrics_startup, DesktopLyricsStartup::Off);
    }
}
