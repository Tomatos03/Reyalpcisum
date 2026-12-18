//! 封面卡片：方形封面 + 按布局声明的标题/副标题行数，对齐参考稿的专辑/歌单网格。
//!
//! 卡片本身不铺底色、不加内边距；悬停只在封面右下角浮现真实可用的「打开」提示。
//! 组件不依赖 `AppShell`，跳转回调由调用方用 `cx.listener` 预绑定。

use rust_i18n::t;

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::base::StyledExt as _;
use gpui::component::tooltip::Tooltip;
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    canvas, div, img, linear_color_stop, linear_gradient, point, relative, AnyElement, App, Bounds,
    BoxShadow, ClickEvent, Context, ElementId, Entity, FontWeight, InteractiveElement as _,
    IntoElement, MouseButton, ObjectFit, ParentElement as _, Path, PathBuilder, Pixels, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};
use reyalpcisum_core::library::model::Song;
use reyalpcisum_core::service::catalog::{CatalogAlbum, CatalogPlaylist};

use crate::image_cache::BoundedImageCache;
use crate::presentation::{cover_color, cover_mark};
use crate::state::{ArtistRef, CollectionRef, View};
use crate::AppShell;

use super::super::format::format_count;
use super::super::metrics as m;
use super::hover::{page_hover, page_hover_t};
use gpui::px;

/// 封面文字块的排版 token（逻辑像素）：卡片渲染与网格行高共用。
const COVER_TEXT_PADDING_TOP: f32 = 10.0;
const COVER_TEXT_SIDE_PADDING: f32 = 2.0;
const COVER_TITLE_TEXT_SIZE: f32 = 12.0;
const COVER_DETAIL_TEXT_SIZE: f32 = 10.0;
const COVER_DETAIL_GAP: f32 = 4.0;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// 右下角播放徽标直径占方形封面边长的比例。
const COVER_PLAY_BADGE_RATIO: f32 = 0.20;
/// 播放/暂停图形在徽标内所占比例，徽标放大时图形同步缩放。
const COVER_PLAY_GLYPH_RATIO: f32 = 0.38;
/// 徽标到封面右边、底边的距离（逻辑像素）。
const COVER_PLAY_BADGE_INSET: f32 = 16.0;

/// 卡片 hover key 每帧复用：同一 `(prefix, id)` 只格式化一次。
const COVER_KEY_CACHE_LIMIT: usize = 1024;
thread_local! {
    static COVER_KEYS: RefCell<HashMap<(&'static str, u64), SharedString>> =
        RefCell::new(HashMap::new());
}

fn cover_key(prefix: &'static str, id: u64) -> SharedString {
    COVER_KEYS.with(|cache| {
        if let Some(key) = cache.borrow().get(&(prefix, id)) {
            return key.clone();
        }
        let key: SharedString = format!("{prefix}-{id}").into();
        let mut cache = cache.borrow_mut();
        if cache.len() >= COVER_KEY_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert((prefix, id), key.clone());
        key
    })
}

/// 封面文字布局：标题与详情各自声明的行数。
///
/// 行数是高度契约的唯一来源：卡片按它渲染，网格按同一个布局算行高，
/// 两边不再各自写死一个像素高度。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CoverTextLayout {
    pub title_lines: usize,
    pub detail_lines: usize,
}

impl CoverTextLayout {
    pub(crate) const fn album() -> Self {
        Self {
            title_lines: 1,
            detail_lines: 1,
        }
    }

    pub(crate) const fn playlist() -> Self {
        Self {
            title_lines: 1,
            detail_lines: 0,
        }
    }

    pub(crate) const fn song() -> Self {
        Self {
            title_lines: 1,
            detail_lines: 1,
        }
    }

    /// 文字块实际高度：与渲染使用同一组固定逻辑像素 token。
    pub(crate) fn height(self) -> Pixels {
        let title = m::line_px(COVER_TITLE_TEXT_SIZE) * self.title_lines as f32;
        let detail = if self.detail_lines > 0 {
            px(COVER_DETAIL_GAP) + m::line_px(COVER_DETAIL_TEXT_SIZE) * self.detail_lines as f32
        } else {
            px(0.0)
        };
        px(COVER_TEXT_PADDING_TOP) + title + detail
    }
}

/// 显式换行转成空格：单行用 `truncate`，多行用 `line_clamp`，
/// 但 `line_clamp` 不跨 `\n` 计数，先清理才能保证不超过声明行数。
/// 没有换行时直接复用原来的 `SharedString`，避免逐帧复制卡片文字。
fn card_text(text: &SharedString) -> SharedString {
    if text.contains('\n') || text.contains('\r') {
        text.replace(['\n', '\r'], " ").into()
    } else {
        text.clone()
    }
}

/// 封面卡片组件：`RenderOnce` 在真正绘制时才拿到 `Window`，
/// 240ms 的悬停过渡才能交给 `transition` 逐帧求值。
#[derive(IntoElement)]
struct CoverCard {
    id: u64,
    name: SharedString,
    detail: SharedString,
    cover_url: SharedString,
    fallback: char,
    cover_meta: Option<SharedString>,
    glyph_size: f32,
    prefix: &'static str,
    max_width: f32,
    text_layout: CoverTextLayout,
    images: Entity<BoundedImageCache>,
    playing: bool,
    keep_badge_visible: bool,
    on_click: Option<ClickHandler>,
    on_play_click: Option<ClickHandler>,
    on_detail_click: Option<ClickHandler>,
}

impl CoverCard {
    #[allow(clippy::too_many_arguments)]
    fn new(
        id: u64,
        name: SharedString,
        detail: SharedString,
        cover_url: SharedString,
        fallback: char,
        cover_meta: Option<SharedString>,
        glyph_size: f32,
        prefix: &'static str,
        max_width: f32,
        text_layout: CoverTextLayout,
        images: Entity<BoundedImageCache>,
    ) -> Self {
        Self {
            id,
            name,
            detail,
            cover_url,
            fallback,
            cover_meta,
            glyph_size,
            prefix,
            max_width,
            text_layout,
            images,
            playing: false,
            keep_badge_visible: false,
            on_click: None,
            on_play_click: None,
            on_detail_click: None,
        }
    }

    /// 当前集合是否正在播放，用于把右下角徽标切换成暂停图标。
    fn playing(mut self, playing: bool) -> Self {
        self.playing = playing;
        self
    }

    /// 正在播放时让右下角徽标无需悬停也保持可见（仅专辑页网格开启）。
    fn keep_playing_badge_visible(mut self, keep: bool) -> Self {
        self.keep_badge_visible = keep;
        self
    }

    /// 保留调用方原有的 `.on_click(cx.listener(...))` 写法。
    fn on_click(mut self, listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(listener));
        self
    }

    /// 右下角播放徽标自己的点击回调；它在卡片导航之前消费事件。
    fn on_play_click(
        mut self,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_play_click = Some(Box::new(listener));
        self
    }

    /// 副标题自己的点击回调；用于专辑/歌曲卡片上的作者链接。
    fn on_detail_click(
        mut self,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_detail_click = Some(Box::new(listener));
        self
    }
}

impl RenderOnce for CoverCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let CoverCard {
            id,
            name,
            detail,
            cover_url,
            fallback,
            cover_meta,
            glyph_size,
            prefix,
            max_width,
            text_layout,
            images,
            playing,
            keep_badge_visible,
            on_click,
            on_play_click,
            on_detail_click,
        } = self;

        let key = cover_key(prefix, id);
        let t = page_hover_t(&key, window, cx, 240);
        let clickable = on_click.is_some();
        let mark = cover_mark(name.as_ref(), fallback);
        let color = cover_color(id);

        let placeholder = {
            let mark = mark.clone();
            move || {
                div()
                    .w_full()
                    .h_full()
                    .p(px(14.0))
                    .text_size(m::text_px(glyph_size))
                    .font_weight(FontWeight(600.0))
                    .text_color(m::cover_white())
                    .child(mark.clone())
                    .into_any_element()
            }
        };
        // 圆角直接落在图片/占位块自身：GPUI 在 `paint_image` 里按同一组
        // corner_radii 一次裁好，不会再和外层容器各裁一次而叠出白边。
        let media: AnyElement = match cover_url.as_ref() {
            "" => div()
                .w_full()
                .h_full()
                .rounded(m::radius_md())
                .bg(color)
                .child(placeholder())
                .into_any_element(),
            url => img(crate::image_url::card_shared(url))
                .image_cache(&images)
                .id(ElementId::NamedInteger(prefix.into(), id))
                .w_full()
                .h_full()
                .rounded(m::radius_md())
                .object_fit(ObjectFit::Cover)
                .with_loading(move || {
                    div()
                        .w_full()
                        .h_full()
                        .rounded(m::radius_md())
                        .bg(color)
                        .into_any_element()
                })
                .with_fallback({
                    let fallback = placeholder;
                    move || {
                        div()
                            .w_full()
                            .h_full()
                            .rounded(m::radius_md())
                            .bg(color)
                            .child(fallback())
                            .into_any_element()
                    }
                })
                .into_any_element(),
        };

        let mut cover = div()
            .relative()
            .w_full()
            .aspect_ratio(1.0)
            .flex_shrink_0()
            // 容器只负责承托阴影的形状，不铺底色、不做二次裁剪。
            .rounded(m::radius_md())
            .shadow(vec![
                BoxShadow::new(px(0.0), px(2.0), m::alpha(0x00000010)).blur_radius(px(8.0))
            ])
            .child(media);
        if cover_meta.is_some() {
            // 底部压暗：无论封面多亮，左下角的白字都保持足够的明暗对比。
            cover = cover.child(
                div()
                    .absolute()
                    .left(px(0.0))
                    .right(px(0.0))
                    .bottom(px(0.0))
                    .h(relative(0.45))
                    // 只压暗封面底部两个圆角以内的区域，避免露出方形暗角。
                    .rounded_bl(m::radius_md())
                    .rounded_br(m::radius_md())
                    .bg(linear_gradient(
                        180.0,
                        linear_color_stop(m::alpha(0x00000000), 0.0),
                        linear_color_stop(m::alpha(0x000000B8), 1.0),
                    )),
            );
        }
        if let Some(meta) = cover_meta {
            cover = cover.child(
                div()
                    .absolute()
                    .left(px(14.0))
                    .bottom(px(14.0))
                    .child(cover_meta_text(meta)),
            );
        }
        let badge_pinned = playing && keep_badge_visible;
        let badge_opacity = if badge_pinned { 1.0 } else { t };
        let play_label: SharedString = if playing {
            t!("player.pause").to_string().into()
        } else {
            t!("player.play").to_string().into()
        };
        let mut badge = div()
            .id(ElementId::Name(format!("{prefix}-play-{id}").into()))
            .absolute()
            .right(px(COVER_PLAY_BADGE_INSET))
            .bottom(px(COVER_PLAY_BADGE_INSET))
            .w(relative(COVER_PLAY_BADGE_RATIO))
            .h(relative(COVER_PLAY_BADGE_RATIO))
            .rounded_full()
            .bg(m::cover_white())
            .flex()
            .items_center()
            .justify_center()
            .opacity(badge_opacity)
            .aria_label(play_label.clone())
            // 图标集里的 `Play` 是 2px 描边轮廓，缩到 13px 只剩细线；
            // 这里直接画填充三角/暂停条，保证一眼能读成播放状态。
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let color = m::color(0x1D1D1F);
                        if playing {
                            window.paint_path(pause_glyph_path(bounds), color);
                        } else {
                            window.paint_path(play_glyph_path(bounds), color);
                        }
                    },
                )
                .w(relative(COVER_PLAY_GLYPH_RATIO))
                .h(relative(COVER_PLAY_GLYPH_RATIO)),
            );
        // 只在徽标可见时挂监听：完全透明时不插入 hitbox，点击会落回卡片
        // 打开详情页，而不是被不可见按钮吞掉。
        if badge_pinned || t > 0.0 {
            if let Some(on_play_click) = on_play_click {
                let tooltip = play_label;
                badge = badge
                    .cursor_pointer()
                    .active(|style| style.opacity(0.88))
                    .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |event, window, cx| {
                        cx.stop_propagation();
                        on_play_click(event, window, cx);
                    });
            }
        }
        cover = cover.child(badge);

        // 文字区不再写固定高度：内容自然撑高，实际高度必须与
        // `CoverTextLayout::height()` 使用同一组行数、行高与间距 token。
        let mut copy = div()
            .pt(px(COVER_TEXT_PADDING_TOP))
            .px(px(COVER_TEXT_SIDE_PADDING))
            .v_flex()
            .items_start();
        if text_layout.title_lines > 0 {
            let title = div()
                .w_full()
                .line_height(m::line_px(COVER_TITLE_TEXT_SIZE))
                .text_size(m::text_px(COVER_TITLE_TEXT_SIZE))
                .font_weight(FontWeight(600.0))
                .text_color(cx.theme().foreground);
            let title = if text_layout.title_lines == 1 {
                title.truncate()
            } else {
                title.line_clamp(text_layout.title_lines).text_ellipsis()
            };
            copy = copy.child(title.child(card_text(&name)));
        }
        if text_layout.detail_lines > 0 && !detail.is_empty() {
            let detail_text = card_text(&detail);
            let detail_row = div()
                .mt(px(COVER_DETAIL_GAP))
                .line_height(m::line_px(COVER_DETAIL_TEXT_SIZE))
                .text_size(m::text_px(COVER_DETAIL_TEXT_SIZE))
                .text_color(cx.theme().muted_foreground);
            let detail_row = if text_layout.detail_lines == 1 {
                detail_row.truncate()
            } else {
                detail_row
                    .line_clamp(text_layout.detail_lines)
                    .text_ellipsis()
            };
            let detail_row: AnyElement = match on_detail_click {
                Some(on_detail_click) => detail_row
                    .id(ElementId::Name(format!("{prefix}-artist-{id}").into()))
                    .max_w_full()
                    .cursor_pointer()
                    .hover(|style| style.text_color(m::blue()))
                    .active(|style| style.opacity(0.7))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |event, window, cx| {
                        cx.stop_propagation();
                        on_detail_click(event, window, cx);
                    })
                    .child(detail_text)
                    .into_any_element(),
                None => detail_row.w_full().child(detail_text).into_any_element(),
            };
            copy = copy.child(detail_row);
        }

        let mut card = div()
            .id(ElementId::NamedInteger(prefix.into(), id))
            .flex_1()
            .min_w_0()
            .max_w(px(max_width))
            .v_flex()
            .when(clickable, |el| {
                el.cursor_pointer()
                    // 与项目其它控件一致：按下时轻微回落，抬手恢复。
                    .active(|style| style.opacity(0.92))
            })
            .on_hover(page_hover(&key))
            .child(cover)
            .child(copy);
        if let Some(on_click) = on_click {
            card = card.on_click(on_click);
        }
        card.into_any_element()
    }
}

/// 封面左下角文字：白色前景加两层向下偏移的深色副本，模拟柔和投影。
///
/// 当前 GPUI 版本没有原生 text-shadow；绝对定位的副本不参与布局，
/// 因此不会改变卡片高度，也不会影响右侧播放按钮的位置。
fn cover_meta_text(meta: SharedString) -> AnyElement {
    div()
        .relative()
        .text_size(m::text_px(9.0))
        .child(
            div()
                .absolute()
                .left(px(0.0))
                .top(px(2.0))
                .whitespace_nowrap()
                .text_size(m::text_px(9.0))
                .text_color(m::alpha(0x0000001F))
                .child(meta.clone()),
        )
        .child(
            div()
                .absolute()
                .left(px(0.0))
                .top(px(1.0))
                .whitespace_nowrap()
                .text_size(m::text_px(9.0))
                .text_color(m::alpha(0x0000004D))
                .child(meta.clone()),
        )
        .child(
            div()
                .relative()
                .whitespace_nowrap()
                .text_size(m::text_px(9.0))
                .text_color(m::cover_white())
                .child(meta),
        )
        .into_any_element()
}

/// 右下角按钮里的填充播放三角。
///
/// 三角顶端与底端各留一点余量，并按视觉重心整体向右偏移，
/// 避免在圆里显得偏左。`bounds` 已是实际像素，这里直接用 `gpui::px`。
fn play_glyph_path(bounds: Bounds<Pixels>) -> Path {
    let px = gpui::px;
    let left = bounds.left().as_f32();
    let top = bounds.top().as_f32();
    let width = bounds.size.width.as_f32();
    let height = bounds.size.height.as_f32();
    let x_back = left + width * 0.30;
    let x_tip = left + width * 0.78;
    let y_top = top + height * 0.12;
    let y_middle = top + height * 0.5;
    let y_bottom = top + height * 0.88;

    let mut path = PathBuilder::fill();
    path.move_to(point(px(x_back), px(y_top)));
    path.line_to(point(px(x_tip), px(y_middle)));
    path.line_to(point(px(x_back), px(y_bottom)));
    path.close();
    path.build().expect("play glyph path is valid")
}

/// 右下角按钮里的暂停图标：两条等宽圆角竖条，与播放三角共用 13×13 画布。
fn pause_glyph_path(bounds: Bounds<Pixels>) -> Path {
    let left = bounds.left().as_f32();
    let top = bounds.top().as_f32();
    let width = bounds.size.width.as_f32();
    let height = bounds.size.height.as_f32();
    let bar_width = width * (3.0 / 13.0);
    let bar_height = height * (10.0 / 13.0);
    let gap = width * (4.0 / 13.0);
    let x = left + (width - (bar_width * 2.0 + gap)) * 0.5;
    let y = top + (height - bar_height) * 0.5;
    let radius = bar_width * 0.5;

    let mut path = PathBuilder::fill();
    push_rounded_bar(&mut path, x, y, bar_width, bar_height, radius);
    push_rounded_bar(
        &mut path,
        x + bar_width + gap,
        y,
        bar_width,
        bar_height,
        radius,
    );
    path.build().expect("pause glyph path is valid")
}

fn push_rounded_bar(path: &mut PathBuilder, x: f32, y: f32, width: f32, height: f32, radius: f32) {
    let px = gpui::px;
    let r = radius.min(width * 0.5);
    path.move_to(point(px(x + r), px(y)));
    path.line_to(point(px(x + width - r), px(y)));
    path.curve_to(point(px(x + width), px(y + r)), point(px(x + width), px(y)));
    path.line_to(point(px(x + width), px(y + height - r)));
    path.curve_to(
        point(px(x + width - r), px(y + height)),
        point(px(x + width), px(y + height)),
    );
    path.line_to(point(px(x + r), px(y + height)));
    path.curve_to(
        point(px(x), px(y + height - r)),
        point(px(x), px(y + height)),
    );
    path.line_to(point(px(x), px(y + r)));
    path.curve_to(point(px(x + r), px(y)), point(px(x), px(y)));
    path.close();
}

pub(crate) fn content_album_card(
    cx: &mut Context<AppShell>,
    images: &Entity<BoundedImageCache>,
    album: &CatalogAlbum,
    id_prefix: &'static str,
    max_width: f32,
    playing: bool,
    keep_badge_visible: bool,
) -> impl IntoElement {
    let name = album.name.clone();
    let cover_url = album.cover_url.clone();
    let click_name = name.clone();
    let click_cover_url = cover_url.clone();
    let id = album.id;
    let detail = if album.artist.is_empty() {
        t!("common.unknown_artist").to_string()
    } else {
        album.artist.clone()
    };
    let count: Option<SharedString> = (album.track_count > 0).then(|| {
        SharedString::from(
            t!(
                "common.count_songs",
                count = format_count(album.track_count)
            )
            .to_string(),
        )
    });
    let mut card = CoverCard::new(
        album.id,
        name.clone().into(),
        detail.into(),
        cover_url.clone().into(),
        '♪',
        count,
        20.0,
        id_prefix,
        max_width,
        CoverTextLayout::album(),
        images.clone(),
    )
    .playing(playing)
    .keep_playing_badge_visible(keep_badge_visible)
    .on_click(cx.listener(move |this, _, _, cx| {
        this.push_view(
            View::Playlist(CollectionRef::album(
                id,
                click_name.clone(),
                click_cover_url.clone(),
            )),
            cx,
        );
    }))
    .on_play_click(cx.listener(move |this, _, _, cx| {
        this.play_collection_from_card(
            CollectionRef::album(id, name.clone(), cover_url.clone()),
            cx,
        );
        cx.notify();
    }));
    if album.artist_id != 0 && !album.artist.is_empty() {
        let artist_id = album.artist_id;
        let click_artist = album.artist.clone();
        card = card.on_detail_click(cx.listener(move |this, _, _, cx| {
            this.go_to_artist(
                ArtistRef {
                    id: artist_id,
                    name: click_artist.clone(),
                    avatar_url: String::new(),
                },
                cx,
            );
        }));
    }
    card
}

/// 相似歌曲卡片：点击卡片或播放徽标都直接以该歌曲为种子继续播放相似歌曲。
pub(crate) fn content_song_card(
    cx: &mut Context<AppShell>,
    images: &Entity<BoundedImageCache>,
    song: &Song,
    id_prefix: &'static str,
    max_width: f32,
) -> impl IntoElement {
    let id = song.id();
    let detail = if song.artist().is_empty() {
        t!("common.unknown_artist").to_string()
    } else {
        song.artist().to_string()
    };
    let mut card = CoverCard::new(
        id,
        song.title().to_string().into(),
        detail.into(),
        song.cover_url().unwrap_or_default().to_string().into(),
        '♪',
        None,
        20.0,
        id_prefix,
        max_width,
        CoverTextLayout::song(),
        images.clone(),
    )
    .playing(false)
    .on_click(cx.listener(move |this, _, _, cx| {
        this.play_similar_song(id, cx);
        cx.notify();
    }))
    .on_play_click(cx.listener(move |this, _, _, cx| {
        this.play_similar_song(id, cx);
        cx.notify();
    }));
    if let Some(artist_id) = song.artist_id() {
        if !song.artist().is_empty() {
            let click_artist = song.artist().to_string();
            card = card.on_detail_click(cx.listener(move |this, _, _, cx| {
                this.go_to_artist(
                    ArtistRef {
                        id: artist_id,
                        name: click_artist.clone(),
                        avatar_url: String::new(),
                    },
                    cx,
                );
            }));
        }
    }
    card
}

/// 推荐歌单卡片；点击跳转到真实歌单详情。
pub(crate) fn content_playlist_card(
    cx: &mut Context<AppShell>,
    images: &Entity<BoundedImageCache>,
    playlist: &CatalogPlaylist,
    id_prefix: &'static str,
    max_width: f32,
    playing: bool,
) -> impl IntoElement {
    let name = playlist.name.clone();
    let cover_url = playlist.cover_url.clone();
    let click_name = name.clone();
    let click_cover_url = cover_url.clone();
    let id = playlist.id;
    // 0 表示接口未提供曲目数，此时不显示「0 首」，避免误导。
    let cover_meta: Option<SharedString> = (playlist.track_count > 0).then(|| {
        t!(
            "common.count_songs",
            count = format_count(playlist.track_count)
        )
        .to_string()
        .into()
    });
    CoverCard::new(
        playlist.id,
        playlist.name.clone().into(),
        "".into(),
        playlist.cover_url.clone().into(),
        '♫',
        cover_meta,
        28.0,
        id_prefix,
        max_width,
        CoverTextLayout::playlist(),
        images.clone(),
    )
    .playing(playing)
    .on_click(cx.listener(move |this, _, _, cx| {
        this.push_view(
            View::Playlist(CollectionRef::playlist(
                id,
                click_name.clone(),
                click_cover_url.clone(),
            )),
            cx,
        );
    }))
    .on_play_click(cx.listener(move |this, _, _, cx| {
        this.play_collection_from_card(
            CollectionRef::playlist(id, name.clone(), cover_url.clone()),
            cx,
        );
        cx.notify();
    }))
}

#[cfg(test)]
mod tests {
    use super::{
        CoverTextLayout, COVER_DETAIL_GAP, COVER_DETAIL_TEXT_SIZE, COVER_TEXT_PADDING_TOP,
        COVER_TITLE_TEXT_SIZE,
    };
    use crate::metrics as m;
    use gpui::px;

    #[test]
    fn playlist_text_block_is_shorter_than_album() {
        assert!(CoverTextLayout::playlist().height() < CoverTextLayout::album().height());
    }

    #[test]
    fn album_text_height_matches_line_tokens() {
        let expected = px(COVER_TEXT_PADDING_TOP)
            + m::line_px(COVER_TITLE_TEXT_SIZE)
            + px(COVER_DETAIL_GAP)
            + m::line_px(COVER_DETAIL_TEXT_SIZE);
        assert_eq!(CoverTextLayout::album().height(), expected);
    }

    #[test]
    fn three_line_layout_is_taller_than_two_lines() {
        let three_lines = CoverTextLayout {
            title_lines: 1,
            detail_lines: 2,
        };
        assert!(three_lines.height() > CoverTextLayout::album().height());
    }
}
