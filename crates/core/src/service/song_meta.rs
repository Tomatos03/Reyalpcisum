//! 按 song id 索引的歌曲展示元数据缓存。
//!
//! 只保存公开展示字段（标题、艺人、专辑、封面、时长、上架时间），不保存
//! `audio_url` / `audio_trial`，也不随账号、会话或音质变化。内存容量固定，
//! 超出后按最久未使用淘汰；可选落盘到独立 JSON 文件，由后台线程 debounce
//! 合并写入，加载在首次读取前通过阻塞任务异步完成。
//!
//! 加载完成前写入的新条目不会丢失：加载合并时内存条目优先；后台写盘前若尚未
//! 加载，也会先读取并合并磁盘已有内容，避免只含新条目的快照覆盖旧文件。

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::library::model::Song;

/// 元数据缓存最多保留的歌曲条数；单条只含展示字段，约几百字节。
pub(crate) const SONG_META_CACHE_CAP: usize = 4096;
const SONG_META_CACHE_VERSION: u32 = 1;
/// 连续写入合并窗口：窗口内的多次更新只触发一次整文件写盘。
const WRITE_DEBOUNCE: Duration = Duration::from_millis(120);
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 一条歌曲展示元数据；字段与 `song_from_search_ref` 的映射保持一致。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct SongMetaRecord {
    id: u64,
    title: String,
    artist: String,
    #[serde(default)]
    artist_id: Option<u64>,
    duration_ms: u64,
    album: String,
    #[serde(default)]
    cover_url: Option<String>,
    #[serde(default)]
    publish_time_ms: Option<u64>,
}

impl SongMetaRecord {
    fn from_song(song: &Song) -> Option<Self> {
        if song.id() == 0 {
            return None;
        }
        Some(Self {
            id: song.id(),
            title: song.title().to_string(),
            artist: song.artist().to_string(),
            artist_id: song.artist_id(),
            duration_ms: u64::try_from(song.duration().as_millis()).unwrap_or(u64::MAX),
            album: song.album().to_string(),
            cover_url: song.cover_url().map(str::to_string),
            publish_time_ms: song.publish_time_ms(),
        })
    }

    fn into_song(self) -> Song {
        Song::new(
            self.id,
            self.title,
            self.artist,
            Duration::from_millis(self.duration_ms),
        )
        .with_artist_id(self.artist_id)
        .with_meta(self.album, self.cover_url, self.publish_time_ms)
    }
}

#[derive(Serialize)]
struct SongMetaFile {
    version: u32,
    songs: Vec<SongMetaRecord>,
}

#[derive(Deserialize)]
struct RawSongMetaFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    songs: Vec<serde_json::Value>,
}

/// 读取磁盘缓存；文件不存在、损坏、版本未知都按空缓存处理，逐条校验记录。
fn load_records(path: &Path) -> Vec<SongMetaRecord> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    let Ok(raw) = serde_json::from_slice::<RawSongMetaFile>(&bytes) else {
        return Vec::new();
    };
    if raw.version != SONG_META_CACHE_VERSION {
        return Vec::new();
    }
    raw.songs
        .into_iter()
        .filter_map(|value| serde_json::from_value::<SongMetaRecord>(value).ok())
        .filter(|record| record.id != 0)
        .collect()
}

/// 原子写入：先写同目录临时文件并 sync，再 rename 覆盖目标文件。
fn write_file(path: &Path, file: &SongMetaFile) -> io::Result<()> {
    let bytes = serde_json::to_vec(file)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let Some(parent) = path.parent() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "歌曲元数据缓存路径没有父目录",
        ));
    };
    fs::create_dir_all(parent)?;
    let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("song-meta.json");
    let temp = parent.join(format!(".{file_name}.tmp-{}-{nonce}", std::process::id()));
    let result = (|| {
        let mut output = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temp)?;
        output.write_all(&bytes)?;
        output.sync_all()?;
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

struct Entry {
    record: SongMetaRecord,
    last_used: u64,
}

struct CacheState {
    entries: HashMap<u64, Entry>,
    tick: u64,
    /// 是否已完成（或无需）磁盘加载。
    loaded: bool,
}

impl CacheState {
    fn new(loaded: bool) -> Self {
        Self {
            entries: HashMap::new(),
            tick: 0,
            loaded,
        }
    }

    fn remember(&mut self, record: SongMetaRecord) {
        if record.id == 0 || SONG_META_CACHE_CAP == 0 {
            return;
        }
        self.tick = self.tick.wrapping_add(1);
        let last_used = self.tick;
        self.entries.insert(record.id, Entry { record, last_used });
        while self.entries.len() > SONG_META_CACHE_CAP {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(id, _)| *id)
            else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }

    fn get(&mut self, id: u64) -> Option<Song> {
        if id == 0 {
            return None;
        }
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        let entry = self.entries.get_mut(&id)?;
        entry.last_used = tick;
        Some(entry.record.clone().into_song())
    }

    /// 合并磁盘加载结果：内存已有条目优先，未满容量时补充磁盘条目。
    fn merge_loaded(&mut self, records: Vec<SongMetaRecord>) {
        for record in records {
            if record.id == 0 || self.entries.contains_key(&record.id) {
                continue;
            }
            if self.entries.len() >= SONG_META_CACHE_CAP {
                break;
            }
            self.tick = self.tick.wrapping_add(1);
            let last_used = self.tick;
            self.entries.insert(record.id, Entry { record, last_used });
        }
    }

    fn snapshot(&self) -> Vec<SongMetaRecord> {
        let mut entries: Vec<&Entry> = self.entries.values().collect();
        entries.sort_by_key(|entry| entry.last_used);
        entries
            .into_iter()
            .map(|entry| entry.record.clone())
            .collect()
    }
}

enum PersistCommand {
    Dirty,
    Flush(std::sync::mpsc::SyncSender<()>),
}

fn spawn_writer(path: PathBuf, state: Arc<Mutex<CacheState>>) -> Sender<PersistCommand> {
    let (sender, receiver) = mpsc::channel::<PersistCommand>();
    let _ = std::thread::Builder::new()
        .name("song-meta-cache".to_string())
        .spawn(move || writer_loop(path, state, receiver));
    sender
}

fn writer_loop(
    path: PathBuf,
    state: Arc<Mutex<CacheState>>,
    receiver: mpsc::Receiver<PersistCommand>,
) {
    while let Ok(first) = receiver.recv() {
        match first {
            PersistCommand::Dirty => {}
            PersistCommand::Flush(reply) => {
                persist(&path, &state);
                let _ = reply.send(());
                continue;
            }
        }
        let deadline = Instant::now() + WRITE_DEBOUNCE;
        let flushed = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break false;
            }
            match receiver.recv_timeout(remaining) {
                Ok(PersistCommand::Dirty) => {}
                Ok(PersistCommand::Flush(reply)) => {
                    persist(&path, &state);
                    let _ = reply.send(());
                    break true;
                }
                Err(RecvTimeoutError::Timeout) => break false,
                Err(RecvTimeoutError::Disconnected) => {
                    persist(&path, &state);
                    return;
                }
            }
        };
        if !flushed {
            persist(&path, &state);
        }
    }
}

/// 合并尚未加载的磁盘内容后写整份快照；所有错误忽略。
fn persist(path: &Path, state: &Mutex<CacheState>) {
    let needs_load = {
        let state = state.lock().unwrap_or_else(|error| error.into_inner());
        !state.loaded
    };
    let loaded = if needs_load {
        load_records(path)
    } else {
        Vec::new()
    };
    let snapshot = {
        let mut state = state.lock().unwrap_or_else(|error| error.into_inner());
        if !state.loaded {
            state.merge_loaded(loaded);
            state.loaded = true;
        }
        state.snapshot()
    };
    let file = SongMetaFile {
        version: SONG_META_CACHE_VERSION,
        songs: snapshot,
    };
    let _ = write_file(path, &file);
}

/// 线程安全的歌曲展示元数据缓存；`path` 为 `None` 时纯内存。
pub(crate) struct SongMetaCache {
    path: Option<PathBuf>,
    state: Arc<Mutex<CacheState>>,
    load_gate: tokio::sync::Mutex<()>,
    writer: OnceLock<Sender<PersistCommand>>,
}

impl SongMetaCache {
    pub(crate) fn new(path: Option<PathBuf>) -> Self {
        Self {
            state: Arc::new(Mutex::new(CacheState::new(path.is_none()))),
            path,
            load_gate: tokio::sync::Mutex::new(()),
            writer: OnceLock::new(),
        }
    }

    /// 首次读取前异步加载磁盘缓存；并发调用只加载一次。
    pub(crate) async fn ensure_loaded(&self) {
        let Some(path) = self.path.as_ref() else {
            return;
        };
        {
            let state = self.lock_state();
            if state.loaded {
                return;
            }
        }
        let _guard = self.load_gate.lock().await;
        {
            let state = self.lock_state();
            if state.loaded {
                return;
            }
        }
        let path = path.clone();
        let records = tokio::task::spawn_blocking(move || load_records(&path))
            .await
            .unwrap_or_default();
        let mut state = self.lock_state();
        if state.loaded {
            return;
        }
        state.merge_loaded(records);
        state.loaded = true;
    }

    /// 读取一条展示元数据并刷新 LRU；未加载完成时调用方应先 `ensure_loaded`。
    pub(crate) fn get(&self, id: u64) -> Option<Song> {
        self.lock_state().get(id)
    }

    /// 写入单首歌曲；`id == 0` 跳过，覆盖同 id 为最新值。
    pub(crate) fn remember(&self, song: &Song) {
        let Some(record) = SongMetaRecord::from_song(song) else {
            return;
        };
        self.lock_state().remember(record);
        self.schedule_persist();
    }

    /// 批量写入歌曲；全部无效时不触发落盘。
    pub(crate) fn remember_songs<'a>(&self, songs: impl IntoIterator<Item = &'a Song>) {
        let mut changed = false;
        {
            let mut state = self.lock_state();
            for song in songs {
                if let Some(record) = SongMetaRecord::from_song(song) {
                    state.remember(record);
                    changed = true;
                }
            }
        }
        if changed {
            self.schedule_persist();
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, CacheState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn schedule_persist(&self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let sender = self
            .writer
            .get_or_init(|| spawn_writer(path, Arc::clone(&self.state)));
        let _ = sender.send(PersistCommand::Dirty);
    }

    /// 进程退出前把尚未落盘的更新同步写出；有界等待，写盘线程未启动或超时直接返回。
    ///
    /// 与 `flush_disk` 不同，这里不会为了空缓存启动写盘线程，也不会无限期阻塞退出。
    pub(crate) fn flush_on_exit(&self, wait: Duration) {
        let Some(sender) = self.writer.get() else {
            return;
        };
        let (reply_sender, reply_receiver) = mpsc::sync_channel(0);
        if sender.send(PersistCommand::Flush(reply_sender)).is_ok() {
            let _ = reply_receiver.recv_timeout(wait);
        }
    }

    #[cfg(test)]
    pub(crate) fn flush_disk(&self) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let sender = self
            .writer
            .get_or_init(|| spawn_writer(path, Arc::clone(&self.state)));
        let (reply_sender, reply_receiver) = mpsc::sync_channel(0);
        if sender.send(PersistCommand::Flush(reply_sender)).is_ok() {
            let _ = reply_receiver.recv();
        }
    }

    #[cfg(test)]
    pub(crate) fn is_loaded(&self) -> bool {
        self.lock_state().loaded
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.lock_state().entries.len()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT: AtomicU64 = AtomicU64::new(0);

    fn temp_cache_path(tag: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "reyalpcisum-song-meta-test-{}-{}-{}",
            std::process::id(),
            tag,
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("song-meta.json");
        (dir, path)
    }

    fn song(id: u64, title: &str) -> Song {
        Song::new(id, title, "歌手", Duration::from_millis(3_000))
            .with_artist_id(Some(42))
            .with_meta("专辑", Some("https://cover".to_string()), Some(456))
    }

    fn read_ids(path: &Path) -> Vec<u64> {
        let bytes = fs::read(path).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["version"], 1);
        let mut ids: Vec<u64> = value["songs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|song| song["id"].as_u64().unwrap())
            .collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn remembers_reads_overwrites_and_preserves_metadata() {
        let cache = SongMetaCache::new(None);
        cache.remember(&Song::new(0, "ignored", "artist", Duration::ZERO));
        assert_eq!(cache.len(), 0);

        let original = Song::new(7, "", "", Duration::from_millis(123))
            .with_artist_id(Some(42))
            .with_meta("", Some("https://cover".to_string()), Some(456))
            .with_audio_url(Some("https://audio".to_string()), true);
        cache.remember(&original);
        let restored = cache.get(7).unwrap();
        assert_eq!(restored.id(), 7);
        assert_eq!(restored.title(), "");
        assert_eq!(restored.artist(), "");
        assert_eq!(restored.artist_id(), Some(42));
        assert_eq!(restored.duration(), Duration::from_millis(123));
        assert_eq!(restored.album(), "");
        assert_eq!(restored.cover_url(), Some("https://cover"));
        assert_eq!(restored.publish_time_ms(), Some(456));
        assert_eq!(restored.audio_url(), None);
        assert!(!restored.audio_trial());

        cache.remember(&song(7, "新的标题"));
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get(7).unwrap().title(), "新的标题");
        assert!(cache.get(8).is_none());
        assert!(cache.get(0).is_none());
    }

    #[test]
    fn evicts_least_recently_used_entry_at_capacity() {
        let cache = SongMetaCache::new(None);
        for id in 1..=SONG_META_CACHE_CAP as u64 {
            cache.remember(&song(id, "song"));
        }
        assert_eq!(cache.len(), SONG_META_CACHE_CAP);

        // 访问 1 后，2 成为最久未使用的条目。
        assert!(cache.get(1).is_some());
        cache.remember(&song(SONG_META_CACHE_CAP as u64 + 1, "overflow"));
        assert_eq!(cache.len(), SONG_META_CACHE_CAP);
        assert!(cache.get(1).is_some());
        assert!(cache.get(2).is_none());
        assert!(cache.get(SONG_META_CACHE_CAP as u64 + 1).is_some());
    }

    #[tokio::test]
    async fn disk_round_trip_and_lazy_load() {
        let (dir, path) = temp_cache_path("round-trip");
        let cache = SongMetaCache::new(Some(path.clone()));
        cache.remember(&song(9, "磁盘歌曲"));
        cache.flush_disk();
        assert_eq!(read_ids(&path), vec![9]);

        // 构造时不读取磁盘；文件在 ensure_loaded 前被替换后应看到替换后的内容。
        let lazy = SongMetaCache::new(Some(path.clone()));
        assert!(!lazy.is_loaded());
        fs::write(
            &path,
            r#"{"version":1,"songs":[{"id":8,"title":"替换歌曲","artist":"歌手","duration_ms":1000,"album":"专辑"}]}"#,
        )
        .unwrap();
        lazy.ensure_loaded().await;
        assert!(lazy.is_loaded());
        assert!(lazy.get(9).is_none());
        let loaded = lazy.get(8).unwrap();
        assert_eq!(loaded.title(), "替换歌曲");
        assert_eq!(loaded.duration(), Duration::from_millis(1000));
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn corrupt_or_unknown_version_files_are_treated_as_empty() {
        let (dir, path) = temp_cache_path("corrupt");
        fs::create_dir_all(&dir).unwrap();

        fs::write(&path, b"{not json").unwrap();
        let cache = SongMetaCache::new(Some(path.clone()));
        cache.ensure_loaded().await;
        assert_eq!(cache.len(), 0);
        assert!(cache.get(1).is_none());

        fs::write(
            &path,
            r#"{"version":999,"songs":[{"id":2,"title":"未来版本","artist":"a","duration_ms":1,"album":"b"}]}"#,
        )
        .unwrap();
        let unknown = SongMetaCache::new(Some(path.clone()));
        unknown.ensure_loaded().await;
        assert_eq!(unknown.len(), 0);
        assert!(unknown.get(2).is_none());

        // 逐条校验：坏条目与 id=0 被跳过，合法条目保留。
        fs::write(
            &path,
            r#"{"version":1,"songs":[
                {"id":3,"title":"合法","artist":"歌手","duration_ms":2000,"album":"专辑"},
                {"id":4,"title":"缺少时长","artist":"歌手","album":"专辑"},
                {"id":0,"title":"零","artist":"歌手","duration_ms":1,"album":"专辑"}
            ]}"#,
        )
        .unwrap();
        let mixed = SongMetaCache::new(Some(path.clone()));
        mixed.ensure_loaded().await;
        assert_eq!(mixed.len(), 1);
        assert_eq!(mixed.get(3).unwrap().title(), "合法");
        assert!(mixed.get(4).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn load_merges_memory_entries_with_priority() {
        let (dir, path) = temp_cache_path("merge");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            &path,
            r#"{"version":1,"songs":[
                {"id":1,"title":"磁盘旧标题","artist":"歌手","duration_ms":1000,"album":"专辑"},
                {"id":2,"title":"磁盘条目","artist":"歌手","duration_ms":2000,"album":"专辑"}
            ]}"#,
        )
        .unwrap();

        let cache = SongMetaCache::new(Some(path.clone()));
        cache.remember(&song(1, "内存新标题"));
        cache.ensure_loaded().await;
        assert_eq!(cache.get(1).unwrap().title(), "内存新标题");
        assert_eq!(cache.get(2).unwrap().title(), "磁盘条目");
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn persisting_before_load_does_not_overwrite_disk_entries() {
        let (dir, path) = temp_cache_path("persist-before-load");
        let seed = SongMetaCache::new(Some(path.clone()));
        seed.remember(&song(2, "磁盘二"));
        seed.remember(&song(3, "磁盘三"));
        seed.flush_disk();
        assert_eq!(read_ids(&path), vec![2, 3]);

        // 新缓存尚未加载，先写入新条目并强制落盘；写盘前必须先合并磁盘内容。
        let cache = SongMetaCache::new(Some(path.clone()));
        assert!(!cache.is_loaded());
        cache.remember(&song(1, "内存一"));
        cache.remember(&song(2, "内存二"));
        cache.flush_disk();
        assert_eq!(read_ids(&path), vec![1, 2, 3]);

        let reloaded = SongMetaCache::new(Some(path.clone()));
        reloaded.ensure_loaded().await;
        assert_eq!(reloaded.len(), 3);
        assert_eq!(reloaded.get(1).unwrap().title(), "内存一");
        // 内存条目优先于磁盘同 id 旧值。
        assert_eq!(reloaded.get(2).unwrap().title(), "内存二");
        assert_eq!(reloaded.get(3).unwrap().title(), "磁盘三");
        let _ = fs::remove_dir_all(&dir);
    }
}
