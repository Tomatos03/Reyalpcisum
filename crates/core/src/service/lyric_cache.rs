//! 当前播放歌曲的单条歌词缓存。
//!
//! 内存与磁盘都最多保留当前歌曲的一条歌词记录；磁盘路径固定在配置文件目录下的
//! `lyric-cache.json`，不包含 cookie 等凭据。所有磁盘读写与删除由同一个后台
//! 线程串行执行，避免阻塞 GPUI 前台线程，也避免切歌删除与新歌写入竞态。

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use tokio::sync::oneshot;

use crate::library::model::Lyric;

const LYRIC_CACHE_VERSION: u32 = 1;
const LYRIC_CACHE_FILE: &str = "lyric-cache.json";
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Serialize, Deserialize)]
struct LyricCacheRecord {
    version: u32,
    song_id: u64,
    lyric: Lyric,
}

struct CachedLyric {
    song_id: u64,
    lyric: Lyric,
}

/// 一次歌词请求的缓存令牌；歌曲变化、账号清理或新的加载请求都会使其失效。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LyricLoadToken {
    song_id: u64,
    epoch: u64,
    request_seq: u64,
}

#[derive(Default)]
struct LyricCacheState {
    current_song: Option<u64>,
    /// 当前歌曲身份变化或账号清理时递增；用于拒绝旧歌曲/旧账号结果写盘。
    epoch: u64,
    /// 每次开始歌词请求递增；同一首歌的旧加载结果不能覆盖新结果。
    request_seq: u64,
    memory: Option<CachedLyric>,
}

impl LyricCacheState {
    fn request_token_active(&self, token: LyricLoadToken) -> bool {
        self.current_song == Some(token.song_id)
            && self.epoch == token.epoch
            && self.request_seq == token.request_seq
    }

    fn write_token_active(&self, token: LyricLoadToken) -> bool {
        self.current_song == Some(token.song_id) && self.epoch == token.epoch
    }
}

enum DiskOp {
    Read {
        path: PathBuf,
        song_id: u64,
        reply: oneshot::Sender<Option<Lyric>>,
    },
    Write {
        path: PathBuf,
        state: Arc<Mutex<LyricCacheState>>,
        token: LyricLoadToken,
        lyric: Lyric,
    },
    RemoveIfMismatch {
        path: PathBuf,
        keep: u64,
    },
    RemoveFile {
        path: PathBuf,
    },
    #[cfg(test)]
    Barrier(std::sync::mpsc::SyncSender<()>),
}

impl DiskOp {
    fn run(self) {
        match self {
            DiskOp::Read {
                path,
                song_id,
                reply,
            } => {
                let record = load_record(&path);
                let hit = record
                    .filter(|record| record.song_id == song_id)
                    .map(|record| record.lyric);
                let _ = reply.send(hit);
            }
            DiskOp::Write {
                path,
                state,
                token,
                lyric,
            } => {
                let still_current = {
                    let state = state.lock().unwrap_or_else(|error| error.into_inner());
                    state.write_token_active(token)
                };
                if still_current {
                    let record = LyricCacheRecord {
                        version: LYRIC_CACHE_VERSION,
                        song_id: token.song_id,
                        lyric,
                    };
                    if let Err(error) = write_record(&path, &record) {
                        eprintln!("写入歌词缓存失败：{error}");
                    }
                }
            }
            DiskOp::RemoveIfMismatch { path, keep } => {
                if let Some(record) = load_record(&path) {
                    if record.song_id != keep {
                        remove_file(&path);
                    }
                }
            }
            DiskOp::RemoveFile { path } => remove_file(&path),
            #[cfg(test)]
            DiskOp::Barrier(reply) => {
                let _ = reply.send(());
            }
        }
    }
}

fn disk_sender() -> &'static Sender<DiskOp> {
    static SENDER: OnceLock<Sender<DiskOp>> = OnceLock::new();
    SENDER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<DiskOp>();
        let _ = std::thread::Builder::new()
            .name("lyric-cache-io".to_string())
            .spawn(move || {
                while let Ok(op) = rx.recv() {
                    op.run();
                }
            });
        tx
    })
}

fn enqueue(op: DiskOp) {
    let _ = disk_sender().send(op);
}

fn remove_file(path: &Path) {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => eprintln!("删除歌词缓存失败：{error}"),
    }
}

/// 读取缓存记录；文件不存在、读取失败或内容损坏都视为未命中。
/// 损坏或版本不匹配的文件会顺手删除，避免反复解析失败。
fn load_record(path: &Path) -> Option<LyricCacheRecord> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            if error.kind() != io::ErrorKind::NotFound {
                remove_file(path);
            }
            return None;
        }
    };
    match serde_json::from_slice::<LyricCacheRecord>(&bytes) {
        Ok(record) if record.version == LYRIC_CACHE_VERSION => Some(record),
        _ => {
            remove_file(path);
            None
        }
    }
}

/// 原子写入：先写同目录临时文件，再重命名覆盖目标文件。
fn write_record(path: &Path, record: &LyricCacheRecord) -> io::Result<()> {
    let bytes = serde_json::to_vec(record)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let Some(parent) = path.parent() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "歌词缓存路径没有父目录",
        ));
    };
    fs::create_dir_all(parent)?;
    let nonce = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(
        ".{LYRIC_CACHE_FILE}.tmp-{}-{nonce}",
        std::process::id()
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub(crate) struct LyricCache {
    path: Option<PathBuf>,
    state: Arc<Mutex<LyricCacheState>>,
}

impl LyricCache {
    pub(crate) fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            state: Arc::new(Mutex::new(LyricCacheState::default())),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, LyricCacheState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// 更新当前歌曲身份；歌曲变化时立即清掉旧内存缓存并让磁盘旧记录失效。
    pub(crate) fn set_current_song(&self, song_id: Option<u64>) {
        let (changed, path) = {
            let mut state = self.lock_state();
            let changed = state.current_song != song_id;
            state.current_song = song_id;
            state.request_seq = state.request_seq.wrapping_add(1).max(1);
            if changed {
                state.epoch = state.epoch.wrapping_add(1).max(1);
            }
            if state
                .memory
                .as_ref()
                .is_some_and(|entry| Some(entry.song_id) != song_id)
            {
                state.memory = None;
            }
            (changed, self.path.clone())
        };
        if !changed {
            return;
        }
        let Some(path) = path else {
            return;
        };
        match song_id {
            Some(keep) => enqueue(DiskOp::RemoveIfMismatch { path, keep }),
            None => enqueue(DiskOp::RemoveFile { path }),
        }
    }

    /// 清空当前歌曲的内存与磁盘缓存，并让在途旧结果失效。
    pub(crate) fn clear(&self) {
        {
            let mut state = self.lock_state();
            state.epoch = state.epoch.wrapping_add(1).max(1);
            state.request_seq = state.request_seq.wrapping_add(1).max(1);
            state.memory = None;
        }
        if let Some(path) = self.path.clone() {
            enqueue(DiskOp::RemoveFile { path });
        }
    }

    /// 仅当请求歌曲正是当前歌曲时返回请求令牌；否则不读取也不写入缓存。
    pub(crate) fn begin_request(&self, song_id: u64) -> Option<LyricLoadToken> {
        let mut state = self.lock_state();
        if state.current_song != Some(song_id) {
            return None;
        }
        state.request_seq = state.request_seq.wrapping_add(1).max(1);
        Some(LyricLoadToken {
            song_id,
            epoch: state.epoch,
            request_seq: state.request_seq,
        })
    }

    /// 读取当前歌曲缓存：先查内存，缺失时异步等待磁盘读取结果。
    pub(crate) async fn load_cached(&self, token: LyricLoadToken) -> Option<Lyric> {
        {
            let state = self.lock_state();
            if !state.request_token_active(token) {
                return None;
            }
            if let Some(entry) = &state.memory {
                if entry.song_id == token.song_id {
                    return Some(entry.lyric.clone());
                }
            }
        }
        let path = self.path.clone()?;
        let (reply_tx, reply_rx) = oneshot::channel();
        enqueue(DiskOp::Read {
            path,
            song_id: token.song_id,
            reply: reply_tx,
        });
        let lyric = reply_rx.await.ok()??;
        let mut state = self.lock_state();
        if !state.request_token_active(token) {
            return None;
        }
        state.memory = Some(CachedLyric {
            song_id: token.song_id,
            lyric: lyric.clone(),
        });
        Some(lyric)
    }

    /// 写入当前歌曲缓存；旧歌曲/账号清理/更新加载请求的迟到结果会被丢弃。
    pub(crate) fn store(&self, token: LyricLoadToken, lyric: &Lyric) {
        if lyric.lines().is_empty() {
            return;
        }
        {
            let mut state = self.lock_state();
            if !state.request_token_active(token) {
                return;
            }
            state.memory = Some(CachedLyric {
                song_id: token.song_id,
                lyric: lyric.clone(),
            });
        }
        if let Some(path) = self.path.clone() {
            enqueue(DiskOp::Write {
                path,
                state: Arc::clone(&self.state),
                token,
                lyric: lyric.clone(),
            });
        }
    }

    #[cfg(test)]
    pub(crate) fn cached_song_id(&self) -> Option<u64> {
        self.lock_state().memory.as_ref().map(|entry| entry.song_id)
    }

    #[cfg(test)]
    pub(crate) fn flush_disk(&self) {
        if self.path.is_some() {
            let (tx, rx) = mpsc::sync_channel(0);
            enqueue(DiskOp::Barrier(tx));
            let _ = rx.recv();
        }
    }
}
