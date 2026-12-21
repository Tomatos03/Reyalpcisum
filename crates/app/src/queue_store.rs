//! 播放队列与进度持久化：队列顺序、播放位置分别存成 XDG 配置目录下的纯文本快照。
//!
//! 拆成两个文件后，播放中每 5 秒只需重写几十字节的进度，不必重新序列化整条
//! 队列；两者都通过 tokio 的 blocking 线程池写入，不占用 GPUI 前台线程。
//! 与 `settings_store` 保持一致，不引入序列化依赖；读写失败静默忽略。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use reyalpcisum_core::library::queue::{QueueSnapshot, RepeatMode};

const VERSION: u32 = 1;

/// 内存中的完整恢复状态：队列表 + 当前曲目的播放进度。
///
/// `QueueSnapshot` 保持纯队列语义，进度只是恢复时的附加信息。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StoredQueue {
    pub snapshot: QueueSnapshot,
    pub position: Duration,
    pub duration: Duration,
    /// 关闭前是否处于播放态；读取自 progress 文件，缺失时为 `false`。
    pub playing: bool,
}

/// 单独落盘的播放进度。
///
/// `song_id` 用于丢弃与队列当前曲目不匹配的旧进度：两个文件异步写入时，
/// 切换歌曲后的队列文件可能先于进度文件落盘。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StoredProgress {
    pub song_id: Option<u64>,
    pub position: Duration,
    pub duration: Duration,
    /// 关闭前是否处于播放态。
    pub playing: bool,
}

/// 启动时读取到的完整状态。
pub(super) struct LoadedQueue {
    pub queue: StoredQueue,
    /// 进度是否来自独立的 progress 文件；为 `false` 时需要补写一次，
    /// 避免升级后队列文件被重写时丢掉老版本的内嵌进度。
    pub progress_from_file: bool,
}

pub(super) fn load() -> Option<LoadedQueue> {
    let queue_path = queue_file()?;
    let (queue, progress_from_file) = load_pair(&queue_path, progress_file().as_deref())?;
    Some(LoadedQueue {
        queue,
        progress_from_file,
    })
}

/// 队列顺序有变化时写队列文件；调用方无需等待磁盘。
pub(super) fn save_queue(snapshot: &QueueSnapshot) {
    let Some(path) = queue_file() else {
        return;
    };
    let snapshot = snapshot.clone();
    let seq = QUEUE_WRITE_SEQ
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1);
    let _ = super::runtime::handle().spawn_blocking(move || {
        let _guard = QUEUE_WRITE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // 同一文件只落最新一份：排队期间已被更新快照取代的旧任务直接跳过。
        if QUEUE_WRITE_SEQ.load(Ordering::Relaxed) != seq {
            return;
        }
        save_queue_to(&path, &snapshot);
    });
}

/// 播放进度变化时写进度文件；与队列写互不阻塞。
pub(super) fn save_progress(progress: &StoredProgress) {
    let Some(path) = progress_file() else {
        return;
    };
    let progress = progress.clone();
    let seq = PROGRESS_WRITE_SEQ
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1);
    let _ = super::runtime::handle().spawn_blocking(move || {
        let _guard = PROGRESS_WRITE_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if PROGRESS_WRITE_SEQ.load(Ordering::Relaxed) != seq {
            return;
        }
        save_progress_to(&path, &progress);
    });
}

static QUEUE_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);
static QUEUE_WRITE_LOCK: Mutex<()> = Mutex::new(());
static PROGRESS_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);
static PROGRESS_WRITE_LOCK: Mutex<()> = Mutex::new(());

fn load_pair(queue_path: &Path, progress_path: Option<&Path>) -> Option<(StoredQueue, bool)> {
    let text = fs::read_to_string(queue_path).ok()?;
    let mut stored = parse_queue(&text)?;
    let mut progress_from_file = false;
    // 新版本把进度放在独立文件；老版本写在 queue 文件里，保留回退。
    if let Some(progress_path) = progress_path {
        if let Ok(progress_text) = fs::read_to_string(progress_path) {
            if let Some(progress) = parse_progress(&progress_text) {
                // 两个文件异步落盘，切歌后可能出现「新队列 + 旧进度」的中间态。
                if progress.song_id.is_some() && progress.song_id == stored.snapshot.current_song {
                    stored.position = progress.position;
                    stored.duration = progress.duration;
                    stored.playing = progress.playing;
                    progress_from_file = true;
                }
            }
        }
    }
    Some((stored, progress_from_file))
}

#[cfg(test)]
fn load_from(queue_path: &Path, progress_path: Option<&Path>) -> Option<StoredQueue> {
    load_pair(queue_path, progress_path).map(|(queue, _)| queue)
}

fn parse_queue(text: &str) -> Option<StoredQueue> {
    let mut version = None;
    let mut repeat = RepeatMode::All;
    let mut shuffle = false;
    let mut current_song = None;
    let mut song_ids = None;
    let mut play_order = Vec::new();
    // 老版本把进度写在同一文件里；新版本仍解析，作为迁移回退。
    let mut position = Duration::ZERO;
    let mut duration = Duration::ZERO;

    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "version" => version = value.parse::<u32>().ok(),
            "repeat" => repeat = repeat_from_str(value),
            "shuffle" => shuffle = value == "1",
            "current" => current_song = value.parse::<u64>().ok(),
            "position" => position = Duration::from_millis(value.parse().unwrap_or(0)),
            "duration" => duration = Duration::from_millis(value.parse().unwrap_or(0)),
            "songs" => song_ids = Some(parse_ids(value)),
            "order" => play_order = parse_ids(value),
            _ => {}
        }
    }

    if version != Some(VERSION) {
        return None;
    }
    let song_ids = song_ids?;
    if song_ids.is_empty() {
        return None;
    }
    Some(StoredQueue {
        snapshot: QueueSnapshot {
            song_ids,
            play_order,
            current_song,
            repeat,
            shuffle,
        },
        position,
        duration,
        playing: false,
    })
}

fn parse_progress(text: &str) -> Option<StoredProgress> {
    let mut version = None;
    let mut song_id = None;
    let mut position = Duration::ZERO;
    let mut duration = Duration::ZERO;
    let mut playing = false;

    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "version" => version = value.parse::<u32>().ok(),
            "song" => song_id = value.parse::<u64>().ok(),
            "position" => position = Duration::from_millis(value.parse().unwrap_or(0)),
            "duration" => duration = Duration::from_millis(value.parse().unwrap_or(0)),
            "playing" => playing = value == "1",
            _ => {}
        }
    }

    (version == Some(VERSION)).then_some(StoredProgress {
        song_id,
        position,
        duration,
        playing,
    })
}

fn save_queue_to(path: &Path, snapshot: &QueueSnapshot) {
    if snapshot.song_ids.is_empty() {
        let _ = fs::remove_file(path);
        return;
    }

    let mut lines = vec![
        format!("version={VERSION}"),
        format!("repeat={}", repeat_str(snapshot.repeat)),
        format!("shuffle={}", u8::from(snapshot.shuffle)),
    ];
    if let Some(current) = snapshot.current_song {
        lines.push(format!("current={current}"));
    }
    lines.push(format!("songs={}", join_ids(&snapshot.song_ids)));
    lines.push(format!("order={}", join_ids(&snapshot.play_order)));
    write_atomic(path, lines);
}

fn save_progress_to(path: &Path, progress: &StoredProgress) {
    let Some(song_id) = progress.song_id else {
        let _ = fs::remove_file(path);
        return;
    };
    let position = progress.position.as_millis().min(u128::from(u64::MAX)) as u64;
    let duration = progress.duration.as_millis().min(u128::from(u64::MAX)) as u64;
    write_atomic(
        path,
        vec![
            format!("version={VERSION}"),
            format!("song={song_id}"),
            format!("position={position}"),
            format!("duration={duration}"),
            format!("playing={}", u8::from(progress.playing)),
        ],
    );
}

/// 先写同目录临时文件再 rename，避免进程中断留下半截文件。
fn write_atomic(path: &Path, lines: Vec<String>) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut text = lines.join("\n");
    text.push('\n');
    let tmp = tmp_path(path);
    if fs::write(&tmp, text).is_ok() && fs::rename(&tmp, path).is_ok() {
        return;
    }
    let _ = fs::remove_file(&tmp);
}

fn parse_ids(value: &str) -> Vec<u64> {
    value
        .split(',')
        .filter_map(|id| id.trim().parse().ok())
        .collect()
}

fn join_ids(ids: &[u64]) -> String {
    ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",")
}

fn repeat_from_str(value: &str) -> RepeatMode {
    match value {
        "none" => RepeatMode::None,
        "one" => RepeatMode::One,
        _ => RepeatMode::All,
    }
}

fn repeat_str(mode: RepeatMode) -> &'static str {
    match mode {
        RepeatMode::None => "none",
        RepeatMode::All => "all",
        RepeatMode::One => "one",
    }
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".tmp");
    PathBuf::from(name)
}

fn config_file(name: &str) -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|base| base.join("reyalpcisum").join(name))
}

fn queue_file() -> Option<PathBuf> {
    config_file("queue")
}

fn progress_file() -> Option<PathBuf> {
    config_file("progress")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "reyalpcisum-queue-test-{}-{name}",
            std::process::id()
        ))
    }

    fn snapshot() -> StoredQueue {
        StoredQueue {
            snapshot: QueueSnapshot {
                song_ids: vec![1, 2, 3, 4],
                play_order: vec![4, 2, 1, 3],
                current_song: Some(2),
                repeat: RepeatMode::None,
                shuffle: true,
            },
            position: Duration::from_millis(95_500),
            duration: Duration::from_millis(215_000),
            playing: true,
        }
    }

    fn progress_of(state: &StoredQueue) -> StoredProgress {
        StoredProgress {
            song_id: state.snapshot.current_song,
            position: state.position,
            duration: state.duration,
            playing: state.playing,
        }
    }

    #[test]
    fn queue_and_progress_round_trip_through_files() {
        let queue_path = temp_path("round-trip-queue");
        let progress_path = temp_path("round-trip-progress");
        let state = snapshot();
        save_queue_to(&queue_path, &state.snapshot);
        save_progress_to(&progress_path, &progress_of(&state));
        let loaded = load_from(&queue_path, Some(&progress_path));
        let _ = fs::remove_file(&queue_path);
        let _ = fs::remove_file(&progress_path);
        assert_eq!(loaded, Some(state));
    }

    #[test]
    fn missing_file_loads_as_none() {
        let queue_path = temp_path("missing-queue");
        let progress_path = temp_path("missing-progress");
        let _ = fs::remove_file(&queue_path);
        let _ = fs::remove_file(&progress_path);
        assert_eq!(load_from(&queue_path, Some(&progress_path)), None);
    }

    #[test]
    fn corrupt_lines_are_skipped_without_panic() {
        let text = "\
            version=1
            repeat=all
            shuffle=0
            current=
            songs=1,abc,,3
            order=x,3
            garbage line
            unknown=ignored
            ";
        let loaded = parse_queue(text).expect("valid version and songs should parse");
        assert_eq!(loaded.snapshot.song_ids, vec![1, 3]);
        assert_eq!(loaded.snapshot.play_order, vec![3]);
        assert_eq!(loaded.snapshot.current_song, None);
        assert_eq!(loaded.snapshot.repeat, RepeatMode::All);
        assert!(!loaded.snapshot.shuffle);
        assert_eq!(loaded.position, Duration::ZERO);
        assert_eq!(loaded.duration, Duration::ZERO);
    }

    #[test]
    fn legacy_position_in_queue_file_is_still_parsed() {
        let loaded = parse_queue("version=1\nsongs=7\nposition=4200\nduration=9000\n")
            .expect("legacy position fields should parse");
        assert_eq!(loaded.position, Duration::from_millis(4200));
        assert_eq!(loaded.duration, Duration::from_millis(9000));
    }

    #[test]
    fn progress_file_overrides_legacy_position_when_song_matches() {
        let queue_path = temp_path("override-queue");
        let progress_path = temp_path("override-progress");
        fs::write(&queue_path, "version=1\ncurrent=7\nsongs=7\nposition=1\n").unwrap();
        fs::write(
            &progress_path,
            "version=1\nsong=7\nposition=4200\nduration=9000\n",
        )
        .unwrap();
        let loaded = load_from(&queue_path, Some(&progress_path)).expect("queue should load");
        let _ = fs::remove_file(&queue_path);
        let _ = fs::remove_file(&progress_path);
        assert_eq!(loaded.position, Duration::from_millis(4200));
        assert_eq!(loaded.duration, Duration::from_millis(9000));
    }

    #[test]
    fn progress_file_is_ignored_when_song_mismatches() {
        let queue_path = temp_path("mismatch-queue");
        let progress_path = temp_path("mismatch-progress");
        fs::write(&queue_path, "version=1\ncurrent=7\nsongs=7\nposition=1\n").unwrap();
        fs::write(
            &progress_path,
            "version=1\nsong=8\nposition=4200\nplaying=1\n",
        )
        .unwrap();
        let loaded = load_from(&queue_path, Some(&progress_path)).expect("queue should load");
        let _ = fs::remove_file(&queue_path);
        let _ = fs::remove_file(&progress_path);
        assert_eq!(loaded.position, Duration::from_millis(1));
        assert!(
            !loaded.playing,
            "song mismatch must drop persisted playing state"
        );
    }

    #[test]
    fn load_pair_reports_whether_progress_came_from_file() {
        let queue_path = temp_path("source-queue");
        let progress_path = temp_path("source-progress");
        fs::write(&queue_path, "version=1\ncurrent=7\nsongs=7\n").unwrap();
        fs::write(&progress_path, "version=1\nsong=7\nposition=4200\n").unwrap();
        assert!(load_pair(&queue_path, Some(&progress_path))
            .map(|(_, from_file)| from_file)
            .unwrap_or(false));

        fs::write(&progress_path, "version=1\nsong=8\nposition=4200\n").unwrap();
        assert!(!load_pair(&queue_path, Some(&progress_path))
            .map(|(_, from_file)| from_file)
            .unwrap_or(true));
        let _ = fs::remove_file(&queue_path);
        let _ = fs::remove_file(&progress_path);
    }

    #[test]
    fn unknown_version_is_rejected() {
        assert_eq!(parse_queue("version=2\nsongs=1\n"), None);
        assert_eq!(parse_progress("version=2\nsong=1\nposition=1\n"), None);
    }

    #[test]
    fn empty_songs_is_rejected() {
        assert_eq!(parse_queue("version=1\nsongs=\n"), None);
    }

    #[test]
    fn saving_empty_queue_removes_existing_file() {
        let path = temp_path("clear");
        save_queue_to(&path, &snapshot().snapshot);
        assert!(path.exists());

        let empty = QueueSnapshot {
            song_ids: Vec::new(),
            play_order: Vec::new(),
            current_song: None,
            repeat: RepeatMode::All,
            shuffle: false,
        };
        save_queue_to(&path, &empty);
        assert!(!path.exists());

        // 目标已不存在时再次保存空队列也不应报错。
        save_queue_to(&path, &empty);
        assert!(!path.exists());
    }

    #[test]
    fn saving_progress_without_song_removes_existing_file() {
        let path = temp_path("progress-clear");
        save_progress_to(&path, &progress_of(&snapshot()));
        assert!(path.exists());

        let idle = StoredProgress {
            song_id: None,
            position: Duration::ZERO,
            duration: Duration::ZERO,
            playing: false,
        };
        save_progress_to(&path, &idle);
        assert!(!path.exists());
    }

    #[test]
    fn playing_flag_round_trips_through_progress_file() {
        for playing in [true, false] {
            let path = temp_path(&format!("playing-round-trip-{playing}"));
            let progress = StoredProgress {
                song_id: Some(7),
                position: Duration::from_millis(4200),
                duration: Duration::from_millis(9000),
                playing,
            };
            save_progress_to(&path, &progress);
            let text = fs::read_to_string(&path).unwrap();
            assert!(text.contains(&format!("playing={}", u8::from(playing))));
            assert_eq!(parse_progress(&text), Some(progress));
            let _ = fs::remove_file(&path);
        }
    }

    #[test]
    fn missing_playing_field_defaults_to_not_playing() {
        let progress = parse_progress("version=1\nsong=7\nposition=4200\nduration=9000\n").unwrap();
        assert_eq!(progress.song_id, Some(7));
        assert_eq!(progress.position, Duration::from_millis(4200));
        assert!(!progress.playing);
    }

    #[test]
    fn matching_progress_file_applies_playing_state() {
        let queue_path = temp_path("playing-queue");
        let progress_path = temp_path("playing-progress");
        fs::write(&queue_path, "version=1\ncurrent=7\nsongs=7\n").unwrap();
        fs::write(
            &progress_path,
            "version=1\nsong=7\nposition=4200\nplaying=1\n",
        )
        .unwrap();
        let loaded = load_from(&queue_path, Some(&progress_path)).expect("queue should load");
        let _ = fs::remove_file(&queue_path);
        let _ = fs::remove_file(&progress_path);
        assert_eq!(loaded.position, Duration::from_millis(4200));
        assert!(loaded.playing);
    }

    #[test]
    fn omitted_order_parses_as_empty() {
        let loaded = parse_queue("version=1\nsongs=7,8\n").expect("order is optional");
        assert_eq!(loaded.snapshot.song_ids, vec![7, 8]);
        assert!(loaded.snapshot.play_order.is_empty());
        assert_eq!(loaded.snapshot.current_song, None);
        assert_eq!(loaded.position, Duration::ZERO);
    }

    #[test]
    fn invalid_duration_falls_back_to_zero() {
        let loaded =
            parse_queue("version=1\nduration=abc\nsongs=7\n").expect("duration is optional");
        assert_eq!(loaded.duration, Duration::ZERO);
    }

    #[test]
    fn invalid_position_falls_back_to_zero() {
        let loaded =
            parse_queue("version=1\nposition=abc\nsongs=7\n").expect("position is optional");
        assert_eq!(loaded.position, Duration::ZERO);
    }
}
