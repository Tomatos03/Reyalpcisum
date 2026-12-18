//! 下一首单曲预取的纯状态与缓存。
//!
//! 同一时刻只保留一个预取目标：URL / 歌词各一条、详情只记目标标记并复用
//! 控制器已有的 `detail_cache`。每条结果记录音质、音质代际、会话代际与
//! 获取时间，过期或上下文变化后丢弃；不持久化，也不预取多首。

use std::time::{Duration, Instant};

use crate::library::model::Lyric;
use crate::library::queue::{PlaybackQueue, RepeatMode};
use crate::service::dto::{AudioQuality, ResolvedSongUrl};

/// 预取播放地址的存活时间：地址可能过期，且只在即将切歌时有用。
pub(crate) const PREFETCH_URL_TTL: Duration = Duration::from_secs(120);
/// 预取歌词的存活时间；与详情缓存一样是短时缓存，不常驻。
pub(crate) const PREFETCH_LYRIC_TTL: Duration = Duration::from_secs(300);

/// 预取时所属的音质与会话上下文。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PrefetchContext {
    pub quality: AudioQuality,
    pub quality_generation: u64,
    pub session_generation: u64,
}

/// 一个预取目标：歌曲 ID 与其上下文。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PrefetchTarget {
    pub song_id: u64,
    pub context: PrefetchContext,
}

struct CachedUrl {
    target: PrefetchTarget,
    source: ResolvedSongUrl,
    fetched_at: Instant,
}

struct CachedLyric {
    target: PrefetchTarget,
    lyric: Lyric,
    fetched_at: Instant,
}

struct ActivePrefetch {
    token: u64,
    target: PrefetchTarget,
    load_generation: u64,
    /// 仍在途的预取请求数；全部返回（成功或失败）后清空 active。
    pending: u8,
}

/// 有界预取状态：最多一个活跃目标、一条 URL、一条歌词与一个详情标记。
#[derive(Default)]
pub(crate) struct PrefetchCache {
    observed_context: Option<PrefetchContext>,
    next_token: u64,
    active: Option<ActivePrefetch>,
    url: Option<CachedUrl>,
    lyric: Option<CachedLyric>,
    /// 通过预取写入 `detail_cache` 的歌曲；失效时据此移除那一条。
    detail: Option<PrefetchTarget>,
    /// 本加载代际是否已经触发过一次预取（含“没有下一首”的情况）。
    pub(crate) started_generation: Option<u64>,
}

impl PrefetchCache {
    /// 记录当前音质/会话上下文；返回是否发生了变化。
    pub(crate) fn observe_context(&mut self, context: PrefetchContext) -> bool {
        let changed = self
            .observed_context
            .is_some_and(|observed| observed != context);
        self.observed_context = Some(context);
        changed
    }

    /// 以新目标开始预取；清掉旧目标与旧结果并返回新的代际 token。
    ///
    /// 调用方需先用 `invalidate` 取走并清理旧的详情标记。
    pub(crate) fn start(
        &mut self,
        target: PrefetchTarget,
        load_generation: u64,
        pending: u8,
    ) -> u64 {
        self.active = None;
        self.url = None;
        self.lyric = None;
        self.detail = None;
        self.started_generation = Some(load_generation);
        let token = self.next_token();
        self.active = Some(ActivePrefetch {
            token,
            target,
            load_generation,
            pending,
        });
        token
    }

    /// 校验结果 token 与加载代际是否属于当前活跃预取。
    pub(crate) fn active_matches(
        &self,
        token: u64,
        load_generation: u64,
    ) -> Option<PrefetchTarget> {
        self.active
            .as_ref()
            .filter(|active| active.token == token && active.load_generation == load_generation)
            .map(|active| active.target)
    }

    /// 标记一个预取请求已返回；全部返回后清空 active。
    pub(crate) fn complete(&mut self, token: u64) {
        let all_done = match self.active.as_mut() {
            Some(active) if active.token == token => {
                active.pending = active.pending.saturating_sub(1);
                active.pending == 0
            }
            _ => false,
        };
        if all_done {
            self.active = None;
        }
    }

    /// 写入预取 URL；token 已失效或没有活跃目标时忽略并返回 `false`。
    pub(crate) fn store_url(&mut self, token: u64, source: ResolvedSongUrl, now: Instant) -> bool {
        let Some(target) = self.active_target(token) else {
            return false;
        };
        self.url = Some(CachedUrl {
            target,
            source,
            fetched_at: now,
        });
        true
    }

    /// 写入预取歌词；token 已失效或没有活跃目标时忽略并返回 `false`。
    pub(crate) fn store_lyric(&mut self, token: u64, lyric: Lyric, now: Instant) -> bool {
        let Some(target) = self.active_target(token) else {
            return false;
        };
        self.lyric = Some(CachedLyric {
            target,
            lyric,
            fetched_at: now,
        });
        true
    }

    /// 记录预取详情已写入 `detail_cache`；token 已失效时忽略。
    pub(crate) fn mark_detail(&mut self, token: u64) -> bool {
        let Some(target) = self.active_target(token) else {
            return false;
        };
        self.detail = Some(target);
        true
    }

    /// 取出匹配目标的预取 URL（一次性消费）；不匹配或过期时丢弃。
    pub(crate) fn take_url(
        &mut self,
        expected: PrefetchTarget,
        now: Instant,
    ) -> Option<ResolvedSongUrl> {
        let entry = self.url.take()?;
        if entry.target != expected
            || now.saturating_duration_since(entry.fetched_at) > PREFETCH_URL_TTL
        {
            return None;
        }
        Some(entry.source)
    }

    /// 取出匹配目标的预取歌词（一次性消费）；不匹配或过期时丢弃。
    pub(crate) fn take_lyric(&mut self, expected: PrefetchTarget, now: Instant) -> Option<Lyric> {
        let entry = self.lyric.take()?;
        if entry.target != expected
            || now.saturating_duration_since(entry.fetched_at) > PREFETCH_LYRIC_TTL
        {
            return None;
        }
        Some(entry.lyric)
    }

    /// 当前通过预取写入详情的歌曲标记。
    #[cfg(test)]
    pub(crate) fn detail_marker(&self) -> Option<PrefetchTarget> {
        self.detail
    }

    /// 当前活跃预取目标对应的歌曲 ID（仅测试使用）。
    #[cfg(test)]
    pub(crate) fn active_song_id(&self) -> Option<u64> {
        self.active.as_ref().map(|active| active.target.song_id)
    }

    /// 指定歌曲的详情已被正常加载消费，不再按预取结果失效它。
    pub(crate) fn clear_detail_marker(&mut self, song_id: u64) {
        if self.detail.is_some_and(|target| target.song_id == song_id) {
            self.detail = None;
        }
    }

    /// 加载失败后清掉该歌曲缓存的预取 URL，避免再次命中坏地址。
    pub(crate) fn discard_url(&mut self, song_id: u64) {
        if self
            .url
            .as_ref()
            .is_some_and(|entry| entry.target.song_id == song_id)
        {
            self.url = None;
        }
    }

    /// 让所有在途 token 失效并清空全部预取结果；返回需要清理的详情标记。
    pub(crate) fn invalidate(&mut self) -> Option<PrefetchTarget> {
        let _ = self.next_token();
        self.active = None;
        self.url = None;
        self.lyric = None;
        self.started_generation = None;
        self.detail.take()
    }

    /// 是否仍有活跃目标或已缓存结果（用于测试/上下文校验）。
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.active.is_none() && self.url.is_none() && self.lyric.is_none() && self.detail.is_none()
    }

    fn active_target(&self, token: u64) -> Option<PrefetchTarget> {
        self.active
            .as_ref()
            .filter(|active| active.token == token)
            .map(|active| active.target)
    }

    fn next_token(&mut self) -> u64 {
        self.next_token = self.next_token.wrapping_add(1);
        if self.next_token == 0 {
            self.next_token = 1;
        }
        self.next_token
    }
}

/// 按队列的实际播放顺序计算下一首可预取的歌曲。
///
/// 尊重随机后的 `play_order`；`RepeatMode::One`、没有下一首或下一首仍是
/// 当前曲目时不预取，避免对正在播放的资源重复请求。
pub(crate) fn next_prefetch_song(queue: &PlaybackQueue) -> Option<u64> {
    if matches!(queue.repeat(), RepeatMode::One) {
        return None;
    }
    let order = queue.play_order();
    let len = order.len();
    if len == 0 {
        return None;
    }
    let next = match queue.cursor() {
        None => *order.first()?,
        Some(index) => match queue.repeat() {
            RepeatMode::One => return None,
            RepeatMode::All => order[(index + 1) % len],
            RepeatMode::None => *order.get(index + 1)?,
        },
    };
    (queue.current() != Some(next)).then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(quality: AudioQuality, qgen: u64, sgen: u64) -> PrefetchContext {
        PrefetchContext {
            quality,
            quality_generation: qgen,
            session_generation: sgen,
        }
    }

    fn target(song_id: u64, quality: AudioQuality, qgen: u64, sgen: u64) -> PrefetchTarget {
        PrefetchTarget {
            song_id,
            context: context(quality, qgen, sgen),
        }
    }

    fn source(url: &str, trial: bool) -> ResolvedSongUrl {
        ResolvedSongUrl {
            url: url.to_string(),
            trial,
        }
    }

    fn lyric(lines: &[&str]) -> Lyric {
        use crate::library::model::LyricLine;
        Lyric::new(
            lines
                .iter()
                .enumerate()
                .map(|(index, text)| LyricLine::new(Duration::from_secs(index as u64), *text))
                .collect(),
        )
    }

    #[test]
    fn next_prefetch_respects_repeat_and_actual_order() {
        let mut queue = PlaybackQueue::new(vec![1, 2, 3]);
        queue.start();
        assert_eq!(next_prefetch_song(&queue), Some(2));

        queue.set_repeat(RepeatMode::One);
        assert_eq!(next_prefetch_song(&queue), None);

        queue.set_repeat(RepeatMode::None);
        queue.start_at(3);
        assert_eq!(next_prefetch_song(&queue), None);

        queue.set_repeat(RepeatMode::All);
        assert_eq!(next_prefetch_song(&queue), Some(1));

        queue.enable_shuffle(vec![3, 1, 2]);
        queue.start_at(3);
        assert_eq!(next_prefetch_song(&queue), Some(1));
        queue.start_at(1);
        assert_eq!(next_prefetch_song(&queue), Some(2));
    }

    #[test]
    fn next_prefetch_handles_empty_single_and_detached_current() {
        let empty = PlaybackQueue::new(Vec::new());
        assert_eq!(next_prefetch_song(&empty), None);

        let mut single = PlaybackQueue::new(vec![7]);
        single.start();
        assert_eq!(next_prefetch_song(&single), None);

        single.set_repeat(RepeatMode::None);
        assert_eq!(next_prefetch_song(&single), None);

        let mut detached = PlaybackQueue::new(vec![1, 2]);
        detached.start();
        detached.replace_songs(vec![3, 4]);
        assert_eq!(detached.current(), Some(1));
        assert_eq!(detached.cursor(), None);
        assert_eq!(next_prefetch_song(&detached), Some(3));
    }

    #[test]
    fn url_cache_matches_song_quality_and_generations() {
        let mut cache = PrefetchCache::default();
        let t = target(2, AudioQuality::Exhigh, 1, 4);
        let token = cache.start(t, 10, 3);
        let now = Instant::now();
        assert!(cache.store_url(token, source("https://example.invalid/2.mp3", true), now));

        // 音质变化、音质代际变化与会话变化都不能命中。
        assert!(cache
            .take_url(target(2, AudioQuality::Lossless, 1, 4), now)
            .is_none());
        assert!(cache
            .take_url(target(2, AudioQuality::Exhigh, 2, 4), now)
            .is_none());
        assert!(cache
            .take_url(target(2, AudioQuality::Exhigh, 1, 5), now)
            .is_none());
        // 非匹配歌曲也不能命中。
        assert!(cache
            .take_url(target(3, AudioQuality::Exhigh, 1, 4), now)
            .is_none());

        let token = cache.start(t, 11, 3);
        assert!(cache.store_url(token, source("https://example.invalid/2.mp3", true), now));
        let hit = cache.take_url(t, now).unwrap();
        assert_eq!(hit, source("https://example.invalid/2.mp3", true));
        // 一次性消费：不会重复命中。
        assert!(cache.take_url(t, now).is_none());
    }

    #[test]
    fn lyric_cache_expires_and_is_consumed_once() {
        let mut cache = PrefetchCache::default();
        let t = target(4, AudioQuality::Hires, 2, 3);
        let token = cache.start(t, 1, 3);
        let now = Instant::now();
        assert!(cache.store_lyric(token, lyric(&["第一行"]), now));
        let hit = cache.take_lyric(t, now).unwrap();
        assert_eq!(hit.lines().len(), 1);
        assert!(cache.take_lyric(t, now).is_none());

        let token = cache.start(t, 2, 3);
        assert!(cache.store_lyric(token, lyric(&["过期"]), now));
        let later = now + PREFETCH_LYRIC_TTL + Duration::from_secs(1);
        assert!(cache.take_lyric(t, later).is_none());
        assert!(cache.lyric.is_none());
    }

    #[test]
    fn url_cache_expires_after_short_ttl() {
        let mut cache = PrefetchCache::default();
        let t = target(5, AudioQuality::Exhigh, 0, 0);
        let token = cache.start(t, 3, 3);
        let now = Instant::now();
        assert!(cache.store_url(token, source("https://example.invalid/5.mp3", false), now));
        let later = now + PREFETCH_URL_TTL + Duration::from_secs(1);
        assert!(cache.take_url(t, later).is_none());
        assert!(cache.url.is_none());
    }

    #[test]
    fn stale_tokens_cannot_write_or_modify_active_target() {
        let mut cache = PrefetchCache::default();
        let t = target(1, AudioQuality::Exhigh, 0, 0);
        let old_token = cache.start(t, 1, 3);
        let new_target = target(2, AudioQuality::Exhigh, 0, 0);
        let new_token = cache.start(new_target, 2, 1);
        assert_ne!(old_token, new_token);
        let now = Instant::now();
        assert!(!cache.store_url(
            old_token,
            source("https://example.invalid/old.mp3", false),
            now
        ));
        assert!(!cache.store_lyric(old_token, lyric(&["旧"]), now));
        assert!(!cache.mark_detail(old_token));

        assert!(cache.store_url(
            new_token,
            source("https://example.invalid/new.mp3", false),
            now
        ));
        cache.complete(old_token);
        assert!(cache.active.is_some());
        cache.complete(new_token);
        assert!(cache.active.is_none());
    }

    #[test]
    fn invalidate_clears_slots_and_returns_detail_marker() {
        let mut cache = PrefetchCache::default();
        let t = target(9, AudioQuality::Exhigh, 0, 0);
        let token = cache.start(t, 1, 3);
        let now = Instant::now();
        assert!(cache.store_url(token, source("https://example.invalid/9.mp3", false), now));
        assert!(cache.store_lyric(token, lyric(&["歌词"]), now));
        assert!(cache.mark_detail(token));
        assert_eq!(cache.detail_marker(), Some(t));
        let dropped = cache.invalidate();
        assert_eq!(dropped, Some(t));
        assert!(cache.is_empty());
        assert_eq!(cache.started_generation, None);
        assert!(!cache.observe_context(context(AudioQuality::Exhigh, 0, 0)));
    }

    #[test]
    fn invalidated_token_results_are_rejected() {
        let mut cache = PrefetchCache::default();
        let t = target(1, AudioQuality::Exhigh, 0, 0);
        let token = cache.start(t, 1, 3);
        cache.invalidate();
        assert_eq!(cache.active_matches(token, 1), None);
        assert!(!cache.store_url(
            token,
            source("https://example.invalid/1.mp3", false),
            Instant::now()
        ));
        assert!(!cache.store_lyric(token, lyric(&["旧"]), Instant::now()));
        assert!(!cache.mark_detail(token));
    }

    #[test]
    fn context_observation_reports_only_real_changes() {
        let mut cache = PrefetchCache::default();
        let first = context(AudioQuality::Exhigh, 0, 0);
        assert!(!cache.observe_context(first));
        assert!(!cache.observe_context(first));
        assert!(cache.observe_context(context(AudioQuality::Lossless, 0, 0)));
        assert!(cache.observe_context(context(AudioQuality::Exhigh, 1, 0)));
        assert!(cache.observe_context(context(AudioQuality::Exhigh, 1, 1)));
    }
}
