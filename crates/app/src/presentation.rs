//! 展示辅助：只保留由真实数据派生的视觉参数，不再存放任何演示内容。

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use gpui::{Hsla, RenderImage, Rgba, SharedString};
use reyalpcisum_core::library::model::Song;

use super::metrics;

const COVER_COLORS: [u32; 4] = [0x303035, 0x45454B, 0x5A5A61, 0x77777E];
const MAX_SONG_ROWS: usize = 2048;

/// 渲染期重复文本的 UI 线程有界句柄缓存：命中返回 `SharedString` 引用计数副本，
/// 避免卡片/标题/悬停重绘时逐帧分配新字符串；超出上限整批清空。
const SHARED_TEXT_CACHE_LIMIT: usize = 1024;
type SharedTextKey = (u64, usize);
thread_local! {
    static SHARED_TEXTS: RefCell<HashMap<SharedTextKey, Vec<SharedString>>> =
        RefCell::new(HashMap::new());
}

/// 复用重复文本的 `SharedString` 句柄。空串返回静态空串，不占缓存。
pub(crate) fn shared_text(text: &str) -> SharedString {
    if text.is_empty() {
        return SharedString::new_static("");
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    let key = (hasher.finish(), text.len());
    SHARED_TEXTS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(entries) = cache.get(&key) {
            if let Some(value) = entries.iter().find(|value| value.as_ref() == text) {
                return value.clone();
            }
        }
        let value: SharedString = text.into();
        if cache.len() >= SHARED_TEXT_CACHE_LIMIT {
            cache.clear();
        }
        cache.entry(key).or_default().push(value.clone());
        value
    })
}

/// 封面取色最多采样这么多像素；500×500 的封面也无需逐像素统计。
const COVER_SAMPLE_BUDGET: usize = 4096;
const HUE_BUCKETS: usize = 12;

/// 沉浸页背景：把封面主色压进当前主题的明暗范围。
///
/// 暗色主题取更深、更饱和的一档，亮色主题更浅、更低饱和；没有封面
/// 主色时回落到主题的基础沉浸背景。
pub(super) fn immersive_tint(cover: Option<Hsla>) -> Hsla {
    let base = metrics::immersive_background();
    let Some(cover) = cover else {
        return base;
    };
    let (saturation, lightness) = if metrics::is_dark() {
        // 暗色下保留更浓的色相，但压暗到接近基础背景，白字才能保持对比度。
        // 封面本身偏亮时背景也轻微抬高，避免所有歌曲都落在同一亮度。
        ((cover.s * 0.55).clamp(0.14, 0.36), 0.09 + cover.l * 0.08)
    } else {
        // 亮色主题的沉浸页仍偏暗，只是整体抬高一级、收敛饱和度。
        ((cover.s * 0.45).clamp(0.10, 0.28), 0.17 + cover.l * 0.08)
    };
    let tint = Hsla {
        h: cover.h,
        s: saturation,
        l: lightness,
        a: 1.0,
    };
    metrics::mix(base, tint, 0.85)
}

/// 从已解码的封面帧里提取主色。
///
/// 只对彩度足够的像素投票：大面积灰底、纯黑边框和过曝高光不会把主色
/// 冲淡；完全灰度的封面返回 `None`，由调用方回落到主题背景。
pub(super) fn dominant_color(image: &RenderImage) -> Option<Hsla> {
    let size = image.size(0);
    let width = size.width.0;
    let height = size.height.0;
    if width <= 0 || height <= 0 {
        return None;
    }
    dominant_bgra(image.as_bytes(0)?, width as usize, height as usize)
}

#[derive(Clone, Copy, Default)]
struct HueBucket {
    weight: f32,
    r: f32,
    g: f32,
    b: f32,
}

impl HueBucket {
    fn add(&mut self, r: f32, g: f32, b: f32, weight: f32) {
        self.weight += weight;
        self.r += r * weight;
        self.g += g * weight;
        self.b += b * weight;
    }

    fn mean(&self) -> Option<Rgba> {
        (self.weight > 0.0).then(|| Rgba {
            r: self.r / self.weight,
            g: self.g / self.weight,
            b: self.b / self.weight,
            a: 1.0,
        })
    }
}

fn dominant_bgra(bytes: &[u8], width: usize, height: usize) -> Option<Hsla> {
    let pixels = width.saturating_mul(height);
    if pixels == 0 {
        return None;
    }
    // 按面积开方取采样步长，避免大图逐像素遍历。
    let step = ((pixels as f32 / COVER_SAMPLE_BUDGET as f32).sqrt().ceil() as usize).max(1);
    let mut buckets = [HueBucket::default(); HUE_BUCKETS];

    for y in (0..height).step_by(step) {
        for x in (0..width).step_by(step) {
            let offset = (y * width + x) * 4;
            let Some([b, g, r, a]) = bytes.get(offset..offset + 4) else {
                continue;
            };
            // RenderImage 是 BGRA；透明区域不属于可见封面。
            if *a < 128 {
                continue;
            }
            let r = *r as f32 / 255.0;
            let g = *g as f32 / 255.0;
            let b = *b as f32 / 255.0;
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            let chroma = max - min;
            let lightness = (max + min) * 0.5;
            // 近黑/近白以及无彩度像素不参与投票。
            if !(0.05..=0.95).contains(&lightness) || chroma < 0.05 {
                continue;
            }
            let hue = hue_degrees(r, g, b, max, chroma);
            // 偏移半格让红色（0° 附近）跨 360° 时落在同一个桶里。
            let bucket = (((hue + 15.0) % 360.0) / 30.0) as usize;
            // 彩度平方加权：鲜艳主体优先于大面积低饱和背景。
            buckets[bucket.min(HUE_BUCKETS - 1)].add(r, g, b, chroma * chroma);
        }
    }

    let best = buckets
        .iter()
        .max_by(|a, b| a.weight.total_cmp(&b.weight))?;
    if best.weight <= f32::EPSILON {
        return None;
    }
    let color = Hsla::from(best.mean()?);
    (color.s >= 0.06).then_some(color)
}

fn hue_degrees(r: f32, g: f32, b: f32, max: f32, chroma: f32) -> f32 {
    let hue = if max == r {
        ((g - b) / chroma).rem_euclid(6.0)
    } else if max == g {
        (b - r) / chroma + 2.0
    } else {
        (r - g) / chroma + 4.0
    };
    (hue * 60.0) % 360.0
}

pub(super) fn cover_color(id: u64) -> Hsla {
    metrics::color(COVER_COLORS[(id % COVER_COLORS.len() as u64) as usize])
}

pub(super) fn cover_mark(text: &str, fallback: char) -> SharedString {
    let mark = text
        .chars()
        .find(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or(fallback);
    let mut buf = [0u8; 4];
    shared_text(mark.encode_utf8(&mut buf))
}

/// 曲目行展示数据：文本用 SharedString，渲染时只做廉价 clone，
/// 不缓存翻译后的 fallback 文案。
#[derive(Clone)]
pub(super) struct SongRowView {
    pub key: SharedString,
    pub title: SharedString,
    pub artist: SharedString,
    pub artist_id: Option<u64>,
    pub album: SharedString,
    pub duration: SharedString,
    pub thumbnail_url: Option<SharedString>,
    pub mark: SharedString,
    pub color: Hsla,
}

/// 按列表前缀 + 曲目 ID 复用展示数据；上限 2048，超出后清空重建。
#[derive(Default)]
pub(super) struct SongRowCache {
    entries: RefCell<HashMap<(&'static str, u64), SongRowView>>,
}

fn song_row_view(prefix: &'static str, song: &Song) -> SongRowView {
    let id = song.id();
    SongRowView {
        key: format!("{prefix}-{id}").into(),
        title: song.title().into(),
        artist: song.artist().into(),
        artist_id: song.artist_id(),
        album: song.album().into(),
        duration: super::state::format_duration(song.duration()).into(),
        thumbnail_url: song
            .cover_url()
            .filter(|url| !url.is_empty())
            .map(super::image_url::row)
            .map(SharedString::from),
        mark: cover_mark(song.title(), '♪'),
        color: cover_color(id),
    }
}

impl SongRowCache {
    pub(super) fn get_or_insert(&self, prefix: &'static str, song: &Song) -> SongRowView {
        let key = (prefix, song.id());
        {
            let entries = self.entries.borrow();
            if let Some(view) = entries.get(&key) {
                // 命中即返回 clone，借用不跨越 UI 回调。
                return view.clone();
            }
        }
        let mut entries = self.entries.borrow_mut();
        if entries.len() >= MAX_SONG_ROWS {
            // 到上限直接重建，省去逐条淘汰的状态。
            entries.clear();
        }
        let view = song_row_view(prefix, song);
        entries.insert(key, view.clone());
        view
    }

    pub(super) fn clear(&self) {
        self.entries.borrow_mut().clear();
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn song(id: u64, title: &str) -> Song {
        Song::new(id, title, "artist", Duration::from_secs(75))
    }

    fn bgra(width: usize, height: usize, pixel: impl Fn(usize, usize) -> [u8; 4]) -> Vec<u8> {
        let mut data = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                data.extend(pixel(x, y));
            }
        }
        data
    }

    #[test]
    fn dominant_color_prefers_saturated_subject_over_gray_background() {
        // 灰底占绝大多数，但小面积纯红仍应是主色。
        let data = bgra(32, 32, |x, y| {
            if x < 8 && y < 8 {
                [30, 30, 220, 255]
            } else {
                [128, 128, 128, 255]
            }
        });
        let color = dominant_bgra(&data, 32, 32).expect("红色主体应产生主色");
        assert!(color.h < 0.02 || color.h > 0.98, "hue: {}", color.h);
        assert!(color.s >= 0.5, "saturation: {}", color.s);
    }

    #[test]
    fn grayscale_cover_has_no_tint() {
        let data = bgra(16, 16, |_, _| [128, 128, 128, 255]);
        assert!(dominant_bgra(&data, 16, 16).is_none());
    }

    #[test]
    fn transparent_pixels_are_ignored() {
        let data = bgra(8, 8, |x, y| {
            if x == 0 && y == 0 {
                [220, 30, 30, 255]
            } else {
                [220, 30, 30, 0]
            }
        });
        let color = dominant_bgra(&data, 8, 8).expect("不透明蓝色像素应被采样");
        assert!((color.h - 2.0 / 3.0).abs() < 0.02, "hue: {}", color.h);
    }

    #[test]
    fn immersive_tint_follows_theme_and_cover() {
        // 默认背景（无封面）与主题基础色一致。
        assert_eq!(immersive_tint(None), metrics::immersive_background());

        let cover = Hsla {
            h: 0.58,
            s: 0.8,
            l: 0.5,
            a: 1.0,
        };
        crate::metrics::set_dark(true);
        let dark = immersive_tint(Some(cover));
        crate::metrics::set_dark(false);
        let light = immersive_tint(Some(cover));

        // 暗色主题更深，亮色主题抬高一档；高饱和封面在两档下都可能被收敛。
        assert!(dark.l < light.l, "dark: {dark:?}, light: {light:?}");
        assert!(dark.l < 0.2 && light.l > 0.15);
        assert!(dark.s > 0.0 && light.s > 0.0);
    }

    #[test]
    fn cover_mark_skips_whitespace_and_falls_back() {
        assert_eq!(cover_mark("  hello", '♪'), SharedString::from("H"));
        assert_eq!(cover_mark("   ", '♪'), SharedString::from("♪"));
        assert_eq!(cover_mark("", '♪'), SharedString::from("♪"));
    }

    #[test]
    fn hit_returns_cached_view_without_growing() {
        let cache = SongRowCache::default();
        let song = song(7, "  hello");
        let first = cache.get_or_insert("home", &song);
        let second = cache.get_or_insert("home", &song);
        assert_eq!(first.mark, SharedString::from("H"));
        assert_eq!(first.duration, SharedString::from("01:15"));
        assert_eq!(second.title, first.title);
        assert_eq!(second.mark, first.mark);
        assert_eq!(cache.entries.borrow().len(), 1);
    }

    #[test]
    fn same_id_with_different_prefix_is_isolated() {
        let cache = SongRowCache::default();
        let song = song(9, "song");
        let a = cache.get_or_insert("home-recent", &song);
        let b = cache.get_or_insert("queue", &song);
        assert_eq!(a.key, SharedString::from("home-recent-9"));
        assert_eq!(b.key, SharedString::from("queue-9"));
        assert_eq!(cache.entries.borrow().len(), 2);
        assert!(cache.entries.borrow().contains_key(&("home-recent", 9)));
        assert!(cache.entries.borrow().contains_key(&("queue", 9)));
    }

    #[test]
    fn overflow_clears_and_rebuilds() {
        let cache = SongRowCache::default();
        for id in 0..MAX_SONG_ROWS as u64 {
            cache.get_or_insert("bulk", &song(id, "song"));
        }
        assert_eq!(cache.entries.borrow().len(), MAX_SONG_ROWS);
        let fresh = cache.get_or_insert("bulk", &song(MAX_SONG_ROWS as u64, "fresh"));
        assert_eq!(cache.entries.borrow().len(), 1);
        assert_eq!(fresh.title, SharedString::from("fresh"));
        assert!(!cache.entries.borrow().contains_key(&("bulk", 0)));
    }

    #[test]
    fn shared_text_reuses_identical_text_handle() {
        let text = "a-long-repeated-song-title-that-uses-shared-storage";
        let first = shared_text(text);
        let second = shared_text(text);
        assert_eq!(first, second);
        assert_eq!(first.as_ref(), text);
        let other = shared_text("a-different-long-song-title-for-cache-miss");
        assert_ne!(first, other);
        assert_eq!(shared_text(""), "");
    }

    #[test]
    fn clear_invalidates_entries() {
        let cache = SongRowCache::default();
        let old = cache.get_or_insert("songs", &song(3, "before"));
        assert_eq!(old.title, SharedString::from("before"));
        cache.clear();
        assert!(cache.entries.borrow().is_empty());
        let new = cache.get_or_insert("songs", &song(3, "after"));
        assert_eq!(new.title, SharedString::from("after"));
        assert_eq!(cache.entries.borrow().len(), 1);
    }
}
