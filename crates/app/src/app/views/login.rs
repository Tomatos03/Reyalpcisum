//! 登录页：邮箱 / 手机号 / 二维码三种真实登录方式，视觉遵循 Apple Style。

use gpui::base::StyledExt as _;
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::input::{Input, InputState};
use gpui::component::{ActiveTheme, Disableable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, img, AnyElement, Context, FontWeight, Hsla, IntoElement, ObjectFit, ParentElement as _,
    Styled as _, StyledImage as _, Window,
};

use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::state::{LoginTab, QrStatus};
use super::super::AppView;
use super::common::{heading, primary_button};

impl AppView {
    pub(super) fn render_login_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tab = self.login_tab;
        let error: AnyElement = match self.login_error.as_deref() {
            Some(message) => div()
                .w_full()
                .mt(px(12.0))
                .text_size(m::text_px(11.0))
                .line_height(m::line_px(16.0))
                .text_color(m::destructive())
                .text_center()
                .child(message.to_string())
                .into_any_element(),
            None => div().into_any_element(),
        };

        div()
            .v_flex()
            .w_full()
            .child(heading(
                cx,
                layout,
                None,
                "Sign in",
                Some("Scan to sign in, or use your account."),
                None,
            ))
            .child(
                div()
                    .w_full()
                    .mb(px(28.0))
                    .p(px(if layout.small { 20.0 } else { 30.0 }))
                    .rounded(px(16.0))
                    .child(
                        div()
                            .v_flex()
                            .w_full()
                            .max_w(px(340.0))
                            .mx_auto()
                            .items_center()
                            .child(
                                div()
                                    .mb(px(24.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(9.0))
                                    .child(self.login_tab_link(
                                        LoginTab::Email,
                                        "login-email",
                                        "Email",
                                        tab,
                                        cx,
                                    ))
                                    .child(div().text_color(m::muted()).child("·"))
                                    .child(self.login_tab_link(
                                        LoginTab::Phone,
                                        "login-phone",
                                        "Phone",
                                        tab,
                                        cx,
                                    ))
                                    .child(div().text_color(m::muted()).child("·"))
                                    .child(self.login_tab_link(
                                        LoginTab::Qr,
                                        "login-qr",
                                        "QR code",
                                        tab,
                                        cx,
                                    )),
                            )
                            .child(match tab {
                                LoginTab::Qr => self.render_qr_sign_in(cx).into_any_element(),
                                LoginTab::Email | LoginTab::Phone => self
                                    .render_account_sign_in(tab, window, cx)
                                    .into_any_element(),
                            })
                            .child(error),
                    ),
            )
    }

    fn render_qr_sign_in(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let prompt = match &self.qr_status {
            QrStatus::Idle => "Choose a sign-in method",
            QrStatus::Loading => "Preparing the sign-in code…",
            QrStatus::Refreshing => "This code expired. Getting a new one…",
            QrStatus::Waiting => "Open the Netease Cloud Music app to scan this code",
            // 802 的提示移到二维码覆层上，避免和遮罩内文案重复。
            QrStatus::Scanned => "",
            QrStatus::Expired => "This code expired. Refresh to get another one.",
            QrStatus::Failed(message) => message.as_str(),
        };

        div()
            .v_flex()
            .w_full()
            .items_center()
            .gap(px(14.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(20.0))
                    .child(
                        div()
                            .relative()
                            .w(px(164.0))
                            .h(px(164.0))
                            .rounded(px(10.0))
                            .bg(m::color(0xFFFFFF))
                            .child(self.render_qr_image())
                            .when(self.qr_status == QrStatus::Scanned, |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(4.0))
                                        .px(px(16.0))
                                        .rounded(px(10.0))
                                        .bg(m::qr_confirmation_overlay())
                                        .text_center()
                                        .child(
                                            div()
                                                .text_size(m::text_px(13.0))
                                                .line_height(m::line_px(18.0))
                                                .font_weight(FontWeight(650.0))
                                                .text_color(m::qr_confirmation_foreground())
                                                .child("Waiting for confirmation"),
                                        )
                                        .child(
                                            div()
                                                .text_size(m::text_px(13.0))
                                                .line_height(m::line_px(18.0))
                                                .font_weight(FontWeight(650.0))
                                                .text_color(m::qr_confirmation_foreground())
                                                .child("on your phone"),
                                        ),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .text_size(m::text_px(12.0))
                    .line_height(m::line_px(17.0))
                    .text_color(cx.theme().foreground)
                    .text_center()
                    .child(prompt.to_string()),
            )
            .child(
                Button::new("login-qr-refresh")
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .color(cx.theme().transparent)
                            .foreground(cx.theme().primary)
                            .hover(m::blue_soft())
                            .active(m::blue_soft_active())
                            .shadow(false),
                    )
                    .label(
                        if self.qr_status == QrStatus::Loading {
                            "Preparing…".to_string()
                        } else if self.qr_status == QrStatus::Refreshing {
                            "Refreshing…".to_string()
                        } else {
                            "Refresh code".to_string()
                        },
                    )
                    .h(px(24.0))
                    .text_size(m::text_px(11.0))
                    .font_weight(FontWeight(600.0))
                    .disabled(
                        self.qr_status == QrStatus::Loading
                            || self.qr_status == QrStatus::Refreshing,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.start_qr_login(cx))),
            )
    }

    /// 只渲染服务返回的真实二维码；请求中没有图片时不画任何假码。
    fn render_qr_image(&self) -> AnyElement {
        match &self.qr_image {
            Some(image) => img(image.clone())
                .object_fit(ObjectFit::Contain)
                .rounded(px(10.0))
                .size_full()
                .into_any_element(),
            None => div()
                .flex()
                .size_full()
                .items_center()
                .justify_center()
                .text_size(m::text_px(11.0))
                .text_color(m::color(0x6E6E73))
                .child(if self.qr_status == QrStatus::Loading {
                    "Loading code"
                } else {
                    "Code unavailable"
                })
                .into_any_element(),
        }
    }

    fn render_account_sign_in(
        &self,
        tab: LoginTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let account_label = match tab {
            LoginTab::Email => "Email address",
            _ => "Phone number",
        };
        let use_code = tab == LoginTab::Phone && self.phone_code_mode;

        div()
            .v_flex()
            .w_full()
            .gap(px(16.0))
            .when(tab == LoginTab::Phone, |this| {
                this.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(9.0))
                        .child(self.auth_method_link(
                            "login-method-password",
                            "Password",
                            !self.phone_code_mode,
                            cx,
                        ))
                        .child(div().text_color(m::muted()).child("·"))
                        .child(self.auth_method_link(
                            "login-method-code",
                            "Verification code",
                            self.phone_code_mode,
                            cx,
                        )),
                )
            })
            .child(field_label(account_label, cx.theme().muted_foreground))
            .child(text_field(
                &self.login_account,
                "login-account",
                account_label,
                false,
                cx,
            ))
            .child(field_label(
                if use_code {
                    "Verification code"
                } else {
                    "Password"
                },
                cx.theme().muted_foreground,
            ))
            .child(if use_code {
                div()
                    .h_flex()
                    .w_full()
                    .h(px(43.0))
                    .items_center()
                    .px(px(12.0))
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(m::border_black())
                    .bg(m::surface_raised())
                    .child(
                        Input::new(&self.login_code)
                            .id("login-code")
                            .aria_label("Verification code")
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .text_size(m::text_px(13.0))
                            .text_color(cx.theme().foreground),
                    )
                    .child(
                        Button::new("login-send-code")
                            .custom(
                                ButtonCustomVariant::new(cx)
                                    .color(cx.theme().transparent)
                                    .foreground(cx.theme().primary)
                                    .hover(m::blue_soft())
                                    .active(m::blue_soft_active())
                                    .shadow(false),
                            )
                            .label(if self.captcha_sending {
                                "Sending…".to_string()
                            } else if self.captcha_sent {
                                "Code sent".to_string()
                            } else {
                                "Send code".to_string()
                            })
                            .text_size(m::text_px(11.0))
                            .font_weight(FontWeight(600.0))
                            .disabled(self.login_busy || self.captcha_sending || self.captcha_sent)
                            .on_click(cx.listener(|this, _, _, cx| this.send_login_captcha(cx))),
                    )
                    .into_any_element()
            } else {
                text_field(
                    &self.login_password,
                    "login-password",
                    "Password",
                    true,
                    cx,
                )
                .into_any_element()
            })
            .child(
                primary_button(
                    cx,
                    window,
                    "login-submit",
                    if self.login_busy { "Signing in…" } else { "Sign in" },
                )
                    .w_full()
                    .h(px(43.0))
                    .mt(px(8.0))
                    .rounded(px(10.0))
                    .text_size(m::text_px(13.0))
                    .disabled(self.login_busy || self.captcha_sending)
                    .on_click(cx.listener(|this, _, _, cx| this.submit_login(cx))),
            )
    }

    fn login_tab_link(
        &self,
        tab: LoginTab,
        id: &'static str,
        label: &'static str,
        active: LoginTab,
        cx: &mut Context<Self>,
    ) -> Button {
        let variant = tab_variant(tab == active, cx);
        Button::new(id)
            .custom(variant)
            .label(label.to_string())
            .h(px(18.0))
            .px(px(2.0))
            .text_size(m::text_px(11.0))
            .font_weight(if tab == active {
                FontWeight(620.0)
            } else {
                FontWeight::MEDIUM
            })
            .on_click(cx.listener(move |this, _, _, cx| this.set_login_tab(tab, cx)))
    }

    fn auth_method_link(
        &self,
        id: &'static str,
        label: &'static str,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .custom(tab_variant(selected, cx))
            .label(label.to_string())
            .h(px(18.0))
            .px(px(2.0))
            .text_size(m::text_px(11.0))
            .font_weight(if selected {
                FontWeight(620.0)
            } else {
                FontWeight::MEDIUM
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.set_phone_code_mode(id == "login-method-code", cx)
            }))
    }
}

fn tab_variant(selected: bool, cx: &mut Context<AppView>) -> ButtonCustomVariant {
    ButtonCustomVariant::new(cx)
        .color(cx.theme().transparent)
        .foreground(if selected {
            cx.theme().primary
        } else {
            cx.theme().muted_foreground
        })
        .hover(m::blue_soft())
        .active(m::blue_soft_active())
        .shadow(false)
}

fn text_field(
    state: &gpui::Entity<InputState>,
    id: &'static str,
    label: &'static str,
    masked: bool,
    cx: &mut Context<AppView>,
) -> impl IntoElement {
    div()
        .h_flex()
        .w_full()
        .h(px(43.0))
        .items_center()
        .px(px(12.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(m::border_black())
        .bg(m::surface_raised())
        .child(
            Input::new(state)
                .id(id)
                .aria_label(label)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .flex_1()
                .min_w_0()
                .h_full()
                .text_size(m::text_px(13.0))
                .text_color(cx.theme().foreground)
                .when(masked, |input| input.mask_toggle()),
        )
}


fn field_label(text: &str, color: Hsla) -> impl IntoElement {
    div()
        .text_size(m::text_px(11.0))
        .font_weight(FontWeight(600.0))
        .text_color(color)
        .child(text.to_string())
}
