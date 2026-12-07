//! 曲目领域类型：一首歌的最小身份、文字信息与时长。

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// 一首歌的纯数据表示；字段私有，只能通过构造器与读取器访问。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Song {
    id: u64,
    title: String,
    artist: String,
    /// 首位艺人的 ID；缺失或为 0 时表示没有可跳转的艺人页。
    artist_id: Option<u64>,
    duration: Duration,
    album: String,
    cover_url: Option<String>,
    /// 调用方预先解析的播放地址；通常为空，点击播放时由控制器按当前音质懒解析。
    audio_url: Option<String>,
    /// 上面的播放地址是否只是试听片段。
    audio_trial: bool,
    /// 上架时间（Unix 毫秒），接口没有返回时为 `None`。
    publish_time_ms: Option<u64>,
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
            artist_id: None,
            duration,
            album: String::new(),
            cover_url: None,
            audio_url: None,
            audio_trial: false,
            publish_time_ms: None,
        }
    }

    /// 补上从搜索/详情接口获得的专辑、封面与上架时间。
    pub fn with_meta(
        mut self,
        album: impl Into<String>,
        cover_url: Option<String>,
        publish_time_ms: Option<u64>,
    ) -> Self {
        self.album = album.into();
        self.cover_url = cover_url;
        self.publish_time_ms = publish_time_ms;
        self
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

    /// 首位艺人的 ID；0 视为未知，统一收敛为 `None`。
    pub fn with_artist_id(mut self, artist_id: Option<u64>) -> Self {
        self.artist_id = artist_id.filter(|id| *id != 0);
        self
    }

    pub fn artist_id(&self) -> Option<u64> {
        self.artist_id
    }

    pub fn duration(&self) -> Duration {
        self.duration
    }

    pub fn album(&self) -> &str {
        &self.album
    }

    pub fn cover_url(&self) -> Option<&str> {
        self.cover_url.as_deref()
    }

    pub fn with_audio_url(mut self, url: Option<String>, trial: bool) -> Self {
        self.audio_url = url;
        self.audio_trial = trial;
        self
    }

    pub fn audio_url(&self) -> Option<&str> {
        self.audio_url.as_deref()
    }

    pub fn audio_trial(&self) -> bool {
        self.audio_trial
    }

    pub fn publish_time_ms(&self) -> Option<u64> {
        self.publish_time_ms
    }
}

/// 歌单相关的用户摘要：创建者与最近收藏者共用。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlaylistUser {
    id: u64,
    nickname: String,
    avatar_url: Option<String>,
}

impl PlaylistUser {
    pub fn new(id: u64, nickname: impl Into<String>, avatar_url: Option<String>) -> Self {
        Self {
            id,
            nickname: nickname.into(),
            avatar_url,
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn nickname(&self) -> &str {
        &self.nickname
    }

    pub fn avatar_url(&self) -> Option<&str> {
        self.avatar_url.as_deref()
    }
}

/// 歌单详情头部需要的展示元数据。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlaylistMeta {
    pub cover_url: Option<String>,
    pub description: String,
    pub tags: Vec<String>,
    pub creator: Option<PlaylistUser>,
    pub subscribers: Vec<PlaylistUser>,
    pub play_count: u64,
    pub subscribed_count: u64,
    pub comment_count: u64,
    pub share_count: u64,
    pub track_count: u64,
    pub create_time_ms: u64,
    pub update_time_ms: u64,
    pub subscribed: bool,
}

/// 歌单用歌曲 ID 保存曲目引用，避免复制完整的 `Song` 数据。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Playlist {
    id: u64,
    name: String,
    song_ids: Vec<u64>,
    meta: PlaylistMeta,
}

impl Playlist {
    pub fn new(id: u64, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            song_ids: Vec::new(),
            meta: PlaylistMeta::default(),
        }
    }

    /// 附加详情接口返回的头部元数据。
    pub fn with_meta(mut self, meta: PlaylistMeta) -> Self {
        self.meta = meta;
        self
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

    pub fn meta(&self) -> &PlaylistMeta {
        &self.meta
    }

    /// 按添加顺序记录一首歌。
    pub fn push_song(&mut self, song_id: u64) {
        self.song_ids.push(song_id);
    }
}

/// 一个字符（或一段字符）的逐字时间信息。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricChar {
    start: Duration,
    duration: Duration,
    /// 该字符（或字符段）在整行 text 中占用的 UTF-8 字节数。
    len: usize,
}

impl LyricChar {
    pub fn new(start: Duration, duration: Duration, len: usize) -> Self {
        Self {
            start,
            duration,
            len,
        }
    }

    pub fn start(&self) -> Duration {
        self.start
    }

    pub fn duration(&self) -> Duration {
        self.duration
    }

    pub fn byte_len(&self) -> usize {
        self.len
    }
}

/// 一行歌词的逐字填充进度。
///
/// `filled_bytes` 是当前字符**之前**的字节数；`current_len` 是当前正在唱的
/// 字符段字节数（不在字符内、空隙或结束后为 0）。桌面歌词用 `partial` 在字符
/// 内部继续水平填充；沉浸页没有字内分割，按 `filled_bytes + current_len`
/// 整段点亮当前字符，避免落后一个字符。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LyricProgress {
    pub filled_bytes: usize,
    pub current_len: usize,
    pub partial: f32,
}

/// 一行歌词：时间点 + 文本；可选逐字时间。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricLine {
    time: Duration,
    text: String,
    #[serde(default)]
    chars: Vec<LyricChar>,
}

impl LyricLine {
    pub fn new(time: Duration, text: impl Into<String>) -> Self {
        Self {
            time,
            text: text.into(),
            chars: Vec::new(),
        }
    }

    /// 构造带逐字时间的行；`chars` 的字节总长必须等于 `text`，否则退化为整行。
    pub fn with_chars(time: Duration, text: impl Into<String>, chars: Vec<LyricChar>) -> Self {
        let text = text.into();
        let mut boundary = 0usize;
        let valid = chars.iter().all(|ch| {
            boundary = boundary.saturating_add(ch.len);
            boundary <= text.len() && text.is_char_boundary(boundary)
        }) && boundary == text.len();
        Self {
            time,
            text,
            chars: if valid { chars } else { Vec::new() },
        }
    }

    pub fn time(&self) -> Duration {
        self.time
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn chars(&self) -> &[LyricChar] {
        &self.chars
    }

    /// 按真实字符时间计算当前位置的填充字节数与字内比例。
    ///
    /// `chars` 为空时返回 `None`；空隙、首个字符之前与末个字符之后都返回
    /// `partial = 0`。返回的 `filled_bytes` 始终落在 UTF-8 字符边界上。
    pub fn progress_at(&self, position: Duration) -> Option<LyricProgress> {
        if self.chars.is_empty() {
            return None;
        }

        let mut filled = 0usize;
        for ch in &self.chars {
            if position < ch.start {
                return Some(self.progress(filled, 0, 0.0));
            }
            let end = ch.start.saturating_add(ch.duration);
            if position >= end {
                filled += ch.len;
                continue;
            }
            let elapsed = position.saturating_sub(ch.start).as_secs_f64();
            let partial = elapsed / ch.duration.as_secs_f64();
            return Some(self.progress(filled, ch.len, partial as f32));
        }

        Some(self.progress(self.text.len(), 0, 0.0))
    }

    fn progress(&self, filled_bytes: usize, current_len: usize, partial: f32) -> LyricProgress {
        let filled_bytes = self.floor_char_boundary(filled_bytes);
        LyricProgress {
            filled_bytes,
            current_len,
            partial: partial.clamp(0.0, 1.0),
        }
    }

    /// 把可能落在多字节字符中间的字节下标回退到最近的字符边界。
    fn floor_char_boundary(&self, bytes: usize) -> usize {
        let mut bytes = bytes.min(self.text.len());
        while bytes > 0 && !self.text.is_char_boundary(bytes) {
            bytes -= 1;
        }
        bytes
    }
}

/// 歌词按时间排序；`line_at` 取不晚于给定时刻的最后一行。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lyric {
    lines: Vec<LyricLine>,
}

impl Lyric {
    pub fn new(mut lines: Vec<LyricLine>) -> Self {
        lines.sort_by_key(|line| line.time);
        Self { lines }
    }

    pub fn lines(&self) -> &[LyricLine] {
        &self.lines
    }

    pub fn line_at(&self, elapsed: Duration) -> Option<&LyricLine> {
        self.lines.get(self.line_index_at(elapsed)?)
    }

    /// 返回不晚于给定时刻的最后一行下标，便于 UI 计算当前行与下一行。
    /// `Lyric::new` 已按时间排序，因此用二分定位而不是逐行扫描。
    pub fn line_index_at(&self, elapsed: Duration) -> Option<usize> {
        self.lines
            .partition_point(|line| line.time <= elapsed)
            .checked_sub(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lyric_returns_active_line_index() {
        let lyric = Lyric::new(vec![
            LyricLine::new(Duration::from_secs(2), "second"),
            LyricLine::new(Duration::from_secs(0), "first"),
            LyricLine::new(Duration::from_secs(4), "third"),
        ]);

        assert_eq!(lyric.line_index_at(Duration::ZERO), Some(0));
        assert_eq!(lyric.line_index_at(Duration::from_secs(3)), Some(1));
        assert_eq!(lyric.line_index_at(Duration::from_secs(5)), Some(2));
    }

    #[test]
    fn song_keeps_its_identity_and_text() {
        let song = Song::new(1_384_367, "晴天", "周杰伦", Duration::from_secs(269));

        assert_eq!(song.id(), 1_384_367);
        assert_eq!(song.title(), "晴天");
        assert_eq!(song.artist(), "周杰伦");
        assert_eq!(song.duration(), Duration::from_secs(269));
        assert!(!song.audio_trial());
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

    #[test]
    fn lyric_returns_line_active_at_time() {
        let lyric = Lyric::new(vec![
            LyricLine::new(Duration::from_secs(2), "故事的小黄花"),
            LyricLine::new(Duration::from_secs(0), "窗外的麻雀"),
            LyricLine::new(Duration::from_secs(4), "在电线杆上多嘴"),
        ]);

        assert_eq!(lyric.lines()[0].text(), "窗外的麻雀");
        assert_eq!(
            lyric.line_at(Duration::from_secs(1)).map(LyricLine::text),
            Some("窗外的麻雀")
        );
        assert_eq!(
            lyric.line_at(Duration::from_secs(2)).map(LyricLine::text),
            Some("故事的小黄花")
        );
        assert_eq!(
            lyric.line_at(Duration::from_secs(3)).map(LyricLine::text),
            Some("故事的小黄花")
        );
        assert_eq!(
            lyric.line_at(Duration::from_secs(5)).map(LyricLine::text),
            Some("在电线杆上多嘴")
        );
    }

    #[test]
    fn lyric_progress_follows_real_char_times() {
        // "都 是" 共 7 字节：第一段 "都 "（4 字节），第二段 "是"（3 字节）。
        let line = LyricLine::with_chars(
            Duration::from_millis(10_000),
            "都 是",
            vec![
                LyricChar::new(
                    Duration::from_millis(10_000),
                    Duration::from_millis(1_000),
                    4,
                ),
                LyricChar::new(
                    Duration::from_millis(12_000),
                    Duration::from_millis(1_000),
                    3,
                ),
            ],
        );

        // 首个字符之前。
        let before = line.progress_at(Duration::from_millis(9_000)).unwrap();
        assert_eq!(before.filled_bytes, 0);
        assert_eq!(before.current_len, 0);
        assert_eq!(before.partial, 0.0);

        // 第一个字符内：has byte offset 0, partial 0.5。
        let first = line.progress_at(Duration::from_millis(10_500)).unwrap();
        assert_eq!(first.filled_bytes, 0);
        assert_eq!(first.current_len, 4);
        assert!((first.partial - 0.5).abs() < 1e-3, "{first:?}");

        // 两个字符之间的空隙：第一段已完成，partial 归零。
        let gap = line.progress_at(Duration::from_millis(11_500)).unwrap();
        assert_eq!(gap.filled_bytes, 4);
        assert_eq!(gap.current_len, 0);
        assert_eq!(gap.partial, 0.0);

        // 第二个字符内。
        let second = line.progress_at(Duration::from_millis(12_500)).unwrap();
        assert_eq!(second.filled_bytes, 4);
        assert_eq!(second.current_len, 3);
        assert!((second.partial - 0.5).abs() < 1e-3, "{second:?}");

        // 最后一个字符结束之后。
        let after = line.progress_at(Duration::from_millis(20_000)).unwrap();
        assert_eq!(after.filled_bytes, "都 是".len());
        assert_eq!(after.current_len, 0);
        assert_eq!(after.partial, 0.0);
    }

    #[test]
    fn zero_duration_char_completes_at_its_start() {
        let line = LyricLine::with_chars(
            Duration::ZERO,
            "字",
            vec![LyricChar::new(
                Duration::from_millis(1_000),
                Duration::ZERO,
                3,
            )],
        );

        let before = line.progress_at(Duration::from_millis(999)).unwrap();
        assert_eq!(before.filled_bytes, 0);
        assert_eq!(before.partial, 0.0);

        let at_start = line.progress_at(Duration::from_millis(1_000)).unwrap();
        assert_eq!(at_start.filled_bytes, 3);
        assert_eq!(at_start.partial, 0.0);
    }

    #[test]
    fn progress_bytes_stay_on_utf8_boundaries() {
        let text = "都Ag，。";
        let char_lens: Vec<usize> = text.chars().map(char::len_utf8).collect();
        let mut start = Duration::from_millis(500);
        let chars = char_lens
            .iter()
            .map(|len| {
                let ch = LyricChar::new(start, Duration::from_millis(200), *len);
                start += Duration::from_millis(250);
                ch
            })
            .collect();
        let line = LyricLine::with_chars(Duration::ZERO, text, chars);

        for ms in 0..3_000 {
            if let Some(progress) = line.progress_at(Duration::from_millis(ms)) {
                assert!(
                    text.is_char_boundary(progress.filled_bytes),
                    "{ms}ms: {progress:?}"
                );
                assert!(progress.filled_bytes <= text.len());
                assert!((0.0..=1.0).contains(&progress.partial));
            }
        }
    }

    #[test]
    fn char_lengths_must_end_on_utf8_boundaries() {
        // "都A" 共 4 字节；长度 1 + 3 总量正确，但 1 落在 "都" 中间。
        let line = LyricLine::with_chars(
            Duration::ZERO,
            "都A",
            vec![
                LyricChar::new(Duration::ZERO, Duration::from_millis(500), 1),
                LyricChar::new(Duration::from_millis(500), Duration::from_millis(500), 3),
            ],
        );

        assert_eq!(line.text(), "都A");
        assert!(line.chars().is_empty());
        assert_eq!(line.progress_at(Duration::ZERO), None);
    }
}
