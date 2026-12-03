//! KSNI 系统托盘：菜单点击只发命令，播放状态由视图通过 handle 更新。
//!
//! D-Bus 初始化在普通线程完成；托盘服务由 ksni 自己的后台线程持有。

use std::sync::{mpsc::sync_channel, LazyLock};
use std::time::Duration;

use image::{GenericImageView as _, ImageFormat};
use ksni::blocking::{Handle as TrayHandle, TrayMethods as _};
use ksni::menu::StandardItem;
use ksni::{Category, Icon, MenuItem, Status, ToolTip};
use reyalpcisum_core::library::queue::RepeatMode;
use rust_i18n::t;
use tokio::sync::mpsc::UnboundedSender;

/// 托盘图标是独立简化波形，不从软件图标反色派生；命名按使用场景：
/// light = 亮色面板上的深色图标，dark = 暗色面板上的浅色图标。
const TRAY_LIGHT_22: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/tray/reyalpcisum-tray-light-22.png"
));
const TRAY_LIGHT_44: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/tray/reyalpcisum-tray-light-44.png"
));
const TRAY_DARK_22: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/tray/reyalpcisum-tray-dark-22.png"
));
const TRAY_DARK_44: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/tray/reyalpcisum-tray-dark-44.png"
));

/// SNI 的 pixmap 是网络字节序的 ARGB32。
fn tray_pixmap(png: &[u8]) -> Icon {
    let decoded =
        image::load_from_memory_with_format(png, ImageFormat::Png).expect("内置托盘图标应能解码");
    let (width, height) = decoded.dimensions();
    let rgba = decoded.to_rgba8();
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for pixel in rgba.pixels() {
        let [r, g, b, a] = pixel.0;
        let argb = ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32;
        data.extend_from_slice(&argb.to_be_bytes());
    }
    Icon {
        width: width as i32,
        height: height as i32,
        data,
    }
}

static TRAY_PIXMAPS_LIGHT: LazyLock<Vec<Icon>> =
    LazyLock::new(|| vec![tray_pixmap(TRAY_LIGHT_22), tray_pixmap(TRAY_LIGHT_44)]);
static TRAY_PIXMAPS_DARK: LazyLock<Vec<Icon>> =
    LazyLock::new(|| vec![tray_pixmap(TRAY_DARK_22), tray_pixmap(TRAY_DARK_44)]);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrayCommand {
    ShowMainWindow { token: Option<String> },
    TogglePlayback,
    Previous,
    Next,
    ToggleRepeat,
    AddFavorite,
    Quit,
}

/// SNI 的 activation token 可能比点击事件稍晚到；短重试由 ksni 文档建议。
fn show_window_command() -> TrayCommand {
    let mut token = ksni::current_xdg_activation_token();
    if token.is_none() {
        std::thread::sleep(Duration::from_millis(2));
        token = ksni::current_xdg_activation_token();
    }
    TrayCommand::ShowMainWindow { token }
}

struct TrayState {
    playing: bool,
    title: String,
    repeat: RepeatMode,
    dark_icon: bool,
    /// 当前曲目是否已在“我喜欢的音乐”中；已收藏时菜单项置灰不可点。
    favorited: bool,
    commands: UnboundedSender<TrayCommand>,
}

impl TrayState {
    fn repeat_label(&self) -> String {
        match self.repeat {
            RepeatMode::None => t!("tray.repeat_off").to_string(),
            RepeatMode::All => t!("tray.repeat_all").to_string(),
            RepeatMode::One => t!("tray.repeat_one").to_string(),
        }
    }

    /// 菜单里的播放/暂停项仍使用标准的媒体状态图标；`-symbolic` 让托盘
    /// 按面板前景色重绘为单色图标。
    fn action_icon_name(&self) -> String {
        if self.playing {
            "media-playback-pause-symbolic".into()
        } else {
            "media-playback-start-symbolic".into()
        }
    }
}

impl ksni::Tray for TrayState {
    fn id(&self) -> String {
        "reyalpcisum".into()
    }

    fn category(&self) -> Category {
        Category::ApplicationStatus
    }

    fn status(&self) -> Status {
        Status::Active
    }

    fn title(&self) -> String {
        self.title.clone()
    }

    /// 安装后托盘优先按主题图标名渲染；pixmap 覆盖未安装图标主题的场景。
    fn icon_name(&self) -> String {
        if self.dark_icon {
            "reyalpcisum-tray-dark"
        } else {
            "reyalpcisum-tray-light"
        }
        .into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        if self.dark_icon {
            TRAY_PIXMAPS_DARK.clone()
        } else {
            TRAY_PIXMAPS_LIGHT.clone()
        }
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "Reyalpcisum".into(),
            description: self.title.clone(),
            icon_name: self.icon_name(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.commands.send(show_window_command());
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let toggle_label = if self.playing {
            t!("player.pause")
        } else {
            t!("player.play")
        };
        vec![
            StandardItem {
                label: t!("tray.show_window").to_string(),
                icon_name: "view-restore-symbolic".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.commands.send(show_window_command());
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: toggle_label.into(),
                icon_name: self.action_icon_name(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.commands.send(TrayCommand::TogglePlayback);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: t!("player.previous").to_string(),
                icon_name: "media-skip-backward-symbolic".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.commands.send(TrayCommand::Previous);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: t!("player.next").to_string(),
                icon_name: "media-skip-forward-symbolic".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.commands.send(TrayCommand::Next);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: t!("tray.repeat", label = self.repeat_label()).to_string(),
                icon_name: "media-playlist-repeat-symbolic".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.commands.send(TrayCommand::ToggleRepeat);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: t!("tray.add_favorite").to_string(),
                icon_name: "non-starred-symbolic".into(),
                // 已收藏时置灰：菜单项不再响应点击。
                enabled: !self.favorited,
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.commands.send(TrayCommand::AddFavorite);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: t!("tray.quit").to_string(),
                icon_name: "application-exit-symbolic".into(),
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.commands.send(TrayCommand::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub struct AppTray {
    handle: Option<TrayHandle<TrayState>>,
    dark_icon: bool,
}

impl AppTray {
    /// 启动托盘；失败时记录到标准错误，不影响主界面。
    pub fn start(commands: UnboundedSender<TrayCommand>) -> Self {
        let (tx, rx) = sync_channel(1);
        std::thread::spawn(move || {
            let state = TrayState {
                playing: false,
                title: "Reyalpcisum".into(),
                repeat: RepeatMode::All,
                dark_icon: false,
                favorited: false,
                commands,
            };
            let result = state.spawn().map_err(|error| error.to_string());
            let _ = tx.send(result);
        });

        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(handle)) => Self {
                handle: Some(handle),
                dark_icon: false,
            },
            Ok(Err(error)) => {
                eprintln!("Starting system tray failed: {error}");
                Self {
                    handle: None,
                    dark_icon: false,
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                eprintln!("Starting system tray timed out");
                Self {
                    handle: None,
                    dark_icon: false,
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                eprintln!("Starting system tray failed: worker disconnected");
                Self {
                    handle: None,
                    dark_icon: false,
                }
            }
        }
    }

    /// 切换托盘图标明暗；只在值变化时更新，避免频繁 D-Bus 往返。
    pub fn set_theme(&mut self, dark: bool) {
        if self.dark_icon == dark {
            return;
        }
        self.dark_icon = dark;
        if let Some(handle) = &self.handle {
            handle.update(|state| state.dark_icon = dark);
        }
    }

    /// 只有播放状态或曲目变化时才更新，避免频繁 D-Bus 往返。
    pub fn sync(&self, playing: bool, title: &str, repeat: RepeatMode) {
        if let Some(handle) = &self.handle {
            handle.update(|state| {
                state.playing = playing;
                state.title = title.to_string();
                state.repeat = repeat;
            });
        }
    }

    /// 语言切换后让 SNI 客户端重新读取菜单文案。
    pub fn refresh_labels(&self) {
        if let Some(handle) = &self.handle {
            handle.update(|state| {
                state.title = state.title.clone();
            });
        }
    }

    /// 同步当前曲目的收藏状态；只影响“加入喜欢”菜单项是否可点。
    pub fn set_favorite(&self, favorited: bool) {
        if let Some(handle) = &self.handle {
            handle.update(|state| state.favorited = favorited);
        }
    }

    pub fn shutdown(&self) {
        if let Some(handle) = &self.handle {
            handle.shutdown().wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use ksni::Tray as _;

    use super::*;

    #[test]
    fn tray_pixmaps_cover_both_densities() {
        for icons in [&*TRAY_PIXMAPS_LIGHT, &*TRAY_PIXMAPS_DARK] {
            let sizes: Vec<_> = icons.iter().map(|icon| (icon.width, icon.height)).collect();
            assert_eq!(sizes, [(22, 22), (44, 44)]);
            for icon in icons {
                assert_eq!(icon.data.len(), (icon.width * icon.height * 4) as usize);
            }
        }
        assert_ne!(TRAY_PIXMAPS_LIGHT[0].data, TRAY_PIXMAPS_DARK[0].data);
    }

    fn test_state(playing: bool) -> TrayState {
        let (commands, _rx) = tokio::sync::mpsc::unbounded_channel();
        TrayState {
            playing,
            title: "Reyalpcisum".into(),
            repeat: RepeatMode::All,
            dark_icon: false,
            favorited: false,
            commands,
        }
    }

    #[test]
    fn tray_icon_follows_theme() {
        let light = test_state(false);
        assert_eq!(light.icon_name(), "reyalpcisum-tray-light");
        assert_eq!(light.icon_pixmap()[0].width, 22);

        let mut dark = test_state(false);
        dark.dark_icon = true;
        assert_eq!(dark.icon_name(), "reyalpcisum-tray-dark");
        assert_eq!(dark.icon_pixmap()[0].width, 22);
        assert_eq!(dark.action_icon_name(), "media-playback-start-symbolic");
    }

    #[test]
    fn tray_menu_icons_are_monochrome_symbolic() {
        for item in test_state(false).menu() {
            if let MenuItem::Standard(item) = item {
                assert!(
                    item.icon_name.ends_with("-symbolic"),
                    "menu icon should be symbolic: {}",
                    item.icon_name
                );
            }
        }
    }

    #[test]
    fn tray_menu_uses_requested_order() {
        let menu = test_state(false).menu();
        let labels: Vec<&str> = menu
            .iter()
            .filter_map(|item| match item {
                MenuItem::Standard(item) => Some(item.label.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            labels,
            [
                "Show Main Window",
                "Play",
                "Previous",
                "Next",
                "Repeat: All",
                "Add to Favorites",
                "Quit",
            ]
        );
    }

    #[test]
    fn every_standard_item_has_text_and_icon() {
        for item in test_state(false).menu() {
            if let MenuItem::Standard(item) = item {
                assert!(!item.label.is_empty(), "menu item needs text");
                assert!(!item.icon_name.is_empty(), "menu item needs icon");
            }
        }
    }

    #[test]
    fn favorited_song_disables_add_favorite_item() {
        let mut state = test_state(true);
        state.favorited = true;
        let favorite = state
            .menu()
            .into_iter()
            .find_map(|item| match item {
                MenuItem::Standard(item) if item.icon_name == "non-starred-symbolic" => Some(item),
                _ => None,
            })
            .expect("favorite item");
        assert!(!favorite.enabled);

        state.favorited = false;
        let favorite = state
            .menu()
            .into_iter()
            .find_map(|item| match item {
                MenuItem::Standard(item) if item.icon_name == "non-starred-symbolic" => Some(item),
                _ => None,
            })
            .expect("favorite item");
        assert!(favorite.enabled);
    }
}
