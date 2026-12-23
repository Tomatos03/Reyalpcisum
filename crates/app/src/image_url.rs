//! 按显示尺寸向网易云 CDN 请求封面/头像缩略图。
//!
//! 接口返回的封面常见为 1500×1500，而 UI 实际显示尺寸从 22px 的头像到
//! 400px 的沉浸页大图不等；直接按源图解码会占 8.5 MiB/张，并很快撑爆有界
//! 图片缓存的字节预算。`?param=WxH` 让服务端返回刚好够显示的版本，按 2×
//! 像素密度覆盖并留少量余量，控制解码内存与网络流量。

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;
use std::hash::{Hash, Hasher};

use gpui::SharedString;

/// 标题栏头像 29px、歌单创建者 22px；2× 上限 58px。
const AVATAR_TINY_PX: u32 = 64;
/// 设置页头像 46px；2× 上限 92px。
const AVATAR_SMALL_PX: u32 = 96;
/// 首页欢迎区头像 66px；2× 上限 132px。
const AVATAR_MEDIUM_PX: u32 = 144;
/// 搜索资料卡头像 100px，悬停放大 8% 后 108px；2× 上限 216px。
const AVATAR_LARGE_PX: u32 = 224;
/// 个人详情页头像 160px；2× 上限 320px，留少量余量。
const AVATAR_DETAIL_PX: u32 = 336;
/// 歌曲行、播放条、队列行封面：32–49px；2× 上限 98px。
const ROW_PX: u32 = 120;
/// 最近播放概览与队列当前曲目封面：62–76px；2× 上限 152px。
const COVER_MEDIUM_PX: u32 = 160;
/// 封面网格卡片：最大约 270px；320px 控制解码内存，避免网格页常驻大量 2× 大图。
const CARD_PX: u32 = 320;
/// 专辑/歌单/艺人详情封面：最大 248px；2× 上限 496px。
const DETAIL_COVER_PX: u32 = 512;
/// 沉浸式播放页大图：最大 400px；640px 在清晰度与单张大图内存间取平衡。
const HERO_PX: u32 = 640;
/// 发现页 Hero 背景图：横卡铺满宽约 2080px，按约 3.64:1 宽高比请求 1200×330，
/// 避免方形 1200×1200 解码与解码缓存、GPUI atlas 纹理占用。
const BACKDROP_WIDTH: u32 = 1200;
const BACKDROP_HEIGHT: u32 = 330;
/// MV 卡片封面：16:9，最大约 330px；600×338 兼顾清晰度与解码内存。
const MV_COVER_WIDTH: u32 = 600;
const MV_COVER_HEIGHT: u32 = 338;
/// MV 播放层加载前的大封面：960×540（16:9），作为视频帧出现前的过渡底图控制内存。
const MV_HERO_WIDTH: u32 = 960;
const MV_HERO_HEIGHT: u32 = 540;

/// 各尺寸缩略图 URL 的 UI 线程有界缓存。
///
/// 键先按 URL 哈希 + 尺寸定位，再比对原文避免哈希碰撞；命中返回共享句柄，
/// 避免卡片/头像在悬停动画期间逐帧分配字符串。超出上限整批清空。
const SHARED_URL_CACHE_LIMIT: usize = 1024;
type UrlCacheKey = (u64, u32, u32);

thread_local! {
    static SHARED_URLS: RefCell<HashMap<UrlCacheKey, Vec<(SharedString, SharedString)>>> =
        RefCell::new(HashMap::new());
}

/// 返回带尺寸参数的缩略图 URL（UI 线程缓存，命中时仅克隆 `SharedString`）。
pub(crate) fn shared_thumbnail_size(url: &str, width: u32, height: u32) -> SharedString {
    if url.is_empty() {
        return SharedString::new_static("");
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut hasher);
    let key = (hasher.finish(), width, height);
    SHARED_URLS.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(entries) = cache.get(&key) {
            if let Some((_, value)) = entries.iter().find(|(stored, _)| stored.as_ref() == url) {
                return value.clone();
            }
        }
        let value: SharedString = thumbnail_size(url, width, height).into();
        if cache.len() >= SHARED_URL_CACHE_LIMIT {
            cache.clear();
        }
        cache
            .entry(key)
            .or_default()
            .push((SharedString::from(url), value.clone()));
        value
    })
}

/// 卡片缩略图 URL（带 UI 线程缓存）。
pub(crate) fn card_shared(url: &str) -> SharedString {
    shared_thumbnail_size(url, CARD_PX, CARD_PX)
}

/// 标题栏与歌单创建者小头像（22–29px）。
pub(crate) fn avatar_tiny(url: impl AsRef<str>) -> SharedString {
    shared_thumbnail_size(url.as_ref(), AVATAR_TINY_PX, AVATAR_TINY_PX)
}

/// 设置页头像（46px）。
pub(crate) fn avatar_small(url: impl AsRef<str>) -> SharedString {
    shared_thumbnail_size(url.as_ref(), AVATAR_SMALL_PX, AVATAR_SMALL_PX)
}

/// 首页欢迎区头像（66px）。
pub(crate) fn avatar_medium(url: impl AsRef<str>) -> SharedString {
    shared_thumbnail_size(url.as_ref(), AVATAR_MEDIUM_PX, AVATAR_MEDIUM_PX)
}

/// 搜索资料卡头像（100px，悬停放大后 108px）。
pub(crate) fn avatar_large(url: impl AsRef<str>) -> SharedString {
    shared_thumbnail_size(url.as_ref(), AVATAR_LARGE_PX, AVATAR_LARGE_PX)
}

/// 个人详情页头像（160px）。
pub(crate) fn avatar_detail(url: impl AsRef<str>) -> SharedString {
    shared_thumbnail_size(url.as_ref(), AVATAR_DETAIL_PX, AVATAR_DETAIL_PX)
}

/// 歌曲行、播放条与队列行封面（32–49px）。
pub(crate) fn row(url: impl AsRef<str>) -> SharedString {
    shared_thumbnail_size(url.as_ref(), ROW_PX, ROW_PX)
}

/// 最近播放概览与队列当前曲目封面（62–76px）。
pub(crate) fn cover_medium(url: impl AsRef<str>) -> SharedString {
    shared_thumbnail_size(url.as_ref(), COVER_MEDIUM_PX, COVER_MEDIUM_PX)
}

/// 专辑/歌单网格卡片封面（最大约 299px）。
pub(crate) fn card(url: impl AsRef<str>) -> SharedString {
    shared_thumbnail_size(url.as_ref(), CARD_PX, CARD_PX)
}

/// 专辑/歌单/艺人详情封面（最大约 248px）。
pub(crate) fn detail_cover(url: impl AsRef<str>) -> SharedString {
    shared_thumbnail_size(url.as_ref(), DETAIL_COVER_PX, DETAIL_COVER_PX)
}

/// 沉浸式播放页大图（最大约 400px）。
pub(crate) fn hero(url: impl AsRef<str>) -> SharedString {
    shared_thumbnail_size(url.as_ref(), HERO_PX, HERO_PX)
}

/// 发现页 Hero 背景图：按 Hero 宽高比请求 1200×330，降低解码缓存与 atlas 纹理占用。
pub(crate) fn backdrop(url: impl AsRef<str>) -> SharedString {
    shared_thumbnail_size(url.as_ref(), BACKDROP_WIDTH, BACKDROP_HEIGHT)
}

/// MV 卡片封面：16:9，约 600×338。
pub(crate) fn mv_cover(url: impl AsRef<str>) -> SharedString {
    shared_thumbnail_size(url.as_ref(), MV_COVER_WIDTH, MV_COVER_HEIGHT)
}

/// MV 播放层加载前的大封面：16:9，约 960×540。
pub(crate) fn mv_hero(url: impl AsRef<str>) -> SharedString {
    shared_thumbnail_size(url.as_ref(), MV_HERO_WIDTH, MV_HERO_HEIGHT)
}

/// 给网易云图片 URL 设置方形 `param=px x px`；其它来源保持原样。
#[cfg(test)]
fn thumbnail(url: impl AsRef<str>, px: u32) -> String {
    thumbnail_size(url, px, px)
}

/// 给网易云图片 URL 设置非方形 `param=width x height`；其它来源保持原样。
pub(crate) fn thumbnail_size(url: impl AsRef<str>, width: u32, height: u32) -> String {
    let url = url.as_ref();
    if url.is_empty() || !is_netease_image(url) {
        return url.to_owned();
    }

    let (path, fragment) = url.split_once('#').unwrap_or((url, ""));
    let (base, query) = path.split_once('?').unwrap_or((path, ""));

    // 一次预留足够容量：base + "?" + 保留 query 及分隔符 + "param=WxH" + fragment。
    // `param=` 前缀 6 字节，两个 u32 最多各 10 位，再加分隔 `y`。
    const PARAM_RESERVE: usize = 6 + 10 + 1 + 10;
    let mut result = String::with_capacity(
        base.len()
            + 1
            + query.len()
            + 1
            + PARAM_RESERVE
            + if fragment.is_empty() {
                0
            } else {
                1 + fragment.len()
            },
    );
    result.push_str(base);
    result.push('?');
    let mut kept_any = false;
    if !query.is_empty() {
        for pair in query.split('&') {
            if pair.is_empty() || pair.starts_with("param=") {
                continue;
            }
            if kept_any {
                result.push('&');
            }
            result.push_str(pair);
            kept_any = true;
        }
    }
    if kept_any {
        result.push('&');
    }
    let _ = write!(&mut result, "param={width}y{height}");
    if !fragment.is_empty() {
        result.push('#');
        result.push_str(fragment);
    }
    result
}

fn is_netease_image(url: &str) -> bool {
    let Some(after_scheme) = url.split_once("://").map(|(_, rest)| rest) else {
        return false;
    };
    let authority = after_scheme
        .split(|c| c == '/' || c == '?' || c == '#')
        .next()
        .unwrap_or_default();
    authority == "music.126.net" || authority.ends_with(".music.126.net")
}

#[cfg(test)]
mod tests {
    use super::*;

    const COVER: &str = "https://p2.music.126.net/uUtQmVnn7JFJAVIE8DTGsw==/109951164802199079.jpg";

    #[test]
    fn appends_param_to_plain_url() {
        assert_eq!(thumbnail(COVER, 240), format!("{COVER}?param=240y240"));
    }

    #[test]
    fn appends_param_after_existing_query() {
        assert_eq!(
            thumbnail("https://p1.music.126.net/a.jpg?foo=1", 120),
            "https://p1.music.126.net/a.jpg?foo=1&param=120y120"
        );
    }

    #[test]
    fn replaces_existing_param() {
        assert_eq!(
            thumbnail("https://p2.music.126.net/a.jpg?param=80y80&x=1", 500),
            "https://p2.music.126.net/a.jpg?x=1&param=500y500"
        );
    }

    #[test]
    fn leaves_empty_and_foreign_urls_untouched() {
        assert_eq!(thumbnail("", 240), "");
        assert_eq!(
            thumbnail("https://example.com/a.jpg", 240),
            "https://example.com/a.jpg"
        );
    }

    #[test]
    fn avatar_tiers_use_display_sizes() {
        assert_eq!(avatar_tiny(COVER), format!("{COVER}?param=64y64"));
        assert_eq!(avatar_small(COVER), format!("{COVER}?param=96y96"));
        assert_eq!(avatar_medium(COVER), format!("{COVER}?param=144y144"));
        assert_eq!(avatar_large(COVER), format!("{COVER}?param=224y224"));
        assert_eq!(avatar_detail(COVER), format!("{COVER}?param=336y336"));
    }

    #[test]
    fn cover_tiers_use_display_sizes() {
        assert_eq!(row(COVER), format!("{COVER}?param=120y120"));
        assert_eq!(cover_medium(COVER), format!("{COVER}?param=160y160"));
        assert_eq!(card(COVER), format!("{COVER}?param=320y320"));
        assert_eq!(detail_cover(COVER), format!("{COVER}?param=512y512"));
        assert_eq!(hero(COVER), format!("{COVER}?param=640y640"));
        assert_eq!(backdrop(COVER), format!("{COVER}?param=1200y330"));
        assert_eq!(mv_cover(COVER), format!("{COVER}?param=600y338"));
        assert_eq!(mv_hero(COVER), format!("{COVER}?param=960y540"));
    }

    #[test]
    fn tier_helpers_keep_foreign_and_empty_urls() {
        assert_eq!(avatar_tiny(""), "");
        assert_eq!(
            avatar_tiny("https://example.com/a.jpg"),
            "https://example.com/a.jpg"
        );
        assert_eq!(
            cover_medium("https://example.com/a.jpg"),
            "https://example.com/a.jpg"
        );
        assert_eq!(
            detail_cover("https://example.com/a.jpg"),
            "https://example.com/a.jpg"
        );
    }

    #[test]
    fn card_shared_matches_card_and_reuses_cache() {
        let first = card_shared(COVER);
        let second = card_shared(COVER);
        assert_eq!(first, second);
        assert_eq!(first.as_ref(), card(COVER).as_ref());
    }

    #[test]
    fn card_shared_keeps_foreign_url_untouched() {
        let url = "https://example.com/cover.jpg?param=80y80";
        assert_eq!(card_shared(url).as_ref(), url);
        assert_eq!(card_shared(url), card_shared(url));
    }

    #[test]
    fn thumbnail_size_preserves_query_and_fragment() {
        assert_eq!(
            thumbnail_size("https://p2.music.126.net/a.jpg?foo=1#frag", 480, 270),
            "https://p2.music.126.net/a.jpg?foo=1&param=480y270#frag"
        );
    }

    #[test]
    fn thumbnail_size_filters_all_params_and_empty_pairs() {
        assert_eq!(
            thumbnail_size(
                "https://p1.music.126.net/a.jpg?param=1y2&&x=1&param=3y4&y=2&#frag",
                120,
                90
            ),
            "https://p1.music.126.net/a.jpg?x=1&y=2&param=120y90#frag"
        );
        assert_eq!(
            thumbnail_size("https://p1.music.126.net/a.jpg?param=1y2&param=3y4", 64, 64),
            "https://p1.music.126.net/a.jpg?param=64y64"
        );
    }

    #[test]
    fn thumbnail_size_handles_empty_query_and_large_dimensions() {
        assert_eq!(
            thumbnail_size("https://p1.music.126.net/a.jpg?", 120, 120),
            "https://p1.music.126.net/a.jpg?param=120y120"
        );
        assert_eq!(
            thumbnail_size("https://p1.music.126.net/a.jpg?&&#", 1200, 330),
            "https://p1.music.126.net/a.jpg?param=1200y330"
        );
    }
}
