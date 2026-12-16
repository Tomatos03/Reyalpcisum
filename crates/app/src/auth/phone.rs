//! 手机号登录：密码或短信验证码两种方式，以及验证码重发冷却。

use std::time::Duration;

use gpui::Context;
use reyalpcisum_core::service::music::{MusicService, ServiceError};
use rust_i18n::t;

use super::describe_auth_error;
use super::offload;
use crate::state::LoginTab;
use crate::AppShell;

/// 验证码重发冷却，避免频繁触发短信接口。
const CAPTCHA_COOLDOWN: Duration = Duration::from_secs(60);

impl AppShell {
    /// 手机号 + 密码 / 验证码登录。
    pub(crate) fn submit_phone_login(&mut self, cx: &mut Context<Self>) {
        if self.auth.login_busy || self.auth.captcha_sending {
            return;
        }
        let Some(inputs) = self.auth.login_inputs.as_ref() else {
            return;
        };
        let account = inputs.account.read(cx).value().trim().to_string();
        let password = inputs.password.read(cx).value().to_string();
        let code = inputs.code.read(cx).value().trim().to_string();
        let use_code = self.auth.phone_code_mode;

        let invalid = if use_code {
            account.is_empty() || code.is_empty()
        } else {
            account.is_empty() || password.is_empty()
        };
        if invalid {
            self.auth.login_error = Some(if use_code {
                t!("auth.enter_phone_code").to_string()
            } else {
                t!("auth.enter_account").to_string()
            });
            cx.notify();
            return;
        }

        self.auth.login_revision += 1;
        let revision = self.auth.login_revision;
        self.auth.login_busy = true;
        self.auth.login_error = None;
        cx.notify();

        let receiver = offload(request_phone_login(
            self.service.clone(),
            account,
            password,
            code,
            use_code,
        ));
        self.run_login_request(revision, receiver, cx);
    }

    /// 发送短信验证码，并在冷却结束前禁用重发。
    pub(crate) fn send_login_captcha(&mut self, cx: &mut Context<Self>) {
        if self.auth.login_busy
            || self.auth.captcha_sending
            || self.auth.captcha_sent
            || self.auth.login_tab != LoginTab::Phone
        {
            return;
        }
        let Some(inputs) = self.auth.login_inputs.as_ref() else {
            return;
        };
        let phone = inputs.account.read(cx).value().trim().to_string();
        if phone.is_empty() {
            self.auth.login_error = Some(t!("auth.enter_phone_first").to_string());
            cx.notify();
            return;
        }

        self.auth.captcha_revision += 1;
        let revision = self.auth.captcha_revision;
        self.auth.captcha_sending = true;
        self.auth.captcha_sent = false;
        self.auth.login_error = None;
        cx.notify();

        let receiver = offload(request_captcha(self.service.clone(), phone));

        self.auth.captcha_task = cx.spawn(async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(_) => Err(ServiceError::Request(
                    t!("auth.code_request_cancelled").to_string(),
                )),
            };
            let sent = this
                .update(cx, |view, cx| {
                    view.apply_captcha_result(revision, result, cx)
                })
                .unwrap_or(false);
            if !sent {
                return;
            }
            cx.background_executor().timer(CAPTCHA_COOLDOWN).await;
            let _ = this.update(cx, |view, cx| {
                if view.auth.captcha_revision == revision {
                    view.auth.captcha_sent = false;
                    cx.notify();
                }
            });
        });
    }

    /// 应用验证码发送结果；返回是否可以开始冷却计时。
    fn apply_captcha_result(
        &mut self,
        revision: u64,
        result: Result<(), ServiceError>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.auth.captcha_revision != revision {
            return false;
        }
        match result {
            Ok(()) => {
                self.auth.captcha_sending = false;
                self.auth.captcha_sent = true;
                self.show_preview_toast(t!("login.code_sent").to_string(), cx);
                cx.notify();
                true
            }
            Err(error) => {
                self.auth.captcha_sending = false;
                self.auth.login_error = Some(describe_auth_error(&error));
                cx.notify();
                false
            }
        }
    }

    /// 切换手机号登录的「密码 / 验证码」方式。
    pub(crate) fn set_phone_code_mode(&mut self, use_code: bool, cx: &mut Context<Self>) {
        if self.auth.phone_code_mode == use_code {
            return;
        }
        self.invalidate_login_tasks();

        self.auth.phone_code_mode = use_code;
        self.auth.captcha_sent = false;
        self.auth.captcha_sending = false;
        self.auth.login_busy = false;
        self.auth.login_error = None;
        cx.notify();
    }
}

/// 后台手机号登录请求：只发网络，不碰视图。
async fn request_phone_login(
    service: MusicService,
    account: String,
    password: String,
    code: String,
    use_code: bool,
) -> Result<String, ServiceError> {
    if use_code {
        service.login_phone_with_captcha(&account, &code).await
    } else {
        service.login_phone(&account, &password).await
    }
}

/// 后台验证码请求：只发网络，不碰视图。
async fn request_captcha(service: MusicService, phone: String) -> Result<(), ServiceError> {
    service.send_login_captcha(&phone).await
}
