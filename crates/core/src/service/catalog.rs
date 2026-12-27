//! UI 展示所需的服务能力：登录态、用户资料、歌单、专辑、推荐与足迹。

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use ncm_api_rs::Query;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::library::model::{Playlist, Song};

use super::dto::{PlaylistDetailRequest, SearchSong, SongDetailsRequest, StyleListResponse};
use super::music::{check_response, decode, query_from, MusicService, ServiceError};
use super::song_meta::SongMetaCache;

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
    /// 创建者用户 ID；`0` 表示接口未提供，无法判断是否属于当前账号。
    pub creator_id: u64,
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
    /// 首位艺人的 ID；`0` 表示接口未提供，无法跳转艺人页。
    pub artist_id: u64,
    pub cover_url: String,
    /// 曲目数；`0` 表示接口未提供，不代表专辑为空。
    pub track_count: u64,
}

/// 榜单分组：`toplist_detail_v2` 按分类返回的榜单集合。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogChartGroup {
    pub name: String,
    pub category_code: String,
    pub charts: Vec<CatalogChart>,
}

/// 榜单摘要：榜单本身也是可播放歌单，`id` 同时是歌单 ID。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogChart {
    pub id: u64,
    pub name: String,
    pub cover_url: String,
    /// 服务端给出的更新频率文案；空串表示接口未提供。
    pub update_frequency: String,
    /// 榜单前几首预览；优先来自 `trackRankList`，缺失时回退 `tracks`。
    pub preview_tracks: Vec<CatalogChartTrack>,
}

/// 榜单卡片上的预览曲目：序号、歌名与歌手。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogChartTrack {
    pub rank: u32,
    pub title: String,
    pub artist: String,
}

/// 热门新碟榜单周期：对应 `top_album` 响应里的 `weekData` / `monthData`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotAlbumPeriod {
    Week,
    Month,
}

/// 歌单分类组：`name` 为分类名（语种/风格/场景…），`tags` 为该组下的 cat 标签。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlaylistCategory {
    pub name: String,
    pub tags: Vec<String>,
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

/// 普通用户详情：只保留接口真实提供的字段，缺失项由调用方直接省略。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserDetail {
    pub uid: u64,
    pub nickname: String,
    pub avatar_url: String,
    pub signature: String,
    pub playlist_count: u64,
    pub follows: u64,
    pub followeds: u64,
    pub level: u64,
    pub followed: bool,
}

/// 关注/粉丝列表中的用户摘要。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UserSummary {
    pub uid: u64,
    pub nickname: String,
    pub avatar_url: String,
    pub followed: bool,
}

/// 带分页的用户关注/粉丝请求；默认每页 30 条。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserFollowRequest {
    uid: u64,
    limit: u32,
    offset: u32,
}

impl UserFollowRequest {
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

impl From<&UserFollowRequest> for Query {
    fn from(request: &UserFollowRequest) -> Self {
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

/// 艺人 ID 请求，用于详情与介绍接口。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtistRequest {
    id: u64,
}

impl ArtistRequest {
    pub fn new(id: u64) -> Self {
        Self { id }
    }
}

impl From<&ArtistRequest> for Query {
    fn from(request: &ArtistRequest) -> Self {
        Query::new().param("id", &request.id.to_string())
    }
}

/// 艺人详情：只保留接口能证明的字段，缺失项由调用方直接省略。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArtistDetail {
    pub id: u64,
    pub name: String,
    /// 外文名/译名，来自 `trans`。
    pub translated_name: String,
    pub avatar_url: Option<String>,
    pub brief_desc: String,
    /// 完整介绍；介绍接口失败或为空时回退 `briefDesc`。
    pub description: String,
    pub alias: Vec<String>,
    pub music_count: u64,
    pub album_count: u64,
    pub mv_count: u64,
    pub followed: bool,
}

/// 艺人歌曲排序。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArtistSongOrder {
    #[default]
    Hot,
    Time,
}

impl ArtistSongOrder {
    fn as_str(self) -> &'static str {
        match self {
            Self::Hot => "hot",
            Self::Time => "time",
        }
    }
}

/// 艺人歌曲分页请求；默认热门排序、每页 50 首。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtistSongRequest {
    id: u64,
    order: ArtistSongOrder,
    limit: u32,
    offset: u32,
}

impl ArtistSongRequest {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            order: ArtistSongOrder::Hot,
            limit: 50,
            offset: 0,
        }
    }

    pub fn with_order(mut self, order: ArtistSongOrder) -> Self {
        self.order = order;
        self
    }

    pub fn with_page(mut self, limit: u32, offset: u32) -> Self {
        self.limit = limit;
        self.offset = offset;
        self
    }
}

impl From<&ArtistSongRequest> for Query {
    fn from(request: &ArtistSongRequest) -> Self {
        Query::new()
            .param("id", &request.id.to_string())
            .param("order", request.order.as_str())
            .param("limit", &request.limit.to_string())
            .param("offset", &request.offset.to_string())
    }
}

/// 艺人 MV 摘要。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArtistMv {
    pub id: u64,
    pub name: String,
    pub artist_name: String,
    pub cover_url: String,
    pub play_count: u64,
    pub duration_ms: u64,
}

/// 艺人 MV 分页请求；默认每页 30 条。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtistMvRequest {
    id: u64,
    limit: u32,
    offset: u32,
}

impl ArtistMvRequest {
    pub fn new(id: u64) -> Self {
        Self {
            id,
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

impl From<&ArtistMvRequest> for Query {
    fn from(request: &ArtistMvRequest) -> Self {
        Query::new()
            .param("id", &request.id.to_string())
            .param("limit", &request.limit.to_string())
            .param("offset", &request.offset.to_string())
    }
}

/// MV 详情请求。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MvDetailRequest {
    mvid: u64,
}

impl MvDetailRequest {
    pub fn new(mvid: u64) -> Self {
        Self { mvid }
    }
}

impl From<&MvDetailRequest> for Query {
    fn from(request: &MvDetailRequest) -> Self {
        Query::new().param("mvid", &request.mvid.to_string())
    }
}

/// 相似 MV 请求；以 MV ID 为种子。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimiMvRequest {
    mvid: u64,
}

impl SimiMvRequest {
    pub fn new(mvid: u64) -> Self {
        Self { mvid }
    }
}

impl From<&SimiMvRequest> for Query {
    fn from(request: &SimiMvRequest) -> Self {
        Query::new().param("mvid", &request.mvid.to_string())
    }
}

/// MV 播放地址请求；未显式指定时默认请求 720p。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MvUrlRequest {
    id: u64,
    resolution: Option<u32>,
}

impl MvUrlRequest {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            resolution: Some(720),
        }
    }

    pub fn with_resolution(mut self, resolution: u32) -> Self {
        self.resolution = Some(resolution);
        self
    }
}

impl From<&MvUrlRequest> for Query {
    fn from(request: &MvUrlRequest) -> Self {
        let mut query = Query::new().param("id", &request.id.to_string());
        if let Some(resolution) = request.resolution {
            query = query.param("r", &resolution.to_string());
        }
        query
    }
}

/// MV 可选清晰度；`resolution` 可能是字符串或数字，这里统一成字符串。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MvResolution {
    pub resolution: String,
    pub br: u32,
    pub size: u64,
}

impl MvResolution {
    fn height(&self) -> Option<u32> {
        resolution_height(&self.resolution)
    }
}

/// MV 详情。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MvDetail {
    pub id: u64,
    pub name: String,
    pub artist_name: String,
    pub cover_url: String,
    pub duration_ms: u64,
    pub publish_time: String,
    pub description: String,
    pub play_count: u64,
    pub resolutions: Vec<MvResolution>,
}

impl MvDetail {
    /// 选择不超过 `max_height` 的最高清晰度；没有更低档时退回最低可用档。
    pub fn preferred_resolution(&self, max_height: u32) -> Option<u32> {
        let heights = self.resolution_heights();
        heights
            .iter()
            .copied()
            .find(|height| *height <= max_height)
            .or_else(|| heights.last().copied())
    }

    /// 接口提供的清晰度高度，去重后降序排列。
    pub fn resolution_heights(&self) -> Vec<u32> {
        let mut heights: Vec<u32> = self
            .resolutions
            .iter()
            .filter_map(MvResolution::height)
            .collect();
        heights.sort_unstable_by(|a, b| b.cmp(a));
        heights.dedup();
        heights
    }
}

/// 解析后的 MV 播放地址。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MvStream {
    pub url: String,
    pub resolution: Option<u32>,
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
/// 歌曲详情分块并发上限；同时在途数仍受 `MusicService` 共享请求闸门约束。
const SONG_DETAILS_CONCURRENCY: usize = 3;
/// 心动模式一次生成的推荐数量；`ncm-api-rs` 的缺省值是 1。
const HEARTBEAT_RECOMMENDATION_COUNT: u32 = 20;

/// `songs_by_ids_report` 的结果：可用歌曲、可重试的失败 ID 与首个分块错误。
#[derive(Debug)]
pub struct SongLookup {
    pub songs: Vec<Song>,
    /// 因网络分块失败而未解析的请求 ID（按输入顺序去重）。
    pub failed_ids: Vec<u64>,
    /// 首个分块错误；全部分块成功或全部命中缓存时为 `None`。
    pub error: Option<ServiceError>,
}

impl SongLookup {
    /// 只接受完整结果：存在失败 ID 时按错误处理，供不能静默漏行的列表调用方使用。
    ///
    /// 部分成功时已取回的歌曲已写入元数据缓存，重试只会请求失败分块。
    pub fn into_complete_songs(self) -> Result<Vec<Song>, ServiceError> {
        if self.failed_ids.is_empty() {
            Ok(self.songs)
        } else {
            Err(self.error.unwrap_or_else(|| {
                ServiceError::Request(format!("{} 首歌曲详情未加载", self.failed_ids.len()))
            }))
        }
    }
}

impl MusicService {
    /// 当前登录用户；未登录返回 `None`。
    pub async fn login_status(&self) -> Result<Option<UserProfile>, ServiceError> {
        let response = self.request(self.api().login_status(&Query::new())).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(login_status_profile(&body))
    }

    /// 用户详情；接口返回空资料时返回 `None`。
    pub async fn user_detail(
        &self,
        request: &UserRequest,
    ) -> Result<Option<UserProfile>, ServiceError> {
        let response = self
            .request(self.api().user_detail(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(profile_from(&body, &["profile"]))
    }

    /// 退出登录：先通知服务端，再清除本地 cookie。
    pub async fn logout(&mut self) -> Result<(), ServiceError> {
        let response = self.request(self.api().logout(&Query::new())).await?;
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
        let response = self
            .request(self.api().user_playlist(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        Ok(playlists_from(&decode(response.body)?, &["playlist"]))
    }

    /// 当前用户创建的歌单；过滤「我喜欢的音乐」与非本人创建的条目，保持接口顺序。
    pub async fn created_playlists(
        &self,
        request: &UserPlaylistRequest,
    ) -> Result<Vec<CatalogPlaylist>, ServiceError> {
        let response = self
            .request(self.api().user_playlist_create(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(created_playlists_from(&body, request.uid))
    }

    /// 普通用户公开资料；缺少 `profile` 或 uid 为 0 时视为响应异常。
    pub async fn user_profile(&self, request: &UserRequest) -> Result<UserDetail, ServiceError> {
        let response = self
            .request(self.api().user_detail(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        user_detail_from(&body)
            .ok_or_else(|| ServiceError::MalformedResponse("用户详情响应缺少 profile".to_string()))
    }

    /// 用户歌单分页；`playlist` 缺失时继续兼容 `data.playlist` 包装。
    pub async fn user_playlists_page(
        &self,
        request: &UserPlaylistRequest,
    ) -> Result<CatalogPage<CatalogPlaylist>, ServiceError> {
        let response = self
            .request(self.api().user_playlist(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(user_playlists_page_from(
            &body,
            request.limit,
            request.offset,
        ))
    }

    /// 用户关注列表。
    pub async fn user_following(
        &self,
        request: &UserFollowRequest,
    ) -> Result<CatalogPage<UserSummary>, ServiceError> {
        let response = self
            .request(self.api().user_follows(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let items = users_from(&body, &["follow"]);
        Ok(user_summary_page(
            body,
            items,
            request.limit,
            request.offset,
        ))
    }

    /// 用户粉丝列表。
    pub async fn user_followers(
        &self,
        request: &UserFollowRequest,
    ) -> Result<CatalogPage<UserSummary>, ServiceError> {
        let response = self
            .request(self.api().user_followeds(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let items = users_from(&body, &["followeds", "follow"]);
        Ok(user_summary_page(
            body,
            items,
            request.limit,
            request.offset,
        ))
    }

    /// 「我喜欢的音乐」歌单 ID；服务端用 `specialType == 5` 标记该歌单。
    /// 没有登录或账号没有该歌单时返回 `None`。
    pub async fn favorite_playlist_id(
        &self,
        request: &UserPlaylistRequest,
    ) -> Result<Option<u64>, ServiceError> {
        let response = self
            .request(self.api().user_playlist(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        Ok(favorite_playlist_id_from(&decode(response.body)?))
    }

    /// “我喜欢的音乐”歌曲 ID 列表。
    pub async fn liked_song_ids(&self, request: &UserRequest) -> Result<Vec<u64>, ServiceError> {
        let response = self
            .request(self.api().likelist(&query_from(request)))
            .await?;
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

    /// 已知红心歌单 ID 时跳过 `user_playlist(limit=1000)` 发现步骤。
    pub async fn ordered_liked_song_ids_with_playlist(
        &self,
        request: &UserRequest,
        playlist_id: u64,
    ) -> Result<Vec<u64>, ServiceError> {
        let liked = self.liked_song_ids(request).await?;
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
        Ok(ordered_liked_song_ids_from(&liked, &detail))
    }

    /// 心动模式推荐歌曲：先取服务端返回的歌曲 ID，再复用详情接口转成 `Song`。
    /// `favorite_playlist_id` 只能来自 `favorite_playlist_id`，否则服务端会拒绝。
    pub async fn heartbeat_songs(
        &self,
        seed_song_id: u64,
        favorite_playlist_id: u64,
    ) -> Result<Vec<Song>, ServiceError> {
        let request = HeartbeatRequest::new(seed_song_id, favorite_playlist_id);
        let response = self
            .request(self.api().playmode_intelligence_list(&query_from(&request)))
            .await?;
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
    ///
    /// 保留签名包装 `songs_by_ids_report`：全部网络分块失败时返回错误；
    /// 部分分块失败时仍返回已成功解析的歌曲，缺失项跳过；结果按传入 ID 排序。
    pub async fn songs_by_ids(&self, ids: &[u64]) -> Result<Vec<Song>, ServiceError> {
        match self.songs_by_ids_report(ids).await {
            Ok(report) => Ok(report.songs),
            Err(error) => Err(error),
        }
    }

    /// 按 ID 批量取歌曲详情，并报告失败分块里的可重试 ID。
    ///
    /// 先确保元数据缓存加载完成，命中缓存的 ID 不再请求网络；只对未命中的
    /// 唯一 ID 按 50 分块、并发上限 3 拉取。鉴权类错误立即取消其余分块并返回；
    /// 其它分块失败继续执行，全部网络分块失败时返回首个错误，部分成功时返回
    /// `Ok(SongLookup)` 并在 `failed_ids` 中列出失败分块里的请求 ID。
    pub async fn songs_by_ids_report(&self, ids: &[u64]) -> Result<SongLookup, ServiceError> {
        let service = self.clone();
        lookup_songs_with(
            &self.song_meta,
            ids,
            SONG_DETAILS_CONCURRENCY,
            move |missing| {
                let service = service.clone();
                async move {
                    let request = SongDetailsRequest::new(missing);
                    service.song_details(&request).await
                }
            },
        )
        .await
    }

    /// 相似歌曲：返回 `Song` 列表并保持服务端推荐顺序。
    pub async fn similar_songs(
        &self,
        request: &SimiSongRequest,
    ) -> Result<Vec<Song>, ServiceError> {
        let response = self
            .request(self.api().simi_song(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let songs = similar_songs_from(&decode(response.body)?);
        self.song_meta.remember_songs(&songs);
        Ok(songs)
    }

    /// 最近播放的歌曲，来自 `record_recent_song`；首页只取前几条。
    pub async fn recently_played_songs(&self, limit: u32) -> Result<Vec<Song>, ServiceError> {
        let query = Query::new().param("limit", &limit.to_string());
        let response = self.request(self.api().record_recent_song(&query)).await?;
        check_response(&response.status, &response.body)?;
        let songs = recent_songs_from(&decode(response.body)?);
        self.song_meta.remember_songs(&songs);
        Ok(songs)
    }

    /// 最近播放的歌曲（一周内），来自 `user_record` 的 `weekData`。
    pub async fn recent_songs(
        &self,
        request: &UserRequest,
    ) -> Result<Vec<SearchSong>, ServiceError> {
        let mut query = query_from(request);
        query = query.param("type", "1");
        let response = self.request(self.api().user_record(&query)).await?;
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
        let response = self
            .request(self.api().album_sublist(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        Ok(albums_from(&decode(response.body)?, &["data"]))
    }

    /// 推荐歌单，用于 Discover 页。
    pub async fn recommended_playlists(
        &self,
        request: &PageRequest,
    ) -> Result<Vec<CatalogPlaylist>, ServiceError> {
        let response = self
            .request(self.api().personalized(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        Ok(playlists_from(&decode(response.body)?, &["result"]))
    }

    /// 每日推荐歌曲，用于 Discover 页的 Hero。
    pub async fn recommended_songs(&self) -> Result<Vec<Song>, ServiceError> {
        let response = self
            .request(self.api().recommend_songs(&Query::new()))
            .await?;
        check_response(&response.status, &response.body)?;
        let songs = daily_songs_from(&decode(response.body)?);
        self.song_meta.remember_songs(&songs);
        Ok(songs)
    }

    /// 推荐新音乐；游客态的 Discover Hero 使用它，不需要登录。
    pub async fn recommended_new_songs(&self, limit: u32) -> Result<Vec<Song>, ServiceError> {
        let query = Query::new().param("limit", &limit.to_string());
        let response = self
            .request(self.api().personalized_newsong(&query))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let items = body
            .get("result")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let songs: Vec<Song> = decode_songs(&items)
            .into_iter()
            .map(song_from_search)
            .collect();
        self.song_meta.remember_songs(&songs);
        Ok(songs)
    }

    /// 曲风列表；返回 `(tagId, tagName)`，供场景 chip 与磁贴使用。
    pub async fn style_tags(&self) -> Result<Vec<(u64, String)>, ServiceError> {
        let response = self.request(self.api().style_list(&Query::new())).await?;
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
        let response = self.request(self.api().style_song(&query)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let items = style_songs_from(&body);
        self.song_meta.remember_songs(&items);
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
        let response = self.request(self.api().style_playlist(&query)).await?;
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

    /// 歌单分类树；顺序沿用接口 `sub` 数组，保证一级/二级 chip 稳定。
    pub async fn playlist_categories(&self) -> Result<Vec<PlaylistCategory>, ServiceError> {
        let response = self
            .request(self.api().playlist_catlist(&Query::new()))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(playlist_categories_from(&body))
    }

    /// 网友精选碟；`order` 取 "hot"/"new"，按 `offset` 分页。
    pub async fn top_playlists(
        &self,
        cat: &str,
        order: &str,
        limit: u32,
        offset: u32,
    ) -> Result<CatalogPage<CatalogPlaylist>, ServiceError> {
        let query = Query::new()
            .param("cat", cat)
            .param("order", order)
            .param("limit", &limit.to_string())
            .param("offset", &offset.to_string());
        let response = self.request(self.api().top_playlist(&query)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let mut items = playlists_from(&body, &["playlists"]);
        if items.is_empty() {
            items = playlists_from(&body, &["data", "playlists"]);
        }
        let next_cursor = offset as u64 + items.len() as u64;
        Ok(CatalogPage {
            has_more: page_has_more_from(&body, items.len(), limit, offset),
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
        let response = self
            .request(self.api().top_playlist_highquality(&query))
            .await?;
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

    /// 全部榜单 v2：按接口分类返回分组、榜单摘要与前几首预览曲目。
    ///
    /// 响应格式异常或分组缺失时返回空列表，不当作请求失败。
    pub async fn chart_groups(&self) -> Result<Vec<CatalogChartGroup>, ServiceError> {
        let response = self
            .request(self.api().toplist_detail_v2(&Query::new()))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(chart_groups_from(&body))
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
        let response = self.request(self.api().album_new(&query)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let mut albums = albums_from(&body, &["albums"]);
        if albums.is_empty() {
            albums = albums_from(&body, &["data", "albums"]);
        }
        Ok(albums)
    }

    /// 新歌速递；`area_type` 为接口 `type`（全部 0 / 华语 7 / 欧美 96 / 日本 8 / 韩国 16）。
    pub async fn new_songs(&self, area_type: u32) -> Result<Vec<Song>, ServiceError> {
        let query = Query::new().param("type", &area_type.to_string());
        let response = self.request(self.api().top_song(&query)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let songs = new_songs_from(&body);
        self.song_meta.remember_songs(&songs);
        Ok(songs)
    }

    /// 最新 MV；`mv_first` 不支持 offset，改用 `mv_all`（`order=最新`）按 offset 分页。
    ///
    /// `area` 为空时使用「全部」；其他值为 全部 / 内地 / 港台 / 欧美 / 日本 / 韩国。
    pub async fn latest_mvs(
        &self,
        area: &str,
        limit: u32,
        offset: u32,
    ) -> Result<CatalogPage<ArtistMv>, ServiceError> {
        let area = if area.trim().is_empty() {
            "全部"
        } else {
            area
        };
        let query = Query::new()
            .param("area", area)
            .param("type", "全部")
            .param("order", "最新")
            .param("limit", &limit.to_string())
            .param("offset", &offset.to_string());
        let response = self.request(self.api().mv_all(&query)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(latest_mvs_page_from(&body, limit, offset))
    }

    /// 热门新碟；`top_album` 返回完整周榜/月榜数组，服务层按 `offset` / `limit` 切片分页。
    ///
    /// 实测周榜 `weekData` 只在 `area=ALL` 时返回，且接口忽略 `limit` / `offset`；
    /// 因此周榜固定请求全部地区，再按条目的 `areaId` 过滤目标地区。
    pub async fn hot_albums(
        &self,
        area: &str,
        period: HotAlbumPeriod,
        limit: u32,
        offset: u32,
    ) -> Result<CatalogPage<CatalogAlbum>, ServiceError> {
        let query_area = match period {
            HotAlbumPeriod::Week => "ALL",
            HotAlbumPeriod::Month => area,
        };
        let query = Query::new()
            .param("area", query_area)
            .param("type", "hot")
            .param("limit", &limit.to_string())
            .param("offset", &offset.to_string());
        let response = self.request(self.api().top_album(&query)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(hot_albums_page_from(&body, period, limit, offset, area))
    }

    /// 专辑详情：接口给出标题、艺人与曲目 ID。
    pub async fn album_detail(&self, request: &AlbumRequest) -> Result<AlbumDetail, ServiceError> {
        let response = self.request(self.api().album(&query_from(request))).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(album_detail_from(&body))
    }

    /// 专辑动态信息：收藏、评论、分享数不参与曲目详情的成败。
    pub async fn album_dynamic(
        &self,
        request: &AlbumRequest,
    ) -> Result<AlbumDynamic, ServiceError> {
        let response = self
            .request(self.api().album_detail_dynamic(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(album_dynamic_from(&body))
    }

    /// 歌手专辑：文档没有“相似专辑”接口，同艺人专辑是最接近的真实数据源。
    pub async fn artist_albums(
        &self,
        request: &ArtistAlbumRequest,
    ) -> Result<Vec<CatalogAlbum>, ServiceError> {
        let response = self
            .request(self.api().artist_album(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let mut albums = albums_from(&body, &["hotAlbums"]);
        let artist = text_at(&body, &["artist", "name"]);
        let artist_id = nested(&body, &["artist", "id"])
            .and_then(Value::as_u64)
            .unwrap_or(0);
        if !artist.is_empty() || artist_id != 0 {
            for album in &mut albums {
                if album.artist.is_empty() {
                    album.artist = artist.clone();
                }
                if album.artist_id == 0 {
                    album.artist_id = artist_id;
                }
            }
        }
        Ok(albums)
    }

    /// 艺人详情：完整介绍与基础资料并行请求；详情失败仍返回错误，
    /// 介绍失败或为空时继续回退 `briefDesc`。
    pub async fn artist_detail(
        &self,
        request: &ArtistRequest,
    ) -> Result<ArtistDetail, ServiceError> {
        let detail_load = async {
            let response = self
                .request(self.api().artist_detail(&query_from(request)))
                .await?;
            check_response(&response.status, &response.body)?;
            let body: Value = decode(response.body)?;
            let detail = artist_detail_from(&body);
            if detail.id == 0 {
                return Err(ServiceError::MalformedResponse(
                    "艺人详情响应缺少 artist".to_string(),
                ));
            }
            Ok::<_, ServiceError>(detail)
        };
        let description_load = async {
            match self.artist_description(request).await {
                Ok(description) if !description.is_empty() => Some(description),
                _ => None,
            }
        };
        tokio::pin!(detail_load);
        tokio::pin!(description_load);
        let (mut detail, description) = tokio::select! {
            detail = &mut detail_load => {
                let detail = detail?;
                (detail, description_load.await)
            }
            description = &mut description_load => {
                let detail = detail_load.await?;
                (detail, description)
            }
        };
        if let Some(description) = description {
            detail.description = description;
        }
        Ok(detail)
    }

    /// 艺人介绍：返回纯文本段落；没有介绍时回退 `briefDesc`。
    pub async fn artist_description(
        &self,
        request: &ArtistRequest,
    ) -> Result<String, ServiceError> {
        let response = self
            .request(self.api().artist_desc(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(artist_description_from(&body))
    }

    /// 艺人热门/全部歌曲，复用搜索歌曲的归一化逻辑。
    pub async fn artist_songs(
        &self,
        request: &ArtistSongRequest,
    ) -> Result<CatalogPage<Song>, ServiceError> {
        let response = self
            .request(self.api().artist_songs(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let page = artist_songs_page_from(&body, request.limit, request.offset);
        self.song_meta.remember_songs(&page.items);
        Ok(page)
    }

    /// 艺人 MV 列表。
    pub async fn artist_mvs(
        &self,
        request: &ArtistMvRequest,
    ) -> Result<CatalogPage<ArtistMv>, ServiceError> {
        let response = self
            .request(self.api().artist_mv(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(artist_mvs_page_from(&body, request.limit, request.offset))
    }

    /// 相似 MV：返回 `ArtistMv` 列表并保持服务端顺序。
    pub async fn similar_mvs(
        &self,
        request: &SimiMvRequest,
    ) -> Result<Vec<ArtistMv>, ServiceError> {
        let response = self
            .request(self.api().simi_mv(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        Ok(similar_mvs_from(&decode(response.body)?))
    }

    /// MV 详情；`data` 对象或顶层 payload 都兼容。
    pub async fn mv_detail(&self, request: &MvDetailRequest) -> Result<MvDetail, ServiceError> {
        let response = self
            .request(self.api().mv_detail(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(mv_detail_from(&body))
    }

    /// MV 播放地址。空 URL 表示无版权或会员限制。
    pub async fn mv_url(&self, request: &MvUrlRequest) -> Result<MvStream, ServiceError> {
        let response = self
            .request(self.api().mv_url(&query_from(request)))
            .await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        mv_stream_from(&body)
    }

    /// 最新专辑（`album_newest`）。
    pub async fn newest_albums(&self) -> Result<Vec<CatalogAlbum>, ServiceError> {
        let response = self.request(self.api().album_newest(&Query::new())).await?;
        check_response(&response.status, &response.body)?;
        Ok(albums_from(&decode(response.body)?, &["albums"]))
    }

    /// 新建歌单，返回新歌单 ID。
    pub async fn create_playlist(&self, name: impl AsRef<str>) -> Result<u64, ServiceError> {
        let query = Query::new().param("name", name.as_ref());
        let response = self.request(self.api().playlist_create(&query)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        body.get("id")
            .and_then(Value::as_u64)
            .ok_or_else(|| ServiceError::MalformedResponse("新建歌单响应缺少 id".to_string()))
    }

    /// 删除歌单。
    pub async fn delete_playlist(&self, id: u64) -> Result<(), ServiceError> {
        let query = Query::new().param("id", &id.to_string());
        let response = self.request(self.api().playlist_delete(&query)).await?;
        check_response(&response.status, &response.body)?;
        Ok(())
    }

    /// 向歌单添加一首歌曲；`pid` 一次只能指定一个歌单。
    pub async fn add_song_to_playlist(
        &self,
        playlist_id: u64,
        song_id: u64,
    ) -> Result<(), ServiceError> {
        let query = add_song_to_playlist_query(playlist_id, song_id);
        let response = self.request(self.api().playlist_tracks(&query)).await?;
        check_response(&response.status, &response.body)?;
        Ok(())
    }

    /// 更新歌单名称。单字段请求，不存在跨字段的部分成功。
    ///
    /// 请求失败时重读一次详情：如果服务端已经是目标值，说明写入其实生效、
    /// 只是响应丢失，按成功返回；否则原样返回错误。
    pub async fn update_playlist_name(&self, id: u64, name: &str) -> Result<(), ServiceError> {
        let result = self.request_playlist_name_update(id, name).await;
        self.confirm_playlist_update(id, result, |playlist| playlist.name() == name)
            .await
    }

    /// 更新歌单简介。失败时同样用一次重读消除“响应丢失”的不确定性。
    pub async fn update_playlist_description(
        &self,
        id: u64,
        description: &str,
    ) -> Result<(), ServiceError> {
        let result = self
            .request_playlist_description_update(id, description)
            .await;
        self.confirm_playlist_update(id, result, |playlist| {
            playlist.meta().description == description
        })
        .await
    }

    /// 更新歌单标签。失败时同样用一次重读消除“响应丢失”的不确定性。
    pub async fn update_playlist_tags(&self, id: u64, tags: &str) -> Result<(), ServiceError> {
        let result = self.request_playlist_tags_update(id, tags).await;
        self.confirm_playlist_update(id, result, |playlist| {
            playlist.meta().tags.join(";") == tags
        })
        .await
    }

    /// 写请求失败后的确认：会话失效时不做重读，其余错误用服务端详情判断
    /// 目标值是否已经落地，避免把“已生效但响应丢失”误报为失败。
    async fn confirm_playlist_update(
        &self,
        id: u64,
        result: Result<(), ServiceError>,
        applied: impl Fn(&Playlist) -> bool,
    ) -> Result<(), ServiceError> {
        let Err(error) = result else {
            return Ok(());
        };
        if matches!(error, ServiceError::AuthRequired(_)) {
            return Err(error);
        }
        match self.playlist_detail(&PlaylistDetailRequest::new(id)).await {
            Ok(current) if applied(&current) => Ok(()),
            _ => Err(error),
        }
    }

    async fn request_playlist_name_update(&self, id: u64, name: &str) -> Result<(), ServiceError> {
        let query = Query::new()
            .param("id", &id.to_string())
            .param("name", name);
        let response = self
            .request(self.api().playlist_name_update(&query))
            .await?;
        check_response(&response.status, &response.body)
    }

    async fn request_playlist_description_update(
        &self,
        id: u64,
        description: &str,
    ) -> Result<(), ServiceError> {
        let query = Query::new()
            .param("id", &id.to_string())
            .param("desc", description);
        let response = self
            .request(self.api().playlist_desc_update(&query))
            .await?;
        check_response(&response.status, &response.body)
    }

    async fn request_playlist_tags_update(&self, id: u64, tags: &str) -> Result<(), ServiceError> {
        let query = Query::new()
            .param("id", &id.to_string())
            .param("tags", tags);
        let response = self
            .request(self.api().playlist_tags_update(&query))
            .await?;
        check_response(&response.status, &response.body)
    }

    /// 收藏或取消收藏歌单。
    pub async fn subscribe_playlist(&self, id: u64, subscribe: bool) -> Result<(), ServiceError> {
        let query = Query::new()
            .param("id", &id.to_string())
            .param("t", if subscribe { "1" } else { "2" });
        let response = self.request(self.api().playlist_subscribe(&query)).await?;
        check_response(&response.status, &response.body)?;
        Ok(())
    }

    /// 收藏或取消收藏专辑，用于详情页的“In your library”按钮。
    pub async fn subscribe_album(&self, id: u64, subscribe: bool) -> Result<(), ServiceError> {
        let query = Query::new()
            .param("id", &id.to_string())
            .param("t", if subscribe { "1" } else { "2" });
        let response = self.request(self.api().album_sub(&query)).await?;
        check_response(&response.status, &response.body)?;
        Ok(())
    }

    /// 关注或取消关注用户（歌手账号同为用户）。
    pub async fn follow_user(&self, uid: u64, follow: bool) -> Result<(), ServiceError> {
        let query = Query::new()
            .param("id", &uid.to_string())
            .param("t", if follow { "1" } else { "0" });
        let response = self.request(self.api().follow(&query)).await?;
        check_response(&response.status, &response.body)?;
        Ok(())
    }

    /// 收藏或取消收藏歌手。
    pub async fn subscribe_artist(&self, id: u64, subscribe: bool) -> Result<(), ServiceError> {
        let query = Query::new()
            .param("id", &id.to_string())
            .param("t", if subscribe { "1" } else { "0" });
        let response = self.request(self.api().artist_sub(&query)).await?;
        check_response(&response.status, &response.body)?;
        Ok(())
    }
}

/// 按分块顺序重组结果：并发只改变完成时间，返回顺序仍与输入分块一致。
fn order_songs_by_ids(ids: &[u64], songs: Vec<Song>) -> Vec<Song> {
    let mut by_id: std::collections::HashMap<u64, Song> =
        songs.into_iter().map(|song| (song.id(), song)).collect();
    ids.iter().filter_map(|id| by_id.remove(id)).collect()
}

/// 有界并发的分块拉取，支持部分成功语义。
///
/// 先填满并发窗口，结果始终按输入分块顺序排列、与输入一一对应。普通分块错误
/// 只记录在该分块的 `Err` 中，其余分块继续执行；鉴权类错误或任务异常终止会
/// 立即取消其余任务并作为外层 `Err` 返回。
async fn fetch_chunks_bounded<T, F, Fut>(
    chunks: Vec<Vec<u64>>,
    concurrency: usize,
    fetch: F,
) -> Result<Vec<Result<Vec<T>, ServiceError>>, ServiceError>
where
    T: Send + 'static,
    F: Fn(Vec<u64>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<T>, ServiceError>> + Send + 'static,
{
    let concurrency = concurrency.max(1);
    let chunk_count = chunks.len();
    let mut results: Vec<Option<Result<Vec<T>, ServiceError>>> =
        (0..chunk_count).map(|_| None).collect();
    let mut pending = chunks.into_iter().enumerate();
    let fetch = Arc::new(fetch);
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        while tasks.len() < concurrency {
            let Some((index, ids)) = pending.next() else {
                break;
            };
            let fetch = Arc::clone(&fetch);
            tasks.spawn(async move { (index, fetch(ids).await) });
        }
        let Some(joined) = tasks.join_next().await else {
            break;
        };
        match joined {
            Ok((index, Ok(items))) => results[index] = Some(Ok(items)),
            Ok((_, Err(error))) if error.is_auth_required() => {
                tasks.abort_all();
                return Err(error);
            }
            Ok((index, Err(error))) => results[index] = Some(Err(error)),
            Err(error) => {
                tasks.abort_all();
                return Err(ServiceError::Request(format!("并发请求异常终止：{error}")));
            }
        }
    }
    Ok(results
        .into_iter()
        .map(|result| {
            result.unwrap_or_else(|| Err(ServiceError::Request("分块请求未返回".to_string())))
        })
        .collect())
}

/// `songs_by_ids_report` 的核心流程：缓存优先、分块拉取、部分成功与失败归类。
///
/// `fetch` 接收未命中缓存的 ID 分块并返回 `SearchSong` 详情；抽成独立函数
/// 便于用假分块覆盖失败、鉴权与并发语义。
async fn lookup_songs_with<F, Fut>(
    cache: &SongMetaCache,
    ids: &[u64],
    concurrency: usize,
    fetch: F,
) -> Result<SongLookup, ServiceError>
where
    F: Fn(Vec<u64>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Vec<Arc<SearchSong>>, ServiceError>> + Send + 'static,
{
    cache.ensure_loaded().await;
    if ids.is_empty() {
        return Ok(SongLookup {
            songs: Vec::new(),
            failed_ids: Vec::new(),
            error: None,
        });
    }

    let mut unique_ids = Vec::with_capacity(ids.len());
    let mut seen = std::collections::HashSet::with_capacity(ids.len());
    for &id in ids {
        if seen.insert(id) {
            unique_ids.push(id);
        }
    }

    let mut resolved: Vec<Song> = Vec::new();
    let mut missing = Vec::new();
    for &id in &unique_ids {
        match cache.get(id) {
            Some(song) => resolved.push(song),
            None => missing.push(id),
        }
    }
    if missing.is_empty() {
        return Ok(SongLookup {
            songs: order_songs_by_ids(ids, resolved),
            failed_ids: Vec::new(),
            error: None,
        });
    }

    let chunks: Vec<Vec<u64>> = missing
        .chunks(SONG_DETAILS_BATCH)
        .map(|chunk| chunk.to_vec())
        .collect();
    let results = fetch_chunks_bounded(chunks.clone(), concurrency, fetch).await?;

    let mut first_error: Option<ServiceError> = None;
    let mut failed_ids_set = std::collections::HashSet::new();
    let mut succeeded_chunks = 0usize;
    for (chunk, result) in chunks.iter().zip(results) {
        match result {
            Ok(search_songs) => {
                succeeded_chunks += 1;
                for search_song in search_songs {
                    let song = song_from_search_ref(&search_song);
                    cache.remember(&song);
                    resolved.push(song);
                }
            }
            Err(error) => {
                first_error.get_or_insert(error);
                failed_ids_set.extend(chunk.iter().copied());
            }
        }
    }
    if succeeded_chunks == 0 {
        return Err(first_error
            .unwrap_or_else(|| ServiceError::Request("歌曲详情分块全部失败".to_string())));
    }
    let failed_ids = unique_ids
        .into_iter()
        .filter(|id| failed_ids_set.contains(id))
        .collect();
    Ok(SongLookup {
        songs: order_songs_by_ids(ids, resolved),
        failed_ids,
        error: first_error,
    })
}

/// 每日推荐：真实响应把 `dailySongs` 放在 `data` 下，兼容旧版顶层字段。
fn daily_songs_from(body: &Value) -> Vec<Song> {
    let songs = body
        .pointer("/data/dailySongs")
        .or_else(|| body.get("dailySongs"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    decode_songs(songs)
        .into_iter()
        .map(song_from_search)
        .collect()
}

/// 曲风歌曲：`data.songs[]` 使用与搜索相同的 `id/name/ar/al/dt` 字段。
fn style_songs_from(body: &Value) -> Vec<Song> {
    let songs = body
        .pointer("/data/songs")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    decode_songs(songs)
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

/// 用户详情的真实响应优先放在 `profile`；兼容 `data.profile`、`data` 与裸资料对象。
fn user_detail_from(body: &Value) -> Option<UserDetail> {
    let profile = [
        body.get("profile"),
        nested(body, &["data", "profile"]),
        body.get("data"),
        Some(body),
    ]
    .into_iter()
    .flatten()
    .find(|value| value.is_object())?;

    let uid = first_u64(profile, &[&["userId"], &["uid"]]);
    if uid == 0 {
        return None;
    }
    Some(UserDetail {
        uid,
        nickname: first_text(profile, &[&["nickname"], &["name"]]),
        avatar_url: first_text(profile, &[&["avatarUrl"], &["avatar"]]),
        signature: first_text(profile, &[&["signature"]]),
        playlist_count: first_u64(profile, &[&["playlistCount"], &["playlist_count"]]),
        follows: first_u64(profile, &[&["follows"], &["followCount"]]),
        followeds: first_u64(profile, &[&["followeds"], &["followedCount"], &["fans"]]),
        level: first_u64(profile, &[&["level"]]),
        followed: first_bool(profile, &[&["followed"]])
            .or_else(|| first_bool(body, &[&["data", "followed"], &["followed"]]))
            .unwrap_or(false),
    })
}

fn user_summary_from(item: &Value) -> Option<UserSummary> {
    let uid = first_u64(item, &[&["userId"], &["uid"]]);
    if uid == 0 {
        return None;
    }
    Some(UserSummary {
        uid,
        nickname: first_text(item, &[&["nickname"], &["name"]]),
        avatar_url: first_text(item, &[&["avatarUrl"], &["avatar"]]),
        followed: first_bool(item, &[&["followed"]]).unwrap_or(false),
    })
}

/// 关注/粉丝数组：兼容 `follow` / `followeds` / `data` / `data.follow` / `data.followeds`。
fn users_from(body: &Value, keys: &[&str]) -> Vec<UserSummary> {
    let mut items = None;
    for key in keys {
        if let Some(list) = body.get(*key).and_then(Value::as_array) {
            items = Some(list);
            break;
        }
    }
    if items.is_none() {
        for key in keys {
            if let Some(list) = nested(body, &["data", key]).and_then(Value::as_array) {
                items = Some(list);
                break;
            }
        }
    }
    if items.is_none() {
        items = body.get("data").and_then(Value::as_array);
    }
    items
        .map(|items| items.iter().filter_map(user_summary_from).collect())
        .unwrap_or_default()
}

fn user_summary_page(
    body: Value,
    items: Vec<UserSummary>,
    limit: u32,
    offset: u32,
) -> CatalogPage<UserSummary> {
    let returned = items.len();
    CatalogPage {
        items,
        next_cursor: offset as u64 + returned as u64,
        has_more: page_has_more_from(&body, returned, limit, offset),
    }
}

/// 创建歌单响应可能是顶层 `playlist`，也可能包在 `data.playlist` 里。
/// 「我喜欢的音乐」（`specialType == 5`）不计入用户创建的普通歌单；
/// `creator_id == 0` 表示接口未提供创建者，保留该条目。
fn created_playlists_from(body: &Value, uid: u64) -> Vec<CatalogPlaylist> {
    let mut playlists = playlists_from(body, &["playlist"]);
    if playlists.is_empty() {
        playlists = playlists_from(body, &["data", "playlist"]);
    }
    playlists.retain(|playlist| {
        !playlist.is_liked && (playlist.creator_id == 0 || playlist.creator_id == uid)
    });
    playlists
}

/// `playlist_tracks(op=add)` 的参数构造；`pid` 只能是一个歌单 ID。
fn add_song_to_playlist_query(playlist_id: u64, song_id: u64) -> Query {
    Query::new()
        .param("op", "add")
        .param("pid", &playlist_id.to_string())
        .param("tracks", &song_id.to_string())
}

fn user_playlists_page_from(body: &Value, limit: u32, offset: u32) -> CatalogPage<CatalogPlaylist> {
    let mut playlists = playlists_from(body, &["playlist"]);
    if playlists.is_empty() {
        playlists = playlists_from(body, &["data", "playlist"]);
    }
    let returned = playlists.len();
    CatalogPage {
        items: playlists,
        next_cursor: offset as u64 + returned as u64,
        has_more: page_has_more_from(body, returned, limit, offset),
    }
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

/// 复用已经取得的红心歌单详情，不重复请求 `playlist_detail`。
pub fn ordered_liked_song_ids_from(
    liked: &[u64],
    playlist: &crate::library::model::Playlist,
) -> Vec<u64> {
    merge_liked_order(liked, playlist.song_ids())
}

fn u64_value(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

/// 榜单 v2：常规结构是顶层 `data` 数组，部分版本把数组包在 `data.data`。
/// 空分组、占位项（id 为 0）与空名称都在此过滤，保持 UI 只展示可用榜单。
fn chart_groups_from(body: &Value) -> Vec<CatalogChartGroup> {
    let groups = body
        .get("data")
        .and_then(Value::as_array)
        .or_else(|| nested(body, &["data", "data"]).and_then(Value::as_array));
    let Some(groups) = groups else {
        return Vec::new();
    };

    let mut result = Vec::with_capacity(groups.len());
    for group in groups {
        let name = group
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if name.is_empty() {
            continue;
        }
        let charts: Vec<CatalogChart> = group
            .get("list")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(chart_from).collect())
            .unwrap_or_default();
        if charts.is_empty() {
            continue;
        }
        result.push(CatalogChartGroup {
            name,
            category_code: first_text(group, &[&["categoryCode"]]),
            charts,
        });
    }
    result
}

fn chart_from(item: &Value) -> Option<CatalogChart> {
    let id = item.get("id").and_then(u64_value)?;
    let name = item.get("name").and_then(Value::as_str)?.trim().to_string();
    if id == 0 || name.is_empty() {
        return None;
    }
    let cover_url = first_text(
        item,
        &[&["coverUrl"], &["newFirstTextCoverUrl"], &["firstCoverUrl"]],
    );
    let update_frequency = item
        .get("updateFrequency")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    Some(CatalogChart {
        id,
        name,
        cover_url,
        update_frequency,
        preview_tracks: chart_preview_tracks(item),
    })
}

fn chart_preview_tracks(item: &Value) -> Vec<CatalogChartTrack> {
    let mut tracks = Vec::new();
    if let Some(items) = item
        .get("trackRankList")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
    {
        for (index, track) in items.iter().enumerate() {
            let title = first_text(track, &[&["songName"], &["name"]]);
            if title.trim().is_empty() {
                continue;
            }
            let artist = first_text(track, &[&["artistName"], &["artist"]]);
            let rank = track
                .get("rank")
                .and_then(u64_value)
                .filter(|rank| *rank > 0)
                .map(|rank| rank as u32)
                .unwrap_or(index as u32 + 1);
            tracks.push(CatalogChartTrack {
                rank,
                title,
                artist,
            });
            if tracks.len() >= 3 {
                break;
            }
        }
    }
    if tracks.is_empty() {
        if let Some(items) = item.get("tracks").and_then(Value::as_array) {
            for (index, track) in items.iter().enumerate() {
                let title = track
                    .get("first")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if title.is_empty() {
                    continue;
                }
                let artist = track
                    .get("second")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                tracks.push(CatalogChartTrack {
                    rank: index as u32 + 1,
                    title,
                    artist,
                });
                if tracks.len() >= 3 {
                    break;
                }
            }
        }
    }
    tracks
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
                    creator_id: item
                        .get("creator")
                        .and_then(|creator| creator.get("userId"))
                        .and_then(u64_value)
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 歌单分类：`categories` 提供分类组名（id -> 组名），`sub` 提供标签。
///
/// 真实接口 `/api/playlist/catalogue` 的形状是
/// `{"categories":{"0":"语种",...}, "sub":[{"name":"华语","category":0}]}`；
/// `category` 是数字 id，组名要从 `categories` 映射取。旧响应直接把组名
/// 写在 `category` 字段、或让 `categories` 的值直接是标签数组，这两种也兼容。
fn playlist_categories_from(body: &Value) -> Vec<PlaylistCategory> {
    let sub = body
        .get("sub")
        .or_else(|| nested(body, &["all", "sub"]))
        .or_else(|| nested(body, &["data", "sub"]))
        .and_then(Value::as_array);
    let categories = body
        .get("categories")
        .or_else(|| nested(body, &["all", "categories"]))
        .or_else(|| nested(body, &["data", "categories"]))
        .and_then(Value::as_object);

    // 先按分类 id 建组；数字 id 排序保证「语种/风格/场景/情感/主题」的稳定顺序。
    let mut groups: Vec<PlaylistCategory> = Vec::new();
    let mut group_index: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    if let Some(map) = categories {
        let mut named: Vec<(&String, &str)> = map
            .iter()
            .filter_map(|(key, value)| {
                let name = value.as_str()?.trim();
                (!name.is_empty()).then_some((key, name))
            })
            .collect();
        named.sort_by_key(|(key, _)| key.parse::<u64>().unwrap_or(u64::MAX));
        for (key, name) in named {
            group_index.insert(key.clone(), groups.len());
            groups.push(PlaylistCategory {
                name: name.to_string(),
                tags: Vec::new(),
            });
        }
    }

    if let Some(items) = sub {
        for item in items {
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim();
            // 「全部」是独立入口，不进入二级标签。
            if name.is_empty() || name == "全部" {
                continue;
            }
            let key = item
                .get("category")
                .and_then(u64_value)
                .map(|id| id.to_string())
                .or_else(|| {
                    item.get("category")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|key| !key.is_empty())
                        .map(str::to_string)
                });
            let Some(key) = key else {
                continue;
            };
            // 没有 `categories` 映射时，兼容旧响应把组名直接写在 `category`。
            let index = group_index.get(&key).copied().unwrap_or_else(|| {
                groups.push(PlaylistCategory {
                    name: key.clone(),
                    tags: Vec::new(),
                });
                group_index.insert(key.clone(), groups.len() - 1);
                groups.len() - 1
            });
            let group = &mut groups[index];
            if !group.tags.iter().any(|tag| tag == name) {
                group.tags.push(name.to_string());
            }
        }
    }

    // 没有任何标签的分类组只会占位，不渲染。
    groups.retain(|group| !group.tags.is_empty());
    if !groups.is_empty() {
        return groups;
    }

    // 旧响应：`categories` 的值直接就是标签数组。
    if let Some(categories) = categories {
        for (name, tags) in categories {
            let name = name.trim();
            let Some(tags) = tags.as_array() else {
                continue;
            };
            let mut seen = std::collections::HashSet::new();
            let tags: Vec<String> = tags
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|tag| !tag.is_empty() && seen.insert(tag.to_string()))
                .map(str::to_string)
                .collect();
            if name.is_empty() || tags.is_empty() {
                continue;
            }
            groups.push(PlaylistCategory {
                name: name.to_string(),
                tags,
            });
        }
    }
    groups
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
        .map(Vec::as_slice)
        .unwrap_or_default();
    let decoded = decode_songs(songs);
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

/// 与 [`album_artist_name`] 对称地读取首位艺人 ID；缺少时返回 `0`。
fn album_artist_id(item: &Value) -> u64 {
    if let Some(id) = nested(item, &["artist", "id"]).and_then(Value::as_u64) {
        return id;
    }
    if let Some(id) = item.get("artist").and_then(Value::as_u64) {
        return id;
    }
    if let Some(id) = item
        .get("artists")
        .and_then(Value::as_array)
        .and_then(|artists| artists.first())
        .and_then(|artist| artist.get("id"))
        .and_then(Value::as_u64)
    {
        return id;
    }
    item.get("album").map(album_artist_id).unwrap_or(0)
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

fn catalog_album_from(item: &Value) -> CatalogAlbum {
    CatalogAlbum {
        id: id_at(item, "id"),
        name: text_at(item, &["name"]),
        artist: album_artist_name(item),
        artist_id: album_artist_id(item),
        cover_url: text_at(item, &["picUrl"]),
        track_count: first_u64(item, &[&["size"], &["songCount"], &["trackCount"]]),
    }
}

fn albums_from(body: &Value, path: &[&str]) -> Vec<CatalogAlbum> {
    nested(body, path)
        .and_then(Value::as_array)
        .map(|items| items.iter().map(catalog_album_from).collect())
        .unwrap_or_default()
}

/// 热门新碟：`weekData` / `monthData` 可能是完整数组，按 `offset` / `limit` 切片；
/// 兼容 `data` 包装与 `albums` / `data.albums` 兜底，并过滤缺 ID 或名称为空的条目。
fn hot_albums_page_from(
    body: &Value,
    period: HotAlbumPeriod,
    limit: u32,
    offset: u32,
    area: &str,
) -> CatalogPage<CatalogAlbum> {
    let key = match period {
        HotAlbumPeriod::Week => "weekData",
        HotAlbumPeriod::Month => "monthData",
    };
    let raw = body
        .get(key)
        .or_else(|| body.get("data").and_then(|data| data.get(key)))
        .or_else(|| body.get("albums"))
        .or_else(|| body.pointer("/data/albums"))
        .or_else(|| body.get("data").filter(|data| data.is_array()))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    // `top_album` 条目的 `areaId` 与新歌接口的 `type` 同值：华语 7 / 欧美 96 / 韩国 16 / 日本 8。
    let area_id = match area {
        "ZH" => Some(7),
        "EA" => Some(96),
        "KR" => Some(16),
        "JP" => Some(8),
        _ => None,
    };
    let all: Vec<CatalogAlbum> = raw
        .iter()
        .filter(|item| {
            area_id.is_none_or(|expected| item.get("areaId").and_then(u64_value) == Some(expected))
        })
        .map(catalog_album_from)
        .filter(|album| album.id != 0 && !album.name.trim().is_empty())
        .collect();
    let start = (offset as usize).min(all.len());
    let end = if limit == 0 {
        start
    } else {
        start.saturating_add(limit as usize).min(all.len())
    };
    CatalogPage {
        items: all[start..end].to_vec(),
        next_cursor: end as u64,
        has_more: end < all.len(),
    }
}

/// 艺人详情的真实响应优先放在 `data.artist`，旧版接口也可能直接在顶层。
fn artist_payload(body: &Value) -> &Value {
    for candidate in [
        nested(body, &["data", "artist"]),
        body.get("artist"),
        body.get("data"),
    ] {
        if let Some(value) = candidate.filter(|value| value.is_object()) {
            return value;
        }
    }
    body
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn artist_detail_from(body: &Value) -> ArtistDetail {
    let artist = artist_payload(body);
    let brief_desc = strip_tags(&first_text(
        artist,
        &[&["briefDesc"], &["brief_description"]],
    ));
    let avatar_url = first_text(
        artist,
        &[
            &["picUrl"],
            &["avatar"],
            &["cover"],
            &["img1v1Url"],
            &["img1v1"],
        ],
    );
    ArtistDetail {
        id: artist.get("id").and_then(u64_value).unwrap_or_default(),
        name: first_text(artist, &[&["name"], &["nickname"]]),
        translated_name: first_text(artist, &[&["trans"], &["translatedName"], &["transName"]]),
        avatar_url: Some(avatar_url).filter(|url| !url.is_empty()),
        brief_desc: brief_desc.clone(),
        // 详情接口不返回完整介绍；先用一句话简介兜底，介绍请求成功后再覆盖。
        description: brief_desc,
        alias: string_list(artist.get("alias")),
        music_count: first_u64(artist, &[&["musicSize"], &["musicCount"], &["songSize"]]),
        album_count: first_u64(artist, &[&["albumSize"], &["albumCount"]]),
        mv_count: first_u64(artist, &[&["mvSize"], &["mvCount"]]),
        followed: first_bool(artist, &[&["followed"], &["follow"]])
            .or_else(|| first_bool(body, &[&["data", "followed"], &["followed"]]))
            .unwrap_or(false),
    }
}

/// `/api/artist/introduction` 的段落位于 `data.intro[].txt`；
/// 保持原有顺序，用空行连接；没有任何段落时回退 `briefDesc`。
fn artist_description_from(body: &Value) -> String {
    let paragraphs: Vec<String> = body
        .pointer("/data/intro")
        .or_else(|| body.get("intro"))
        .or_else(|| body.pointer("/data/introduction"))
        .or_else(|| body.get("introduction"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let text = strip_tags(&first_text(
                        item,
                        &[&["txt"], &["text"], &["content"], &["ti"]],
                    ));
                    (!text.is_empty()).then_some(text)
                })
                .collect()
        })
        .unwrap_or_default();
    if !paragraphs.is_empty() {
        return paragraphs.join("\n\n");
    }
    strip_tags(&first_text(
        body,
        &[
            &["data", "briefDesc"],
            &["briefDesc"],
            &["data", "brief_description"],
            &["brief_description"],
        ],
    ))
}

fn page_has_more_from(body: &Value, returned: usize, limit: u32, offset: u32) -> bool {
    let total = first_u64(body, &[&["total"], &["data", "total"]]);
    let more = first_bool(
        body,
        &[
            &["more"],
            &["data", "more"],
            &["hasMore"],
            &["data", "hasMore"],
        ],
    );
    let has_more = more.unwrap_or_else(|| {
        if total > 0 {
            (offset as u64 + (returned as u64)) < total
        } else {
            limit > 0 && returned as u32 >= limit
        }
    });
    has_more && returned > 0
}

fn artist_songs_page_from(body: &Value, limit: u32, offset: u32) -> CatalogPage<Song> {
    let items = body
        .get("songs")
        .or_else(|| body.pointer("/data/songs"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let songs: Vec<Song> = decode_songs(items)
        .into_iter()
        .map(song_from_search)
        .collect();
    let returned = items.len();
    CatalogPage {
        items: songs,
        next_cursor: offset as u64 + returned as u64,
        has_more: page_has_more_from(body, returned, limit, offset),
    }
}

fn artist_mvs_page_from(body: &Value, limit: u32, offset: u32) -> CatalogPage<ArtistMv> {
    let items = body
        .get("mvs")
        .or_else(|| body.pointer("/data/mvs"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mvs: Vec<ArtistMv> = items
        .iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(u64_value).filter(|id| *id != 0)?;
            Some(ArtistMv {
                id,
                name: first_text(item, &[&["name"], &["title"]]),
                artist_name: mv_artist_name(item),
                cover_url: first_text(
                    item,
                    &[&["imgurl16v9"], &["cover"], &["imgurl"], &["picUrl"]],
                ),
                play_count: first_u64(item, &[&["playCount"], &["play_count"]]),
                duration_ms: first_u64(item, &[&["duration"], &["dt"]]),
            })
        })
        .collect();
    let returned = items.len();
    CatalogPage {
        items: mvs,
        next_cursor: offset as u64 + returned as u64,
        has_more: page_has_more_from(body, returned, limit, offset),
    }
}

/// 相似 MV：兼容顶层 `mvs`、`data.mvs`、裸 `data` 数组与 `data.list`，
/// 并按 id 去重且保持服务端顺序。
fn similar_mvs_from(body: &Value) -> Vec<ArtistMv> {
    mvs_from_body(body)
}

/// 最新 MV 分页：与相似 MV 共用字段解析；优先读取接口的 `hasMore`，
/// 缺失时用返回条数是否满页推断，空页一律视为没有更多。
fn latest_mvs_page_from(body: &Value, limit: u32, offset: u32) -> CatalogPage<ArtistMv> {
    let items = mvs_from_body(body);
    let returned = items.len();
    let has_more = body
        .get("hasMore")
        .and_then(Value::as_bool)
        .unwrap_or(limit > 0 && returned as u32 >= limit)
        && returned > 0;
    CatalogPage {
        items,
        next_cursor: offset as u64 + returned as u64,
        has_more,
    }
}

fn mvs_from_body(body: &Value) -> Vec<ArtistMv> {
    let items = body
        .get("mvs")
        .or_else(|| body.pointer("/data/mvs"))
        .or_else(|| body.get("data").filter(|value| value.is_array()))
        .or_else(|| body.pointer("/data/list"))
        .or_else(|| body.get("result").filter(|value| value.is_array()))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();

    let mut seen = std::collections::HashSet::new();
    items
        .iter()
        .filter_map(|item| {
            let id = first_u64(item, &[&["id"], &["mvid"]]);
            if id == 0 || !seen.insert(id) {
                return None;
            }
            Some(ArtistMv {
                id,
                name: first_text(item, &[&["name"], &["title"]]),
                artist_name: mv_artist_name(item),
                cover_url: first_text(
                    item,
                    &[&["cover"], &["imgurl16v9"], &["picUrl"], &["imgurl"]],
                ),
                play_count: first_u64(item, &[&["playCount"], &["play_count"]]),
                duration_ms: first_u64(item, &[&["duration"], &["dt"]]),
            })
        })
        .collect()
}

/// MV 艺人名：优先扁平字段，缺失时回退 `artists[0].name`。
fn mv_artist_name(item: &Value) -> String {
    let mut name = first_text(item, &[&["artistName"], &["artist_name"]]);
    if name.is_empty() {
        name = item
            .get("artists")
            .and_then(Value::as_array)
            .and_then(|artists| artists.first())
            .and_then(|artist| artist.get("name"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
    }
    name
}

/// MV 详情可能是 `{data:{...}}`，也可能是顶层对象；统一取出数据对象。
fn mv_data(body: &Value) -> &Value {
    body.get("data")
        .filter(|value| value.is_object())
        .unwrap_or(body)
}

/// 数值字段也接受字符串，例如 `publishTime: "2016-01-01"` 不在此列，
/// 但 `playCount: "123"` 应能读出 123。
fn first_scalar_text(value: &Value, paths: &[&[&str]]) -> String {
    paths
        .iter()
        .filter_map(|path| nested(value, path))
        .find_map(|value| match value {
            Value::String(text) if !text.trim().is_empty() => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

fn mv_detail_from(body: &Value) -> MvDetail {
    let data = mv_data(body);
    let mut artist_name = first_text(data, &[&["artistName"], &["artist_name"]]);
    if artist_name.is_empty() {
        artist_name = data
            .get("artists")
            .and_then(Value::as_array)
            .and_then(|artists| artists.first())
            .and_then(|artist| artist.get("name"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
    }

    let resolutions = data
        .get("resolutions")
        .or_else(|| body.get("resolutions"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| MvResolution {
                    resolution: first_scalar_text(item, &[&["resolution"], &["res"]]),
                    br: first_u64(item, &[&["br"], &["bitrate"]]).min(u32::MAX as u64) as u32,
                    size: first_u64(item, &[&["size"]]),
                })
                .collect()
        })
        .unwrap_or_default();

    MvDetail {
        id: first_u64(data, &[&["id"], &["mvid"]]),
        name: first_text(data, &[&["name"], &["title"]]),
        artist_name,
        cover_url: first_text(
            data,
            &[&["cover"], &["picUrl"], &["imgurl16v9"], &["imgurl"]],
        ),
        duration_ms: first_u64(data, &[&["duration"], &["dt"]]),
        publish_time: first_scalar_text(data, &[&["publishTime"], &["publish_time"]]),
        description: strip_tags(&first_text(
            data,
            &[&["desc"], &["description"], &["briefDesc"]],
        )),
        play_count: first_u64(data, &[&["playCount"], &["play_count"]]),
        resolutions,
    }
}

fn mv_stream_from(body: &Value) -> Result<MvStream, ServiceError> {
    let data = mv_data(body);
    let url = first_text(data, &[&["url"]]).trim().to_string();
    if url.is_empty() {
        return Err(no_mv_url());
    }
    let resolution = first_u64(data, &[&["r"], &["br"]]).min(u32::MAX as u64) as u32;
    Ok(MvStream {
        url,
        resolution: (resolution > 0).then_some(resolution),
    })
}

fn no_mv_url() -> ServiceError {
    ServiceError::Api {
        code: 404,
        message: "该 MV 暂无可用播放地址".into(),
    }
}

/// `resolution` 可能是 `"720"`、`"720P"` 或 `"1280x720"`；取第一段数字。
fn resolution_height(value: &str) -> Option<u32> {
    let digits: String = value
        .trim()
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .collect();
    digits.parse::<u32>().ok().filter(|height| *height > 0)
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

/// 新歌速递：真实响应可能是 `data[]`、`data.songs[]`、`songs[]` 或带 `song` 包装的条目。
fn new_songs_from(body: &Value) -> Vec<Song> {
    let items = body
        .pointer("/data/songs")
        .or_else(|| body.get("songs"))
        .or_else(|| body.pointer("/data/list"))
        .or_else(|| body.get("data").filter(|data| data.is_array()))
        .or_else(|| body.get("result").filter(|result| result.is_array()))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();
    decode_songs(items)
        .into_iter()
        .map(song_from_search)
        .filter(|song| song.id() != 0)
        .collect()
}

fn song_from_search(song: SearchSong) -> Song {
    let SearchSong {
        id,
        name,
        artists,
        duration,
        album,
        publish_time,
        ..
    } = song;
    let (artist, artist_id) = match artists.into_iter().next() {
        Some(artist) => (artist.name, (artist.id != 0).then_some(artist.id)),
        None => (String::new(), None),
    };
    let (album_name, cover_url) = match album {
        Some(album) => (album.name, album.pic_url),
        None => (String::new(), None),
    };
    Song::new(id, name, artist, Duration::from_millis(duration))
        .with_artist_id(artist_id)
        .with_meta(album_name, cover_url, publish_time)
}

/// 从共享缓存中的 `Arc<SearchSong>` 构造展示模型：仅复制 `Song` 需要的字段，
/// 不再深拷贝整份详情（其他艺人、封面等）。
pub(super) fn song_from_search_ref(song: &SearchSong) -> Song {
    let first_artist = song.artists.first();
    let artist = first_artist
        .map(|artist| artist.name.clone())
        .unwrap_or_default();
    let artist_id = first_artist.map(|artist| artist.id).filter(|id| *id != 0);
    let album_name = song
        .album
        .as_ref()
        .map(|album| album.name.clone())
        .unwrap_or_default();
    let cover_url = song.album.as_ref().and_then(|album| album.pic_url.clone());
    Song::new(
        song.id,
        song.name.clone(),
        artist,
        Duration::from_millis(song.duration),
    )
    .with_artist_id(artist_id)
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
            SearchSong::deserialize(song).ok()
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
    fn album_artist_id_reads_object_array_and_missing_shapes() {
        let object = serde_json::json!({"artist":{"id":27,"name":"Frank Ocean"}});
        let array = serde_json::json!({"artists":[{"id":31,"name":"SZA"}]});
        let missing = serde_json::json!({"artist":"Frank Ocean"});

        assert_eq!(album_artist_id(&object), 27);
        assert_eq!(album_artist_id(&array), 31);
        assert_eq!(album_artist_id(&missing), 0);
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
    fn chart_groups_parse_all_groups_and_chart_fields() {
        let body = serde_json::json!({
            "code": 200,
            "data": [
                {
                    "name": "官方榜",
                    "categoryCode": "OFFICIAL",
                    "list": [{
                        "id": 19723756,
                        "name": "飙升榜",
                        "coverUrl": "https://p1.music.126.net/a.jpg",
                        "updateFrequency": "每天更新",
                        "trackRankList": [
                            {"trackId": 1, "rank": 1, "songName": "第一首", "artistName": "歌手甲"},
                            {"trackId": 2, "rank": 2, "songName": "第二首", "artistName": "歌手乙"},
                            {"trackId": 3, "rank": 3, "songName": "第三首", "artistName": "歌手丙"},
                            {"trackId": 4, "rank": 4, "songName": "第四首", "artistName": "歌手丁"}
                        ]
                    }]
                },
                {
                    "name": "曲风榜",
                    "categoryCode": "MUSIC_STYLE",
                    "list": [{
                        "id": 2,
                        "name": "民谣榜",
                        "updateFrequency": "",
                        "trackRankList": [],
                        "tracks": [
                            {"first": "民谣一", "second": "民谣歌手一"},
                            {"first": "民谣二", "second": "民谣歌手二"},
                            {"first": "民谣三", "second": "民谣歌手三"},
                            {"first": "民谣四", "second": "民谣歌手四"}
                        ]
                    }]
                }
            ]
        });
        let groups = chart_groups_from(&body);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].name, "官方榜");
        assert_eq!(groups[0].category_code, "OFFICIAL");

        let ranked = &groups[0].charts[0];
        assert_eq!(ranked.id, 19723756);
        assert_eq!(ranked.name, "飙升榜");
        assert_eq!(ranked.cover_url, "https://p1.music.126.net/a.jpg");
        assert_eq!(ranked.update_frequency, "每天更新");
        // 预览最多三首，优先使用 trackRankList 的 rank/songName/artistName。
        assert_eq!(ranked.preview_tracks.len(), 3);
        assert_eq!(ranked.preview_tracks[0].rank, 1);
        assert_eq!(ranked.preview_tracks[0].title, "第一首");
        assert_eq!(ranked.preview_tracks[0].artist, "歌手甲");
        assert_eq!(ranked.preview_tracks[2].rank, 3);

        // trackRankList 为空时回退 tracks 的 first/second，rank 按顺序生成。
        let fallback = &groups[1].charts[0];
        assert!(fallback.cover_url.is_empty());
        assert!(fallback.update_frequency.is_empty());
        assert_eq!(fallback.preview_tracks.len(), 3);
        assert_eq!(fallback.preview_tracks[0].rank, 1);
        assert_eq!(fallback.preview_tracks[0].title, "民谣一");
        assert_eq!(fallback.preview_tracks[0].artist, "民谣歌手一");
        assert_eq!(fallback.preview_tracks[2].rank, 3);
    }

    #[test]
    fn chart_groups_keep_seven_group_order() {
        let groups: Vec<Value> = (0..7)
            .map(|index| {
                serde_json::json!({
                    "name": format!("分组{index}"),
                    "categoryCode": format!("CODE_{index}"),
                    "list": [{"id": index + 1, "name": format!("榜单{index}")}]
                })
            })
            .collect();
        let body = serde_json::json!({"code": 200, "data": groups});
        let parsed = chart_groups_from(&body);
        assert_eq!(parsed.len(), 7);
        assert_eq!(parsed[0].name, "分组0");
        assert_eq!(parsed[6].category_code, "CODE_6");
        assert_eq!(parsed[6].charts[0].id, 7);
    }

    #[test]
    fn chart_groups_filter_placeholders_empty_names_and_empty_groups() {
        let body = serde_json::json!({
            "code": 200,
            "data": [
                {
                    "name": "官方榜",
                    "list": [
                        {"id": 0, "name": "占位"},
                        {"id": 9, "name": "   "},
                        {"id": 8, "name": "有效榜"}
                    ]
                },
                {"name": "空组", "list": [{"id": 0, "name": "占位"}]},
                {"name": " ", "list": [{"id": 7, "name": "有效但分组无名"}]},
                {"name": "没有列表"}
            ]
        });
        let groups = chart_groups_from(&body);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "官方榜");
        assert_eq!(groups[0].charts.len(), 1);
        assert_eq!(groups[0].charts[0].id, 8);
        assert_eq!(groups[0].charts[0].name, "有效榜");
    }

    #[test]
    fn chart_groups_fall_back_cover_fields_and_data_data_path() {
        let body = serde_json::json!({
            "code": 200,
            "data": {
                "data": [{
                    "name": "精选榜",
                    "list": [
                        {
                            "id": 5,
                            "name": "甲榜",
                            "coverUrl": "",
                            "newFirstTextCoverUrl": "https://p2.music.126.net/new.jpg",
                            "firstCoverUrl": "https://p2.music.126.net/first.jpg"
                        },
                        {
                            "id": 6,
                            "name": "乙榜",
                            "firstCoverUrl": "https://p2.music.126.net/fallback.jpg"
                        },
                        {"id": 7, "name": "丙榜"}
                    ]
                }]
            }
        });
        let groups = chart_groups_from(&body);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].charts.len(), 3);
        assert_eq!(
            groups[0].charts[0].cover_url,
            "https://p2.music.126.net/new.jpg"
        );
        assert_eq!(
            groups[0].charts[1].cover_url,
            "https://p2.music.126.net/fallback.jpg"
        );
        assert!(groups[0].charts[2].cover_url.is_empty());
    }

    #[test]
    fn chart_groups_skip_empty_preview_titles() {
        let body = serde_json::json!({
            "code": 200,
            "data": [{
                "name": "官方榜",
                "list": [{
                    "id": 1,
                    "name": "飙升榜",
                    "trackRankList": [
                        {"rank": 1, "songName": "  "},
                        {"rank": 2, "songName": "可用歌曲", "artistName": "歌手"}
                    ]
                }]
            }]
        });
        let groups = chart_groups_from(&body);
        let preview = &groups[0].charts[0].preview_tracks;
        assert_eq!(preview.len(), 1);
        assert_eq!(preview[0].rank, 2);
        assert_eq!(preview[0].title, "可用歌曲");
        assert_eq!(preview[0].artist, "歌手");
    }

    #[test]
    fn chart_groups_tolerate_missing_fields_and_empty_payloads() {
        for raw in [
            r#"{"code":200}"#,
            r#"{"code":200,"data":[]}"#,
            r#"{"code":200,"data":"oops"}"#,
            r#"{"code":200,"data":[null,{},{"name":"","list":[]}]}"#,
        ] {
            let body: Value = serde_json::from_str(raw).unwrap();
            assert!(
                chart_groups_from(&body).is_empty(),
                "unexpected chart groups for {raw}"
            );
        }

        // 榜单缺少预览与频率时仍能解析，字段回退为空而非 panic。
        let bare = serde_json::json!({
            "code": 200,
            "data": [{"name": "官方榜", "list": [{"id": 9, "name": "仅有名称"}]}]
        });
        let groups = chart_groups_from(&bare);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].category_code, "");
        assert!(groups[0].charts[0].cover_url.is_empty());
        assert!(groups[0].charts[0].update_frequency.is_empty());
        assert!(groups[0].charts[0].preview_tracks.is_empty());
    }

    #[test]
    fn catalog_playlist_reads_creator_id_and_defaults_to_zero() {
        let body = serde_json::json!({
            "playlist": [
                {"id": 1, "name": "Own", "creator": {"userId": 42}},
                {"id": 2, "name": "Unknown"},
                {"id": 3, "name": "String id", "creator": {"userId": "7"}}
            ]
        });
        let playlists = playlists_from(&body, &["playlist"]);
        assert_eq!(
            playlists
                .iter()
                .map(|item| item.creator_id)
                .collect::<Vec<_>>(),
            vec![42, 0, 7]
        );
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
    fn liked_order_reuses_existing_playlist_detail() {
        let mut detail = crate::library::model::Playlist::new(22, "我喜欢的音乐");
        for id in [3, 2, 9, 1] {
            detail.push_song(id);
        }
        let liked = [1, 2, 3, 4];
        assert_eq!(
            ordered_liked_song_ids_from(&liked, &detail),
            vec![3, 2, 1, 4]
        );
    }

    #[test]
    fn decode_songs_accepts_song_data_and_bare_wrappers() {
        let items = serde_json::json!([
            {"song": {"id": 1, "name": "wrapped song"}},
            {"data": {"id": 2, "name": "wrapped data"}},
            {"id": 3, "name": "bare", "ar": [{"name": "artist"}], "dt": 1000}
        ]);
        let songs = decode_songs(items.as_array().unwrap());
        assert_eq!(
            songs.iter().map(|song| song.id).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(songs[2].artists[0].name, "artist");
        assert_eq!(songs[2].duration, 1000);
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
    fn song_from_search_keeps_first_artist_id() {
        let items = serde_json::json!([{
            "id": 5,
            "name": "Moon River",
            "ar": [{"id": 42, "name": "Frank Ocean"}, {"id": 43, "name": "Guest"}],
            "al": {"name": "Blonde", "picUrl": "https://cover"},
            "dt": 75000
        }]);
        let songs = decode_songs(items.as_array().unwrap())
            .into_iter()
            .map(song_from_search)
            .collect::<Vec<_>>();
        assert_eq!(songs[0].artist(), "Frank Ocean");
        assert_eq!(songs[0].artist_id(), Some(42));

        let unknown =
            serde_json::json!([{"id": 6, "name": "No artist", "ar": [{"id": 0, "name": "?"}]}]);
        let songs = decode_songs(unknown.as_array().unwrap())
            .into_iter()
            .map(song_from_search)
            .collect::<Vec<_>>();
        assert_eq!(songs[0].artist_id(), None);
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

    #[test]
    fn artist_detail_parses_head_info_payload() {
        let body: Value = serde_json::json!({
            "data": {
                "artist": {
                    "id": 6452,
                    "name": "周杰伦",
                    "trans": "Jay Chou",
                    "picUrl": "https://avatar",
                    "img1v1Url": "https://fallback",
                    "briefDesc": "<p>Singer and songwriter.</p>",
                    "alias": ["Jay", "  ", "周董"],
                    "musicSize": 148,
                    "albumSize": 65,
                    "mvSize": 67,
                    "followed": true
                }
            }
        });
        let detail = artist_detail_from(&body);
        assert_eq!(detail.id, 6452);
        assert_eq!(detail.name, "周杰伦");
        assert_eq!(detail.translated_name, "Jay Chou");
        assert_eq!(detail.avatar_url.as_deref(), Some("https://avatar"));
        assert_eq!(detail.brief_desc, "Singer and songwriter.");
        assert_eq!(detail.description, "Singer and songwriter.");
        assert_eq!(detail.alias, vec!["Jay", "周董"]);
        assert_eq!(detail.music_count, 148);
        assert_eq!(detail.album_count, 65);
        assert_eq!(detail.mv_count, 67);
        assert!(detail.followed);
    }

    #[test]
    fn artist_detail_falls_back_to_avatar_and_defaults_missing_fields() {
        let body: Value = serde_json::json!({
            "artist": {
                "id": 42,
                "name": "Unknown",
                "img1v1Url": "https://fallback"
            }
        });
        let detail = artist_detail_from(&body);
        assert_eq!(detail.id, 42);
        assert_eq!(detail.avatar_url.as_deref(), Some("https://fallback"));
        assert!(detail.translated_name.is_empty());
        assert!(detail.description.is_empty());
        assert!(detail.alias.is_empty());
        assert_eq!(detail.music_count, 0);
        assert!(!detail.followed);

        // 完全空响应不得 panic。
        let empty = artist_detail_from(&serde_json::json!({}));
        assert_eq!(empty.id, 0);
        assert!(empty.name.is_empty());
        assert!(empty.avatar_url.is_none());
    }

    #[test]
    fn artist_description_joins_introduction_paragraphs() {
        let body: Value = serde_json::json!({
            "data": {
                "intro": [
                    {"ti": "Intro", "txt": "<p>First paragraph.</p>"},
                    {"txt": "Second paragraph."},
                    {"txt": "   "}
                ],
                "briefDesc": "ignored when paragraphs exist"
            }
        });
        assert_eq!(
            artist_description_from(&body),
            "First paragraph.\n\nSecond paragraph."
        );
    }

    #[test]
    fn artist_description_falls_back_to_brief_desc() {
        let body: Value = serde_json::json!({
            "data": {"briefDesc": "<p>Just a short bio.</p>"}
        });
        assert_eq!(artist_description_from(&body), "Just a short bio.");
        assert!(artist_description_from(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn artist_songs_parse_song_wrappers_and_paging() {
        let body: Value = serde_json::json!({
            "songs": [
                {"song": {"id": 5, "name": "Moon River", "ar": [{"name": "Frank Ocean"}], "al": {"name": "Blonde", "picUrl": "https://cover"}, "dt": 75000}},
                {"id": 7, "name": "Solo", "ar": [{"name": "Frank Ocean"}], "dt": 120000}
            ],
            "total": 3,
            "more": true
        });
        let page = artist_songs_page_from(&body, 2, 0);
        assert_eq!(
            page.items.iter().map(Song::id).collect::<Vec<_>>(),
            vec![5, 7]
        );
        assert_eq!(page.items[0].artist(), "Frank Ocean");
        assert_eq!(page.items[0].cover_url(), Some("https://cover"));
        assert_eq!(page.next_cursor, 2);
        assert!(page.has_more);

        let empty = artist_songs_page_from(&serde_json::json!({}), 50, 0);
        assert!(empty.items.is_empty());
        assert!(!empty.has_more);
    }

    #[test]
    fn artist_songs_infer_has_more_from_page_size() {
        let full = serde_json::json!({
            "songs": [
                {"id": 1}, {"id": 2}
            ]
        });
        assert!(artist_songs_page_from(&full, 2, 0).has_more);
        assert!(!artist_songs_page_from(&full, 3, 0).has_more);
    }

    #[test]
    fn artist_mvs_parse_payload() {
        let body: Value = serde_json::json!({
            "mvs": [
                {
                    "id": 11,
                    "name": "MV One",
                    "imgurl16v9": "https://mv-cover",
                    "playCount": 12345,
                    "duration": 245000
                },
                {"name": "missing id"},
                {"id": 13, "name": "MV Two", "imgurl": "https://mv-2", "playCount": "7", "duration": "90000"}
            ],
            "hasMore": true
        });
        let page = artist_mvs_page_from(&body, 30, 0);
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[0].id, 11);
        assert_eq!(page.items[0].cover_url, "https://mv-cover");
        assert_eq!(page.items[0].play_count, 12_345);
        assert_eq!(page.items[0].duration_ms, 245_000);
        assert_eq!(page.items[1].play_count, 7);
        assert!(page.has_more);

        let empty = artist_mvs_page_from(&serde_json::json!({}), 30, 0);
        assert!(empty.items.is_empty());
        assert!(!empty.has_more);
    }

    #[test]
    fn similar_mvs_parses_top_level_mvs_payload() {
        let body: Value = serde_json::json!({
            "mvs": [{
                "id": 142002,
                "cover": "http://p1.music.126.net/cover.jpg",
                "name": "普通朋友",
                "playCount": 522966,
                "artistName": "陶喆",
                "duration": 539000
            }]
        });
        let items = similar_mvs_from(&body);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, 142002);
        assert_eq!(items[0].name, "普通朋友");
        assert_eq!(items[0].artist_name, "陶喆");
        assert_eq!(items[0].cover_url, "http://p1.music.126.net/cover.jpg");
        assert_eq!(items[0].play_count, 522_966);
        assert_eq!(items[0].duration_ms, 539_000);
    }

    #[test]
    fn similar_mvs_accepts_wrapped_and_partial_payloads() {
        let wrapped: Value = serde_json::json!({
            "data": {
                "mvs": [
                    {"mvid": "7", "title": "Wrapped", "imgurl16v9": "https://c", "play_count": 3, "dt": 1000},
                    {"id": 7, "name": "duplicate id"},
                    {"id": 0, "name": "zero id"},
                    {"id": 8, "name": "Artists", "artists": [{"name": "Artist A"}]}
                ]
            }
        });
        let items = similar_mvs_from(&wrapped);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, 7);
        assert_eq!(items[0].name, "Wrapped");
        assert_eq!(items[0].cover_url, "https://c");
        assert_eq!(items[0].play_count, 3);
        assert_eq!(items[0].duration_ms, 1_000);
        assert!(items[0].artist_name.is_empty());
        assert_eq!(items[1].id, 8);
        assert_eq!(items[1].artist_name, "Artist A");

        let plain: Value = serde_json::json!({"data": [{"id": 9, "name": "Plain"}]});
        assert_eq!(similar_mvs_from(&plain).len(), 1);
        let listed: Value = serde_json::json!({"data": {"list": [{"id": 10}]}});
        assert_eq!(similar_mvs_from(&listed).len(), 1);
        assert!(similar_mvs_from(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn mv_detail_parses_data_object_and_resolutions() {
        let body: Value = serde_json::json!({
            "code": 200,
            "data": {
                "id": 123,
                "name": "MV Name",
                "artistName": "Artist Name",
                "cover": "https://mv-cover",
                "duration": "245000",
                "publishTime": "2019-01-01",
                "desc": "<p>A music video.</p>",
                "playCount": "99",
                "resolutions": [
                    {"resolution": "1080", "br": 3000, "size": 123},
                    {"resolution": 720, "br": "2000", "size": "100"},
                    {"resolution": "480P", "br": 1000, "size": 50}
                ]
            }
        });
        let detail = mv_detail_from(&body);
        assert_eq!(detail.id, 123);
        assert_eq!(detail.name, "MV Name");
        assert_eq!(detail.artist_name, "Artist Name");
        assert_eq!(detail.cover_url, "https://mv-cover");
        assert_eq!(detail.duration_ms, 245_000);
        assert_eq!(detail.publish_time, "2019-01-01");
        assert_eq!(detail.description, "A music video.");
        assert_eq!(detail.play_count, 99);
        assert_eq!(detail.resolutions.len(), 3);
        assert_eq!(detail.resolutions[1].resolution, "720");
        assert_eq!(detail.resolutions[1].br, 2000);
        assert_eq!(detail.resolutions[1].size, 100);
        assert_eq!(detail.resolution_heights(), vec![1080, 720, 480]);

        assert_eq!(detail.preferred_resolution(720), Some(720));
        assert_eq!(detail.preferred_resolution(480), Some(480));
        // 没有更低档时退回最低可用档。
        assert_eq!(detail.preferred_resolution(360), Some(480));
        assert_eq!(detail.preferred_resolution(1080), Some(1080));
    }

    #[test]
    fn mv_detail_falls_back_to_first_artist_and_defaults_missing_fields() {
        let body: Value = serde_json::json!({
            "data": {"id": 7, "artists": [{"name": "First Artist"}]}
        });
        let detail = mv_detail_from(&body);
        assert_eq!(detail.id, 7);
        assert_eq!(detail.artist_name, "First Artist");
        assert_eq!(detail.name, "");
        assert_eq!(detail.duration_ms, 0);
        assert!(detail.resolutions.is_empty());
        assert_eq!(detail.preferred_resolution(720), None);

        let empty = mv_detail_from(&serde_json::json!({}));
        assert_eq!(empty.id, 0);
        assert!(empty.resolutions.is_empty());
    }

    #[test]
    fn mv_stream_rejects_empty_url_and_reads_resolution() {
        assert!(matches!(
            mv_stream_from(&serde_json::json!({"data": {"url": ""}})),
            Err(ServiceError::Api { code: 404, .. })
        ));

        let stream = mv_stream_from(&serde_json::json!({
            "data": {"url": "https://mv-stream", "r": "720"}
        }))
        .unwrap();
        assert_eq!(stream.url, "https://mv-stream");
        assert_eq!(stream.resolution, Some(720));
    }

    #[test]
    fn playlist_categories_group_by_category_and_dedupe_tags() {
        let body: Value = serde_json::json!({
            "sub": [
                {"name": "华语", "category": "语种"},
                {"name": "流行", "category": "风格"},
                {"name": "欧美", "category": "语种"},
                {"name": "华语", "category": "语种"},
                {"name": "", "category": "场景"},
                {"name": "夜晚", "category": ""},
                {"name": "摇滚", "category": "风格"}
            ]
        });
        let groups = playlist_categories_from(&body);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].name, "语种");
        assert_eq!(groups[0].tags, vec!["华语", "欧美"]);
        assert_eq!(groups[1].name, "风格");
        assert_eq!(groups[1].tags, vec!["流行", "摇滚"]);
    }

    #[test]
    fn playlist_categories_read_numeric_category_ids() {
        // 真实 `/api/playlist/catalogue`：组名在 `categories`，`category` 是数字 id。
        let body: Value = serde_json::json!({
            "categories": {"0": "语种", "1": "风格", "2": "场景"},
            "sub": [
                {"name": "深夜", "category": 2},
                {"name": "华语", "category": 0},
                {"name": "流行", "category": 1},
                {"name": "欧美", "category": 0},
                {"name": "华语", "category": 0},
                {"name": "全部", "category": 0},
                {"name": "", "category": 1}
            ]
        });
        let groups = playlist_categories_from(&body);
        // 组顺序按数字 id 排序，标签顺序保持接口顺序。
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[0].name, "语种");
        assert_eq!(groups[0].tags, vec!["华语", "欧美"]);
        assert_eq!(groups[1].name, "风格");
        assert_eq!(groups[1].tags, vec!["流行"]);
        assert_eq!(groups[2].name, "场景");
        assert_eq!(groups[2].tags, vec!["深夜"]);
    }

    #[test]
    fn playlist_categories_skip_groups_without_tags() {
        let body: Value = serde_json::json!({
            "categories": {"0": "语种", "1": "风格"},
            "sub": [{"name": "华语", "category": 0}]
        });
        let groups = playlist_categories_from(&body);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "语种");
    }

    #[test]
    fn playlist_categories_empty_body_returns_no_groups() {
        let body: Value = serde_json::json!({});
        assert!(playlist_categories_from(&body).is_empty());
    }

    #[test]
    fn user_detail_parses_profile_counts_and_followed() {
        let body: Value = serde_json::json!({
            "profile": {
                "userId": 42,
                "nickname": "Tomato",
                "avatarUrl": "https://avatar",
                "signature": "hello",
                "playlistCount": 7,
                "follows": 12,
                "followeds": 34,
                "level": 9,
                "followed": true
            }
        });
        let detail = user_detail_from(&body).unwrap();
        assert_eq!(detail.uid, 42);
        assert_eq!(detail.nickname, "Tomato");
        assert_eq!(detail.avatar_url, "https://avatar");
        assert_eq!(detail.signature, "hello");
        assert_eq!(detail.playlist_count, 7);
        assert_eq!(detail.follows, 12);
        assert_eq!(detail.followeds, 34);
        assert_eq!(detail.level, 9);
        assert!(detail.followed);
    }

    #[test]
    fn user_detail_accepts_wrapped_payload_and_omits_missing_fields() {
        let body: Value = serde_json::json!({
            "data": {
                "profile": {
                    "uid": "8",
                    "nickname": "Lily",
                    "avatar": "https://avatar-2"
                }
            }
        });
        let detail = user_detail_from(&body).unwrap();
        assert_eq!(detail.uid, 8);
        assert_eq!(detail.nickname, "Lily");
        assert_eq!(detail.avatar_url, "https://avatar-2");
        assert!(detail.signature.is_empty());
        assert_eq!(detail.playlist_count, 0);
        assert_eq!(detail.level, 0);
        assert!(!detail.followed);
    }

    #[test]
    fn user_detail_rejects_empty_or_zero_uid() {
        assert!(user_detail_from(&serde_json::json!({})).is_none());
        assert!(
            user_detail_from(&serde_json::json!({"profile": serde_json::Value::Null})).is_none()
        );
        assert!(user_detail_from(&serde_json::json!({"profile": {"userId": 0}})).is_none());
    }

    #[test]
    fn user_following_parses_follow_array() {
        let body: Value = serde_json::json!({
            "follow": [
                {"userId": 1, "nickname": "A", "avatarUrl": "https://a", "followed": true},
                {"uid": 2, "nickname": "B", "avatar": "https://b"},
                {"nickname": "missing id"}
            ],
            "more": true
        });
        let items = users_from(&body, &["follow"]);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].uid, 1);
        assert!(items[0].followed);
        assert_eq!(items[1].uid, 2);
        assert_eq!(items[1].avatar_url, "https://b");
        let page = user_summary_page(body, items, 30, 0);
        assert!(page.has_more);
        assert_eq!(page.next_cursor, 2);
    }

    #[test]
    fn user_followers_accepts_wrapped_data_followeds() {
        let body: Value = serde_json::json!({
            "data": {
                "followeds": [
                    {"userId": 3, "nickname": "C", "avatarUrl": "https://c"}
                ],
                "more": false
            }
        });
        let items = users_from(&body, &["followeds", "follow"]);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].uid, 3);
        let page = user_summary_page(body, items, 30, 0);
        assert!(!page.has_more);
    }

    #[test]
    fn user_list_accepts_plain_data_array() {
        let body: Value = serde_json::json!({
            "data": [{"userId": 4, "nickname": "D"}]
        });
        let items = users_from(&body, &["follow"]);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].uid, 4);
    }

    #[test]
    fn user_playlists_page_uses_more_and_total() {
        let body: Value = serde_json::json!({
            "playlist": [
                {"id": 10, "name": "P1", "coverImgUrl": "https://p1", "trackCount": 3},
                {"id": 11, "name": "P2"}
            ],
            "more": true
        });
        let page = user_playlists_page_from(&body, 30, 0);
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.next_cursor, 2);
        assert!(page.has_more);

        let last: Value = serde_json::json!({
            "playlist": [{"id": 12, "name": "P3"}],
            "more": false
        });
        let page = user_playlists_page_from(&last, 30, 2);
        assert!(!page.has_more);
        assert_eq!(page.next_cursor, 3);

        // 没有 `more` 时按返回条数是否满页推断。
        let full: Value = serde_json::json!({
            "data": {"playlist": [{"id": 1}, {"id": 2}]}
        });
        assert!(user_playlists_page_from(&full, 2, 0).has_more);
        assert!(!user_playlists_page_from(&full, 3, 0).has_more);
    }

    #[test]
    fn user_playlists_empty_body_is_an_empty_last_page() {
        let page = user_playlists_page_from(&serde_json::json!({}), 30, 0);
        assert!(page.items.is_empty());
        assert!(!page.has_more);
    }

    #[test]
    fn created_playlists_parses_top_level_and_data_wrapper() {
        let body = serde_json::json!({
            "playlist": [
                {"id": 10, "name": "Top", "creator": {"userId": 42}},
                {"id": 11, "name": "Top 2", "creator": {"userId": "42"}}
            ]
        });
        let playlists = created_playlists_from(&body, 42);
        assert_eq!(
            playlists.iter().map(|item| item.id).collect::<Vec<_>>(),
            vec![10, 11]
        );
        assert_eq!(playlists[0].name, "Top");

        let wrapped = serde_json::json!({
            "data": {
                "playlist": [
                    {"id": 20, "name": "Wrapped", "creator": {"userId": 42}}
                ]
            }
        });
        let playlists = created_playlists_from(&wrapped, 42);
        assert_eq!(playlists.len(), 1);
        assert_eq!(playlists[0].id, 20);
        assert_eq!(playlists[0].name, "Wrapped");
    }

    #[test]
    fn created_playlists_filters_liked_and_foreign_creator_in_order() {
        let body = serde_json::json!({
            "playlist": [
                {"id": 1, "name": "Keep", "creator": {"userId": 42}},
                {"id": 2, "name": "Liked", "specialType": 5, "creator": {"userId": 42}},
                {"id": 3, "name": "Foreign", "creator": {"userId": 7}},
                {"id": 4, "name": "Unknown creator"},
                {"id": 5, "name": "Keep last", "creator": {"userId": 42}}
            ]
        });
        let playlists = created_playlists_from(&body, 42);
        assert_eq!(
            playlists.iter().map(|item| item.id).collect::<Vec<_>>(),
            vec![1, 4, 5]
        );
    }

    #[test]
    fn created_playlists_empty_response_is_empty() {
        for body in [serde_json::json!({}), serde_json::json!({"playlist": []})] {
            assert!(created_playlists_from(&body, 42).is_empty());
        }
    }

    #[test]
    fn add_song_to_playlist_query_uses_documented_param_names() {
        let query = add_song_to_playlist_query(24381616, 347231);
        assert_eq!(query.get("op"), Some("add"));
        assert_eq!(query.get("pid"), Some("24381616"));
        assert_eq!(query.get("tracks"), Some("347231"));
    }

    #[test]
    fn song_batches_follow_requested_id_order_and_skip_missing() {
        let songs = vec![
            Song::new(2, "two", "artist", Duration::ZERO),
            Song::new(1, "one", "artist", Duration::ZERO),
            Song::new(3, "three", "artist", Duration::ZERO),
        ];
        let ordered = order_songs_by_ids(&[3, 1, 99, 3, 2], songs);
        assert_eq!(
            ordered.iter().map(Song::id).collect::<Vec<_>>(),
            vec![3, 1, 2]
        );
    }

    fn search_song(id: u64, name: &str) -> Arc<SearchSong> {
        Arc::new(
            serde_json::from_value(serde_json::json!({
                "id": id,
                "name": name,
                "ar": [{"id": 42, "name": "歌手"}],
                "dt": 3000
            }))
            .unwrap(),
        )
    }

    #[tokio::test]
    async fn bounded_chunks_limit_concurrency_and_preserve_order() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let chunks = vec![vec![1], vec![2], vec![3], vec![4], vec![5]];
        let worker_active = Arc::clone(&active);
        let worker_peak = Arc::clone(&peak);
        let batches = fetch_chunks_bounded(chunks, 3, move |ids| {
            let active = Arc::clone(&worker_active);
            let peak = Arc::clone(&worker_peak);
            async move {
                let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(current, Ordering::SeqCst);
                // 靠后的分块更早返回，验证结果仍按原分块顺序重组。
                let delay = (6 - ids[0]) * 50;
                tokio::time::sleep(Duration::from_millis(delay)).await;
                active.fetch_sub(1, Ordering::SeqCst);
                Ok(ids)
            }
        })
        .await
        .unwrap();
        assert_eq!(peak.load(Ordering::SeqCst), 3);
        let ordered: Vec<Vec<u64>> = batches.into_iter().map(|result| result.unwrap()).collect();
        assert_eq!(ordered, vec![vec![1], vec![2], vec![3], vec![4], vec![5]]);
    }

    #[tokio::test]
    async fn bounded_chunks_record_non_auth_errors_and_continue() {
        let chunks = vec![vec![1], vec![2], vec![3]];
        let result = fetch_chunks_bounded(chunks, 2, |ids| async move {
            if ids == vec![2] {
                Err::<Vec<u64>, ServiceError>(ServiceError::Api {
                    code: 500,
                    message: "failed".into(),
                })
            } else {
                Ok(ids)
            }
        })
        .await
        .unwrap();
        assert_eq!(result[0].as_ref().unwrap(), &vec![1]);
        assert!(matches!(
            &result[1],
            Err(ServiceError::Api { code: 500, .. })
        ));
        assert_eq!(result[2].as_ref().unwrap(), &vec![3]);
    }

    #[tokio::test]
    async fn bounded_chunks_auth_error_cancels_remaining_tasks() {
        let result = tokio::time::timeout(
            Duration::from_millis(500),
            fetch_chunks_bounded(vec![vec![1], vec![2]], 2, |ids| async move {
                if ids == vec![1] {
                    Err::<Vec<u64>, ServiceError>(ServiceError::AuthRequired("login".to_string()))
                } else {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    Ok(ids)
                }
            }),
        )
        .await
        .expect("鉴权错误应立即取消其余任务");
        assert!(matches!(result, Err(ServiceError::AuthRequired(_))));
    }

    #[tokio::test]
    async fn lookup_cache_hit_does_not_request_network() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = SongMetaCache::new(None);
        cache.remember(&Song::new(1, "缓存歌曲", "歌手", Duration::ZERO));
        let calls = Arc::new(AtomicUsize::new(0));
        let worker = Arc::clone(&calls);
        let report = lookup_songs_with(&cache, &[1, 1], 3, move |_ids| {
            let worker = Arc::clone(&worker);
            async move {
                worker.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            }
        })
        .await
        .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            report.songs.iter().map(Song::id).collect::<Vec<_>>(),
            vec![1]
        );
        assert!(report.failed_ids.is_empty());
        assert!(report.error.is_none());
    }

    #[tokio::test]
    async fn lookup_preserves_order_dedups_and_skips_missing() {
        let cache = SongMetaCache::new(None);
        cache.remember(&Song::new(2, "缓存二", "歌手", Duration::ZERO));
        let requested = Arc::new(std::sync::Mutex::new(Vec::new()));
        let worker = Arc::clone(&requested);
        let report = lookup_songs_with(&cache, &[3, 1, 99, 3, 2, 1], 3, move |ids| {
            let worker = Arc::clone(&worker);
            async move {
                worker.lock().unwrap().extend(ids.iter().copied());
                Ok(vec![search_song(1, "一"), search_song(3, "三")])
            }
        })
        .await
        .unwrap();
        assert_eq!(&*requested.lock().unwrap(), &[3, 1, 99]);
        assert_eq!(
            report.songs.iter().map(Song::id).collect::<Vec<_>>(),
            vec![3, 1, 2]
        );
        assert!(report.failed_ids.is_empty());
        assert!(report.error.is_none());
        assert_eq!(cache.get(3).unwrap().title(), "三");
        assert!(cache.get(99).is_none());
    }

    #[tokio::test]
    async fn lookup_partial_chunk_failure_returns_successes_and_failed_ids() {
        let cache = SongMetaCache::new(None);
        let ids: Vec<u64> = (1..=120).collect();
        let requested = Arc::new(std::sync::Mutex::new(Vec::new()));
        let worker = Arc::clone(&requested);
        let report = lookup_songs_with(&cache, &ids, 3, move |chunk| {
            worker.lock().unwrap().push(chunk.clone());
            async move {
                if chunk == (1..=50).collect::<Vec<_>>() {
                    return Err(ServiceError::Api {
                        code: 500,
                        message: "blocked".into(),
                    });
                }
                let mut songs: Vec<Arc<SearchSong>> = chunk
                    .iter()
                    .filter(|id| **id != 120)
                    .map(|id| search_song(*id, "歌曲"))
                    .collect();
                // 故意倒序，验证最终结果仍按输入顺序重组。
                songs.reverse();
                Ok(songs)
            }
        })
        .await
        .unwrap();
        assert_eq!(report.failed_ids, (1..=50).collect::<Vec<_>>());
        assert!(matches!(
            report.error,
            Some(ServiceError::Api { code: 500, .. })
        ));
        assert_eq!(
            report.songs.iter().map(Song::id).collect::<Vec<_>>(),
            (51..=119).collect::<Vec<_>>()
        );
        assert_eq!(requested.lock().unwrap().len(), 3);
        // 失败分块与服务端缺失项都不写入缓存。
        assert!(cache.get(1).is_none());
        assert_eq!(cache.get(51).unwrap().id(), 51);
        assert!(cache.get(120).is_none());
    }

    #[tokio::test]
    async fn lookup_all_chunks_failed_returns_error_even_with_cache_hits() {
        let cache = SongMetaCache::new(None);
        cache.remember(&Song::new(1, "缓存", "歌手", Duration::ZERO));
        let result = lookup_songs_with(&cache, &[1, 2, 3], 2, |_ids| async move {
            Err::<Vec<Arc<SearchSong>>, ServiceError>(ServiceError::Api {
                code: 500,
                message: "down".into(),
            })
        })
        .await;
        assert!(matches!(result, Err(ServiceError::Api { code: 500, .. })));
    }

    #[tokio::test]
    async fn lookup_auth_error_cancels_remaining_chunks_immediately() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = SongMetaCache::new(None);
        let ids: Vec<u64> = (1..=150).collect();
        let started = Arc::new(AtomicUsize::new(0));
        let worker = Arc::clone(&started);
        let result = tokio::time::timeout(
            Duration::from_millis(500),
            lookup_songs_with(&cache, &ids, 2, move |chunk| {
                let worker = Arc::clone(&worker);
                async move {
                    worker.fetch_add(1, Ordering::SeqCst);
                    if chunk.first() == Some(&1) {
                        Err(ServiceError::Api {
                            code: 301,
                            message: "login".into(),
                        })
                    } else {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        Ok(Vec::new())
                    }
                }
            }),
        )
        .await
        .expect("鉴权错误应立即返回");
        assert!(matches!(result, Err(ServiceError::Api { code: 301, .. })));
        assert!(started.load(Ordering::SeqCst) <= 2);
        assert!(cache.get(1).is_none());
    }

    #[tokio::test]
    async fn lookup_auth_required_variant_fails_immediately() {
        let cache = SongMetaCache::new(None);
        let result = lookup_songs_with(&cache, &[1, 2], 2, |_ids| async move {
            Err::<Vec<Arc<SearchSong>>, ServiceError>(ServiceError::AuthRequired(
                "login required".into(),
            ))
        })
        .await;
        assert!(matches!(result, Err(ServiceError::AuthRequired(_))));
    }

    #[test]
    fn into_complete_songs_rejects_partial_results() {
        let complete = SongLookup {
            songs: vec![Song::new(1, "一", "歌手", Duration::ZERO)],
            failed_ids: Vec::new(),
            error: None,
        };
        assert_eq!(
            complete
                .into_complete_songs()
                .unwrap()
                .iter()
                .map(Song::id)
                .collect::<Vec<_>>(),
            vec![1]
        );

        let partial = SongLookup {
            songs: vec![Song::new(1, "一", "歌手", Duration::ZERO)],
            failed_ids: vec![2],
            error: Some(ServiceError::Api {
                code: 500,
                message: "blocked".into(),
            }),
        };
        assert!(matches!(
            partial.into_complete_songs(),
            Err(ServiceError::Api { code: 500, .. })
        ));

        let partial_without_error = SongLookup {
            songs: Vec::new(),
            failed_ids: vec![2, 3],
            error: None,
        };
        assert!(matches!(
            partial_without_error.into_complete_songs(),
            Err(ServiceError::Request(_))
        ));
    }

    #[test]
    fn new_songs_parse_wrapped_payloads_and_skip_invalid_entries() {
        let body: Value = serde_json::json!({
            "code": 200,
            "data": {
                "songs": [
                    {
                        "id": 5,
                        "name": "Moon River",
                        "ar": [{"id": 1, "name": "Frank Ocean"}],
                        "al": {"name": "Blonde", "picUrl": "https://cover"},
                        "dt": 180000
                    },
                    {
                        "song": {
                            "id": 7,
                            "name": "Solo",
                            "ar": [{"name": "Frank Ocean"}],
                            "dt": 120000
                        }
                    },
                    {"id": 0, "name": "zero"},
                    {"name": "missing id"}
                ]
            }
        });
        let songs = new_songs_from(&body);
        assert_eq!(songs.iter().map(Song::id).collect::<Vec<_>>(), vec![5, 7]);
        assert_eq!(songs[0].title(), "Moon River");
        assert_eq!(songs[0].artist(), "Frank Ocean");
        assert_eq!(songs[0].cover_url(), Some("https://cover"));
        assert_eq!(songs[0].duration(), Duration::from_secs(180));
    }

    #[test]
    fn new_songs_accept_plain_data_and_top_level_songs_arrays() {
        let data: Value = serde_json::json!({
            "data": [
                {"id": 9, "name": "Plain", "ar": [{"name": "A"}], "al": {"picUrl": "https://p"}, "dt": 1000}
            ]
        });
        let songs = new_songs_from(&data);
        assert_eq!(songs.len(), 1);
        assert_eq!(songs[0].id(), 9);
        assert_eq!(songs[0].cover_url(), Some("https://p"));

        let top_level: Value = serde_json::json!({
            "songs": [{"id": 11, "name": "Top"}]
        });
        let songs = new_songs_from(&top_level);
        assert_eq!(songs.iter().map(Song::id).collect::<Vec<_>>(), vec![11]);

        assert!(new_songs_from(&serde_json::json!({})).is_empty());
        assert!(new_songs_from(&serde_json::json!({"data": null})).is_empty());
    }

    #[test]
    fn latest_mvs_parse_wrapped_payloads_dedupe_and_filter_zero_id() {
        let body: Value = serde_json::json!({
            "code": 200,
            "data": [
                {
                    "id": 11,
                    "name": "MV One",
                    "artistName": "陶喆",
                    "imgurl16v9": "https://mv-cover",
                    "playCount": 12345,
                    "duration": 245000
                },
                {"id": 0, "name": "zero id"},
                {"id": 11, "name": "duplicate id"},
                {
                    "mvid": "13",
                    "title": "MV Two",
                    "artists": [{"name": "Artist A"}],
                    "cover": "https://cover-2",
                    "play_count": "7",
                    "dt": "90000"
                }
            ]
        });
        let mvs = latest_mvs_page_from(&body, 30, 0).items;
        assert_eq!(mvs.len(), 2);
        assert_eq!(mvs[0].id, 11);
        assert_eq!(mvs[0].name, "MV One");
        assert_eq!(mvs[0].artist_name, "陶喆");
        assert_eq!(mvs[0].cover_url, "https://mv-cover");
        assert_eq!(mvs[0].play_count, 12_345);
        assert_eq!(mvs[0].duration_ms, 245_000);
        assert_eq!(mvs[1].id, 13);
        assert_eq!(mvs[1].name, "MV Two");
        assert_eq!(mvs[1].artist_name, "Artist A");
        assert_eq!(mvs[1].cover_url, "https://cover-2");
        assert_eq!(mvs[1].play_count, 7);
        assert_eq!(mvs[1].duration_ms, 90_000);
    }

    #[test]
    fn latest_mvs_accept_nested_mvs_and_empty_payloads() {
        let wrapped: Value = serde_json::json!({
            "data": {
                "mvs": [
                    {"id": 21, "name": "Wrapped", "artistName": "Artist", "imgurl16v9": "https://w"}
                ]
            }
        });
        let mvs = latest_mvs_page_from(&wrapped, 30, 0).items;
        assert_eq!(mvs.len(), 1);
        assert_eq!(mvs[0].id, 21);
        assert_eq!(mvs[0].cover_url, "https://w");

        let top_level: Value = serde_json::json!({
            "mvs": [{"id": 22, "name": "Top"}]
        });
        assert_eq!(latest_mvs_page_from(&top_level, 30, 0).items.len(), 1);
        assert!(latest_mvs_page_from(&serde_json::json!({}), 30, 0)
            .items
            .is_empty());
    }

    #[test]
    fn latest_mvs_page_uses_server_has_more_and_offset_cursor() {
        let body: Value = serde_json::json!({
            "code": 200,
            "hasMore": true,
            "data": [{"id": 31, "name": "MV A"}, {"id": 32, "name": "MV B"}]
        });
        let page = latest_mvs_page_from(&body, 2, 10);
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.next_cursor, 12);
        assert!(page.has_more);

        let last = serde_json::json!({"code": 200, "hasMore": false, "data": [{"id": 33, "name": "MV C"}]});
        let page = latest_mvs_page_from(&last, 2, 12);
        assert_eq!(page.items.len(), 1);
        assert!(!page.has_more);

        let inferred = serde_json::json!({"data": [{"id": 34, "name": "MV D"}]});
        assert!(latest_mvs_page_from(&inferred, 1, 0).has_more);
        let empty = serde_json::json!({"hasMore": true, "data": []});
        assert!(!latest_mvs_page_from(&empty, 24, 0).has_more);
    }

    #[test]
    fn hot_albums_slice_full_week_and_month_arrays_with_has_more() {
        let body: Value = serde_json::json!({
            "code": 200,
            "weekData": [
                {
                    "id": 1,
                    "name": "Album 1",
                    "picUrl": "https://a1",
                    "artist": {"id": 10, "name": "Artist 1"},
                    "size": 12
                },
                {"id": 0, "name": "zero id"},
                {"id": 2, "name": "  "},
                {
                    "id": 3,
                    "name": "Album 3",
                    "artists": [{"id": 30, "name": "Artist 3"}],
                    "size": 8
                },
                {"id": 4, "name": "Album 4"}
            ],
            "monthData": [
                {"id": 5, "name": "Month 1"},
                {"id": 6, "name": "Month 2"}
            ]
        });

        let first = hot_albums_page_from(&body, HotAlbumPeriod::Week, 2, 0, "ALL");
        assert_eq!(
            first.items.iter().map(|album| album.id).collect::<Vec<_>>(),
            vec![1, 3]
        );
        assert_eq!(first.items[0].name, "Album 1");
        assert_eq!(first.items[0].artist, "Artist 1");
        assert_eq!(first.items[0].artist_id, 10);
        assert_eq!(first.items[0].cover_url, "https://a1");
        assert_eq!(first.items[0].track_count, 12);
        assert_eq!(first.items[1].artist, "Artist 3");
        assert_eq!(first.next_cursor, 2);
        assert!(first.has_more);

        let second = hot_albums_page_from(&body, HotAlbumPeriod::Week, 2, 2, "ALL");
        assert_eq!(
            second
                .items
                .iter()
                .map(|album| album.id)
                .collect::<Vec<_>>(),
            vec![4]
        );
        assert_eq!(second.next_cursor, 3);
        assert!(!second.has_more);

        let month = hot_albums_page_from(&body, HotAlbumPeriod::Month, 10, 0, "ALL");
        assert_eq!(
            month.items.iter().map(|album| album.id).collect::<Vec<_>>(),
            vec![5, 6]
        );
        assert_eq!(month.next_cursor, 2);
        assert!(!month.has_more);

        let past_end = hot_albums_page_from(&body, HotAlbumPeriod::Week, 2, 10, "ALL");
        assert!(past_end.items.is_empty());
        assert_eq!(past_end.next_cursor, 3);
        assert!(!past_end.has_more);
    }

    #[test]
    fn hot_albums_accept_nested_wrappers_and_albums_fallback() {
        let wrapped: Value = serde_json::json!({
            "data": {
                "monthData": [
                    {"id": 8, "name": "Wrapped Month", "artist": {"name": "A"}}
                ]
            }
        });
        let page = hot_albums_page_from(&wrapped, HotAlbumPeriod::Month, 5, 0, "ALL");
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id, 8);
        assert_eq!(page.items[0].name, "Wrapped Month");
        assert_eq!(page.items[0].artist, "A");

        let fallback: Value = serde_json::json!({
            "data": {
                "albums": [{"id": 9, "name": "Fallback", "picUrl": "https://f"}]
            }
        });
        let page = hot_albums_page_from(&fallback, HotAlbumPeriod::Week, 5, 0, "ALL");
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].id, 9);
        assert_eq!(page.items[0].cover_url, "https://f");

        let empty =
            hot_albums_page_from(&serde_json::json!({}), HotAlbumPeriod::Week, 24, 0, "ALL");
        assert!(empty.items.is_empty());
        assert!(!empty.has_more);
    }
    #[test]
    fn hot_albums_week_filters_by_area_id_from_all_region_payload() {
        let body: Value = serde_json::json!({
            "weekData": [
                {"id": 1, "name": "CN 1", "areaId": 7},
                {"id": 2, "name": "KR 1", "areaId": 16},
                {"id": 3, "name": "CN 2", "areaId": 7},
                {"id": 4, "name": "EA 1", "areaId": 96}
            ]
        });
        let zh = hot_albums_page_from(&body, HotAlbumPeriod::Week, 24, 0, "ZH");
        assert_eq!(
            zh.items.iter().map(|a| a.id).collect::<Vec<_>>(),
            vec![1, 3]
        );
        let kr = hot_albums_page_from(&body, HotAlbumPeriod::Week, 24, 0, "KR");
        assert_eq!(kr.items.iter().map(|a| a.id).collect::<Vec<_>>(), vec![2]);
        let jp = hot_albums_page_from(&body, HotAlbumPeriod::Week, 24, 0, "JP");
        assert!(jp.items.is_empty());
        let paged = hot_albums_page_from(&body, HotAlbumPeriod::Week, 1, 1, "ZH");
        assert_eq!(
            paged.items.iter().map(|a| a.id).collect::<Vec<_>>(),
            vec![3]
        );
        assert!(!paged.has_more);
    }
}
