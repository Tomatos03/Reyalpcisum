//! 网易云音乐服务：搜索等只读能力。
//!
//! 网络错误与 API 业务错误都转成 `ServiceError`，由 UI 决定如何显示。

use std::fmt;
use std::time::Duration;

use ncm_api_rs::error::NcmError;
use ncm_api_rs::{create_client, Query};
use serde_json::Value;

use crate::library::model::{Lyric, LyricLine, Song};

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

    /// 按关键词搜索歌曲，把 API 的 JSON 结果映射为领域 `Song`。
    pub async fn search(&self, keywords: &str) -> Result<Vec<Song>, ServiceError> {
        let query = Query::new()
            .param("keywords", keywords)
            .param("limit", "30");
        let response = self.client.search(&query).await?;

        if response.status != 200 {
            return Err(ServiceError::Request(format!(
                "HTTP 状态 {}",
                response.status
            )));
        }
        check_api_code(&response.body)?;

        let songs = response
            .body
            .get("result")
            .and_then(|result| result.get("songs"))
            .and_then(Value::as_array)
            .ok_or_else(|| ServiceError::MalformedResponse("缺少 result.songs".into()))?;

        songs.iter().map(song_from_value).collect()
    }

    /// 获取歌曲播放地址。接口可能返回空 URL（版权/会员限制），转成可显示错误。
    pub async fn song_url(&self, song_id: u64) -> Result<String, ServiceError> {
        let id = song_id.to_string();
        let query = Query::new().param("id", &id).param("br", "999000");
        let response = self.client.song_url(&query).await?;

        if response.status != 200 {
            return Err(ServiceError::Request(format!(
                "HTTP 状态 {}",
                response.status
            )));
        }
        check_api_code(&response.body)?;

        response
            .body
            .get("data")
            .and_then(Value::as_array)
            .and_then(|data| data.first())
            .and_then(|song| song.get("url"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or(ServiceError::Api {
                code: 404,
                message: "该歌曲暂无可用播放地址".into(),
            })
    }

    /// 获取歌词并解析为领域 `Lyric`。没有歌词行时返回空的 `Lyric`。
    pub async fn lyric(&self, song_id: u64) -> Result<Lyric, ServiceError> {
        let id = song_id.to_string();
        let query = Query::new().param("id", &id);
        let response = self.client.lyric(&query).await?;

        if response.status != 200 {
            return Err(ServiceError::Request(format!(
                "HTTP 状态 {}",
                response.status
            )));
        }
        check_api_code(&response.body)?;

        let source = response
            .body
            .get("lrc")
            .and_then(|lrc| lrc.get("lyric"))
            .and_then(Value::as_str)
            .ok_or_else(|| ServiceError::MalformedResponse("缺少 lrc.lyric".into()))?;

        Ok(Lyric::new(parse_lrc(source)))
    }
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

fn song_from_value(value: &Value) -> Result<Song, ServiceError> {
    let id = value
        .get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| ServiceError::MalformedResponse("歌曲缺少 id".into()))?;
    let title = value
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| ServiceError::MalformedResponse("歌曲缺少 name".into()))?;
    let artist = value
        .get("artists")
        .and_then(Value::as_array)
        .and_then(|artists| artists.first())
        .and_then(|artist| artist.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("未知歌手");
    let duration_ms = value.get("duration").and_then(Value::as_u64).unwrap_or(0);

    Ok(Song::new(
        id,
        title,
        artist,
        Duration::from_millis(duration_ms),
    ))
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
