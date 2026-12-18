//! 播放队列：保存歌曲 ID、当前播放歌曲与循环模式。
//!
//! 这里只处理“队列的顺序与下一曲”，不碰播放器和网络。

use serde::{Deserialize, Serialize};

/// 循环模式决定播到末尾后的行为。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepeatMode {
    /// 播完队列就停在最后一首。
    None,
    /// 播完最后一首回到第一首。
    All,
    /// 一直重复当前这一首。
    One,
}

/// 队列内单曲移动方向。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum QueueMoveDirection {
    Up,
    Down,
}

/// 可持久化的完整队列状态：原始顺序、实际播放顺序、当前曲目与两种模式。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueueSnapshot {
    pub song_ids: Vec<u64>,
    pub play_order: Vec<u64>,
    pub current_song: Option<u64>,
    pub repeat: RepeatMode,
    pub shuffle: bool,
}

/// 播放队列的纯状态；操作都是显式方法，不把模式散落成多个 `bool`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlaybackQueue {
    song_ids: Vec<u64>,
    play_order: Vec<u64>,
    current_song: Option<u64>,
    repeat: RepeatMode,
    shuffle: bool,
}

/// 按输入顺序保留首次出现；队列中的歌曲 ID 不允许重复。
fn dedup_ids(ids: impl IntoIterator<Item = u64>) -> Vec<u64> {
    let mut seen = std::collections::HashSet::new();
    ids.into_iter().filter(|id| seen.insert(*id)).collect()
}

impl PlaybackQueue {
    pub fn new(song_ids: Vec<u64>) -> Self {
        let song_ids = dedup_ids(song_ids);
        Self {
            play_order: song_ids.clone(),
            song_ids,
            current_song: None,
            repeat: RepeatMode::All,
            shuffle: false,
        }
    }

    /// 导出完整队列状态，供持久化层原样保存。
    pub fn snapshot(&self) -> QueueSnapshot {
        QueueSnapshot {
            song_ids: self.song_ids.clone(),
            play_order: self.play_order.clone(),
            current_song: self.current_song,
            repeat: self.repeat,
            shuffle: self.shuffle,
        }
    }

    /// 从快照重建队列；过滤未知/重复 ID，保持给定播放顺序并补全缺失曲目。
    ///
    /// 当前曲目不在播放顺序中时丢弃；`repeat`/`shuffle` 按快照恢复，
    /// 不会重新洗牌，因此持久化的随机顺序可以原样还原。
    pub fn restore(snapshot: QueueSnapshot) -> Self {
        let song_ids = dedup_ids(snapshot.song_ids);
        let available: std::collections::HashSet<u64> = song_ids.iter().copied().collect();
        let mut seen = std::collections::HashSet::with_capacity(song_ids.len());
        let mut play_order = Vec::with_capacity(song_ids.len());
        for id in snapshot.play_order {
            if available.contains(&id) && seen.insert(id) {
                play_order.push(id);
            }
        }
        for id in &song_ids {
            if seen.insert(*id) {
                play_order.push(*id);
            }
        }
        let current_song = snapshot.current_song.filter(|id| seen.contains(id));
        Self {
            song_ids,
            play_order,
            current_song,
            repeat: snapshot.repeat,
            shuffle: snapshot.shuffle,
        }
    }

    /// 原始歌单顺序；随机模式不会改写它。
    pub fn song_ids(&self) -> &[u64] {
        &self.song_ids
    }

    /// 实际播放顺序；随机模式下是注入的洗牌结果。
    pub fn play_order(&self) -> &[u64] {
        &self.play_order
    }

    pub fn is_shuffled(&self) -> bool {
        self.shuffle
    }

    /// 把歌曲追加到队列末尾，不打断当前播放。
    /// 已在队列中的 ID 与本次输入内的重复项都不会再次加入。
    /// 随机模式下新歌曲也进入播放顺序的末尾。
    pub fn append(&mut self, ids: &[u64]) {
        let existing: std::collections::HashSet<u64> = self.song_ids.iter().copied().collect();
        let appended = dedup_ids(ids.iter().copied().filter(|id| !existing.contains(id)));
        if appended.is_empty() {
            return;
        }
        self.song_ids.extend_from_slice(&appended);
        if self.shuffle {
            self.play_order.extend_from_slice(&appended);
        } else {
            self.play_order = self.song_ids.clone();
        }
    }

    /// 启用随机播放。`order` 通常由服务层生成为 `song_ids` 的排列；
    /// 这里仍会过滤未知 ID、去掉重复项，并把缺失的歌曲按原始顺序补到末尾，
    /// 保证 `play_order` 始终是 `song_ids` 的唯一排列。
    /// 切换时按歌曲 ID 保持当前歌曲；若它不在新顺序里，`next` 会从第一首开始。
    pub fn enable_shuffle(&mut self, order: Vec<u64>) {
        let available: std::collections::HashSet<u64> = self.song_ids.iter().copied().collect();
        let mut seen = std::collections::HashSet::with_capacity(self.song_ids.len());
        let mut play_order = Vec::with_capacity(self.song_ids.len());
        for id in order {
            if available.contains(&id) && seen.insert(id) {
                play_order.push(id);
            }
        }
        for id in &self.song_ids {
            if seen.insert(*id) {
                play_order.push(*id);
            }
        }
        self.play_order = play_order;
        self.shuffle = true;
    }

    /// 关闭随机播放，恢复原始顺序并保持当前歌曲。
    pub fn disable_shuffle(&mut self) {
        self.play_order = self.song_ids.clone();
        self.shuffle = false;
    }

    /// 把 `song_id` 在播放顺序中上移或下移一位。
    ///
    /// 目标不存在、队列为空或已在边界时返回 `false` 且不修改队列。
    /// 移动以当前 `play_order` 为准，`current_song` 身份保持不变；
    /// 随机模式下移动后关闭随机播放，并让 `song_ids` 与 `play_order`
    /// 同步为移动后的顺序。非随机模式下两者同样保持一致。
    pub fn move_song(&mut self, song_id: u64, direction: QueueMoveDirection) -> bool {
        let Some(index) = self.play_order.iter().position(|&id| id == song_id) else {
            return false;
        };
        let target = match direction {
            QueueMoveDirection::Up => match index.checked_sub(1) {
                Some(target) => target,
                None => return false,
            },
            QueueMoveDirection::Down => {
                let target = index + 1;
                if target >= self.play_order.len() {
                    return false;
                }
                target
            }
        };
        self.play_order.swap(index, target);
        self.shuffle = false;
        self.song_ids = self.play_order.clone();
        true
    }

    /// 当前歌曲在播放顺序中的位置；当前歌曲不在队列里时返回 `None`。
    pub fn cursor(&self) -> Option<usize> {
        self.current_song
            .and_then(|id| self.play_order.iter().position(|&x| x == id))
    }

    pub fn repeat(&self) -> RepeatMode {
        self.repeat
    }

    pub fn set_repeat(&mut self, repeat: RepeatMode) {
        self.repeat = repeat;
    }

    /// 当前正在播放的歌曲 ID；队列未开始或为空时返回 `None`。
    pub fn current(&self) -> Option<u64> {
        self.current_song
    }

    /// 从第一首开始播放。
    pub fn start(&mut self) -> Option<u64> {
        self.current_song = self.play_order.first().copied();
        self.current_song
    }

    /// 从指定歌曲开始播放；歌曲不在播放顺序中时退回第一首。
    pub fn start_at(&mut self, song_id: u64) -> Option<u64> {
        self.current_song = self
            .play_order
            .iter()
            .find(|&&id| id == song_id)
            .copied()
            .or_else(|| self.play_order.first().copied());
        self.current_song
    }

    /// 自然播完后前进到下一曲。空队列或不可继续时返回 `None`，当前歌曲保持不变。
    ///
    /// 单曲循环返回当前曲；列表循环回绕到队首；顺序播放到末尾返回 `None`。
    pub fn next(&mut self) -> Option<u64> {
        if self.play_order.is_empty() {
            return None;
        }

        let len = self.play_order.len();
        let ix = match self.cursor() {
            None => 0,
            Some(ix) => match self.repeat {
                RepeatMode::One => ix,
                RepeatMode::All => (ix + 1) % len,
                RepeatMode::None => {
                    if ix + 1 < len {
                        ix + 1
                    } else {
                        return None;
                    }
                }
            },
        };

        self.current_song = self.play_order.get(ix).copied();
        self.current_song
    }

    /// 用户手动点「上一首」。当前歌曲不在队列中时回到最后一首；
    /// 列表循环在队首回绕到队尾，单曲循环与顺序播放在队首返回 `None`。
    pub fn previous(&mut self) -> Option<u64> {
        if self.play_order.is_empty() {
            return None;
        }

        let len = self.play_order.len();
        let ix = match self.cursor() {
            None => len - 1,
            Some(0) => match self.repeat {
                RepeatMode::All => len - 1,
                RepeatMode::One | RepeatMode::None => return None,
            },
            Some(ix) => ix - 1,
        };

        self.current_song = self.play_order.get(ix).copied();
        self.current_song
    }

    /// 切换歌单：只替换队列内容，保留当前正在播放的歌。
    ///
    /// 即使新歌单不含当前歌曲，也继续播放它；`next` 会从新歌单第一首开始。
    /// 切换后随机模式关闭，需要时用 `enable_shuffle` 注入新顺序。
    pub fn replace_songs(&mut self, song_ids: Vec<u64>) {
        self.song_ids = dedup_ids(song_ids);
        self.play_order = self.song_ids.clone();
        self.shuffle = false;
    }

    /// 从 `play_order` 中截掉指定歌曲之前的项，并让它成为当前曲。
    ///
    /// 找不到该歌曲时不修改队列并返回 `None`。截断后随机模式关闭，
    /// `song_ids` 与 `play_order` 保持为截断后的实际顺序。
    pub fn truncate_from(&mut self, song_id: u64) -> Option<u64> {
        let index = self.play_order.iter().position(|&id| id == song_id)?;
        self.play_order.drain(..index);
        self.song_ids = self.play_order.clone();
        self.current_song = Some(song_id);
        self.shuffle = false;
        Some(song_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_wraps_to_first_when_repeat_all() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3]);
        assert_eq!(queue.repeat(), RepeatMode::All);

        assert_eq!(queue.start(), Some(1));
        assert_eq!(queue.cursor(), Some(0));
        assert_eq!(queue.next(), Some(2));
        assert_eq!(queue.next(), Some(3));
        assert_eq!(queue.next(), Some(1));
        assert_eq!(queue.cursor(), Some(0));
    }

    #[test]
    fn start_at_selects_song_and_falls_back_to_first() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3]);
        assert_eq!(queue.start_at(2), Some(2));
        assert_eq!(queue.cursor(), Some(1));
        assert_eq!(queue.next(), Some(3));

        let mut queue = PlaybackQueue::new(vec![1, 2, 3]);
        assert_eq!(queue.start_at(9), Some(1));
        assert_eq!(queue.cursor(), Some(0));
    }

    #[test]
    fn previous_wraps_or_stays_at_start() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3]);
        assert_eq!(queue.start(), Some(1));
        assert_eq!(queue.next(), Some(2));
        assert_eq!(queue.previous(), Some(1));
        assert_eq!(queue.previous(), Some(3));

        queue.set_repeat(RepeatMode::One);
        queue.start();
        assert_eq!(queue.previous(), None);
        assert_eq!(queue.current(), Some(1));

        queue.set_repeat(RepeatMode::None);
        queue.start();
        assert_eq!(queue.previous(), None);
        assert_eq!(queue.current(), Some(1));
    }

    #[test]
    fn next_stops_at_end_when_repeat_none() {
        let mut queue = PlaybackQueue::new(vec![1, 2]);
        queue.set_repeat(RepeatMode::None);

        assert_eq!(queue.start(), Some(1));
        assert_eq!(queue.next(), Some(2));
        assert_eq!(queue.next(), None);
        assert_eq!(queue.current(), Some(2));
    }

    #[test]
    fn repeat_one_keeps_current_song() {
        let mut queue = PlaybackQueue::new(vec![1, 2]);
        queue.set_repeat(RepeatMode::One);

        assert_eq!(queue.start(), Some(1));
        assert_eq!(queue.next(), Some(1));
        assert_eq!(queue.cursor(), Some(0));
    }

    #[test]
    fn shuffle_order_visits_each_song_once_before_repeating() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3]);
        queue.enable_shuffle(vec![3, 1, 2]);

        assert!(queue.is_shuffled());
        assert_eq!(queue.play_order(), &[3u64, 1, 2]);
        assert_eq!(queue.song_ids(), &[1u64, 2, 3]);

        let first_round: Vec<u64> = (0..3).map(|_| queue.next().unwrap()).collect();
        assert_eq!(first_round, vec![3, 1, 2]);
        assert_eq!(queue.next(), Some(3));
    }

    #[test]
    fn changing_shuffle_keeps_current_song() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3]);
        assert_eq!(queue.start(), Some(1));
        assert_eq!(queue.next(), Some(2));

        queue.enable_shuffle(vec![3, 1, 2]);
        assert_eq!(queue.current(), Some(2));
        assert_eq!(queue.next(), Some(3));

        queue.disable_shuffle();
        assert!(!queue.is_shuffled());
        assert_eq!(queue.current(), Some(3));
        assert_eq!(queue.play_order(), &[1u64, 2, 3]);
    }

    #[test]
    fn switching_playlist_keeps_present_current_song() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3]);
        assert_eq!(queue.start(), Some(1));
        assert_eq!(queue.next(), Some(2));

        queue.replace_songs(vec![9, 2, 8]);

        assert_eq!(queue.current(), Some(2));
        assert_eq!(queue.cursor(), Some(1));
        assert_eq!(queue.song_ids(), &[9u64, 2, 8]);
        assert_eq!(queue.next(), Some(8));
    }

    #[test]
    fn reordering_keeps_current_song_and_applies_new_order() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3, 4]);
        assert_eq!(queue.start_at(2), Some(2));

        queue.replace_songs(vec![1, 3, 4, 2]);

        assert_eq!(queue.current(), Some(2));
        assert_eq!(queue.play_order(), &[1, 3, 4, 2]);
        assert_eq!(queue.cursor(), Some(3));
        assert_eq!(queue.next(), Some(1));
    }

    #[test]
    fn switching_playlist_keeps_detached_current_song() {
        let mut queue = PlaybackQueue::new(vec![1, 2]);
        assert_eq!(queue.start(), Some(1));
        assert_eq!(queue.next(), Some(2));

        queue.replace_songs(vec![7, 8]);

        assert_eq!(queue.current(), Some(2));
        assert_eq!(queue.cursor(), None);
        assert_eq!(queue.next(), Some(7));
    }

    #[test]
    fn new_and_replace_songs_dedup_keeping_first_occurrence() {
        let queue = PlaybackQueue::new(vec![1, 2, 1, 3, 2]);
        assert_eq!(queue.song_ids(), &[1u64, 2, 3]);
        assert_eq!(queue.play_order(), &[1u64, 2, 3]);

        let mut queue = PlaybackQueue::new(Vec::new());
        queue.replace_songs(vec![4, 5, 4, 6, 5]);
        assert_eq!(queue.song_ids(), &[4u64, 5, 6]);
        assert_eq!(queue.play_order(), &[4u64, 5, 6]);
    }

    #[test]
    fn append_dedups_against_existing_and_within_input() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 1]);
        queue.append(&[2, 3, 3, 4, 1]);
        assert_eq!(queue.song_ids(), &[1u64, 2, 3, 4]);
        assert_eq!(queue.play_order(), &[1u64, 2, 3, 4]);

        queue.append(&[2, 4]);
        assert_eq!(queue.song_ids(), &[1u64, 2, 3, 4]);
    }

    #[test]
    fn append_dedups_in_shuffle_order_at_the_tail() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3]);
        queue.enable_shuffle(vec![3, 1, 2]);
        queue.append(&[2, 4, 4, 1, 5]);

        assert_eq!(queue.song_ids(), &[1u64, 2, 3, 4, 5]);
        assert_eq!(queue.play_order(), &[3u64, 1, 2, 4, 5]);
    }

    #[test]
    fn enable_shuffle_filters_unknown_and_duplicate_ids() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3]);
        queue.enable_shuffle(vec![2, 2, 9, 1]);

        assert!(queue.is_shuffled());
        assert_eq!(queue.play_order(), &[2u64, 1, 3]);
    }

    #[test]
    fn truncate_from_in_normal_order_keeps_suffix() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3, 4]);
        queue.set_repeat(RepeatMode::None);
        assert_eq!(queue.start_at(2), Some(2));

        assert_eq!(queue.truncate_from(3), Some(3));
        assert_eq!(queue.current(), Some(3));
        assert_eq!(queue.song_ids(), &[3u64, 4]);
        assert_eq!(queue.play_order(), &[3u64, 4]);
        assert_eq!(queue.next(), Some(4));
        assert_eq!(queue.previous(), Some(3));
    }

    #[test]
    fn truncate_from_in_shuffle_order_uses_play_order_and_disables_shuffle() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3, 4]);
        queue.set_repeat(RepeatMode::None);
        queue.enable_shuffle(vec![4, 2, 3, 1]);
        assert_eq!(queue.start_at(2), Some(2));

        assert_eq!(queue.truncate_from(3), Some(3));
        assert!(!queue.is_shuffled());
        assert_eq!(queue.current(), Some(3));
        assert_eq!(queue.song_ids(), &[3u64, 1]);
        assert_eq!(queue.play_order(), &[3u64, 1]);
        assert_eq!(queue.next(), Some(1));
        assert_eq!(queue.previous(), Some(3));
    }

    #[test]
    fn truncate_from_unknown_id_leaves_queue_unchanged() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3]);
        queue.enable_shuffle(vec![2, 3, 1]);
        assert_eq!(queue.start_at(2), Some(2));

        assert_eq!(queue.truncate_from(9), None);
        assert_eq!(queue.current(), Some(2));
        assert_eq!(queue.song_ids(), &[1u64, 2, 3]);
        assert_eq!(queue.play_order(), &[2u64, 3, 1]);
        assert!(queue.is_shuffled());
    }

    #[test]
    fn repeat_mode_survives_queue_changes_and_truncation() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3]);
        queue.set_repeat(RepeatMode::One);
        queue.replace_songs(vec![3, 2, 1]);
        assert_eq!(queue.repeat(), RepeatMode::One);

        queue.truncate_from(2);
        assert_eq!(queue.repeat(), RepeatMode::One);
        assert_eq!(queue.next(), Some(2));
    }

    #[test]
    fn snapshot_restore_round_trips_every_field() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3, 4]);
        queue.set_repeat(RepeatMode::None);
        queue.enable_shuffle(vec![4, 2, 1, 3]);
        assert_eq!(queue.start_at(2), Some(2));

        let restored = PlaybackQueue::restore(queue.snapshot());

        assert_eq!(restored, queue);
        assert_eq!(restored.song_ids(), &[1u64, 2, 3, 4]);
        assert_eq!(restored.play_order(), &[4u64, 2, 1, 3]);
        assert_eq!(restored.current(), Some(2));
        assert_eq!(restored.repeat(), RepeatMode::None);
        assert!(restored.is_shuffled());
    }

    #[test]
    fn restore_filters_unknown_and_duplicate_ids_and_appends_missing() {
        let restored = PlaybackQueue::restore(QueueSnapshot {
            song_ids: vec![1, 2, 1, 3],
            play_order: vec![9, 3, 3, 1],
            current_song: Some(3),
            repeat: RepeatMode::All,
            shuffle: true,
        });

        assert_eq!(restored.song_ids(), &[1u64, 2, 3]);
        assert_eq!(restored.play_order(), &[3u64, 1, 2]);
        assert_eq!(restored.current(), Some(3));
        assert!(restored.is_shuffled());
    }

    #[test]
    fn restore_drops_current_song_missing_from_play_order() {
        let restored = PlaybackQueue::restore(QueueSnapshot {
            song_ids: vec![1, 2],
            play_order: vec![2, 1],
            current_song: Some(9),
            repeat: RepeatMode::One,
            shuffle: false,
        });

        assert_eq!(restored.current(), None);
        assert_eq!(restored.play_order(), &[2u64, 1]);
        assert_eq!(restored.repeat(), RepeatMode::One);
        assert!(!restored.is_shuffled());
    }

    #[test]
    fn move_song_swaps_adjacent_tracks_in_normal_order() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3, 4]);
        assert_eq!(queue.start_at(3), Some(3));

        assert!(queue.move_song(4, QueueMoveDirection::Up));
        assert_eq!(queue.play_order(), &[1u64, 2, 4, 3]);
        assert_eq!(queue.song_ids(), &[1u64, 2, 4, 3]);
        assert_eq!(queue.current(), Some(3));
        assert!(!queue.is_shuffled());

        assert!(queue.move_song(4, QueueMoveDirection::Down));
        assert_eq!(queue.play_order(), &[1u64, 2, 3, 4]);
        assert_eq!(queue.song_ids(), &[1u64, 2, 3, 4]);
    }

    #[test]
    fn move_song_keeps_current_song_identity_when_moving_it() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3]);
        assert_eq!(queue.start_at(2), Some(2));

        assert!(queue.move_song(2, QueueMoveDirection::Up));
        assert_eq!(queue.current(), Some(2));
        assert_eq!(queue.cursor(), Some(0));
        assert_eq!(queue.play_order(), &[2u64, 1, 3]);
        assert_eq!(queue.next(), Some(1));

        let mut queue = PlaybackQueue::new(vec![1, 2, 3]);
        assert_eq!(queue.start_at(2), Some(2));
        assert!(queue.move_song(2, QueueMoveDirection::Down));
        assert_eq!(queue.current(), Some(2));
        assert_eq!(queue.cursor(), Some(2));
        assert_eq!(queue.play_order(), &[1u64, 3, 2]);
    }

    #[test]
    fn move_song_ignores_boundaries_unknown_songs_empty_and_single() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3]);
        queue.enable_shuffle(vec![2, 3, 1]);
        let before = queue.clone();

        // 随机播放顺序为 [2, 3, 1]：首项 2 不能上移，末项 1 不能下移。
        assert!(!queue.move_song(2, QueueMoveDirection::Up));
        assert!(!queue.move_song(1, QueueMoveDirection::Down));
        assert!(!queue.move_song(9, QueueMoveDirection::Up));
        assert!(!queue.move_song(9, QueueMoveDirection::Down));
        assert_eq!(queue, before);

        let mut single = PlaybackQueue::new(vec![7]);
        single.start();
        let before = single.clone();
        assert!(!single.move_song(7, QueueMoveDirection::Up));
        assert!(!single.move_song(7, QueueMoveDirection::Down));
        assert_eq!(single, before);

        let mut empty = PlaybackQueue::new(Vec::new());
        assert!(!empty.move_song(1, QueueMoveDirection::Up));
        assert_eq!(empty.play_order(), &[] as &[u64]);
    }

    #[test]
    fn move_song_uses_play_order_and_disables_shuffle() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3, 4]);
        queue.enable_shuffle(vec![4, 2, 3, 1]);
        assert_eq!(queue.start_at(2), Some(2));

        assert!(queue.move_song(2, QueueMoveDirection::Up));
        assert!(!queue.is_shuffled());
        assert_eq!(queue.current(), Some(2));
        assert_eq!(queue.play_order(), &[2u64, 4, 3, 1]);
        assert_eq!(queue.song_ids(), &[2u64, 4, 3, 1]);
        assert_eq!(queue.next(), Some(4));
    }

    #[test]
    fn restore_empty_snapshot_is_an_empty_queue() {
        let restored = PlaybackQueue::restore(QueueSnapshot {
            song_ids: Vec::new(),
            play_order: vec![1, 2],
            current_song: Some(1),
            repeat: RepeatMode::All,
            shuffle: true,
        });

        assert!(restored.song_ids().is_empty());
        assert!(restored.play_order().is_empty());
        assert_eq!(restored.current(), None);
    }
}
