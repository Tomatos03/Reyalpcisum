//! 账户与设置页视图。

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::{h_flex, StyledExt as _};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::select::{SearchableVec, Select};
use gpui::component::slider::Slider;
use gpui::component::tooltip::Tooltip;
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;

use reyalpcisum_core::player::engine::list_audio_devices;
use reyalpcisum_core::player::model::AudioDevice;

use gpui::{
    div, img, AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};

// 尺寸使用固定逻辑像素 token；响应式布局按断点和可用宽度调整。
use super::super::i18n;
use super::super::metrics as m;
use super::super::settings_store::AUTOPLAY_QUEUE_KEY;
use super::super::update;
use super::super::AppShell;
use gpui::px;

use super::desktop_lyrics_settings::appearance_rows;
use crate::component::*;

impl AppShell {
    /// 首次进入设置页时异步枚举输出设备。
    ///
    /// 枚举需要启动 GStreamer 设备监视器，耗时可达数十到数百毫秒；放在渲染
    /// 路径里会卡住设置页首帧，因此改为后台线程执行、结果到达后再补下拉选项。
    fn ensure_audio_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 设备已返回但选项还没填充：趁这次渲染（有 Window）补上。
        if self.settings_ui.audio_devices_pending_apply {
            self.populate_audio_device_select(window, cx);
            return;
        }
        if self.settings_ui.audio_devices_loaded || self.settings_ui.audio_devices_loading {
            return;
        }

        self.settings_ui.audio_devices_loading = true;
        let stored = self.settings_ui.output_device.clone();
        self.settings_ui.audio_devices_task = cx.spawn(async move |this, cx| {
            let devices = cx
                .background_executor()
                .spawn(async move { list_audio_devices() })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.apply_audio_devices(devices, &stored);
                cx.notify();
            });
        });
    }

    /// 写回后台枚举结果；下拉选项留到下一次渲染填充（填充需要 `Window`）。
    fn apply_audio_devices(&mut self, devices: Vec<AudioDevice>, stored: &str) {
        // 旧版本可能保存的是显示名；能解析就换成稳定的设备 ID。
        let selected_id = devices
            .iter()
            .find(|device| device.id == stored || device.display_name == stored)
            .map(|device| device.id.clone())
            .unwrap_or_default();
        self.settings_ui.audio_devices = devices;
        self.settings_ui.output_device = selected_id;
        self.settings_ui.audio_devices_loaded = true;
        self.settings_ui.audio_devices_loading = false;
        self.settings_ui.audio_devices_pending_apply = true;
    }

    /// 用已枚举的设备重建下拉选项，并同步当前选中值。
    fn populate_audio_device_select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut items = vec![i18n::ChoiceItem::key(
            String::new(),
            "device.system_default",
        )];
        items.extend(
            self.settings_ui.audio_devices.iter().map(|device| {
                i18n::ChoiceItem::text(device.id.clone(), device.display_name.clone())
            }),
        );
        let selected_id = self.settings_ui.output_device.clone();
        if let Some(controls) = self.settings_ui.controls.as_ref() {
            controls.output_device_select.update(cx, |state, cx| {
                state.set_items(SearchableVec::new(items), window, cx);
                state.set_selected_value(&selected_id, window, cx);
            });
            self.settings_ui.audio_devices_pending_apply = false;
        }
    }

    pub(super) fn render_profile_page(
        &mut self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_settings_controls(window, cx);
        self.ensure_audio_devices(window, cx);
        let Some(controls) = self.settings_ui.controls.as_ref() else {
            return div().into_any_element();
        };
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

        let autoplay_queue = toggle(
            cx,
            window,
            AUTOPLAY_QUEUE_KEY,
            &t!("settings.autoplay_queue"),
            self.setting_enabled(AUTOPLAY_QUEUE_KEY),
        )
        .into_any_element();

        let theme_select = Select::new(&controls.theme_select)
            .id("settings-theme-select")
            .w(px(150.0))
            .into_any_element();
        let tray_theme_select = Select::new(&controls.tray_theme_select)
            .id("settings-tray-theme-select")
            .w(px(150.0))
            .into_any_element();
        let close_action_select = Select::new(&controls.close_action_select)
            .id("settings-close-action-select")
            .w(px(170.0))
            .into_any_element();
        let desktop_lyrics_on_start_select = Select::new(&controls.desktop_lyrics_startup_select)
            .id("settings-desktop-lyrics-on-start-select")
            .w(px(170.0))
            .into_any_element();
        let language_select = Select::new(&controls.locale_select)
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
                Select::new(&controls.output_device_select)
                    .id("settings-output-device-select")
                    .w(px(240.0))
                    .menu_width(px(320.0))
                    .accessibility_label(device_tooltip),
            )
            .into_any_element();

        let window_radius_value = self.settings_ui.window_radius;
        let window_radius = h_flex()
            .items_center()
            .gap(px(10.0))
            .child(
                div()
                    .w(px(42.0))
                    .text_right()
                    .text_size(m::text_px(11.0))
                    .child(format!("{window_radius_value}px")),
            )
            .child(
                Slider::new(&controls.window_radius_slider)
                    .w(px(150.0))
                    // 显式指定滑块配色，避免主题 token 改变 Apple 蓝强调风格。
                    .bg(m::blue())
                    .text_color(m::cover_white())
                    .accessibility_label(t!("settings.window_radius")),
            )
            .into_any_element();

        let load_more = Select::new(&controls.load_more_select)
            .id("settings-load-more-select")
            .w(px(150.0))
            .into_any_element();

        let immersive_view_mode = Select::new(&controls.immersive_view_mode_select)
            .id("settings-immersive-view-mode-select")
            .w(px(150.0))
            .into_any_element();

        let audio_quality_select = Select::new(&controls.audio_quality_select)
            .id("settings-audio-quality-select")
            .w(px(150.0))
            .into_any_element();

        let check_label = if self.settings_ui.update_checking {
            t!("settings.checking_updates")
        } else {
            t!("settings.check_updates")
        };
        let check_update = SoftButton::new("settings-check-update", check_label)
            .disabled(self.settings_ui.update_checking)
            .on_click(cx.listener(|this, _, _, cx| this.check_for_updates(cx)))
            .into_any_element();
        // 已知新版本时版本行变成“当前 → 最新”，并提供直接打开 Release 页的入口。
        let (version_description, version_control): (String, AnyElement) = if let Some(notice) =
            self.settings_ui.update_latest.clone()
        {
            let url = notice.url;
            let view_update = SoftButton::new("settings-view-update", t!("settings.view_update"))
                .primary(true)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.open_url(&url);
                }))
                .into_any_element();
            (
                format!("v{} → v{}", update::CURRENT_VERSION, notice.version),
                h_flex()
                    .gap(px(8.0))
                    .child(view_update)
                    .child(check_update)
                    .into_any_element(),
            )
        } else {
            (format!("v{}", update::CURRENT_VERSION), check_update)
        };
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
                Some(profile) => img(crate::image_url::avatar_small(&profile.avatar_url))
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
                .on_hover(page_hover("profile-logout", window))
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
                &t!("settings.window_radius"),
                &t!("settings.window_radius.hint"),
                window_radius,
            ),
            setting_row(
                cx,
                &t!("settings.compact_list"),
                &t!("settings.compact_list.hint"),
                compact,
            ),
            setting_row(
                cx,
                &t!("settings.immersive_view_mode"),
                &t!("settings.immersive_view_mode.hint"),
                immersive_view_mode,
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
                &t!("settings.autoplay_queue"),
                &t!("settings.autoplay_queue.hint"),
                autoplay_queue,
            ),
            setting_row(
                cx,
                &t!("settings.on_window_close"),
                &t!("settings.on_window_close.hint"),
                close_action_select,
            ),
            setting_row(
                cx,
                &t!("settings.audio_quality"),
                &t!("settings.audio_quality.hint"),
                audio_quality_select,
            ),
            setting_row(
                cx,
                &t!("settings.output_device"),
                &t!("settings.output_device.hint"),
                output_device_select,
            ),
        ];
        let about_rows: Vec<AnyElement> = vec![
            setting_row(
                cx,
                &t!("settings.version"),
                &version_description,
                version_control,
            ),
            setting_row(
                cx,
                &t!("settings.logs_folder"),
                "~/.local/share/reyalpcisum/logs",
                open_logs,
            ),
        ];

        let mut desktop_lyrics_rows = vec![setting_row(
            cx,
            &t!("settings.desktop_lyrics_on_start"),
            &t!("settings.desktop_lyrics_on_start.hint"),
            desktop_lyrics_on_start_select,
        )];
        desktop_lyrics_rows.extend(appearance_rows(
            cx,
            window,
            &controls.transparency_slider,
            &controls.lyrics_theme_select,
            &controls.base_color_picker,
            &controls.active_color_picker,
        ));

        div()
            .v_flex()
            .w_full()
            // 设置页保持紧凑的阅读宽度，避免控件被拉到超长行尾。
            .max_w(px(m::PROFILE_MAX_WIDTH))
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
                desktop_lyrics_rows,
            ))
            .child(settings_group(&t!("settings.about"), about_rows))
            .child(github_footer(cx))
            .into_any_element()
    }
}

/// 设置页页脚：GitHub 图标 + 作者，点击打开项目主页。
fn github_footer(cx: &mut Context<AppShell>) -> impl IntoElement {
    let color = cx.theme().muted_foreground;
    h_flex()
        .id("settings-github-link")
        .w_full()
        .justify_center()
        .items_center()
        .gap(px(7.0))
        .mt(px(30.0))
        .pb(px(18.0))
        .cursor_pointer()
        .rounded(m::radius_sm())
        .hover(|style| style.opacity(0.72))
        .active(|style| style.opacity(0.6))
        .on_click(cx.listener(|_, _, _, cx| {
            cx.open_url(crate::PROJECT_URL);
        }))
        .child(
            Icon::new(IconName::Github)
                .w(px(16.0))
                .h(px(16.0))
                .text_color(color),
        )
        .child(
            div()
                .text_size(m::text_px(11.0))
                .text_color(color)
                .child(format!("by {}", crate::PROJECT_AUTHOR)),
        )
}
