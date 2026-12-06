//! 应用偏好持久化：用 XDG 配置目录下的纯文本键值文件，避免引入序列化依赖。
//!
//! 关闭行为由 `CloseAction` 单独保存；桌面歌词由 lyrics crate 自己保存。
//! 这里只负责主窗口设置页里的开关、主题和加载方式。

use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::PathBuf;

use super::i18n::LocaleChoice;
use super::state::ThemeChoice;
use reyalpcisum_core::service::dto::AudioQuality;

// 只保留设置页实际提供、且代码会读取的开关。
// normalize/crossfade/history/clear-history/remember-close 此前既无 UI 也无读取方，
// 已从持久化中移除；关窗行为仍由 close-action 文件负责。
pub(super) const AUTOPLAY_QUEUE_KEY: &str = "settings-autoplay-queue";
pub(super) const DESKTOP_LYRICS_ON_START_KEY: &str = "settings-desktop-lyrics-on-start";

pub(super) const DEFAULT_BOOLEANS: [(&'static str, bool); 5] = [
    (AUTOPLAY_QUEUE_KEY, false),
    (DESKTOP_LYRICS_ON_START_KEY, false),
    ("settings-compact", false),
    ("settings-sidebar-collapsed", false),
    ("settings-smooth-scroll", true),
];

pub(super) struct StoredSettings {
    pub(super) booleans: HashMap<&'static str, bool>,
    pub(super) theme: ThemeChoice,
    pub(super) tray_theme: ThemeChoice,
    pub(super) load_more_on_scroll: bool,
    pub(super) output_device: String,
    pub(super) audio_quality: AudioQuality,
    pub(super) locale: LocaleChoice,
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
            theme: ThemeChoice::System,
            tray_theme: ThemeChoice::System,
            load_more_on_scroll: true,
            output_device: String::new(),
            audio_quality: AudioQuality::default(),
            locale: LocaleChoice::En,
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
                    "theme" => settings.theme = theme_from_str(value),
                    "tray-theme" => settings.tray_theme = theme_from_str(value),
                    "load-more" => settings.load_more_on_scroll = value != "button",
                    "output-device" => settings.output_device = value.to_string(),
                    "audio-quality" => settings.audio_quality = AudioQuality::from_level(value),
                    "locale" => settings.locale = LocaleChoice::from_code(value),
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

/// 启动时是否自动开启桌面歌词；默认关闭。
pub(super) fn desktop_lyrics_on_start() -> bool {
    StoredSettings::load()
        .booleans
        .get(DESKTOP_LYRICS_ON_START_KEY)
        .copied()
        .unwrap_or(false)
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

fn config_file() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|base| base.join("reyalpcisum").join("settings"))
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
    fn settings_round_trip() {
        let path = std::env::temp_dir().join(format!(
            "reyalpcisum-settings-test-{}.txt",
            std::process::id()
        ));
        let original = StoredSettings {
            booleans: DEFAULT_BOOLEANS.iter().copied().collect(),
            theme: ThemeChoice::Dark,
            tray_theme: ThemeChoice::Light,
            load_more_on_scroll: false,
            output_device: "alsa_output.usb-headphones".to_string(),
            audio_quality: AudioQuality::Lossless,
            locale: LocaleChoice::ZhCn,
        };
        original.save_to(&path);
        let loaded = StoredSettings::load_from(&path);
        let _ = fs::remove_file(&path);
        assert_eq!(loaded.booleans, original.booleans);
        assert_eq!(loaded.theme, ThemeChoice::Dark);
        assert_eq!(loaded.tray_theme, ThemeChoice::Light);
        assert!(!loaded.load_more_on_scroll);
        assert_eq!(loaded.output_device, "alsa_output.usb-headphones");
        assert_eq!(loaded.audio_quality, AudioQuality::Lossless);
        assert_eq!(loaded.locale, LocaleChoice::ZhCn);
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
    fn desktop_lyrics_on_start_is_disabled_by_default() {
        let settings = StoredSettings::default();
        assert_eq!(
            settings.booleans.get(DESKTOP_LYRICS_ON_START_KEY),
            Some(&false)
        );
    }
}
