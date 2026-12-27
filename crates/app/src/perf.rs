//! 可选的运行时性能观测：`REYALPCISUM_PERF=1` 时每秒打印一次摘要。
//!
//! 只在 UI 线程累计少量计数器，关闭时除一次 `OnceLock` 查询外没有额外开销。

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub(crate) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("REYALPCISUM_PERF")
            .map(|value| value != "0")
            .unwrap_or(false)
    })
}

/// service 没有渲染帧，单独按固定间隔打印内存；仅在 `REYALPCISUM_PERF=1` 时启用。
pub(crate) fn log_memory(tag: &str) {
    if !enabled() {
        return;
    }
    let memory = memory_status();
    eprintln!(
        "[perf] {tag} rss={}kB anon={}kB file={}kB threads={}",
        memory.rss_kb, memory.anon_kb, memory.file_kb, memory.threads,
    );
}

/// 一帧 `AppShell::render` 的计时令牌；未开启时为空。
pub(crate) struct FrameTimer(Option<Instant>);

pub(crate) fn begin_frame() -> FrameTimer {
    FrameTimer(enabled().then(Instant::now))
}

struct WindowStats {
    started_at: Instant,
    frames: u32,
    total: Duration,
    max: Duration,
}

thread_local! {
    static STATS: RefCell<WindowStats> = RefCell::new(WindowStats {
        started_at: Instant::now(),
        frames: 0,
        total: Duration::ZERO,
        max: Duration::ZERO,
    });
}

static IMAGE_HITS: AtomicU64 = AtomicU64::new(0);
static IMAGE_MISSES: AtomicU64 = AtomicU64::new(0);
static IMAGE_EVICTIONS: AtomicU64 = AtomicU64::new(0);
static IMAGE_ENTRIES: AtomicUsize = AtomicUsize::new(0);
static IMAGE_BYTES: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum RenderKind {
    Root = 0,
    Sidebar = 1,
    Titlebar = 2,
    Content = 3,
    PlayerBar = 4,
    Immersive = 5,
    PlayerProgress = 6,
    Volume = 7,
    ImmersiveLyrics = 8,
    ImmersiveProgress = 9,
    ImmersiveVolume = 10,
    Mv = 11,
    MvFrame = 12,
}

const RENDER_KIND_LABELS: [&str; 13] = [
    "root",
    "sidebar",
    "titlebar",
    "content",
    "player_bar",
    "immersive",
    "player_progress",
    "volume",
    "immersive_lyrics",
    "immersive_progress",
    "immersive_volume",
    "mv",
    "mv_frame",
];

static RENDER_COUNTS: [AtomicU64; RENDER_KIND_LABELS.len()] =
    [const { AtomicU64::new(0) }; RENDER_KIND_LABELS.len()];

pub(crate) fn note_render(kind: RenderKind) {
    if enabled() {
        RENDER_COUNTS[kind as usize].fetch_add(1, Ordering::Relaxed);
    }
}

fn format_render_counts(counts: &[u64]) -> String {
    RENDER_KIND_LABELS
        .iter()
        .zip(counts.iter())
        .map(|(label, count)| format!("{label}={count}"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn end_frame(timer: FrameTimer) {
    let Some(start) = timer.0 else {
        return;
    };
    let elapsed = start.elapsed();

    STATS.with(|stats| {
        let mut stats = stats.borrow_mut();
        stats.frames += 1;
        stats.total += elapsed;
        stats.max = stats.max.max(elapsed);
        if stats.started_at.elapsed() < Duration::from_secs(1) {
            return;
        }

        let frames = stats.frames.max(1);
        let avg = stats.total / frames;
        let memory = memory_status();
        let mut render_counts = [0u64; RENDER_KIND_LABELS.len()];
        for (slot, count) in RENDER_COUNTS.iter().zip(render_counts.iter_mut()) {
            *count = slot.swap(0, Ordering::Relaxed);
        }
        eprintln!(
            "[perf] render {frames}f avg={:.2}ms max={:.2}ms | renders {} | images hit={} miss={} evict={} entries={} bytes={} | rss={}kB anon={}kB file={}kB threads={}",
            avg.as_secs_f64() * 1000.0,
            stats.max.as_secs_f64() * 1000.0,
            format_render_counts(&render_counts),
            IMAGE_HITS.swap(0, Ordering::Relaxed),
            IMAGE_MISSES.swap(0, Ordering::Relaxed),
            IMAGE_EVICTIONS.swap(0, Ordering::Relaxed),
            IMAGE_ENTRIES.load(Ordering::Relaxed),
            IMAGE_BYTES.load(Ordering::Relaxed),
            memory.rss_kb,
            memory.anon_kb,
            memory.file_kb,
            memory.threads,
        );

        stats.started_at = Instant::now();
        stats.frames = 0;
        stats.total = Duration::ZERO;
        stats.max = Duration::ZERO;
    });
}

pub(crate) fn note_image_hit() {
    if enabled() {
        IMAGE_HITS.fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) fn note_image_miss() {
    if enabled() {
        IMAGE_MISSES.fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) fn note_image_eviction() {
    if enabled() {
        IMAGE_EVICTIONS.fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) fn set_image_cache_state(entries: usize, bytes: usize) {
    if enabled() {
        IMAGE_ENTRIES.store(entries, Ordering::Relaxed);
        IMAGE_BYTES.store(bytes, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct MemoryStatus {
    rss_kb: u64,
    anon_kb: u64,
    file_kb: u64,
    threads: u32,
}

/// 读取 `/proc/self/status` 中与拆分验收相关的最小字段。
/// 只在 `REYALPCISUM_PERF=1` 的每秒摘要里调用，不进入热路径。
fn memory_status() -> MemoryStatus {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return MemoryStatus::default();
    };
    parse_memory_status(&status)
}

fn parse_memory_status(status: &str) -> MemoryStatus {
    let mut memory = MemoryStatus::default();
    for line in status.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let Ok(value) = value.trim().trim_end_matches(" kB").parse::<u64>() else {
            continue;
        };
        match key {
            "VmRSS" => memory.rss_kb = value,
            "RssAnon" => memory.anon_kb = value,
            "RssFile" => memory.file_kb = value,
            "Threads" => memory.threads = value as u32,
            _ => {}
        }
    }
    memory
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_status_parses_kb_and_thread_count() {
        let parsed = parse_memory_status(
            "Name:\treyalpcisum\nVmRSS:\t  211204 kB\nRssAnon:\t   84568 kB\nRssFile:\t  126608 kB\nThreads:\t81\n",
        );
        assert_eq!(parsed.rss_kb, 211_204);
        assert_eq!(parsed.anon_kb, 84_568);
        assert_eq!(parsed.file_kb, 126_608);
        assert_eq!(parsed.threads, 81);
    }

    #[test]
    fn memory_status_ignores_missing_and_invalid_fields() {
        let parsed = parse_memory_status("VmRSS:\tnot-a-number\nThreads:\t8\n");
        assert_eq!(parsed.rss_kb, 0);
        assert_eq!(parsed.threads, 8);
    }

    #[test]
    fn render_counts_format_keeps_region_order_and_labels() {
        let mut counts = [0u64; RENDER_KIND_LABELS.len()];
        counts[RenderKind::Root as usize] = 7;
        counts[RenderKind::PlayerProgress as usize] = 20;
        let formatted = format_render_counts(&counts);
        assert!(formatted.starts_with(
            "root=7 sidebar=0 titlebar=0 content=0 player_bar=0 immersive=0 player_progress=20"
        ));
        assert!(formatted.ends_with("mv_frame=0"));
        assert_eq!(
            formatted.split_whitespace().count(),
            RENDER_KIND_LABELS.len()
        );
    }
}
