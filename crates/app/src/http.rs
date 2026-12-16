//! 桌面端图片请求用的 HTTP 客户端。
//!
//! GPUI 默认的 native 客户端不发起真实请求；封面 URL 必须
//! 通过这里安装的客户端加载。这里同时透明接入 L2 磁盘缓存：
//! 命中时直接返回缓存响应，未命中时透传网络流并在完整读取后异步写盘。

mod image_disk_cache;

use std::sync::Arc;
use std::time::Duration;

use futures::{AsyncReadExt as _, FutureExt as _, TryStreamExt as _};
use gpui::http_client::{
    http::{HeaderValue, Method},
    AsyncBody, HttpClient, RedirectPolicy, Request, Response, Url,
};
use reqwest::redirect::Policy;

use self::image_disk_cache::ImageDiskCache;
use super::runtime as tokio_scope;

/// 图片请求必须有总超时：代理/CDN 挂起时，GPUI 的缓存条目会一直停在加载态。
/// 连接阶段失败得更快，避免一批封面同时排队占住连接池。
const IMAGE_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const IMAGE_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

pub struct NativeHttpClient {
    follow: reqwest::Client,
    no_follow: reqwest::Client,
    cache: Arc<ImageDiskCache>,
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
        let cache = ImageDiskCache::shared(tokio_scope::handle());
        Arc::new(Self {
            follow,
            no_follow,
            cache,
        })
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
        let cache = Arc::clone(&self.cache);

        tokio_scope::scope(async move {
            let (parts, mut body) = req.into_parts();
            let url = parts.uri.to_string();
            let method = parts.method.clone();
            let cacheable_request =
                method == Method::GET && image_disk_cache::is_cacheable_uri(&parts.uri);

            if cacheable_request {
                if let Some(entry) = cache.lookup(url.clone()).await {
                    return image_disk_cache::response_from_entry(entry);
                }
            }

            let mut bytes = Vec::new();
            body.read_to_end(&mut bytes).await?;

            let response = client
                .request(method.clone(), url.clone())
                .headers(parts.headers)
                .body(bytes)
                .send()
                .await?;

            let status = response.status();
            let version = response.version();
            let headers = response.headers().clone();
            let cacheable_response = cacheable_request
                && image_disk_cache::is_cacheable_response(&method, status, &headers);

            let mut builder = Response::builder().status(status).version(version);
            *builder.headers_mut().expect("响应构建器有效") = headers.clone();
            let stream = response.bytes_stream().map_err(std::io::Error::other);
            let reader = stream.into_async_read();
            let body = if cacheable_response {
                let selected = image_disk_cache::select_cache_headers(&headers);
                image_disk_cache::capture_body(cache, url, status, selected, reader)
            } else {
                AsyncBody::from_reader(reader)
            };
            Ok(builder.body(body)?)
        })
        .boxed()
    }
}
