//! UI 展示所需的服务能力：登录态、用户资料、歌单、专辑、推荐与足迹。
//!
//! 沿用 `MusicService` 的客户端与 cookie；设计与 `music.rs` 一样只返回领域类型，
//! SDK 的 JSON 形状由这里按需解析，不向 UI 泄漏。

use ncm_api_rs::Query;
use serde_json::Value;

use super::dto::SearchSong;
use super::music::{check_response, decode, query_from, MusicService, ServiceError};

/// 用户资料：设置页与标题栏头像使用。
#[derive(Clone, Debug, PartialEq, Eq)]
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
}

/// 列表页中的专辑摘要。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogAlbum {
    pub id: u64,
    pub name: String,
    pub artist: String,
    pub cover_url: String,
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

impl MusicService {
    /// 当前登录用户；未登录返回 `None`。
    pub async fn login_status(&self) -> Result<Option<UserProfile>, ServiceError> {
        let response = self.client.login_status(&Query::new()).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(profile_from(&body, &["data", "profile"]))
    }

    /// 用户详情；接口返回空资料时返回 `None`。
    pub async fn user_detail(
        &self,
        request: &UserRequest,
    ) -> Result<Option<UserProfile>, ServiceError> {
        let response = self.client.user_detail(&query_from(request)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(profile_from(&body, &["profile"]))
    }

    /// 退出登录：先通知服务端，再清除本地 cookie。
    pub async fn logout(&mut self) -> Result<(), ServiceError> {
        let response = self.client.logout(&Query::new()).await?;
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
        let response = self.client.user_playlist(&query_from(request)).await?;
        check_response(&response.status, &response.body)?;
        Ok(playlists_from(&decode(response.body)?, &["playlist"]))
    }

    /// “我喜欢的音乐”歌曲 ID 列表。
    pub async fn liked_song_ids(&self, request: &UserRequest) -> Result<Vec<u64>, ServiceError> {
        let response = self.client.likelist(&query_from(request)).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        Ok(body
            .get("ids")
            .and_then(Value::as_array)
            .map(|ids| ids.iter().filter_map(Value::as_u64).collect())
            .unwrap_or_default())
    }

    /// 最近播放的歌曲（一周内），来自 `user_record` 的 `weekData`。
    pub async fn recent_songs(
        &self,
        request: &UserRequest,
    ) -> Result<Vec<SearchSong>, ServiceError> {
        let mut query = query_from(request);
        query = query.param("type", "1");
        let response = self.client.user_record(&query).await?;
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
        let response = self.client.album_sublist(&query_from(request)).await?;
        check_response(&response.status, &response.body)?;
        Ok(albums_from(&decode(response.body)?, &["data"]))
    }

    /// 推荐歌单，用于 Discover 页。
    pub async fn recommended_playlists(
        &self,
        request: &PageRequest,
    ) -> Result<Vec<CatalogPlaylist>, ServiceError> {
        let response = self.client.personalized(&query_from(request)).await?;
        check_response(&response.status, &response.body)?;
        Ok(playlists_from(&decode(response.body)?, &["result"]))
    }

    /// 每日推荐歌曲，用于 Discover 页。
    pub async fn recommended_songs(&self) -> Result<Vec<SearchSong>, ServiceError> {
        let response = self.client.recommend_songs(&Query::new()).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let songs = body
            .get("dailySongs")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(decode_songs(&songs))
    }

    /// 新碟上架，用于 Discover 页。
    pub async fn newest_albums(&self) -> Result<Vec<CatalogAlbum>, ServiceError> {
        let response = self.client.album_newest(&Query::new()).await?;
        check_response(&response.status, &response.body)?;
        Ok(albums_from(&decode(response.body)?, &["albums"]))
    }

    /// 歌单分类名称，用于 Discover 的 Mood 磁贴。
    pub async fn playlist_categories(&self) -> Result<Vec<String>, ServiceError> {
        let response = self.client.playlist_catlist(&Query::new()).await?;
        check_response(&response.status, &response.body)?;
        let body: Value = decode(response.body)?;
        let mut names = body
            .get("categories")
            .and_then(Value::as_object)
            .map(|map| map.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        names.sort();
        Ok(names)
    }

    /// 新建歌单，返回新歌单 ID。
    pub async fn create_playlist(&self, name: impl AsRef<str>) -> Result<u64, ServiceError> {
        let query = Query::new().param("name", name.as_ref());
        let response = self.client.playlist_create(&query).await?;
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
        let response = self.client.playlist_subscribe(&query).await?;
        check_response(&response.status, &response.body)?;
        Ok(())
    }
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

fn profile_from(body: &Value, path: &[&str]) -> Option<UserProfile> {
    let profile = nested(body, path)?;
    Some(UserProfile {
        uid: id_at(profile, "userId"),
        nickname: text_at(profile, &["nickname"]),
        avatar_url: text_at(profile, &["avatarUrl"]),
    })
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
                    cover_url: text_at(item, &["coverImgUrl"]),
                    track_count: item
                        .get("trackCount")
                        .and_then(Value::as_u64)
                        .unwrap_or_default(),
                })
                .collect()
        })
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
                    artist: text_at(item, &["artist", "name"]),
                    cover_url: text_at(item, &["picUrl"]),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `user_record.weekData` 与每日推荐都使用 `song` 包装层。
fn decode_songs(items: &[Value]) -> Vec<SearchSong> {
    items
        .iter()
        .filter_map(|item| {
            let song = item.get("song").unwrap_or(item);
            serde_json::from_value(song.clone()).ok()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn recent_songs_accept_song_wrapper() {
        let songs = decode_songs(&[serde_json::from_str(
            r#"{"song":{"id":5,"name":"Moon River","ar":[{"name":"Frank Ocean"}],"dt":75000,"al":{"picUrl":"https://cover"}}}"#,
        )
        .unwrap()]);
        assert_eq!(songs[0].id, 5);
        assert_eq!(songs[0].artists[0].name, "Frank Ocean");
    }
}
