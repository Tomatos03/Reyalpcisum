//! 已接入接口的请求/响应结构。
//!
//! 请求类型负责构造 SDK 的 `Query`；响应类型只描述本项目实际使用的字段。
//! 其余字段由 `serde` 忽略，避免把不稳定的完整接口结构写死。

use ncm_api_rs::Query;
use serde::Deserialize;

use crate::library::model::Song;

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

/// 批量歌曲详情请求，接口支持逗号分隔的多个 ID。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SongDetailsRequest {
    ids: Vec<u64>,
}

impl SongDetailsRequest {
    pub fn new(ids: Vec<u64>) -> Self {
        Self { ids }
    }
}

impl From<&SongDetailsRequest> for Query {
    fn from(request: &SongDetailsRequest) -> Self {
        let ids = request
            .ids
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(",");
        Query::new().param("ids", &ids)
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

/// 批量播放地址请求，接口支持 `id=1,2,3`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SongUrlsRequest {
    ids: Vec<u64>,
    br: u32,
}

impl SongUrlsRequest {
    pub fn new(ids: Vec<u64>) -> Self {
        Self { ids, br: 999_000 }
    }
}

impl From<&SongUrlsRequest> for Query {
    fn from(request: &SongUrlsRequest) -> Self {
        let ids = request
            .ids
            .iter()
            .map(|id| id.to_string())
            .collect::<Vec<_>>()
            .join(",");
        Query::new()
            .param("id", &ids)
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
#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct Album {
    #[serde(default, rename = "picUrl")]
    pub pic_url: Option<String>,
    #[serde(default, rename = "picId")]
    pub pic_id: Option<u64>,
    #[serde(default)]
    pub name: String,
    #[serde(default, rename = "publishTime")]
    pub publish_time: Option<u64>,
}

/// 搜索响应中用到的一首歌。
#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct SearchSong {
    pub id: u64,
    #[serde(default, alias = "name")]
    pub name: String,
    #[serde(default, alias = "ar")]
    pub artists: Vec<Artist>,
    #[serde(default, alias = "dt")]
    pub duration: u64,
    #[serde(default, alias = "al")]
    pub album: Option<Album>,
    #[serde(default, alias = "publishTime")]
    pub publish_time: Option<u64>,
    /// 批量补充的播放地址，不从 JSON 响应解析。
    #[serde(skip)]
    pub audio_url: Option<String>,
}

/// 歌曲的作者信息，只取名字。
#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct Artist {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub name: String,
}

/// 搜索结果中的专辑摘要。
#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct SearchAlbum {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub artist: Artist,
    #[serde(default, rename = "picUrl")]
    pub cover_url: Option<String>,
}

/// 搜索结果中的歌单摘要。
#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct SearchPlaylist {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub name: String,
    #[serde(default, rename = "coverImgUrl")]
    pub cover_url: Option<String>,
    #[serde(default, rename = "trackCount")]
    pub track_count: u64,
}

/// 搜索结果中的用户摘要。
#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct SearchUser {
    #[serde(default, alias = "userId")]
    pub uid: u64,
    #[serde(default)]
    pub nickname: String,
    #[serde(default, rename = "avatarUrl")]
    pub avatar_url: Option<String>,
}

/// 服务内部解析用的原始搜索结果；UI 只接触 `SearchResult`。
#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct RawSearchResult {
    #[serde(default)]
    pub songs: Vec<SearchSong>,
    #[serde(default)]
    pub albums: Vec<SearchAlbum>,
    #[serde(default)]
    pub artists: Vec<Artist>,
    #[serde(default)]
    pub playlists: Vec<SearchPlaylist>,
    #[serde(default, alias = "userprofiles")]
    pub users: Vec<SearchUser>,
    #[serde(default, rename = "songCount")]
    pub song_count: u64,
    #[serde(default, rename = "albumCount")]
    pub album_count: u64,
    #[serde(default, rename = "artistCount")]
    pub artist_count: u64,
    #[serde(default, rename = "playlistCount")]
    pub playlist_count: u64,
    #[serde(default, alias = "userprofileCount")]
    pub user_count: u64,
    #[serde(default, rename = "hasMore")]
    pub has_more: Option<bool>,
}

/// `search` 接口的完整结果：按请求 `type` 返回其中一个或多个分类。
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct SearchResult {
    pub songs: Vec<Song>,
    pub albums: Vec<SearchAlbum>,
    pub artists: Vec<Artist>,
    pub playlists: Vec<SearchPlaylist>,
    pub users: Vec<SearchUser>,
    /// 各分类命中总数，供 UI 判断分页是否还有下一页。
    pub song_count: u64,
    pub album_count: u64,
    pub artist_count: u64,
    pub playlist_count: u64,
    pub user_count: u64,
    /// 接口直接给出的 `hasMore`；部分分类（如专辑）不返回该字段。
    pub has_more: Option<bool>,
}

impl From<RawSearchResult> for SearchResult {
    fn from(raw: RawSearchResult) -> Self {
        Self {
            songs: raw
                .songs
                .into_iter()
                .map(|mut song| {
                    let artist = song
                        .artists
                        .first()
                        .map(|artist| artist.name.as_str())
                        .unwrap_or("未知歌手")
                        .to_string();
                    let album = song.album.take();
                    let publish_time = song
                        .publish_time
                        .or_else(|| album.as_ref().and_then(|album| album.publish_time));
                    let cover_url = album
                        .as_ref()
                        .and_then(|album| album.pic_url.clone())
                        .or_else(|| {
                            album.as_ref().and_then(|album| {
                                album
                                    .pic_id
                                    .map(|id| format!("https://p3.music.126.net/{id}.jpg"))
                            })
                        });
                    let album_name = album.map(|album| album.name).unwrap_or_default();
                    Song::new(
                        song.id,
                        song.name,
                        artist,
                        std::time::Duration::from_millis(song.duration),
                    )
                    .with_meta(album_name, cover_url, publish_time)
                    .with_audio_url(song.audio_url.clone())
                })
                .collect(),
            albums: raw.albums,
            artists: raw.artists,
            playlists: raw.playlists,
            users: raw.users,
            song_count: raw.song_count,
            album_count: raw.album_count,
            artist_count: raw.artist_count,
            playlist_count: raw.playlist_count,
            user_count: raw.user_count,
            has_more: raw.has_more,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct SearchResponse {
    pub result: RawSearchResult,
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
    #[serde(default)]
    pub id: Option<u64>,
    #[serde(default)]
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

/// `login` 请求（邮箱 + 密码）。SDK 会对密码做 MD5。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmailLoginRequest {
    email: String,
    password: String,
}

impl EmailLoginRequest {
    pub fn new(email: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            email: email.into(),
            password: password.into(),
        }
    }
}

impl From<&EmailLoginRequest> for Query {
    fn from(request: &EmailLoginRequest) -> Self {
        Query::new()
            .param("email", &request.email)
            .param("password", &request.password)
    }
}

/// `login_cellphone` 请求（手机号 + 密码或验证码）。
///
/// 验证码优先：传入 `captcha` 时 SDK 会忽略 `password`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhoneLoginRequest {
    phone: String,
    password: Option<String>,
    captcha: Option<String>,
    countrycode: String,
}

impl PhoneLoginRequest {
    pub fn with_password(phone: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            phone: phone.into(),
            password: Some(password.into()),
            captcha: None,
            countrycode: "86".to_string(),
        }
    }

    pub fn with_captcha(phone: impl Into<String>, captcha: impl Into<String>) -> Self {
        Self {
            phone: phone.into(),
            password: None,
            captcha: Some(captcha.into()),
            countrycode: "86".to_string(),
        }
    }

    pub fn with_countrycode(mut self, countrycode: impl Into<String>) -> Self {
        self.countrycode = countrycode.into();
        self
    }
}

impl From<&PhoneLoginRequest> for Query {
    fn from(request: &PhoneLoginRequest) -> Self {
        let mut query = Query::new()
            .param("phone", &request.phone)
            .param("countrycode", &request.countrycode);
        if let Some(password) = &request.password {
            query = query.param("password", password);
        }
        if let Some(captcha) = &request.captcha {
            query = query.param("captcha", captcha);
        }
        query
    }
}

/// `captcha_sent` 请求（手机号）。默认区号 86。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptchaSentRequest {
    phone: String,
    ctcode: String,
}

impl CaptchaSentRequest {
    pub fn new(phone: impl Into<String>) -> Self {
        Self {
            phone: phone.into(),
            ctcode: "86".to_string(),
        }
    }

    pub fn with_ctcode(mut self, ctcode: impl Into<String>) -> Self {
        self.ctcode = ctcode.into();
        self
    }
}

impl From<&CaptchaSentRequest> for Query {
    fn from(request: &CaptchaSentRequest) -> Self {
        Query::new()
            .param("phone", &request.phone)
            .param("ctcode", &request.ctcode)
    }
}

/// `login_refresh` 请求（无参数）。二维码登录的 cookie 不支持刷新。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RefreshLoginRequest;

impl From<&RefreshLoginRequest> for Query {
    fn from(_: &RefreshLoginRequest) -> Self {
        Query::new()
    }
}

/// `logout` 请求（无参数）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LogoutRequest;

impl From<&LogoutRequest> for Query {
    fn from(_: &LogoutRequest) -> Self {
        Query::new()
    }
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
        Query::new()
            .param("key", &request.key)
            .param("qrimg", "true")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn email_login_query_uses_plain_password() {
        let query = Query::from(&EmailLoginRequest::new("me@163.com", "secret"));
        assert_eq!(query.get("email"), Some("me@163.com"));
        assert_eq!(query.get("password"), Some("secret"));
        assert_eq!(query.params.len(), 2);
    }

    #[test]
    fn phone_login_query_uses_password_or_captcha() {
        let query = Query::from(&PhoneLoginRequest::with_password("13800000000", "secret"));
        assert_eq!(query.get("phone"), Some("13800000000"));
        assert_eq!(query.get("password"), Some("secret"));
        assert_eq!(query.get("countrycode"), Some("86"));
        assert_eq!(query.get("captcha"), None);

        let query = Query::from(&PhoneLoginRequest::with_captcha("13800000000", "1234"));
        assert_eq!(query.get("captcha"), Some("1234"));
        assert_eq!(query.get("password"), None);
        assert_eq!(query.get("phone"), Some("13800000000"));
    }

    #[test]
    fn phone_login_query_accepts_custom_countrycode() {
        let request =
            PhoneLoginRequest::with_password("+12025550123", "secret").with_countrycode("1");
        let query = Query::from(&request);
        assert_eq!(query.get("countrycode"), Some("1"));
        assert_eq!(query.get("phone"), Some("+12025550123"));
    }

    #[test]
    fn captcha_sent_query_defaults_to_china() {
        let query = Query::from(&CaptchaSentRequest::new("13800000000"));
        assert_eq!(query.get("phone"), Some("13800000000"));
        assert_eq!(query.get("ctcode"), Some("86"));

        let query = Query::from(&CaptchaSentRequest::new("13800000000").with_ctcode("1"));
        assert_eq!(query.get("ctcode"), Some("1"));
    }

    #[test]
    fn logout_query_is_empty() {
        let query = Query::from(&LogoutRequest);
        assert!(query.params.is_empty());
    }

    #[test]
    fn refresh_query_is_empty() {
        let query = Query::from(&RefreshLoginRequest);
        assert!(query.params.is_empty());
    }

    #[test]
    fn qr_create_query_asks_for_qrimg() {
        let query = Query::from(&QrCreateRequest::new("qr-key"));
        assert_eq!(query.get("key"), Some("qr-key"));
        assert_eq!(query.get("qrimg"), Some("true"));
    }
}
