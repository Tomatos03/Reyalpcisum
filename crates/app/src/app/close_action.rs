//! 关闭窗口时的行为偏好：询问 / 退出 / 最小化到托盘。
//!
//! 只存一个短字符串到 XDG 配置目录；读写失败静默回退为"每次询问"。

use std::env;
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CloseAction {
    Ask,
    Quit,
    Minimize,
}

impl CloseAction {
    pub(super) const LABELS: [&'static str; 3] = ["Ask every time", "Quit app", "Minimize to tray"];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Ask => Self::LABELS[0],
            Self::Quit => Self::LABELS[1],
            Self::Minimize => Self::LABELS[2],
        }
    }

    pub(super) fn from_label(label: &str) -> Self {
        match label {
            "Quit app" => Self::Quit,
            "Minimize to tray" => Self::Minimize,
            _ => Self::Ask,
        }
    }

    pub(super) fn index(self) -> usize {
        match self {
            Self::Ask => 0,
            Self::Quit => 1,
            Self::Minimize => 2,
        }
    }

    pub(super) fn load() -> Self {
        match config_file()
            .and_then(|path| fs::read_to_string(path).ok())
            .as_deref()
        {
            Some("quit") => Self::Quit,
            Some("tray") => Self::Minimize,
            _ => Self::Ask,
        }
    }

    pub(super) fn save(self) {
        let Some(path) = config_file() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let value = match self {
            Self::Ask => "ask",
            Self::Quit => "quit",
            Self::Minimize => "tray",
        };
        let _ = fs::write(path, value);
    }
}

fn config_file() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|base| base.join("reyalpcisum").join("close-action"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_round_trip() {
        for action in [CloseAction::Ask, CloseAction::Quit, CloseAction::Minimize] {
            assert_eq!(CloseAction::from_label(action.label()), action);
            assert_eq!(CloseAction::LABELS[action.index()], action.label());
        }
        assert_eq!(CloseAction::from_label("unknown"), CloseAction::Ask);
    }
}
