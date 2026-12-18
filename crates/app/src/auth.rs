//! 登录流程：把登录页的输入接到 core 的真实 API，并管理异步任务。
//!
//! 状态由主视图持有；这里负责会话恢复、登出与公共收尾，邮箱登录见 `email`，
//! 手机登录见 `phone`，二维码见 `qr`。
//! 切换方式或退出登录会推进 revision，让旧任务的结果不会覆盖当前界面。

mod email;
mod phone;
mod qr;

use gpui::{Context, Task};
use reyalpcisum_core::service::music::ServiceError;
use rust_i18n::t;

use super::runtime;
use super::state::{AuthState, LoginTab, QrStatus, View};
use super::AppShell;

impl AppShell {
    /// 启动时先使用缓存展示资料，再后台刷新 session 并校验登录状态。
    /// 只有已确认或已有缓存才会进入已登录分支，避免仅有 cookie 时的幽灵登录态。
    pub(super) fn restore_session(&mut self, cx: &mut Context<Self>) {
        if !self.service.has_cookie() {
            self.invalidate_session();
            return;
        }
        if !self.auth.session_refreshable {
            self.load_home(cx);
            return;
        }

        let revision = self.auth.login_revision + 1;
        self.auth.login_revision = revision;
        let service = self.service.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        runtime::handle().spawn(async move {
            let result = service.refresh_login().await;
            let _ = sender.send(result);
        });

        self.auth.restore_task = cx.spawn(async move |this, cx| {
            match receiver.await {
                Ok(Ok(cookie)) => {
                    let _ = this.update(cx, |view, cx| {
                        if view.auth.login_revision == revision {
                            if let Err(error) = view.service.apply_cookie(cookie) {
                                eprintln!("Applying refreshed cookie failed: {error}");
                            } else {
                                view.auth.session_refreshable = true;
                                view.host.sync_session();
                            }
                            cx.notify();
                        }
                    });
                }
                Ok(Err(error)) => eprintln!("Refreshing session failed: {error}"),
                Err(_) => eprintln!("{}", t!("auth.refresh_cancelled")),
            }
            let _ = this.update(cx, |view, cx| {
                if view.auth.login_revision == revision {
                    view.load_home(cx);
                }
            });
        });
    }

    /// 切换登录方式会停止旧的二维码轮询、账号请求和验证码冷却。
    pub(super) fn set_login_tab(&mut self, tab: LoginTab, cx: &mut Context<Self>) {
        if tab == self.auth.login_tab {
            return;
        }
        self.invalidate_login_tasks();

        self.auth.login_tab = tab;
        self.auth.phone_code_mode = false;
        self.auth.captcha_sent = false;
        self.auth.captcha_sending = false;
        self.auth.login_busy = false;
        self.auth.login_error = None;
        self.auth.qr_status = QrStatus::Idle;
        self.auth.qr_key.clear();
        self.auth.qr_image = None;
        cx.notify();

        if tab == LoginTab::Qr {
            self.qr_login(cx);
        }
    }

    /// 按当前登录方式分派到邮箱或手机流程；二维码由 `qr` 子模块自己处理。
    pub(crate) fn submit_login(&mut self, cx: &mut Context<Self>) {
        match self.auth.login_tab {
            LoginTab::Email => self.submit_email_login(cx),
            LoginTab::Phone => self.submit_phone_login(cx),
            LoginTab::Qr => {}
        }
    }

    /// 本地会话立即失效；服务端登出失败也不该把用户卡在已登录状态。
    pub(super) fn perform_logout(&mut self, cx: &mut Context<Self>) {
        self.auth.logout_confirm_open = false;
        self.invalidate_login_tasks();
        self.auth.login_busy = false;
        self.auth.captcha_sending = false;
        self.auth.captcha_sent = false;
        self.auth.login_error = None;
        self.auth.qr_status = QrStatus::Idle;
        self.auth.qr_image = None;

        // 在清 cookie 前克隆，保证服务端 logout 请求仍带旧会话。
        let mut service = self.service.clone();
        self.invalidate_session();
        runtime::handle().spawn(async move {
            if let Err(error) = service.logout().await {
                eprintln!("Server logout failed: {error}");
            }
        });
        self.load_home(cx);
        self.show_preview_toast(t!("auth.signed_out").to_string(), cx);
    }

    /// 登录成功后按 cookie 建立会话，首页再依据真实登录状态加载资料。
    fn finish_login(&mut self, cookie: Option<String>, refreshable: bool, cx: &mut Context<Self>) {
        if let Some(cookie) = cookie {
            if let Err(error) = self.service.apply_cookie(cookie) {
                self.auth.login_error = Some(t!("auth.save_failed", error = error).to_string());
                cx.notify();
                return;
            }
            self.host.sync_session();
        }
        self.invalidate_login_tasks();
        // 新账号不能沿用上一个账号的缓存资料。
        if let Some(store) = &self.auth.profile_store {
            if let Err(error) = store.clear() {
                eprintln!("Clearing previous session cache failed: {error}");
            }
        }
        self.home.user = None;
        // 新会话不能沿用上一账号的歌曲行展示缓存与详情返回缓存。
        self.song_row_cache.clear();
        self.detail_cache.clear();
        self.active_detail = None;
        self.scroll_restore_token = self.scroll_restore_token.wrapping_add(1);
        self.pending_scroll_restore = None;
        // 红心歌单与心动队列属于上一账号/上一会话。
        self.heartbeat.reset();
        self.host.set_heartbeat(None);
        self.home.user_state = crate::state::HomeLoadState::Loading;
        self.auth.session_refreshable = refreshable;
        self.auth.auth_state = AuthState::SignedIn;
        self.auth.login_busy = false;
        self.auth.login_error = None;
        self.auth.captcha_sending = false;
        self.auth.captcha_sent = false;
        self.auth.qr_status = QrStatus::Idle;
        self.auth.qr_image = None;
        self.push_view(View::Home, cx);
        self.load_home(cx);
        self.show_preview_toast(t!("auth.signed_in").to_string(), cx);
    }

    /// 让旧的异步回写失效；已经发出的 HTTP 请求不在此处强制 abort。
    fn invalidate_login_tasks(&mut self) {
        self.auth.login_revision += 1;
        self.auth.captcha_revision += 1;
        self.auth.qr_task = Task::ready(());
        self.auth.login_task = Task::ready(());
        self.auth.captcha_task = Task::ready(());
    }

    /// 等待密码类登录请求，并在前台应用结果。
    fn run_login_request(
        &mut self,
        revision: u64,
        receiver: tokio::sync::oneshot::Receiver<Result<String, ServiceError>>,
        cx: &mut Context<Self>,
    ) {
        self.auth.login_task = cx.spawn(async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(_) => Err(ServiceError::Request(
                    t!("auth.request_cancelled").to_string(),
                )),
            };
            let _ = this.update(cx, |view, cx| {
                view.apply_password_login(revision, result, cx);
            });
        });
    }

    /// 密码类登录的公共收尾：成功建立会话，失败显示错误。
    fn apply_password_login(
        &mut self,
        revision: u64,
        result: Result<String, ServiceError>,
        cx: &mut Context<Self>,
    ) {
        if self.auth.login_revision != revision {
            return;
        }
        self.auth.login_busy = false;
        match result {
            Ok(cookie) => self.finish_login(Some(cookie), true, cx),
            Err(error) => {
                self.auth.login_error = Some(describe_auth_error(&error));
                cx.notify();
            }
        }
    }
}

/// 在 tokio 运行时执行请求，结果通过 oneshot 回到 GPUI 任务。
pub(super) fn offload<T>(
    future: impl std::future::Future<Output = T> + Send + 'static,
) -> tokio::sync::oneshot::Receiver<T>
where
    T: Send + 'static,
{
    let (sender, receiver) = tokio::sync::oneshot::channel();
    runtime::handle().spawn(async move {
        let _ = sender.send(future.await);
    });
    receiver
}

/// 服务错误转成登录页可显示的英文文案；保留接口给出的细节值。
fn describe_auth_error(error: &ServiceError) -> String {
    match error {
        ServiceError::AuthRequired(_) => t!("auth.session_expired").to_string(),
        ServiceError::Api { code: 502, .. } => t!("auth.bad_credentials").to_string(),
        ServiceError::Api { code, message } => {
            t!("auth.failed_with_code", code = code, message = message).to_string()
        }
        ServiceError::Request(message) => t!("auth.failed", message = message).to_string(),
        ServiceError::Redirect { code, message } => {
            t!("auth.failed_with_code", code = code, message = message).to_string()
        }
        ServiceError::MalformedResponse(message) => {
            t!("auth.bad_response", message = message).to_string()
        }
        ServiceError::RateLimited(message) => t!("auth.failed", message = message).to_string(),
        ServiceError::PrivateContent(message) => t!("auth.failed", message = message).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_errors_have_readable_copy() {
        // 其他测试会临时切换全局 locale；这里锁定并显式用英文断言。
        let _guard = crate::i18n::locale_test_lock();
        crate::i18n::apply(crate::i18n::LocaleChoice::En);
        assert_eq!(
            describe_auth_error(&ServiceError::Api {
                code: 502,
                message: "账号或密码错误".into(),
            }),
            "Incorrect account or password."
        );
        assert_eq!(
            describe_auth_error(&ServiceError::AuthRequired("need login".into())),
            "Your session has expired. Please sign in again."
        );
    }
}
