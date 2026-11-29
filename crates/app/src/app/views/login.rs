//! 登录页：布局参考 YesPlayMusic 的账号/二维码登录，视觉遵循 Apple Style。
//!
//! 与现有设置页一样，这里的扫码和表单是界面预览：状态在本地切换，不会发起
//! 网络请求。core 的二维码登录接口留给后续把页面接到真实服务时使用。

use gpui::base::StyledExt as _;
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::input::Input;
use gpui::component::ActiveTheme;
use gpui::{
    canvas, div, point, px as raw_px, AnyElement, Context, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, ParentElement as _, PathBuilder,
    StatefulInteractiveElement as _, Styled as _, Window,
};

use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::state::{LoginTab, QrPreviewState};
use super::super::AppView;
use super::common::{heading, primary_button};

/// 二维码占位矩阵的边数；三个定位角+确定性的散列模块，保持视觉密度稳定。
const QR_MODULES: usize = 21;

impl AppView {
    pub(super) fn render_login_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tab = self.login_tab;
        let status = self.qr_preview;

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
            // 全宽容器只负责排布：不设置背景色，沿用页面底色。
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
                            // 方式切换放在内容上方，避免用户滚到页尾才知道能切换。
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
                                LoginTab::Qr => {
                                    self.render_qr_sign_in(status, cx).into_any_element()
                                }
                                LoginTab::Email | LoginTab::Phone => self
                                    .render_account_sign_in(tab, window, cx)
                                    .into_any_element(),
                            }),
                    ),
            )
    }

    fn render_qr_sign_in(
        &self,
        status: QrPreviewState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (prompt, action_label) = match status {
            QrPreviewState::Waiting => (
                "Open the Netease Cloud Music app to scan this code",
                "Preview scan",
            ),
            QrPreviewState::Scanned => (
                "Scan successful, please confirm on your phone",
                "Confirm on phone",
            ),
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
                    .rounded(px(14.0))
                    .bg(m::blue_soft())
                    .child(
                        div()
                            .w(px(164.0))
                            .h(px(164.0))
                            .rounded(px(10.0))
                            // 假二维码固定白底深色模块，明暗主题下都能看清。
                            .bg(m::color(0xFFFFFF))
                            .child(qr_preview_canvas()),
                    ),
            )
            .child(
                div()
                    .text_size(m::text_px(12.0))
                    .line_height(m::line_px(17.0))
                    .text_color(cx.theme().foreground)
                    .text_center()
                    .child(prompt),
            )
            .child(
                div()
                    .mt(px(2.0))
                    .w_full()
                    .text_size(m::text_px(10.0))
                    .text_color(cx.theme().muted_foreground)
                    .text_center()
                    .child("The preview advances the QR state locally."),
            )
            .child(
                Button::new("login-qr-advance")
                    .custom(
                        ButtonCustomVariant::new(cx)
                            .color(m::blue())
                            .foreground(m::primary_foreground())
                            .hover(m::blue_hover())
                            .active(m::blue_active())
                            .shadow(false),
                    )
                    .label(action_label.to_string())
                    .w_full()
                    .h(px(40.0))
                    .mt(px(8.0))
                    .rounded(px(10.0))
                    .text_size(m::text_px(12.0))
                    .font_weight(FontWeight(620.0))
                    .on_click(cx.listener(|this, _, _, cx| this.advance_qr_preview(cx))),
            )
            .child(
                div()
                    .id("login-qr-refresh")
                    .cursor_pointer()
                    .text_size(m::text_px(11.0))
                    .text_color(cx.theme().primary)
                    .hover(|style| style.text_color(m::blue_hover()))
                    .active(|style| style.opacity(0.94))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_qr_preview(cx)))
                    .child("Refresh code"),
            )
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

        div()
            .v_flex()
            .w_full()
            .gap(px(16.0))
            .child(field_label(account_label, cx.theme().muted_foreground))
            .child(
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
                        Input::new(&self.login_account)
                            .id("login-account")
                            .aria_label(account_label)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .text_size(m::text_px(13.0))
                            .text_color(cx.theme().foreground),
                    ),
            )
            .child(field_label("Password", cx.theme().muted_foreground))
            .child(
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
                        Input::new(&self.login_password)
                            .id("login-password")
                            .aria_label("Password")
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .text_size(m::text_px(13.0))
                            .text_color(cx.theme().foreground),
                    ),
            )
            .child(
                primary_button(cx, window, "login-submit", "Sign in")
                    .w_full()
                    .h(px(43.0))
                    .mt(px(8.0))
                    .rounded(px(10.0))
                    .text_size(m::text_px(13.0))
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
        let selected = tab == active;
        let variant = ButtonCustomVariant::new(cx)
            .color(cx.theme().transparent)
            .foreground(if selected {
                cx.theme().primary
            } else {
                cx.theme().muted_foreground
            })
            .hover(m::blue_soft())
            .active(m::blue_soft_active())
            .shadow(false);
        Button::new(id)
            .custom(variant)
            .label(label.to_string())
            .h(px(18.0))
            .px(px(2.0))
            .text_size(m::text_px(11.0))
            .font_weight(if selected {
                FontWeight(620.0)
            } else {
                FontWeight::MEDIUM
            })
            .on_click(cx.listener(move |this, _, _, cx| this.set_login_tab(tab, cx)))
    }
}

fn field_label(text: &str, color: Hsla) -> impl IntoElement {
    div()
        .text_size(m::text_px(11.0))
        .font_weight(FontWeight(600.0))
        .text_color(color)
        .child(text.to_string())
}

/// 画一个确定性的二维码占位：三个定位角+散列模块，不携带真实登录数据。
fn qr_preview_canvas() -> AnyElement {
    canvas(
        |bounds, _, _| {
            let side = bounds.size.width.min(bounds.size.height).as_f32() * 0.88;
            let cell = side / QR_MODULES as f32;
            let left = (bounds.size.width.as_f32() - side) / 2.0;
            let top = (bounds.size.height.as_f32() - side) / 2.0;
            let mut path = PathBuilder::fill();
            for y in 0..QR_MODULES {
                for x in 0..QR_MODULES {
                    if !qr_module_dark(x, y) {
                        continue;
                    }
                    let origin = point(
                        raw_px(left + x as f32 * cell),
                        raw_px(top + y as f32 * cell),
                    );
                    path.move_to(origin);
                    path.line_to(point(origin.x + raw_px(cell), origin.y));
                    path.line_to(point(origin.x + raw_px(cell), origin.y + raw_px(cell)));
                    path.line_to(point(origin.x, origin.y + raw_px(cell)));
                    path.close();
                }
            }
            path.build().expect("qr placeholder path is valid")
        },
        |_, path, window, _| window.paint_path(path, m::color(0x1D1D1F)),
    )
    .size_full()
    .into_any_element()
}

fn qr_module_dark(x: usize, y: usize) -> bool {
    let finder_x = if x >= 14 { x - 14 } else { x };
    let finder_y = if y >= 14 { y - 14 } else { y };
    if (finder_x < 7 && finder_y < 7) || (x >= 14 && y < 7) || (x < 7 && y >= 14) {
        return finder_x == 0
            || finder_x == 6
            || finder_y == 0
            || finder_y == 6
            || (finder_x >= 2 && finder_x <= 4 && finder_y >= 2 && finder_y <= 4);
    }
    (x * 37 + y * 91 + x * y * 11) % 13 < 6
}
