//! 播放队列：保存歌曲 ID、当前游标与循环模式。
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
    cursor: Option<usize>,
    repeat: RepeatMode,
}

impl PlaybackQueue {
    pub fn new(song_ids: Vec<u64>) -> Self {
        Self {
            song_ids,
            cursor: None,
            repeat: RepeatMode::All,
        }
    }

    pub fn song_ids(&self) -> &[u64] {
        &self.song_ids
    }

    pub fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    pub fn repeat(&self) -> RepeatMode {
        self.repeat
    }

    pub fn set_repeat(&mut self, repeat: RepeatMode) {
        self.repeat = repeat;
    }

    /// 当前正在播放的歌曲 ID；队列未开始或为空时返回 `None`。
    pub fn current(&self) -> Option<u64> {
        self.cursor.and_then(|ix| self.song_ids.get(ix).copied())
    }

    /// 从第一首开始播放。
    pub fn start(&mut self) -> Option<u64> {
        if self.song_ids.is_empty() {
            self.cursor = None;
        } else {
            self.cursor = Some(0);
        }
        self.current()
    }

    /// 前进到下一曲。空队列或不可继续时返回 `None`，游标保持不变。
    pub fn next(&mut self) -> Option<u64> {
        if self.song_ids.is_empty() {
            return None;
        }

        let ix = match self.cursor {
            None => 0,
            Some(ix) => match self.repeat {
                RepeatMode::One => ix,
                RepeatMode::All => (ix + 1) % self.song_ids.len(),
                RepeatMode::None => {
                    if ix + 1 < self.song_ids.len() {
                        ix + 1
                    } else {
                        return None;
                    }
                }
            },
        };

        self.cursor = Some(ix);
        self.current()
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
}
