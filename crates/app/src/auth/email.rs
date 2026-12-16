//! 邮箱登录：校验表单、发起请求，成功后交给共享的会话收尾。

use gpui::Context;
use reyalpcisum_core::service::music::{MusicService, ServiceError};
use rust_i18n::t;

use super::offload;
use crate::AppShell;

impl AppShell {
    /// 邮箱 + 密码登录。
    pub(crate) fn submit_email_login(&mut self, cx: &mut Context<Self>) {
        if self.auth.login_busy {
            return;
        }
        let Some(inputs) = self.auth.login_inputs.as_ref() else {
            return;
        };
        let account = inputs.account.read(cx).value().trim().to_string();
        let password = inputs.password.read(cx).value().to_string();
        if account.is_empty() || password.is_empty() {
            self.auth.login_error = Some(t!("auth.enter_account").to_string());
            cx.notify();
            return;
        }

        self.auth.login_revision += 1;
        let revision = self.auth.login_revision;
        self.auth.login_busy = true;
        self.auth.login_error = None;
        cx.notify();

        let receiver = offload(request_email_login(self.service.clone(), account, password));
        self.run_login_request(revision, receiver, cx);
    }
}

/// 后台邮箱登录请求：只发网络，不碰视图。
async fn request_email_login(
    service: MusicService,
    account: String,
    password: String,
) -> Result<String, ServiceError> {
    service.login_email(&account, &password).await
}
