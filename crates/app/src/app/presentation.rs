//! 展示辅助：只保留由真实数据派生的视觉参数，不再存放任何演示内容。

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{rgb, Hsla, SharedString};
use reyalpcisum_core::library::model::Song;
use reyalpcisum_core::player::model::TrackInfo;

use super::metrics;

const COVER_COLORS: [u32; 4] = [0x303035, 0x45454B, 0x5A5A61, 0x77777E];
const MAX_SONG_ROWS: usize = 2048;

/// 沉浸页背景按真实曲目 ID 取稳定中性色，给基础暗色轻微染色。
pub(super) fn immersive_tint(track: Option<&TrackInfo>) -> Hsla {
    const COLORS: [u32; 4] = [0x303035, 0x45454B, 0x5A5A61, 0x77777E];
    let base = metrics::immersive_background();
    match track {
        Some(track) => {
            let tint = Hsla::from(rgb(COLORS[(track.id() % COLORS.len() as u64) as usize]));
            metrics::mix(base, tint, 0.30)
        }
        None => base,
    }
}

pub(super) fn cover_color(id: u64) -> Hsla {
    metrics::color(COVER_COLORS[(id % COVER_COLORS.len() as u64) as usize])
}

pub(super) fn cover_mark(text: &str, fallback: char) -> String {
    text.chars()
        .find(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or(fallback)
        .to_string()
}

/// 曲目行展示数据：文本用 SharedString，渲染时只做廉价 clone，
/// 不缓存翻译后的 fallback 文案。
#[derive(Clone)]
pub(super) struct SongRowView {
    pub key: SharedString,
    pub title: SharedString,
    pub artist: SharedString,
    pub album: SharedString,
    pub duration: SharedString,
    pub thumbnail_url: Option<SharedString>,
    pub audio_url: Option<SharedString>,
    pub audio_trial: bool,
    pub mark: SharedString,
    pub color: Hsla,
}

/// 按列表前缀 + 曲目 ID 复用展示数据；上限 2048，超出后清空重建。
#[derive(Default)]
pub(super) struct SongRowCache {
    entries: RefCell<HashMap<(&'static str, u64), SongRowView>>,
}

fn song_row_view(prefix: &'static str, song: &Song) -> SongRowView {
    let id = song.id();
    SongRowView {
        key: format!("{prefix}-{id}").into(),
        title: song.title().into(),
        artist: song.artist().into(),
        album: song.album().into(),
        duration: super::state::format_duration(song.duration()).into(),
        thumbnail_url: song
            .cover_url()
            .filter(|url| !url.is_empty())
            .map(super::image_url::row)
            .map(SharedString::from),
        audio_url: song.audio_url().map(SharedString::from),
        audio_trial: song.audio_trial(),
        mark: cover_mark(song.title(), '♪').into(),
        color: cover_color(id),
    }
}

impl SongRowCache {
    pub(super) fn get_or_insert(&self, prefix: &'static str, song: &Song) -> SongRowView {
        let key = (prefix, song.id());
        {
            let entries = self.entries.borrow();
            if let Some(view) = entries.get(&key) {
                // 命中即返回 clone，借用不跨越 UI 回调。
                return view.clone();
            }
        }
        let mut entries = self.entries.borrow_mut();
        if entries.len() >= MAX_SONG_ROWS {
            // 到上限直接重建，省去逐条淘汰的状态。
            entries.clear();
        }
        let view = song_row_view(prefix, song);
        entries.insert(key, view.clone());
        view
    }

    pub(super) fn clear(&self) {
        self.entries.borrow_mut().clear();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn song(id: u64, title: &str) -> Song {
        Song::new(id, title, "artist", Duration::from_secs(75))
    }

    #[test]
    fn hit_returns_cached_view_without_growing() {
        let cache = SongRowCache::default();
        let song = song(7, "  hello");
        let first = cache.get_or_insert("home", &song);
        let second = cache.get_or_insert("home", &song);
        assert_eq!(first.mark, SharedString::from("H"));
        assert_eq!(first.duration, SharedString::from("01:15"));
        assert_eq!(second.title, first.title);
        assert_eq!(second.mark, first.mark);
        assert_eq!(cache.entries.borrow().len(), 1);
    }

    #[test]
    fn same_id_with_different_prefix_is_isolated() {
        let cache = SongRowCache::default();
        let song = song(9, "song");
        let a = cache.get_or_insert("home-recent", &song);
        let b = cache.get_or_insert("queue", &song);
        assert_eq!(a.key, SharedString::from("home-recent-9"));
        assert_eq!(b.key, SharedString::from("queue-9"));
        assert_eq!(cache.entries.borrow().len(), 2);
        assert!(cache.entries.borrow().contains_key(&("home-recent", 9)));
        assert!(cache.entries.borrow().contains_key(&("queue", 9)));
    }

    #[test]
    fn overflow_clears_and_rebuilds() {
        let cache = SongRowCache::default();
        for id in 0..MAX_SONG_ROWS as u64 {
            cache.get_or_insert("bulk", &song(id, "song"));
        }
        assert_eq!(cache.entries.borrow().len(), MAX_SONG_ROWS);
        let fresh = cache.get_or_insert("bulk", &song(MAX_SONG_ROWS as u64, "fresh"));
        assert_eq!(cache.entries.borrow().len(), 1);
        assert_eq!(fresh.title, SharedString::from("fresh"));
        assert!(!cache.entries.borrow().contains_key(&("bulk", 0)));
    }

    #[test]
    fn clear_invalidates_entries() {
        let cache = SongRowCache::default();
        let old = cache.get_or_insert("songs", &song(3, "before"));
        assert_eq!(old.title, SharedString::from("before"));
        cache.clear();
        assert!(cache.entries.borrow().is_empty());
        let new = cache.get_or_insert("songs", &song(3, "after"));
        assert_eq!(new.title, SharedString::from("after"));
        assert_eq!(cache.entries.borrow().len(), 1);
    }
}
