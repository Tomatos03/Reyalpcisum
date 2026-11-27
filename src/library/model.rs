//! 曲目领域类型：一首歌的最小身份、文字信息与时长。

use std::time::Duration;

/// 一首歌的纯数据表示；字段私有，只能通过构造器与读取器访问。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Song {
    id: u64,
    title: String,
    artist: String,
    duration: Duration,
}

impl Song {
    /// 网易云音乐的歌曲 ID 是数值；标题与作者在这里只存文本。
    pub fn new(
        id: u64,
        title: impl Into<String>,
        artist: impl Into<String>,
        duration: Duration,
    ) -> Self {
        Self {
            id,
            title: title.into(),
            artist: artist.into(),
            duration,
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn artist(&self) -> &str {
        &self.artist
    }

    pub fn duration(&self) -> Duration {
        self.duration
    }
}

/// 歌单用歌曲 ID 保存曲目引用，避免复制完整的 `Song` 数据。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Playlist {
    id: u64,
    name: String,
    song_ids: Vec<u64>,
}

impl Playlist {
    pub fn new(id: u64, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            song_ids: Vec::new(),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn song_ids(&self) -> &[u64] {
        &self.song_ids
    }

    /// 按添加顺序记录一首歌。
    pub fn push_song(&mut self, song_id: u64) {
        self.song_ids.push(song_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn song_keeps_its_identity_and_text() {
        let song = Song::new(1_384_367, "晴天", "周杰伦", Duration::from_secs(269));

        assert_eq!(song.id(), 1_384_367);
        assert_eq!(song.title(), "晴天");
        assert_eq!(song.artist(), "周杰伦");
        assert_eq!(song.duration(), Duration::from_secs(269));
    }

    #[test]
    fn playlist_keeps_song_order() {
        let mut playlist = Playlist::new(42, "我喜欢的音乐");
        playlist.push_song(1);
        playlist.push_song(2);
        playlist.push_song(3);

        assert_eq!(playlist.id(), 42);
        assert_eq!(playlist.name(), "我喜欢的音乐");
        assert_eq!(playlist.song_ids(), &[1u64, 2, 3]);
    }
}
