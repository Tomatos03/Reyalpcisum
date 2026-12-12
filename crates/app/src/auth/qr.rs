//! 二维码登录：本地生成二维码、轮询扫码状态，并把进度以事件形式交给登录页。
//!
//! 网络与状态机只在 tokio 任务里运行；`AppShell` 侧只消费事件并更新视图。

use std::sync::Arc;
use std::time::Duration;

use gpui::{Context, Image, ImageFormat};
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageBuffer, ImageEncoder, Rgba};
use qrcode::{Color, QrCode};
use reyalpcisum_core::service::dto::{
    QrCheckRequest, QrCreateRequest, QrKeyRequest, QrLoginStatus,
};
use reyalpcisum_core::service::music::{MusicService, ServiceError};
use rust_i18n::t;

use super::describe_auth_error;
use crate::runtime;
use crate::state::QrStatus;
use crate::AppShell;

/// 二维码轮询间隔。太短会浪费请求，太长会让确认已经完成后还要等待。
const QR_POLL_INTERVAL: Duration = Duration::from_secs(2);
/// 过期后自动换码前的短暂等待，避免接口异常时连续重试。
const QR_REFRESH_DELAY: Duration = Duration::from_secs(1);
/// 单次登录页最多自动换码次数，之后交还用户手动刷新。
const MAX_AUTOMATIC_QR_REFRESHES: usize = 3;
/// 二维码静默区宽度，扫描器需要它才能识别。
const QR_QUIET_ZONE: usize = 4;
/// 一个二维码模块在生成 PNG 时对应多少像素。
const QR_PIXELS_PER_MODULE: u32 = 5;

/// 由接口返回的二维码 URL 生成的真实二维码模块。
#[derive(Clone, Debug)]
struct QrCodeImage {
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
    fn modules(&self) -> usize {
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

impl AppShell {
    /// 申请新的二维码：key 来自 API，二维码由返回的 `qrurl` 本地生成。
    ///
    /// 网络与状态机在 `drive_qr_login` 里运行；这里只消费事件并更新界面。
    pub(crate) fn qr_login(&mut self, cx: &mut Context<Self>) {
        self.invalidate_login_tasks();
        let revision = self.auth.login_revision;

        self.auth.qr_status = QrStatus::Loading;
        self.auth.qr_key.clear();
        self.auth.qr_image = None;
        self.auth.login_error = None;
        cx.notify();

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        runtime::handle().spawn(drive_qr_login(self.service.clone(), tx));

        self.auth.qr_task = cx.spawn(async move |this, cx| {
            while let Some(event) = rx.recv().await {
                let keep_going = this
                    .update(cx, |view, cx| view.apply_qr_event(revision, event, cx))
                    .unwrap_or(false);
                if !keep_going {
                    return;
                }
            }
            // 发送端未给出终止事件就消失（例如后台任务 panic）。
            let _ = this.update(cx, |view, cx| {
                let message = t!("auth.code_request_cancelled").to_string();
                view.fail_qr_login(revision, message, cx);
            });
        });
    }

    /// revision 仍有效时写入二维码状态；状态未变化时不触发重绘。
    ///
    /// 返回 `false` 表示这次异步结果已被新的登录流程取代。
    fn set_qr_status(
        &mut self,
        revision: u64,
        status: QrStatus,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.auth.login_revision != revision {
            return false;
        }
        if self.auth.qr_status != status {
            self.auth.qr_status = status;
            cx.notify();
        }
        true
    }

    /// 二维码流程的统一失败出口；只写状态，不碰表单错误。
    fn fail_qr_login(&mut self, revision: u64, message: String, cx: &mut Context<Self>) -> bool {
        if self.auth.login_revision != revision {
            return false;
        }
        self.auth.qr_status = QrStatus::Failed(message);
        cx.notify();
        true
    }

    /// 异步任务是否仍属于最新的登录流程。
    fn qr_session_active(&self, revision: u64) -> bool {
        self.auth.login_revision == revision
    }

    /// 应用后台流程发来的二维码事件；返回 `false` 表示流程结束。
    fn apply_qr_event(&mut self, revision: u64, event: QrEvent, cx: &mut Context<Self>) -> bool {
        if !self.qr_session_active(revision) {
            return false;
        }
        match event {
            QrEvent::Code { key, image } => {
                if self.set_qr_status(revision, QrStatus::Waiting, cx) {
                    self.auth.qr_key = key;
                    self.auth.qr_image = Some(image);
                    cx.notify();
                }
                true
            }
            QrEvent::Waiting => {
                self.set_qr_status(revision, QrStatus::Waiting, cx);
                true
            }
            QrEvent::Scanned => {
                self.set_qr_status(revision, QrStatus::Scanned, cx);
                true
            }
            QrEvent::Refreshing => {
                if self.set_qr_status(revision, QrStatus::Refreshing, cx) {
                    self.auth.qr_key.clear();
                    self.auth.qr_image = None;
                    self.auth.login_error = None;
                    cx.notify();
                }
                true
            }
            QrEvent::Expired => {
                if self.set_qr_status(revision, QrStatus::Expired, cx) {
                    self.auth.login_error = Some(t!("auth.code_refresh_failed").to_string());
                    cx.notify();
                }
                false
            }
            QrEvent::Success(cookie) => {
                self.finish_login(Some(cookie), false, cx);
                false
            }
            QrEvent::NoSession => {
                let message = t!("auth.no_session").to_string();
                self.fail_qr_login(revision, message, cx);
                false
            }
            QrEvent::Failed(error) => {
                let message = describe_auth_error(&error);
                self.fail_qr_login(revision, message, cx);
                false
            }
            QrEvent::Unexpected { code, message } => {
                let message = format!("Unexpected scan status {code}: {message}");
                self.fail_qr_login(revision, message, cx);
                false
            }
        }
    }
}

/// 二维码后台流程发给界面的事件；由 `drive_qr_login` 编排、`next_step` 决策。
enum QrEvent {
    Code { key: String, image: Arc<Image> },
    Waiting,
    Scanned,
    Refreshing,
    Expired,
    Success(String),
    NoSession,
    Failed(ServiceError),
    Unexpected { code: i64, message: String },
}

/// 轮询结果的下一步：纯决策，不涉及 I/O。
enum QrStep {
    Emit(QrEvent),
    Finish(QrEvent),
    Refresh,
}

/// 把网易云的扫码状态映射成下一步动作。
fn next_step(status: QrLoginStatus, refreshes: usize) -> QrStep {
    match status {
        QrLoginStatus::WaitingScan => QrStep::Emit(QrEvent::Waiting),
        QrLoginStatus::WaitingConfirm => QrStep::Emit(QrEvent::Scanned),
        QrLoginStatus::Success { cookie } => QrStep::Finish(match cookie {
            Some(cookie) => QrEvent::Success(cookie),
            None => QrEvent::NoSession,
        }),
        QrLoginStatus::Expired if refreshes >= MAX_AUTOMATIC_QR_REFRESHES => {
            QrStep::Finish(QrEvent::Expired)
        }
        QrLoginStatus::Expired => QrStep::Refresh,
        QrLoginStatus::Unexpected { code, message } => {
            QrStep::Finish(QrEvent::Unexpected { code, message })
        }
    }
}

/// 取一张新码并发给界面；成功时返回后续轮询用的 key。
async fn publish_qr(
    service: &MusicService,
    tx: &tokio::sync::mpsc::UnboundedSender<QrEvent>,
) -> Option<String> {
    match fetch_qr_code(service).await {
        Ok((key, image)) => tx
            .send(QrEvent::Code {
                key: key.clone(),
                image,
            })
            .ok()
            .map(|_| key),
        Err(error) => {
            let _ = tx.send(QrEvent::Failed(error));
            None
        }
    }
}

/// 通知界面换码、等待退避后再取一张；失败事件由 `publish_qr` 发出。
async fn refresh_qr(
    service: &MusicService,
    tx: &tokio::sync::mpsc::UnboundedSender<QrEvent>,
) -> Option<String> {
    if tx.send(QrEvent::Refreshing).is_err() {
        return None;
    }
    tokio::time::sleep(QR_REFRESH_DELAY).await;
    publish_qr(service, tx).await
}

/// 在 tokio 运行时跑二维码流程：取码、轮询、按 `next_step` 执行。
///
/// 不直接访问 `AppShell`；每次状态变化发一个事件，接收端消失就退出。
async fn drive_qr_login(service: MusicService, tx: tokio::sync::mpsc::UnboundedSender<QrEvent>) {
    let Some(mut key) = publish_qr(&service, &tx).await else {
        return;
    };

    let mut refreshes = 0usize;
    loop {
        let status = match service.qr_check(&QrCheckRequest::new(&key)).await {
            Ok(status) => status,
            Err(error) => {
                let _ = tx.send(QrEvent::Failed(error));
                return;
            }
        };

        match next_step(status, refreshes) {
            QrStep::Emit(event) => {
                if tx.send(event).is_err() {
                    return;
                }
            }
            QrStep::Finish(event) => {
                let _ = tx.send(event);
                return;
            }
            QrStep::Refresh => {
                refreshes += 1;
                match refresh_qr(&service, &tx).await {
                    Some(new_key) => key = new_key,
                    None => return,
                }
            }
        }

        tokio::time::sleep(QR_POLL_INTERVAL).await;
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
    fn qr_steps_map_scan_status() {
        assert!(matches!(
            next_step(QrLoginStatus::WaitingScan, 0),
            QrStep::Emit(QrEvent::Waiting)
        ));
        assert!(matches!(
            next_step(QrLoginStatus::WaitingConfirm, 0),
            QrStep::Emit(QrEvent::Scanned)
        ));
        assert!(matches!(
            next_step(
                QrLoginStatus::Success {
                    cookie: Some("MUSIC_U=x".into()),
                },
                0
            ),
            QrStep::Finish(QrEvent::Success(_))
        ));
        assert!(matches!(
            next_step(QrLoginStatus::Success { cookie: None }, 0),
            QrStep::Finish(QrEvent::NoSession)
        ));
    }

    #[test]
    fn expired_qr_refreshes_until_limit() {
        assert!(matches!(
            next_step(QrLoginStatus::Expired, 0),
            QrStep::Refresh
        ));
        assert!(matches!(
            next_step(QrLoginStatus::Expired, MAX_AUTOMATIC_QR_REFRESHES),
            QrStep::Finish(QrEvent::Expired)
        ));
        assert!(matches!(
            next_step(
                QrLoginStatus::Unexpected {
                    code: 999,
                    message: "boom".into(),
                },
                0
            ),
            QrStep::Finish(QrEvent::Unexpected { .. })
        ));
    }
}
