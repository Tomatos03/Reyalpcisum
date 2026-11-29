//! 已接入接口的请求/响应结构。
//!
//! 请求类型负责构造 SDK 的 `Query`；响应类型只描述本项目实际使用的字段。
//! 其余字段由 `serde` 忽略，避免把不稳定的完整接口结构写死。

use ncm_api_rs::Query;
use serde::Deserialize;

/// 搜索类型，对应接口的 `type` 参数。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SearchType {
    #[default]
    Single,
    Album,
    Artist,
    Playlist,
    User,
    Mv,
    Lyric,
    Radio,
    Video,
    Comprehensive,
    Voice,
}

impl SearchType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Single => "1",
            Self::Album => "10",
            Self::Artist => "100",
            Self::Playlist => "1000",
            Self::User => "1002",
            Self::Mv => "1004",
            Self::Lyric => "1006",
            Self::Radio => "1009",
            Self::Video => "1014",
            Self::Comprehensive => "1018",
            Self::Voice => "2000",
        }
    }
}

/// `search` 请求。默认搜索单曲，每页 30 条。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchRequest {
    keywords: String,
    limit: u32,
    offset: u32,
    kind: SearchType,
}

impl SearchRequest {
    pub fn new(keywords: impl Into<String>) -> Self {
        Self {
            keywords: keywords.into(),
            limit: 30,
            offset: 0,
            kind: SearchType::Single,
        }
    }

    pub fn with_limit(mut self, limit: u32) -> Self {
        self.limit = limit;
        self
    }

    pub fn with_offset(mut self, offset: u32) -> Self {
        self.offset = offset;
        self
    }

    pub fn with_kind(mut self, kind: SearchType) -> Self {
        self.kind = kind;
        self
    }
}

impl From<&SearchRequest> for Query {
    fn from(request: &SearchRequest) -> Self {
        Query::new()
            .param("keywords", &request.keywords)
            .param("limit", &request.limit.to_string())
            .param("offset", &request.offset.to_string())
            .param("type", request.kind.as_str())
    }
}

/// `song_url` 请求。默认使用最高码率。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SongUrlRequest {
    id: u64,
    br: u32,
}

impl SongUrlRequest {
    pub fn new(id: u64) -> Self {
        Self { id, br: 999_000 }
    }

    pub fn with_br(mut self, br: u32) -> Self {
        self.br = br;
        self
    }
}

impl From<&SongUrlRequest> for Query {
    fn from(request: &SongUrlRequest) -> Self {
        Query::new()
            .param("id", &request.id.to_string())
            .param("br", &request.br.to_string())
    }
}

/// `song_like` 请求。默认加入“我喜欢的音乐”。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LikeRequest {
    id: u64,
    liked: bool,
}

impl LikeRequest {
    pub fn new(id: u64) -> Self {
        Self { id, liked: true }
    }

    pub fn with_liked(mut self, liked: bool) -> Self {
        self.liked = liked;
        self
    }
}

impl From<&LikeRequest> for Query {
    fn from(request: &LikeRequest) -> Self {
        Query::new()
            .param("id", &request.id.to_string())
            .param("like", if request.liked { "true" } else { "false" })
    }
}

/// `lyric` 请求。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LyricRequest {
    id: u64,
}

impl LyricRequest {
    pub fn new(id: u64) -> Self {
        Self { id }
    }
}

impl From<&LyricRequest> for Query {
    fn from(request: &LyricRequest) -> Self {
        Query::new().param("id", &request.id.to_string())
    }
}

/// 歌曲响应中用到的专辑信息。
#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct Album {
    #[serde(default, rename = "picUrl")]
    pub pic_url: Option<String>,
}

/// 搜索响应中用到的一首歌。
#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct SearchSong {
    pub id: u64,
    pub name: String,
    #[serde(default, alias = "ar")]
    pub artists: Vec<Artist>,
    #[serde(default, alias = "dt")]
    pub duration: u64,
    #[serde(default, alias = "al")]
    pub album: Option<Album>,
}

/// 歌曲的作者信息，只取名字。
#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct Artist {
    pub name: String,
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct SearchResult {
    pub songs: Vec<SearchSong>,
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct SearchResponse {
    pub result: SearchResult,
}

/// `song_detail` 请求，传单个歌曲 ID。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SongDetailRequest {
    id: u64,
}

impl SongDetailRequest {
    pub fn new(id: u64) -> Self {
        Self { id }
    }
}

impl From<&SongDetailRequest> for Query {
    fn from(request: &SongDetailRequest) -> Self {
        Query::new().param("ids", &request.id.to_string())
    }
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct SongDetailResponse {
    #[serde(default)]
    pub songs: Vec<SearchSong>,
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct SongUrlData {
    pub url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct SongUrlResponse {
    #[serde(default)]
    pub data: Vec<SongUrlData>,
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct Lrc {
    pub lyric: String,
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct LyricResponse {
    pub lrc: Lrc,
}

/// `playlist_detail` 请求。`s` 是最近收藏者数量，SDK 默认 8。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlaylistDetailRequest {
    id: u64,
    s: u32,
}

impl PlaylistDetailRequest {
    pub fn new(id: u64) -> Self {
        Self { id, s: 8 }
    }

    pub fn with_recent_subscribers(mut self, s: u32) -> Self {
        self.s = s;
        self
    }
}

impl From<&PlaylistDetailRequest> for Query {
    fn from(request: &PlaylistDetailRequest) -> Self {
        Query::new()
            .param("id", &request.id.to_string())
            .param("s", &request.s.to_string())
    }
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[non_exhaustive]
pub struct TrackId {
    pub id: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct PlaylistDetail {
    pub id: u64,
    pub name: String,
    #[serde(default, rename = "trackIds")]
    pub track_ids: Vec<TrackId>,
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct PlaylistDetailResponse {
    pub playlist: PlaylistDetail,
}

/// `login_qr_key` 请求（无参数）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QrKeyRequest;

impl From<&QrKeyRequest> for Query {
    fn from(_: &QrKeyRequest) -> Self {
        Query::new()
    }
}

/// `login_qr_create` 请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QrCreateRequest {
    key: String,
}

impl QrCreateRequest {
    pub fn new(key: impl Into<String>) -> Self {
        Self { key: key.into() }
    }
}

impl From<&QrCreateRequest> for Query {
    fn from(request: &QrCreateRequest) -> Self {
        Query::new().param("key", &request.key)
    }
}

/// `login_qr_check` 请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QrCheckRequest {
    key: String,
}

impl QrCheckRequest {
    pub fn new(key: impl Into<String>) -> Self {
        Self { key: key.into() }
    }
}

impl From<&QrCheckRequest> for Query {
    fn from(request: &QrCheckRequest) -> Self {
        Query::new().param("key", &request.key)
    }
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct QrKeyResponse {
    pub code: i64,
    pub unikey: String,
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct QrCreateData {
    pub qrurl: String,
    #[serde(default)]
    pub qrimg: String,
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct QrCreateResponse {
    pub code: i64,
    pub data: QrCreateData,
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct QrCheckResponse {
    pub code: i64,
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub cookie: Option<String>,
}

/// 二维码扫码状态；800/801/802/803 是登录流程中的正常状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum QrLoginStatus {
    Expired,
    WaitingScan,
    WaitingConfirm,
    Success { cookie: Option<String> },
    Unexpected { code: i64, message: String },
}
