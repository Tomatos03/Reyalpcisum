//! 主窗口封面 / 头像的 L2 有界磁盘缓存。
//!
//! 只在 UI 进程的图片 HTTP 客户端里使用：`BoundedImageCache` 继续作为内存 L1
//! （96 条 / 32 MiB，关闭到托盘即随进程释放），这里把已经完整下载的图片按
//! URL 落在 `$XDG_CACHE_HOME/reyalpcisum/covers/`，重开窗口或重启应用时直接
//! 命中，避免重复请求与解码等待。
//!
//! 约束：
//! - 缓存只在 HTTP 客户端层透明接入，不改 GPUI vendor 与页面代码；
//! - 只缓存 GET 的 2xx 图片响应（按响应 `Content-Type: image/*` 判断），
//!   非图片 / API 文本响应与错误载荷都不落盘；
//! - 缓存体最多 4 MiB，超过上限时旁路缓存并保持原流式行为；
//! - 所有磁盘读写都在 tokio blocking 线程池完成，写入走「临时文件 + rename」，
//!   读取与写入失败全部静默降级为普通网络请求；
//! - 进程退出可能中止后台写入，只会留下 `.tmp-` 临时文件，下次启动清理；
//!   最终缓存文件只会出现在完整写入并 rename 之后。
//!
//! 磁盘缓存不维护内存索引：命中时读取单个文件并返回 `AsyncBody`，未命中时
//! 在响应流被完整读到 EOF 后把字节交给 blocking 任务写盘。

use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures::io::AsyncRead;
use gpui::http_client::http::header::{
    CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, ETAG, EXPIRES, LAST_MODIFIED,
};
use gpui::http_client::http::{
    HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, Version,
};
use gpui::http_client::{AsyncBody, Response};
use tokio::runtime::Handle;

/// 缓存目录位于 `$XDG_CACHE_HOME/reyalpcisum/covers`（缺失时回退
/// `~/.cache/reyalpcisum/covers`），与 XDG 配置目录分离。
const CACHE_DIR_NAME: &str = "reyalpcisum";
const CACHE_SUBDIR_NAME: &str = "covers";

/// 磁盘缓存总容量上限 64 MiB：缩略图通常几十到几百 KiB，可覆盖大量封面，
/// 同时把磁盘占用限制在可预期范围。清理按 mtime 从最旧文件开始淘汰。
const MAX_CACHE_BYTES: u64 = 64 * 1024 * 1024;
/// 单个图片响应体上限 4 MiB：超过视为非普通封面 / 头像，直接旁路缓存，
/// 既不截断原响应，也不把大图写入磁盘或长期缓冲在内存里。
const MAX_ENTRY_BYTES: usize = 4 * 1024 * 1024;
/// 元数据区上限 64 KiB：防止异常响应头把磁盘条目撑大。
const MAX_HEADER_BYTES: usize = 64 * 1024;
/// 单个条目允许保留的响应头条数（实际只写白名单里的几项）。
const MAX_HEADERS: usize = 32;
/// URL 上限 8 KiB：对应条目内的 URL 字符串长度上限。
const MAX_URL_BYTES: usize = 8 * 1024;
/// 单个缓存文件（元数据 + 响应体）的硬上限。
const MAX_FILE_BYTES: usize =
    MAGIC.len() + 2 + 4 + MAX_URL_BYTES + MAX_HEADER_BYTES + 4 + 8 + MAX_ENTRY_BYTES;
/// 写入节流清理：每成功写入这么多次或累计写入达到字节阈值后触发一次清理；
/// 启动时另触发一次清理，避免每次写入都全量扫描目录。
const CLEANUP_EVERY_WRITES: u32 = 64;
/// 写入节流清理的字节阈值 16 MiB，限制单次会话中的临时超限幅度。
const CLEANUP_AFTER_BYTES: u64 = 16 * 1024 * 1024;
/// 同进程临时文件超过这个时间仍未完成，才在清理时视为废弃。
/// 跨进程的临时文件（文件名里的 pid 与当前进程不同）启动清理时直接移除。
const TEMP_FILE_GRACE: Duration = Duration::from_secs(5 * 60);

const MAGIC: &[u8; 8] = b"RPCIMG1\0";
const TEMP_PREFIX: &str = ".tmp-";
const HASH_HEX_LEN: usize = 32;

/// 只保留影响图片响应解读的少量响应头；不落盘 `Set-Cookie` 等会话信息。
pub(super) fn select_cache_headers(headers: &HeaderMap) -> Vec<(HeaderName, HeaderValue)> {
    let mut selected = Vec::new();
    for name in [
        CONTENT_TYPE,
        CONTENT_LENGTH,
        ETAG,
        LAST_MODIFIED,
        CACHE_CONTROL,
        EXPIRES,
    ] {
        if let Some(value) = headers.get(&name) {
            selected.push((name.clone(), value.clone()));
        }
    }
    selected
}

/// 仅缓存遵守 HTTP 语义的成功完整图片响应。
///
/// - 只接受 GET；
/// - 2xx 且排除 206，避免把分段响应当成完整图片；
/// - `Content-Type` 必须是 `image/*`，防止 API 文本 / JSON 误入缓存；
/// - 已知 `Content-Length` 超过单文件上限时直接旁路。
pub(super) fn is_cacheable_response(
    method: &Method,
    status: StatusCode,
    headers: &HeaderMap,
) -> bool {
    if *method != Method::GET {
        return false;
    }
    if !status.is_success() || status == StatusCode::PARTIAL_CONTENT {
        return false;
    }
    let Some(content_type) = headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let media_type = content_type.split(';').next().unwrap_or("").trim();
    if !media_type
        .as_bytes()
        .get(..6)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"image/"))
    {
        return false;
    }
    if let Some(length) = headers
        .get(CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
    {
        if length == 0 || length > MAX_ENTRY_BYTES as u64 {
            return false;
        }
    }
    true
}

/// 只给 http(es) 请求查磁盘缓存。
pub(super) fn is_cacheable_uri(uri: &Uri) -> bool {
    uri.scheme_str().is_some_and(|scheme| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    })
}

/// 解析缓存根目录；环境变量缺失或为空时回退 `~/.cache`，都缺失则禁用缓存。
fn resolve_cache_dir(xdg_cache_home: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    let base = xdg_cache_home
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            home.filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".cache"))
        })?;
    Some(base.join(CACHE_DIR_NAME).join(CACHE_SUBDIR_NAME))
}

fn cache_dir() -> Option<PathBuf> {
    resolve_cache_dir(env::var_os("XDG_CACHE_HOME"), env::var_os("HOME"))
}

/// FNV-1a 128-bit：实现固定、跨进程 / 跨版本稳定，避免依赖标准库 Hasher。
fn fnv1a_128(bytes: &[u8]) -> u128 {
    const OFFSET_BASIS: u128 = 0x6c62272e07bb014262b821756295c58d;
    const PRIME: u128 = 0x0000000001000000000000000000013B;
    let mut hash = OFFSET_BASIS;
    for &byte in bytes {
        hash ^= byte as u128;
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// 缓存文件名：128-bit 哈希转 32 位小写十六进制，只含安全 ASCII 字符，
/// URL 中的 `../`、分隔符与特殊字符都不会进入路径。
fn cache_file_name(url: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let hash = fnv1a_128(url.as_bytes());
    let mut name = String::with_capacity(HASH_HEX_LEN);
    for byte in hash.to_be_bytes() {
        name.push(HEX[(byte >> 4) as usize] as char);
        name.push(HEX[(byte & 0x0f) as usize] as char);
    }
    name
}

fn is_cache_file_name(name: &str) -> bool {
    name.len() == HASH_HEX_LEN
        && name
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn entry_path(dir: &Path, url: &str) -> PathBuf {
    dir.join(cache_file_name(url))
}

/// 缓存条目格式（小端序）：
/// ```text
/// magic[8] = "RPCIMG1\0"
/// status: u16
/// url_len: u32, url bytes (UTF-8)
/// header_count: u16
/// repeated: name_len u16, value_len u32, name bytes, value bytes
/// body_len: u32
/// body_hash: u64（body 的 FNV-1a 128 低 64 位）
/// body bytes
/// ```
/// 文件内保存原始 URL，命中读取时校验；即使发生哈希碰撞也不会返回错误图片。
/// 响应体长度与哈希值一起校验，截断或损坏的文件不会被当作有效缓存。
fn encode_entry(
    url: &str,
    status: StatusCode,
    headers: &[(HeaderName, HeaderValue)],
    body: &[u8],
) -> Option<Vec<u8>> {
    if url.is_empty()
        || url.len() > MAX_URL_BYTES
        || headers.len() > MAX_HEADERS
        || body.is_empty()
        || body.len() > MAX_ENTRY_BYTES
    {
        return None;
    }
    let mut header_section = 2usize;
    for (name, value) in headers {
        let name_len = name.as_str().len();
        let value_len = value.as_bytes().len();
        if name_len == 0 || name_len > u16::MAX as usize || value_len > u32::MAX as usize {
            return None;
        }
        header_section = header_section
            .checked_add(6)?
            .checked_add(name_len)?
            .checked_add(value_len)?;
        if header_section > MAX_HEADER_BYTES {
            return None;
        }
    }

    let capacity = MAGIC.len() + 2 + 4 + url.len() + header_section + 4 + 8 + body.len();
    let mut out = Vec::with_capacity(capacity);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&status.as_u16().to_le_bytes());
    out.extend_from_slice(&(url.len() as u32).to_le_bytes());
    out.extend_from_slice(url.as_bytes());
    out.extend_from_slice(&(headers.len() as u16).to_le_bytes());
    for (name, value) in headers {
        let name_bytes = name.as_str().as_bytes();
        let value_bytes = value.as_bytes();
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&(value_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(value_bytes);
    }
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body_hash(body).to_le_bytes());
    out.extend_from_slice(body);
    Some(out)
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn remaining(&self) -> &'a [u8] {
        &self.bytes[self.pos..]
    }
}

pub(super) struct CachedImage {
    status: StatusCode,
    headers: Vec<(HeaderName, HeaderValue)>,
    body: Vec<u8>,
}

fn body_hash(body: &[u8]) -> u64 {
    fnv1a_128(body) as u64
}

/// 解析并校验缓存条目。损坏 / 截断 / URL 不匹配 / 非成功状态都返回 `None`，
/// 调用方按缓存未命中继续走网络请求。
fn decode_entry(mut bytes: Vec<u8>, expected_url: &str) -> Option<CachedImage> {
    if bytes.len() > MAX_FILE_BYTES || bytes.is_empty() {
        return None;
    }
    let (status, headers, body_start) = {
        let mut cursor = Cursor::new(&bytes);
        if cursor.take(MAGIC.len())? != MAGIC {
            return None;
        }
        let status = StatusCode::from_u16(cursor.u16()?).ok()?;
        if !status.is_success() || status == StatusCode::PARTIAL_CONTENT {
            return None;
        }
        let url_len = cursor.u32()? as usize;
        if url_len == 0 || url_len > MAX_URL_BYTES {
            return None;
        }
        let url = std::str::from_utf8(cursor.take(url_len)?).ok()?;
        if url != expected_url {
            return None;
        }
        let header_count = cursor.u16()? as usize;
        if header_count > MAX_HEADERS {
            return None;
        }
        let mut headers = Vec::with_capacity(header_count);
        for _ in 0..header_count {
            let name_len = cursor.u16()? as usize;
            let value_len = cursor.u32()? as usize;
            if name_len == 0 || name_len > MAX_HEADER_BYTES || value_len > MAX_HEADER_BYTES {
                return None;
            }
            let name = HeaderName::from_bytes(cursor.take(name_len)?).ok()?;
            let value = HeaderValue::from_bytes(cursor.take(value_len)?).ok()?;
            headers.push((name, value));
        }
        let body_len = cursor.u32()? as usize;
        if body_len == 0 || body_len > MAX_ENTRY_BYTES {
            return None;
        }
        let stored_hash = u64::from_le_bytes(cursor.take(8)?.try_into().ok()?);
        let body = cursor.remaining();
        if body.len() != body_len || body_hash(body) != stored_hash {
            return None;
        }
        (status, headers, cursor.pos)
    };
    // 头部解析完成后再原地移除前缀，避免为响应体额外再分配一份大缓冲区。
    bytes.drain(..body_start);
    Some(CachedImage {
        status,
        headers,
        body: bytes,
    })
}

/// 读取一个缓存条目；命中时刷新 mtime，让容量清理近似 LRU。
/// 任何 IO / 解析失败返回 `None`，调用方静默回退网络请求。
fn read_entry(dir: &Path, url: &str) -> Option<CachedImage> {
    let path = entry_path(dir, url);
    let file = File::open(&path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    let len = metadata.len();
    if len == 0 || len > MAX_FILE_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(len as usize);
    let mut limited = (&file).take(MAX_FILE_BYTES as u64 + 1);
    limited.read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_FILE_BYTES as u64 {
        return None;
    }
    let entry = decode_entry(bytes, url)?;
    // 命中刷新 mtime；只读文件描述符在 Linux 上也可设置时间，失败忽略。
    let _ = file.set_modified(SystemTime::now());
    Some(entry)
}

/// 原子写入缓存条目：先写同目录临时文件，全部写完再 rename 到最终文件名。
/// 失败时清理临时文件；进程中途退出最多留下 `.tmp-` 临时文件，不会被当作
/// 有效缓存（读取端只按 32 位十六进制文件名查找）。
fn write_entry(
    dir: &Path,
    url: &str,
    status: StatusCode,
    headers: &[(HeaderName, HeaderValue)],
    body: &[u8],
) -> io::Result<()> {
    let bytes = encode_entry(url, status, headers, body)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "cache entry rejected"))?;
    fs::create_dir_all(dir)?;

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    let tmp_name = format!("{TEMP_PREFIX}{}-{nanos:x}-{seq:x}", std::process::id());
    let tmp_path = dir.join(tmp_name);
    let target = dir.join(cache_file_name(url));

    let result = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(&bytes)?;
        drop(file);
        // 同目录 rename 在 Linux 上原子替换目标，读者不会看到半截文件。
        fs::rename(&tmp_path, &target)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    result
}

fn temp_file_owner(name: &str) -> Option<u32> {
    name.strip_prefix(TEMP_PREFIX)?
        .split('-')
        .next()?
        .parse::<u32>()
        .ok()
}

fn temp_file_is_stale(
    name: &str,
    modified: Option<SystemTime>,
    now: SystemTime,
    grace: Duration,
    current_pid: u32,
) -> bool {
    if temp_file_owner(name).is_some_and(|pid| pid != current_pid) {
        return true;
    }
    modified.is_some_and(|mtime| {
        now.duration_since(mtime)
            .map(|age| age >= grace)
            .unwrap_or(false)
    })
}

/// 按总大小上限清理目录：删除过期 `.tmp-` 临时文件、空文件与超大文件，
/// 然后把有效缓存文件按 mtime 从旧到新淘汰到预算以内。
fn cleanup_dir(
    dir: &Path,
    max_bytes: u64,
    now: SystemTime,
    temp_grace: Duration,
    current_pid: u32,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut cached_files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    let mut total_bytes: u64 = 0;

    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let path = entry.path();

        if name.starts_with(TEMP_PREFIX) {
            if temp_file_is_stale(name, metadata.modified().ok(), now, temp_grace, current_pid) {
                let _ = fs::remove_file(&path);
            }
            continue;
        }
        if !is_cache_file_name(name) {
            continue;
        }
        let len = metadata.len();
        if len == 0 || len > MAX_FILE_BYTES as u64 {
            let _ = fs::remove_file(&path);
            continue;
        }
        let modified = metadata.modified().unwrap_or(UNIX_EPOCH);
        total_bytes = total_bytes.saturating_add(len);
        cached_files.push((modified, len, path));
    }

    if total_bytes <= max_bytes {
        return;
    }
    cached_files.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.2.cmp(&b.2)));
    for (_, len, path) in cached_files {
        if total_bytes <= max_bytes {
            break;
        }
        match fs::remove_file(&path) {
            Ok(()) => total_bytes = total_bytes.saturating_sub(len),
            Err(_) if !path.exists() => total_bytes = total_bytes.saturating_sub(len),
            Err(_) => {}
        }
    }
}

/// 进程内共享的磁盘缓存句柄。`dir == None` 时整体禁用并静默降级。
pub(super) struct ImageDiskCache {
    dir: Option<PathBuf>,
    runtime: Handle,
    cleanup_started: AtomicBool,
    writes_since_cleanup: AtomicU32,
    bytes_since_cleanup: AtomicU64,
}

impl ImageDiskCache {
    fn new(dir: Option<PathBuf>, runtime: Handle) -> Self {
        Self {
            dir,
            runtime,
            cleanup_started: AtomicBool::new(false),
            writes_since_cleanup: AtomicU32::new(0),
            bytes_since_cleanup: AtomicU64::new(0),
        }
    }

    pub(super) fn shared(runtime: Handle) -> Arc<Self> {
        let cache = Arc::new(Self::new(cache_dir(), runtime));
        cache.trigger_startup_cleanup();
        cache
    }

    fn trigger_startup_cleanup(self: &Arc<Self>) {
        if self.cleanup_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let Some(dir) = self.dir.clone() else {
            return;
        };
        self.runtime.spawn_blocking(move || {
            cleanup_dir(
                &dir,
                MAX_CACHE_BYTES,
                SystemTime::now(),
                TEMP_FILE_GRACE,
                std::process::id(),
            );
        });
    }

    /// 在 blocking 线程池查磁盘缓存，避免 UI / 网络轮询线程做同步文件 IO。
    pub(super) async fn lookup(&self, url: String) -> Option<CachedImage> {
        let dir = self.dir.clone()?;
        self.runtime
            .spawn_blocking(move || read_entry(&dir, &url))
            .await
            .ok()
            .flatten()
    }

    fn spawn_write(
        self: &Arc<Self>,
        url: String,
        status: StatusCode,
        headers: Vec<(HeaderName, HeaderValue)>,
        body: Vec<u8>,
    ) {
        if self.dir.is_none() || body.is_empty() {
            return;
        }
        let cache = Arc::clone(self);
        self.runtime.spawn_blocking(move || {
            cache.store(&url, status, &headers, &body);
        });
    }

    fn store(
        &self,
        url: &str,
        status: StatusCode,
        headers: &[(HeaderName, HeaderValue)],
        body: &[u8],
    ) {
        let Some(dir) = self.dir.as_deref() else {
            return;
        };
        if write_entry(dir, url, status, headers, body).is_err() {
            return;
        }
        let writes = self
            .writes_since_cleanup
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        let written_before = self
            .bytes_since_cleanup
            .fetch_add(body.len() as u64, Ordering::Relaxed);
        let written = written_before.saturating_add(body.len() as u64);
        if writes % CLEANUP_EVERY_WRITES == 0 || written >= CLEANUP_AFTER_BYTES {
            self.bytes_since_cleanup.store(0, Ordering::Relaxed);
            cleanup_dir(
                dir,
                MAX_CACHE_BYTES,
                SystemTime::now(),
                TEMP_FILE_GRACE,
                std::process::id(),
            );
        }
    }
}

/// 命中磁盘缓存时构造等价响应：保留状态、关键响应头与图片字节。
pub(super) fn response_from_entry(entry: CachedImage) -> anyhow::Result<Response<AsyncBody>> {
    let mut builder = Response::builder()
        .status(entry.status)
        .version(Version::HTTP_11);
    {
        let headers = builder.headers_mut().expect("响应构建器有效");
        for (name, value) in entry.headers {
            headers.insert(name, value);
        }
    }
    Ok(builder.body(AsyncBody::from(entry.body))?)
}

struct PendingCapture {
    cache: Arc<ImageDiskCache>,
    url: String,
    status: StatusCode,
    headers: Vec<(HeaderName, HeaderValue)>,
    body: Vec<u8>,
}

impl PendingCapture {
    /// 缓冲流式响应字节；超过单文件上限时返回 `false`，调用方放弃缓存。
    fn push(&mut self, chunk: &[u8]) -> bool {
        if chunk.is_empty() {
            return true;
        }
        if self.body.len().saturating_add(chunk.len()) > MAX_ENTRY_BYTES {
            self.body = Vec::new();
            return false;
        }
        self.body.extend_from_slice(chunk);
        true
    }
}

/// 透传网络响应流并顺手捕获字节：只有读到 EOF 才提交后台写盘；
/// 取消、读取错误、超出上限或未完整读取都不会产生缓存文件。
struct CapturingReader {
    inner: Pin<Box<dyn AsyncRead + Send + Sync>>,
    capture: Option<PendingCapture>,
}

impl CapturingReader {
    fn new(inner: Pin<Box<dyn AsyncRead + Send + Sync>>, capture: PendingCapture) -> Self {
        Self {
            inner,
            capture: Some(capture),
        }
    }
}

impl AsyncRead for CapturingReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut [u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.as_mut().get_mut();
        if buf.is_empty() {
            return this.inner.as_mut().poll_read(cx, buf);
        }
        match this.inner.as_mut().poll_read(cx, buf) {
            Poll::Ready(Ok(0)) => {
                if let Some(capture) = this.capture.take() {
                    let PendingCapture {
                        cache,
                        url,
                        status,
                        headers,
                        body,
                    } = capture;
                    if !body.is_empty() {
                        cache.spawn_write(url, status, headers, body);
                    }
                }
                Poll::Ready(Ok(0))
            }
            Poll::Ready(Ok(n)) => {
                if let Some(capture) = this.capture.as_mut() {
                    if !capture.push(&buf[..n]) {
                        this.capture = None;
                    }
                }
                Poll::Ready(Ok(n))
            }
            Poll::Ready(Err(error)) => {
                this.capture = None;
                Poll::Ready(Err(error))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

/// 用捕获流包装图片响应体；未命中且响应可缓存时由 HTTP 客户端调用。
pub(super) fn capture_body<R>(
    cache: Arc<ImageDiskCache>,
    url: String,
    status: StatusCode,
    headers: Vec<(HeaderName, HeaderValue)>,
    reader: R,
) -> AsyncBody
where
    R: AsyncRead + Send + Sync + 'static,
{
    let inner: Pin<Box<dyn AsyncRead + Send + Sync>> = Box::pin(reader);
    AsyncBody::from_reader(CapturingReader::new(
        inner,
        PendingCapture {
            cache,
            url,
            status,
            headers,
            body: Vec::new(),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::io::AsyncReadExt as _;
    use std::sync::atomic::{AtomicU64 as TestAtomicU64, Ordering as TestOrdering};

    static TEST_DIR_SEQ: TestAtomicU64 = TestAtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            let seq = TEST_DIR_SEQ.fetch_add(1, TestOrdering::Relaxed);
            let path = env::temp_dir().join(format!(
                "reyalpcisum-image-disk-cache-{tag}-{}-{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn image_headers(content_type: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_str(content_type).unwrap());
        headers
    }

    fn set_mtime(path: &Path, time: SystemTime) {
        let file = OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open for mtime");
        file.set_modified(time).expect("set mtime");
    }

    fn seconds(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn cache_dir_uses_xdg_then_home_then_disables() {
        assert_eq!(
            resolve_cache_dir(Some("/tmp/xdg-cache".into()), Some("/home/user".into())),
            Some(PathBuf::from("/tmp/xdg-cache/reyalpcisum/covers"))
        );
        assert_eq!(
            resolve_cache_dir(Some(OsString::new()), Some("/home/user".into())),
            Some(PathBuf::from("/home/user/.cache/reyalpcisum/covers"))
        );
        assert_eq!(
            resolve_cache_dir(None, Some("/home/user".into())),
            Some(PathBuf::from("/home/user/.cache/reyalpcisum/covers"))
        );
        assert_eq!(resolve_cache_dir(None, None), None);
        assert_eq!(
            resolve_cache_dir(Some(OsString::new()), Some(OsString::new())),
            None
        );
    }

    #[test]
    fn cache_file_name_is_stable_across_runs() {
        let url = "https://p2.music.126.net/uUtQmVnn7JFJAVIE8DTGsw==/109951164802199079.jpg?param=320y320";
        assert_eq!(cache_file_name(url), "9ef00d423cb7bd06187744bea37bedc2");
        assert_eq!(
            cache_file_name("../etc/passwd"),
            "261acf321d098299549901f088f8ba3f"
        );
        assert_ne!(cache_file_name(url), cache_file_name("../etc/passwd"));
    }

    #[test]
    fn cache_file_name_only_contains_safe_hex_and_stays_in_dir() {
        let dir = Path::new("/tmp/reyalpcisum-covers-test");
        let urls = [
            "../etc/passwd",
            "..\\..\\windows\\system32",
            "https://example.com/a/../../b?x=1&y=2#frag",
            "封面/../../头像",
            "",
        ];
        for url in urls {
            let name = cache_file_name(url);
            assert_eq!(name.len(), HASH_HEX_LEN);
            assert!(is_cache_file_name(&name), "unsafe name for {url:?}: {name}");
            let path = entry_path(dir, url);
            assert_eq!(path.parent(), Some(dir));
            assert_eq!(
                path.file_name().and_then(|name| name.to_str()),
                Some(name.as_str())
            );
        }
        assert!(name_is_ascii_hex(&cache_file_name(
            "https://example.com/a.jpg"
        )));
    }

    fn name_is_ascii_hex(name: &str) -> bool {
        name.bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    }

    #[test]
    fn entry_round_trips_headers_and_body() {
        let headers = vec![
            (CONTENT_TYPE, HeaderValue::from_static("image/jpeg")),
            (CONTENT_LENGTH, HeaderValue::from_static("4")),
        ];
        let url = "https://p1.music.126.net/a.jpg?param=120y120";
        let bytes = encode_entry(url, StatusCode::OK, &headers, b"jpeg").expect("encoded");
        let decoded = decode_entry(bytes, url).expect("decoded");
        assert_eq!(decoded.status, StatusCode::OK);
        assert_eq!(decoded.headers.len(), 2);
        assert_eq!(decoded.headers[0].0, CONTENT_TYPE);
        assert_eq!(decoded.headers[0].1, "image/jpeg");
        assert_eq!(decoded.body, b"jpeg");
    }

    #[test]
    fn decode_rejects_corrupt_truncated_empty_and_collision() {
        assert!(decode_entry(Vec::new(), "u").is_none());
        assert!(decode_entry(b"not a cache file".to_vec(), "u").is_none());

        let url = "https://p2.music.126.net/a.jpg?param=320y320";
        let headers = vec![(CONTENT_TYPE, HeaderValue::from_static("image/png"))];
        let bytes = encode_entry(url, StatusCode::OK, &headers, b"pngdata").expect("encoded");
        for cut in 1..bytes.len() {
            assert!(
                decode_entry(bytes[..cut].to_vec(), url).is_none(),
                "truncated at {cut} should be rejected"
            );
        }
        let mut with_trailing = bytes.clone();
        with_trailing.push(0);
        assert!(decode_entry(with_trailing, url).is_none());
        // 文件内 URL 不匹配（模拟哈希碰撞）时拒绝，避免返回错误图片。
        assert!(decode_entry(bytes.clone(), "https://other.example/x.jpg").is_none());

        let bad_status = encode_entry(url, StatusCode::NOT_FOUND, &headers, b"x").expect("encoded");
        assert!(decode_entry(bad_status, url).is_none());

        assert!(encode_entry(url, StatusCode::OK, &headers, b"").is_none());
        let too_large = vec![0u8; MAX_ENTRY_BYTES + 1];
        assert!(encode_entry(url, StatusCode::OK, &headers, &too_large).is_none());
    }

    #[test]
    fn read_entry_degrades_on_missing_empty_and_corrupt_files() {
        let temp = TempDir::new("read-degrade");
        let url = "https://p2.music.126.net/b.jpg?param=320y320";
        assert!(read_entry(&temp.path, url).is_none());

        let path = entry_path(&temp.path, url);
        fs::write(&path, b"").unwrap();
        assert!(read_entry(&temp.path, url).is_none());

        fs::write(&path, b"garbage that is not a valid entry").unwrap();
        assert!(read_entry(&temp.path, url).is_none());

        let headers = vec![(CONTENT_TYPE, HeaderValue::from_static("image/jpeg"))];
        write_entry(&temp.path, url, StatusCode::OK, &headers, b"cover").unwrap();
        let entry = read_entry(&temp.path, url).expect("valid entry");
        assert_eq!(entry.status, StatusCode::OK);
        assert_eq!(entry.headers.len(), 1);
        assert_eq!(entry.headers[0].0, CONTENT_TYPE);
        assert_eq!(entry.body, b"cover");
        assert!(read_entry(&temp.path, "https://p2.music.126.net/other.jpg").is_none());
    }

    #[test]
    fn read_entry_refreshes_mtime_for_lru() {
        let temp = TempDir::new("touch");
        let url = "https://p2.music.126.net/touch.jpg?param=320y320";
        let headers = vec![(CONTENT_TYPE, HeaderValue::from_static("image/jpeg"))];
        write_entry(&temp.path, url, StatusCode::OK, &headers, b"cover").unwrap();
        let path = entry_path(&temp.path, url);
        let old = seconds(1_000_000);
        set_mtime(&path, old);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), old);

        assert!(read_entry(&temp.path, url).is_some());
        let after = fs::metadata(&path).unwrap().modified().unwrap();
        assert!(after > old, "mtime should be refreshed on cache hit");
    }

    #[test]
    fn write_entry_is_atomic_and_leaves_no_temp_files() {
        let temp = TempDir::new("atomic");
        let url = "https://p2.music.126.net/write.jpg?param=320y320";
        let headers = vec![(CONTENT_TYPE, HeaderValue::from_static("image/png"))];
        write_entry(&temp.path, url, StatusCode::OK, &headers, b"png").unwrap();

        let names: Vec<String> = fs::read_dir(&temp.path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![cache_file_name(url)]);
    }

    #[test]
    fn cacheable_response_requires_get_success_image_and_size() {
        let image = image_headers("image/jpeg; charset=binary");
        assert!(is_cacheable_response(&Method::GET, StatusCode::OK, &image));
        assert!(is_cacheable_response(
            &Method::GET,
            StatusCode::CREATED,
            &image_headers("Image/PNG")
        ));
        assert!(!is_cacheable_response(
            &Method::POST,
            StatusCode::OK,
            &image
        ));
        assert!(!is_cacheable_response(
            &Method::GET,
            StatusCode::NOT_FOUND,
            &image
        ));
        assert!(!is_cacheable_response(
            &Method::GET,
            StatusCode::PARTIAL_CONTENT,
            &image
        ));
        assert!(!is_cacheable_response(
            &Method::GET,
            StatusCode::OK,
            &image_headers("application/json")
        ));
        assert!(!is_cacheable_response(
            &Method::GET,
            StatusCode::OK,
            &HeaderMap::new()
        ));

        let mut too_large = image.clone();
        too_large.insert(
            CONTENT_LENGTH,
            HeaderValue::from_str(&(MAX_ENTRY_BYTES as u64 + 1).to_string()).unwrap(),
        );
        assert!(!is_cacheable_response(
            &Method::GET,
            StatusCode::OK,
            &too_large
        ));

        let mut zero = image;
        zero.insert(CONTENT_LENGTH, HeaderValue::from_static("0"));
        assert!(!is_cacheable_response(&Method::GET, StatusCode::OK, &zero));
    }

    #[test]
    fn selected_headers_keep_image_metadata_and_drop_cookies() {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
        headers.insert(CONTENT_LENGTH, HeaderValue::from_static("123"));
        headers.insert(ETAG, HeaderValue::from_static("\"v1\""));
        headers.insert(
            gpui::http_client::http::header::SET_COOKIE,
            HeaderValue::from_static("session=secret"),
        );
        let selected = select_cache_headers(&headers);
        let names: Vec<_> = selected.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, vec!["content-type", "content-length", "etag"]);
        assert!(!names.iter().any(|name| name.contains("cookie")));
    }

    #[test]
    fn cleanup_evicts_oldest_by_mtime_until_under_budget() {
        let temp = TempDir::new("cleanup-lru");
        let urls = [
            "https://example.com/oldest.jpg",
            "https://example.com/middle.jpg",
            "https://example.com/newest.jpg",
        ];
        for (index, url) in urls.iter().enumerate() {
            let path = entry_path(&temp.path, url);
            fs::write(&path, vec![b'x'; 100]).unwrap();
            set_mtime(&path, seconds(100 + index as u64 * 100));
        }
        cleanup_dir(&temp.path, 200, seconds(1000), Duration::from_secs(60), 1);
        assert!(!entry_path(&temp.path, urls[0]).exists());
        assert!(entry_path(&temp.path, urls[1]).exists());
        assert!(entry_path(&temp.path, urls[2]).exists());

        cleanup_dir(&temp.path, 150, seconds(1000), Duration::from_secs(60), 1);
        assert!(!entry_path(&temp.path, urls[1]).exists());
        assert!(entry_path(&temp.path, urls[2]).exists());
    }

    #[test]
    fn cleanup_removes_temp_files_by_owner_and_age() {
        let temp = TempDir::new("cleanup-temp");
        let now = seconds(10_000);
        let current_pid = 4242;
        let fresh_own = temp.path.join(format!("{TEMP_PREFIX}4242-aaa"));
        let old_own = temp.path.join(format!("{TEMP_PREFIX}4242-bbb"));
        let fresh_foreign = temp.path.join(format!("{TEMP_PREFIX}9999-ccc"));
        let unrelated = temp.path.join("keep-me.txt");
        fs::write(&fresh_own, b"fresh").unwrap();
        fs::write(&old_own, b"old").unwrap();
        fs::write(&fresh_foreign, b"foreign").unwrap();
        fs::write(&unrelated, b"keep").unwrap();
        set_mtime(&fresh_own, now);
        set_mtime(&old_own, now - Duration::from_secs(600));
        set_mtime(&fresh_foreign, now);
        set_mtime(&unrelated, now);

        cleanup_dir(&temp.path, 1024, now, Duration::from_secs(60), current_pid);
        assert!(fresh_own.exists(), "same-pid fresh temp must survive");
        assert!(!old_own.exists(), "same-pid stale temp must be removed");
        assert!(!fresh_foreign.exists(), "foreign-pid temp must be removed");
        assert!(unrelated.exists(), "unrelated files must be left alone");
    }

    #[test]
    fn cleanup_removes_empty_oversized_and_ignored_names() {
        let temp = TempDir::new("cleanup-invalid");
        let empty = temp
            .path
            .join(cache_file_name("https://example.com/empty.jpg"));
        let oversized = temp
            .path
            .join(cache_file_name("https://example.com/big.jpg"));
        let weird = temp.path.join("not-a-cache-file.bin");
        fs::write(&empty, b"").unwrap();
        {
            let file = File::create(&oversized).unwrap();
            file.set_len(MAX_FILE_BYTES as u64 + 1).unwrap();
        }
        fs::write(&weird, b"keep").unwrap();

        cleanup_dir(&temp.path, 0, seconds(500), Duration::from_secs(60), 1);
        assert!(!empty.exists());
        assert!(!oversized.exists());
        assert!(weird.exists());
    }

    #[test]
    fn cleanup_removes_empty_file_without_size_budget_pressure() {
        let temp = TempDir::new("cleanup-zero");
        let empty = temp
            .path
            .join(cache_file_name("https://example.com/zero.jpg"));
        fs::write(&empty, b"").unwrap();
        cleanup_dir(
            &temp.path,
            MAX_CACHE_BYTES,
            seconds(500),
            Duration::from_secs(60),
            1,
        );
        assert!(!empty.exists());
    }

    #[test]
    fn captured_reader_commits_entry_on_eof_and_lookup_hits() {
        let temp = TempDir::new("capture");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("test runtime");
        let cache = Arc::new(ImageDiskCache::new(
            Some(temp.path.clone()),
            runtime.handle().clone(),
        ));
        let url = "https://p2.music.126.net/capture.jpg?param=320y320";
        let headers = vec![(CONTENT_TYPE, HeaderValue::from_static("image/jpeg"))];
        let body = capture_body(
            Arc::clone(&cache),
            url.to_string(),
            StatusCode::OK,
            headers,
            futures::io::Cursor::new(b"image-bytes".to_vec()),
        );
        let payload = futures::executor::block_on(async {
            let mut body = body;
            let mut out = Vec::new();
            body.read_to_end(&mut out)
                .await
                .expect("read captured body");
            out
        });
        assert_eq!(payload, b"image-bytes");

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while read_entry(&temp.path, url).is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "capture was not written"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        let looked_up = runtime
            .block_on(cache.lookup(url.to_string()))
            .expect("cache lookup hit");
        assert_eq!(looked_up.body, b"image-bytes");
        assert_eq!(looked_up.headers[0].0, CONTENT_TYPE);
        let names: Vec<String> = fs::read_dir(&temp.path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![cache_file_name(url)]);
    }

    #[test]
    fn captured_reader_drops_oversized_body_without_writing() {
        let temp = TempDir::new("capture-oversized");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("test runtime");
        let cache = Arc::new(ImageDiskCache::new(
            Some(temp.path.clone()),
            runtime.handle().clone(),
        ));
        let url = "https://p2.music.126.net/huge.jpg?param=640y640";
        let body = capture_body(
            Arc::clone(&cache),
            url.to_string(),
            StatusCode::OK,
            vec![(CONTENT_TYPE, HeaderValue::from_static("image/jpeg"))],
            futures::io::Cursor::new(vec![b'x'; MAX_ENTRY_BYTES + 1]),
        );
        let read = futures::executor::block_on(async {
            let mut body = body;
            let mut out = Vec::new();
            body.read_to_end(&mut out).await.expect("read body");
            out.len()
        });
        assert_eq!(read, MAX_ENTRY_BYTES + 1);
        assert!(!entry_path(&temp.path, url).exists());
        assert!(runtime.block_on(cache.lookup(url.to_string())).is_none());
    }
}
