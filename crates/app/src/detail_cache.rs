//! 详情页（歌单/专辑/艺人/用户）返回缓存：有界 LRU、硬性条目上限与失效。
//!
//! 这里只放纯数据快照与缓存策略，不依赖 GPUI 窗口；AppShell 负责把状态
//! 与滚动位置写入快照、命中时恢复并触发后台刷新。按页面身份（kind + id）
//! 区分，歌单与专辑即使 ID 相同也互不影响。

use reyalpcisum_core::library::model::{PlaylistMeta, Song};
use reyalpcisum_core::service::catalog::{
    AlbumDetail, AlbumDynamic, ArtistDetail, ArtistMv, CatalogAlbum, CatalogPlaylist, UserDetail,
    UserSummary,
};

use crate::state::{ArtistTab, HomeLoadState, UserTab};

/// 最多缓存的详情页数量；当前打开的页面由视图状态直接持有，不占缓存槽位，
/// 因此内存中同时最多存在「3 个返回页 + 1 个当前页」。
pub(crate) const MAX_DETAIL_CACHE_ENTRIES: usize = 3;
/// 全缓存累计条目/权重的硬性上限（约等于最多 300 首歌曲/条目）。
pub(crate) const MAX_DETAIL_CACHE_ITEMS: usize = 300;
/// 单个详情页快照的条目上限；超过后整个快照跳过缓存，下次按普通加载处理。
pub(crate) const MAX_DETAIL_SNAPSHOT_ITEMS: usize = 180;
/// 每多少条歌曲 ID 折算为一个权重单位，避免超长歌单的 ID 列表无限增长。
const TRACK_IDS_PER_ITEM: usize = 32;

/// 详情页身份键：使用类型 + 数值 ID，避免歌单与专辑同 ID 冲突。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum DetailKey {
    Playlist(u64),
    Album(u64),
    Artist(u64),
    User(u64),
}

/// 歌单/专辑共用的曲目页快照。
#[derive(Clone, Debug)]
pub(crate) struct CollectionSnapshot {
    pub meta: PlaylistMeta,
    pub album_meta: AlbumDetail,
    pub album_dynamic: Option<AlbumDynamic>,
    pub songs: Vec<Song>,
    pub song_ids: Vec<u64>,
    pub similar_songs: Vec<Song>,
    pub similar_state: HomeLoadState,
    pub album_similar: Vec<CatalogAlbum>,
    pub album_similar_state: HomeLoadState,
    pub song_cursor: usize,
    pub more_error: Option<String>,
    pub end_notice: bool,
    pub visible: usize,
    pub scroll_y: f32,
}

/// 艺人详情页快照（含三个区块已加载数据与游标）。
#[derive(Clone, Debug)]
pub(crate) struct ArtistSnapshot {
    pub meta: ArtistDetail,
    pub songs: Vec<Song>,
    pub songs_state: HomeLoadState,
    pub song_offset: u32,
    pub song_has_more: bool,
    pub albums: Vec<CatalogAlbum>,
    pub albums_state: HomeLoadState,
    pub album_offset: u32,
    pub album_has_more: bool,
    pub mvs: Vec<ArtistMv>,
    pub mvs_state: HomeLoadState,
    pub mv_offset: u32,
    pub mv_has_more: bool,
    pub tab: ArtistTab,
    pub scroll_y: f32,
}

/// 普通用户详情页快照（含三个区块已加载数据与游标）。
#[derive(Clone, Debug)]
pub(crate) struct UserSnapshot {
    pub meta: UserDetail,
    pub playlists: Vec<CatalogPlaylist>,
    pub playlists_state: HomeLoadState,
    pub playlist_offset: u32,
    pub playlist_has_more: bool,
    pub following: Vec<UserSummary>,
    pub following_state: HomeLoadState,
    pub following_private: bool,
    pub following_offset: u32,
    pub following_has_more: bool,
    pub followers: Vec<UserSummary>,
    pub followers_state: HomeLoadState,
    pub followers_private: bool,
    pub followers_offset: u32,
    pub followers_has_more: bool,
    pub tab: UserTab,
    pub scroll_y: f32,
}

#[derive(Clone, Debug)]
pub(crate) enum DetailSnapshot {
    Collection(CollectionSnapshot),
    Artist(ArtistSnapshot),
    User(UserSnapshot),
}

fn track_ids_weight(len: usize) -> usize {
    if len == 0 {
        0
    } else {
        (len + TRACK_IDS_PER_ITEM - 1) / TRACK_IDS_PER_ITEM
    }
}

/// 歌单/专辑快照的等价条目数；保存前可先用长度估算，避免超大页面先克隆。
pub(crate) fn collection_weight(
    songs: usize,
    similar_songs: usize,
    album_similar: usize,
    song_ids: usize,
    album_song_ids: usize,
) -> usize {
    (songs
        + similar_songs
        + album_similar
        + track_ids_weight(song_ids)
        + track_ids_weight(album_song_ids))
    .max(1)
}

/// 艺人快照的等价条目数。
pub(crate) fn artist_weight(songs: usize, albums: usize, mvs: usize) -> usize {
    (songs + albums + mvs).max(1)
}

/// 用户快照的等价条目数。
pub(crate) fn user_weight(playlists: usize, following: usize, followers: usize) -> usize {
    (playlists + following + followers).max(1)
}

impl DetailSnapshot {
    /// 等价条目数：歌曲/列表条目按 1 计，每 32 个 ID 按 1 计。
    pub(crate) fn weight(&self) -> usize {
        match self {
            Self::Collection(snapshot) => collection_weight(
                snapshot.songs.len(),
                snapshot.similar_songs.len(),
                snapshot.album_similar.len(),
                snapshot.song_ids.len(),
                snapshot.album_meta.song_ids.len(),
            ),
            Self::Artist(snapshot) => artist_weight(
                snapshot.songs.len(),
                snapshot.albums.len(),
                snapshot.mvs.len(),
            ),
            Self::User(snapshot) => user_weight(
                snapshot.playlists.len(),
                snapshot.following.len(),
                snapshot.followers.len(),
            ),
        }
    }
}

struct CacheEntry {
    key: DetailKey,
    snapshot: DetailSnapshot,
    weight: usize,
}

/// 详情页返回缓存：向量按最久未使用到最近使用排列，条目数最多 3。
pub(crate) struct DetailCache {
    entries: Vec<CacheEntry>,
    total_weight: usize,
    /// 失效代数：任何失效/清空都递增，后台刷新据此丢弃过期回包。
    generation: u64,
}

impl DetailCache {
    pub(crate) fn new() -> Self {
        Self {
            entries: Vec::new(),
            total_weight: 0,
            generation: 0,
        }
    }

    /// 缓存命中并取走快照：当前活动页直接持有数据，避免缓存与视图双份常驻。
    pub(crate) fn take(&mut self, key: DetailKey) -> Option<DetailSnapshot> {
        let index = self.entries.iter().position(|entry| entry.key == key)?;
        let entry = self.entries.remove(index);
        self.total_weight = self.total_weight.saturating_sub(entry.weight);
        Some(entry.snapshot)
    }

    /// 离开详情页时写入快照；超过单页上限返回 false 并丢弃该页快照。
    /// 超过总上限或页数上限时按 LRU 淘汰最旧条目。
    pub(crate) fn insert(&mut self, key: DetailKey, snapshot: DetailSnapshot) -> bool {
        self.remove_key(key);
        let weight = snapshot.weight();
        if weight > MAX_DETAIL_SNAPSHOT_ITEMS {
            return false;
        }
        while !self.entries.is_empty()
            && (self.entries.len() >= MAX_DETAIL_CACHE_ENTRIES
                || self.total_weight.saturating_add(weight) > MAX_DETAIL_CACHE_ITEMS)
        {
            let oldest = self.entries.remove(0);
            self.total_weight = self.total_weight.saturating_sub(oldest.weight);
        }
        self.entries.push(CacheEntry {
            key,
            snapshot,
            weight,
        });
        self.total_weight = self.total_weight.saturating_add(weight);
        true
    }

    /// 当前失效代数；后台刷新在发起时记录，应用结果前比对。
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    /// 让某页缓存失效（即使该页正在前台、快照已被取走，也会推进代数取消刷新）。
    pub(crate) fn invalidate(&mut self, key: DetailKey) {
        self.generation = self.generation.wrapping_add(1);
        self.remove_key(key);
    }

    /// 关注/取关用户：目标用户页与所有含该用户的关注/粉丝列表快照都失效。
    pub(crate) fn invalidate_user_relationship(&mut self, uid: u64) {
        self.generation = self.generation.wrapping_add(1);
        self.retain(|key, snapshot| match (key, snapshot) {
            (DetailKey::User(id), _) if id == uid => false,
            (_, DetailSnapshot::User(snapshot)) => {
                !snapshot.following.iter().any(|user| user.uid == uid)
                    && !snapshot.followers.iter().any(|user| user.uid == uid)
            }
            _ => true,
        });
    }

    /// 歌单删除/创建后，任何用户页里已加载的歌单列表都可能过期。
    pub(crate) fn invalidate_user_playlist_refs(&mut self, playlist_id: u64) {
        self.generation = self.generation.wrapping_add(1);
        self.retain(|_, snapshot| match snapshot {
            DetailSnapshot::User(snapshot) => {
                !snapshot.playlists.iter().any(|item| item.id == playlist_id)
            }
            _ => true,
        });
    }

    /// 清空全部缓存并推进失效代数（账号切换/退出）。
    pub(crate) fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.entries.clear();
        self.total_weight = 0;
    }

    fn remove_key(&mut self, key: DetailKey) {
        if let Some(index) = self.entries.iter().position(|entry| entry.key == key) {
            let entry = self.entries.remove(index);
            self.total_weight = self.total_weight.saturating_sub(entry.weight);
        }
    }

    fn retain(&mut self, keep: impl Fn(DetailKey, &DetailSnapshot) -> bool) {
        self.entries
            .retain(|entry| keep(entry.key, &entry.snapshot));
        self.total_weight = self.entries.iter().map(|entry| entry.weight).sum();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ready() -> HomeLoadState {
        HomeLoadState::Ready
    }

    fn collection(song_count: usize, id_count: usize) -> DetailSnapshot {
        let songs = (0..song_count)
            .map(|index| Song::new(index as u64, format!("s{index}"), "a", Default::default()))
            .collect();
        DetailSnapshot::Collection(CollectionSnapshot {
            meta: PlaylistMeta::default(),
            album_meta: AlbumDetail::default(),
            album_dynamic: None,
            songs,
            song_ids: (0..id_count as u64).collect(),
            similar_songs: Vec::new(),
            similar_state: ready(),
            album_similar: Vec::new(),
            album_similar_state: ready(),
            song_cursor: song_count,
            more_error: None,
            end_notice: false,
            visible: 40,
            scroll_y: -120.0,
        })
    }

    fn artist(song_count: usize) -> DetailSnapshot {
        DetailSnapshot::Artist(ArtistSnapshot {
            meta: ArtistDetail::default(),
            songs: (0..song_count)
                .map(|index| Song::new(index as u64, format!("s{index}"), "a", Default::default()))
                .collect(),
            songs_state: ready(),
            song_offset: 0,
            song_has_more: false,
            albums: Vec::new(),
            albums_state: ready(),
            album_offset: 0,
            album_has_more: false,
            mvs: Vec::new(),
            mvs_state: ready(),
            mv_offset: 0,
            mv_has_more: false,
            tab: ArtistTab::Songs,
            scroll_y: 0.0,
        })
    }

    fn user() -> DetailSnapshot {
        DetailSnapshot::User(UserSnapshot {
            meta: UserDetail::default(),
            playlists: Vec::new(),
            playlists_state: ready(),
            playlist_offset: 0,
            playlist_has_more: false,
            following: Vec::new(),
            following_state: ready(),
            following_private: false,
            following_offset: 0,
            following_has_more: false,
            followers: Vec::new(),
            followers_state: ready(),
            followers_private: false,
            followers_offset: 0,
            followers_has_more: false,
            tab: UserTab::Playlists,
            scroll_y: 0.0,
        })
    }

    #[test]
    fn playlist_and_album_with_same_id_do_not_collide() {
        let mut cache = DetailCache::new();
        assert!(cache.insert(DetailKey::Playlist(7), collection(1, 1)));
        assert!(cache.insert(DetailKey::Album(7), collection(2, 2)));
        let playlist = cache.take(DetailKey::Playlist(7)).unwrap();
        assert!(
            matches!(playlist, DetailSnapshot::Collection(snapshot) if snapshot.songs.len() == 1)
        );
        let album = cache.take(DetailKey::Album(7)).unwrap();
        assert!(matches!(album, DetailSnapshot::Collection(snapshot) if snapshot.songs.len() == 2));
    }

    #[test]
    fn identity_keys_separate_playlist_album_artist_user() {
        let mut cache = DetailCache::new();
        assert!(cache.insert(DetailKey::Playlist(7), collection(1, 1)));
        assert!(cache.insert(DetailKey::Album(7), collection(2, 2)));
        assert!(cache.insert(DetailKey::Artist(7), artist(3)));
        assert!(cache.insert(DetailKey::User(7), user()));
        assert_eq!(cache.entries.len(), MAX_DETAIL_CACHE_ENTRIES);
        // 插入第四页触发 LRU：最旧的 Playlist(7) 被淘汰，其余身份仍独立存在。
        assert!(cache.take(DetailKey::Playlist(7)).is_none());
        assert!(cache.take(DetailKey::Album(7)).is_some());
        assert!(cache.take(DetailKey::Artist(7)).is_some());
        assert!(cache.take(DetailKey::User(7)).is_some());
    }

    #[test]
    fn lru_evicts_the_oldest_insert_and_reinsert_refreshes_recency() {
        let mut cache = DetailCache::new();
        cache.insert(DetailKey::Playlist(1), collection(1, 1));
        cache.insert(DetailKey::Playlist(2), collection(1, 1));
        cache.insert(DetailKey::Playlist(3), collection(1, 1));
        // 命中后重新插入：2 变为最近使用，1 成为最旧。
        let snapshot = cache.take(DetailKey::Playlist(2)).unwrap();
        cache.insert(DetailKey::Playlist(2), snapshot);
        assert!(cache.insert(DetailKey::Playlist(4), collection(1, 1)));
        assert!(cache.take(DetailKey::Playlist(1)).is_none());
        assert!(cache.take(DetailKey::Playlist(2)).is_some());
        assert!(cache.take(DetailKey::Playlist(3)).is_some());
        assert!(cache.take(DetailKey::Playlist(4)).is_some());
    }

    #[test]
    fn total_item_cap_evicts_lru_entries_until_it_fits() {
        let mut cache = DetailCache::new();
        // 每页 120 首，总上限 300：两页 240 可放下，第三页 360 放不下。
        cache.insert(DetailKey::Playlist(1), collection(120, 0));
        cache.insert(DetailKey::Playlist(2), collection(120, 0));
        assert_eq!(cache.total_weight, 240);
        assert!(cache.insert(DetailKey::Playlist(3), collection(120, 0)));
        assert_eq!(cache.entries.len(), 2);
        assert_eq!(cache.total_weight, 240);
        assert!(cache.take(DetailKey::Playlist(1)).is_none());
        assert!(cache.take(DetailKey::Playlist(2)).is_some());
        assert!(cache.take(DetailKey::Playlist(3)).is_some());
        // 恰好等于总上限时允许保留，且仍受页数上限约束。
        let mut cache = DetailCache::new();
        assert!(cache.insert(DetailKey::Artist(1), artist(100)));
        assert!(cache.insert(DetailKey::Artist(2), artist(100)));
        assert!(cache.insert(DetailKey::Artist(3), artist(100)));
        assert_eq!(cache.total_weight, MAX_DETAIL_CACHE_ITEMS);
        assert_eq!(cache.entries.len(), MAX_DETAIL_CACHE_ENTRIES);
    }

    #[test]
    fn oversized_snapshot_is_skipped_and_old_entry_removed() {
        let mut cache = DetailCache::new();
        assert!(cache.insert(DetailKey::Playlist(9), collection(10, 0)));
        // 单页超过 180 首：跳过完整快照；同 key 的旧快照同时被移除。
        assert!(!cache.insert(DetailKey::Playlist(9), collection(200, 0)));
        assert!(cache.take(DetailKey::Playlist(9)).is_none());
        assert_eq!(cache.total_weight, 0);
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn track_id_weight_is_bounded_and_counts_in_snapshot() {
        let small = collection(0, 32).weight();
        let large = collection(0, 32 * 50).weight();
        assert_eq!(small, 1);
        assert_eq!(large, 50);
        let mut cache = DetailCache::new();
        assert!(!cache.insert(DetailKey::Playlist(1), collection(0, 32 * 181)));
    }

    #[test]
    fn invalidate_removes_key_and_bumps_generation() {
        let mut cache = DetailCache::new();
        cache.insert(DetailKey::Album(1), collection(1, 1));
        cache.insert(DetailKey::Playlist(1), collection(1, 1));
        let before = cache.generation();
        cache.invalidate(DetailKey::Playlist(1));
        assert!(cache.generation() > before);
        assert!(cache.take(DetailKey::Playlist(1)).is_none());
        assert!(cache.take(DetailKey::Album(1)).is_some());
    }

    #[test]
    fn user_relationship_invalidation_removes_target_and_referencing_lists() {
        let mut cache = DetailCache::new();
        let mut snapshot = match user() {
            DetailSnapshot::User(snapshot) => snapshot,
            _ => unreachable!(),
        };
        snapshot.meta.uid = 5;
        snapshot.following.push(UserSummary {
            uid: 42,
            nickname: "target".to_string(),
            avatar_url: String::new(),
            followed: false,
        });
        cache.insert(DetailKey::User(5), DetailSnapshot::User(snapshot));
        cache.insert(DetailKey::User(42), user());
        cache.insert(DetailKey::Artist(42), artist(0));

        cache.invalidate_user_relationship(42);
        assert!(cache.take(DetailKey::User(5)).is_none());
        assert!(cache.take(DetailKey::User(42)).is_none());
        assert!(cache.take(DetailKey::Artist(42)).is_some());
    }

    #[test]
    fn user_playlist_refs_invalidation_removes_only_matching_user_snapshots() {
        let mut cache = DetailCache::new();
        let mut snapshot = match user() {
            DetailSnapshot::User(snapshot) => snapshot,
            _ => unreachable!(),
        };
        snapshot.playlists.push(CatalogPlaylist {
            id: 77,
            name: "p".to_string(),
            cover_url: String::new(),
            track_count: 1,
            update_time: 0,
            is_liked: false,
            creator_id: 0,
        });
        cache.insert(DetailKey::User(1), DetailSnapshot::User(snapshot));
        cache.insert(DetailKey::User(2), user());
        cache.insert(DetailKey::Playlist(77), collection(0, 0));

        cache.invalidate_user_playlist_refs(77);
        assert!(cache.take(DetailKey::User(1)).is_none());
        assert!(cache.take(DetailKey::User(2)).is_some());
        assert!(cache.take(DetailKey::Playlist(77)).is_some());
    }

    #[test]
    fn clear_empties_cache_and_bumps_generation() {
        let mut cache = DetailCache::new();
        cache.insert(DetailKey::Artist(1), artist(2));
        let before = cache.generation();
        cache.clear();
        assert_eq!(cache.total_weight, 0);
        assert!(cache.entries.is_empty());
        assert!(cache.generation() > before);
    }
}
