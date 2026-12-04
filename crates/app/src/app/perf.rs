//! 可选的运行时性能观测：`REYALPCISUM_PERF=1` 时每秒打印一次摘要。
//!
//! 只在 UI 线程累计少量计数器，关闭时除一次 `OnceLock` 查询外没有额外开销。

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::var_os("REYALPCISUM_PERF")
            .map(|value| value != "0")
            .unwrap_or(false)
    })
}

/// 一帧 `AppView::render` 的计时令牌；未开启时为空。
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
        eprintln!(
            "[perf] render {frames}f avg={:.2}ms max={:.2}ms | images hit={} miss={} evict={} entries={} bytes={}",
            avg.as_secs_f64() * 1000.0,
            stats.max.as_secs_f64() * 1000.0,
            IMAGE_HITS.swap(0, Ordering::Relaxed),
            IMAGE_MISSES.swap(0, Ordering::Relaxed),
            IMAGE_EVICTIONS.swap(0, Ordering::Relaxed),
            IMAGE_ENTRIES.load(Ordering::Relaxed),
            IMAGE_BYTES.load(Ordering::Relaxed),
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
