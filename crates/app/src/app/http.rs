//! 桌面端图片请求用的 HTTP 客户端。
//!
//! GPUI 默认的 native 客户端不发起真实请求；封面 URL 必须
//! 通过这里安装的客户端加载。

use std::sync::Arc;

use futures::{AsyncReadExt as _, FutureExt as _, TryStreamExt as _};
use gpui::http_client::{
    http::HeaderValue, AsyncBody, HttpClient, RedirectPolicy, Request, Response, Url,
};
use reqwest::redirect::Policy;

use super::runtime as tokio_scope;

pub struct NativeHttpClient {
    follow: reqwest::Client,
    no_follow: reqwest::Client,
}

impl NativeHttpClient {
    pub fn shared() -> Arc<dyn HttpClient> {
        let follow = reqwest::Client::builder()
            .redirect(Policy::default())
            .build()
            .expect("创建图片 HTTP 客户端失败");
        let no_follow = reqwest::Client::builder()
            .redirect(Policy::none())
            .build()
            .expect("创建无跳转图片 HTTP 客户端失败");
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
