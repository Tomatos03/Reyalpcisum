//! 账户与设置页视图。

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::{h_flex, StyledExt as _};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::select::Select;
use gpui::component::tooltip::Tooltip;
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;

use gpui::{
    div, img, AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::AppView;

use super::desktop_lyrics_settings::appearance_rows;
use crate::app::component::*;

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
            &t!("settings.compact_list"),
            self.setting_enabled("settings-compact"),
        )
        .into_any_element();
        let sidebar_collapsed = toggle(
            cx,
            window,
            "settings-sidebar-collapsed",
            &t!("settings.compact_sidebar"),
            self.setting_enabled("settings-sidebar-collapsed"),
        )
        .into_any_element();

        let smooth_scroll = toggle(
            cx,
            window,
            "settings-smooth-scroll",
            &t!("settings.smooth_scroll"),
            self.setting_enabled("settings-smooth-scroll"),
        )
        .into_any_element();

        let theme_select = Select::new(&self.settings_ui.theme_select)
            .id("settings-theme-select")
            .w(px(150.0))
            .into_any_element();
        let tray_theme_select = Select::new(&self.settings_ui.tray_theme_select)
            .id("settings-tray-theme-select")
            .w(px(150.0))
            .into_any_element();
        let close_action_select = Select::new(&self.settings_ui.close_action_select)
            .id("settings-close-action-select")
            .w(px(170.0))
            .into_any_element();
        let language_select = Select::new(&self.settings_ui.locale_select)
            .id("settings-language-select")
            .w(px(170.0))
            .into_any_element();

        let device_tooltip = self
            .settings_ui
            .audio_devices
            .iter()
            .find(|device| device.id == self.settings_ui.output_device)
            .map(|device| device.description.clone())
            .unwrap_or_else(|| t!("device.system_default").to_string());
        let tooltip_text = device_tooltip.clone();
        let output_device_select = div()
            .id("settings-output-device-select-tooltip")
            .tooltip(move |window, cx| Tooltip::new(tooltip_text.clone()).build(window, cx))
            .child(
                Select::new(&self.settings_ui.output_device_select)
                    .id("settings-output-device-select")
                    .w(px(240.0))
                    .menu_width(px(320.0))
                    .accessibility_label(device_tooltip),
            )
            .into_any_element();

        let load_more = Select::new(&self.settings_ui.load_more_select)
            .id("settings-load-more-select")
            .w(px(150.0))
            .into_any_element();

        let check_update = SoftButton::new("settings-check-update", t!("settings.check_updates"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_preview_toast(t!("settings.up_to_date").to_string(), cx);
            }))
            .into_any_element();
        let open_logs = SoftButton::new("settings-open-logs", t!("common.open"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.show_preview_toast(t!("settings.logs_folder_toast").to_string(), cx);
            }))
            .into_any_element();

        let t = page_hover_t("profile-logout", window, cx, 300);
        let logout_bg = m::mix(m::soft_black(), m::destructive_soft(), t);
        let _view = cx.entity();
        let logout_variant = ButtonCustomVariant::new(cx)
            .color(logout_bg)
            .foreground(m::button_subtle_foreground())
            .hover(logout_bg)
            .active(m::destructive_soft_active())
            .shadow(false);
        let signed_in = self.auth.auth_state.is_signed_in();
        let user_name = if signed_in {
            self.home
                .user
                .as_ref()
                .filter(|profile| !profile.nickname.is_empty())
                .map(|profile| profile.nickname.clone())
                .unwrap_or_else(|| t!("account.music_user").to_string())
        } else {
            t!("account.not_signed_in").to_string()
        };

        let user_avatar: AnyElement = if signed_in {
            match self
                .home
                .user
                .as_ref()
                .filter(|profile| !profile.avatar_url.is_empty())
            {
                Some(profile) => img(crate::app::image_url::avatar(&profile.avatar_url))
                    .image_cache(&self.images)
                    .id(("settings-avatar", profile.uid))
                    .w(px(46.0))
                    .h(px(46.0))
                    .flex_shrink_0()
                    .rounded(m::radius_lg())
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(|| avatar_square().into_any_element())
                    .into_any_element(),
                None => avatar_square().into_any_element(),
            }
        } else {
            div()
                .w(px(46.0))
                .h(px(46.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(m::radius_lg())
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
                .rounded(m::radius_sm())
                .text_size(m::text_px(11.0))
                .font_weight(FontWeight(550.0))
                .accessibility_label(t!("auth.sign_out"))
                .icon(Icon::new(IconName::LogOut).w(px(13.0)).h(px(13.0)))
                .label(t!("auth.sign_out"))
                .on_hover(page_hover("profile-logout"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.open_logout_confirm(cx);
                }))
                .into_any_element()
        } else {
            div()
                .ml_auto()
                .child(
                    SoftButton::new("profile-sign-in", t!("auth.sign_in")).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.open_sign_in(cx);
                        },
                    )),
                )
                .into_any_element()
        };

        let appearance_settings_rows: Vec<AnyElement> = vec![
            setting_row(
                cx,
                &t!("settings.language"),
                &t!("settings.language.hint"),
                language_select,
            ),
            setting_row(
                cx,
                &t!("settings.theme"),
                &t!("settings.theme_modes"),
                theme_select,
            ),
            setting_row(
                cx,
                &t!("settings.tray_theme"),
                &t!("settings.theme_modes"),
                tray_theme_select,
            ),
            setting_row(
                cx,
                &t!("settings.compact_list"),
                &t!("settings.compact_list.hint"),
                compact,
            ),
            setting_row(
                cx,
                &t!("settings.compact_sidebar"),
                &t!("settings.compact_sidebar.hint"),
                sidebar_collapsed,
            ),
            setting_row(
                cx,
                &t!("settings.smooth_scroll"),
                &t!("settings.smooth_scroll.hint"),
                smooth_scroll,
            ),
            setting_row(
                cx,
                &t!("settings.load_more"),
                &t!("settings.load_more.hint"),
                load_more,
            ),
        ];

        let system_rows: Vec<AnyElement> = vec![
            setting_row(
                cx,
                &t!("settings.on_window_close"),
                &t!("settings.on_window_close.hint"),
                close_action_select,
            ),
            setting_row(
                cx,
                &t!("settings.output_device"),
                &t!("settings.output_device.hint"),
                output_device_select,
            ),
        ];
        let about_rows: Vec<AnyElement> = vec![
            setting_row(cx, &t!("settings.version"), "v0.1.0", check_update),
            setting_row(
                cx,
                &t!("settings.logs_folder"),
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
            .child(heading(cx, layout, None, &t!("settings.title"), None, None))
            .child(
                h_flex()
                    .gap(px(17.0))
                    .p(px(21.0))
                    .px(px(22.0))
                    .mb(px(28.0))
                    .rounded(m::radius_lg())
                    .bg(m::surface_group())
                    .child(user_avatar)
                    .child(
                        div()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(m::text_px(21.0))
                                    .font_weight(FontWeight(680.0))
                                    .child(user_name),
                            )
                            .when(!signed_in, |el| {
                                el.child(
                                    div()
                                        .mt(px(5.0))
                                        .text_size(m::text_px(11.0))
                                        .line_height(m::line_px(16.0))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(t!("settings.sign_in_hint")),
                                )
                            }),
                    )
                    .child(account_action),
            )
            .child(settings_group(
                &t!("settings.appearance"),
                appearance_settings_rows,
            ))
            .child(settings_group(&t!("settings.system"), system_rows))
            .child(settings_group(
                &t!("settings.desktop_lyrics"),
                appearance_rows(
                    cx,
                    window,
                    &self.settings_ui.transparency_slider,
                    &self.settings_ui.lyrics_theme_select,
                    &self.settings_ui.base_color_picker,
                    &self.settings_ui.active_color_picker,
                ),
            ))
            .child(settings_group(&t!("settings.about"), about_rows))
    }
}
