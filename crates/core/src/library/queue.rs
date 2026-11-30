//! 播放队列：保存歌曲 ID、当前播放歌曲与循环模式。
//!
//! 这里只处理“队列的顺序与下一曲”，不碰播放器和网络。

/// 循环模式决定播到末尾后的行为。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepeatMode {
    /// 播完队列就停在最后一首。
    None,
    /// 播完最后一首回到第一首。
    All,
    /// 一直重复当前这一首。
    One,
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

impl PlaybackQueue {
    pub fn new(song_ids: Vec<u64>) -> Self {
        Self {
            play_order: song_ids.clone(),
            song_ids,
            current_song: None,
            repeat: RepeatMode::All,
            shuffle: false,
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
    /// 随机模式下新歌曲也进入播放顺序的末尾。
    pub fn append(&mut self, ids: &[u64]) {
        self.song_ids.extend_from_slice(ids);
        if self.shuffle {
            self.play_order.extend_from_slice(ids);
        } else {
            self.play_order = self.song_ids.clone();
        }
    }

    /// 启用随机播放。`order` 必须是 `song_ids` 的一个排列，由服务层生成。
    /// 切换时按歌曲 ID 保持当前歌曲；若它不在新顺序里，`next` 会从第一首开始。
    pub fn enable_shuffle(&mut self, order: Vec<u64>) {
        self.play_order = order;
        self.shuffle = true;
    }

    /// 关闭随机播放，恢复原始顺序并保持当前歌曲。
    pub fn disable_shuffle(&mut self) {
        self.play_order = self.song_ids.clone();
        self.shuffle = false;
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

    /// 前进到下一曲。空队列或不可继续时返回 `None`，当前歌曲保持不变。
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

    /// 回到上一曲。当前歌曲不在队列中时回到最后一首；
    /// 在队列开头时按循环模式回绕或保持当前歌曲。
    pub fn previous(&mut self) -> Option<u64> {
        if self.play_order.is_empty() {
            return None;
        }

        let len = self.play_order.len();
        let ix = match self.cursor() {
            None => len - 1,
            Some(0) => match self.repeat {
                RepeatMode::One => 0,
                RepeatMode::All => len - 1,
                RepeatMode::None => return Some(self.current_song?),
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
        self.song_ids = song_ids;
        self.play_order = self.song_ids.clone();
        self.shuffle = false;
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

        queue.set_repeat(RepeatMode::None);
        queue.start();
        assert_eq!(queue.previous(), Some(1));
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
}
