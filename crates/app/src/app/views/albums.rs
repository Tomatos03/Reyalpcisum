//! 专辑页与专辑详情页。
//!
//! 列表来自收藏专辑接口（`library_albums`），详情曲目来自 `load_playlist` 的
//! 专辑分支；页面只展示接口能证明的内容，不生成虚构的统计与提示文案。

use rust_i18n::t;

use std::ops::Range;

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::assets::IconName;
use gpui::base::{h_flex, StyledExt as _, VirtualListScrollHandle};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;

use gpui::{
    div, img, AnyElement, Context, ElementId, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ObjectFit, ParentElement as _, Styled as _, StyledImage as _, Window,
};
use reyalpcisum_core::service::catalog::CatalogAlbum;

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::smooth_scroll::SmoothScroll;
use super::super::state::format_duration;
use super::super::AppView;

use super::common::*;
use super::content_widgets::{
    content_album_grid, content_empty_state, content_list_state, content_section_heading,
    virtual_album_grid, windowed_rows, ContentEmpty, ContentSkeleton, VirtualAlbumGrid,
    VirtualAlbumSource, WindowedListSpec,
};

/// 虚拟行高 60px，内部按钮 54px，留出 6px 的条目间隔。
const ALBUM_TRACK_HEIGHT: f32 = 60.0;
const ALBUM_TRACK_BUTTON_HEIGHT: f32 = 54.0;
/// 简介最多显示 4 行，超出部分用省略号收尾并通过按钮查看完整内容。
const DESCRIPTION_MAX_LINES: usize = 4;

/// 专辑详情封面在两种断点下的固定边长（参考稿单位，宽高保持一致）。
/// small 从 112 提升到 200：右侧保留标题/歌手/meta/统计/按钮后还要容纳至少
/// 一行简介，112 在数学上无法装下；200 在约 198 的理论下限上留出取整余量。
const ALBUM_COVER_SIZE: f32 = 220.0;
const ALBUM_COVER_SIZE_SMALL: f32 = 200.0;

/// 右侧信息列的垂直间距（参考稿单位）。除简介外，各区块都保持固定高度，
/// 这些间距为简介让出空间，同时保证标题/元信息/按钮之间的呼吸感。
const HERO_ARTIST_GAP: f32 = 6.0;
const HERO_META_GAP: f32 = 8.0;
const HERO_STATS_GAP: f32 = 8.0;
const HERO_DESCRIPTION_GAP: f32 = 8.0;
const HERO_ACTIONS_GAP: f32 = 10.0;

/// 宽字符（中文等）按 1 em，窄字符按 0.55 em 估算字符宽度。
fn estimated_char_advance(ch: char, font_size: f32) -> f32 {
    if ch == '\n' {
        0.0
    } else if ch.len_utf8() > 1 {
        font_size
    } else {
        font_size * 0.55
    }
}

/// 把简介裁剪到最多 `max_lines` 行，并在末尾补省略号。
///
/// GPUI 的 `line_clamp` 不会跨显式换行符限制总行数，而接口返回的简介经常带
/// `\n`；这里先按估算宽度裁出可显示的文本，再用 `line_clamp` 兜底。
/// 返回值第二项表示文本是否被裁剪。
fn clamp_description(
    text: &str,
    width: f32,
    font_size: f32,
    max_lines: usize,
) -> (String, bool) {
    if text.is_empty() {
        return (String::new(), false);
    }
    if width <= 0.0 || font_size <= 0.0 || max_lines == 0 {
        return (String::new(), true);
    }

    let ellipsis_width = font_size;
    let mut out = String::new();
    let mut lines = 1usize;
    let mut used = 0.0f32;
    let mut chars = text.chars().peekable();

    // 在行尾补省略号；如果当前行已接近满宽，先回退几个字符避免省略号溢出。
    let finish = |out: &mut String, used: &mut f32| {
        while *used + ellipsis_width > width {
            let Some(prev) = out.pop() else {
                break;
            };
            *used -= estimated_char_advance(prev, font_size);
        }
        out.push('…');
        (out.clone(), true)
    };

    while let Some(ch) = chars.next() {
        if ch == '\n' {
            if lines == max_lines {
                if chars.peek().is_some() {
                    return finish(&mut out, &mut used);
                }
                return (out, false);
            }
            out.push('\n');
            lines += 1;
            used = 0.0;
            continue;
        }

        let advance = estimated_char_advance(ch, font_size);
        if used > 0.0 && used + advance > width {
            if lines == max_lines {
                return finish(&mut out, &mut used);
            }
            lines += 1;
            used = 0.0;
        }
        out.push(ch);
        used += advance;
    }

    (out, false)
}

/// `content_list_state` 的 retry 只接受 fn 指针；当前专辑身份已经存在视图状态里。
fn retry_album(this: &mut AppView, cx: &mut Context<AppView>) {
    this.load_playlist(cx);
}

/// 无封面时的字母占位，取名称前两个字母（例如 Blonde → BL.）。
fn album_glyph(name: &str) -> String {
    let initials: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if initials.is_empty() {
        "♪".to_string()
    } else {
        format!("{initials}.")
    }
}

/// 参考资料里的统计数字使用千分位，视图只负责格式化接口返回的整数。
fn format_count(value: u64) -> String {
    let digits = value.to_string();
    let bytes = digits.as_bytes();
    let mut out = String::with_capacity(bytes.len() + bytes.len() / 3);
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 && (bytes.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(*byte as char);
    }
    out
}

/// 详情头部的按钮统一几何与配色：主按钮蓝色，其余中性灰。
fn album_action_button(
    cx: &mut Context<AppView>,
    id: impl Into<ElementId>,
    label: &str,
    primary: bool,
) -> Button {
    let (background, foreground, hover, active) = if primary {
        (
            m::album_primary_button(),
            m::primary_foreground(),
            m::album_primary_button_hover(),
            m::album_primary_button_active(),
        )
    } else {
        (
            m::album_secondary_button(),
            m::mix(m::secondary(), m::muted(), 0.5),
            m::album_secondary_button_hover(),
            m::album_secondary_button_active(),
        )
    };
    let variant = ButtonCustomVariant::new(cx)
        .color(background)
        .foreground(foreground)
        .hover(hover)
        .active(active)
        .shadow(false);
    // ButtonCustomVariant 会把传入颜色与透明色再混 20%，这里用实例样式覆盖，
    // 让按钮组与参考稿的颜色逐像素一致。
    let mut button = Button::new(id)
        .custom(variant)
        .label(label.to_string())
        .h(px(34.0))
        .px(px(12.0))
        .rounded(px(9.0))
        .bg(background)
        .text_color(foreground)
        .text_size(m::text_px(11.0))
        .font_weight(FontWeight(if primary { 600.0 } else { 550.0 }));
    if !primary {
        button = button.border_1().border_color(m::album_secondary_border());
    }
    button
}

/// 头部的一个统计项：图标只作提示，数值保持同一个对齐基线。
fn stat_item(cx: &mut Context<AppView>, icon: IconName, value: u64) -> impl IntoElement {
    h_flex()
        .items_center()
        .gap(px(5.0))
        .child(
            Icon::new(icon)
                .w(px(12.0))
                .h(px(12.0))
                .text_color(cx.theme().muted_foreground),
        )
        .child(
            div()
                .text_size(m::text_px(11.0))
                .line_height(m::line_px(11.0))
                .text_color(cx.theme().muted_foreground)
                .child(format_count(value)),
        )
}

impl AppView {
    pub(super) fn render_albums_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let count = self.library_albums.len();
        let signed_in = self.auth.auth_state.is_signed_in();
        let note = note_text(cx, &t!("common.count_albums", count = count)).into_any_element();

        let grid = virtual_album_grid(
            cx,
            &self.smooth_scroll,
            window,
            VirtualAlbumGrid {
                id: "library-albums-virtual",
                id_prefix: "library-albums",
                source: VirtualAlbumSource::Library,
                columns: layout.album_columns,
                max_width: layout.card_width(),
                scroll: self.scroll.library_album_scroll.clone(),
            },
            self.library_albums.len(),
        );
        let list = if !signed_in {
            // 未登录时不会请求收藏接口，只保留一个可执行的登录入口。
            let sign_in = primary_button(cx, window, "albums-sign-in", &t!("auth.sign_in"))
                .on_click(cx.listener(|this, _, _, cx| this.open_sign_in(cx)));
            content_empty_state(
                cx,
                "◉",
                &t!("albums.sign_in_hint"),
                "",
                Some(sign_in.into_any_element()),
            )
        } else {
            content_list_state(
                cx,
                &self.library_albums_state,
                "",
                ContentEmpty {
                    glyph: "◉",
                    title: &t!("albums.empty_saved"),
                    detail: "",
                    action: None,
                },
                "albums-retry",
                AppView::load_library_albums,
                self.library_albums.is_empty(),
                ContentSkeleton::Grid {
                    cards: 6,
                    columns: layout.album_columns,
                },
                grid,
            )
        };

        div()
            .v_flex()
            .w_full()
            .child(heading(
                cx,
                layout,
                None,
                &t!("nav.albums"),
                None,
                Some(note),
            ))
            .child(list)
    }

    /// 歌单页的专辑分支：独立的详情布局，封面、曲目和关联专辑都来自接口数据。
    pub(super) fn render_album_detail_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
        let id = self.navigation.playlist_id.unwrap_or(0);
        let name = self.navigation.playlist_name.clone();
        let artist = self.album_artist(id, &self.playlist_detail.songs);
        let track_count = self.playlist_detail.song_ids.len();
        let cover_url = Some(self.navigation.playlist_cover.clone())
            .filter(|url| !url.is_empty())
            .or_else(|| {
                self.library_albums
                    .iter()
                    .chain(self.home.albums.iter())
                    .chain(self.discover.albums.iter())
                    .find(|album| album.id == id)
                    .map(|album| album.cover_url.clone())
                    .filter(|url| !url.is_empty())
            })
            .unwrap_or_default();
        let cover_size = if small {
            ALBUM_COVER_SIZE_SMALL
        } else {
            ALBUM_COVER_SIZE
        };
        let glyph = album_glyph(&name);
        let cover: AnyElement = if cover_url.is_empty() {
            symbol_square(cover_size, &glyph).into_any_element()
        } else {
            img(crate::app::image_url::hero(cover_url))
                .image_cache(&self.images)
                .id(("album-detail-cover", id))
                .w(px(cover_size))
                .h(px(cover_size))
                .flex_shrink_0()
                .rounded(px(14.0))
                .object_fit(ObjectFit::Cover)
                .with_fallback(move || symbol_square(cover_size, &glyph).into_any_element())
                .into_any_element()
        };

        let first_id = self
            .playlist_detail
            .song_ids
            .first()
            .copied()
            .or_else(|| self.playlist_detail.songs.first().map(|song| song.id()));
        let play = album_action_button(cx, "album-play", &t!("album.play"), true)
            .icon(Icon::new(IconName::Play).w(px(11.0)).h(px(11.0)))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(song_id) = first_id {
                    this.play_playlist_song(song_id, cx);
                }
                cx.notify();
            }));
        let shuffle = album_action_button(cx, "album-shuffle", &t!("player.shuffle"), false)
            .icon(Icon::new(IconName::Shuffle).w(px(13.0)).h(px(13.0)))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.playlist_detail.songs.is_empty() {
                    return;
                }
                let elapsed = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos();
                let index = (elapsed % this.playlist_detail.songs.len() as u128) as usize;
                let song_id = this.playlist_detail.songs[index].id();
                this.play_playlist_song(song_id, cx);
                cx.notify();
            }));
        let saved = self.is_album_saved(id);
        let library_label = if saved {
            t!("album.in_library")
        } else {
            t!("album.add_library")
        };
        let library = album_action_button(cx, "album-library", &library_label, false)
            .icon(
                Icon::new(if saved {
                    IconName::Check
                } else {
                    IconName::Plus
                })
                .w(px(13.0))
                .h(px(13.0)),
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_album_favorite(cx)));

        // 只展示接口能证明的元数据；缺少的段落直接省略而不是补演示文案。
        let mut meta_parts = Vec::new();
        if let Some(year) = self.album_detail.meta.publish_year {
            meta_parts.push(year.to_string());
        }
        if track_count > 0 {
            meta_parts.push(t!("common.count_tracks", count = track_count).to_string());
        }
        if self.album_detail.meta.duration_secs > 0 {
            let minutes = ((self.album_detail.meta.duration_secs + 30) / 60).max(1);
            meta_parts.push(t!("common.minutes", count = minutes).to_string());
        }
        if !self.album_detail.meta.sub_type.is_empty() {
            meta_parts.push(self.album_detail.meta.sub_type.clone());
        }
        let meta = meta_parts.join(" · ");
        let stats: AnyElement = match self.album_detail.dynamic {
            Some(dynamic) => h_flex()
                .mt(px(HERO_STATS_GAP))
                .gap(px(18.0))
                .child(stat_item(cx, IconName::Heart, dynamic.liked_count))
                .child(stat_item(
                    cx,
                    IconName::MessageCircle,
                    dynamic.comment_count,
                ))
                .child(stat_item(cx, IconName::Share2, dynamic.share_count))
                .into_any_element(),
            None => div().into_any_element(),
        };
        let full_description = self.album_detail.meta.description.as_str();

        // 右侧信息列必须整个压在封面高度以内：标题/歌手/meta/统计/按钮都是固定
        // 行高，剩下的高度全部留给简介，简介因此是唯一会被压缩的区块。
        let title_line = m::line_px(if small { 24.0 } else { 37.0 }).as_f32();
        let artist_line = m::line_px(if small { 12.0 } else { 15.0 }).as_f32();
        let meta_line = m::line_px(11.0).as_f32();
        let stats_line = meta_line.max(px(12.0).as_f32());
        let description_line = m::line_px(17.0).as_f32();
        let mut reserved = title_line;
        if !artist.is_empty() {
            reserved += px(HERO_ARTIST_GAP).as_f32() + artist_line;
        }
        if !meta.is_empty() {
            reserved += px(HERO_META_GAP).as_f32() + meta_line;
        }
        if self.album_detail.dynamic.is_some() {
            reserved += px(HERO_STATS_GAP).as_f32() + stats_line;
        }
        reserved += px(HERO_ACTIONS_GAP).as_f32() + px(34.0).as_f32();
        let cover_height = px(cover_size).as_f32();
        let description_lines = if full_description.is_empty() {
            0
        } else {
            let available = cover_height - reserved - px(HERO_DESCRIPTION_GAP).as_f32();
            ((available / description_line).floor() as i32).clamp(1, DESCRIPTION_MAX_LINES as i32)
                as usize
        };

        // 简介宽度按 hero 的实际可用宽度估算（与下方 max_w 保持一致），
        // 再用估算行数与实际行数比较，决定是否显示“查看简介”入口。
        let content_width =
            (layout.width - layout.sidebar_width - 2.0 * layout.content_padding_x).min(1200.0);
        let hero_padding = if small { 14.0 } else { 22.0 };
        let hero_gap = if small { 15.0 } else { 30.0 };
        let copy_width = (content_width - 2.0 * hero_padding - hero_gap - cover_size).max(0.0);
        let description_width = copy_width.min(560.0);
        let (description_text, description_truncated) = if full_description.is_empty() {
            (String::new(), false)
        } else {
            clamp_description(
                full_description,
                description_width,
                11.0 + 3.0,
                description_lines,
            )
        };
        let description = if description_text.is_empty() {
            None
        } else {
            Some(
                div()
                    .mt(px(HERO_DESCRIPTION_GAP))
                    .w_full()
                    .max_w(px(560.0))
                    .v_flex()
                    .child(
                        div()
                            .w_full()
                            .line_clamp(description_lines)
                            .text_ellipsis()
                            .text_size(m::text_px(11.0))
                            .line_height(m::line_px(17.0))
                            .text_color(cx.theme().muted_foreground)
                            .child(description_text),
                    ),
            )
        };

        let mut hero_copy = div().min_w_0().flex_1().child(
            div()
                .truncate()
                .text_size(m::text_px(if small { 22.0 } else { 34.0 }))
                .line_height(m::line_px(if small { 24.0 } else { 37.0 }))
                .font_weight(FontWeight(720.0))
                .text_color(cx.theme().foreground)
                .child(name.clone()),
        );
        if !artist.is_empty() {
            hero_copy = hero_copy.child(
                div()
                    .truncate()
                    .mt(px(HERO_ARTIST_GAP))
                    .text_size(m::text_px(if small { 12.0 } else { 15.0 }))
                    .line_height(m::line_px(if small { 12.0 } else { 15.0 }))
                    .font_weight(FontWeight(600.0))
                    .text_color(cx.theme().foreground)
                    .child(artist.clone()),
            );
        }
        if !meta.is_empty() {
            hero_copy = hero_copy.child(
                div()
                    .truncate()
                    .mt(px(HERO_META_GAP))
                    .text_size(m::text_px(11.0))
                    .line_height(m::line_px(11.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(meta),
            );
        }
        hero_copy = hero_copy.child(stats);
        if let Some(description) = description {
            hero_copy = hero_copy.child(description);
        }
        let mut actions = h_flex()
            .mt(px(HERO_ACTIONS_GAP))
            .gap(px(8.0))
            .items_center()
            .child(play)
            .child(shuffle)
            .child(library);
        if description_truncated {
            // 只有简介被截断时才需要全文入口，放在操作按钮之后避免干扰简介阅读。
            actions = actions.child(
                album_action_button(
                    cx,
                    "album-description-more",
                    &t!("album.view_description"),
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_album_description(cx))),
            );
        }
        hero_copy = hero_copy.child(actions);
        let hero = h_flex()
            .w_full()
            .items_start()
            .gap(px(if small { 15.0 } else { 30.0 }))
            .p(px(if small { 14.0 } else { 22.0 }))
            .mb(px(31.0))
            .rounded(px(17.0))
            .bg(m::surface_group())
            .child(cover)
            .child(hero_copy);

        let tracks = div()
            .v_flex()
            .w_full()
            .child(album_track_head(small))
            .child(album_tracks(
                self,
                cx,
                &self.smooth_scroll,
                window,
                layout,
                id,
                self.scroll.playlist_song_scroll.clone(),
                self.playlist_detail.songs.len().min(self.playlist_detail.visible),
            ))
            .when(
                self.playlist_detail.end_notice && !self.playlist_detail.songs.is_empty(),
                |el| el.child(load_more_end_row(&t!("load_more.end"))),
            )
            .when(
                !self.playlist_detail.end_notice
                    && self.use_button_load()
                    && (self.playlist_detail.visible < self.playlist_detail.songs.len()
                        || self.playlist_detail.song_cursor < self.playlist_detail.song_ids.len()),
                |el| {
                    el.child(load_more_row(
                        load_more_button(cx, window, "album-load-more", self.playlist_detail.more_loading)
                            .on_click(cx.listener(|this, _, _, cx| this.load_more_current(cx))),
                    ))
                },
            );
        let track_list = if self.auth.auth_state.is_signed_in() {
            content_list_state(
                cx,
                &self.playlist_detail.detail_state,
                "",
                ContentEmpty {
                    glyph: "♪",
                    title: &t!("album.no_tracks"),
                    detail: "",
                    action: None,
                },
                "album-retry",
                retry_album,
                self.playlist_detail.songs.is_empty(),
                ContentSkeleton::Songs { rows: 6, small },
                tracks.into_any_element(),
            )
        } else {
            let sign_in = primary_button(cx, window, "album-sign-in", &t!("auth.sign_in"))
                .on_click(cx.listener(|this, _, _, cx| this.open_sign_in(cx)));
            content_empty_state(
                cx,
                "♪",
                &t!("album.sign_in_tracks"),
                "",
                Some(sign_in.into_any_element()),
            )
        };

        let mut root = div().v_flex().w_full().child(hero).child(
            div()
                .v_flex()
                .mb(px(37.0))
                .child(content_section_heading(&t!("album.tracks"), None))
                .child(track_list),
        );

        // 优先使用 artist_album 接口的真实推荐；失败时用已缓存目录兜底。
        let mut related: Vec<CatalogAlbum> = self
            .album_detail
            .similar
            .iter()
            .filter(|album| album.id != id)
            .cloned()
            .collect();
        if related.is_empty() {
            related = self.related_albums(id, &artist);
        }
        if !related.is_empty() {
            let heading = if artist.is_empty() {
                t!("album.related").to_string()
            } else {
                t!("album.more_by", artist = artist).to_string()
            };
            root = root.child(
                div()
                    .v_flex()
                    .child(content_section_heading(&heading, None))
                    .child(content_album_grid(
                        cx,
                        window,
                        &self.images,
                        &related,
                        layout.album_columns,
                        layout.card_width(),
                        "album-related",
                    )),
            );
        }
        root
    }

    /// 专辑详情的艺人：优先取已缓存的专辑目录，曲目详情作为兜底。
    pub(crate) fn album_artist(
        &self,
        id: u64,
        songs: &[reyalpcisum_core::library::model::Song],
    ) -> String {
        self.library_albums
            .iter()
            .chain(self.home.albums.iter())
            .chain(self.discover.albums.iter())
            .find(|album| album.id == id)
            .map(|album| album.artist.clone())
            .filter(|artist| !artist.is_empty())
            .or_else(|| {
                self.search.albums
                    .iter()
                    .find(|album| album.id == id)
                    .map(|album| album.artist.name.clone())
                    .filter(|artist| !artist.is_empty())
            })
            .or_else(|| {
                songs
                    .first()
                    .map(|song| song.artist().to_string())
                    .filter(|artist| !artist.is_empty())
            })
            .unwrap_or_default()
    }

    fn related_albums(&self, current_id: u64, artist: &str) -> Vec<CatalogAlbum> {
        if artist.is_empty() {
            return Vec::new();
        }
        let mut related: Vec<CatalogAlbum> = Vec::new();
        let mut push = |album: CatalogAlbum| {
            if album.id != current_id
                && album.artist.eq_ignore_ascii_case(artist)
                && !related.iter().any(|item| item.id == album.id)
            {
                related.push(album);
            }
        };
        for album in &self.library_albums {
            push(album.clone());
        }
        for album in &self.discover.albums {
            push(album.clone());
        }
        for album in &self.home.albums {
            push(album.clone());
        }
        for album in &self.search.albums {
            push(CatalogAlbum {
                id: album.id,
                name: album.name.clone(),
                artist: album.artist.name.clone(),
                cover_url: album.cover_url.clone().unwrap_or_default(),
            });
        }
        related
    }
}

fn album_track_head(small: bool) -> impl IntoElement {
    let mut head = h_flex()
        .w_full()
        .items_center()
        .gap(px(12.0))
        .px(px(13.0))
        .pb(px(7.0))
        .text_size(m::text_px(10.0))
        .text_color(m::muted())
        .child(
            div()
                .w(px(if small { 30.0 } else { 42.0 }))
                .text_center()
                .child("#"),
        );
    head = head.child(div().min_w_0().flex_1().child(t!("table.title")));
    head.child(
        div()
            .w(px(if small { 48.0 } else { 70.0 }))
            .flex_shrink_0()
            .text_right()
            .child(t!("table.time")),
    )
}

/// 专辑曲目使用编号行，而不是通用曲目页的封面/日期列。
fn album_tracks(
    view: &AppView,
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    _window: &mut Window,
    layout: &m::Layout,
    _album_id: u64,
    scroll: VirtualListScrollHandle,
    rows: usize,
) -> impl IntoElement {
    let small = layout.small;

    windowed_rows(
        view,
        cx,
        smooth,
        _window,
        WindowedListSpec {
            id: "album-tracks-virtual",
            scroll,
            row_height: px(ALBUM_TRACK_HEIGHT),
            rows,
        },
        move |this, visible_range: Range<usize>, _window, cx| {
            let start = visible_range.start;
            visible_range
                .filter_map(|index| this.playlist_detail.songs.get(index))
                .enumerate()
                .map(|(offset, song)| {
                    let index = start + offset;
                    let song_id = song.id();
                    // 用控件自身的 hover 状态，避免全局 hover 快照驱动动画后再触发整树重绘。
                    let bg = m::surface_group();
                    let hover_bg = m::mix(bg, m::hover_black(), 0.5);
                    let variant = ButtonCustomVariant::new(cx)
                        .color(bg)
                        .foreground(cx.theme().muted_foreground)
                        .hover(hover_bg)
                        .active(m::active_black())
                        .shadow(false);

                    let row = Button::new(ElementId::NamedInteger("album-track".into(), song_id))
                        .custom(variant)
                        .accessibility_label(t!("common.play_title", title = song.title()))
                        .w_full()
                        .h(px(ALBUM_TRACK_BUTTON_HEIGHT))
                        .px(px(if small { 6.0 } else { 13.0 }))
                        .gap(px(if small { 7.0 } else { 12.0 }))
                        .rounded(px(10.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.play_playlist_song(song_id, cx);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w(px(if small { 30.0 } else { 42.0 }))
                                .flex_shrink_0()
                                .text_center()
                                .text_size(m::text_px(11.0))
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("{:02}", index + 1)),
                        )
                        .child(
                            div()
                                .w(px(27.0))
                                .h(px(27.0))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(8.0))
                                .bg(cx.theme().transparent)
                                .hover(|style| style.bg(m::surface_hover()))
                                .text_size(m::text_px(9.0))
                                .child("▶"),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .child(
                                    div()
                                        .w_full()
                                        .truncate()
                                        .text_size(m::text_px(11.0))
                                        .font_weight(FontWeight(620.0))
                                        .child(song.title().to_string()),
                                )
                                .child(
                                    div()
                                        .mt(px(4.0))
                                        .w_full()
                                        .truncate()
                                        .text_size(m::text_px(10.0))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(song.artist().to_string()),
                                ),
                        )
                        .child(
                            div()
                                .w(px(if small { 48.0 } else { 70.0 }))
                                .flex_shrink_0()
                                .text_right()
                                .text_size(m::text_px(10.0))
                                .text_color(cx.theme().muted_foreground)
                                .child(format_duration(song.duration())),
                        );

                    div()
                        .w_full()
                        .h(px(ALBUM_TRACK_HEIGHT))
                        .flex()
                        .items_center()
                        .child(row)
                        .into_any_element()
                })
                .collect()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::clamp_description;

    #[test]
    fn description_clamps_across_explicit_newlines() {
        // line_clamp 本身不会跨 \n 限行，这里验证预裁剪能真正压到 1 行。
        let text = "first line\nsecond line\nthird line";
        let (clamped, truncated) = clamp_description(text, 400.0, 14.0, 1);
        assert!(truncated);
        assert_eq!(clamped, "first line…");
        assert!(!clamped.contains('\n'));
    }

    #[test]
    fn description_keeps_short_text_untruncated() {
        let (clamped, truncated) = clamp_description("short", 400.0, 14.0, 2);
        assert!(!truncated);
        assert_eq!(clamped, "short");
    }

    #[test]
    fn description_clamps_long_single_line_with_ellipsis() {
        let text = "a".repeat(200);
        let (clamped, truncated) = clamp_description(&text, 140.0, 14.0, 1);
        assert!(truncated);
        assert!(clamped.ends_with('…'));
    }
}
