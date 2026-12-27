//! 网易云音乐服务：搜索等只读能力。
//!
//! 网络错误与 API 业务错误都转成 `ServiceError`，由 UI 决定如何显示。

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use ncm_api_rs::create_client;
use ncm_api_rs::error::NcmError;
use ncm_api_rs::request::ApiResponse;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::library::model::{Lyric, LyricChar, LyricLine, Playlist, PlaylistMeta, PlaylistUser};
use crate::service::cache::TtlLruCache;
use crate::service::cookie::CookieStore;
use crate::service::dto::{
    AudioQuality, CaptchaSentRequest, ComprehensiveSearchResponse, EmailLoginRequest, LikeRequest,
    LyricRequest, LyricResponse, PhoneLoginRequest, PlaylistDetailRequest, PlaylistDetailResponse,
    QrCheckRequest, QrCreateData, QrCreateRequest, QrCreateResponse, QrKeyRequest, QrKeyResponse,
    QrLoginStatus, RefreshLoginRequest, ResolvedSongUrl, SearchRequest, SearchResponse,
    SearchResult, SearchSong, SearchType, SongDetailRequest, SongDetailResponse,
    SongDetailsRequest, SongUrlRequest, SongUrlResponse,
};
use crate::service::lyric_cache::LyricCache;
use crate::service::song_meta::SongMetaCache;

/// UI 可直接显示的服务错误；不 panic，也不泄漏 SDK 内部类型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServiceError {
    Request(String),
    Api {
        code: i64,
        message: String,
    },
    /// 网易云 API 301：需要登录或登录已失效。
    AuthRequired(String),
    /// 3xx 没有被跟随，响应不是预期的 API JSON。
    Redirect {
        code: i64,
        message: String,
    },
    /// 网易云 405/429（操作频繁）或本地搜索节流。
    RateLimited(String),
    /// 用户隐私设置（网易云 400「用户隐私无权限查看」）导致内容不可见。
    PrivateContent(String),
    MalformedResponse(String),
}

impl ServiceError {
    /// 是否属于限流/风控类错误，UI 可据此提示稍后重试。
    pub fn is_rate_limited(&self) -> bool {
        match self {
            Self::RateLimited(_) => true,
            Self::Api { code, .. } => matches!(code, 405 | 429),
            _ => false,
        }
    }

    /// 是否需要重新登录（鉴权失败 / API 301）；批量请求据此快速中止。
    pub(super) fn is_auth_required(&self) -> bool {
        matches!(self, Self::AuthRequired(_)) || matches!(self, Self::Api { code: 301, .. })
    }
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request(message) => write!(f, "网络请求失败：{message}"),
            Self::Api { code, message } => write!(f, "接口返回 {code}：{message}"),
            Self::AuthRequired(message) => write!(f, "需要登录（301）：{message}"),
            Self::Redirect { code, message } => {
                write!(f, "请求被重定向（{code}）：{message}")
            }
            Self::RateLimited(message) => write!(f, "操作频繁，请稍候重试：{message}"),
            Self::PrivateContent(message) => write!(f, "内容不可见：{message}"),
            Self::MalformedResponse(message) => write!(f, "返回数据无法解析：{message}"),
        }
    }
}

impl std::error::Error for ServiceError {}

impl From<NcmError> for ServiceError {
    fn from(error: NcmError) -> Self {
        match error {
            NcmError::AuthRequired(message)
            | NcmError::Api {
                code: 301,
                msg: message,
            } => Self::AuthRequired(message),
            NcmError::Api { code, msg } if (300..400).contains(&code) => {
                Self::Redirect { code, message: msg }
            }
            NcmError::Api {
                code: 405 | 429,
                msg,
            } => Self::RateLimited(msg),
            NcmError::RateLimited(message) => Self::RateLimited(message),
            NcmError::Api { code, msg } => Self::Api { code, message: msg },
            other => Self::Request(other.to_string()),
        }
    }
}

/// 歌曲详情缓存最多保留的条数；单条约几百字节到 1 KiB 量级。
const SONG_DETAIL_CACHE_CAP: usize = 256;
/// 歌曲详情缓存 TTL：10 分钟。
const SONG_DETAIL_CACHE_TTL: Duration = Duration::from_secs(10 * 60);

/// 服务层缓存键：歌曲身份 + 会话代际 + 音质代际。
///
/// 代际参与键后，cookie 变更或音质切换前的旧条目即使尚未被物理清除，
/// 也无法被新代际命中；在途请求返回后写回旧代际键同样不会污染新代际。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    song_id: u64,
    session_generation: u64,
    audio_quality_generation: u64,
}

impl CacheKey {
    fn new(song_id: u64, session_generation: u64, audio_quality_generation: u64) -> Self {
        Self {
            song_id,
            session_generation,
            audio_quality_generation,
        }
    }
}

/// 所有 `MusicService` 克隆共享的歌曲详情小型缓存。
///
/// 只在锁内读写/克隆数据，绝不跨 `await` 持锁；不持久化、不跨进程。
struct ServiceCaches {
    details: StdMutex<TtlLruCache<CacheKey, Arc<crate::service::dto::SearchSong>>>,
}

impl ServiceCaches {
    fn new() -> Self {
        Self {
            details: StdMutex::new(TtlLruCache::new(
                SONG_DETAIL_CACHE_CAP,
                None,
                SONG_DETAIL_CACHE_TTL,
            )),
        }
    }

    fn clear(&self) {
        self.details
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }
}

/// 网易云服务层。所有克隆共享同一个 API 客户端，登录态变化会同步给所有使用者。
#[derive(Clone)]
pub struct MusicService {
    pub(super) client: Arc<StdMutex<ncm_api_rs::request::ApiClient>>,
    pub(super) cookie_store: Option<CookieStore>,
    /// 搜索节流闸门：所有克隆共享下一次允许发起搜索的时间点。
    search_gate: Arc<tokio::sync::Mutex<Instant>>,
    /// 播放音质：所有克隆共享，设置页修改后立即作用于后续播放请求。
    audio_quality: Arc<StdMutex<AudioQuality>>,
    /// 音质变化代际：详情缓存按它判断是否已过期（音质改回原值也算变化）。
    audio_quality_generation: Arc<AtomicU64>,
    /// 会话变化代际：应用/清除 cookie 后递增，让旧账号的缓存结果失效。
    session_generation: Arc<AtomicU64>,
    /// 全服务在途请求上限：所有克隆共享，避免并行页面额外突发。
    request_gate: Arc<tokio::sync::Semaphore>,
    /// 歌曲详情的共享小型 LRU 缓存，按代际隔离并在账号切换时清空。
    caches: Arc<ServiceCaches>,
    /// 仅保存当前播放歌曲的歌词缓存（内存 + 磁盘各最多一条）。
    lyric_cache: Arc<LyricCache>,
    /// 歌曲展示元数据的有界 LRU 缓存；公开信息，不随账号/音质清理。
    pub(super) song_meta: Arc<SongMetaCache>,
    #[cfg(test)]
    request_log: Arc<StdMutex<Vec<(&'static str, u64)>>>,
}

impl MusicService {
    /// 单个 `MusicService` 组允许同时在途的 API 请求数。
    ///
    /// 首页冷启动会同时发起资料、最近播放、收藏专辑与 Discover 五个区块，
    /// 原有最大并发为 8；闸门取 8 不压缩既有并行度，只限制新增的并发路径。
    const MAX_IN_FLIGHT_REQUESTS: usize = 8;

    pub fn new(cookie: Option<String>) -> Self {
        Self::new_with_song_meta(cookie, None)
    }

    /// 构造不读写 cookie 文件的服务，并可选启用歌曲元数据缓存落盘。
    pub fn new_with_song_meta(cookie: Option<String>, song_meta_path: Option<PathBuf>) -> Self {
        Self {
            client: Arc::new(StdMutex::new(create_client(cookie))),
            cookie_store: None,
            search_gate: Arc::new(tokio::sync::Mutex::new(Instant::now())),
            audio_quality: Arc::new(StdMutex::new(AudioQuality::default())),
            audio_quality_generation: Arc::new(AtomicU64::new(0)),
            session_generation: Arc::new(AtomicU64::new(0)),
            request_gate: Arc::new(tokio::sync::Semaphore::new(Self::MAX_IN_FLIGHT_REQUESTS)),
            caches: Arc::new(ServiceCaches::new()),
            lyric_cache: Arc::new(LyricCache::new(None)),
            song_meta: Arc::new(SongMetaCache::new(song_meta_path)),
            #[cfg(test)]
            request_log: Arc::new(StdMutex::new(Vec::new())),
        }
    }

    /// 从持久化存储恢复有效的会话 cookie 并构造服务（元数据缓存纯内存）。
    pub fn from_cookie_store(store: CookieStore) -> io::Result<Self> {
        Self::from_cookie_store_with_song_meta(store, None)
    }

    /// 从持久化存储构造服务，并可选启用歌曲元数据缓存落盘。
    pub fn from_cookie_store_with_song_meta(
        store: CookieStore,
        song_meta_path: Option<PathBuf>,
    ) -> io::Result<Self> {
        let cookie = restore_session_cookie(&store);
        let lyric_cache = LyricCache::new(Some(store.lyric_cache_path()));
        Ok(Self {
            client: Arc::new(StdMutex::new(create_client(cookie))),
            cookie_store: Some(store),
            search_gate: Arc::new(tokio::sync::Mutex::new(Instant::now())),
            audio_quality: Arc::new(StdMutex::new(AudioQuality::default())),
            audio_quality_generation: Arc::new(AtomicU64::new(0)),
            session_generation: Arc::new(AtomicU64::new(0)),
            request_gate: Arc::new(tokio::sync::Semaphore::new(Self::MAX_IN_FLIGHT_REQUESTS)),
            caches: Arc::new(ServiceCaches::new()),
            lyric_cache: Arc::new(lyric_cache),
            song_meta: Arc::new(SongMetaCache::new(song_meta_path)),
            #[cfg(test)]
            request_log: Arc::new(StdMutex::new(Vec::new())),
        })
    }

    pub fn audio_quality(&self) -> AudioQuality {
        *self
            .audio_quality
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// 同一锁内读取音质与代际，避免调用方看到跨一次修改的撕裂值。
    pub fn audio_quality_snapshot(&self) -> (AudioQuality, u64) {
        let quality = self
            .audio_quality
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        (
            *quality,
            self.audio_quality_generation.load(Ordering::Relaxed),
        )
    }

    pub fn set_audio_quality(&self, quality: AudioQuality) {
        let changed = {
            let mut current = self
                .audio_quality
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if *current != quality {
                *current = quality;
                self.audio_quality_generation
                    .fetch_add(1, Ordering::Relaxed);
                true
            } else {
                false
            }
        };
        if changed {
            // 代际已递增；物理清空旧条目，避免切换后残留占位。
            self.caches.clear();
        }
    }

    /// 音质变化代际；用于让音质相关的短时缓存失效。
    pub fn audio_quality_generation(&self) -> u64 {
        self.audio_quality_generation.load(Ordering::Relaxed)
    }

    /// 会话变化代际；用于让旧账号的短时缓存失效。
    pub fn session_generation(&self) -> u64 {
        self.session_generation.load(Ordering::Relaxed)
    }

    /// 单次 API 请求的上限；reqwest 默认无总超时，网络挂起时会一直卡住界面。
    pub(super) const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

    /// 两次搜索之间的最小间隔，避免连打触发服务端按 IP 限流。
    const SEARCH_MIN_INTERVAL: Duration = Duration::from_millis(400);

    /// 预约一个搜索时间片；锁内只推进闸门，锁外再等待，避免持锁睡眠。
    async fn reserve_search_slot(&self) {
        let wait = {
            let mut next = self.search_gate.lock().await;
            let wait = next.saturating_duration_since(Instant::now());
            *next = Instant::now().max(*next) + Self::SEARCH_MIN_INTERVAL;
            wait
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }

    /// 给所有 API 调用套上并发上限与统一超时；挂起时转成可显示的服务错误。
    pub(super) async fn request<F, T>(&self, future: F) -> Result<T, ServiceError>
    where
        F: Future<Output = Result<T, NcmError>>,
    {
        let _permit = self
            .request_gate
            .acquire()
            .await
            .map_err(|_| ServiceError::Request("请求并发闸门已关闭".to_string()))?;
        Self::request_with_timeout(future, Self::REQUEST_TIMEOUT).await
    }

    async fn request_with_timeout<F, T>(future: F, limit: Duration) -> Result<T, ServiceError>
    where
        F: Future<Output = Result<T, NcmError>>,
    {
        tokio::time::timeout(limit, future)
            .await
            .map_err(|_| ServiceError::Request(format!("请求超时（{} 秒）", limit.as_secs())))?
            .map_err(ServiceError::from)
    }

    /// 取出当前 API 客户端快照；请求前克隆，避免持锁跨 await。
    pub(super) fn api(&self) -> ncm_api_rs::request::ApiClient {
        self.client
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// 应用新 cookie 并持久化；先写盘再更新共享客户端。
    pub fn apply_cookie(&mut self, cookie: String) -> io::Result<()> {
        if !has_session_cookie(&cookie) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "cookie 中没有有效会话",
            ));
        }
        if let Some(store) = &self.cookie_store {
            store.save(&cookie)?;
        }
        self.client
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .set_cookie(cookie);
        self.session_generation.fetch_add(1, Ordering::Relaxed);
        self.clear_caches();
        Ok(())
    }

    /// 退出登录：丢弃共享会话 cookie 并清除持久化内容。
    pub fn clear_cookie(&mut self) -> io::Result<()> {
        if let Some(store) = &self.cookie_store {
            store.clear()?;
        }
        *self
            .client
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = create_client(None);
        self.session_generation.fetch_add(1, Ordering::Relaxed);
        self.clear_caches();
        Ok(())
    }

    /// 清空共享的歌曲详情缓存，以及当前歌曲的内存与磁盘歌词缓存。
    ///
    /// 账号切换、退出登录或播放器收到 `ClearAccountCaches` 时调用。
    /// 歌曲展示元数据是公开信息，不随账号/会话/音质清理。
    pub fn clear_caches(&self) {
        self.caches.clear();
        self.lyric_cache.clear();
    }

    /// 进程退出前把尚未落盘的歌曲元数据缓存同步刷出（有界等待）。
    ///
    /// 只在 UI 进程退出路径调用；纯内存服务（service 进程/测试）为空操作。
    pub fn flush_song_meta_cache(&self) {
        self.song_meta.flush_on_exit(Duration::from_secs(1));
    }

    /// 更新当前播放歌曲身份；切歌或队列清空时由播放控制器调用。
    ///
    /// 当前歌曲变化会立即删除旧歌的内存与磁盘歌词缓存；同一首歌重新加载时保留缓存。
    pub fn set_current_song(&self, song_id: Option<u64>) {
        self.lyric_cache.set_current_song(song_id);
    }

    #[cfg(test)]
    fn record_request(&self, kind: &'static str, song_id: u64) {
        self.request_log
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((kind, song_id));
    }

    #[cfg(test)]
    pub(crate) fn request_log_snapshot(&self) -> Vec<(&'static str, u64)> {
        self.request_log
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn clear_request_log(&self) {
        self.request_log
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clear();
    }

    /// 当前代际下的单曲缓存键。
    #[cfg(test)]
    fn cache_key(&self, song_id: u64) -> CacheKey {
        CacheKey::new(
            song_id,
            self.session_generation(),
            self.audio_quality_generation(),
        )
    }

    /// 是否存在有效的持久化登录 cookie。
    pub fn has_cookie(&self) -> bool {
        self.cookie_store
            .as_ref()
            .and_then(restore_session_cookie)
            .is_some()
    }

    /// 把二维码登录成功返回的 cookie 接到当前服务。
    pub fn accept_qr_login(&mut self, status: &QrLoginStatus) -> io::Result<()> {
        if let QrLoginStatus::Success {
            cookie: Some(cookie),
        } = status
        {
            self.apply_cookie(cookie.clone())?;
        }
        Ok(())
    }

    /// 邮箱登录。返回可直接交给 `apply_cookie` 持久化的 cookie。
    pub async fn login_email(&self, email: &str, password: &str) -> Result<String, ServiceError> {
        let request = EmailLoginRequest::new(email, password);
        let response = self
            .request(self.api().login(&query_from(&request)))
            .await?;
        check_response(&response.status, &response.body)?;
        require_login_cookie(&response)
    }

    /// 手机号 + 密码登录。
    pub async fn login_phone(&self, phone: &str, password: &str) -> Result<String, ServiceError> {
        let request = PhoneLoginRequest::with_password(phone, password);
        let response = self
            .request(self.api().login_cellphone(&query_from(&request)))
            .await?;
        check_response(&response.status, &response.body)?;
        require_login_cookie(&response)
    }

    /// 手机号 + 短信验证码登录；验证码存在时 SDK 会忽略密码。
    pub async fn login_phone_with_captcha(
        &self,
        phone: &str,
        captcha: &str,
    ) -> Result<String, ServiceError> {
        let request = PhoneLoginRequest::with_captcha(phone, captcha);
        let response = self
            .request(self.api().login_cellphone(&query_from(&request)))
            .await?;
        check_response(&response.status, &response.body)?;
        require_login_cookie(&response)
    }

    /// 刷新账号登录态；不支持二维码登录返回的 cookie。
    /// 返回新 cookie，由调用方决定是否应用与持久化。
    pub async fn refresh_login(&self) -> Result<String, ServiceError> {
        let request = RefreshLoginRequest;
        let response = self
            .request(self.api().login_refresh(&query_from(&request)))
            .await?;
        check_response(&response.status, &response.body)?;
        require_login_cookie(&response)
    }

    /// 向手机号发送登录验证码。
    pub async fn send_login_captcha(&self, phone: &str) -> Result<(), ServiceError> {
        let request = CaptchaSentRequest::new(phone);
        let response = self
            .request(self.api().captcha_sent(&query_from(&request)))
            .await?;
        check_response(&response.status, &response.body)
    }

    /// 按请求搜索，返回单曲、专辑、歌手、歌单、用户等全部命中分类。
    pub async fn search(&self, request: &SearchRequest) -> Result<SearchResult, ServiceError> {
        self.reserve_search_slot().await;
        let query = search_query(request);
        let response = self.request(self.api().search(&query)).await?;
        check_response(&response.status, &response.body)?;
        reject_soft_limited_search(&response.body)?;

        let kind = request.kind();
        let result: SearchResult = if kind == SearchType::Comprehensive {
            let payload: ComprehensiveSearchResponse = decode(response.body)?;
            let mut result = payload.result;
            if let Some(section) = result.song.as_mut() {
                self.enrich_songs(&mut section.songs).await;
            }
            result.into()
        } else {
            let payload: SearchResponse = decode(response.body)?;
            let mut raw = payload.result;
            self.enrich_songs(&mut raw.songs).await;
            raw.into_search_result(kind)
        };
        self.song_meta.remember_songs(&result.songs);
        Ok(result)
    }

    /// 搜索结果的单曲只有 `album.picId`，详情接口才给出 `al.picUrl`；
    /// 一次批量请求把封面/专辑名/上架时间补齐。详情失败不影响搜索结果本身。
    ///
    /// 播放地址不在这里批量解析：点击播放时由播放控制器按当前音质懒解析，
    /// 避免每个搜索页/后台补页为整页歌曲额外发 N 次 `song/url` 请求。
    async fn enrich_songs(&self, songs: &mut Vec<SearchSong>) {
        if songs.is_empty() {
            return;
        }
        let ids: Vec<u64> = songs.iter().map(|song| song.id).collect();
        let details = match self.song_details(&SongDetailsRequest::new(ids)).await {
            Ok(details) => details,
            Err(error) => {
                eprintln!("搜索结果补充歌曲详情失败：{error}");
                return;
            }
        };
        let mut by_id = std::collections::HashMap::new();
        for song in details {
            by_id.insert(song.id, song);
        }
        for song in songs {
            if let Some(detail) = by_id.get(&song.id) {
                if let Some(album) = detail.album.as_ref() {
                    let has_cover = song.album.as_ref().is_some_and(|album| {
                        album.pic_url.as_deref().is_some_and(|url| !url.is_empty())
                            || album.pic_id.is_some()
                    });
                    if !has_cover {
                        let mut merged = song.album.take().unwrap_or_default();
                        merged.pic_url = album.pic_url.clone().filter(|url| !url.is_empty());
                        merged.pic_id = album.pic_id;
                        if merged.name.is_empty() {
                            merged.name = album.name.clone();
                        }
                        if merged.publish_time.is_none() {
                            merged.publish_time = album.publish_time;
                        }
                        song.album = Some(merged);
                    }
                }
                if song.publish_time.is_none() {
                    song.publish_time = detail.publish_time;
                }
            }
        }
    }

    /// 批量播放地址，按歌曲 ID 索引；取不到地址的歌曲不会出现在结果里。
    ///
    /// 新版 `song/url/v1` 只支持单曲，这里按 id 分批并发解析；全部失败时返回
    /// 首个错误，部分失败则保留成功结果。播放链路按需解析单曲，本方法保留给
    /// 需要一次批量解析多首地址的调用方。
    pub async fn song_urls(
        &self,
        ids: &[u64],
    ) -> Result<std::collections::HashMap<u64, ResolvedSongUrl>, ServiceError> {
        // 控制并发，避免一次搜索补全就对风控接口发出几十个并行请求。
        const BATCH: usize = 8;

        let mut urls = std::collections::HashMap::new();
        let mut first_error = None;
        for chunk in ids.chunks(BATCH) {
            let mut tasks = tokio::task::JoinSet::new();
            for &id in chunk {
                let service = self.clone();
                tasks.spawn(async move { (id, service.resolve_song_url_v1(id).await) });
            }
            while let Some(joined) = tasks.join_next().await {
                let Ok((id, resolved)) = joined else {
                    continue;
                };
                match resolved {
                    Ok(source) => {
                        urls.insert(id, source);
                    }
                    Err(error) => {
                        first_error.get_or_insert(error);
                    }
                }
            }
        }
        match first_error {
            Some(error) if urls.is_empty() => Err(error),
            _ => Ok(urls),
        }
    }

    /// 批量歌曲详情。返回顺序与请求一致（接口本身按 ids 顺序响应）。
    ///
    /// 先查共享 LRU 缓存，只对缺失 ID 发一次批量网络请求；命中/新取到的
    /// 结果按原请求顺序重组，缺失的 ID 跳过。请求失败不写缓存并照常返回错误。
    pub async fn song_details(
        &self,
        request: &SongDetailsRequest,
    ) -> Result<Vec<Arc<SearchSong>>, ServiceError> {
        let ids = request.ids();
        if ids.is_empty() {
            return Ok(Vec::new());
        }

        // 在 await 前固定代际；网络期间会话/音质变化时旧键也不会命中新代际。
        let session_generation = self.session_generation();
        let audio_quality_generation = self.audio_quality_generation();
        let keys = |id: u64| CacheKey::new(id, session_generation, audio_quality_generation);
        let now = Instant::now();

        let mut unique_ids = Vec::with_capacity(ids.len());
        let mut seen = HashSet::with_capacity(ids.len());
        for &id in ids {
            if seen.insert(id) {
                unique_ids.push(id);
            }
        }

        let mut resolved: HashMap<u64, Arc<SearchSong>> = HashMap::new();
        let mut missing = Vec::new();
        {
            let mut cache = self
                .caches
                .details
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            for &id in &unique_ids {
                match cache.get(&keys(id), now) {
                    Some(song) => {
                        resolved.insert(id, Arc::clone(song));
                    }
                    None => missing.push(id),
                }
            }
        }

        if !missing.is_empty() {
            let request = SongDetailsRequest::new(missing.clone());
            let response = self
                .request(self.api().song_detail(&query_from(&request)))
                .await?;
            check_response(&response.status, &response.body)?;
            let fetched = decode::<SongDetailResponse>(response.body)?.songs;
            let missing_set: HashSet<u64> = missing.iter().copied().collect();
            let still_current = self.session_generation() == session_generation
                && self.audio_quality_generation() == audio_quality_generation;
            let now = Instant::now();
            let mut cache = self
                .caches
                .details
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            for song in fetched {
                if !missing_set.contains(&song.id) {
                    continue;
                }
                let song = Arc::new(song);
                if still_current {
                    cache.insert(keys(song.id), Arc::clone(&song), 1, now);
                }
                resolved.insert(song.id, song);
            }
        }

        let mut songs = Vec::with_capacity(resolved.len());
        for id in unique_ids {
            if let Some(song) = resolved.remove(&id) {
                songs.push(song);
            }
        }
        for song in &songs {
            self.song_meta
                .remember(&super::catalog::song_from_search_ref(song));
        }
        Ok(songs)
    }

    /// 获取歌曲播放地址。空 URL（版权/会员限制）转成可显示错误。
    pub async fn song_url(
        &self,
        request: &SongUrlRequest,
    ) -> Result<ResolvedSongUrl, ServiceError> {
        #[cfg(test)]
        self.record_request("url", request.id());
        self.resolve_song_url_v1(request.id()).await
    }

    async fn resolve_song_url_v1(&self, id: u64) -> Result<ResolvedSongUrl, ServiceError> {
        let request = SongUrlRequest::new(id).with_quality(self.audio_quality());
        let mut query = query_from(&request);
        // SDK 给 eapi 请求默认配 iPhone UA，而 eapi header 里的 os 默认是 pc；
        // song/url/v1 会校验双方一致性，不一致时固定返回 `Invalid parameter`。
        // 这里显式使用与 header 匹配的桌面端 UA。
        query.ua = Some(ncm_api_rs::util::config::choose_user_agent("eapi", "pc").to_string());
        let response = self.request(self.api().song_url_v1(&query)).await?;
        check_response(&response.status, &response.body)?;

        let payload: SongUrlResponse = decode(response.body)?;
        payload
            .data
            .first()
            .and_then(|song| song.resolved())
            .ok_or_else(no_playable_url)
    }

    /// 获取单首歌曲详情，供播放器展示元数据；命中共享详情缓存时不发请求。
    pub async fn song_detail(
        &self,
        request: &SongDetailRequest,
    ) -> Result<Option<Arc<SearchSong>>, ServiceError> {
        #[cfg(test)]
        self.record_request("detail", request.id());
        // 单曲与批量共用同一份详情缓存和接口查询参数（`ids=<id>`）。
        let batch = SongDetailsRequest::new(vec![request.id()]);
        Ok(self.song_details(&batch).await?.into_iter().next())
    }

    /// 把歌曲加入或移出“我喜欢的音乐”。
    pub async fn like_song(&self, request: &LikeRequest) -> Result<(), ServiceError> {
        let response = self
            .request(self.api().song_like(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        Ok(())
    }

    /// 获取歌词并解析为领域 `Lyric`。逐字 `yrc` 作为主时间轴，`lrc` 只补齐
    /// YRC 缺少的时间点；没有可用字符级 YRC 时整体回退到行级 LRC。
    /// 仅当前歌曲命中内存或磁盘当前歌曲缓存时直接返回；失败结果不写缓存。
    pub async fn lyric(&self, request: &LyricRequest) -> Result<Lyric, ServiceError> {
        self.lyric_with_force(request, false).await
    }

    /// 获取歌词；`force` 为真时跳过当前歌曲缓存读取，重新请求并在成功后替换缓存，
    /// 失败时保留已有缓存。
    pub async fn lyric_with_force(
        &self,
        request: &LyricRequest,
        force: bool,
    ) -> Result<Lyric, ServiceError> {
        let load = async {
            let response = self
                .request(self.api().lyric_new(&query_from(request)))
                .await?;
            check_response(&response.status, &response.body)?;

            let payload: LyricResponse = decode(response.body)?;
            let lrc_lines = parse_lrc(&payload.lrc.lyric);
            let yrc_lines = payload
                .yrc
                .as_ref()
                .map(|yrc| parse_yrc(&yrc.lyric))
                .unwrap_or_default();
            let merged = Lyric::new(merge_lyrics(yrc_lines, lrc_lines));
            Ok(Lyric::new(normalize_lyric_layout(merged.lines())))
        };
        self.lyric_with_loader(request, force, load).await
    }

    /// 当前歌曲歌词缓存与请求的统一入口；把实际请求抽象成 future 以便独立测试。
    async fn lyric_with_loader<F>(
        &self,
        request: &LyricRequest,
        force: bool,
        load: F,
    ) -> Result<Lyric, ServiceError>
    where
        F: Future<Output = Result<Lyric, ServiceError>>,
    {
        let song_id = request.id();
        let token = self.lyric_cache.begin_request(song_id);
        if let Some(token) = token {
            if !force {
                if let Some(lyric) = self.lyric_cache.load_cached(token).await {
                    return Ok(lyric);
                }
            }
        }

        #[cfg(test)]
        self.record_request("lyric", song_id);
        let lyric = load.await?;
        if let Some(token) = token {
            self.lyric_cache.store(token, &lyric);
        }
        Ok(lyric)
    }

    /// 获取歌单详情，按 `trackIds` 映射为领域 `Playlist`，并保留头部元数据。
    pub async fn playlist_detail(
        &self,
        request: &PlaylistDetailRequest,
    ) -> Result<Playlist, ServiceError> {
        let response = self
            .request(self.api().playlist_detail(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;

        let payload: PlaylistDetailResponse = decode(response.body)?;
        Ok(playlist_from_detail(payload.playlist))
    }

    /// 生成二维码登录用的 key。
    pub async fn qr_key(&self, request: &QrKeyRequest) -> Result<String, ServiceError> {
        let response = self
            .request(self.api().login_qr_key(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let payload: QrKeyResponse = decode(response.body)?;
        Ok(payload.unikey)
    }

    /// 按 key 生成二维码内容；`qrimg` 返回纯 base64（不带 data URL 前缀）。
    pub async fn qr_create(&self, request: &QrCreateRequest) -> Result<QrCreateData, ServiceError> {
        let response = self
            .request(self.api().login_qr_create(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let payload: QrCreateResponse = decode(response.body)?;
        let mut data = payload.data;
        data.qrimg = qrimg_base64(&data.qrimg);
        Ok(data)
    }

    /// 轮询扫码状态；800-803 是流程状态，不按接口错误处理。
    pub async fn qr_check(&self, request: &QrCheckRequest) -> Result<QrLoginStatus, ServiceError> {
        let response = self
            .request(self.api().login_qr_check(&query_from(request)))
            .await?;
        if response.status != 200 {
            return Err(ServiceError::Request(format!(
                "HTTP 状态 {}",
                response.status
            )));
        }
        // 扫码成功时 cookie 可能出现在 Set-Cookie 或 body["cookie"]（字符串/对象）。
        let cookie = extract_login_cookie(&response).filter(|value| has_session_cookie(value));
        let code = response
            .body
            .get("code")
            .and_then(|value| {
                value
                    .as_i64()
                    .or_else(|| value.as_str()?.parse::<i64>().ok())
            })
            .ok_or_else(|| ServiceError::MalformedResponse("扫码响应缺少 code".to_string()))?;
        let message = response
            .body
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();

        Ok(match code {
            800 => QrLoginStatus::Expired,
            801 => QrLoginStatus::WaitingScan,
            802 => QrLoginStatus::WaitingConfirm,
            803 => QrLoginStatus::Success { cookie },
            code => QrLoginStatus::Unexpected { code, message },
        })
    }
}

pub(super) fn query_from(request: impl Into<ncm_api_rs::Query>) -> ncm_api_rs::Query {
    request.into()
}

fn no_playable_url() -> ServiceError {
    ServiceError::Api {
        code: 404,
        message: "该歌曲暂无可用播放地址".into(),
    }
}

fn playlist_from_detail(raw: crate::service::dto::PlaylistDetail) -> Playlist {
    let meta = PlaylistMeta {
        cover_url: raw.cover_url.filter(|url| !url.is_empty()),
        description: raw.description.unwrap_or_default(),
        tags: raw.tags,
        creator: raw.creator.map(playlist_user),
        subscribers: raw.subscribers.into_iter().map(playlist_user).collect(),
        play_count: raw.play_count,
        subscribed_count: raw.subscribed_count,
        comment_count: raw.comment_count,
        share_count: raw.share_count,
        track_count: raw.track_count,
        create_time_ms: raw.create_time,
        update_time_ms: raw.update_time,
        subscribed: raw.subscribed,
    };
    let mut playlist = Playlist::new(raw.id, raw.name).with_meta(meta);
    for track in raw.track_ids {
        playlist.push_song(track.id);
    }
    playlist
}

fn playlist_user(raw: crate::service::dto::PlaylistUser) -> PlaylistUser {
    PlaylistUser::new(raw.id, raw.nickname, raw.avatar_url)
}

/// 搜索是公开接口；账号 Cookie 会触发按账号限流，因此显式覆盖为空 Cookie。
fn search_query(request: &SearchRequest) -> ncm_api_rs::Query {
    query_from(request).cookie("")
}

/// Set-Cookie 属性不是 cookie 本身，持久化时要丢弃。
const COOKIE_ATTRIBUTES: &[&str] = &[
    "path",
    "expires",
    "max-age",
    "domain",
    "httponly",
    "secure",
    "samesite",
    "priority",
    "comment",
    "commenturl",
    "version",
    "partitioned",
];

fn cookie_pair(part: &str) -> Option<(String, String)> {
    let (name, value) = part.trim().split_once('=')?;
    let name = name.trim();
    let value = value.trim().trim_matches('"');
    let name_lower = name.to_ascii_lowercase();
    if name.is_empty()
        || value.is_empty()
        || COOKIE_ATTRIBUTES.contains(&name_lower.as_str())
        || matches!(
            value.to_ascii_lowercase().as_str(),
            "deleted" | "expired" | "removed" | "null"
        )
    {
        return None;
    }
    Some((name.to_string(), value.to_string()))
}

fn push_cookie_pair(pairs: &mut Vec<(String, String)>, part: &str) {
    let Some((name, value)) = cookie_pair(part) else {
        return;
    };
    // 同一 name 保留后出现的值：body 中的 cookie 优先于响应头。
    if let Some(existing) = pairs.iter_mut().find(|(key, _)| key == &name) {
        existing.1 = value;
    } else {
        pairs.push((name, value));
    }
}

/// 从 `ApiResponse.cookie`（Set-Cookie 头）与 `body["cookie"]` 中提取可持久化的 cookie。
///
/// body 中的 cookie 可能是 `"k=v; k2=v2"` 字符串，也可能是名值对象。
pub(super) fn extract_login_cookie(response: &ApiResponse) -> Option<String> {
    let mut pairs = Vec::new();
    for header in &response.cookie {
        for part in header.split(';') {
            push_cookie_pair(&mut pairs, part);
        }
    }
    match response.body.get("cookie") {
        Some(Value::String(cookies)) => {
            for part in cookies.split(';') {
                push_cookie_pair(&mut pairs, part);
            }
        }
        Some(Value::Object(cookies)) => {
            for (name, value) in cookies {
                let value = match value {
                    Value::String(value) => value.clone(),
                    Value::Number(value) => value.to_string(),
                    _ => continue,
                };
                push_cookie_pair(&mut pairs, &format!("{name}={value}"));
            }
        }
        _ => {}
    }
    if pairs.is_empty() {
        return None;
    }
    Some(
        pairs
            .into_iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; "),
    )
}

fn require_login_cookie(response: &ApiResponse) -> Result<String, ServiceError> {
    extract_login_cookie(response)
        .filter(|value| has_session_cookie(value))
        .ok_or_else(|| {
            ServiceError::MalformedResponse("登录成功但响应中没有可用的会话 cookie".to_string())
        })
}

/// 网易云的有效登录会话至少有 `MUSIC_U`；只有 NMTID/__csrf 不算已登录。
fn has_session_cookie(cookies: &str) -> bool {
    cookies
        .split(';')
        .any(|part| part.trim_start().starts_with("MUSIC_U="))
}

/// 只把包含有效会话的 cookie 当作可恢复登录态。
fn restore_session_cookie(store: &CookieStore) -> Option<String> {
    store
        .load()
        .ok()
        .flatten()
        .filter(|cookie| has_session_cookie(cookie))
}

pub(super) fn check_response(status: &i64, body: &Value) -> Result<(), ServiceError> {
    if *status != 200 {
        return Err(match *status {
            // 301（网易云需要登录）与 HTTP 401 都走同一套会话失效路径。
            301 | 401 => ServiceError::AuthRequired(api_message(body, "需要登录")),
            300..=399 => ServiceError::Redirect {
                code: *status,
                message: api_message(body, "请求被重定向"),
            },
            429 => ServiceError::RateLimited(api_message(body, "操作频繁，请稍候再试")),
            _ => ServiceError::Request(format!("HTTP 状态 {status}")),
        });
    }
    check_api_code(body)
}

fn check_api_code(body: &Value) -> Result<(), ServiceError> {
    let code = body.get("code").and_then(Value::as_i64).unwrap_or(200);
    if code == 200 {
        return Ok(());
    }
    let message = api_message(body, "接口返回错误");
    // 粉丝/关注列表在用户设置隐私时返回 400 + 「用户隐私无权限查看」。
    if code == 400 && message.contains("隐私") {
        return Err(ServiceError::PrivateContent(message));
    }
    match code {
        301 => Err(ServiceError::AuthRequired(message)),
        300..=399 => Err(ServiceError::Redirect { code, message }),
        405 | 429 => Err(ServiceError::RateLimited(message)),
        _ => Err(ServiceError::Api { code, message }),
    }
}

/// 搜索可能以 HTTP 200 返回风控占位结果；提前识别，避免把垃圾数据当成结果。
fn reject_soft_limited_search(body: &Value) -> Result<(), ServiceError> {
    if body.get("abroad").and_then(Value::as_bool) == Some(true) {
        return Err(ServiceError::RateLimited("搜索返回海外加密结果".into()));
    }
    match body.get("result") {
        Some(Value::String(_) | Value::Array(_) | Value::Null) => {
            Err(ServiceError::RateLimited("搜索返回疑似被风控".into()))
        }
        _ => Ok(()),
    }
}

fn api_message(body: &Value, fallback: &str) -> String {
    // 不同接口用 `msg` 或 `message` 承载错误说明，需要都识别。
    body.get("msg")
        .or_else(|| body.get("message"))
        .and_then(Value::as_str)
        .filter(|message| !message.is_empty())
        .unwrap_or(fallback)
        .to_string()
}

pub(super) fn decode<T: DeserializeOwned>(body: Value) -> Result<T, ServiceError> {
    serde_json::from_value(body).map_err(|error| ServiceError::MalformedResponse(error.to_string()))
}

/// API 可能把二维码图片返回为 data URL；服务层统一收敛为纯 base64。
fn qrimg_base64(qrimg: &str) -> String {
    match qrimg.split_once(",") {
        Some((prefix, data)) if prefix.starts_with("data:") && prefix.contains(";base64") => {
            data.to_string()
        }
        _ => qrimg.to_string(),
    }
}

/// 把 LRC 文本解析为歌词行。`[ar:...]` 等元数据没有有效时间戳，会被忽略；
/// 一行带多个时间戳时，会为每个时间戳生成一行歌词。
fn parse_lrc(source: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();

    for raw in source.lines() {
        let mut rest = raw.trim();
        let mut stamps = Vec::new();

        while let Some(stripped) = rest.strip_prefix('[') {
            let Some((tag, remainder)) = stripped.split_once(']') else {
                break;
            };
            if let Some(stamp) = parse_stamp(tag) {
                stamps.push(stamp);
            }
            rest = remainder;
        }

        let text = rest.trim();
        if stamps.is_empty() || text.is_empty() {
            continue;
        }
        for stamp in stamps {
            lines.push(LyricLine::new(stamp, text));
        }
    }

    lines
}

/// 以 YRC 为主时间轴，用 LRC 补齐缺失时间点。
///
/// YRC 与 LRC 常来自不同时间戳精度，同一行歌词的起始时间可能相差数百毫秒到
/// 数秒，不能用时间点精确相等判断重复。这里先按「同一时间点」与「去掉空白后
/// 的文本」一对一匹配重复行，再用已匹配行的中位时间差作为整体偏移，丢弃偏移
/// 对齐后仍与 YRC 行高度重合的 LRC 行（容忍个别歌词文本的转录差异）；只有确实
/// 找不到对应 YRC 的 LRC 行才会补进时间轴。YRC 没有任何字符级行时整体回退到
/// LRC。结果由 `Lyric::new` 统一排序。
fn merge_lyrics(yrc: Vec<LyricLine>, lrc: Vec<LyricLine>) -> Vec<LyricLine> {
    if yrc.is_empty() || yrc.iter().all(|line| line.chars().is_empty()) {
        return lrc;
    }

    /// 偏移对齐后的同一行歌词允许的最大时间误差：覆盖 LRC 与 YRC 的细小抖动，
    /// 同时避免误吞相邻的独立歌词行。
    const ALIGN_TOLERANCE: Duration = Duration::from_millis(500);

    let yrc_times: HashSet<Duration> = yrc.iter().map(LyricLine::time).collect();
    let mut yrc_by_text: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, line) in yrc.iter().enumerate() {
        yrc_by_text
            .entry(normalize_lyric_text(line.text()))
            .or_default()
            .push(index);
    }
    let candidates: Vec<(LyricLine, String)> = lrc
        .into_iter()
        .filter(|line| !yrc_times.contains(&line.time()))
        .map(|line| {
            let normalized = normalize_lyric_text(line.text());
            (line, normalized)
        })
        .collect();
    if candidates.is_empty() {
        return yrc;
    }

    // 相同文本的候选对按时间差从近到远匹配，保证重复副歌不会被靠前的 LRC 行
    // 抢走本应属于后面那一次出现的位置。
    let mut pairs = Vec::new();
    for (lrc_index, (line, normalized)) in candidates.iter().enumerate() {
        let Some(indices) = yrc_by_text.get(normalized) else {
            continue;
        };
        for &yrc_index in indices {
            pairs.push((
                line.time().abs_diff(yrc[yrc_index].time()),
                yrc_index,
                lrc_index,
            ));
        }
    }
    pairs.sort_unstable_by_key(|&(distance, _, _)| distance);

    let mut consumed = vec![false; yrc.len()];
    let mut matched_lrc = vec![false; candidates.len()];
    let mut offset_samples = Vec::new();
    for (_, yrc_index, lrc_index) in pairs {
        if consumed[yrc_index] || matched_lrc[lrc_index] {
            continue;
        }
        consumed[yrc_index] = true;
        matched_lrc[lrc_index] = true;
        let offset = yrc[yrc_index].time().as_nanos() as i128
            - candidates[lrc_index].0.time().as_nanos() as i128;
        offset_samples.push(offset);
    }
    offset_samples.sort_unstable();
    let offset_ns = offset_samples
        .get(offset_samples.len() / 2)
        .copied()
        .unwrap_or(0);

    let tolerance_ns = ALIGN_TOLERANCE.as_nanos();
    let mut extra = Vec::new();
    for (lrc_index, (line, _)) in candidates.into_iter().enumerate() {
        if matched_lrc[lrc_index] {
            continue;
        }
        let matched = yrc
            .iter()
            .enumerate()
            .filter(|(yrc_index, _)| !consumed[*yrc_index])
            .map(|(yrc_index, candidate)| {
                let aligned_diff = (candidate.time().as_nanos() as i128)
                    - (line.time().as_nanos() as i128 + offset_ns);
                (aligned_diff.unsigned_abs(), yrc_index)
            })
            .filter(|(distance, _)| *distance <= tolerance_ns)
            .min_by_key(|(distance, _)| *distance)
            .map(|(_, yrc_index)| yrc_index);
        if let Some(yrc_index) = matched {
            consumed[yrc_index] = true;
            continue;
        }
        extra.push(line);
    }

    let mut merged = yrc;
    merged.extend(extra);
    merged
}

/// 忽略空白差异后的歌词文本，兼容 LRC 与 YRC 的空格排版差异。
fn normalize_lyric_text(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_whitespace()).collect()
}

/// 连续超长空白通常是上游把多个歌词短句拼进同一行的排版残留。
///
/// 单个空格保留（如“我不难过 这不算什么”）；连续 4 个及以上空白，或连续
/// 2 个及以上全角空格，按分句边界拆成独立歌词行。YRC 行沿用空白后首字符的
/// 精确时间；只有 LRC 时在相邻行时间之间按可见字符数插值。
fn normalize_lyric_layout(lines: &[LyricLine]) -> Vec<LyricLine> {
    let mut normalized = Vec::with_capacity(lines.len());

    for (index, line) in lines.iter().enumerate() {
        let previous_time = index
            .checked_sub(1)
            .and_then(|previous| lines.get(previous))
            .map(LyricLine::time);
        let next_time = lines.get(index + 1).map(LyricLine::time);
        let clauses = split_lyric_clauses(line);
        if clauses.is_empty() {
            continue;
        }
        if clauses.len() == 1 && clauses[0].text == line.text() {
            normalized.push(line.clone());
            continue;
        }

        let fallback_times = clause_fallback_times(line.time(), previous_time, next_time, &clauses);
        let mut previous_clause_time = line.time();
        for (clause_index, (clause, fallback_time)) in
            clauses.into_iter().zip(fallback_times).enumerate()
        {
            let time = if clause_index == 0 {
                line.time()
            } else {
                clause
                    .chars
                    .first()
                    .map(LyricChar::start)
                    .filter(|time| *time > previous_clause_time)
                    .unwrap_or(fallback_time)
            };
            previous_clause_time = time;
            if clause.chars.is_empty() {
                normalized.push(LyricLine::new(time, clause.text));
            } else {
                normalized.push(LyricLine::with_chars(time, clause.text, clause.chars));
            }
        }
    }

    normalized
}

#[derive(Clone, Copy, Debug)]
enum LyricLayoutAtom {
    Char {
        ch: char,
        byte_start: usize,
    },
    Whitespace {
        byte_start: usize,
        count: usize,
        fullwidth: usize,
        first: char,
    },
}

impl LyricLayoutAtom {
    fn is_long_gap(self) -> bool {
        matches!(
            self,
            Self::Whitespace {
                count,
                fullwidth,
                ..
            } if count >= 4 || fullwidth >= 2
        )
    }

    fn normalized_space(self) -> char {
        match self {
            Self::Whitespace {
                count: 1, first, ..
            } if first == ' ' || first == '\u{3000}' => first,
            _ => ' ',
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct LyricOutputChar {
    ch: char,
    source_byte: usize,
}

#[derive(Debug)]
struct LyricClause {
    text: String,
    chars: Vec<LyricChar>,
}

fn split_lyric_clauses(line: &LyricLine) -> Vec<LyricClause> {
    let atoms = lyric_layout_atoms(line.text());
    let Some(first_text) = atoms
        .iter()
        .position(|atom| matches!(atom, LyricLayoutAtom::Char { .. }))
    else {
        return Vec::new();
    };
    let Some(last_text) = atoms
        .iter()
        .rposition(|atom| matches!(atom, LyricLayoutAtom::Char { .. }))
    else {
        return Vec::new();
    };

    let mut clause_chars: Vec<Vec<LyricOutputChar>> = vec![Vec::new()];
    for atom in &atoms[first_text..=last_text] {
        match *atom {
            LyricLayoutAtom::Char { ch, byte_start } => {
                clause_chars
                    .last_mut()
                    .expect("clause list starts with one entry")
                    .push(LyricOutputChar {
                        ch,
                        source_byte: byte_start,
                    });
            }
            LyricLayoutAtom::Whitespace { .. } if atom.is_long_gap() => {
                if !clause_chars
                    .last()
                    .expect("clause list starts with one entry")
                    .is_empty()
                {
                    clause_chars.push(Vec::new());
                }
            }
            LyricLayoutAtom::Whitespace { byte_start, .. } => {
                clause_chars
                    .last_mut()
                    .expect("clause list starts with one entry")
                    .push(LyricOutputChar {
                        ch: atom.normalized_space(),
                        source_byte: byte_start,
                    });
            }
        }
    }
    clause_chars.retain(|chars| !chars.is_empty());

    clause_chars
        .into_iter()
        .map(|chars| {
            let text = chars.iter().map(|ch| ch.ch).collect::<String>();
            let timed_chars = rebuild_clause_chars(line.chars(), &chars);
            LyricClause {
                text,
                chars: timed_chars,
            }
        })
        .collect()
}

fn lyric_layout_atoms(text: &str) -> Vec<LyricLayoutAtom> {
    let mut atoms = Vec::new();
    let mut chars = text.char_indices().peekable();

    while let Some((byte_start, ch)) = chars.next() {
        if !ch.is_whitespace() {
            atoms.push(LyricLayoutAtom::Char { ch, byte_start });
            continue;
        }

        let first = ch;
        let mut count = 1usize;
        let mut fullwidth = usize::from(ch == '\u{3000}');
        while let Some(&(_, next)) = chars.peek() {
            if !next.is_whitespace() {
                break;
            }
            chars.next();
            count += 1;
            fullwidth += usize::from(next == '\u{3000}');
        }
        atoms.push(LyricLayoutAtom::Whitespace {
            byte_start,
            count,
            fullwidth,
            first,
        });
    }

    atoms
}

fn rebuild_clause_chars(
    original_chars: &[LyricChar],
    clause: &[LyricOutputChar],
) -> Vec<LyricChar> {
    if original_chars.is_empty() || clause.is_empty() {
        return Vec::new();
    }

    let mut rebuilt = Vec::new();
    let mut segment_index = 0usize;
    let mut segment_end = original_chars[0].byte_len();
    let mut current_segment = None;
    let mut current_len = 0usize;

    for output in clause {
        while segment_index + 1 < original_chars.len() && output.source_byte >= segment_end {
            segment_index += 1;
            segment_end = segment_end.saturating_add(original_chars[segment_index].byte_len());
        }
        if output.source_byte >= segment_end {
            return Vec::new();
        }

        let char_len = output.ch.len_utf8();
        if current_segment == Some(segment_index) {
            current_len = current_len.saturating_add(char_len);
        } else {
            if let Some(previous) = current_segment {
                let source = &original_chars[previous];
                rebuilt.push(LyricChar::new(
                    source.start(),
                    source.duration(),
                    current_len,
                ));
            }
            current_segment = Some(segment_index);
            current_len = char_len;
        }
    }

    if let Some(previous) = current_segment {
        let source = &original_chars[previous];
        rebuilt.push(LyricChar::new(
            source.start(),
            source.duration(),
            current_len,
        ));
    }
    rebuilt
}

fn clause_fallback_times(
    line_time: Duration,
    previous_time: Option<Duration>,
    next_time: Option<Duration>,
    clauses: &[LyricClause],
) -> Vec<Duration> {
    if clauses.len() <= 1 {
        return vec![line_time];
    }

    let end = next_time
        .filter(|time| *time > line_time)
        .or_else(|| {
            previous_time
                .filter(|time| *time < line_time)
                .map(|time| line_time.saturating_add(line_time.saturating_sub(time)))
        })
        .unwrap_or_else(|| line_time.saturating_add(Duration::from_secs(2)));
    let span = end.saturating_sub(line_time);
    let total_chars = clauses
        .iter()
        .map(|clause| clause.text.chars().count())
        .sum::<usize>()
        .max(1);

    let mut before = 0usize;
    clauses
        .iter()
        .enumerate()
        .map(|(index, clause)| {
            let time = if index == 0 {
                line_time
            } else {
                line_time.saturating_add(scale_duration(span, before, total_chars))
            };
            before = before.saturating_add(clause.text.chars().count());
            time
        })
        .collect()
}

fn scale_duration(span: Duration, numerator: usize, denominator: usize) -> Duration {
    if numerator == 0 || denominator == 0 {
        return Duration::ZERO;
    }
    let nanos = span.as_nanos().saturating_mul(numerator as u128) / denominator as u128;
    Duration::from_nanos(nanos.min(u64::MAX as u128) as u64)
}

/// 解析 `[mm:ss.xx]` 形式的时间戳，返回从歌曲开头算起的时长。
fn parse_stamp(tag: &str) -> Option<Duration> {
    let (minutes_text, seconds_text) = tag.split_once(':')?;
    let minutes: u64 = minutes_text.parse().ok()?;

    let (seconds_text, fraction) = match seconds_text.split_once('.') {
        Some((seconds, fraction)) => (seconds, Some(fraction)),
        None => (seconds_text, None),
    };
    let seconds: u64 = seconds_text.parse().ok()?;

    let millis = match fraction {
        Some(fraction) => {
            let digits: String = fraction.chars().take(3).collect();
            let mut value: u64 = digits.parse().ok()?;
            match digits.len() {
                1 => value *= 100,
                2 => value *= 10,
                _ => {}
            }
            value
        }
        None => 0,
    };

    Some(Duration::from_secs(minutes * 60 + seconds) + Duration::from_millis(millis))
}

/// 把 yrc 逐字歌词解析为带字符时间的歌词行。
///
/// 每行形如 `[line_start,line_duration](char_start,char_duration,flag)字符...`；
/// 行头 duration 与字符 flag 均忽略。只有括号内是 2~3 个纯数字时才当作时间
/// token，歌词正文里的 `(Live)` 之类会原样保留。JSON credits 行直接跳过。
fn parse_yrc(source: &str) -> Vec<LyricLine> {
    let mut lines = Vec::new();

    for raw in source.lines() {
        let raw = raw.trim_end_matches('\r');
        let trimmed = raw.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('{') {
            continue;
        }

        let Some((start, body)) = parse_yrc_line_header(trimmed) else {
            continue;
        };
        let (text, chars) = parse_yrc_body(body);
        if text.is_empty() || chars.is_empty() {
            continue;
        }
        lines.push(yrc_line(start, text, chars));
    }

    lines
}

/// 构造逐字行；字符字节总长不匹配时退化为行级歌词，保留整行文本。
fn yrc_line(time: Duration, text: String, chars: Vec<LyricChar>) -> LyricLine {
    if chars.iter().map(|ch| ch.byte_len()).sum::<usize>() == text.len() {
        LyricLine::with_chars(time, text, chars)
    } else {
        LyricLine::new(time, text)
    }
}

/// 解析行头 `[start,duration]`，返回起始时间与剩余行体。
fn parse_yrc_line_header(line: &str) -> Option<(Duration, &str)> {
    let (header, body) = line.strip_prefix('[')?.split_once(']')?;
    let mut parts = header.split(',');
    let start_ms = parse_yrc_number(parts.next()?)?;
    // 行头 duration 解析但忽略；格式不合法时整行跳过。
    let _duration_ms = parse_yrc_number(parts.next()?)?;
    Some((Duration::from_millis(start_ms), body))
}

/// 解析括号内的字符时间 token；必须是 2 或 3 个纯数字。
fn parse_yrc_token(inner: &str) -> Option<(Duration, Duration)> {
    let mut parts = inner.split(',');
    let count = parts.clone().count();
    if !(2..=3).contains(&count) {
        return None;
    }

    let start_ms = parse_yrc_number(parts.next()?)?;
    let duration_ms = parse_yrc_number(parts.next()?)?;
    for part in parts {
        parse_yrc_number(part)?;
    }
    Some((
        Duration::from_millis(start_ms),
        Duration::from_millis(duration_ms),
    ))
}

fn parse_yrc_number(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// 按「时间 token + 文本」切分行体，返回整行文本与逐段字符时间。
///
/// `segment_start` 只在一个 token 被接受时前移，普通括号不会截断随后文本，
/// 因此 `(Live)` 这类正文会被完整保留在相邻字符段里。
fn parse_yrc_body(body: &str) -> (String, Vec<LyricChar>) {
    let mut text = String::new();
    let mut chars = Vec::new();
    let mut segment_start = 0usize;
    let mut scan = 0usize;
    let mut pending: Option<(Duration, Duration)> = None;

    while let Some(offset) = body[scan..].find('(') {
        let open = scan + offset;
        let Some(close_offset) = body[open + 1..].find(')') else {
            break;
        };
        let close = open + 1 + close_offset;
        if let Some((start, duration)) = parse_yrc_token(&body[open + 1..close]) {
            if let Some((pending_start, pending_duration)) = pending.take() {
                let segment = &body[segment_start..open];
                if !segment.is_empty() {
                    text.push_str(segment);
                    chars.push(LyricChar::new(
                        pending_start,
                        pending_duration,
                        segment.len(),
                    ));
                }
            }
            // 第一个 token 之前若存在文本，没有时间信息，按未知前缀丢弃。
            pending = Some((start, duration));
            segment_start = close + 1;
            scan = close + 1;
        } else {
            // 普通括号不属于时间 token；只越过左括号，保留整段正文。
            scan = open + 1;
        }
    }

    if let Some((start, duration)) = pending {
        let segment = &body[segment_start..];
        if !segment.is_empty() {
            text.push_str(segment);
            chars.push(LyricChar::new(start, duration, segment.len()));
        }
    }

    (text, chars)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::cookie::CookieStore;

    fn line_at_millis(millis: u64, text: &str) -> LyricLine {
        LyricLine::new(Duration::from_millis(millis), text)
    }

    fn char_line_at_millis(millis: u64, text: &str) -> LyricLine {
        let time = Duration::from_millis(millis);
        LyricLine::with_chars(
            time,
            text,
            vec![LyricChar::new(time, Duration::from_millis(100), text.len())],
        )
    }

    #[tokio::test]
    async fn request_times_out_into_service_error() {
        let result = MusicService::request_with_timeout(
            std::future::pending::<Result<(), NcmError>>(),
            Duration::from_millis(10),
        )
        .await;
        assert!(matches!(result, Err(ServiceError::Request(_))));
    }

    #[tokio::test]
    async fn empty_song_urls_returns_without_requests() {
        let service = MusicService::new(None);
        let urls = service.song_urls(&[]).await.unwrap();
        assert!(urls.is_empty());
    }

    #[test]
    fn search_response_keeps_all_result_categories() {
        let payload: SearchResponse = decode(serde_json::json!({
            "result": {
                "songCount": 336,
                "hasMore": true,
                "songs": [{"id": 1, "name": "晴天", "ar": [{"id": 6452, "name": "周杰伦"}], "dt": 269000}],
                "albums": [{"id": 2, "name": "叶惠美", "artist": {"name": "周杰伦"}, "picUrl": "https://cover"}],
                "artists": [{"id": 3, "name": "周杰伦"}],
                "playlists": [{"id": 4, "name": " Jay Chou", "coverImgUrl": "https://playlist", "trackCount": 10}],
                "users": [{"userId": 5, "nickname": "Tomato", "avatarUrl": "https://avatar"}]
            }
        }))
        .unwrap();
        assert_eq!(payload.result.songs[0].id, 1);
        assert_eq!(payload.result.songs[0].artists[0].id, 6452);
        assert_eq!(payload.result.song_count, 336);
        assert_eq!(payload.result.has_more, Some(true));
        assert_eq!(payload.result.albums[0].artist.name, "周杰伦");
        assert_eq!(payload.result.playlists[0].track_count, 10);
        assert_eq!(payload.result.users[0].uid, 5);
        let result = payload.result.into_search_result(SearchType::Single);
        assert_eq!(result.songs[0].artist_id(), Some(6452));
        assert_eq!(result.song_count, 336);
        assert_eq!(result.song_has_more, Some(true));
        assert_eq!(result.album_has_more, None);
    }

    #[test]
    fn comprehensive_search_response_decodes_nested_sections() {
        let payload: ComprehensiveSearchResponse = decode(serde_json::json!({
            "code": 200,
            "result": {
                "order": ["song", "playList", "artist", "album", "sim_query", "user"],
                "song": {
                    "more": true,
                    "songs": [{
                        "id": 1,
                        "name": "晴天",
                        "ar": [{"id": 6452, "name": "周杰伦"}],
                        "dt": 269000
                    }]
                },
                "album": {
                    "more": false,
                    "albums": [{
                        "id": 2,
                        "name": "叶惠美",
                        "artist": {"id": 6452, "name": "周杰伦"},
                        "size": 11
                    }]
                },
                "artist": {
                    "more": true,
                    "artists": [{"id": 6452, "name": "周杰伦", "img1v1Url": "https://img"}]
                },
                "playList": {
                    "more": true,
                    "playLists": [{"id": 4, "name": "Jay", "trackCount": 10}]
                },
                "user": {
                    "more": false,
                    "users": [{"userId": 5, "nickname": "Tomato"}]
                },
                "sim_query": {"more": false, "sim_querys": [{"keyword": "周杰伦"}]},
                "rec_query": []
            }
        }))
        .unwrap();
        let result: SearchResult = payload.result.into();
        assert_eq!(result.songs[0].artist_id(), Some(6452));
        assert_eq!(result.albums[0].track_count, 11);
        assert_eq!(result.artists[0].avatar_url.as_deref(), Some("https://img"));
        assert_eq!(result.playlists[0].id, 4);
        assert_eq!(result.users[0].uid, 5);
        assert_eq!(result.song_count, 1);
        assert_eq!(result.album_count, 1);
        assert_eq!(result.artist_count, 1);
        assert_eq!(result.playlist_count, 1);
        assert_eq!(result.user_count, 1);
        assert_eq!(result.song_has_more, Some(true));
        assert_eq!(result.album_has_more, Some(false));
        assert_eq!(result.artist_has_more, Some(true));
        assert_eq!(result.playlist_has_more, Some(true));
        assert_eq!(result.user_has_more, Some(false));
    }

    #[test]
    fn playlist_detail_maps_header_metadata_and_order() {
        let payload: PlaylistDetailResponse = decode(serde_json::json!({
            "playlist": {
                "id": 24381616,
                "name": "binaryify喜欢的音乐",
                "coverImgUrl": "https://cover",
                "description": "描述",
                "tags": ["欧美"],
                "playCount": 23497,
                "subscribedCount": 13,
                "subscribed": true,
                "commentCount": 2,
                "shareCount": 6,
                "trackCount": 1276,
                "createTime": 1407747901072u64,
                "updateTime": 1796174564867u64,
                "creator": {"userId": 32953014, "nickname": "binaryify", "avatarUrl": "https://avatar"},
                "subscribers": [{"userId": 131758421, "nickname": "大唐江流儿"}],
                "trackIds": [{"id": 3}, {"id": 1}, {"id": 2}]
            }
        }))
        .unwrap();

        let playlist = playlist_from_detail(payload.playlist);
        assert_eq!(playlist.song_ids(), &[3, 1, 2]);
        let meta = playlist.meta();
        assert_eq!(meta.cover_url.as_deref(), Some("https://cover"));
        assert_eq!(meta.description, "描述");
        assert_eq!(meta.tags, ["欧美"]);
        assert_eq!(meta.play_count, 23497);
        assert_eq!(meta.subscribed_count, 13);
        assert_eq!(meta.comment_count, 2);
        assert_eq!(meta.share_count, 6);
        assert_eq!(meta.track_count, 1276);
        assert_eq!(meta.create_time_ms, 1407747901072);
        assert_eq!(meta.update_time_ms, 1796174564867);
        assert!(meta.subscribed);
        let creator = meta.creator.as_ref().unwrap();
        assert_eq!(creator.nickname(), "binaryify");
        assert_eq!(meta.subscribers[0].nickname(), "大唐江流儿");
    }

    #[test]
    fn playlist_detail_defaults_subscribed_to_false_when_missing() {
        let payload: PlaylistDetailResponse = decode(serde_json::json!({
            "playlist": {
                "id": 42,
                "name": "没有 subscribed 字段",
                "trackIds": []
            }
        }))
        .unwrap();

        let playlist = playlist_from_detail(payload.playlist);
        assert!(!playlist.meta().subscribed);
    }

    #[test]
    fn search_response_reads_user_count_alias() {
        let payload: SearchResponse = decode(serde_json::json!({
            "result": {
                "userprofileCount": 9,
                "userprofiles": [{"userId": 5, "nickname": "Tomato"}]
            }
        }))
        .unwrap();
        assert_eq!(payload.result.user_count, 9);
        assert_eq!(payload.result.users[0].uid, 5);
    }

    #[test]
    fn restores_applies_and_clears_cookie() {
        let dir = std::env::temp_dir().join(format!(
            "reyalpcisum-service-cookie-test-{}-{}",
            std::process::id(),
            line!()
        ));
        let store = CookieStore::from_config_dir(&dir, "reyalpcisum");
        store.save("MUSIC_U=restored").unwrap();

        let mut service = MusicService::from_cookie_store(store.clone()).unwrap();
        assert_eq!(store.load().unwrap().as_deref(), Some("MUSIC_U=restored"));

        service
            .accept_qr_login(&QrLoginStatus::Success {
                cookie: Some("MUSIC_U=logged-in".to_string()),
            })
            .unwrap();
        assert_eq!(store.load().unwrap().as_deref(), Some("MUSIC_U=logged-in"));

        service.clear_cookie().unwrap();
        assert_eq!(store.load().unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clones_share_the_same_client() {
        let mut service = MusicService::new(None);
        let observer = service.clone();
        assert!(Arc::ptr_eq(&service.client, &observer.client));
        service.apply_cookie("MUSIC_U=shared".to_string()).unwrap();
        // 两个句柄指向同一个 ApiClient；apply_cookie 写的是共享实例。
        let _ = observer.api();
    }

    #[test]
    fn audio_quality_is_shared_between_clones_and_defaults_to_exhigh() {
        let service = MusicService::new(None);
        assert_eq!(service.audio_quality(), AudioQuality::Exhigh);
        let observer = service.clone();
        service.set_audio_quality(AudioQuality::Lossless);
        assert_eq!(observer.audio_quality(), AudioQuality::Lossless);
    }

    #[test]
    fn quality_and_session_generations_track_changes() {
        let mut service = MusicService::new(None);
        let observer = service.clone();
        assert_eq!(service.audio_quality_generation(), 0);
        assert_eq!(service.session_generation(), 0);

        service.set_audio_quality(AudioQuality::Exhigh);
        assert_eq!(service.audio_quality_generation(), 0);
        service.set_audio_quality(AudioQuality::Lossless);
        assert_eq!(service.audio_quality_generation(), 1);
        assert_eq!(observer.audio_quality_generation(), 1);
        assert_eq!(
            service.audio_quality_snapshot(),
            (AudioQuality::Lossless, 1)
        );

        service.apply_cookie("MUSIC_U=session".to_string()).unwrap();
        assert_eq!(service.session_generation(), 1);
        assert_eq!(observer.session_generation(), 1);
        service.clear_cookie().unwrap();
        assert_eq!(service.session_generation(), 2);
    }

    fn test_song(id: u64) -> SearchSong {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "name": "缓存歌曲",
            "ar": [{"id": 42, "name": "歌手"}],
            "dt": 3000
        }))
        .unwrap()
    }

    fn put_detail(caches: &ServiceCaches, key: CacheKey, song: &SearchSong, now: Instant) {
        caches
            .details
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(key, Arc::new(song.clone()), 1, now);
    }

    fn get_detail(caches: &ServiceCaches, key: CacheKey, now: Instant) -> Option<Arc<SearchSong>> {
        caches
            .details
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&key, now)
            .cloned()
    }

    #[test]
    fn service_cache_keys_isolate_session_and_quality_generations() {
        let caches = ServiceCaches::new();
        let now = Instant::now();
        let song = test_song(7);
        let base = CacheKey::new(7, 0, 0);
        put_detail(&caches, base, &song, now);
        assert_eq!(get_detail(&caches, base, now).map(|s| s.id), Some(7));
        assert!(get_detail(&caches, CacheKey::new(7, 1, 0), now).is_none());
        assert!(get_detail(&caches, CacheKey::new(7, 0, 1), now).is_none());
        assert!(get_detail(&caches, CacheKey::new(8, 0, 0), now).is_none());

        caches.clear();
        assert!(get_detail(&caches, base, now).is_none());
    }

    fn lyric_with_text(text: &str) -> Lyric {
        Lyric::new(vec![LyricLine::new(Duration::ZERO, text)])
    }

    fn temp_lyric_store(tag: &str) -> (std::path::PathBuf, CookieStore) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "reyalpcisum-lyric-cache-test-{}-{}-{}",
            std::process::id(),
            tag,
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        (
            dir.clone(),
            CookieStore::from_config_dir(&dir, "reyalpcisum"),
        )
    }

    #[tokio::test]
    async fn current_song_lyric_cache_hits_memory_and_loads_on_miss() {
        let service = MusicService::new(None);
        service.set_current_song(Some(7));
        let first = lyric_with_text("第一首");
        let calls = std::rc::Rc::new(std::cell::Cell::new(0usize));
        let counter = calls.clone();
        let loaded = service
            .lyric_with_loader(&LyricRequest::new(7), false, async move {
                counter.set(counter.get() + 1);
                Ok(first.clone())
            })
            .await
            .unwrap();
        assert_eq!(loaded.lines()[0].text(), "第一首");
        assert_eq!(calls.get(), 1);

        let cached = service
            .lyric_with_loader(&LyricRequest::new(7), false, async {
                panic!("缓存命中时不得发起加载")
            })
            .await
            .unwrap();
        assert_eq!(cached.lines()[0].text(), "第一首");

        // 非当前歌曲不读写当前歌曲缓存，也不会顶掉当前歌曲缓存。
        let other = lyric_with_text("其它歌曲");
        let loaded_other = service
            .lyric_with_loader(&LyricRequest::new(8), false, async { Ok(other) })
            .await
            .unwrap();
        assert_eq!(loaded_other.lines()[0].text(), "其它歌曲");
        assert_eq!(service.lyric_cache.cached_song_id(), Some(7));
        let still_cached = service
            .lyric_with_loader(&LyricRequest::new(7), false, async {
                panic!("当前歌曲缓存必须保持")
            })
            .await
            .unwrap();
        assert_eq!(still_cached.lines()[0].text(), "第一首");

        // 切歌后内存旧缓存立即清空，新歌首次请求要重新加载。
        service.set_current_song(Some(8));
        assert_eq!(service.lyric_cache.cached_song_id(), None);
        let miss = service
            .lyric_with_loader(&LyricRequest::new(8), false, async {
                Ok(lyric_with_text("新歌"))
            })
            .await
            .unwrap();
        assert_eq!(miss.lines()[0].text(), "新歌");

        // 空歌词成功结果不写入缓存，下次仍需重新加载。
        service.set_current_song(Some(9));
        let empty = service
            .lyric_with_loader(&LyricRequest::new(9), false, async { Ok(Lyric::default()) })
            .await
            .unwrap();
        assert!(empty.lines().is_empty());
        let loaded_again = service
            .lyric_with_loader(&LyricRequest::new(9), false, async {
                Ok(lyric_with_text("有歌词"))
            })
            .await
            .unwrap();
        assert_eq!(loaded_again.lines()[0].text(), "有歌词");
    }

    #[tokio::test]
    async fn same_song_newer_request_discards_older_result() {
        let service = MusicService::new(None);
        service.set_current_song(Some(7));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (gate_tx, gate_rx) = tokio::sync::oneshot::channel();
        let first_service = service.clone();
        let first = tokio::spawn(async move {
            first_service
                .lyric_with_loader(&LyricRequest::new(7), false, async move {
                    let _ = started_tx.send(());
                    let _ = gate_rx.await;
                    Ok(lyric_with_text("旧加载"))
                })
                .await
        });
        started_rx.await.unwrap();

        let new_lyric = lyric_with_text("新加载");
        service
            .lyric_with_loader(&LyricRequest::new(7), false, async {
                Ok(new_lyric.clone())
            })
            .await
            .unwrap();
        gate_tx.send(()).unwrap();
        let _ = first.await.unwrap().unwrap();
        assert_eq!(service.lyric_cache.cached_song_id(), Some(7));
        let cached = service
            .lyric_with_loader(&LyricRequest::new(7), false, async {
                panic!("旧加载结果不得覆盖新结果")
            })
            .await
            .unwrap();
        assert_eq!(cached, new_lyric);
    }

    #[tokio::test]
    async fn current_song_lyric_cache_persists_to_disk_and_cleans_corrupt_file() {
        let (dir, store) = temp_lyric_store("persist");
        let path = store.lyric_cache_path();
        let lyric = lyric_with_text("持久化歌词");
        {
            let service = MusicService::from_cookie_store(store.clone()).unwrap();
            service.set_current_song(Some(7));
            service
                .lyric_with_loader(&LyricRequest::new(7), false, async { Ok(lyric.clone()) })
                .await
                .unwrap();
            service.lyric_cache.flush_disk();
        }
        assert!(path.exists());
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["version"], 1);
        assert_eq!(value["song_id"], 7);
        assert_eq!(value["lyric"]["lines"][0]["text"], "持久化歌词");
        assert!(value.get("cookie").is_none());

        let restored = MusicService::from_cookie_store(store.clone()).unwrap();
        restored.set_current_song(Some(7));
        let cached = restored
            .lyric_with_loader(&LyricRequest::new(7), false, async {
                panic!("磁盘命中时不得发起加载")
            })
            .await
            .unwrap();
        assert_eq!(cached, lyric);

        // 新的服务实例从损坏文件读取：按未命中处理并清理；加载失败时文件保持删除。
        let corrupt_service = MusicService::from_cookie_store(store).unwrap();
        corrupt_service.set_current_song(Some(7));
        corrupt_service.lyric_cache.flush_disk();
        std::fs::write(&path, b"{bad json").unwrap();
        let failed = corrupt_service
            .lyric_with_loader(&LyricRequest::new(7), false, async {
                Err::<Lyric, ServiceError>(ServiceError::Request("offline".to_string()))
            })
            .await;
        assert!(failed.is_err());
        corrupt_service.lyric_cache.flush_disk();
        assert!(!path.exists());

        let reloaded = corrupt_service
            .lyric_with_loader(&LyricRequest::new(7), false, async {
                Ok(lyric_with_text("重新加载"))
            })
            .await
            .unwrap();
        assert_eq!(reloaded.lines()[0].text(), "重新加载");
        corrupt_service.lyric_cache.flush_disk();
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["song_id"], 7);
        assert_eq!(value["lyric"]["lines"][0]["text"], "重新加载");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn switching_song_deletes_old_cache_and_drops_stale_result() {
        let (dir, store) = temp_lyric_store("switch");
        let path = store.lyric_cache_path();
        let service = MusicService::from_cookie_store(store).unwrap();
        service.set_current_song(Some(1));
        service
            .lyric_with_loader(&LyricRequest::new(1), false, async {
                Ok(lyric_with_text("旧歌"))
            })
            .await
            .unwrap();
        service.lyric_cache.flush_disk();
        assert!(path.exists());

        // 旧歌曲的强制刷新在途时切歌并加载新歌。
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (gate_tx, gate_rx) = tokio::sync::oneshot::channel();
        let worker = service.clone();
        let old_task = tokio::spawn(async move {
            worker
                .lyric_with_loader(&LyricRequest::new(1), true, async move {
                    let _ = started_tx.send(());
                    let _ = gate_rx.await;
                    Ok(lyric_with_text("迟到的旧歌"))
                })
                .await
        });
        started_rx.await.unwrap();

        service.set_current_song(Some(2));
        service.lyric_cache.flush_disk();
        assert_eq!(service.lyric_cache.cached_song_id(), None);
        assert!(!path.exists());

        let new_lyric = lyric_with_text("新歌");
        service
            .lyric_with_loader(&LyricRequest::new(2), false, async {
                Ok(new_lyric.clone())
            })
            .await
            .unwrap();
        service.lyric_cache.flush_disk();
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["song_id"], 2);
        assert_eq!(value["lyric"]["lines"][0]["text"], "新歌");

        gate_tx.send(()).unwrap();
        let stale = old_task.await.unwrap().unwrap();
        assert_eq!(stale.lines()[0].text(), "迟到的旧歌");
        service.lyric_cache.flush_disk();
        assert_eq!(service.lyric_cache.cached_song_id(), Some(2));
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["song_id"], 2);
        assert_eq!(value["lyric"]["lines"][0]["text"], "新歌");
        let cached = service
            .lyric_with_loader(&LyricRequest::new(2), false, async {
                panic!("迟到旧结果不得覆盖新歌缓存")
            })
            .await
            .unwrap();
        assert_eq!(cached, new_lyric);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn force_refresh_replaces_cache_on_success_and_preserves_on_failure() {
        let (dir, store) = temp_lyric_store("force");
        let path = store.lyric_cache_path();
        let service = MusicService::from_cookie_store(store).unwrap();
        service.set_current_song(Some(7));
        let old = lyric_with_text("旧歌词");
        service
            .lyric_with_loader(&LyricRequest::new(7), false, async { Ok(old.clone()) })
            .await
            .unwrap();
        service.lyric_cache.flush_disk();

        let failed = service
            .lyric_with_loader(&LyricRequest::new(7), true, async {
                Err::<Lyric, ServiceError>(ServiceError::Request("refresh failed".to_string()))
            })
            .await;
        assert!(failed.is_err());
        service.lyric_cache.flush_disk();
        let kept = service
            .lyric_with_loader(&LyricRequest::new(7), false, async {
                panic!("强制刷新失败必须保留旧缓存")
            })
            .await
            .unwrap();
        assert_eq!(kept, old);
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["lyric"]["lines"][0]["text"], "旧歌词");

        let new_lyric = lyric_with_text("新歌词");
        let refreshed = service
            .lyric_with_loader(&LyricRequest::new(7), true, async { Ok(new_lyric.clone()) })
            .await
            .unwrap();
        assert_eq!(refreshed, new_lyric);
        service.lyric_cache.flush_disk();
        let value: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value["lyric"]["lines"][0]["text"], "新歌词");
        let cached = service
            .lyric_with_loader(&LyricRequest::new(7), false, async {
                panic!("强制刷新成功应替换缓存")
            })
            .await
            .unwrap();
        assert_eq!(cached, new_lyric);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn account_clear_deletes_lyric_cache_but_quality_change_keeps_it() {
        let (dir, store) = temp_lyric_store("clear");
        let path = store.lyric_cache_path();
        let mut service = MusicService::from_cookie_store(store).unwrap();
        service.set_current_song(Some(7));
        let lyric = lyric_with_text("账号歌曲");
        service
            .lyric_with_loader(&LyricRequest::new(7), false, async { Ok(lyric.clone()) })
            .await
            .unwrap();
        service.lyric_cache.flush_disk();
        assert!(path.exists());

        // 音质切换只清详情缓存，不得删除当前歌曲歌词缓存。
        service.set_audio_quality(AudioQuality::Lossless);
        service.lyric_cache.flush_disk();
        assert!(path.exists());
        let kept = service
            .lyric_with_loader(&LyricRequest::new(7), false, async {
                panic!("音质切换不能清空当前歌词缓存")
            })
            .await
            .unwrap();
        assert_eq!(kept, lyric);

        // 账号切换清理内存与磁盘缓存。
        service.apply_cookie("MUSIC_U=next".to_string()).unwrap();
        service.lyric_cache.flush_disk();
        assert!(!path.exists());
        assert_eq!(service.lyric_cache.cached_song_id(), None);

        // 退出登录清理磁盘缓存。
        service
            .lyric_with_loader(&LyricRequest::new(7), false, async {
                Ok(lyric_with_text("重新写入"))
            })
            .await
            .unwrap();
        service.lyric_cache.flush_disk();
        assert!(path.exists());
        service.clear_cookie().unwrap();
        service.lyric_cache.flush_disk();
        assert!(!path.exists());
        assert_eq!(service.lyric_cache.cached_song_id(), None);

        // 显式 ClearAccountCaches 路径同样清理内存与磁盘。
        service
            .lyric_with_loader(&LyricRequest::new(7), false, async {
                Ok(lyric_with_text("再次写入"))
            })
            .await
            .unwrap();
        service.lyric_cache.flush_disk();
        assert!(path.exists());
        service.clear_caches();
        service.lyric_cache.flush_disk();
        assert!(!path.exists());
        assert_eq!(service.lyric_cache.cached_song_id(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cookie_and_audio_quality_changes_clear_shared_detail_caches() {
        let mut service = MusicService::new(None);
        let observer = service.clone();
        let now = Instant::now();
        let song = test_song(7);
        let key = service.cache_key(7);
        put_detail(&service.caches, key, &song, now);
        assert!(get_detail(&observer.caches, key, now).is_some());

        // 会话变化：共享详情缓存被清空，新代际键也与旧键不同。
        service.apply_cookie("MUSIC_U=next".to_string()).unwrap();
        assert!(get_detail(&observer.caches, key, now).is_none());
        assert_ne!(observer.cache_key(7), key);

        // 音质变化：同样清空详情缓存并推进代际。
        let quality_key = observer.cache_key(7);
        put_detail(&observer.caches, quality_key, &song, now);
        service.set_audio_quality(AudioQuality::Lossless);
        assert!(get_detail(&observer.caches, quality_key, now).is_none());
        assert_ne!(observer.cache_key(7), quality_key);

        let key_after = observer.cache_key(7);
        put_detail(&observer.caches, key_after, &song, now);
        observer.clear_caches();
        assert!(get_detail(&service.caches, key_after, now).is_none());
    }

    #[tokio::test]
    async fn song_details_cache_returns_shared_arc_without_deep_clone() {
        let service = MusicService::new(None);
        let now = Instant::now();
        let song = test_song(7);
        let key = service.cache_key(7);
        put_detail(&service.caches, key, &song, now);

        let first = service
            .song_details(&SongDetailsRequest::new(vec![7]))
            .await
            .unwrap();
        let second = service
            .song_details(&SongDetailsRequest::new(vec![7]))
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&first[0], &second[0]));
        assert_eq!(first[0].id, 7);
    }

    #[tokio::test]
    async fn cached_song_detail_and_lyric_skip_network() {
        let service = MusicService::new(None);
        let now = Instant::now();
        let key = service.cache_key(7);
        let song = test_song(7);
        put_detail(&service.caches, key, &song, now);
        let cached = service
            .song_detail(&SongDetailRequest::new(7))
            .await
            .unwrap()
            .expect("详情缓存命中");
        assert_eq!(cached.id, 7);
        assert_eq!(cached.name, "缓存歌曲");

        service.set_current_song(Some(7));
        let lyric = lyric_with_text("歌词");
        let loaded = service
            .lyric_with_loader(&LyricRequest::new(7), false, async { Ok(lyric.clone()) })
            .await
            .unwrap();
        assert_eq!(loaded, lyric);
        let cached_lyric = service
            .lyric_with_loader(&LyricRequest::new(7), false, async {
                panic!("当前歌曲歌词应命中内存缓存")
            })
            .await
            .unwrap();
        assert_eq!(cached_lyric, lyric);
    }

    #[test]
    fn only_session_cookie_counts_as_saved_login() {
        let dir = std::env::temp_dir().join(format!(
            "reyalpcisum-service-session-test-{}-{}",
            std::process::id(),
            line!()
        ));
        let store = CookieStore::from_config_dir(&dir, "reyalpcisum");
        store.save("NMTID=guest; __csrf=tracker").unwrap();
        let service = MusicService::from_cookie_store(store.clone()).unwrap();
        assert!(!service.has_cookie());

        store.save("MUSIC_U=member; __csrf=tracker").unwrap();
        let service = MusicService::from_cookie_store(store).unwrap();
        assert!(service.has_cookie());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn service_error_maps_auth_and_redirect_codes() {
        assert_eq!(
            ServiceError::from(NcmError::AuthRequired("need login".into())),
            ServiceError::AuthRequired("need login".into())
        );
        assert_eq!(
            ServiceError::from(NcmError::Api {
                code: 301,
                msg: "need login".into(),
            }),
            ServiceError::AuthRequired("need login".into())
        );
        assert_eq!(
            ServiceError::from(NcmError::Api {
                code: 307,
                msg: "moved".into(),
            }),
            ServiceError::Redirect {
                code: 307,
                message: "moved".into(),
            }
        );
    }

    #[test]
    fn rate_limited_codes_map_to_rate_limited() {
        assert!(matches!(
            check_api_code(&serde_json::json!({"code": 405, "msg": "操作频繁"})),
            Err(ServiceError::RateLimited(message)) if message == "操作频繁"
        ));
        assert!(matches!(
            check_api_code(&serde_json::json!({"code": 429})),
            Err(ServiceError::RateLimited(_))
        ));
        assert_eq!(
            check_api_code(&serde_json::json!({"code": 301, "msg": "need login"})),
            Err(ServiceError::AuthRequired("need login".into()))
        );
    }

    #[test]
    fn rate_limited_errors_report_as_rate_limited() {
        let error = check_response(&429, &serde_json::json!({})).unwrap_err();
        assert!(error.is_rate_limited());
        assert!(matches!(error, ServiceError::RateLimited(_)));

        let error = ServiceError::from(NcmError::Api {
            code: 405,
            msg: "操作频繁，请稍候再试".into(),
        });
        assert!(
            matches!(&error, ServiceError::RateLimited(message) if message == "操作频繁，请稍候再试")
        );
        assert!(error.is_rate_limited());

        let error = ServiceError::from(NcmError::Api {
            code: 429,
            msg: "too many".into(),
        });
        assert!(matches!(error, ServiceError::RateLimited(_)));

        assert_eq!(
            ServiceError::from(NcmError::RateLimited("slow down".into())),
            ServiceError::RateLimited("slow down".into())
        );
    }

    #[test]
    fn rejects_soft_limited_search_bodies() {
        assert_eq!(
            reject_soft_limited_search(&serde_json::json!({"code": 200, "result": "deadbeef"})),
            Err(ServiceError::RateLimited("搜索返回疑似被风控".into()))
        );
        assert_eq!(
            reject_soft_limited_search(&serde_json::json!({"abroad": true, "result": "x"})),
            Err(ServiceError::RateLimited("搜索返回海外加密结果".into()))
        );
        assert!(reject_soft_limited_search(&serde_json::json!({"result": {"songs": []}})).is_ok());
        // result 缺失交给 decode 报解析错误。
        assert!(reject_soft_limited_search(&serde_json::json!({"code": 200})).is_ok());
    }

    #[test]
    fn search_query_clears_account_cookie() {
        let query = search_query(&SearchRequest::new("x"));
        assert_eq!(query.cookie.as_deref(), Some(""));
    }

    fn api_response(body: Value, cookie: &[&str]) -> ApiResponse {
        ApiResponse {
            status: 200,
            body,
            cookie: cookie.iter().map(|header| header.to_string()).collect(),
        }
    }

    #[test]
    fn extract_login_cookie_strips_set_cookie_attributes() {
        let response = api_response(
            serde_json::json!({ "code": 200 }),
            &[
                "MUSIC_U=token; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=0",
                "__csrf=abc123; Domain=music.163.com; HttpOnly; Secure; SameSite=None",
                "NMTID=removed; Path=/; Max-Age=0",
            ],
        );
        assert_eq!(
            extract_login_cookie(&response).as_deref(),
            Some("MUSIC_U=token; __csrf=abc123")
        );
    }

    #[test]
    fn extract_login_cookie_merges_body_string_and_object() {
        let response = api_response(
            serde_json::json!({
                "code": 200,
                "cookie": "MUSIC_U=from-body; __csrf=body-csrf"
            }),
            &["MUSIC_U=from-header; Path=/", "__csrf=header-csrf"],
        );
        assert_eq!(
            extract_login_cookie(&response).as_deref(),
            Some("MUSIC_U=from-body; __csrf=body-csrf")
        );

        let response = api_response(
            serde_json::json!({
                "code": 200,
                "cookie": { "MUSIC_U": "object-token", "__csrf": 42 }
            }),
            &[],
        );
        assert_eq!(
            extract_login_cookie(&response).as_deref(),
            Some("MUSIC_U=object-token; __csrf=42")
        );
    }

    #[test]
    fn extract_login_cookie_skips_empty_values() {
        let response = api_response(
            serde_json::json!({ "code": 200, "cookie": "NMTID=; MUSIC_U=deleted; __csrf=live" }),
            &[],
        );
        assert_eq!(
            extract_login_cookie(&response).as_deref(),
            Some("__csrf=live")
        );
        assert_eq!(
            extract_login_cookie(&api_response(serde_json::json!({}), &[])),
            None
        );
    }

    #[test]
    fn login_requires_a_session_cookie() {
        let response = api_response(
            serde_json::json!({ "code": 200, "cookie": "NMTID=live; __csrf=live" }),
            &[],
        );
        assert_eq!(
            require_login_cookie(&response),
            Err(ServiceError::MalformedResponse(
                "登录成功但响应中没有可用的会话 cookie".to_string()
            ))
        );
        assert_eq!(
            extract_login_cookie(&response).filter(|value| has_session_cookie(value)),
            None
        );
    }

    #[test]
    fn qrimg_deserializes_data_url_and_service_strips_prefix() {
        let payload: QrCreateResponse = decode(serde_json::json!({
            "code": 200,
            "data": {
                "qrurl": "https://example.com/qr",
                "qrimg": "data:image/png;base64,iVBORw0KGgo="
            }
        }))
        .unwrap();
        assert_eq!(payload.data.qrimg, "data:image/png;base64,iVBORw0KGgo=");
        assert_eq!(qrimg_base64(&payload.data.qrimg), "iVBORw0KGgo=");
        assert_eq!(qrimg_base64("iVBORw0KGgo="), "iVBORw0KGgo=");
    }

    #[test]
    fn check_response_maps_3xx_status_and_body_code() {
        let body = serde_json::json!({ "code": 301, "msg": "need login" });
        assert_eq!(
            check_response(&301, &body),
            Err(ServiceError::AuthRequired("need login".into()))
        );
        assert_eq!(
            check_response(&401, &body),
            Err(ServiceError::AuthRequired("need login".into()))
        );

        let body = serde_json::json!({ "msg": "moved" });
        assert_eq!(
            check_response(&307, &body),
            Err(ServiceError::Redirect {
                code: 307,
                message: "moved".into(),
            })
        );

        assert_eq!(
            check_response(&500, &serde_json::json!({})),
            Err(ServiceError::Request("HTTP 状态 500".into()))
        );
    }

    #[test]
    fn check_response_maps_privacy_400_and_reads_message_field() {
        let body = serde_json::json!({ "code": 400, "message": "用户隐私无权限查看" });
        assert_eq!(
            check_response(&200, &body),
            Err(ServiceError::PrivateContent("用户隐私无权限查看".into()))
        );

        let body = serde_json::json!({ "code": 400, "message": "系统错误" });
        assert_eq!(
            check_response(&200, &body),
            Err(ServiceError::Api {
                code: 400,
                message: "系统错误".into(),
            })
        );
    }

    #[test]
    fn merge_lyrics_fills_missing_yrc_time_points_from_lrc() {
        let yrc = vec![
            char_line_at_millis(2_000, "逐字二"),
            char_line_at_millis(4_000, "逐字四"),
        ];
        let lrc = vec![
            line_at_millis(0, "开头"),
            line_at_millis(2_000, "LRC 二"),
            line_at_millis(3_000, "补齐三"),
            line_at_millis(4_000, "LRC 四"),
            line_at_millis(5_000, "结尾"),
        ];

        let lyric = Lyric::new(merge_lyrics(yrc, lrc));
        let lines = lyric.lines();

        assert_eq!(
            lines.iter().map(LyricLine::time).collect::<Vec<_>>(),
            [
                Duration::from_millis(0),
                Duration::from_millis(2_000),
                Duration::from_millis(3_000),
                Duration::from_millis(4_000),
                Duration::from_millis(5_000),
            ]
        );
        assert_eq!(
            lines.iter().map(LyricLine::text).collect::<Vec<_>>(),
            ["开头", "逐字二", "补齐三", "逐字四", "结尾"]
        );
        assert_eq!(lines[1].chars().len(), 1);
        assert_eq!(lines[3].chars().len(), 1);
    }

    #[test]
    fn merge_lyrics_drops_duplicates_with_offset_timestamps() {
        let yrc = vec![
            char_line_at_millis(22_190, "Baby不要再哭泣"),
            char_line_at_millis(26_020, "这一幕多么熟悉"),
        ];
        let lrc = vec![
            line_at_millis(20_460, "Baby不要再哭泣"),
            line_at_millis(24_120, "这一幕多么熟悉"),
        ];

        let merged = Lyric::new(merge_lyrics(yrc.clone(), lrc));
        assert_eq!(merged.lines(), Lyric::new(yrc).lines());
    }

    #[test]
    fn merge_lyrics_matches_whitespace_variance_and_keeps_missing_lines() {
        let yrc = vec![
            char_line_at_millis(22_190, "Baby不要再哭泣"),
            char_line_at_millis(26_020, "这一幕多么熟悉"),
        ];
        let lrc = vec![
            line_at_millis(20_460, "Baby 不要再哭泣"),
            line_at_millis(24_120, "补齐的过渡句"),
            line_at_millis(25_000, "这一幕多么熟悉"),
            line_at_millis(30_000, "结尾补句"),
        ];

        let lyric = Lyric::new(merge_lyrics(yrc, lrc));
        assert_eq!(
            lyric
                .lines()
                .iter()
                .map(|line| (line.time(), line.text()))
                .collect::<Vec<_>>(),
            [
                (Duration::from_millis(22_190), "Baby不要再哭泣"),
                (Duration::from_millis(24_120), "补齐的过渡句"),
                (Duration::from_millis(26_020), "这一幕多么熟悉"),
                (Duration::from_millis(30_000), "结尾补句"),
            ]
        );
    }

    #[test]
    fn merge_lyrics_matches_repeated_lines_without_stealing_later_occurrences() {
        let yrc = vec![
            char_line_at_millis(10_000, "副歌"),
            char_line_at_millis(50_000, "副歌"),
        ];
        let lrc = vec![
            line_at_millis(8_000, "副歌"),
            line_at_millis(30_000, "副歌"),
            line_at_millis(48_000, "副歌"),
        ];

        let lyric = Lyric::new(merge_lyrics(yrc, lrc));
        assert_eq!(
            lyric
                .lines()
                .iter()
                .map(|line| (line.time(), line.text()))
                .collect::<Vec<_>>(),
            [
                (Duration::from_millis(10_000), "副歌"),
                (Duration::from_millis(30_000), "副歌"),
                (Duration::from_millis(50_000), "副歌"),
            ],
            "重复文本应按最近时间配对，只有真正多出的 LRC 行保留"
        );
    }

    #[test]
    fn merge_lyrics_aligned_offset_drops_transcription_variants_but_keeps_missing_line() {
        let yrc = vec![
            char_line_at_millis(22_190, "甲乙丙丁"),
            char_line_at_millis(26_020, "戊己庚辛"),
        ];
        let lrc = vec![
            line_at_millis(20_460, "甲乙丙丁"),
            line_at_millis(23_000, "补齐的过渡句"),
            line_at_millis(24_300, "戊己庚壬"),
        ];

        let lyric = Lyric::new(merge_lyrics(yrc, lrc));
        assert_eq!(
            lyric
                .lines()
                .iter()
                .map(|line| (line.time(), line.text()))
                .collect::<Vec<_>>(),
            [
                (Duration::from_millis(22_190), "甲乙丙丁"),
                (Duration::from_millis(23_000), "补齐的过渡句"),
                (Duration::from_millis(26_020), "戊己庚辛"),
            ]
        );
    }

    #[test]
    fn merge_lyrics_keeps_yrc_and_drops_all_lrc_lines_on_same_time_point() {
        let yrc = vec![char_line_at_millis(1_000, "逐字")];
        let lrc = vec![
            line_at_millis(1_000, "LRC 一"),
            line_at_millis(1_000, "LRC 二"),
            line_at_millis(2_000, "补齐"),
        ];

        let lyric = Lyric::new(merge_lyrics(yrc, lrc));
        let lines = lyric.lines();

        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].time(), Duration::from_millis(1_000));
        assert_eq!(lines[0].text(), "逐字");
        assert_eq!(lines[0].chars()[0].start(), Duration::from_millis(1_000));
        assert_eq!(lines[1].text(), "补齐");
    }

    #[test]
    fn merge_lyrics_falls_back_to_lrc_when_yrc_has_no_char_times() {
        let lrc = vec![line_at_millis(1_000, "普通歌词")];
        let line_level_yrc = vec![
            line_at_millis(1_000, "YRC 行级一"),
            line_at_millis(2_000, "YRC 行级二"),
        ];

        assert_eq!(merge_lyrics(Vec::new(), lrc.clone()), lrc);
        assert_eq!(
            merge_lyrics(line_level_yrc, lrc.clone()),
            lrc,
            "YRC 全部行级无 chars 时必须整体回退 LRC"
        );
    }

    #[test]
    fn merge_lyrics_does_not_duplicate_complete_yrc() {
        let yrc = vec![
            char_line_at_millis(1_000, "逐字一"),
            char_line_at_millis(2_000, "逐字二"),
        ];
        let lrc = vec![
            line_at_millis(1_000, "LRC 一"),
            line_at_millis(2_000, "LRC 二"),
        ];

        let merged = Lyric::new(merge_lyrics(yrc.clone(), lrc));

        assert_eq!(merged.lines().len(), yrc.len());
        assert_eq!(
            merged.lines(),
            Lyric::new(yrc).lines(),
            "完整 YRC 应保留全部逐字行且不追加同位 LRC"
        );
    }

    #[test]
    fn merge_lyrics_appends_disjoint_lrc_and_domain_sorts_by_time() {
        let yrc = vec![char_line_at_millis(4_000, "逐字四")];
        let lrc = vec![line_at_millis(3_000, "补三"), line_at_millis(1_000, "补一")];

        let lyric = Lyric::new(merge_lyrics(yrc, lrc));

        assert_eq!(
            lyric
                .lines()
                .iter()
                .map(|line| (line.time(), line.text()))
                .collect::<Vec<_>>(),
            [
                (Duration::from_millis(1_000), "补一"),
                (Duration::from_millis(3_000), "补三"),
                (Duration::from_millis(4_000), "逐字四"),
            ]
        );
    }

    #[test]
    fn merge_lyrics_handles_empty_lrc_and_null_or_empty_yrc() {
        let yrc = vec![char_line_at_millis(1_000, "逐字")];
        assert_eq!(merge_lyrics(yrc.clone(), Vec::new()), yrc);
        assert!(merge_lyrics(Vec::new(), Vec::new()).is_empty());

        let payload: LyricResponse = decode(serde_json::json!({
            "code": 200,
            "lrc": {"lyric": ""},
            "yrc": null
        }))
        .unwrap();
        assert!(payload.yrc.is_none());
    }

    #[test]
    fn real_lyric_new_fixture_parses_and_merges_yrc() {
        // 歌曲 185809（周杰伦《彩虹》）的公开 /api/song/lyric/v1 响应，
        // fixture 原样保留 `code`、`lrc`、`yrc` 字段。
        // 于 2026-12-14 抓取：
        // https://music.163.com/api/song/lyric/v1?id=185809&cp=false&lv=0&kv=0&tv=0&rv=0&yv=0&ytv=0&yrv=0
        const FIXTURE: &str = include_str!("fixtures/lyric_new_sample.json");

        let body: Value = serde_json::from_str(FIXTURE).unwrap();
        let payload: LyricResponse = decode(body).unwrap();
        let lrc = parse_lrc(&payload.lrc.lyric);
        let yrc = parse_yrc(
            &payload
                .yrc
                .as_ref()
                .expect("fixture must contain yrc")
                .lyric,
        );

        assert_eq!(lrc.len(), 43);
        assert_eq!(lrc[0].time(), Duration::from_millis(13_393));
        assert_eq!(yrc.len(), 43);
        assert!(yrc.iter().all(|line| !line.chars().is_empty()));
        assert_eq!(yrc[0].time(), Duration::from_millis(13_240));

        let merged = Lyric::new(merge_lyrics(yrc, lrc));
        let lyric = Lyric::new(normalize_lyric_layout(merged.lines()));
        assert_eq!(
            lyric.lines().len(),
            43,
            "YRC 与 LRC 行数相同且时间戳有偏移时，不得把 LRC 重复行并入时间轴"
        );
        let first = &lyric.lines()[0];
        assert_eq!(first.time(), Duration::from_millis(13_240));
        assert_eq!(first.text(), "哪里有彩虹告诉我");
        assert_eq!(first.chars()[0].start(), Duration::from_millis(13_240));
        assert_eq!(first.chars()[0].duration(), Duration::from_millis(770));
        assert_eq!(first.chars()[0].byte_len(), "哪".len());

        let key_line = lyric
            .lines()
            .iter()
            .find(|line| line.time() == Duration::from_millis(18_960))
            .expect("fixture must keep YRC key time");
        assert_eq!(key_line.text(), "能不能把我的愿望还给我");
        assert_eq!(key_line.chars().len(), 11);
    }

    #[test]
    fn normalize_lyric_layout_splits_yrc_long_gap_at_next_char_time() {
        // 歌曲 287171（孙燕姿《我不难过》）第二次副歌的 YRC 原始行：
        // “手”后夹了 36 个 ASCII 空格，随后才是“但”的逐字 token。
        let gap = " ".repeat(36);
        let source = format!(
            "[1000,1000](1000,500,0)前(1500,500,0)一句\n\
             [141670,8010](141670,250,0)虽(141920,140,0)然(142060,230,0)你\
             (142290,520,0)还(142810,210,0)握(143020,260,0)着(143280,270,0)我\
             (143550,330,0)的(143880,720,0)手{gap}(145380,310,0)但\
             (145690,200,0)我(145890,230,0)已(146120,170,0)不(146290,990,0)在\
             (147560,440,0)你(148000,490,0)心(148490,900,0)中"
        );
        let lrc = parse_lrc(&format!(
            "[00:02.000]前一句\n\
             [02:22.720]虽然你还握著我的手{gap}但我已不在你心中"
        ));
        let merged = Lyric::new(merge_lyrics(parse_yrc(&source), lrc));
        assert_eq!(
            merged.lines().len(),
            2,
            "合并阶段应先完成去重，拆行必须发生在合并之后"
        );

        let normalized = normalize_lyric_layout(merged.lines());
        assert_eq!(normalized.len(), 3);
        assert_eq!(normalized[0].text(), "前一句");
        assert_eq!(normalized[1].time(), Duration::from_millis(141_670));
        assert_eq!(normalized[1].text(), "虽然你还握着我的手");
        assert_eq!(normalized[2].time(), Duration::from_millis(145_380));
        assert_eq!(normalized[2].text(), "但我已不在你心中");
        assert_eq!(
            normalized[1].chars().last().unwrap().byte_len(),
            "手".len(),
            "空白字节必须从上一句的字符段中剔除"
        );
        assert_eq!(
            normalized[2].chars()[0].start(),
            Duration::from_millis(145_380)
        );
        for line in &normalized {
            assert_eq!(
                line.chars().iter().map(LyricChar::byte_len).sum::<usize>(),
                line.text().len()
            );
        }
        assert_eq!(
            Lyric::new(normalized.clone()).lines(),
            normalized.as_slice()
        );
    }

    #[test]
    fn normalize_lyric_layout_splits_lrc_only_long_gap_with_interpolated_times() {
        let gap = " ".repeat(36);
        let lines = vec![
            line_at_millis(142_720, &format!("虽然你还握著我的手{gap}但我已不在你心中")),
            line_at_millis(150_000, "下一句"),
        ];

        let normalized = normalize_lyric_layout(&lines);
        assert_eq!(normalized.len(), 3);
        assert_eq!(normalized[0].time(), Duration::from_millis(142_720));
        assert_eq!(normalized[0].text(), "虽然你还握著我的手");
        assert_eq!(normalized[1].text(), "但我已不在你心中");
        assert!(normalized[1].time() > normalized[0].time());
        assert!(normalized[1].time() < Duration::from_millis(150_000));
        assert_eq!(normalized[2].text(), "下一句");

        // 末行没有下一行时间时也要有确定的后移时间，不能 panic 或退化为同一时刻。
        let last = normalize_lyric_layout(&[line_at_millis(1_000, &format!("甲{gap}乙"))]);
        assert_eq!(last.len(), 2);
        assert!(last[1].time() > last[0].time());
    }

    #[test]
    fn normalize_lyric_layout_keeps_single_space_and_collapses_short_gaps() {
        let normal = line_at_millis(1_000, "我不难过 这不算什么");
        assert_eq!(
            normalize_lyric_layout(std::slice::from_ref(&normal)),
            [normal]
        );

        let short = line_at_millis(2_000, "甲   乙");
        let normalized = normalize_lyric_layout(&[short]);
        assert_eq!(normalized.len(), 1);
        assert_eq!(normalized[0].text(), "甲 乙");
    }

    #[test]
    fn parse_yrc_keeps_real_char_times_and_spaces() {
        let lines = parse_yrc(
            "[22310,4300](22310,2880,0)都 (25190,310,0)是(25500,290,0)勇\
             (25790,230,0)敢(26020,590,0)的",
        );

        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        assert_eq!(line.time(), Duration::from_millis(22_310));
        assert_eq!(line.text(), "都 是勇敢的");
        assert_eq!(line.chars().len(), 5);

        let first = &line.chars()[0];
        assert_eq!(first.start(), Duration::from_millis(22_310));
        assert_eq!(first.duration(), Duration::from_millis(2_880));
        assert_eq!(first.byte_len(), "都 ".len(), "字符段内的空格必须保留");

        let last = line.chars().last().unwrap();
        assert_eq!(last.start(), Duration::from_millis(26_020));
        assert_eq!(last.duration(), Duration::from_millis(590));
        assert_eq!(
            line.chars().iter().map(|ch| ch.byte_len()).sum::<usize>(),
            line.text().len()
        );
    }

    #[test]
    fn parse_yrc_does_not_mistake_lyric_parentheses_for_tokens() {
        let lines = parse_yrc("[1000,2000](1000,300,0)Hello (Live)(1300,700,0)world");

        assert_eq!(lines.len(), 1);
        let line = &lines[0];
        assert_eq!(line.text(), "Hello (Live)world");
        assert_eq!(line.chars().len(), 2);
        assert_eq!(line.chars()[0].byte_len(), "Hello (Live)".len());
        assert_eq!(line.chars()[1].byte_len(), "world".len());
    }

    #[test]
    fn parse_yrc_skips_json_credit_lines() {
        let lines = parse_yrc(
            "{\"t\":0,\"c\":[{\"li\":0,\"or\":0}]}\n\
             [0,1000](0,500,0)测(500,500,0)试",
        );

        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text(), "测试");
        assert_eq!(lines[0].chars().len(), 2);
    }

    #[test]
    fn parse_yrc_ignores_empty_and_malformed_input() {
        for source in [
            "",
            "not yrc",
            "[abc,def](x,y)broken",
            "[0,1000]",
            "[0,1000](0,500)",
            "[0,1000](1,2,3,4)too many numbers",
        ] {
            assert!(parse_yrc(source).is_empty(), "source: {source:?}");
        }
    }

    #[test]
    fn malformed_char_lengths_fall_back_to_line_level() {
        // 1 字节不等于 "都" 的 3 字节：解析层必须退化为整行歌词。
        let line = yrc_line(
            Duration::ZERO,
            "都".to_string(),
            vec![LyricChar::new(
                Duration::ZERO,
                Duration::from_millis(500),
                1,
            )],
        );

        assert_eq!(line.text(), "都");
        assert!(line.chars().is_empty());
        assert_eq!(line.progress_at(Duration::ZERO), None);
    }

    #[test]
    fn song_meta_cache_survives_account_quality_and_cache_clears() {
        use crate::library::model::Song;

        let mut service = MusicService::new(None);
        let observer = service.clone();
        assert!(Arc::ptr_eq(&service.song_meta, &observer.song_meta));
        service.song_meta.remember(&Song::new(
            7,
            "公开元数据",
            "歌手",
            Duration::from_millis(1_000),
        ));

        service.apply_cookie("MUSIC_U=next".to_string()).unwrap();
        service.set_audio_quality(AudioQuality::Lossless);
        service.clear_caches();
        service.clear_cookie().unwrap();

        let kept = observer.song_meta.get(7).unwrap();
        assert_eq!(kept.title(), "公开元数据");
    }

    #[tokio::test]
    async fn from_cookie_store_with_song_meta_persists_to_given_path() {
        use crate::library::model::Song;

        let dir = std::env::temp_dir().join(format!(
            "reyalpcisum-service-song-meta-test-{}-{}",
            std::process::id(),
            line!()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let store = CookieStore::from_config_dir(&dir, "reyalpcisum");
        let path = dir.join("song-meta.json");

        let service =
            MusicService::from_cookie_store_with_song_meta(store.clone(), Some(path.clone()))
                .unwrap();
        service
            .song_meta
            .remember(&Song::new(5, "落盘歌曲", "歌手", Duration::ZERO));
        service.song_meta.flush_disk();
        assert!(path.exists());

        let restored = MusicService::from_cookie_store_with_song_meta(store, Some(path)).unwrap();
        restored.song_meta.ensure_loaded().await;
        assert_eq!(restored.song_meta.get(5).unwrap().title(), "落盘歌曲");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
