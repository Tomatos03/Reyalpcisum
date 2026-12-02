//! 按显示尺寸向网易云 CDN 请求封面/头像缩略图。
//!
//! 接口返回的封面常见为 1500×1500，而 UI 最大只显示约 220px；直接按源图
//! 解码会占 8.5 MiB/张，并很快撑爆有界图片缓存的字节预算。`?param=WxH`
//! 让服务端返回刚好够显示的版本，画质在 2× 像素密度下基本无损。

const AVATAR_PX: u32 = 160;
const ROW_PX: u32 = 120;
const CARD_PX: u32 = 240;
const HERO_PX: u32 = 500;
const BACKDROP_PX: u32 = 1000;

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

/// 专辑/歌单详情与沉浸式播放页的大图（最大约 220–500px）。
pub(crate) fn hero(url: impl AsRef<str>) -> String {
    thumbnail(url, HERO_PX)
}

/// 整卡背景/横幅底图：铺满约 980px 宽的内容区，按 2× 密度预留尺寸。
pub(crate) fn backdrop(url: impl AsRef<str>) -> String {
    thumbnail(url, BACKDROP_PX)
}

/// 给网易云图片 URL 设置 `param=px x px`；其它来源保持原样。
pub(crate) fn thumbnail(url: impl AsRef<str>, px: u32) -> String {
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
    pairs.push(format!("param={px}y{px}"));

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
        assert_eq!(card(COVER), format!("{COVER}?param=240y240"));
        assert_eq!(hero(COVER), format!("{COVER}?param=500y500"));
        assert_eq!(backdrop(COVER), format!("{COVER}?param=1000y1000"));
    }
}
