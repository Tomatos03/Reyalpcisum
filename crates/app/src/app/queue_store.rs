//! 播放队列持久化：把 `QueueSnapshot` 存成 XDG 配置目录下的纯文本快照。
//!
//! 与 `settings_store` 保持一致，不引入序列化依赖；读写失败静默忽略。

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use reyalpcisum_core::library::queue::{QueueSnapshot, RepeatMode};

const VERSION: u32 = 1;

/// 落盘的队列状态：队列表快照 + 当前曲目的播放进度。
///
/// 进度与队列顺序相互独立：`QueueSnapshot` 保持纯队列语义，
/// 恢复时由播放控制器决定何时 seek。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StoredQueue {
    pub snapshot: QueueSnapshot,
    pub position: Duration,
    /// 当前曲目的总时长；启动时用于先展示进度条与总时长。
    pub duration: Duration,
}

pub(super) fn load() -> Option<StoredQueue> {
    load_from(&config_file()?)
}

pub(super) fn save(queue: &StoredQueue) {
    let Some(path) = config_file() else {
        return;
    };
    save_to(&path, queue);
}

fn load_from(path: &Path) -> Option<StoredQueue> {
    let text = fs::read_to_string(path).ok()?;
    parse(&text)
}

fn parse(text: &str) -> Option<StoredQueue> {
    let mut version = None;
    let mut repeat = RepeatMode::All;
    let mut shuffle = false;
    let mut current_song = None;
    let mut song_ids = None;
    let mut play_order = Vec::new();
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
    })
}

fn save_to(path: &Path, queue: &StoredQueue) {
    let snapshot = &queue.snapshot;
    if snapshot.song_ids.is_empty() {
        let _ = fs::remove_file(path);
        return;
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let mut lines = vec![
        format!("version={VERSION}"),
        format!("repeat={}", repeat_str(snapshot.repeat)),
        format!("shuffle={}", u8::from(snapshot.shuffle)),
    ];
    if let Some(current) = snapshot.current_song {
        lines.push(format!("current={current}"));
    }
    let position = queue.position.as_millis().min(u128::from(u64::MAX)) as u64;
    lines.push(format!("position={position}"));
    let duration = queue.duration.as_millis().min(u128::from(u64::MAX)) as u64;
    lines.push(format!("duration={duration}"));
    lines.push(format!("songs={}", join_ids(&snapshot.song_ids)));
    lines.push(format!("order={}", join_ids(&snapshot.play_order)));
    let mut text = lines.join("\n");
    text.push('\n');

    // 先写同目录临时文件再 rename，避免进程中断留下半截队列。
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

fn config_file() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .map(|base| base.join("reyalpcisum").join("queue"))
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
        }
    }

    #[test]
    fn snapshot_round_trips_through_file() {
        let path = temp_path("round-trip");
        save_to(&path, &snapshot());
        let loaded = load_from(&path);
        let _ = fs::remove_file(&path);
        assert_eq!(loaded, Some(snapshot()));
    }

    #[test]
    fn missing_file_loads_as_none() {
        let path = temp_path("missing");
        let _ = fs::remove_file(&path);
        assert_eq!(load_from(&path), None);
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
        let loaded = parse(text).expect("valid version and songs should parse");
        assert_eq!(loaded.snapshot.song_ids, vec![1, 3]);
        assert_eq!(loaded.snapshot.play_order, vec![3]);
        assert_eq!(loaded.snapshot.current_song, None);
        assert_eq!(loaded.snapshot.repeat, RepeatMode::All);
        assert!(!loaded.snapshot.shuffle);
        assert_eq!(loaded.position, Duration::ZERO);
        assert_eq!(loaded.duration, Duration::ZERO);
    }

    #[test]
    fn unknown_version_is_rejected() {
        assert_eq!(parse("version=2\nsongs=1\n"), None);
    }

    #[test]
    fn empty_songs_is_rejected() {
        assert_eq!(parse("version=1\nsongs=\n"), None);
    }

    #[test]
    fn saving_empty_queue_removes_existing_file() {
        let path = temp_path("clear");
        save_to(&path, &snapshot());
        assert!(path.exists());

        let empty = StoredQueue {
            snapshot: QueueSnapshot {
                song_ids: Vec::new(),
                play_order: Vec::new(),
                current_song: None,
                repeat: RepeatMode::All,
                shuffle: false,
            },
            position: Duration::ZERO,
            duration: Duration::ZERO,
        };
        save_to(&path, &empty);
        assert!(!path.exists());

        // 目标已不存在时再次保存空队列也不应报错。
        save_to(&path, &empty);
        assert!(!path.exists());
    }

    #[test]
    fn omitted_order_parses_as_empty() {
        let loaded = parse("version=1\nsongs=7,8\n").expect("order is optional");
        assert_eq!(loaded.snapshot.song_ids, vec![7, 8]);
        assert!(loaded.snapshot.play_order.is_empty());
        assert_eq!(loaded.position, Duration::ZERO);
        assert_eq!(loaded.duration, Duration::ZERO);
    }

    #[test]
    fn invalid_duration_falls_back_to_zero() {
        let loaded = parse("version=1\nduration=abc\nsongs=7\n").expect("duration is optional");
        assert_eq!(loaded.duration, Duration::ZERO);
    }

    #[test]
    fn invalid_position_falls_back_to_zero() {
        let loaded = parse("version=1\nposition=abc\nsongs=7\n").expect("position is optional");
        assert_eq!(loaded.position, Duration::ZERO);
    }
}
