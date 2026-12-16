//! 托盘主题解析：显式选择优先；System 查询 XDG Desktop Portal，失败回退缓存。

use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

use futures::channel::oneshot;
use futures::{FutureExt as _, StreamExt as _};

use super::SharedTrayTheme;
use crate::settings_store;
use crate::state::ThemeChoice;

const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_SETTINGS_IFACE: &str = "org.freedesktop.portal.Settings";
const APPEARANCE_NAMESPACE: &str = "org.freedesktop.appearance";
const COLOR_SCHEME_KEY: &str = "color-scheme";
const QUERY_TIMEOUT: Duration = Duration::from_millis(200);

/// 纯映射：选择 + portal 结果 + 缓存 → `dark_icon`（暗色面板上的浅色图标）。
fn resolve_dark(choice: ThemeChoice, portal_dark: Option<bool>, cached: Option<bool>) -> bool {
    match choice {
        ThemeChoice::Light => false,
        ThemeChoice::Dark => true,
        ThemeChoice::System => resolve_system_dark(portal_dark, cached),
    }
}

fn resolve_system_dark(portal_dark: Option<bool>, cached: Option<bool>) -> bool {
    portal_dark.or(cached).unwrap_or(false)
}

/// portal 的 color-scheme 取值：1=深色，2=浅色，其余按未知处理。
fn color_scheme_dark(value: u32) -> Option<bool> {
    match value {
        1 => Some(true),
        2 => Some(false),
        _ => None,
    }
}

/// 兼容 portal 返回值的嵌套 variant；非 uint32 或未知取值一律忽略。
fn dark_from_variant(variant: &zbus::Variant<'_>) -> Option<bool> {
    match variant {
        zbus::Variant::U32(value) => color_scheme_dark(*value),
        zbus::Variant::Variant(inner) => dark_from_variant(inner),
        _ => None,
    }
}

/// 启动时解析首帧图标，并把实际明暗写入缓存供下次 portal 不可用时兜底。
pub(super) fn resolve_initial_dark(choice: ThemeChoice) -> bool {
    let dark = resolve_choice_dark(choice);
    settings_store::save_tray_icon_dark(dark);
    dark
}

/// 按当前选择解析实际明暗；System 仅在此刻查询 portal，失败用缓存/默认值。
pub(super) fn resolve_choice_dark(choice: ThemeChoice) -> bool {
    if choice != ThemeChoice::System {
        return resolve_dark(choice, None, None);
    }
    let portal_dark = query_portal_dark();
    let cached = if portal_dark.is_none() {
        settings_store::tray_icon_dark_cached()
    } else {
        None
    };
    resolve_dark(choice, portal_dark, cached)
}

fn query_portal_dark() -> Option<bool> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("reyalpcisum-portal-query".into())
        .spawn(move || {
            let _ = tx.send(zbus::block_on(query_portal_dark_async()));
        });
    if spawned.is_err() {
        return None;
    }
    match rx.recv_timeout(QUERY_TIMEOUT) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => None,
    }
}

async fn query_portal_dark_async() -> Option<bool> {
    let connection = zbus::connection::Builder::session()
        .method_timeout(QUERY_TIMEOUT)
        .build()
        .await
        .ok()?;
    let proxy = zbus::Proxy::new(&connection, PORTAL_DEST, PORTAL_PATH, PORTAL_SETTINGS_IFACE)
        .await
        .ok()?;
    let value: zbus::OwnedVariant = proxy
        .call("Read", &(APPEARANCE_NAMESPACE, COLOR_SCHEME_KEY))
        .await
        .ok()?;
    let variant: zbus::Variant<'static> = value.into();
    dark_from_variant(&variant)
}

pub(super) fn spawn_portal_listener(theme: SharedTrayTheme) -> Option<oneshot::Sender<()>> {
    let (shutdown_tx, shutdown_rx) = oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("reyalpcisum-portal-theme".into())
        .spawn(move || {
            zbus::block_on(listen_portal_setting_changed(theme, shutdown_rx));
        });
    match spawned {
        Ok(_) => Some(shutdown_tx),
        Err(error) => {
            eprintln!("Starting portal theme listener failed: {error}");
            None
        }
    }
}

async fn listen_portal_setting_changed(theme: SharedTrayTheme, shutdown: oneshot::Receiver<()>) {
    let Ok(connection) = zbus::connection::Builder::session().build().await else {
        return;
    };
    let Ok(proxy) =
        zbus::Proxy::new(&connection, PORTAL_DEST, PORTAL_PATH, PORTAL_SETTINGS_IFACE).await
    else {
        return;
    };
    let Ok(stream) = proxy.receive_signal("SettingChanged").await else {
        return;
    };

    let mut stream = Box::pin(stream);
    let mut shutdown = shutdown.fuse();
    loop {
        let message = futures::select! {
            message = stream.next().fuse() => match message {
                Some(message) => message,
                None => break,
            },
            _ = shutdown => break,
        };
        apply_setting_changed(&theme, &message);
    }
    // 保持连接存活到信号循环结束。
    let _ = connection;
}

fn color_scheme_from_setting_changed(message: &zbus::Message) -> Option<bool> {
    let (namespace, key, value) = message
        .body()
        .deserialize::<(String, String, zbus::OwnedVariant)>()
        .ok()?;
    if namespace != APPEARANCE_NAMESPACE || key != COLOR_SCHEME_KEY {
        return None;
    }
    dark_from_variant(&value)
}

fn apply_setting_changed(theme: &SharedTrayTheme, message: &zbus::Message) {
    let Some(dark) = color_scheme_from_setting_changed(message) else {
        return;
    };
    let mut state = theme
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if state.choice != ThemeChoice::System {
        return;
    }
    state.apply_dark(dark);
    settings_store::save_tray_icon_dark(dark);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_choice_ignores_portal_and_cache() {
        for (portal, cached) in [
            (None, None),
            (Some(true), Some(true)),
            (Some(false), Some(false)),
        ] {
            assert!(!resolve_dark(ThemeChoice::Light, portal, cached));
            assert!(resolve_dark(ThemeChoice::Dark, portal, cached));
        }
    }

    #[test]
    fn system_choice_prefers_portal_then_cache_then_light() {
        assert!(resolve_dark(ThemeChoice::System, Some(true), Some(false)));
        assert!(!resolve_dark(ThemeChoice::System, Some(false), Some(true)));
        assert!(resolve_dark(ThemeChoice::System, None, Some(true)));
        assert!(!resolve_dark(ThemeChoice::System, None, Some(false)));
        assert!(!resolve_dark(ThemeChoice::System, None, None));
    }

    #[test]
    fn portal_color_scheme_values_map_to_dark() {
        assert_eq!(color_scheme_dark(1), Some(true));
        assert_eq!(color_scheme_dark(2), Some(false));
        assert_eq!(color_scheme_dark(0), None);
        assert_eq!(color_scheme_dark(3), None);
        assert_eq!(color_scheme_dark(u32::MAX), None);
    }

    #[test]
    fn portal_variant_accepts_nested_and_rejects_other_types() {
        assert_eq!(dark_from_variant(&zbus::Variant::U32(1)), Some(true));
        assert_eq!(dark_from_variant(&zbus::Variant::U32(2)), Some(false));
        assert_eq!(dark_from_variant(&zbus::Variant::U32(9)), None);
        assert_eq!(
            dark_from_variant(&zbus::Variant::Variant(Box::new(zbus::Variant::U32(1)))),
            Some(true)
        );
        assert_eq!(
            dark_from_variant(&zbus::Variant::Variant(Box::new(zbus::Variant::U32(2)))),
            Some(false)
        );
        assert_eq!(dark_from_variant(&zbus::Variant::I32(1)), None);
        assert_eq!(dark_from_variant(&zbus::Variant::Bool(true)), None);
        assert_eq!(
            dark_from_variant(&zbus::Variant::Variant(Box::new(zbus::Variant::Str(
                "dark".try_into().unwrap()
            )))),
            None
        );
    }

    fn setting_changed(value: zbus::Variant<'static>) -> zbus::Message {
        zbus::Message::signal(PORTAL_PATH, PORTAL_SETTINGS_IFACE, "SettingChanged")
            .build(&(APPEARANCE_NAMESPACE, COLOR_SCHEME_KEY, value))
            .unwrap()
    }

    #[test]
    fn setting_changed_signal_extracts_known_color_scheme() {
        assert_eq!(
            color_scheme_from_setting_changed(&setting_changed(zbus::Variant::U32(1))),
            Some(true)
        );
        assert_eq!(
            color_scheme_from_setting_changed(&setting_changed(zbus::Variant::U32(2))),
            Some(false)
        );
        assert_eq!(
            color_scheme_from_setting_changed(&setting_changed(zbus::Variant::U32(7))),
            None
        );
        assert_eq!(
            color_scheme_from_setting_changed(&setting_changed(zbus::Variant::Bool(true))),
            None
        );

        let other_key = zbus::Message::signal(PORTAL_PATH, PORTAL_SETTINGS_IFACE, "SettingChanged")
            .build(&(APPEARANCE_NAMESPACE, "accent-color", zbus::Variant::U32(1)))
            .unwrap();
        assert_eq!(color_scheme_from_setting_changed(&other_key), None);

        let other_namespace =
            zbus::Message::signal(PORTAL_PATH, PORTAL_SETTINGS_IFACE, "SettingChanged")
                .build(&("org.example.Other", COLOR_SCHEME_KEY, zbus::Variant::U32(1)))
                .unwrap();
        assert_eq!(color_scheme_from_setting_changed(&other_namespace), None);
    }

    #[test]
    #[ignore = "needs a live session bus and portal"]
    fn live_portal_query_maps_color_scheme() {
        let dark = query_portal_dark().expect("portal should return color-scheme");
        eprintln!("live portal color-scheme dark={dark}");
    }
}
