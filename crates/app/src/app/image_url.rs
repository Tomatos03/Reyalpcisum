//! 按显示尺寸向网易云 CDN 请求封面/头像缩略图。
//!
//! 接口返回的封面常见为 1500×1500，而 UI 最大只显示约 220px；直接按源图
//! 解码会占 8.5 MiB/张，并很快撑爆有界图片缓存的字节预算。`?param=WxH`
//! 让服务端返回刚好够显示的版本，画质在 2× 像素密度下基本无损。

const AVATAR_PX: u32 = 160;
const ROW_PX: u32 = 120;
const CARD_PX: u32 = 200;
const HERO_PX: u32 = 420;
const BACKDROP_PX: u32 = 800;
const MV_COVER_WIDTH: u32 = 480;
const MV_COVER_HEIGHT: u32 = 270;
const MV_HERO_WIDTH: u32 = 960;
const MV_HERO_HEIGHT: u32 = 540;

/// 头像（标题栏 29px、设置页 46px、首页 66px）。
pub(crate) fn avatar(url: impl AsRef<str>) -> String {
    thumbnail(url, AVATAR_PX)
}

/// 歌曲行与播放条封面（约 42–56px）。
pub(crate) fn row(url: impl AsRef<str>) -> String {
    thumbnail(url, ROW_PX)
}

/// 专辑/歌单卡片封面（约 112px 高的卡片）。
pub(crate) fn card(url: impl AsRef<str>) -> String {
    thumbnail(url, CARD_PX)
}

/// 专辑/歌单详情与沉浸式播放页的大图（最大约 220–420px）。
pub(crate) fn hero(url: impl AsRef<str>) -> String {
    thumbnail(url, HERO_PX)
}

/// 整卡背景/横幅底图：铺满约 980px 宽的内容区；800px 在 1x 下足够，
/// 同时显著降低解码与纹理内存。
pub(crate) fn backdrop(url: impl AsRef<str>) -> String {
    thumbnail(url, BACKDROP_PX)
}

/// MV 卡片封面：16:9，约 480×270。
pub(crate) fn mv_cover(url: impl AsRef<str>) -> String {
    thumbnail_size(url, MV_COVER_WIDTH, MV_COVER_HEIGHT)
}

/// MV 播放层加载前的大封面：16:9，约 960×540。
pub(crate) fn mv_hero(url: impl AsRef<str>) -> String {
    thumbnail_size(url, MV_HERO_WIDTH, MV_HERO_HEIGHT)
}

/// 给网易云图片 URL 设置方形 `param=px x px`；其它来源保持原样。
pub(crate) fn thumbnail(url: impl AsRef<str>, px: u32) -> String {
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
    let mut pairs: Vec<String> = Vec::new();
    if !query.is_empty() {
        pairs.extend(
            query
                .split('&')
                .filter(|pair| !pair.is_empty() && !pair.starts_with("param="))
                .map(str::to_owned),
        );
    }
    pairs.push(format!("param={width}y{height}"));

    let mut result = String::with_capacity(
        base.len() + pairs.iter().map(String::len).sum::<usize>() + pairs.len() + 2,
    );
    result.push_str(base);
    result.push('?');
    result.push_str(&pairs.join("&"));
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
    fn tier_helpers_use_display_sizes() {
        assert_eq!(avatar(COVER), format!("{COVER}?param=160y160"));
        assert_eq!(row(COVER), format!("{COVER}?param=120y120"));
        assert_eq!(card(COVER), format!("{COVER}?param=200y200"));
        assert_eq!(hero(COVER), format!("{COVER}?param=420y420"));
        assert_eq!(backdrop(COVER), format!("{COVER}?param=800y800"));
        assert_eq!(mv_cover(COVER), format!("{COVER}?param=480y270"));
        assert_eq!(mv_hero(COVER), format!("{COVER}?param=960y540"));
    }

    #[test]
    fn thumbnail_size_preserves_query_and_fragment() {
        assert_eq!(
            thumbnail_size("https://p2.music.126.net/a.jpg?foo=1#frag", 480, 270),
            "https://p2.music.126.net/a.jpg?foo=1&param=480y270#frag"
        );
    }
}
