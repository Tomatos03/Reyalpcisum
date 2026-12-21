//! 有界图片缓存：按 LRU 淘汰解码后的封面，避免长时间浏览时内存单调增长。
//!
//! 淘汰分为两个阶段：
//! 1. 软上限（96 条 / 32 MiB）：以「距最后一次渲染的时间」判断视口活跃度，
//!    只淘汰已完成、离开视口超过 2 秒且不在失败退避中的最旧条目；当前仍在显示的
//!    图片每帧都会被 `load` touch，因此不会被淘汰，失败的图片保留并在退避后重试。
//! 2. 硬上限（144 条 / 48 MiB）：软淘汰后仍超限时按 LRU 兜底，允许淘汰未满 2 秒的
//!    已完成条目（含失败条目），但跳过仍在加载中的条目，保证条目数与解码字节数有上界。
//!
//! 窗口内的 GPUI 非活跃图片 atlas 另有 16 MiB 上限（见 vendor/gpui 的
//! `WindowImageAtlasCache`），离开视口的纹理会在帧结束时按最久未用淘汰。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    hash, App, AppContext as _, Entity, Hsla, ImageCache, ImageCacheError, ImageCacheItem,
    RenderImage, Resource, Window,
};

/// 软条目数上限。超过时只淘汰已经离开视口足够久的条目。
const MAX_ENTRIES: usize = 96;
/// 解码后 BGRA 图片的软字节预算（32 MiB），按第 0 帧字节数估算。
///
/// GPUI 首次绘制还会把图片上传到窗口的 sprite atlas（非活跃 atlas 上限 16 MiB），
/// 实际占用约为该预算加上少量纹理内存。当前网格卡片 320px（约 400 KiB）、
/// 详情封面 512px、沉浸大图 640px、背景 1200px；字节预算会先于条目数触发软淘汰，
/// 离开视口的封面宁可淘汰后重取，也不长期占住内存。
const MAX_BYTES: usize = 32 * 1024 * 1024;
/// 硬条目数上限（96 的 1.5 倍）。软淘汰后仍超限时按 LRU 兜底，
/// 允许淘汰未满 [`STALE_AFTER`] 的已完成条目。
const HARD_ENTRIES: usize = 144;
/// 解码图片的硬字节上限（48 MiB，为软预算的 1.5 倍）。软淘汰后仍超限时按 LRU
/// 兜底，允许淘汰未满 [`STALE_AFTER`] 的已完成条目，保证内存有严格上界。
const HARD_BYTES: usize = 48 * 1024 * 1024;
/// 超过这个时间没有再被渲染，才认为已经离开视口、可以软淘汰。
const STALE_AFTER: Duration = Duration::from_secs(2);
/// 图片加载失败后的初次重试等待；按失败次数指数退避直到上限。
const RETRY_BASE: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(60);

fn retry_delay(failures: u32) -> Duration {
    RETRY_BASE
        .saturating_mul(1u32 << failures.min(5))
        .min(RETRY_MAX)
}

struct Entry {
    item: ImageCacheItem,
    /// 第 0 帧的字节数；图片尚未加载完成时为 0。
    bytes: usize,
    /// 最后一次被渲染的时间。
    last_used: Instant,
    /// 单调递增的最近使用序号；淘汰时只扫描它，不再维护第二份 LRU 队列。
    last_touch_seq: u64,
    /// 加载失败时记录失败时间与该 URL 的连续失败次数。
    failed: Option<(Instant, u32)>,
    /// 封面主色提取结果；`None` 表示尚未提取，`Some(None)` 表示
    /// 已确认没有可用的彩色主色（例如灰度封面）。
    tint: Option<Option<Hsla>>,
}

impl Entry {
    fn in_backoff(&self, now: Instant) -> bool {
        self.failed
            .is_some_and(|(at, count)| now.duration_since(at) < retry_delay(count))
    }

    fn stale(&self, now: Instant) -> bool {
        now.duration_since(self.last_used) >= STALE_AFTER
    }
}

/// 封面主色提取状态：区分未请求、仍在加载与已确认结果。
pub(crate) enum CoverTintState {
    Missing,
    Pending,
    Ready(Option<Hsla>),
}

/// 有界 LRU 图片缓存，可作为 `img().image_cache(&entity)` 的后端。
pub(crate) struct BoundedImageCache {
    entries: HashMap<u64, Entry>,
    next_touch_seq: u64,
    total_bytes: usize,
}

impl BoundedImageCache {
    pub(crate) fn new(cx: &mut App) -> Entity<Self> {
        let cache = cx.new(|_| Self {
            entries: HashMap::new(),
            next_touch_seq: 0,
            total_bytes: 0,
        });
        // Entity 释放时（例如窗口重建）清掉所有 GPU 纹理，避免残留。
        cx.observe_release(&cache, |cache, cx| {
            for (_, entry) in std::mem::take(&mut cache.entries) {
                if let Some(Ok(image)) = entry.item.get() {
                    cx.drop_image(image, None);
                }
            }
        })
        .detach();
        cache
    }

    fn touch(&mut self, key: u64, now: Instant) {
        self.next_touch_seq = self.next_touch_seq.wrapping_add(1);
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.last_used = now;
            entry.last_touch_seq = self.next_touch_seq;
        }
    }

    /// 淘汰条目时必须卸载窗口纹理，否则 sprite atlas 会随看过的封面单调增长。
    /// GPUI 的 ImageCache 契约要求实现者负责 `drop_image`。
    fn remove(&mut self, key: u64, window: &mut Window, cx: &mut App) {
        if let Some(entry) = self.entries.remove(&key) {
            super::perf::note_image_eviction();
            self.total_bytes = self.total_bytes.saturating_sub(entry.bytes);
            if let Some(Ok(image)) = entry.item.get() {
                cx.drop_image(image, Some(window));
            }
        }
    }

    /// 已解码封面的主色。`Ready(None)` 表示已确认没有可用的彩色主色
    /// （例如灰度封面）；提取结果按资源记忆，同一封面只遍历一次像素。
    pub(crate) fn cover_tint_state(&mut self, url: &str) -> CoverTintState {
        let resource = Resource::Uri(url.to_owned().into());
        let Some(entry) = self.entries.get_mut(&hash(&resource)) else {
            return CoverTintState::Missing;
        };
        if entry.tint.is_none() {
            let image = match entry.item.get() {
                Some(Ok(image)) => image,
                _ => return CoverTintState::Pending,
            };
            entry.tint = Some(super::presentation::dominant_color(&image));
        }
        CoverTintState::Ready(entry.tint.flatten())
    }

    /// 两阶段淘汰：先按软预算淘汰「已完成、已离开视口、且不在失败退避中」的最旧条目；
    /// 若仍超过硬上限，则按 LRU 淘汰已完成条目（允许未满 [`STALE_AFTER`]），
    /// 跳过加载中的条目，保证条目数与解码字节数有严格上界。
    fn evict(&mut self, now: Instant, window: &mut Window, cx: &mut App) {
        while self.entries.len() > MAX_ENTRIES
            || (self.total_bytes > MAX_BYTES && self.entries.len() > 1)
        {
            let Some(key) = oldest_eligible_key(self.entries.iter().map(|(&key, entry)| {
                (
                    key,
                    entry.last_touch_seq,
                    entry.item.get().is_some() && entry.stale(now) && !entry.in_backoff(now),
                )
            })) else {
                // 没有符合条件的条目：暂时超限也不能闪或打断重试。
                break;
            };
            self.remove(key, window, cx);
        }

        while self.entries.len() > HARD_ENTRIES
            || (self.total_bytes > HARD_BYTES && self.entries.len() > 1)
        {
            let Some(key) = oldest_completed_key(self.entries.iter().map(|(&key, entry)| {
                (key, entry.last_touch_seq, entry.item.get().is_some())
            })) else {
                // 所有条目都在加载中：没有可淘汰的候选，停止循环避免死循环。
                break;
            };
            self.remove(key, window, cx);
        }
    }
}

impl ImageCache for BoundedImageCache {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        let now = Instant::now();
        let key = hash(resource);

        // 退避结束后重建条目，真正重试一次网络请求。
        if self.entries.get(&key).is_some_and(|entry| {
            entry
                .failed
                .is_some_and(|(at, count)| now.duration_since(at) >= retry_delay(count))
                && entry.item.get().is_some()
        }) {
            self.remove(key, window, cx);
        }

        if self.entries.contains_key(&key) {
            // 先结束对 entries 的借用，再 touch/evict，避免借用冲突。
            let (result, added) = {
                let entry = self.entries.get_mut(&key).expect("entry 已确认存在");
                let result = entry.item.use_image(window);
                let bytes = match &result {
                    Some(Ok(image)) => image_bytes(image),
                    _ => entry.bytes,
                };
                let added = bytes.saturating_sub(entry.bytes);
                entry.bytes = bytes;
                // 失败结果继续返回给 img 显示 fallback，但不再新建网络请求。
                if matches!(&result, Some(Err(_))) && entry.failed.is_none() {
                    entry.failed = Some((now, 1));
                }
                (result, added)
            };
            self.total_bytes += added;
            self.touch(key, now);
            self.evict(now, window, cx);
            super::perf::note_image_hit();
            super::perf::set_image_cache_state(self.entries.len(), self.total_bytes);
            return result;
        }

        let item = ImageCacheItem::new(resource, cx);
        self.next_touch_seq = self.next_touch_seq.wrapping_add(1);
        self.entries.insert(
            key,
            Entry {
                item,
                bytes: 0,
                last_used: now,
                last_touch_seq: self.next_touch_seq,
                failed: None,
                tint: None,
            },
        );
        self.evict(now, window, cx);
        super::perf::note_image_miss();
        super::perf::set_image_cache_state(self.entries.len(), self.total_bytes);

        let result = self
            .entries
            .get(&key)
            .and_then(|entry| entry.item.use_image(window));
        if matches!(&result, Some(Err(_))) {
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.failed = Some((now, 1));
            }
        }
        result
    }
}

fn oldest_eligible_key(items: impl Iterator<Item = (u64, u64, bool)>) -> Option<u64> {
    items
        .filter(|(_, _, eligible)| *eligible)
        .min_by_key(|(_, seq, _)| *seq)
        .map(|(key, _, _)| key)
}

/// 硬上限兜底：从 `(key, last_touch_seq, completed)` 中选出最旧的已完成条目。
/// `completed == false` 表示仍在加载，必须跳过。
fn oldest_completed_key(items: impl Iterator<Item = (u64, u64, bool)>) -> Option<u64> {
    items
        .filter(|(_, _, completed)| *completed)
        .min_by_key(|(_, seq, _)| *seq)
        .map(|(key, _, _)| key)
}

/// 用第 0 帧的解码字节数估算图片内存占用（BGRA，4 字节/像素）。
fn image_bytes(image: &RenderImage) -> usize {
    image.as_bytes(0).map_or(0, |bytes| bytes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_delay_grows_and_caps() {
        assert_eq!(retry_delay(0), RETRY_BASE);
        assert_eq!(retry_delay(1), RETRY_BASE * 2);
        assert_eq!(retry_delay(20), RETRY_MAX);
    }

    #[test]
    fn eviction_scan_selects_oldest_eligible_only() {
        let items = [(1, 10, true), (2, 5, false), (3, 20, true), (4, 40, true)];
        assert_eq!(oldest_eligible_key(items.into_iter()), Some(1));
    }

    #[test]
    fn eviction_scan_stops_when_all_entries_are_active() {
        let items = [(1, 10, false), (2, 20, false)];
        assert_eq!(oldest_eligible_key(items.into_iter()), None);
    }

    #[test]
    fn hard_cap_scan_selects_oldest_completed_entry() {
        let items = [(1, 30, true), (2, 10, true), (3, 20, true)];
        assert_eq!(oldest_completed_key(items.into_iter()), Some(2));
    }

    #[test]
    fn hard_cap_scan_skips_loading_entries() {
        let items = [(1, 5, false), (2, 30, true), (3, 20, false), (4, 40, true)];
        assert_eq!(oldest_completed_key(items.into_iter()), Some(2));
    }

    #[test]
    fn hard_cap_scan_stops_when_no_completed_entries() {
        let items = [(1, 5, false), (2, 10, false)];
        assert_eq!(oldest_completed_key(items.into_iter()), None);
    }
}
