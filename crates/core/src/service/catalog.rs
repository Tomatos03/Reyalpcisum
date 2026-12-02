//! UI 展示所需的服务能力：登录态、用户资料、歌单、专辑、推荐与足迹。
//!
//! 沿用 `MusicService` 的客户端与 cookie；设计与 `music.rs` 一样只返回领域类型，
//! SDK 的 JSON 形状由这里按需解析，不向 UI 泄漏。

use std::time::Duration;

use ncm_api_rs::Query;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::library::model::Song;

use super::dto::{PlaylistDetailRequest, SearchSong, SongDetailsRequest, StyleListResponse};
use super::music::{check_response, decode, query_from, MusicService, ServiceError};

/// 用户资料：设置页与标题栏头像使用，同时作为本地缓存的最小字段。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserProfile {
    pub uid: u64,
    pub nickname: String,
    pub avatar_url: String,
}

/// 列表页中的歌单摘要。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogPlaylist {
    pub id: u64,
    pub name: String,
    pub cover_url: String,
    pub track_count: u64,
    /// 精品歌单分页参数 `before` 取上一页最后一条的 `updateTime`；其他接口可能为 0。
    pub update_time: u64,
    /// 服务端用 `specialType == 5` 标记「我喜欢的音乐」。
    pub is_liked: bool,
}

/// 分页接口结果：`next_cursor` 是服务端游标或偏移量，`has_more` 用于判断末页。
#[derive(Clone, Debug)]
pub struct CatalogPage<T> {
    pub items: Vec<T>,
    pub next_cursor: u64,
    pub has_more: bool,
}

/// 列表页中的专辑摘要。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogAlbum {
    pub id: u64,
    pub name: String,
    pub artist: String,
    pub cover_url: String,
    /// 曲目数；`0` 表示接口未提供，不代表专辑为空。
    pub track_count: u64,
}

/// 用户 ID 请求，用于 `user_detail` / `user_playlist` / `likelist` / `user_record`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserRequest {
    uid: u64,
}

impl UserRequest {
    pub fn new(uid: u64) -> Self {
        Self { uid }
    }
}

impl From<&UserRequest> for Query {
    fn from(request: &UserRequest) -> Self {
        Query::new().param("uid", &request.uid.to_string())
    }
}

/// 带分页的用户歌单请求。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserPlaylistRequest {
    uid: u64,
    limit: u32,
    offset: u32,
}

impl UserPlaylistRequest {
    pub fn new(uid: u64) -> Self {
        Self {
            uid,
            limit: 30,
            offset: 0,
        }
    }

    pub fn with_page(mut self, limit: u32, offset: u32) -> Self {
        self.limit = limit;
        self.offset = offset;
        self
    }
}

impl From<&UserPlaylistRequest> for Query {
    fn from(request: &UserPlaylistRequest) -> Self {
        Query::new()
            .param("uid", &request.uid.to_string())
            .param("limit", &request.limit.to_string())
            .param("offset", &request.offset.to_string())
    }
}

/// 心动模式请求：`id` 是当前歌曲，`pid` 必须是「我喜欢的音乐」歌单。
/// 服务端不接受普通歌单或专辑作为 `pid`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeartbeatRequest {
    seed_song_id: u64,
    favorite_playlist_id: u64,
}

impl HeartbeatRequest {
    pub fn new(seed_song_id: u64, favorite_playlist_id: u64) -> Self {
        Self {
            seed_song_id,
            favorite_playlist_id,
        }
    }
}

impl From<&HeartbeatRequest> for Query {
    fn from(request: &HeartbeatRequest) -> Self {
        Query::new()
            .param("id", &request.seed_song_id.to_string())
            .param("pid", &request.favorite_playlist_id.to_string())
            // SDK 在缺省 count 时只取 1 首；显式要一屏推荐，队列才可连续播放。
            .param("count", &HEARTBEAT_RECOMMENDATION_COUNT.to_string())
    }
}

/// 专辑详情请求；详情接口把曲目放在顶层 `songs`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlbumRequest {
    id: u64,
}

impl AlbumRequest {
    pub fn new(id: u64) -> Self {
        Self { id }
    }
}

impl From<&AlbumRequest> for Query {
    fn from(request: &AlbumRequest) -> Self {
        Query::new().param("id", &request.id.to_string())
    }
}

/// 专辑详情：曲目 ID 与艺人身份之外，还保留详情页头部需要的发行时间、简介与总时长。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AlbumDetail {
    pub name: String,
    pub artist_id: u64,
    pub artist: String,
    pub cover_url: String,
    pub song_ids: Vec<u64>,
    pub publish_time_ms: u64,
    /// 头部元数据只需要年份，服务层从 `publishTime` 换算。
    pub publish_year: Option<i32>,
    pub description: String,
    pub sub_type: String,
    pub duration_secs: u64,
}

/// 专辑动态信息：详情页头部的收藏/评论/分享计数与当前账号的收藏状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AlbumDynamic {
    pub liked: bool,
    pub liked_count: u64,
    pub comment_count: u64,
    pub share_count: u64,
}

/// 获取歌手专辑请求，作为“相似专辑”推荐的数据源。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtistAlbumRequest {
    id: u64,
    limit: u32,
    offset: u32,
}

impl ArtistAlbumRequest {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            limit: 8,
            offset: 0,
        }
    }

    pub fn with_page(mut self, limit: u32, offset: u32) -> Self {
        self.limit = limit;
        self.offset = offset;
        self
    }
}

impl From<&ArtistAlbumRequest> for Query {
    fn from(request: &ArtistAlbumRequest) -> Self {
        Query::new()
            .param("id", &request.id.to_string())
            .param("limit", &request.limit.to_string())
            .param("offset", &request.offset.to_string())
    }
}

/// 分页列表请求，用于已收藏专辑等接口。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRequest {
    limit: u32,
    offset: u32,
}

impl PageRequest {
    pub fn new(limit: u32, offset: u32) -> Self {
        Self { limit, offset }
    }
}

impl From<&PageRequest> for Query {
    fn from(request: &PageRequest) -> Self {
        Query::new()
            .param("limit", &request.limit.to_string())
            .param("offset", &request.offset.to_string())
    }
}

/// 相似歌曲请求；以歌曲 ID 为种子，默认取一屏 20 首。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimiSongRequest {
    id: u64,
    limit: u32,
}

impl SimiSongRequest {
    pub fn new(id: u64) -> Self {
        Self { id, limit: 20 }
    }
}

impl From<&SimiSongRequest> for Query {
    fn from(request: &SimiSongRequest) -> Self {
        Query::new()
            .param("id", &request.id.to_string())
            .param("limit", &request.limit.to_string())
    }
}

/// 单次歌曲详情请求的 ID 上限。
const SONG_DETAILS_BATCH: usize = 50;
/// 心动模式一次生成的推荐数量；`ncm-api-rs` 的缺省值是 1。
const HEARTBEAT_RECOMMENDATION_COUNT: u32 = 20;

impl MusicService {
    /// 当前登录用户；未登录返回 `None`。
    pub async fn login_status(&self) -> Result<Option<UserProfile>, ServiceError> {
        let response = Self::request(self.api().login_status(&Query::new())).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(login_status_profile(&body))
    }

    /// 用户详情；接口返回空资料时返回 `None`。
    pub async fn user_detail(
        &self,
        request: &UserRequest,
    ) -> Result<Option<UserProfile>, ServiceError> {
        let response = Self::request(self.api().user_detail(&query_from(request))).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(profile_from(&body, &["profile"]))
    }

    /// 退出登录：先通知服务端，再清除本地 cookie。
    pub async fn logout(&mut self) -> Result<(), ServiceError> {
        let response = Self::request(self.api().logout(&Query::new())).await?;
        check_response(&response.status, &response.body)?;
        self.clear_cookie()
            .map_err(|error| ServiceError::Request(format!("清除 cookie 失败：{error}")))?;
        Ok(())
    }

    /// 用户创建与收藏的歌单。
    pub async fn user_playlists(
        &self,
        request: &UserPlaylistRequest,
    ) -> Result<Vec<CatalogPlaylist>, ServiceError> {
        let response = Self::request(self.api().user_playlist(&query_from(request))).await?;
        check_response(&response.status, &response.body)?;
        Ok(playlists_from(&decode(response.body)?, &["playlist"]))
    }

    /// 「我喜欢的音乐」歌单 ID；服务端用 `specialType == 5` 标记该歌单。
    /// 没有登录或账号没有该歌单时返回 `None`。
    pub async fn favorite_playlist_id(
        &self,
        request: &UserPlaylistRequest,
    ) -> Result<Option<u64>, ServiceError> {
        let response = Self::request(self.api().user_playlist(&query_from(request))).await?;
        check_response(&response.status, &response.body)?;
        Ok(favorite_playlist_id_from(&decode(response.body)?))
    }

    /// “我喜欢的音乐”歌曲 ID 列表。
    pub async fn liked_song_ids(&self, request: &UserRequest) -> Result<Vec<u64>, ServiceError> {
        let response = Self::request(self.api().likelist(&query_from(request))).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(body
            .get("ids")
            .and_then(Value::as_array)
            .map(|ids| ids.iter().filter_map(Value::as_u64).collect())
            .unwrap_or_default())
    }

    /// 红心歌单的服务端曲目顺序；`likelist` 只决定成员集合与缺项兜底。
    /// 找不到红心歌单或详情失败时回退为 `likelist` 原序，鉴权错误原样上抛。
    pub async fn ordered_liked_song_ids(
        &self,
        request: &UserRequest,
    ) -> Result<Vec<u64>, ServiceError> {
        let liked = self.liked_song_ids(request).await?;
        let playlist_request = UserPlaylistRequest::new(request.uid).with_page(1000, 0);
        let playlist_id = match self.favorite_playlist_id(&playlist_request).await {
            Ok(Some(id)) => id,
            Ok(None) => return Ok(liked),
            Err(error) if is_auth_error(&error) => return Err(error),
            Err(error) => {
                eprintln!("Favorite playlist lookup failed: {error}");
                return Ok(liked);
            }
        };
        let detail = match self
            .playlist_detail(&PlaylistDetailRequest::new(playlist_id))
            .await
        {
            Ok(detail) => detail,
            Err(error) if is_auth_error(&error) => return Err(error),
            Err(error) => {
                eprintln!("Favorite playlist detail failed: {error}");
                return Ok(liked);
            }
        };
        Ok(merge_liked_order(&liked, detail.song_ids()))
    }

    /// 心动模式推荐歌曲：先取服务端返回的歌曲 ID，再复用详情接口转成 `Song`。
    /// `favorite_playlist_id` 只能来自 `favorite_playlist_id`，否则服务端会拒绝。
    pub async fn heartbeat_songs(
        &self,
        seed_song_id: u64,
        favorite_playlist_id: u64,
    ) -> Result<Vec<Song>, ServiceError> {
        let request = HeartbeatRequest::new(seed_song_id, favorite_playlist_id);
        let response =
            Self::request(self.api().playmode_intelligence_list(&query_from(&request))).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let ids = heartbeat_song_ids_from(&body);
        if ids.is_empty() {
            // 返回结构没有文档：空结果时留下原始 JSON，便于用真实登录态核对字段。
            eprintln!("Heartbeat response produced no song ids: {body}");
            return Ok(Vec::new());
        }
        self.songs_by_ids(&ids).await
    }

    /// 按 ID 批量取歌曲详情；收藏列表与歌单只返回 ID，需要先转成可展示的歌曲。
    /// 接口按请求顺序响应，这里仍按传入 ID 排序，缺失的 ID 直接跳过。
    pub async fn songs_by_ids(&self, ids: &[u64]) -> Result<Vec<Song>, ServiceError> {
        let mut songs = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(SONG_DETAILS_BATCH) {
            let request = SongDetailsRequest::new(chunk.to_vec());
            let details = self.song_details(&request).await?;
            songs.extend(details.into_iter().map(song_from_search));
        }
        let mut by_id: std::collections::HashMap<u64, Song> =
            songs.into_iter().map(|song| (song.id(), song)).collect();
        Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
    }

    /// 相似歌曲：返回 `Song` 列表并保持服务端推荐顺序。
    pub async fn similar_songs(
        &self,
        request: &SimiSongRequest,
    ) -> Result<Vec<Song>, ServiceError> {
        let response = Self::request(self.api().simi_song(&query_from(request))).await?;
        check_response(&response.status, &response.body)?;
        Ok(similar_songs_from(&decode(response.body)?))
    }

    /// 最近播放的歌曲，来自 `record_recent_song`；首页只取前几条。
    pub async fn recently_played_songs(&self, limit: u32) -> Result<Vec<Song>, ServiceError> {
        let query = Query::new().param("limit", &limit.to_string());
        let response = Self::request(self.api().record_recent_song(&query)).await?;
        check_response(&response.status, &response.body)?;
        Ok(recent_songs_from(&decode(response.body)?))
    }

    /// 最近播放的歌曲（一周内），来自 `user_record` 的 `weekData`。
    pub async fn recent_songs(
        &self,
        request: &UserRequest,
    ) -> Result<Vec<SearchSong>, ServiceError> {
        let mut query = query_from(request);
        query = query.param("type", "1");
        let response = Self::request(self.api().user_record(&query)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let weekly = body
            .get("weekData")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(decode_songs(&weekly))
    }

    /// 已收藏的专辑，用于专辑页与首页“Albums in your library”。
    pub async fn favorited_albums(
        &self,
        request: &PageRequest,
    ) -> Result<Vec<CatalogAlbum>, ServiceError> {
        let response = Self::request(self.api().album_sublist(&query_from(request))).await?;
        check_response(&response.status, &response.body)?;
        Ok(albums_from(&decode(response.body)?, &["data"]))
    }

    /// 推荐歌单，用于 Discover 页。
    pub async fn recommended_playlists(
        &self,
        request: &PageRequest,
    ) -> Result<Vec<CatalogPlaylist>, ServiceError> {
        let response = Self::request(self.api().personalized(&query_from(request))).await?;
        check_response(&response.status, &response.body)?;
        Ok(playlists_from(&decode(response.body)?, &["result"]))
    }

    /// 每日推荐歌曲，用于 Discover 页的 Hero。
    pub async fn recommended_songs(&self) -> Result<Vec<Song>, ServiceError> {
        let response = Self::request(self.api().recommend_songs(&Query::new())).await?;
        check_response(&response.status, &response.body)?;
        Ok(daily_songs_from(&decode(response.body)?))
    }

    /// 推荐新音乐；游客态的 Discover Hero 使用它，不需要登录。
    pub async fn recommended_new_songs(&self, limit: u32) -> Result<Vec<Song>, ServiceError> {
        let query = Query::new().param("limit", &limit.to_string());
        let response = Self::request(self.api().personalized_newsong(&query)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let items = body
            .get("result")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(decode_songs(&items)
            .into_iter()
            .map(song_from_search)
            .collect())
    }

    /// 曲风列表；返回 `(tagId, tagName)`，供场景 chip 与磁贴使用。
    pub async fn style_tags(&self) -> Result<Vec<(u64, String)>, ServiceError> {
        let response = Self::request(self.api().style_list(&Query::new())).await?;
        check_response(&response.status, &response.body)?;
        let payload: StyleListResponse = serde_json::from_value(decode(response.body)?)
            .map_err(|error| ServiceError::MalformedResponse(error.to_string()))?;
        let mut seen = std::collections::HashSet::new();
        Ok(payload
            .data
            .into_iter()
            .filter_map(|tag| {
                let name = tag.name.trim();
                if tag.tag_id == 0 || name.is_empty() || !seen.insert(tag.tag_id) {
                    return None;
                }
                Some((tag.tag_id, name.to_string()))
            })
            .collect())
    }

    /// 曲风歌曲；`cursor` 是偏移量，下一页游标为 `cursor + 返回条数`。
    pub async fn style_songs(
        &self,
        tag_id: u64,
        size: u32,
        cursor: u64,
    ) -> Result<CatalogPage<Song>, ServiceError> {
        let query = Query::new()
            .param("tagId", &tag_id.to_string())
            .param("size", &size.to_string())
            .param("cursor", &cursor.to_string());
        let response = Self::request(self.api().style_song(&query)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let items = style_songs_from(&body);
        let next_cursor = cursor.saturating_add(items.len() as u64);
        Ok(CatalogPage {
            has_more: page_has_more(&body, items.len(), size),
            items,
            next_cursor,
        })
    }

    /// 曲风歌单；`cursor` 与歌曲列表同为偏移量。
    pub async fn style_playlists(
        &self,
        tag_id: u64,
        size: u32,
        cursor: u64,
    ) -> Result<CatalogPage<CatalogPlaylist>, ServiceError> {
        let query = Query::new()
            .param("tagId", &tag_id.to_string())
            .param("size", &size.to_string())
            .param("cursor", &cursor.to_string());
        let response = Self::request(self.api().style_playlist(&query)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let mut items = playlists_from(&body, &["data", "playlist"]);
        if items.is_empty() {
            items = playlists_from(&body, &["data", "playlists"]);
        }
        let next_cursor = cursor.saturating_add(items.len() as u64);
        Ok(CatalogPage {
            has_more: page_has_more(&body, items.len(), size),
            items,
            next_cursor,
        })
    }

    /// 精品歌单；`before` 取上一页最后一条的 `updateTime`。
    pub async fn highquality_playlists(
        &self,
        cat: &str,
        before: u64,
        limit: u32,
    ) -> Result<CatalogPage<CatalogPlaylist>, ServiceError> {
        let query = Query::new()
            .param("cat", cat)
            .param("before", &before.to_string())
            .param("limit", &limit.to_string());
        let response = Self::request(self.api().top_playlist_highquality(&query)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let mut items = playlists_from(&body, &["playlists"]);
        if items.is_empty() {
            items = playlists_from(&body, &["data", "playlists"]);
        }
        let next_cursor = body
            .get("lasttime")
            .and_then(u64_value)
            .or_else(|| items.last().map(|playlist| playlist.update_time))
            .unwrap_or(before);
        let has_more = body
            .get("more")
            .and_then(Value::as_bool)
            .unwrap_or(items.len() as u32 >= limit);
        let has_more = has_more && !items.is_empty();
        Ok(CatalogPage {
            items,
            next_cursor,
            has_more,
        })
    }

    /// 全部新碟；`offset` 按已加载条数推进。
    pub async fn new_albums(
        &self,
        area: &str,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<CatalogAlbum>, ServiceError> {
        let query = Query::new()
            .param("area", area)
            .param("limit", &limit.to_string())
            .param("offset", &offset.to_string());
        let response = Self::request(self.api().album_new(&query)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let mut albums = albums_from(&body, &["albums"]);
        if albums.is_empty() {
            albums = albums_from(&body, &["data", "albums"]);
        }
        Ok(albums)
    }

    /// 专辑详情：接口给出标题、艺人与曲目 ID。
    pub async fn album_detail(&self, request: &AlbumRequest) -> Result<AlbumDetail, ServiceError> {
        let response = Self::request(self.api().album(&query_from(request))).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(album_detail_from(&body))
    }

    /// 专辑动态信息：收藏、评论、分享数不参与曲目详情的成败。
    pub async fn album_dynamic(
        &self,
        request: &AlbumRequest,
    ) -> Result<AlbumDynamic, ServiceError> {
        let response = Self::request(self.api().album_detail_dynamic(&query_from(request))).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(album_dynamic_from(&body))
    }

    /// 歌手专辑：文档没有“相似专辑”接口，同艺人专辑是最接近的真实数据源。
    pub async fn artist_albums(
        &self,
        request: &ArtistAlbumRequest,
    ) -> Result<Vec<CatalogAlbum>, ServiceError> {
        let response = Self::request(self.api().artist_album(&query_from(request))).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let mut albums = albums_from(&body, &["hotAlbums"]);
        let artist = text_at(&body, &["artist", "name"]);
        if !artist.is_empty() {
            for album in &mut albums {
                if album.artist.is_empty() {
                    album.artist = artist.clone();
                }
            }
        }
        Ok(albums)
    }

    /// 新碟上架，用于 Discover 页。
    pub async fn newest_albums(&self) -> Result<Vec<CatalogAlbum>, ServiceError> {
        let response = Self::request(self.api().album_newest(&Query::new())).await?;
        check_response(&response.status, &response.body)?;
        Ok(albums_from(&decode(response.body)?, &["albums"]))
    }

    /// 新建歌单，返回新歌单 ID。
    pub async fn create_playlist(&self, name: impl AsRef<str>) -> Result<u64, ServiceError> {
        let query = Query::new().param("name", name.as_ref());
        let response = Self::request(self.api().playlist_create(&query)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        body.get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| ServiceError::MalformedResponse("新建歌单响应缺少 id".to_string()))
    }

    /// 收藏或取消收藏歌单。
    pub async fn subscribe_playlist(&self, id: u64, subscribe: bool) -> Result<(), ServiceError> {
        let query = Query::new()
            .param("id", &id.to_string())
            .param("t", if subscribe { "1" } else { "2" });
        let response = Self::request(self.api().playlist_subscribe(&query)).await?;
        check_response(&response.status, &response.body)?;
        Ok(())
    }

    /// 收藏或取消收藏专辑，用于详情页的“In your library”按钮。
    pub async fn subscribe_album(&self, id: u64, subscribe: bool) -> Result<(), ServiceError> {
        let query = Query::new()
            .param("id", &id.to_string())
            .param("t", if subscribe { "1" } else { "2" });
        let response = Self::request(self.api().album_sub(&query)).await?;
        check_response(&response.status, &response.body)?;
        Ok(())
    }

    /// 关注或取消关注用户（歌手账号同为用户）。
    pub async fn follow_user(&self, uid: u64, follow: bool) -> Result<(), ServiceError> {
        let query = Query::new()
            .param("id", &uid.to_string())
            .param("t", if follow { "1" } else { "0" });
        let response = Self::request(self.api().follow(&query)).await?;
        check_response(&response.status, &response.body)?;
        Ok(())
    }

    /// 收藏或取消收藏歌手。
    pub async fn subscribe_artist(&self, id: u64, subscribe: bool) -> Result<(), ServiceError> {
        let query = Query::new()
            .param("id", &id.to_string())
            .param("t", if subscribe { "1" } else { "0" });
        let response = Self::request(self.api().artist_sub(&query)).await?;
        check_response(&response.status, &response.body)?;
        Ok(())
    }
}

/// 每日推荐：真实响应把 `dailySongs` 放在 `data` 下，兼容旧版顶层字段。
fn daily_songs_from(body: &Value) -> Vec<Song> {
    let songs = body
        .pointer("/data/dailySongs")
        .or_else(|| body.get("dailySongs"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    decode_songs(&songs)
        .into_iter()
        .map(song_from_search)
        .collect()
}

/// 曲风歌曲：`data.songs[]` 使用与搜索相同的 `id/name/ar/al/dt` 字段。
fn style_songs_from(body: &Value) -> Vec<Song> {
    let songs = body
        .pointer("/data/songs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    decode_songs(&songs)
        .into_iter()
        .map(song_from_search)
        .collect()
}

/// 曲风分页：优先读 `data.page.more`，缺失时用返回条数是否满页推断。
fn page_has_more(body: &Value, returned: usize, requested: u32) -> bool {
    body.pointer("/data/page/more")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| requested > 0 && returned as u32 >= requested)
        && returned > 0
}

fn nested<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().fold(Some(value), |current, key| {
        current.and_then(|value| value.get(key))
    })
}

fn text_at(value: &Value, path: &[&str]) -> String {
    nested(value, path)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn id_at(value: &Value, key: &str) -> u64 {
    value.get(key).and_then(Value::as_u64).unwrap_or_default()
}

/// `/api/w/nuser/account/get` 把 `profile` 放在响应顶层；兼容旧版包装路径。
fn login_status_profile(body: &Value) -> Option<UserProfile> {
    profile_from(body, &["profile"]).or_else(|| profile_from(body, &["data", "profile"]))
}

fn profile_from(body: &Value, path: &[&str]) -> Option<UserProfile> {
    let profile = nested(body, path)?.as_object()?;
    let uid = profile.get("userId")?.as_u64()?;
    // cookie 失效时接口仍可能返回 200 + profile: null / uid: 0，不能当成已登录。
    if uid == 0 {
        return None;
    }
    Some(UserProfile {
        uid,
        nickname: profile
            .get("nickname")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        avatar_url: profile
            .get("avatarUrl")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

fn favorite_playlist_id_from(body: &Value) -> Option<u64> {
    body.get("playlist")
        .and_then(Value::as_array)
        .and_then(|items| {
            items.iter().find_map(|item| {
                if item.get("specialType").and_then(u64_value) != Some(5) {
                    return None;
                }
                item.get("id").and_then(u64_value).filter(|id| *id != 0)
            })
        })
}

/// 心动模式响应：真实结构是 `data: [{ id, songInfo: { id } }]`。
/// `data[].id` 是推荐记录 ID，优先取歌曲对象里的 `id`，再兼容 `songId`。
fn heartbeat_song_ids_from(body: &Value) -> Vec<u64> {
    let mut ids = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for item in body
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let song = item
            .get("songInfo")
            .or_else(|| item.get("song"))
            .unwrap_or(item);
        let id = song
            .get("id")
            .and_then(u64_value)
            .or_else(|| song.get("songId").and_then(u64_value))
            .or_else(|| item.get("songId").and_then(u64_value))
            .or_else(|| item.get("id").and_then(u64_value))
            .filter(|id| *id != 0);
        if let Some(id) = id {
            if seen.insert(id) {
                ids.push(id);
            }
        }
    }
    ids
}

fn is_auth_error(error: &ServiceError) -> bool {
    matches!(
        error,
        ServiceError::AuthRequired(_) | ServiceError::Api { code: 301, .. }
    )
}

/// 以红心歌单的 `trackIds` 为唯一展示顺序：只保留喜欢集合内的 ID，
/// 去重后把集合里未出现在详情中的 ID 按 `likelist` 原序追加在末尾。
fn merge_liked_order(liked: &[u64], track_ids: &[u64]) -> Vec<u64> {
    let members: std::collections::HashSet<u64> = liked.iter().copied().collect();
    let mut seen = std::collections::HashSet::new();
    let mut ordered = Vec::with_capacity(members.len());
    for id in track_ids {
        if members.contains(id) && seen.insert(*id) {
            ordered.push(*id);
        }
    }
    for id in liked {
        if seen.insert(*id) {
            ordered.push(*id);
        }
    }
    ordered
}

fn u64_value(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

fn playlists_from(body: &Value, path: &[&str]) -> Vec<CatalogPlaylist> {
    nested(body, path)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| CatalogPlaylist {
                    id: id_at(item, "id"),
                    name: text_at(item, &["name"]),
                    cover_url: first_text(item, &[&["coverImgUrl"], &["cover"], &["picUrl"]]),
                    track_count: first_u64(item, &[&["trackCount"], &["songCount"]]),
                    update_time: item
                        .get("updateTime")
                        .and_then(u64_value)
                        .unwrap_or_default(),
                    is_liked: item.get("specialType").and_then(u64_value) == Some(5),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `/api/v1/album/{id}` 的歌曲可能在 `song` 包装层里，也可能是裸对象。
fn album_detail_from(body: &Value) -> AlbumDetail {
    let name = first_text(body, &[&["album", "name"], &["name"]]);
    let artist = first_text(body, &[&["album", "artist", "name"], &["artist", "name"]]);
    let cover_url = first_text(
        body,
        &[&["album", "picUrl"], &["album", "cover"], &["picUrl"]],
    );
    let artist_id = nested(body, &["album", "artist", "id"])
        .and_then(Value::as_u64)
        .or_else(|| nested(body, &["artist", "id"]).and_then(Value::as_u64))
        .unwrap_or_default();
    let publish_time_ms = first_u64(body, &[&["album", "publishTime"], &["publishTime"]]);
    let songs = body
        .get("songs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let decoded = decode_songs(&songs);
    let duration_secs = decoded.iter().map(|song| song.duration / 1000).sum();
    AlbumDetail {
        name,
        artist_id,
        artist,
        cover_url,
        song_ids: decoded.into_iter().map(|song| song.id).collect(),
        publish_time_ms,
        publish_year: publish_year(publish_time_ms),
        description: strip_tags(&first_text(
            body,
            &[&["album", "description"], &["description"]],
        )),
        sub_type: first_text(body, &[&["album", "subType"], &["subType"]]),
        duration_secs,
    }
}

/// Unix 毫秒换算为公历年份；用整数 civil-from-days，避免引入日期依赖。
fn publish_year(millis: u64) -> Option<i32> {
    if millis == 0 {
        return None;
    }
    let days = (millis / 86_400_000) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    Some((year + i64::from(mp >= 10)) as i32)
}

/// 动态接口的计数字段可能在顶层，也可能被 `data` 包一层。
///
/// 真实接口里 `likedCount` 恒为 0，收藏数是 `subCount`、收藏状态是 `isSub`，
/// 所以必须先读 `subCount` / `isSub`，旧的 `liked` / `likedCount` 只作回退，顺序不可颠倒。
fn album_dynamic_from(body: &Value) -> AlbumDynamic {
    AlbumDynamic {
        liked: first_bool(
            body,
            &[
                &["isSub"],
                &["data", "isSub"],
                &["liked"],
                &["data", "liked"],
            ],
        )
        .unwrap_or(false),
        liked_count: first_u64(
            body,
            &[
                &["subCount"],
                &["data", "subCount"],
                &["likedCount"],
                &["data", "likedCount"],
            ],
        ),
        comment_count: first_u64(body, &[&["commentCount"], &["data", "commentCount"]]),
        share_count: first_u64(body, &[&["shareCount"], &["data", "shareCount"]]),
    }
}

/// `/album/sublist` 返回的是 `artists[0].name`，而`/artist/album` 等接口用 `artist.name`，
/// 两种都读，避免收藏专辑卡片出现 "Unknown artist"。
fn album_artist_name(item: &Value) -> String {
    if let Some(name) = nested(item, &["artist", "name"]).and_then(Value::as_str) {
        return name.to_string();
    }
    if let Some(name) = item.get("artist").and_then(Value::as_str) {
        return name.to_string();
    }
    if let Some(name) = item
        .get("artists")
        .and_then(Value::as_array)
        .and_then(|artists| artists.first())
        .and_then(|artist| artist.get("name"))
        .and_then(Value::as_str)
    {
        return name.to_string();
    }
    item.get("album").map(album_artist_name).unwrap_or_default()
}

fn first_bool(value: &Value, paths: &[&[&str]]) -> Option<bool> {
    paths
        .iter()
        .filter_map(|path| nested(value, path).and_then(Value::as_bool))
        .next()
}

fn first_u64(value: &Value, paths: &[&[&str]]) -> u64 {
    paths
        .iter()
        .filter_map(|path| nested(value, path).and_then(u64_value))
        .next()
        .unwrap_or_default()
}

/// 接口简介常带 `<p>/<br>` 等标记；视图层只需要纯文本。
fn strip_tags(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => plain.push(ch),
            _ => {}
        }
    }
    plain.trim().to_string()
}

fn first_text(value: &Value, paths: &[&[&str]]) -> String {
    paths
        .iter()
        .map(|path| text_at(value, path))
        .find(|text| !text.is_empty())
        .unwrap_or_default()
}

fn albums_from(body: &Value, path: &[&str]) -> Vec<CatalogAlbum> {
    nested(body, path)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| CatalogAlbum {
                    id: id_at(item, "id"),
                    name: text_at(item, &["name"]),
                    artist: album_artist_name(item),
                    cover_url: text_at(item, &["picUrl"]),
                    track_count: first_u64(item, &[&["size"], &["songCount"], &["trackCount"]]),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `record_recent_song` 的 `data` 直接是数组；兼容 `data.list` / `data.records` 包装。
fn recent_songs_from(body: &Value) -> Vec<Song> {
    let data = body.get("data");
    let items = data
        .and_then(Value::as_array)
        .or_else(|| {
            data.and_then(|value| value.get("list"))
                .and_then(Value::as_array)
        })
        .or_else(|| {
            data.and_then(|value| value.get("records"))
                .and_then(Value::as_array)
        })
        .cloned()
        .unwrap_or_default();
    decode_songs(&items)
        .into_iter()
        .map(song_from_search)
        .collect()
}

/// 相似歌曲列表可能在顶层 `songs`，也可能包在 `data.songs` 里。
fn similar_songs_from(body: &Value) -> Vec<Song> {
    let items = body
        .get("songs")
        .or_else(|| body.pointer("/data/songs"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    decode_songs(items)
        .into_iter()
        .map(song_from_search)
        .collect()
}

fn song_from_search(song: SearchSong) -> Song {
    let artist = song
        .artists
        .first()
        .map(|artist| artist.name.clone())
        .unwrap_or_default();
    let album_name = song
        .album
        .as_ref()
        .map(|album| album.name.clone())
        .unwrap_or_default();
    let cover_url = song.album.as_ref().and_then(|album| album.pic_url.clone());
    Song::new(
        song.id,
        song.name,
        artist,
        Duration::from_millis(song.duration),
    )
    .with_meta(album_name, cover_url, song.publish_time)
}

/// 歌曲可能在 `song`、`data` 包装层里，也可能是裸对象（每日推荐）。
fn decode_songs(items: &[Value]) -> Vec<SearchSong> {
    items
        .iter()
        .filter_map(|item| {
            let song = item
                .get("song")
                .or_else(|| item.get("data"))
                .unwrap_or(item);
            serde_json::from_value(song.clone()).ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn album_detail_accepts_wrapped_songs() {
        let body: Value = serde_json::from_str(
            r#"{"album":{"name":"Blonde"},"songs":[{"song":{"id":5,"name":"Pink + White"}},{"id":7,"name":"Solo"}]}"#,
        )
        .unwrap();
        let detail = album_detail_from(&body);
        assert_eq!(detail.name, "Blonde");
        assert_eq!(detail.song_ids, vec![5, 7]);
    }

    #[test]
    fn album_detail_keeps_header_metadata() {
        let body: Value = serde_json::from_str(
            r#"{"album":{"name":"Blonde","publishTime":1478524800000,"description":"<p>A record.</p>","subType":"专辑"},"songs":[{"id":5,"dt":180000},{"song":{"id":7,"dt":120000}}]}"#,
        )
        .unwrap();
        let detail = album_detail_from(&body);
        assert_eq!(detail.publish_time_ms, 1_478_524_800_000);
        assert_eq!(detail.publish_year, Some(2016));
        assert_eq!(detail.description, "A record.");
        assert_eq!(detail.sub_type, "专辑");
        assert_eq!(detail.duration_secs, 300);
    }

    #[test]
    fn album_dynamic_reads_sub_count_as_favorite_count() {
        let body: Value = serde_json::from_str(
            r#"{"likedCount":0,"subCount":12841,"isSub":true,"commentCount":3260,"shareCount":912}"#,
        )
        .unwrap();
        let dynamic = album_dynamic_from(&body);
        assert_eq!(dynamic.liked, true);
        assert_eq!(dynamic.liked_count, 12_841);
        assert_eq!(dynamic.comment_count, 3_260);
        assert_eq!(dynamic.share_count, 912);
    }

    #[test]
    fn album_dynamic_accepts_wrapped_subscription() {
        let body: Value = serde_json::from_str(
            r#"{"data":{"likedCount":0,"subCount":77715,"isSub":true,"commentCount":1981,"shareCount":10689}}"#,
        )
        .unwrap();
        let dynamic = album_dynamic_from(&body);
        assert_eq!(dynamic.liked, true);
        assert_eq!(dynamic.liked_count, 77_715);
    }

    #[test]
    fn album_dynamic_falls_back_to_liked_count() {
        let body: Value =
            serde_json::from_str(r#"{"likedCount":12841,"commentCount":3260,"shareCount":912}"#)
                .unwrap();
        let dynamic = album_dynamic_from(&body);
        assert_eq!(dynamic.liked, false);
        assert_eq!(dynamic.liked_count, 12_841);
    }

    #[test]
    fn album_dynamic_accepts_wrapped_counts() {
        let body: Value = serde_json::from_str(
            r#"{"data":{"liked":true,"likedCount":12841,"commentCount":3260,"shareCount":912}}"#,
        )
        .unwrap();
        let dynamic = album_dynamic_from(&body);
        assert_eq!(dynamic.liked, true);
        assert_eq!(dynamic.liked_count, 12_841);
        assert_eq!(dynamic.comment_count, 3_260);
        assert_eq!(dynamic.share_count, 912);
    }

    #[test]
    fn album_detail_keeps_artist_identity_for_recommendations() {
        let body: Value = serde_json::from_str(
            r#"{"album":{"name":"Blonde","picUrl":"https://cover", "artist":{"id":27,"name":"Frank Ocean"}},"songs":[{"id":5}]}"#,
        )
        .unwrap();
        let detail = album_detail_from(&body);
        assert_eq!(detail.artist_id, 27);
        assert_eq!(detail.artist, "Frank Ocean");
        assert_eq!(detail.cover_url, "https://cover");
        assert_eq!(detail.song_ids, vec![5]);
    }

    #[test]
    fn artist_albums_use_hot_albums_payload() {
        let body: Value = serde_json::from_str(
            r#"{"artist":{"name":"Frank Ocean"},"hotAlbums":[{"id":8,"name":"Channel ORANGE","picUrl":"https://art"}]}"#,
        )
        .unwrap();
        let mut albums = albums_from(&body, &["hotAlbums"]);
        assert_eq!(albums[0].name, "Channel ORANGE");
        assert!(albums[0].artist.is_empty());
        albums[0].artist = text_at(&body, &["artist", "name"]);
        assert_eq!(albums[0].artist, "Frank Ocean");
    }

    #[test]
    fn parses_nested_catalog_payloads() {
        let body: Value = serde_json::from_str(
            r#"{
              "profile": {"userId": 42, "nickname": "Tomato", "avatarUrl": "https://avatar"},
              "playlist": [{"id": 7, "name": "Chill", "coverImgUrl": "https://cover", "trackCount": 18}],
              "data": [{"id": 9, "name": "Blonde", "artist": {"name": "Frank Ocean"}, "picUrl": "https://art"}]
            }"#,
        )
        .unwrap();

        assert_eq!(profile_from(&body, &["profile"]).unwrap().uid, 42);
        let playlists = playlists_from(&body, &["playlist"]);
        assert_eq!(playlists[0].name, "Chill");
        assert_eq!(playlists[0].track_count, 18);
        let albums = albums_from(&body, &["data"]);
        assert_eq!(albums[0].artist, "Frank Ocean");
    }

    #[test]
    fn album_cards_read_artist_from_artists_array_or_string() {
        let body: Value = serde_json::json!({
            "data": [
                {"id": 1, "name": "T.I.M.E.", "artists": [{"name": "G.E.M.邓紫棋"}], "picUrl": "https://a"},
                {"id": 2, "name": "Flight", "artist": "郭顶", "picUrl": "https://b"},
            ]
        });
        let albums = albums_from(&body, &["data"]);
        assert_eq!(albums[0].artist, "G.E.M.邓紫棋");
        assert_eq!(albums[1].artist, "郭顶");
    }

    #[test]
    fn album_cards_read_track_count_from_size() {
        let body = serde_json::json!({
            "data": [{"id": 1, "name": "Blonde", "size": 17, "songCount": 99}]
        });
        let albums = albums_from(&body, &["data"]);
        assert_eq!(albums[0].track_count, 17);
    }

    #[test]
    fn album_cards_fall_back_to_song_count_and_track_count() {
        let body = serde_json::json!({
            "data": [
                {"id": 1, "name": "Blonde", "songCount": 12},
                {"id": 2, "name": "Channel ORANGE", "trackCount": 17},
            ]
        });
        let albums = albums_from(&body, &["data"]);
        assert_eq!(albums[0].track_count, 12);
        assert_eq!(albums[1].track_count, 17);
    }

    #[test]
    fn album_cards_accept_numeric_string_track_count() {
        let body = serde_json::json!({
            "data": [
                {"id": 1, "name": "Blonde", "size": "9"},
                {"id": 2, "name": "Endless", "songCount": "18"},
            ]
        });
        let albums = albums_from(&body, &["data"]);
        assert_eq!(albums[0].track_count, 9);
        assert_eq!(albums[1].track_count, 18);
    }

    #[test]
    fn album_cards_default_missing_track_count_to_zero() {
        let body = serde_json::json!({
            "data": [{"id": 1, "name": "Blonde", "picUrl": "https://art"}]
        });
        let albums = albums_from(&body, &["data"]);
        assert_eq!(albums[0].track_count, 0);
    }

    #[test]
    fn login_status_reads_top_level_profile() {
        let body: Value = serde_json::json!({
            "code": 200,
            "profile": {
                "userId": 42,
                "nickname": "Tomato",
                "avatarUrl": "https://avatar"
            },
            "bindings": []
        });
        let profile = login_status_profile(&body).unwrap();
        assert_eq!(profile.uid, 42);
        assert_eq!(profile.nickname, "Tomato");
        assert_eq!(profile.avatar_url, "https://avatar");

        let wrapped: Value = serde_json::json!({
            "data": { "profile": { "userId": 7, "nickname": "Legacy" } }
        });
        assert_eq!(login_status_profile(&wrapped).unwrap().uid, 7);

        let anonymous: Value = serde_json::json!({
            "code": 200, "profile": null, "bindings": []
        });
        assert_eq!(login_status_profile(&anonymous), None);
    }

    #[test]
    fn null_or_anonymous_profile_is_not_a_session() {
        let body: Value = serde_json::json!({
            "data": { "profile": null },
            "other": { "profile": { "userId": 0, "nickname": "" } }
        });
        assert_eq!(profile_from(&body, &["data", "profile"]), None);
        assert_eq!(profile_from(&body, &["other", "profile"]), None);
    }

    #[test]
    fn recent_songs_accept_song_wrapper() {
        let songs = decode_songs(&[serde_json::from_str(
            r#"{"song":{"id":5,"name":"Moon River","ar":[{"name":"Frank Ocean"}],"dt":75000,"al":{"picUrl":"https://cover"}}}"#,
        )
        .unwrap()]);
        assert_eq!(songs[0].id, 5);
        assert_eq!(songs[0].artists[0].name, "Frank Ocean");
    }

    #[test]
    fn recent_played_songs_accept_record_payload() {
        let body: Value = serde_json::from_str(
            r#"{"data":[{"song":{"id":5,"name":"Moon River","ar":[{"name":"Frank Ocean"}],"dt":75000,"al":{"name":"Blonde","picUrl":"https://cover"}}}]}"#,
        )
        .unwrap();
        let songs = recent_songs_from(&body);
        assert_eq!(songs[0].id(), 5);
        assert_eq!(songs[0].title(), "Moon River");
        assert_eq!(songs[0].artist(), "Frank Ocean");
        assert_eq!(songs[0].cover_url(), Some("https://cover"));
    }

    #[test]
    fn recent_played_songs_accept_nested_data_list_payload() {
        // /api/play-record/song/list 的真实结构：data.list[].data 才是歌曲对象。
        let body: Value = serde_json::from_str(
            r#"{"code":200,"data":{"list":[{"banned":false,"data":{"id":1859339684,"name":"般配","ar":[{"name":"江皓南"}],"dt":181500,"al":{"name":"般配","picUrl":"https://cover"}}}]}}"#,
        )
        .unwrap();
        let songs = recent_songs_from(&body);
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].id(), 1859339684);
        assert_eq!(songs[0].title(), "般配");
        assert_eq!(songs[0].artist(), "江皓南");
        assert_eq!(songs[0].cover_url(), Some("https://cover"));
    }

    #[test]
    fn heartbeat_ids_prefer_song_info_and_keep_first_order() {
        // 真实结构：data[].id 是推荐记录，歌曲 ID 在 songInfo.id。
        let body: Value = serde_json::json!({
            "code": 200,
            "message": "SUCCESS",
            "data": [
                {"id": 1849998058, "alg": "Alg_AI", "songInfo": {"id": 1849998058}},
                {"id": 2001, "songInfo": {"id": 2001}},
                {"id": 3001},
                {"id": 2001, "songInfo": {"id": 2001}}
            ]
        });
        assert_eq!(heartbeat_song_ids_from(&body), vec![1849998058, 2001, 3001]);
    }

    #[test]
    fn heartbeat_ids_accept_song_wrapper_and_song_id_alias() {
        let body: Value = serde_json::json!({
            "data": [
                {"song": {"id": 7}},
                {"songId": 8},
                {"songInfo": {"songId": 9}}
            ]
        });
        assert_eq!(heartbeat_song_ids_from(&body), vec![7, 8, 9]);
    }

    #[test]
    fn heartbeat_ids_handle_empty_and_missing_payloads() {
        for raw in [
            r#"{"code":200,"data":[]}"#,
            r#"{"code":200}"#,
            r#"{"code":200,"data":{}}"#,
            r#"{"code":200,"data":[{"alg":"x"},{"songInfo":{}}]}"#,
        ] {
            let body: Value = serde_json::from_str(raw).unwrap();
            assert!(
                heartbeat_song_ids_from(&body).is_empty(),
                "unexpected ids for {raw}"
            );
        }
    }

    #[test]
    fn favorite_playlist_uses_special_type_five() {
        let body: Value = serde_json::json!({
            "playlist": [
                {"id": 11, "name": "Normal", "specialType": 0},
                {"id": 22, "name": "我喜欢的音乐", "specialType": 5},
                {"id": 33, "name": "Another", "specialType": 5}
            ]
        });
        assert_eq!(favorite_playlist_id_from(&body), Some(22));
    }

    #[test]
    fn favorite_playlist_missing_returns_none() {
        assert_eq!(
            favorite_playlist_id_from(&serde_json::json!({
                "playlist": [{"id": 11, "specialType": 0}]
            })),
            None
        );
        assert_eq!(favorite_playlist_id_from(&serde_json::json!({})), None);
    }

    #[test]
    fn catalog_playlist_marks_special_type_five() {
        let body = serde_json::json!({
            "playlist": [
                {"id": 1, "name": "Normal", "specialType": 0},
                {"id": 2, "name": "Liked", "specialType": 5},
                {"id": 3, "name": "String special", "specialType": "5"}
            ]
        });
        let playlists = playlists_from(&body, &["playlist"]);
        assert_eq!(
            playlists
                .iter()
                .map(|item| item.is_liked)
                .collect::<Vec<_>>(),
            vec![false, true, true]
        );
        // 红心歌单仍留在列表里，供侧栏与 Playlists 两个入口展示。
        assert_eq!(playlists.len(), 3);
    }

    #[test]
    fn liked_order_uses_track_ids_filters_members_and_appends_missing() {
        let liked = [1, 2, 3, 4, 5];
        // 3,2 重复；9 不在喜欢集合；4 被详情漏掉。
        let track_ids = [3, 2, 2, 9, 1, 5];
        assert_eq!(merge_liked_order(&liked, &track_ids), vec![3, 2, 1, 5, 4]);
    }

    #[test]
    fn liked_order_falls_back_when_detail_is_empty_or_absent() {
        let liked = [7, 7, 8, 9];
        assert_eq!(merge_liked_order(&liked, &[]), vec![7, 8, 9]);
        assert_eq!(merge_liked_order(&liked, &[9, 9, 7]), vec![9, 7, 8]);
        assert_eq!(merge_liked_order(&[], &[1, 2]), Vec::<u64>::new());
    }

    #[test]
    fn style_tags_read_tag_id_and_tag_name() {
        let body: Value = serde_json::json!({
            "code": 200,
            "data": [
                {"tagId": 1000, "tagName": "流行", "enName": "Pop"},
                {"tagId": 1001, "tagName": "电子"},
                {"tagId": "1002", "tagName": "摇滚"},
                {"tagId": 0, "tagName": "忽略"}
            ]
        });
        let payload: StyleListResponse = serde_json::from_value(body).unwrap();
        let tags: Vec<(u64, String)> = payload
            .data
            .into_iter()
            .filter(|tag| tag.tag_id != 0 && !tag.name.is_empty())
            .map(|tag| (tag.tag_id, tag.name))
            .collect();
        assert_eq!(
            tags,
            vec![
                (1000, "流行".to_string()),
                (1001, "电子".to_string()),
                (1002, "摇滚".to_string())
            ]
        );
    }

    #[test]
    fn daily_songs_accept_nested_data_payload() {
        let body: Value = serde_json::json!({
            "code": 200,
            "data": {
                "dailySongs": [{
                    "id": 5,
                    "name": "Moon River",
                    "ar": [{"name": "Frank Ocean"}],
                    "al": {"name": "Blonde", "picUrl": "https://cover"},
                    "dt": 180000
                }]
            }
        });
        let songs = daily_songs_from(&body);
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].id(), 5);
        assert_eq!(songs[0].artist(), "Frank Ocean");
        assert_eq!(songs[0].duration(), Duration::from_secs(180));
    }

    #[test]
    fn empty_album_new_payload_returns_no_albums() {
        let body: Value = serde_json::json!({"code": 200, "albums": []});
        assert!(albums_from(&body, &["albums"]).is_empty());
    }

    #[test]
    fn style_page_more_uses_page_flag_or_full_page() {
        let more = serde_json::json!({"data": {"page": {"more": true}}});
        assert!(page_has_more(&more, 20, 20));
        let end = serde_json::json!({"data": {"page": {"more": false}}});
        assert!(!page_has_more(&end, 20, 20));
        let inferred = serde_json::json!({});
        assert!(page_has_more(&inferred, 20, 20));
        assert!(!page_has_more(&inferred, 0, 20));
    }

    #[test]
    fn auth_errors_are_kept_for_the_session_layer() {
        assert!(is_auth_error(&ServiceError::AuthRequired("expired".into())));
        assert!(is_auth_error(&ServiceError::Api {
            code: 301,
            message: "expired".into()
        }));
        assert!(!is_auth_error(&ServiceError::Request("offline".into())));
        assert!(!is_auth_error(&ServiceError::Api {
            code: 404,
            message: "missing".into()
        }));
    }

    #[test]
    fn similar_songs_accept_top_level_songs_and_skip_broken_items() {
        let body: Value = serde_json::json!({
            "code": 200,
            "songs": [
                {"id": 5, "name": "Moon River", "ar": [{"name": "Frank Ocean"}], "al": {"name": "Blonde"}, "dt": 75000},
                {"name": "missing id"},
                {"id": 7, "name": "Solo", "ar": [{"name": "Frank Ocean"}], "al": {"name": "Blonde"}, "dt": 120000}
            ]
        });
        let songs = similar_songs_from(&body);
        assert_eq!(songs.iter().map(Song::id).collect::<Vec<_>>(), vec![5, 7]);
    }

    #[test]
    fn similar_songs_accept_nested_data_songs() {
        let body: Value = serde_json::json!({
            "code": 200,
            "data": {
                "songs": [
                    {"id": 11, "name": "Nights", "ar": [{"name": "Frank Ocean"}], "al": {"name": "Blonde"}, "dt": 307000},
                    {"id": 13, "name": "Ivy", "ar": [{"name": "Frank Ocean"}], "al": {"name": "Blonde"}, "dt": 249000}
                ]
            }
        });
        let songs = similar_songs_from(&body);
        assert_eq!(songs.iter().map(Song::id).collect::<Vec<_>>(), vec![11, 13]);
        assert_eq!(songs[0].title(), "Nights");
    }

    #[test]
    fn similar_songs_read_ar_al_dt_and_publish_time_aliases() {
        let body: Value = serde_json::json!({
            "songs": [{
                "id": 5,
                "name": "Moon River",
                "ar": [{"name": "Frank Ocean"}],
                "al": {"name": "Blonde", "picUrl": "https://cover"},
                "dt": 180000,
                "publishTime": 1476403200000_u64
            }]
        });
        let songs = similar_songs_from(&body);
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].artist(), "Frank Ocean");
        assert_eq!(songs[0].album(), "Blonde");
        assert_eq!(songs[0].cover_url(), Some("https://cover"));
        assert_eq!(songs[0].duration(), Duration::from_secs(180));
        assert_eq!(songs[0].publish_time_ms(), Some(1_476_403_200_000));
    }
}
