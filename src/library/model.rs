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
}
