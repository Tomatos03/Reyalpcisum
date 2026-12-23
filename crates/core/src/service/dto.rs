//! 已接入接口的请求/响应结构。
//!
//! 请求类型负责构造 SDK 的 `Query`；响应类型只描述本项目实际使用的字段。
//! 其余字段由 `serde` 忽略，避免把不稳定的完整接口结构写死。

use ncm_api_rs::Query;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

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

    /// 供服务层按请求类型选择响应解析结构。
    pub(super) fn kind(&self) -> SearchType {
        self.kind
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

    /// 供服务层缓存筛选缺失 ID；不改变请求参数构成。
    pub(super) fn ids(&self) -> &[u64] {
        &self.ids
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

/// 播放音质等级，对应 `/song/url/v1` 的 `level` 参数。
///
/// 从低到高排列；默认「极高」在非会员下也能获得较好质量，需要 VIP 的音质
/// 由网易云自动降级或返回试听片段。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioQuality {
    Standard,
    Higher,
    #[default]
    Exhigh,
    Lossless,
    Hires,
    Jyeffect,
    Sky,
    Dolby,
    Jymaster,
}

/// 设置页下拉顺序，与 `AudioQuality` 的音质高低一致。
pub const AUDIO_QUALITIES: [AudioQuality; 9] = [
    AudioQuality::Standard,
    AudioQuality::Higher,
    AudioQuality::Exhigh,
    AudioQuality::Lossless,
    AudioQuality::Hires,
    AudioQuality::Jyeffect,
    AudioQuality::Sky,
    AudioQuality::Dolby,
    AudioQuality::Jymaster,
];

impl AudioQuality {
    /// `/song/url/v1` 的 `level` 值，同时作为持久化编码。
    pub fn level(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Higher => "higher",
            Self::Exhigh => "exhigh",
            Self::Lossless => "lossless",
            Self::Hires => "hires",
            Self::Jyeffect => "jyeffect",
            Self::Sky => "sky",
            Self::Dolby => "dolby",
            Self::Jymaster => "jymaster",
        }
    }

    pub fn from_level(value: &str) -> Self {
        match value {
            "standard" => Self::Standard,
            "higher" => Self::Higher,
            "exhigh" => Self::Exhigh,
            "lossless" => Self::Lossless,
            "hires" => Self::Hires,
            "jyeffect" => Self::Jyeffect,
            "sky" => Self::Sky,
            "dolby" => Self::Dolby,
            "jymaster" => Self::Jymaster,
            _ => Self::default(),
        }
    }

    /// 在 `AUDIO_QUALITIES` 中的下标，供设置页选择控件使用。
    pub fn index(self) -> usize {
        AUDIO_QUALITIES
            .iter()
            .position(|quality| *quality == self)
            .unwrap_or(2)
    }

    pub fn from_index(index: usize) -> Self {
        AUDIO_QUALITIES.get(index).copied().unwrap_or_default()
    }
}

/// `song_url` 请求；实际走新版接口，用音质等级而非码率。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SongUrlRequest {
    id: u64,
    quality: AudioQuality,
}

impl SongUrlRequest {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            quality: AudioQuality::default(),
        }
    }

    pub fn with_quality(mut self, quality: AudioQuality) -> Self {
        self.quality = quality;
        self
    }

    pub fn id(&self) -> u64 {
        self.id
    }
}

impl From<&SongUrlRequest> for Query {
    fn from(request: &SongUrlRequest) -> Self {
        Query::new()
            .param("id", &request.id.to_string())
            .param("level", request.quality.level())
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

    /// 供服务层构造缓存键。
    pub(super) fn id(&self) -> u64 {
        self.id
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
    /// 批量播放地址响应是否只是试听片段，不从 JSON 响应解析。
    #[serde(skip)]
    pub audio_trial: bool,
}

/// 歌曲/搜索结果中的歌手信息。
#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct Artist {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub name: String,
    #[serde(default, rename = "picUrl")]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub followed: bool,
    /// 头像的备选来源；归一化时仅当 `picUrl` 缺失才使用。
    #[serde(default, rename = "img1v1Url")]
    pub(crate) img1v1_url: Option<String>,
}

impl Artist {
    /// 头像字段可能只出现其中一个；统一收敛到 `avatar_url`，优先 `picUrl`。
    fn normalize_avatar(&mut self) {
        if self.avatar_url.as_deref().is_none_or(str::is_empty) {
            self.avatar_url = self.img1v1_url.take();
        }
    }
}

/// 搜索结果中的专辑摘要。
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct SearchAlbum {
    pub id: u64,
    pub name: String,
    pub artist: Artist,
    pub cover_url: Option<String>,
    /// 曲目数；`0` 表示接口未提供，不代表专辑为空。
    pub track_count: u64,
}

impl<'de> Deserialize<'de> for SearchAlbum {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        // 三个字段可能同时出现；用原始值中转，避免 serde alias 把它们
        // 映射到同一字段时直接报 duplicate field，导致整个搜索响应失败。
        #[derive(Deserialize)]
        struct RawSearchAlbum {
            #[serde(default)]
            id: u64,
            #[serde(default)]
            name: String,
            #[serde(default)]
            artist: Artist,
            #[serde(default, rename = "picUrl")]
            cover_url: Option<String>,
            #[serde(default, rename = "picId")]
            pic_id: Option<Value>,
            #[serde(default, rename = "songCount")]
            song_count: Option<Value>,
            #[serde(default)]
            size: Option<Value>,
            #[serde(default, rename = "trackCount")]
            track_count: Option<Value>,
        }

        let raw = RawSearchAlbum::deserialize(deserializer)?;
        let track_count = raw
            .song_count
            .as_ref()
            .and_then(value_u64)
            .or_else(|| raw.size.as_ref().and_then(value_u64))
            .or_else(|| raw.track_count.as_ref().and_then(value_u64))
            .unwrap_or_default();
        let cover_url = raw.cover_url.filter(|url| !url.is_empty()).or_else(|| {
            raw.pic_id
                .as_ref()
                .and_then(value_u64)
                .map(|id| format!("https://p3.music.126.net/{id}.jpg"))
        });

        Ok(Self {
            id: raw.id,
            name: raw.name,
            artist: raw.artist,
            cover_url,
            track_count,
        })
    }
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

/// 网易云的数值字段在部分响应里是字符串；统一容错成 `u64`。
fn value_u64(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

fn deserialize_u64_or_string<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    Ok(value_u64(&value).unwrap_or_default())
}

/// `/api/tag/list/get` 的曲风标签：只保留列表与请求都需要的两个字段。
#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct StyleTag {
    #[serde(
        default,
        rename = "tagId",
        alias = "id",
        deserialize_with = "deserialize_u64_or_string"
    )]
    pub tag_id: u64,
    #[serde(default, rename = "tagName", alias = "name")]
    pub name: String,
}

/// 曲风列表响应；`data` 缺失时按空列表处理。
#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct StyleListResponse {
    #[serde(default)]
    pub data: Vec<StyleTag>,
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
    #[serde(default)]
    pub followed: bool,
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
    /// 各分类命中总数；综合搜索没有总数字段，填本次已加载条数。
    pub song_count: u64,
    pub album_count: u64,
    pub artist_count: u64,
    pub playlist_count: u64,
    pub user_count: u64,
    /// 各分类是否还有下一页；单分类响应只有本次请求的分类有值。
    pub song_has_more: Option<bool>,
    pub album_has_more: Option<bool>,
    pub artist_has_more: Option<bool>,
    pub playlist_has_more: Option<bool>,
    pub user_has_more: Option<bool>,
}

impl RawSearchResult {
    /// 单分类响应只有顶层 `hasMore`，映射到本次请求的分类，其余分类留空。
    pub fn into_search_result(self, kind: SearchType) -> SearchResult {
        let has_more = self.has_more;
        let (song_has_more, album_has_more, artist_has_more, playlist_has_more, user_has_more) =
            match kind {
                SearchType::Single => (has_more, None, None, None, None),
                SearchType::Album => (None, has_more, None, None, None),
                SearchType::Artist => (None, None, has_more, None, None),
                SearchType::Playlist => (None, None, None, has_more, None),
                SearchType::User => (None, None, None, None, has_more),
                _ => (None, None, None, None, None),
            };
        SearchResult {
            songs: convert_search_songs(self.songs),
            albums: self.albums,
            artists: convert_search_artists(self.artists),
            playlists: self.playlists,
            users: self.users,
            song_count: self.song_count,
            album_count: self.album_count,
            artist_count: self.artist_count,
            playlist_count: self.playlist_count,
            user_count: self.user_count,
            song_has_more,
            album_has_more,
            artist_has_more,
            playlist_has_more,
            user_has_more,
        }
    }
}

fn convert_search_songs(songs: Vec<SearchSong>) -> Vec<Song> {
    songs
        .into_iter()
        .map(|mut song| {
            let first_artist = song.artists.first();
            let artist = first_artist
                .map(|artist| artist.name.as_str())
                .unwrap_or("未知歌手")
                .to_string();
            let artist_id = first_artist.map(|artist| artist.id).filter(|id| *id != 0);
            let album = song.album.take();
            let publish_time = song
                .publish_time
                .or_else(|| album.as_ref().and_then(|album| album.publish_time));
            let cover_url = album
                .as_ref()
                .and_then(|album| album.pic_url.clone())
                .filter(|url| !url.is_empty())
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
            .with_artist_id(artist_id)
            .with_meta(album_name, cover_url, publish_time)
            .with_audio_url(song.audio_url.clone(), song.audio_trial)
        })
        .collect()
}

fn convert_search_artists(artists: Vec<Artist>) -> Vec<Artist> {
    artists
        .into_iter()
        .map(|mut artist| {
            artist.normalize_avatar();
            artist
        })
        .collect()
}

/// 综合搜索响应中单个分类的区块。
#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct ComprehensiveSongSection {
    #[serde(default)]
    pub songs: Vec<SearchSong>,
    #[serde(default)]
    pub more: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct ComprehensiveAlbumSection {
    #[serde(default)]
    pub albums: Vec<SearchAlbum>,
    #[serde(default)]
    pub more: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct ComprehensiveArtistSection {
    #[serde(default)]
    pub artists: Vec<Artist>,
    #[serde(default)]
    pub more: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct ComprehensivePlaylistSection {
    #[serde(default, rename = "playLists")]
    pub play_lists: Vec<SearchPlaylist>,
    #[serde(default)]
    pub more: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct ComprehensiveUserSection {
    #[serde(default)]
    pub users: Vec<SearchUser>,
    #[serde(default)]
    pub more: bool,
}

/// 综合搜索 `result`：各分类列表与自己独立的 `more`，没有总数与顶层 `hasMore`。
#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct ComprehensiveSearchResult {
    #[serde(default)]
    pub song: Option<ComprehensiveSongSection>,
    #[serde(default)]
    pub album: Option<ComprehensiveAlbumSection>,
    #[serde(default)]
    pub artist: Option<ComprehensiveArtistSection>,
    #[serde(default, rename = "playList")]
    pub play_list: Option<ComprehensivePlaylistSection>,
    #[serde(default)]
    pub user: Option<ComprehensiveUserSection>,
}

impl From<ComprehensiveSearchResult> for SearchResult {
    fn from(raw: ComprehensiveSearchResult) -> Self {
        let ComprehensiveSongSection {
            songs,
            more: song_more,
        } = raw.song.unwrap_or_default();
        let ComprehensiveAlbumSection {
            albums,
            more: album_more,
        } = raw.album.unwrap_or_default();
        let ComprehensiveArtistSection {
            artists,
            more: artist_more,
        } = raw.artist.unwrap_or_default();
        let ComprehensivePlaylistSection {
            play_lists: playlists,
            more: playlist_more,
        } = raw.play_list.unwrap_or_default();
        let ComprehensiveUserSection {
            users,
            more: user_more,
        } = raw.user.unwrap_or_default();
        let songs = convert_search_songs(songs);
        let artists = convert_search_artists(artists);
        Self {
            song_count: songs.len() as u64,
            album_count: albums.len() as u64,
            artist_count: artists.len() as u64,
            playlist_count: playlists.len() as u64,
            user_count: users.len() as u64,
            songs,
            albums,
            artists,
            playlists,
            users,
            song_has_more: Some(song_more),
            album_has_more: Some(album_more),
            artist_has_more: Some(artist_more),
            playlist_has_more: Some(playlist_more),
            user_has_more: Some(user_more),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct ComprehensiveSearchResponse {
    #[serde(default)]
    pub result: ComprehensiveSearchResult,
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

    /// 供服务层构造缓存键与批量请求。
    pub(super) fn id(&self) -> u64 {
        self.id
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

#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct FreeTrialInfo {
    #[serde(default)]
    pub start: u64,
    #[serde(default)]
    pub end: u64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct FreeTrialPrivilege {
    #[serde(default, rename = "listenType")]
    pub listen_type: Option<i64>,
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct SongUrlData {
    #[serde(default)]
    pub id: Option<u64>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default, rename = "freeTrialInfo")]
    pub free_trial_info: Option<FreeTrialInfo>,
    #[serde(default, rename = "freeTrialPrivilege")]
    pub free_trial_privilege: Option<FreeTrialPrivilege>,
}

impl SongUrlData {
    /// 当前账号实际拿到的是否为试听片段。
    ///
    /// `freeTrialInfo` 非空且区间有效是主信号；部分响应只给
    /// `freeTrialPrivilege.listenType == 1`，因此两者取或。
    pub fn is_trial(&self) -> bool {
        self.free_trial_info
            .as_ref()
            .is_some_and(|info| info.end > info.start)
            || self
                .free_trial_privilege
                .as_ref()
                .is_some_and(|privilege| privilege.listen_type == Some(1))
    }

    /// 归一化播放地址；缺失、空白 URL 视为不可播放。
    pub fn resolved(&self) -> Option<ResolvedSongUrl> {
        let url = self.url.as_deref()?.trim();
        if url.is_empty() {
            return None;
        }
        Some(ResolvedSongUrl {
            url: url.to_string(),
            trial: self.is_trial(),
        })
    }
}

/// 已解析的播放地址与试听标记；UI 已持有地址时一并传给控制器，避免漏判。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedSongUrl {
    pub url: String,
    pub trial: bool,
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
    #[serde(default)]
    pub yrc: Option<Lrc>,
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

/// 歌单创建者与最近收藏者共用同一份用户摘要。
#[derive(Clone, Debug, Default, Deserialize)]
#[non_exhaustive]
pub struct PlaylistUser {
    #[serde(default, rename = "userId")]
    pub id: u64,
    #[serde(default)]
    pub nickname: String,
    #[serde(default, rename = "avatarUrl")]
    pub avatar_url: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[non_exhaustive]
pub struct PlaylistDetail {
    pub id: u64,
    pub name: String,
    #[serde(default, rename = "trackIds")]
    pub track_ids: Vec<TrackId>,
    #[serde(default, rename = "coverImgUrl")]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub creator: Option<PlaylistUser>,
    #[serde(default)]
    pub subscribers: Vec<PlaylistUser>,
    #[serde(default, rename = "playCount")]
    pub play_count: u64,
    #[serde(default, rename = "subscribedCount")]
    pub subscribed_count: u64,
    #[serde(default, rename = "subscribed")]
    pub subscribed: bool,
    #[serde(default, rename = "commentCount")]
    pub comment_count: u64,
    #[serde(default, rename = "shareCount")]
    pub share_count: u64,
    #[serde(default, rename = "trackCount")]
    pub track_count: u64,
    #[serde(default, rename = "createTime")]
    pub create_time: u64,
    #[serde(default, rename = "updateTime")]
    pub update_time: u64,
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
    fn audio_quality_round_trips_and_defaults_to_exhigh() {
        for quality in AUDIO_QUALITIES {
            assert_eq!(AudioQuality::from_level(quality.level()), quality);
            assert_eq!(AudioQuality::from_index(quality.index()), quality);
        }
        assert_eq!(AudioQuality::default(), AudioQuality::Exhigh);
        assert_eq!(AudioQuality::from_level("unknown"), AudioQuality::Exhigh);
    }

    #[test]
    fn song_url_request_sends_level_instead_of_bitrate() {
        let query = Query::from(&SongUrlRequest::new(42).with_quality(AudioQuality::Lossless));
        assert_eq!(query.get("id"), Some("42"));
        assert_eq!(query.get("level"), Some("lossless"));
        assert_eq!(query.get("br"), None);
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

    #[test]
    fn search_album_reads_song_count() {
        let album: SearchAlbum =
            serde_json::from_str(r#"{"id":1,"name":"Blonde","songCount":17}"#).unwrap();
        assert_eq!(album.track_count, 17);
    }

    #[test]
    fn search_album_track_count_falls_back_to_size() {
        let album: SearchAlbum =
            serde_json::from_str(r#"{"id":1,"name":"Blonde","size":12}"#).unwrap();
        assert_eq!(album.track_count, 12);
    }

    #[test]
    fn search_album_track_count_accepts_numeric_string() {
        let album: SearchAlbum =
            serde_json::from_str(r#"{"id":1,"name":"Blonde","songCount":"9"}"#).unwrap();
        assert_eq!(album.track_count, 9);
    }

    #[test]
    fn search_album_derives_cover_from_pic_id_when_pic_url_empty() {
        let album: SearchAlbum = serde_json::from_str(
            r#"{"id":1,"name":"Blonde","picUrl":"","picId":109951171358444757}"#,
        )
        .unwrap();
        assert_eq!(
            album.cover_url.as_deref(),
            Some("https://p3.music.126.net/109951171358444757.jpg")
        );
        let kept: SearchAlbum =
            serde_json::from_str(r#"{"id":1,"name":"Blonde","picUrl":"https://cover","picId":1}"#)
                .unwrap();
        assert_eq!(kept.cover_url.as_deref(), Some("https://cover"));
    }

    #[test]
    fn search_album_prefers_song_count_when_multiple_keys_exist() {
        let album: SearchAlbum = serde_json::from_str(
            r#"{"id":1,"name":"Blonde","songCount":17,"size":12,"trackCount":9}"#,
        )
        .unwrap();
        assert_eq!(album.track_count, 17);
    }

    fn search_result(json: &str) -> SearchResult {
        let response: SearchResponse = serde_json::from_str(json).unwrap();
        response.result.into_search_result(SearchType::Single)
    }

    fn comprehensive_search_result(json: &str) -> SearchResult {
        let response: ComprehensiveSearchResponse = serde_json::from_str(json).unwrap();
        response.result.into()
    }

    #[test]
    fn single_category_has_more_maps_to_requested_category() {
        let response: SearchResponse =
            serde_json::from_str(r#"{"result":{"songCount":336,"hasMore":true}}"#).unwrap();
        let songs = response.result.into_search_result(SearchType::Single);
        assert_eq!(songs.song_count, 336);
        assert_eq!(songs.song_has_more, Some(true));
        assert_eq!(songs.album_has_more, None);
        assert_eq!(songs.artist_has_more, None);
        assert_eq!(songs.playlist_has_more, None);
        assert_eq!(songs.user_has_more, None);

        let response: SearchResponse =
            serde_json::from_str(r#"{"result":{"albumCount":40,"hasMore":false}}"#).unwrap();
        let albums = response.result.into_search_result(SearchType::Album);
        assert_eq!(albums.album_count, 40);
        assert_eq!(albums.song_has_more, None);
        assert_eq!(albums.album_has_more, Some(false));

        let response: SearchResponse =
            serde_json::from_str(r#"{"result":{"userprofileCount":9}}"#).unwrap();
        let users = response.result.into_search_result(SearchType::User);
        assert_eq!(users.user_count, 9);
        assert_eq!(users.user_has_more, None);
    }

    #[test]
    fn comprehensive_search_maps_sections_more_and_loaded_counts() {
        let result = comprehensive_search_result(
            r#"{
                "code": 200,
                "result": {
                    "order": ["song", "playList", "artist", "album", "sim_query", "user"],
                    "song": {
                        "more": true,
                        "songs": [{
                            "id": 1888354230,
                            "name": "默 (Live)",
                            "ar": [{"id": 4292, "name": "李荣浩"}],
                            "al": {"id": 135010288, "name": "2021中国好声音 第1期", "picUrl": "", "pic": 109951166537300832},
                            "dt": 133290,
                            "publishTime": 1627574400000
                        }]
                    },
                    "album": {
                        "more": true,
                        "albums": [{
                            "id": 18909,
                            "name": "Partners 拍档",
                            "picUrl": "",
                            "picId": 109951171358444757,
                            "artist": {"id": 6452, "name": "周杰伦"},
                            "size": 13,
                            "publishTime": 1019750400000
                        }]
                    },
                    "artist": {
                        "more": true,
                        "artists": [{"id": 6452, "name": "周杰伦", "picUrl": "", "img1v1Url": "https://p2/img1.jpg", "followed": false}]
                    },
                    "playList": {
                        "more": true,
                        "playLists": [{
                            "id": 6792103822,
                            "name": "周杰伦-Jay 『网易云精选』",
                            "coverImgUrl": "",
                            "trackCount": 146,
                            "playCount": 35932328
                        }]
                    },
                    "user": {
                        "more": true,
                        "users": [{"userId": 639943, "nickname": "周杰伦-", "avatarUrl": "", "followed": false}]
                    },
                    "sim_query": {"more": false, "sim_querys": [{"keyword": "林俊杰"}]},
                    "rec_query": []
                }
            }"#,
        );
        assert_eq!(result.songs[0].id(), 1888354230);
        assert_eq!(result.songs[0].title(), "默 (Live)");
        assert_eq!(result.songs[0].artist(), "李荣浩");
        assert_eq!(result.songs[0].artist_id(), Some(4292));
        assert_eq!(result.albums[0].id, 18909);
        assert_eq!(result.albums[0].artist.name, "周杰伦");
        assert_eq!(result.albums[0].track_count, 13);
        assert_eq!(
            result.artists[0].avatar_url.as_deref(),
            Some("https://p2/img1.jpg")
        );
        assert_eq!(result.playlists[0].id, 6792103822);
        assert_eq!(result.playlists[0].track_count, 146);
        assert_eq!(result.users[0].uid, 639943);
        assert_eq!(result.song_count, 1);
        assert_eq!(result.album_count, 1);
        assert_eq!(result.artist_count, 1);
        assert_eq!(result.playlist_count, 1);
        assert_eq!(result.user_count, 1);
        assert_eq!(result.song_has_more, Some(true));
        assert_eq!(result.album_has_more, Some(true));
        assert_eq!(result.artist_has_more, Some(true));
        assert_eq!(result.playlist_has_more, Some(true));
        assert_eq!(result.user_has_more, Some(true));
    }

    #[test]
    fn comprehensive_search_defaults_missing_sections_and_more() {
        let result = comprehensive_search_result(
            r#"{"code":200,"result":{"song":{"songs":[{"id":1,"name":"晴天"}]}}}"#,
        );
        assert_eq!(result.song_count, 1);
        assert_eq!(result.song_has_more, Some(false));
        assert_eq!(result.album_count, 0);
        assert_eq!(result.album_has_more, Some(false));
        assert!(result.albums.is_empty());
        assert!(result.artists.is_empty());
        assert_eq!(result.playlist_count, 0);
        assert_eq!(result.playlist_has_more, Some(false));
        assert_eq!(result.user_count, 0);
        assert_eq!(result.user_has_more, Some(false));

        let empty = comprehensive_search_result(r#"{"code":200}"#);
        assert_eq!(empty.song_count, 0);
        assert_eq!(empty.song_has_more, Some(false));
        assert!(empty.songs.is_empty());

        let nulls = comprehensive_search_result(
            r#"{"code":200,"result":{"song":null,"album":null,"playList":null,"user":null}}"#,
        );
        assert_eq!(nulls.song_count, 0);
        assert_eq!(nulls.song_has_more, Some(false));
        assert!(nulls.albums.is_empty());
        assert!(nulls.playlists.is_empty());
        assert!(nulls.users.is_empty());
    }

    #[test]
    fn comprehensive_search_requires_exact_playlist_keys() {
        let result = comprehensive_search_result(
            r#"{"result":{"playList":{"more":true,"playlists":[{"id":1}]}}}"#,
        );
        assert!(result.playlists.is_empty());
        assert_eq!(result.playlist_has_more, Some(true));
    }

    #[test]
    fn artist_search_prefers_pic_url_over_img1v1_url() {
        let result = search_result(
            r#"{"result":{"artists":[{"id":6452,"name":"周杰伦","picUrl":"https://p1/pic.jpg","img1v1Url":"https://p2/img1.jpg"}]}}"#,
        );
        assert_eq!(
            result.artists[0].avatar_url.as_deref(),
            Some("https://p1/pic.jpg")
        );
    }

    #[test]
    fn artist_search_falls_back_to_img1v1_url() {
        let result = search_result(
            r#"{"result":{"artists":[{"id":6452,"name":"周杰伦","img1v1Url":"https://p2/img1.jpg"}]}}"#,
        );
        assert_eq!(
            result.artists[0].avatar_url.as_deref(),
            Some("https://p2/img1.jpg")
        );
    }

    #[test]
    fn artist_search_treats_empty_pic_url_as_missing() {
        let result = search_result(
            r#"{"result":{"artists":[{"id":6452,"name":"周杰伦","picUrl":"","img1v1Url":"https://p2/img1.jpg"}]}}"#,
        );
        assert_eq!(
            result.artists[0].avatar_url.as_deref(),
            Some("https://p2/img1.jpg")
        );
    }

    #[test]
    fn artist_followed_defaults_to_false_and_parses_when_present() {
        let result = search_result(
            r#"{"result":{"artists":[{"id":1,"name":"A"},{"id":2,"name":"B","followed":true}]}}"#,
        );
        assert!(!result.artists[0].followed);
        assert!(result.artists[1].followed);
    }

    #[test]
    fn search_user_followed_defaults_to_false_and_parses_when_present() {
        let result = search_result(
            r#"{"result":{"users":[{"userId":1,"nickname":"a"},{"userId":2,"nickname":"b","followed":true}]}}"#,
        );
        assert!(!result.users[0].followed);
        assert!(result.users[1].followed);
    }

    #[test]
    fn song_url_data_detects_free_trial_info() {
        let data: SongUrlData = serde_json::from_str(
            r#"{"id":1,"url":"https://example.invalid/a.mp3","freeTrialInfo":{"start":0,"end":30}}"#,
        )
        .unwrap();
        assert!(data.is_trial());
    }

    #[test]
    fn song_url_data_detects_listen_type() {
        let data: SongUrlData = serde_json::from_str(
            r#"{"id":1,"url":"https://example.invalid/a.mp3","freeTrialPrivilege":{"listenType":1}}"#,
        )
        .unwrap();
        assert!(data.is_trial());
    }

    #[test]
    fn song_url_data_ignores_normal_privilege_object() {
        let data: SongUrlData = serde_json::from_str(
            r#"{"id":1,"url":"https://example.invalid/a.mp3","freeTrialInfo":null,"freeTrialPrivilege":{"listenType":null,"cannotListenReason":null}}"#,
        )
        .unwrap();
        assert!(!data.is_trial());
    }

    #[test]
    fn song_url_data_without_url_is_not_trial() {
        let data: SongUrlData =
            serde_json::from_str(r#"{"id":1,"url":null,"freeTrialInfo":null}"#).unwrap();
        assert!(!data.is_trial());
        assert!(data.resolved().is_none());
    }

    #[test]
    fn song_url_data_resolves_trimmed_url_and_trial_flag() {
        let data: SongUrlData = serde_json::from_str(
            r#"{"id":1,"url":"  https://example.invalid/a.mp3  ","freeTrialInfo":{"start":0,"end":30}}"#,
        )
        .unwrap();
        let resolved = data.resolved().unwrap();
        assert_eq!(resolved.url, "https://example.invalid/a.mp3");
        assert!(resolved.trial);

        let blank: SongUrlData = serde_json::from_str(r#"{"id":1,"url":"   "}"#).unwrap();
        assert!(blank.resolved().is_none());
    }

    #[test]
    fn playlist_detail_keeps_header_metadata() {
        let response: PlaylistDetailResponse = serde_json::from_str(
            r#"{
                "playlist": {
                    "id": 24381616,
                    "name": "binaryify喜欢的音乐",
                    "coverImgUrl": "https://cover",
                    "description": "描述",
                    "tags": ["欧美"],
                    "playCount": 23497,
                    "subscribedCount": 13,
                    "commentCount": 0,
                    "shareCount": 6,
                    "trackCount": 1276,
                    "createTime": 1407747901072,
                    "updateTime": 1796174564867,
                    "creator": {"userId": 32953014, "nickname": "binaryify", "avatarUrl": "https://avatar"},
                    "subscribers": [{"userId": 131758421, "nickname": "大唐江流儿"}],
                    "trackIds": [{"id": 2755668811}]
                }
            }"#,
        )
        .unwrap();
        let playlist = response.playlist;
        assert_eq!(playlist.cover_url.as_deref(), Some("https://cover"));
        assert_eq!(playlist.description.as_deref(), Some("描述"));
        assert_eq!(playlist.tags, ["欧美"]);
        assert_eq!(playlist.play_count, 23497);
        assert_eq!(playlist.subscribed_count, 13);
        assert_eq!(playlist.track_count, 1276);
        assert_eq!(playlist.create_time, 1407747901072);
        assert_eq!(playlist.update_time, 1796174564867);
        let creator = playlist.creator.unwrap();
        assert_eq!(creator.id, 32953014);
        assert_eq!(creator.nickname, "binaryify");
        assert_eq!(creator.avatar_url.as_deref(), Some("https://avatar"));
        assert_eq!(playlist.subscribers[0].nickname, "大唐江流儿");
        assert_eq!(playlist.track_ids[0].id, 2755668811);
    }
}
