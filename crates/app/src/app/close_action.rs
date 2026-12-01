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
