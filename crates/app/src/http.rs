//! 桌面端图片请求用的 HTTP 客户端。
//!
//! GPUI 默认的 native 客户端不发起真实请求；封面 URL 必须
//! 通过这里安装的客户端加载。

use std::sync::Arc;
use std::time::Duration;

use futures::{AsyncReadExt as _, FutureExt as _, TryStreamExt as _};
use gpui::http_client::{
    http::HeaderValue, AsyncBody, HttpClient, RedirectPolicy, Request, Response, Url,
};
use reqwest::redirect::Policy;

use super::runtime as tokio_scope;

/// 图片请求必须有总超时：代理/CDN 挂起时，GPUI 的缓存条目会一直停在加载态。
/// 连接阶段失败得更快，避免一批封面同时排队占住连接池。
const IMAGE_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const IMAGE_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

pub struct NativeHttpClient {
    follow: reqwest::Client,
    no_follow: reqwest::Client,
}

impl NativeHttpClient {
    pub fn shared() -> Arc<dyn HttpClient> {
        let client = |redirect: Policy| {
            reqwest::Client::builder()
                .redirect(redirect)
                .connect_timeout(IMAGE_CONNECT_TIMEOUT)
                .timeout(IMAGE_REQUEST_TIMEOUT)
                .build()
                .expect("创建图片 HTTP 客户端失败")
        };
        let follow = client(Policy::default());
        let no_follow = client(Policy::none());
        Arc::new(Self { follow, no_follow })
    }
}

impl HttpClient for NativeHttpClient {
    fn user_agent(&self) -> Option<&HeaderValue> {
        None
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(
        &self,
        req: Request<AsyncBody>,
    ) -> futures::future::BoxFuture<'static, anyhow::Result<Response<AsyncBody>>> {
        let client = match req.extensions().get::<RedirectPolicy>() {
            Some(RedirectPolicy::NoFollow) => self.no_follow.clone(),
            _ => self.follow.clone(),
        };

        tokio_scope::scope(async move {
            let (parts, mut body) = req.into_parts();
            let mut bytes = Vec::new();
            body.read_to_end(&mut bytes).await?;

            let response = client
                .request(parts.method, parts.uri.to_string())
                .headers(parts.headers)
                .body(bytes)
                .send()
                .await?;

            let mut builder = Response::builder()
                .status(response.status())
                .version(response.version());
            *builder.headers_mut().expect("响应构建器有效") = response.headers().clone();
            let stream = response.bytes_stream().map_err(std::io::Error::other);
            let body = AsyncBody::from_reader(stream.into_async_read());
            Ok(builder.body(body)?)
        })
        .boxed()
    }
}
