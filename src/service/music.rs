//! 网易云音乐服务：搜索等只读能力。
//!
//! 网络错误与 API 业务错误都转成 `ServiceError`，由 UI 决定如何显示。

use std::fmt;
use std::time::Duration;

use ncm_api_rs::create_client;
use ncm_api_rs::error::NcmError;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::library::model::{Lyric, LyricLine, Playlist, Song};
use crate::service::dto::{
    LyricRequest, LyricResponse, PlaylistDetailRequest, PlaylistDetailResponse, QrCheckRequest,
    QrCheckResponse, QrCreateData, QrCreateRequest, QrCreateResponse, QrKeyRequest, QrKeyResponse,
    QrLoginStatus, SearchRequest, SearchResponse, SongUrlRequest, SongUrlResponse,
};

/// UI 可直接显示的服务错误；不 panic，也不泄漏 SDK 内部类型。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ServiceError {
    Request(String),
    Api { code: i64, message: String },
    MalformedResponse(String),
}

impl fmt::Display for ServiceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request(message) => write!(f, "网络请求失败：{message}"),
            Self::Api { code, message } => write!(f, "接口返回 {code}：{message}"),
            Self::MalformedResponse(message) => write!(f, "返回数据无法解析：{message}"),
        }
    }
}

impl std::error::Error for ServiceError {}

impl From<NcmError> for ServiceError {
    fn from(error: NcmError) -> Self {
        match error {
            NcmError::Api { code, msg } => Self::Api { code, message: msg },
            NcmError::AuthRequired(message) => Self::Api { code: 301, message },
            other => Self::Request(other.to_string()),
        }
    }
}

/// 网易云服务层。只持有客户端；cookie 持久化由应用外壳负责。
pub struct MusicService {
    client: ncm_api_rs::request::ApiClient,
}

impl MusicService {
    pub fn new(cookie: Option<String>) -> Self {
        Self {
            client: create_client(cookie),
        }
    }

    /// 按请求搜索歌曲，把强类型响应映射为领域 `Song`。
    pub async fn search(&self, request: &SearchRequest) -> Result<Vec<Song>, ServiceError> {
        let response = self.client.search(&query_from(request)).await?;
        check_response(&response.status, &response.body)?;

        let payload: SearchResponse = decode(response.body)?;
        Ok(payload
            .result
            .songs
            .into_iter()
            .map(|song| {
                let artist = song
                    .artists
                    .first()
                    .map(|artist| artist.name.as_str())
                    .unwrap_or("未知歌手");
                Song::new(
                    song.id,
                    song.name,
                    artist,
                    Duration::from_millis(song.duration),
                )
            })
            .collect())
    }

    /// 获取歌曲播放地址。空 URL（版权/会员限制）转成可显示错误。
    pub async fn song_url(&self, request: &SongUrlRequest) -> Result<String, ServiceError> {
        let response = self.client.song_url(&query_from(request)).await?;
        check_response(&response.status, &response.body)?;

        let payload: SongUrlResponse = decode(response.body)?;
        payload
            .data
            .first()
            .and_then(|song| song.url.clone())
            .ok_or(ServiceError::Api {
                code: 404,
                message: "该歌曲暂无可用播放地址".into(),
            })
    }

    /// 获取歌词并解析为领域 `Lyric`。没有歌词行时返回空的 `Lyric`。
    pub async fn lyric(&self, request: &LyricRequest) -> Result<Lyric, ServiceError> {
        let response = self.client.lyric(&query_from(request)).await?;
        check_response(&response.status, &response.body)?;

        let payload: LyricResponse = decode(response.body)?;
        Ok(Lyric::new(parse_lrc(&payload.lrc.lyric)))
    }

    /// 获取歌单详情，按 `trackIds` 映射为领域 `Playlist`。
    pub async fn playlist_detail(
        &self,
        request: &PlaylistDetailRequest,
    ) -> Result<Playlist, ServiceError> {
        let response = self.client.playlist_detail(&query_from(request)).await?;
        check_response(&response.status, &response.body)?;

        let payload: PlaylistDetailResponse = decode(response.body)?;
        let mut playlist = Playlist::new(payload.playlist.id, payload.playlist.name);
        for track in payload.playlist.track_ids {
            playlist.push_song(track.id);
        }
        Ok(playlist)
    }

    /// 生成二维码登录用的 key。
    pub async fn qr_key(&self, request: &QrKeyRequest) -> Result<String, ServiceError> {
        let response = self.client.login_qr_key(&query_from(request)).await?;
        check_response(&response.status, &response.body)?;
        let payload: QrKeyResponse = decode(response.body)?;
        Ok(payload.unikey)
    }

    /// 按 key 生成二维码内容。SDK 不生成图片，`qrimg` 可能为空，由 UI 渲染 `qrurl`。
    pub async fn qr_create(&self, request: &QrCreateRequest) -> Result<QrCreateData, ServiceError> {
        let response = self.client.login_qr_create(&query_from(request)).await?;
        check_response(&response.status, &response.body)?;
        let payload: QrCreateResponse = decode(response.body)?;
        Ok(payload.data)
    }

    /// 轮询扫码状态；800-803 是流程状态，不按接口错误处理。
    pub async fn qr_check(&self, request: &QrCheckRequest) -> Result<QrLoginStatus, ServiceError> {
        let response = self.client.login_qr_check(&query_from(request)).await?;
        if response.status != 200 {
            return Err(ServiceError::Request(format!(
                "HTTP 状态 {}",
                response.status
            )));
        }
        let header_cookies = response.cookie.clone();
        let payload: QrCheckResponse = decode(response.body)?;
        let cookie = payload.cookie.or_else(|| {
            if header_cookies.is_empty() {
                None
            } else {
                Some(header_cookies.join("; "))
            }
        });

        Ok(match payload.code {
            800 => QrLoginStatus::Expired,
            801 => QrLoginStatus::WaitingScan,
            802 => QrLoginStatus::WaitingConfirm,
            803 => QrLoginStatus::Success { cookie },
            code => QrLoginStatus::Unexpected {
                code,
                message: payload.message,
            },
        })
    }
}

fn query_from(request: impl Into<ncm_api_rs::Query>) -> ncm_api_rs::Query {
    request.into()
}

fn check_response(status: &i64, body: &Value) -> Result<(), ServiceError> {
    if *status != 200 {
        return Err(ServiceError::Request(format!("HTTP 状态 {status}")));
    }
    check_api_code(body)
}

fn check_api_code(body: &Value) -> Result<(), ServiceError> {
    let code = body.get("code").and_then(Value::as_i64).unwrap_or(200);
    if code == 200 {
        return Ok(());
    }
    let message = body
        .get("msg")
        .and_then(Value::as_str)
        .unwrap_or("接口返回错误");
    Err(ServiceError::Api {
        code,
        message: message.to_string(),
    })
}

fn decode<T: DeserializeOwned>(body: Value) -> Result<T, ServiceError> {
    serde_json::from_value(body).map_err(|error| ServiceError::MalformedResponse(error.to_string()))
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
