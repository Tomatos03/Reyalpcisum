//! KSNI 系统托盘：菜单点击只发命令，播放状态由视图通过 handle 更新。
//!
//! D-Bus 初始化在普通线程完成；托盘服务由 ksni 自己的后台线程持有。
//! 托盘主题由 service 自行解析：显式选择直接映射，System 查询 portal 并监听变化。

mod theme;

use std::sync::{mpsc::sync_channel, Arc, LazyLock, Mutex};
use std::time::Duration;

use futures::channel::oneshot;
use image::{GenericImageView as _, ImageFormat};
use ksni::blocking::{Handle as TrayHandle, TrayMethods as _};
use ksni::menu::{CheckmarkItem, StandardItem};
use ksni::{Category, Icon, MenuItem, Status, ToolTip};
use reyalpcisum_core::library::queue::RepeatMode;
use rust_i18n::t;
use tokio::sync::mpsc::UnboundedSender;

use crate::settings_store;
use crate::state::ThemeChoice;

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
    ToggleDesktopLyrics,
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
    /// 桌面歌词是否开启；真源在 `SharedState`，这里只是菜单渲染缓存。
    osd_enabled: bool,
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
            // 文案固定，勾选态反映 `SharedState` 的真源；点击只发命令，
            // 由同步路径回写，避免托盘内出现第二份状态。
            CheckmarkItem {
                label: t!("tray.desktop_lyrics").to_string(),
                icon_name: "text-x-generic-symbolic".into(),
                checked: self.osd_enabled,
                activate: Box::new(|tray: &mut Self| {
                    let _ = tray.commands.send(TrayCommand::ToggleDesktopLyrics);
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
            // 退出是显式意图：直接结束进程，不经过标题栏的关窗确认窗。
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
    /// 当前选择与解析后的图标状态；portal 监听线程也持有这份共享状态。
    theme: SharedTrayTheme,
    portal_shutdown: Mutex<Option<oneshot::Sender<()>>>,
    osd_enabled: bool,
}

struct TrayThemeState {
    choice: ThemeChoice,
    dark_icon: bool,
    handle: Option<TrayHandle<TrayState>>,
}

impl TrayThemeState {
    fn apply_dark(&mut self, dark: bool) {
        if self.dark_icon == dark {
            return;
        }
        self.dark_icon = dark;
        if let Some(handle) = &self.handle {
            handle.update(|state| state.dark_icon = dark);
        }
    }
}

type SharedTrayTheme = Arc<Mutex<TrayThemeState>>;

impl AppTray {
    /// 启动托盘；失败时记录到标准错误，不影响主界面。
    pub fn start(commands: UnboundedSender<TrayCommand>, choice: ThemeChoice) -> Self {
        let (tx, rx) = sync_channel(1);
        std::thread::spawn(move || {
            // 首帧图标必须已经是解析后的结果，不能让 SNI 先以错误图标创建再纠正。
            let dark_icon = theme::resolve_initial_dark(choice);
            let state = TrayState {
                playing: false,
                title: "Reyalpcisum".into(),
                repeat: RepeatMode::All,
                dark_icon,
                favorited: false,
                osd_enabled: false,
                commands,
            };
            let result = state
                .spawn()
                .map(|handle| (handle, dark_icon))
                .map_err(|error| error.to_string());
            let _ = tx.send(result);
        });

        let started = match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(started)) => Some(started),
            Ok(Err(error)) => {
                eprintln!("Starting system tray failed: {error}");
                None
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                eprintln!("Starting system tray timed out");
                None
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                eprintln!("Starting system tray failed: worker disconnected");
                None
            }
        };

        let (handle, dark_icon) = match started {
            Some((handle, dark_icon)) => (Some(handle), dark_icon),
            None => (None, false),
        };
        let theme = Arc::new(Mutex::new(TrayThemeState {
            choice,
            dark_icon,
            handle: handle.clone(),
        }));
        let portal_shutdown = handle
            .as_ref()
            .and_then(|_| theme::spawn_portal_listener(Arc::clone(&theme)));
        Self {
            handle,
            theme,
            portal_shutdown: Mutex::new(portal_shutdown),
            osd_enabled: false,
        }
    }

    /// 按新的主题选择解析并更新托盘图标；只在用户切换选择时调用。
    pub fn set_theme(&mut self, choice: ThemeChoice) {
        let dark = theme::resolve_choice_dark(choice);
        let mut state = self
            .theme
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.choice = choice;
        state.apply_dark(dark);
        settings_store::save_tray_icon_dark(dark);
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

    /// 同步桌面歌词勾选态；只在值变化时更新，避免无意义的 D-Bus 往返。
    pub fn set_osd_enabled(&mut self, enabled: bool) {
        if self.osd_enabled == enabled {
            return;
        }
        self.osd_enabled = enabled;
        if let Some(handle) = &self.handle {
            handle.update(|state| state.osd_enabled = enabled);
        }
    }

    pub fn shutdown(&self) {
        if let Ok(mut shutdown) = self.portal_shutdown.lock() {
            if let Some(sender) = shutdown.take() {
                let _ = sender.send(());
            }
        }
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
            osd_enabled: false,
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
            let icon_name = match item {
                MenuItem::Standard(item) => item.icon_name,
                MenuItem::Checkmark(item) => item.icon_name,
                _ => continue,
            };
            assert!(
                icon_name.ends_with("-symbolic"),
                "menu icon should be symbolic: {icon_name}"
            );
        }
    }

    #[test]
    fn tray_menu_uses_requested_order() {
        let menu = test_state(false).menu();
        let labels: Vec<&str> = menu
            .iter()
            .filter_map(|item| match item {
                MenuItem::Standard(item) => Some(item.label.as_str()),
                MenuItem::Checkmark(item) => Some(item.label.as_str()),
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
                "Desktop Lyrics",
                "Add to Favorites",
                "Quit",
            ]
        );
    }

    #[test]
    fn desktop_lyrics_item_reflects_osd_state() {
        let off = test_state(false)
            .menu()
            .into_iter()
            .find_map(|item| match item {
                MenuItem::Checkmark(item) => Some(item),
                _ => None,
            })
            .expect("desktop lyrics checkmark item");
        assert!(!off.checked);

        let mut state = test_state(false);
        state.osd_enabled = true;
        let on = state
            .menu()
            .into_iter()
            .find_map(|item| match item {
                MenuItem::Checkmark(item) => Some(item),
                _ => None,
            })
            .expect("desktop lyrics checkmark item");
        assert!(on.checked);
    }

    #[test]
    fn desktop_lyrics_item_sends_toggle_command() {
        let (commands, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut state = TrayState {
            playing: false,
            title: "Reyalpcisum".into(),
            repeat: RepeatMode::All,
            dark_icon: false,
            favorited: false,
            osd_enabled: false,
            commands,
        };
        let item = state
            .menu()
            .into_iter()
            .find_map(|item| match item {
                MenuItem::Checkmark(item) => Some(item),
                _ => None,
            })
            .expect("desktop lyrics checkmark item");
        (item.activate)(&mut state);
        assert_eq!(rx.try_recv(), Ok(TrayCommand::ToggleDesktopLyrics));
    }

    #[test]
    fn every_standard_item_has_text_and_icon() {
        for item in test_state(false).menu() {
            match item {
                MenuItem::Standard(item) => {
                    assert!(!item.label.is_empty(), "menu item needs text");
                    assert!(!item.icon_name.is_empty(), "menu item needs icon");
                }
                MenuItem::Checkmark(item) => {
                    assert!(!item.label.is_empty(), "checkmark item needs text");
                    assert!(!item.icon_name.is_empty(), "checkmark item needs icon");
                }
                _ => {}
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
