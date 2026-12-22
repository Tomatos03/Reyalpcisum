//! 有界图片缓存：按 LRU 淘汰解码后的封面，避免长时间浏览时内存单调增长。
//!
//! 淘汰不会在 `load` 内同步执行：超过软/硬上限时只通过 `Window::defer` 合并调度一次，
//! 等本帧绘制完成后再执行。这样同一帧内尚未 `load` 到的可见图片不会被提前淘汰并反复
//! 退回 loading 占位。延迟淘汰开始时先依据最近渲染帧的 `painted_images`（包含复用 paint
//! 的视图）刷新可见条目的最近使用时间，再分两个阶段淘汰：
//! 1. 软上限（96 条 / 32 MiB）：只淘汰已完成、未在最近帧绘制、离开视口超过 2 秒且不在
//!    失败退避中的最旧条目；失败的图片保留并在退避后重试。
//! 2. 硬上限（144 条 / 48 MiB）：软淘汰后仍超限时优先按 LRU 淘汰未在最近帧绘制、已完成
//!    的条目（允许未满 2 秒，跳过加载中的条目）；若可淘汰候选都已绘制且仍超限，才兜底
//!    淘汰已绘制的最旧已完成条目，保证条目数与解码字节数有严格上界。
//!
//! 窗口内的 GPUI 非活跃图片 atlas 另有 16 MiB 上限（见 vendor/gpui 的
//! `WindowImageAtlasCache`），离开视口的纹理会在帧结束时按最久未用淘汰。

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    hash, App, AppContext as _, Entity, Hsla, ImageCache, ImageCacheError, ImageCacheItem, ImageId,
    RenderImage, Resource, SharedString, WeakEntity, Window,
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
    /// 加载成功后 GPUI 分配的图片 ID；未加载或失败时为 `None`。
    /// 延迟淘汰据此查询最近渲染帧是否绘制了该图片。
    image_id: Option<ImageId>,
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

/// 延迟淘汰调度标记的 Drop 守卫：回调执行完，或 `window.defer` 的回调因窗口
/// 更新失败被丢弃时，都会复位标记，避免永久阻塞后续淘汰调度。
struct EvictScheduleGuard(Rc<Cell<bool>>);

impl Drop for EvictScheduleGuard {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// 有界 LRU 图片缓存，可作为 `img().image_cache(&entity)` 的后端。
pub(crate) struct BoundedImageCache {
    entries: HashMap<u64, Entry>,
    next_touch_seq: u64,
    total_bytes: usize,
    /// 供延迟淘汰回调重新进入缓存实体；在 `new` 创建后立即绑定。
    self_handle: Option<WeakEntity<Self>>,
    /// 本帧是否已经调度过一次延迟淘汰；由 [`EvictScheduleGuard`] 负责复位。
    evict_scheduled: Rc<Cell<bool>>,
}

impl BoundedImageCache {
    pub(crate) fn new(cx: &mut App) -> Entity<Self> {
        let cache = cx.new(|_| Self {
            entries: HashMap::new(),
            next_touch_seq: 0,
            total_bytes: 0,
            self_handle: None,
            evict_scheduled: Rc::new(Cell::new(false)),
        });
        let self_handle = cache.downgrade();
        cache.update(cx, |cache, _| cache.self_handle = Some(self_handle));
        // Entity 释放时（例如窗口重建）清掉所有 GPU 纹理，避免残留。
        cx.observe_release(&cache, |cache, cx| {
            cache.evict_scheduled.set(false);
            for (_, entry) in std::mem::take(&mut cache.entries) {
                if let Some(Ok(image)) = entry.item.get() {
                    cx.drop_image(image, None);
                }
            }
        })
        .detach();
        cache
    }

    fn over_soft_limit(&self) -> bool {
        self.entries.len() > MAX_ENTRIES || (self.total_bytes > MAX_BYTES && self.entries.len() > 1)
    }

    fn over_hard_limit(&self) -> bool {
        self.entries.len() > HARD_ENTRIES
            || (self.total_bytes > HARD_BYTES && self.entries.len() > 1)
    }

    /// 超过软/硬上限时合并调度一次帧后淘汰。多次 `load` 只会触发一次 `window.defer`；
    /// 真正的淘汰在本次更新结束、本帧绘制完成之后执行。
    fn schedule_evict(&mut self, window: &mut Window, cx: &mut App) {
        if !(self.over_soft_limit() || self.over_hard_limit()) || self.evict_scheduled.get() {
            return;
        }
        let Some(self_handle) = self.self_handle.clone() else {
            return;
        };
        self.evict_scheduled.set(true);
        let guard = EvictScheduleGuard(self.evict_scheduled.clone());
        window.defer(cx, move |window, cx| {
            let _guard = guard;
            if let Some(entity) = self_handle.upgrade() {
                entity.update(cx, |cache, cx| {
                    cache.evict_deferred(Instant::now(), window, cx);
                });
            }
        });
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
    pub(crate) fn cover_tint_state(&mut self, url: &SharedString) -> CoverTintState {
        let resource = Resource::Uri(url.clone().into());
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

    /// 用最近渲染帧实际绘制的图片刷新可见条目的最近使用时间与序号，
    /// 使 LRU 与陈旧判断反映真实可见性（包括复用 paint、本帧没有再次 `load` 的图片）。
    fn refresh_painted(&mut self, now: Instant, window: &Window) {
        let painted_keys: Vec<u64> = self
            .entries
            .iter()
            .filter_map(|(&key, entry)| {
                entry
                    .image_id
                    .is_some_and(|image_id| window.is_image_painted(image_id))
                    .then_some(key)
            })
            .collect();
        for key in painted_keys {
            self.touch(key, now);
        }
    }

    fn candidates<'a>(
        &'a self,
        now: Instant,
        window: &'a Window,
    ) -> impl Iterator<Item = EvictCandidate> + 'a {
        self.entries
            .iter()
            .map(move |(&key, entry)| EvictCandidate {
                key,
                last_touch_seq: entry.last_touch_seq,
                completed: entry.item.get().is_some(),
                painted: entry
                    .image_id
                    .is_some_and(|image_id| window.is_image_painted(image_id)),
                stale: entry.stale(now),
                in_backoff: entry.in_backoff(now),
            })
    }

    /// 帧后延迟淘汰：先刷新最近渲染帧仍可见的条目，再按软、硬两阶段淘汰。
    fn evict_deferred(&mut self, now: Instant, window: &mut Window, cx: &mut App) {
        self.refresh_painted(now, window);

        while self.over_soft_limit() {
            let Some(key) = select_soft_eviction(self.candidates(now, window)) else {
                // 没有符合条件的条目：暂时超限也不能闪或打断重试。
                break;
            };
            self.remove(key, window, cx);
        }

        while self.over_hard_limit() {
            let key = select_hard_eviction(self.candidates(now, window), false).or_else(|| {
                // 可淘汰候选都已绘制：兜底淘汰已绘制的最旧已完成条目，维持严格上界。
                select_hard_eviction(self.candidates(now, window), true)
            });
            let Some(key) = key else {
                // 所有条目都在加载中：没有可淘汰的候选，停止循环避免死循环。
                break;
            };
            self.remove(key, window, cx);
        }

        super::perf::set_image_cache_state(self.entries.len(), self.total_bytes);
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
            // 先结束对 entries 的借用，再 touch/调度淘汰，避免借用冲突。
            let (result, added) = {
                let entry = self.entries.get_mut(&key).expect("entry 已确认存在");
                let result = entry.item.use_image(window);
                let bytes = match &result {
                    Some(Ok(image)) => image_bytes(image),
                    _ => entry.bytes,
                };
                let added = bytes.saturating_sub(entry.bytes);
                entry.bytes = bytes;
                match &result {
                    Some(Ok(image)) => entry.image_id = Some(image.id),
                    Some(Err(_)) => {
                        entry.image_id = None;
                        // 失败结果继续返回给 img 显示 fallback，但不再新建网络请求。
                        if entry.failed.is_none() {
                            entry.failed = Some((now, 1));
                        }
                    }
                    None => {}
                }
                (result, added)
            };
            self.total_bytes += added;
            self.touch(key, now);
            self.schedule_evict(window, cx);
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
                image_id: None,
                last_used: now,
                last_touch_seq: self.next_touch_seq,
                failed: None,
                tint: None,
            },
        );
        super::perf::note_image_miss();
        super::perf::set_image_cache_state(self.entries.len(), self.total_bytes);

        let result = self
            .entries
            .get(&key)
            .and_then(|entry| entry.item.use_image(window));
        match &result {
            Some(Ok(image)) => {
                if let Some(entry) = self.entries.get_mut(&key) {
                    entry.image_id = Some(image.id);
                }
            }
            Some(Err(_)) => {
                if let Some(entry) = self.entries.get_mut(&key) {
                    entry.image_id = None;
                    entry.failed = Some((now, 1));
                }
            }
            None => {}
        }
        self.schedule_evict(window, cx);
        result
    }
}

/// 淘汰候选的纯数据视图，便于对选择逻辑做单元测试。
#[derive(Clone, Copy, Debug)]
struct EvictCandidate {
    key: u64,
    last_touch_seq: u64,
    /// 已加载完成（成功或失败）；仍在加载时为 `false`，必须跳过。
    completed: bool,
    /// 出现在最近渲染帧的 `painted_images` 中。
    painted: bool,
    /// 已超过 [`STALE_AFTER`] 未被渲染。
    stale: bool,
    /// 失败请求仍在退避期内。
    in_backoff: bool,
}

/// 软淘汰候选：已完成、未在最近帧绘制、已离开视口超过 2 秒且不在失败退避中，
/// 取 `last_touch_seq` 最小者。
fn select_soft_eviction(candidates: impl Iterator<Item = EvictCandidate>) -> Option<u64> {
    candidates
        .filter(|candidate| {
            candidate.completed && !candidate.painted && candidate.stale && !candidate.in_backoff
        })
        .min_by_key(|candidate| candidate.last_touch_seq)
        .map(|candidate| candidate.key)
}

/// 硬上限候选：已完成且按 `include_painted` 决定是否包含最近帧绘制的条目，
/// 取 `last_touch_seq` 最小者；加载中的条目始终跳过。
fn select_hard_eviction(
    candidates: impl Iterator<Item = EvictCandidate>,
    include_painted: bool,
) -> Option<u64> {
    candidates
        .filter(|candidate| candidate.completed && (include_painted || !candidate.painted))
        .min_by_key(|candidate| candidate.last_touch_seq)
        .map(|candidate| candidate.key)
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
    fn cover_tint_state_accepts_shared_url_and_reports_missing() {
        let mut cache = BoundedImageCache {
            entries: HashMap::new(),
            next_touch_seq: 0,
            total_bytes: 0,
            self_handle: None,
            evict_scheduled: Rc::new(Cell::new(false)),
        };
        let url = SharedString::from("https://p2.music.126.net/a.jpg?param=120y120");
        assert!(matches!(
            cache.cover_tint_state(&url),
            CoverTintState::Missing
        ));
    }

    #[test]
    fn evict_schedule_guard_resets_flag_on_drop() {
        let flag = Rc::new(Cell::new(true));
        drop(EvictScheduleGuard(flag.clone()));
        assert!(!flag.get());
    }

    fn candidate(key: u64, last_touch_seq: u64, completed: bool, painted: bool) -> EvictCandidate {
        EvictCandidate {
            key,
            last_touch_seq,
            completed,
            painted,
            stale: true,
            in_backoff: false,
        }
    }

    #[test]
    fn soft_eviction_selects_oldest_eligible_only() {
        let items = [
            candidate(1, 10, true, false),
            candidate(2, 5, false, false),
            candidate(3, 20, true, false),
            candidate(4, 40, true, false),
        ];
        assert_eq!(select_soft_eviction(items.into_iter()), Some(1));
    }

    #[test]
    fn soft_eviction_protects_painted_entries() {
        let items = [
            candidate(1, 10, true, true),
            candidate(2, 20, true, false),
            candidate(3, 30, true, true),
        ];
        assert_eq!(select_soft_eviction(items.into_iter()), Some(2));
        assert_eq!(
            select_soft_eviction([candidate(1, 10, true, true)].into_iter()),
            None
        );
    }

    #[test]
    fn soft_eviction_skips_fresh_and_backoff_entries() {
        let mut fresh = candidate(1, 10, true, false);
        fresh.stale = false;
        let mut backing_off = candidate(2, 5, true, false);
        backing_off.in_backoff = true;
        let items = [fresh, backing_off, candidate(3, 30, true, false)];
        assert_eq!(select_soft_eviction(items.into_iter()), Some(3));
    }

    #[test]
    fn soft_eviction_stops_when_all_entries_are_active() {
        let items = [candidate(1, 10, false, false), candidate(2, 20, true, true)];
        assert_eq!(select_soft_eviction(items.into_iter()), None);
    }

    #[test]
    fn hard_eviction_prefers_oldest_unpainted_completed_entry() {
        let items = [
            candidate(1, 10, true, true),
            candidate(2, 20, true, false),
            candidate(3, 30, true, true),
        ];
        assert_eq!(select_hard_eviction(items.into_iter(), false), Some(2));
    }

    #[test]
    fn hard_eviction_skips_loading_entries() {
        let items = [
            candidate(1, 5, false, false),
            candidate(2, 30, true, false),
            candidate(3, 20, false, false),
            candidate(4, 40, true, false),
        ];
        assert_eq!(select_hard_eviction(items.into_iter(), false), Some(2));
    }

    #[test]
    fn hard_eviction_falls_back_to_oldest_painted_completed_entry() {
        let items = [
            candidate(1, 30, true, true),
            candidate(2, 10, true, true),
            candidate(3, 20, true, true),
        ];
        assert_eq!(select_hard_eviction(items.into_iter(), false), None);
        assert_eq!(select_hard_eviction(items.into_iter(), true), Some(2));
    }

    #[test]
    fn hard_eviction_stops_when_no_completed_entries() {
        let items = [
            candidate(1, 5, false, false),
            candidate(2, 10, false, false),
        ];
        assert_eq!(select_hard_eviction(items.into_iter(), false), None);
        assert_eq!(select_hard_eviction(items.into_iter(), true), None);
    }
}
