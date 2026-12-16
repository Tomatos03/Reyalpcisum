//! 服务层小型有界内存缓存。
//!
//! 提供带 TTL、按访问刷新的 LRU 淘汰与可选总权重上限的通用缓存；
//! 不持久化、不跨进程共享，容量与 TTL 由调用方显式限定。
//! 所有时间判断都接受调用方传入的 `Instant`，便于纯逻辑单元测试。

use std::collections::HashMap;
use std::hash::Hash;
use std::time::{Duration, Instant};

struct Entry<V> {
    value: V,
    expires_at: Instant,
    last_used: u64,
    weight: usize,
}

pub(super) struct TtlLruCache<K, V> {
    entries: HashMap<K, Entry<V>>,
    max_entries: usize,
    /// `None` 表示只按条数限制；`Some` 时额外限制所有条目权重之和。
    max_weight: Option<usize>,
    total_weight: usize,
    ttl: Duration,
    tick: u64,
}

impl<K: Eq + Hash + Clone, V> TtlLruCache<K, V> {
    pub(super) fn new(max_entries: usize, max_weight: Option<usize>, ttl: Duration) -> Self {
        Self {
            entries: HashMap::new(),
            max_entries,
            max_weight,
            total_weight: 0,
            ttl,
            tick: 0,
        }
    }

    /// 命中且未过期时返回引用，并刷新 LRU 访问顺序。
    ///
    /// TTL 从写入/覆盖时刻起算，读取不会延长过期时间，避免热数据长时间不刷新。
    pub(super) fn get(&mut self, key: &K, now: Instant) -> Option<&V> {
        let expired = self.entries.get(key)?.expires_at <= now;
        if expired {
            self.remove_entry(key);
            return None;
        }
        self.tick = self.tick.wrapping_add(1);
        let last_used = self.tick;
        let entry = self.entries.get_mut(key)?;
        entry.last_used = last_used;
        Some(&entry.value)
    }

    /// 写入或覆盖条目；超出条数或权重预算时驱逐最久未访问的条目。
    ///
    /// 单条权重超过总预算时直接跳过，避免超长逐字歌词长期占位。
    pub(super) fn insert(&mut self, key: K, value: V, weight: usize, now: Instant) {
        if self.max_entries == 0 {
            return;
        }
        if let Some(max_weight) = self.max_weight {
            if weight > max_weight {
                self.remove_entry(&key);
                return;
            }
        }
        self.purge_expired(now);
        self.remove_entry(&key);
        self.tick = self.tick.wrapping_add(1);
        let expires_at = now.checked_add(self.ttl).unwrap_or(now);
        self.entries.insert(
            key,
            Entry {
                value,
                expires_at,
                last_used: self.tick,
                weight,
            },
        );
        self.total_weight = self.total_weight.saturating_add(weight);
        self.evict_over_limit();
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.total_weight = 0;
    }

    fn remove_entry(&mut self, key: &K) {
        if let Some(entry) = self.entries.remove(key) {
            self.total_weight = self.total_weight.saturating_sub(entry.weight);
        }
    }

    fn purge_expired(&mut self, now: Instant) {
        let expired: Vec<K> = self
            .entries
            .iter()
            .filter(|(_, entry)| entry.expires_at <= now)
            .map(|(key, _)| key.clone())
            .collect();
        for key in expired {
            self.remove_entry(&key);
        }
    }

    fn evict_over_limit(&mut self) {
        while self.entries.len() > self.max_entries
            || self
                .max_weight
                .is_some_and(|max_weight| self.total_weight > max_weight)
        {
            let Some(oldest_key) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.remove_entry(&oldest_key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_time() -> Instant {
        Instant::now()
    }

    #[test]
    fn lru_evicts_least_recently_used_and_access_refreshes_order() {
        let now = base_time();
        let mut cache: TtlLruCache<u32, &'static str> =
            TtlLruCache::new(3, None, Duration::from_secs(60));
        cache.insert(1, "one", 1, now);
        cache.insert(2, "two", 1, now);
        cache.insert(3, "three", 1, now);

        // 访问 1 后，2 成为最久未访问；写入 4 应淘汰 2。
        assert_eq!(cache.get(&1, now), Some(&"one"));
        cache.insert(4, "four", 1, now);
        assert_eq!(cache.get(&2, now), None);
        assert_eq!(cache.entries.len(), 3);

        // 当前 LRU 顺序：3 最旧，随后是 1、4；写入 5 应淘汰 3。
        cache.insert(5, "five", 1, now);
        assert_eq!(cache.get(&3, now), None);
        assert_eq!(cache.get(&1, now), Some(&"one"));
        assert_eq!(cache.get(&4, now), Some(&"four"));
        assert_eq!(cache.get(&5, now), Some(&"five"));
    }

    #[test]
    fn ttl_expires_entries_and_reads_do_not_extend_ttl() {
        let now = base_time();
        let ttl = Duration::from_secs(10);
        let mut cache: TtlLruCache<u32, &'static str> = TtlLruCache::new(4, None, ttl);
        cache.insert(1, "one", 1, now);

        assert_eq!(cache.get(&1, now + Duration::from_secs(9)), Some(&"one"));
        // 读取不延长 TTL，到第 10 秒即过期并被移除。
        assert_eq!(cache.get(&1, now + Duration::from_secs(10)), None);
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn insert_purges_expired_entries_before_eviction() {
        let now = base_time();
        let ttl = Duration::from_secs(5);
        let mut cache: TtlLruCache<u32, &'static str> = TtlLruCache::new(2, None, ttl);
        cache.insert(1, "old", 1, now);
        cache.insert(2, "keep", 1, now + Duration::from_secs(4));

        // 1 过期而 2 未过期；写入 3 时不应误淘汰仍有效的 2。
        cache.insert(3, "new", 1, now + Duration::from_secs(6));
        assert_eq!(cache.get(&1, now + Duration::from_secs(6)), None);
        assert_eq!(cache.get(&2, now + Duration::from_secs(6)), Some(&"keep"));
        assert_eq!(cache.get(&3, now + Duration::from_secs(6)), Some(&"new"));
        assert_eq!(cache.entries.len(), 2);
    }

    #[test]
    fn weight_budget_evicts_lru_and_skips_oversized_entries() {
        let now = base_time();
        let mut cache: TtlLruCache<u32, &'static str> =
            TtlLruCache::new(8, Some(10), Duration::from_secs(60));
        cache.insert(1, "a", 4, now);
        cache.insert(2, "b", 4, now);
        cache.insert(3, "c", 4, now);
        assert_eq!(cache.get(&1, now), None);
        assert_eq!(cache.total_weight, 8);
        // 依次访问 3、2 后，2 最新、3 更旧。
        assert_eq!(cache.get(&3, now), Some(&"c"));
        assert_eq!(cache.get(&2, now), Some(&"b"));

        // 写入 4 后按 LRU 淘汰 3。
        cache.insert(4, "d", 4, now);
        assert_eq!(cache.get(&3, now), None);
        assert_eq!(cache.get(&2, now), Some(&"b"));
        assert_eq!(cache.get(&4, now), Some(&"d"));
        assert_eq!(cache.total_weight, 8);

        // 单条超过总预算的条目直接跳过，不驱逐现有有效条目。
        cache.insert(5, "huge", 11, now);
        assert_eq!(cache.get(&5, now), None);
        assert_eq!(cache.entries.len(), 2);
        assert_eq!(cache.total_weight, 8);
    }

    #[test]
    fn replacing_key_updates_value_weight_and_expiry() {
        let now = base_time();
        let mut cache: TtlLruCache<u32, &'static str> =
            TtlLruCache::new(4, Some(10), Duration::from_secs(10));
        cache.insert(1, "old", 4, now);
        cache.insert(1, "new", 6, now + Duration::from_secs(5));
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.total_weight, 6);
        assert_eq!(cache.get(&1, now + Duration::from_secs(9)), Some(&"new"));
        // 覆盖时刷新 TTL，从覆盖时刻重新计时。
        assert_eq!(cache.get(&1, now + Duration::from_secs(14)), Some(&"new"));
        assert_eq!(cache.get(&1, now + Duration::from_secs(15)), None);
    }

    #[test]
    fn clear_and_zero_capacity_are_safe() {
        let now = base_time();
        let mut cache: TtlLruCache<u32, &'static str> =
            TtlLruCache::new(1, None, Duration::from_secs(60));
        cache.insert(1, "one", 1, now);
        cache.clear();
        assert!(cache.entries.is_empty());
        assert_eq!(cache.total_weight, 0);
        assert_eq!(cache.get(&1, now), None);

        let mut disabled: TtlLruCache<u32, &'static str> =
            TtlLruCache::new(0, None, Duration::from_secs(60));
        disabled.insert(1, "one", 1, now);
        assert!(disabled.entries.is_empty());
    }
}
