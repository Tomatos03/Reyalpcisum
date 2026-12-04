//! 登录流程：把登录页的输入接到 core 的真实 API，并管理异步任务。
//!
//! 状态由主视图持有；这里只负责发起请求、生成二维码、轮询扫码状态并把结果并回视图。
//! 切换方式或退出登录会推进 revision，让旧任务的结果不会覆盖当前界面。

use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, Image, ImageFormat, Task};
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageBuffer, ImageEncoder, Rgba};
use qrcode::{Color, QrCode};
use reyalpcisum_core::service::dto::{
    QrCheckRequest, QrCreateRequest, QrKeyRequest, QrLoginStatus,
};
use reyalpcisum_core::service::music::{MusicService, ServiceError};
use rust_i18n::t;

use super::runtime;
use super::state::{AuthState, LoginTab, NavPage, QrStatus};
use super::AppView;

/// 二维码轮询间隔。太短会浪费请求，太长会让确认已经完成后还要等待。
const QR_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// 过期后自动换码前的短暂等待，避免接口异常时连续重试。
const QR_REFRESH_DELAY: Duration = Duration::from_secs(1);
/// 单次登录页最多自动换码次数，之后交还用户手动刷新。
const MAX_AUTOMATIC_QR_REFRESHES: usize = 3;
/// 验证码重发冷却，避免频繁触发短信接口。
const CAPTCHA_COOLDOWN: Duration = Duration::from_secs(60);
/// 二维码静默区宽度，扫描器需要它才能识别。
const QR_QUIET_ZONE: usize = 4;
/// 一个二维码模块在生成 PNG 时对应多少像素。
const QR_PIXELS_PER_MODULE: u32 = 5;

/// 由接口返回的二维码 URL 生成的真实二维码模块。
#[derive(Clone, Debug)]
pub(super) struct QrCodeImage {
    width: usize,
    dark: Arc<Vec<bool>>,
}

impl QrCodeImage {
    fn from_url(url: &str) -> Option<Self> {
        let code = QrCode::new(url.as_bytes()).ok()?;
        let width = code.width();
        let dark = code
            .to_colors()
            .into_iter()
            .map(|color| color == Color::Dark)
            .collect();
        Some(Self {
            width,
            dark: Arc::new(dark),
        })
    }

    /// 包含静默区后的 total 模块数。
    pub(super) fn modules(&self) -> usize {
        self.width + QR_QUIET_ZONE * 2
    }

    fn is_dark(&self, x: usize, y: usize) -> bool {
        let x = x as isize - QR_QUIET_ZONE as isize;
        let y = y as isize - QR_QUIET_ZONE as isize;
        if x < 0 || y < 0 || x >= self.width as isize || y >= self.width as isize {
            return false;
        }
        self.dark[y as usize * self.width + x as usize]
    }

    /// 直接输出 PNG 供 `img` 渲染。
    /// canvas 方案在当前 GPUI 版本下画不出这些小模块，图片路径与首页封面一致。
    fn as_image(&self) -> Arc<Image> {
        let modules = self.modules() as u32;
        let side = modules * QR_PIXELS_PER_MODULE;
        let mut buffer = ImageBuffer::from_pixel(side, side, Rgba([255, 255, 255, 255]));
        for y in 0..modules {
            for x in 0..modules {
                if !self.is_dark(x as usize, y as usize) {
                    continue;
                }
                let left = x * QR_PIXELS_PER_MODULE;
                let top = y * QR_PIXELS_PER_MODULE;
                for py in top..top + QR_PIXELS_PER_MODULE {
                    for px in left..left + QR_PIXELS_PER_MODULE {
                        buffer.put_pixel(px, py, Rgba([29, 29, 31, 255]));
                    }
                }
            }
        }
        let mut bytes = Vec::new();
        PngEncoder::new(&mut bytes)
            .write_image(buffer.as_raw(), side, side, ExtendedColorType::Rgba8)
            .expect("encode QR PNG");
        Arc::new(Image::from_bytes(ImageFormat::Png, bytes))
    }
}

impl AppView {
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
            self.start_qr_login(cx);
        }
    }

    /// 切换手机号登录的「密码 / 验证码」方式。
    pub(super) fn set_phone_code_mode(&mut self, use_code: bool, cx: &mut Context<Self>) {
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

    /// 申请新的二维码：key 来自 API，二维码由返回的 `qrurl` 本地生成。
    pub(super) fn start_qr_login(&mut self, cx: &mut Context<Self>) {
        self.invalidate_login_tasks();
        let revision = self.auth.login_revision;

        self.auth.qr_status = QrStatus::Loading;
        self.auth.qr_key.clear();
        self.auth.qr_image = None;
        self.auth.login_error = None;
        cx.notify();

        let poll_service = self.service.clone();
        let receiver = spawn_qr_request(&self.service);

        self.auth.qr_task = cx.spawn(async move |this, cx| {
            let (mut key, mut qr_image) = match receiver.await {
                Ok(Ok(value)) => value,
                Ok(Err(error)) => {
                    let message = describe_auth_error(&error);
                    let _ = this.update(cx, |view, cx| {
                        if view.auth.login_revision == revision {
                            view.auth.qr_status = QrStatus::Failed(message);
                            cx.notify();
                        }
                    });
                    return;
                }
                Err(_) => {
                    let _ = this.update(cx, |view, cx| {
                        if view.auth.login_revision == revision {
                            view.auth.qr_status =
                                QrStatus::Failed(t!("auth.code_request_cancelled").to_string());
                            cx.notify();
                        }
                    });
                    return;
                }
            };

            let _ = this.update(cx, |view, cx| {
                if view.auth.login_revision == revision {
                    view.auth.qr_key = key.clone();
                    view.auth.qr_image = Some(qr_image.clone());
                    view.auth.qr_status = QrStatus::Waiting;
                    cx.notify();
                }
            });

            let mut refreshes = 0usize;
            loop {
                let (sender, receiver) = tokio::sync::oneshot::channel();
                let poll_key = key.clone();
                let check_service = poll_service.clone();
                runtime::handle().spawn(async move {
                    let result = check_service
                        .qr_check(&QrCheckRequest::new(&poll_key))
                        .await;
                    let _ = sender.send(result);
                });

                let status = match receiver.await {
                    Ok(Ok(status)) => status,
                    Ok(Err(error)) => {
                        let message = describe_auth_error(&error);
                        let _ = this.update(cx, |view, cx| {
                            if view.auth.login_revision == revision {
                                view.auth.qr_status = QrStatus::Failed(message);
                                cx.notify();
                            }
                        });
                        return;
                    }
                    Err(_) => return,
                };

                match status {
                    QrLoginStatus::WaitingScan => {
                        let _ = this.update(cx, |view, cx| {
                            if view.auth.login_revision == revision
                                && view.auth.qr_status != QrStatus::Waiting
                            {
                                view.auth.qr_status = QrStatus::Waiting;
                                cx.notify();
                            }
                        });
                    }
                    QrLoginStatus::WaitingConfirm => {
                        let _ = this.update(cx, |view, cx| {
                            if view.auth.login_revision == revision
                                && view.auth.qr_status != QrStatus::Scanned
                            {
                                view.auth.qr_status = QrStatus::Scanned;
                                cx.notify();
                            }
                        });
                    }
                    QrLoginStatus::Success { cookie } => {
                        let _ = this.update(cx, |view, cx| {
                            if view.auth.login_revision != revision {
                                return;
                            }
                            match cookie {
                                Some(cookie) => view.finish_login(Some(cookie), false, cx),
                                None => {
                                    view.auth.qr_status =
                                        QrStatus::Failed(t!("auth.no_session").to_string());
                                    cx.notify();
                                }
                            }
                        });
                        return;
                    }
                    QrLoginStatus::Expired => {
                        if refreshes >= MAX_AUTOMATIC_QR_REFRESHES {
                            let _ = this.update(cx, |view, cx| {
                                if view.auth.login_revision == revision {
                                    view.auth.qr_status = QrStatus::Expired;
                                    view.auth.login_error =
                                        Some(t!("auth.code_refresh_failed").to_string());
                                    cx.notify();
                                }
                            });
                            return;
                        }
                        refreshes += 1;
                        let _ = this.update(cx, |view, cx| {
                            if view.auth.login_revision == revision {
                                view.auth.qr_status = QrStatus::Refreshing;
                                view.auth.qr_key.clear();
                                view.auth.qr_image = None;
                                view.auth.login_error = None;
                                cx.notify();
                            }
                        });

                        cx.background_executor().timer(QR_REFRESH_DELAY).await;
                        let still_active = this
                            .read_with(cx, |view, _| view.auth.login_revision == revision)
                            .unwrap_or(false);
                        if !still_active {
                            return;
                        }

                        let refresh_receiver = spawn_qr_request(&poll_service);
                        match refresh_receiver.await {
                            Ok(Ok((new_key, new_image))) => {
                                key = new_key;
                                qr_image = new_image;
                                let _ = this.update(cx, |view, cx| {
                                    if view.auth.login_revision == revision {
                                        view.auth.qr_key = key.clone();
                                        view.auth.qr_image = Some(qr_image.clone());
                                        view.auth.qr_status = QrStatus::Waiting;
                                        cx.notify();
                                    }
                                });
                            }
                            Ok(Err(error)) => {
                                let message = describe_auth_error(&error);
                                let _ = this.update(cx, |view, cx| {
                                    if view.auth.login_revision == revision {
                                        view.auth.qr_status = QrStatus::Failed(message);
                                        cx.notify();
                                    }
                                });
                                return;
                            }
                            Err(_) => {
                                let _ = this.update(cx, |view, cx| {
                                    if view.auth.login_revision == revision {
                                        view.auth.qr_status = QrStatus::Failed(
                                            t!("auth.code_refresh_cancelled").to_string(),
                                        );
                                        cx.notify();
                                    }
                                });
                                return;
                            }
                        }
                    }
                    QrLoginStatus::Unexpected { code, message } => {
                        let _ = this.update(cx, |view, cx| {
                            if view.auth.login_revision == revision {
                                view.auth.qr_status = QrStatus::Failed(format!(
                                    "Unexpected scan status {code}: {message}"
                                ));
                                cx.notify();
                            }
                        });
                        return;
                    }
                }

                cx.background_executor().timer(QR_POLL_INTERVAL).await;
                let still_active = this
                    .read_with(cx, |view, _| view.auth.login_revision == revision)
                    .unwrap_or(false);
                if !still_active {
                    return;
                }
            }
        });
    }

    /// 邮箱或手机号登录；手机号可选短信验证码。
    pub(super) fn submit_login(&mut self, cx: &mut Context<Self>) {
        if self.auth.login_busy || self.auth.captcha_sending || self.auth.login_tab == LoginTab::Qr
        {
            return;
        }
        let tab = self.auth.login_tab;
        let account = self.auth.login_account.read(cx).value().trim().to_string();
        let password = self.auth.login_password.read(cx).value().to_string();
        let code = self.auth.login_code.read(cx).value().trim().to_string();
        let use_code = tab == LoginTab::Phone && self.auth.phone_code_mode;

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

        // 注意这里只推进 login_revision：验证码冷却使用独立 revision，不能被登录打断。
        self.auth.login_revision += 1;
        let revision = self.auth.login_revision;
        self.auth.login_busy = true;
        self.auth.login_error = None;
        cx.notify();

        let service = self.service.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        runtime::handle().spawn(async move {
            let result = match (tab, use_code) {
                (LoginTab::Email, _) => service.login_email(&account, &password).await,
                (LoginTab::Phone, true) => service.login_phone_with_captcha(&account, &code).await,
                (LoginTab::Phone, false) => service.login_phone(&account, &password).await,
                (LoginTab::Qr, _) => unreachable!("{}", t!("auth.qr_no_form")),
            };
            let _ = sender.send(result);
        });

        self.auth.login_task = cx.spawn(async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(_) => Err(ServiceError::Request(
                    t!("auth.request_cancelled").to_string(),
                )),
            };
            let _ = this.update(cx, |view, cx| {
                if view.auth.login_revision != revision {
                    return;
                }
                view.auth.login_busy = false;
                match result {
                    Ok(cookie) => view.finish_login(Some(cookie), true, cx),
                    Err(error) => {
                        view.auth.login_error = Some(describe_auth_error(&error));
                        cx.notify();
                    }
                }
            });
        });
    }

    /// 发送短信验证码，并在冷却结束前禁用重发。
    pub(super) fn send_login_captcha(&mut self, cx: &mut Context<Self>) {
        if self.auth.login_busy
            || self.auth.captcha_sending
            || self.auth.captcha_sent
            || self.auth.login_tab != LoginTab::Phone
        {
            return;
        }
        let phone = self.auth.login_account.read(cx).value().trim().to_string();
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

        let service = self.service.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        runtime::handle().spawn(async move {
            let result = service.send_login_captcha(&phone).await;
            let _ = sender.send(result);
        });

        self.auth.captcha_task = cx.spawn(async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(_) => Err(ServiceError::Request(
                    t!("auth.code_request_cancelled").to_string(),
                )),
            };
            let sent = match result {
                Ok(()) => {
                    let _ = this.update(cx, |view, cx| {
                        if view.auth.captcha_revision == revision {
                            view.auth.captcha_sending = false;
                            view.auth.captcha_sent = true;
                            view.show_preview_toast(t!("login.code_sent").to_string(), cx);
                            cx.notify();
                        }
                    });
                    true
                }
                Err(error) => {
                    let message = describe_auth_error(&error);
                    let _ = this.update(cx, |view, cx| {
                        if view.auth.captcha_revision == revision {
                            view.auth.captcha_sending = false;
                            view.auth.login_error = Some(message);
                            cx.notify();
                        }
                    });
                    false
                }
            };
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
        // 新会话不能沿用上一账号的歌曲行展示缓存。
        self.song_row_cache.clear();
        // 红心歌单与心动队列属于上一账号/上一会话。
        self.heartbeat.reset();
        self.home.user_state = super::HomeLoadState::Loading;
        self.auth.session_refreshable = refreshable;
        self.auth.auth_state = AuthState::SignedIn;
        self.auth.login_busy = false;
        self.auth.login_error = None;
        self.auth.captcha_sending = false;
        self.auth.captcha_sent = false;
        self.auth.qr_status = QrStatus::Idle;
        self.auth.qr_image = None;
        self.go_to_view(NavPage::Home, None, None, cx);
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
}

/// 申请二维码 key 并生成图片，供首次加载和过期后自动换码共用。
async fn fetch_qr_code(service: &MusicService) -> Result<(String, Arc<Image>), ServiceError> {
    let key = service.qr_key(&QrKeyRequest).await?;
    let code = service.qr_create(&QrCreateRequest::new(&key)).await?;
    let image = QrCodeImage::from_url(&code.qrurl)
        .map(|qr| qr.as_image())
        .ok_or_else(|| ServiceError::MalformedResponse("扫码响应没有二维码地址".into()))?;
    Ok((key, image))
}

/// 在 tokio 运行时发起请求，结果回到 GPUI 前台任务。
fn spawn_qr_request(
    service: &MusicService,
) -> tokio::sync::oneshot::Receiver<Result<(String, Arc<Image>), ServiceError>> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let service = service.clone();
    runtime::handle().spawn(async move {
        let result = fetch_qr_code(&service).await;
        let _ = sender.send(result);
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
    fn qr_image_is_generated_with_quiet_zone() {
        let qr = QrCodeImage::from_url("https://music.163.com/login?codekey=test").unwrap();
        assert!(qr.modules() > 8);
        for edge in 0..QR_QUIET_ZONE {
            assert!(!qr.is_dark(edge, edge));
            assert!(!qr.is_dark(qr.modules() - 1 - edge, edge));
        }
        assert!(!qr.as_image().bytes.is_empty());
    }

    #[test]
    fn auth_errors_have_readable_copy() {
        // 其他测试会临时切换全局 locale；这里锁定并显式用英文断言。
        let _guard = crate::app::i18n::locale_test_lock();
        crate::app::i18n::apply(crate::app::i18n::LocaleChoice::En);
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
