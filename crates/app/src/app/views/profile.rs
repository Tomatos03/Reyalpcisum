//! 账户与设置页视图。

use gpui::assets::IconName;
use gpui::base::{h_flex, StyledExt as _};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::select::Select;
use gpui::component::{ActiveTheme, Icon};

use gpui::{
    div, AnyElement, Context, FontWeight, IntoElement, ParentElement as _, Styled as _, Window,
};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::AppView;

use super::common::*;

impl AppView {
    pub(super) fn render_profile_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let compact = toggle(
            cx,
            window,
            "settings-compact",
            "Compact list",
            self.setting_enabled("settings-compact"),
        )
        .into_any_element();

        let theme_select = Select::new(&self.theme_select)
            .id("settings-theme-select")
            .w(px(150.0))
            .into_any_element();
        let tray_theme_select = Select::new(&self.tray_theme_select)
            .id("settings-tray-theme-select")
            .w(px(150.0))
            .into_any_element();
        let close_action_select = Select::new(&self.close_action_select)
            .id("settings-close-action-select")
            .w(px(170.0))
            .into_any_element();

        let output_device_select = Select::new(&self.output_device_select)
            .id("settings-output-device-select")
            .w(px(170.0))
            .into_any_element();

        let check_update = soft_button(cx, window, "settings-check-update", "Check for updates")
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_preview_toast("You are up to date", cx);
            }))
            .into_any_element();
        let open_logs = soft_button(cx, window, "settings-open-logs", "Open")
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_preview_toast("Open the logs folder in your file manager", cx);
            }))
            .into_any_element();

        let t = page_hover_t("profile-logout", window, cx, 300);
        let logout_bg = m::mix(m::soft_black(), m::destructive_soft(), t);
        let view = cx.entity();
        let logout_variant = ButtonCustomVariant::new(cx)
            .color(logout_bg)
            .foreground(m::secondary())
            .hover(logout_bg)
            .active(m::destructive_soft_active())
            .shadow(false);
        let signed_in = self.auth_state.is_signed_in();
        let user_name = if signed_in {
            self.home_user
                .as_ref()
                .filter(|profile| !profile.nickname.is_empty())
                .map(|profile| profile.nickname.clone())
                .unwrap_or_else(|| "Music User".to_string())
        } else {
            "Not signed in".to_string()
        };
        let user_detail = if signed_in {
            "Manage your account and playback."
        } else {
            "Sign in to see your profile and sync your library."
        };
        let user_avatar: AnyElement = if signed_in {
            avatar_square().into_any_element()
        } else {
            div()
                .w(px(46.0))
                .h(px(46.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(15.0))
                .bg(m::blue_soft())
                .text_color(m::blue())
                .child(Icon::new(IconName::User).w(px(21.0)).h(px(21.0)))
                .into_any_element()
        };
        let account_action: AnyElement = if signed_in {
            Button::new("profile-logout")
                .custom(logout_variant)
                .min_h(px(32.0))
                .flex_shrink_0()
                .gap(px(7.0))
                .ml_auto()
                .px(px(12.0))
                .rounded(px(9.0))
                .text_size(m::text_px(11.0))
                .font_weight(FontWeight(550.0))
                .accessibility_label("Sign out")
                .icon(Icon::new(IconName::LogOut).w(px(13.0)).h(px(13.0)))
                .label("Sign out".to_string())
                .on_hover(page_hover(&view, "profile-logout"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_logout_confirm(cx);
                }))
                .into_any_element()
        } else {
            soft_button(cx, window, "profile-sign-in", "Sign in")
                .ml_auto()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_sign_in(cx);
                }))
                .into_any_element()
        };

        let appearance_rows: Vec<AnyElement> = vec![
            setting_row(cx, "Theme", "Light / Dark / Follow system", theme_select),
            setting_row(
                cx,
                "Tray theme",
                "Light / Dark / Follow system",
                tray_theme_select,
            ),
            setting_row(
                cx,
                "Compact list",
                "Show more tracks in the song list.",
                compact,
            ),
        ];

        let tray_status = self.host.tray_status();
        let system_rows: Vec<AnyElement> = vec![
            setting_row(cx, "System tray", &tray_status, div().into_any_element()),
            setting_row(
                cx,
                "On window close",
                "Quit the app or minimize to the tray.",
                close_action_select,
            ),
            setting_row(
                cx,
                "Default output device",
                "Audio device used for playback.",
                output_device_select,
            ),
        ];
        let about_rows: Vec<AnyElement> = vec![
            setting_row(cx, "Version", "v0.1.0", check_update),
            setting_row(
                cx,
                "Logs folder",
                "~/.local/share/reyalpcisum/logs",
                open_logs,
            ),
        ];

        div()
            .v_flex()
            .w_full()
            // 设置页保持紧凑的阅读宽度，避免控件被拉到超长行尾。
            .max_w(px(760.0))
            .mx_auto()
            .child(heading(cx, layout, None, "Settings", None, None))
            .child(
                h_flex()
                    .gap(px(17.0))
                    .p(px(21.0))
                    .px(px(22.0))
                    .mb(px(28.0))
                    .rounded(px(15.0))
                    .bg(m::surface_group())
                    .child(user_avatar)
                    .child(
                        div().min_w_0().child(
                            div()
                                .text_size(m::text_px(21.0))
                                .font_weight(FontWeight(680.0))
                                .child(user_name),
                        ).child(
                            div()
                                .mt(px(5.0))
                                .text_size(m::text_px(11.0))
                                .line_height(m::line_px(16.0))
                                .text_color(cx.theme().muted_foreground)
                                .child(user_detail),
                        ),
                    )
                    .child(account_action),
            )
            .child(settings_group("Appearance", appearance_rows))
            .child(settings_group("System", system_rows))
            .child(settings_group("About", about_rows))
    }
}
