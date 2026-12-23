//! 专辑页与专辑详情页。
//!
//! 列表来自收藏专辑接口（`library_albums`），详情曲目来自 `load_playlist` 的
//! 专辑分支；页面只展示接口能证明的内容，不生成虚构的统计与提示文案。

use rust_i18n::t;

use std::time::{SystemTime, UNIX_EPOCH};

use gpui::assets::IconName;
use gpui::base::{h_flex, StyledExt as _};
use gpui::component::button::Button;
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;

use gpui::{
    div, img, AnyElement, BoxShadow, Context, FontWeight, InteractiveElement as _, IntoElement,
    ObjectFit, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _, Window,
};
use reyalpcisum_core::service::catalog::{CatalogAlbum, PageRequest};

// 尺寸使用固定逻辑像素 token；响应式布局按断点和可用宽度调整。
use super::super::format::format_count;
use super::super::metrics as m;
use super::super::state::{ArtistRef, LazySection};
use super::super::AppShell;
use crate::load::offload_request;
use crate::state::{AuthState, HomeLoadState, HOME_ALBUM_LIMIT, LIBRARY_ALBUM_LIMIT};
use gpui::px;
use reyalpcisum_core::service::music::ServiceError;

use crate::component::*;

/// 简介最多显示 4 行，超出部分用省略号收尾并通过按钮查看完整内容。
const DESCRIPTION_MAX_LINES: usize = 4;

/// 专辑详情封面在两种断点下的固定边长（逻辑像素，宽高保持一致）。
const ALBUM_COVER_SIZE: f32 = 220.0;
const ALBUM_COVER_SIZE_SMALL: f32 = 200.0;

/// 右侧信息列的垂直间距（逻辑像素）。除简介外，各区块都保持固定高度，
/// 这些间距为简介让出空间，同时保证标题/元信息/按钮之间的呼吸感。
const HERO_ARTIST_GAP: f32 = 6.0;
const HERO_META_GAP: f32 = 8.0;
const HERO_STATS_GAP: f32 = 8.0;
const HERO_DESCRIPTION_GAP: f32 = 8.0;
const HERO_ACTIONS_GAP: f32 = 10.0;

/// `content_list_state` 的 retry 只接受 fn 指针；当前专辑身份已经存在视图状态里。
fn retry_album(this: &mut AppShell, cx: &mut Context<AppShell>) {
    this.load_playlist(cx);
}

/// 相关专辑只在区块滚动可见后加载，重试同样经由懒加载入口重新触发。
fn retry_album_related(this: &mut AppShell, cx: &mut Context<AppShell>) {
    this.trigger_lazy_section(LazySection::AlbumRelated, cx);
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

fn album_placeholder(size: f32, radius: f32, glyph: &str) -> AnyElement {
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(radius))
        .bg(m::dark_surface())
        .text_size(m::text_px(size * 0.18))
        .font_weight(FontWeight(650.0))
        .text_color(m::cover_white())
        .child(glyph.to_string())
        .into_any_element()
}

/// 头部按钮使用 34px 行高，保证右列高度预算可预测。
fn album_header_button(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    id: &'static str,
    label: &str,
    primary: bool,
) -> Button {
    detail_button(cx, window, id, label, primary)
        .h(px(34.0))
        .px(px(12.0))
        .rounded(m::radius_sm())
}

impl AppShell {
    pub(super) fn render_albums_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let count = self.library_albums.len();
        let signed_in = self.auth.auth_state.is_signed_in();
        let note = note_text(
            cx,
            &t!("common.count_albums", count = format_count(count as u64)),
        )
        .into_any_element();

        let grid_metrics = layout.album_grid(m::PAGE_MAX_WIDTH);
        let (album_columns, card_width) = m::album_single_row_metrics(
            grid_metrics,
            self.library_albums.len(),
            COVER_GRID_COMPACT_GAP,
        );
        let grid = virtual_album_grid(
            self,
            cx,
            &self.smooth_scroll,
            window,
            VirtualAlbumGrid {
                id: "library-albums-virtual",
                id_prefix: "library-albums",
                source: VirtualAlbumSource::Library,
                columns: album_columns,
                max_width: card_width,
                row_gap: COVER_GRID_ROW_GAP,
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
                AppShell::load_library_albums,
                self.library_albums.is_empty(),
                ContentSkeleton::Grid {
                    cards: 6,
                    columns: album_columns,
                    card_width,
                    text_layout: CoverTextLayout::album(),
                },
                grid,
            )
        };

        let eyebrow = t!("library.eyebrow").to_string();

        div()
            .v_flex()
            .w_full()
            .child(heading(
                cx,
                layout,
                Some(eyebrow.as_str()),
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
        let (current, playing) = {
            let player = self.shared.read(cx).player();
            (player.song_id(), player.state().is_playing())
        };
        let id = self.router.current().playlist_id().unwrap_or(0);
        let name = self.router.current().playlist_name().to_string();
        let artist = self.album_artist(id, &self.playlist_detail.songs);
        let artist_id = self.album_detail.meta.artist_id;
        let track_count = self.playlist_detail.song_ids.len();
        let track_count_label = format_count(track_count as u64);
        let cover_url = Some(self.router.current().playlist_cover().to_string())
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
        let cover_radius = if small {
            m::radius_lg().as_f32()
        } else {
            m::radius_2xl().as_f32()
        };
        let glyph = album_glyph(&name);
        let cover: AnyElement = if cover_url.is_empty() {
            album_placeholder(cover_size, cover_radius, &glyph)
        } else {
            let fallback = glyph.clone();
            div()
                .w(px(cover_size))
                .h(px(cover_size))
                .flex_shrink_0()
                .overflow_hidden()
                .rounded(px(cover_radius))
                .shadow(vec![
                    BoxShadow::new(px(0.0), px(4.0), m::alpha(0x00000012)).blur_radius(px(14.0))
                ])
                .child(
                    img(crate::image_url::detail_cover(cover_url))
                        .image_cache(&self.images)
                        .id(("album-detail-cover", id))
                        .w_full()
                        .h_full()
                        // 圆角必须落在图片自身：GPUI 的 `paint_image` 会按这里的
                        // corner radii 裁切，外层的 `overflow_hidden` 只做矩形裁剪。
                        .rounded(px(cover_radius))
                        .object_fit(ObjectFit::Cover)
                        .with_fallback(move || {
                            album_placeholder(cover_size, cover_radius, &fallback)
                        }),
                )
                .into_any_element()
        };

        let first_id = self
            .playlist_detail
            .song_ids
            .first()
            .copied()
            .or_else(|| self.playlist_detail.songs.first().map(|song| song.id()));
        let has_tracks =
            !self.playlist_detail.songs.is_empty() || !self.playlist_detail.song_ids.is_empty();
        let play = album_header_button(cx, window, "album-play", &t!("album.play"), true)
            .icon(Icon::new(IconName::Play).w(px(11.0)).h(px(11.0)))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(song_id) = first_id {
                    this.play_playlist_song(song_id, cx);
                }
                cx.notify();
            }));
        let shuffle =
            album_header_button(cx, window, "album-shuffle", &t!("player.shuffle"), false)
                .icon(Icon::new(IconName::Shuffle).w(px(13.0)).h(px(13.0)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    // 分页专辑的 `songs` 可能只是已加载部分，优先用完整 song_ids。
                    let ids = if this.playlist_detail.song_ids.is_empty() {
                        this.playlist_detail
                            .songs
                            .iter()
                            .map(|song| song.id())
                            .collect::<Vec<u64>>()
                    } else {
                        this.playlist_detail.song_ids.clone()
                    };
                    if ids.is_empty() {
                        return;
                    }
                    let elapsed = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos();
                    let index = (elapsed % ids.len() as u128) as usize;
                    let song_id = ids[index];
                    this.play_playlist_shuffled(song_id, cx);
                    cx.notify();
                }));
        let saved = self.is_album_saved(id);
        let library_label = if saved {
            t!("album.in_library")
        } else {
            t!("album.add_library")
        };
        let library = album_header_button(cx, window, "album-library", &library_label, false)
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
            meta_parts
                .push(t!("common.count_tracks", count = track_count_label.clone()).to_string());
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
                .child(stat_item(
                    cx,
                    Icon::new(IconName::Heart).data(super::super::player::FILLED_HEART_SVG),
                    dynamic.liked_count,
                ))
                .child(stat_item(
                    cx,
                    Icon::new(IconName::MessageCircle),
                    dynamic.comment_count,
                ))
                .child(stat_item(
                    cx,
                    Icon::new(IconName::Share2),
                    dynamic.share_count,
                ))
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

        // 简介宽度按 hero 的实际可用宽度估算，再用 clamp_description 预裁剪，
        // 修复 line_clamp 不跨显式换行限行的问题。
        let content_width = layout.content_width_capped(m::DETAIL_MAX_WIDTH);
        let hero_padding = if small { 20.0 } else { 28.0 };
        let hero_gap = if small { 18.0 } else { 32.0 };
        let copy_width = (content_width - 2.0 * hero_padding - hero_gap - cover_size).max(0.0);
        let description_width = copy_width.min(560.0);
        let (description_text, description_truncated) = if full_description.is_empty() {
            (SharedString::new_static(""), false)
        } else {
            clamp_description_cached(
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

        let mut hero_copy = div().min_w_0().flex_1().v_flex().items_start().child(
            div()
                .min_w_0()
                .truncate()
                .max_w(px(640.0))
                .text_size(m::text_px(if small { 22.0 } else { 34.0 }))
                .line_height(m::line_px(if small { 24.0 } else { 37.0 }))
                .font_weight(FontWeight(720.0))
                .text_color(cx.theme().foreground)
                .child(name.clone()),
        );
        if !artist.is_empty() {
            let click_name = artist.clone();
            let artist_element: AnyElement = if artist_id != 0 {
                // 有真实艺人 ID 时才提供入口；头像由艺人详情补齐。
                div()
                    .id("album-artist-link")
                    .max_w_full()
                    .truncate()
                    .mt(px(HERO_ARTIST_GAP))
                    .text_size(m::text_px(if small { 12.0 } else { 15.0 }))
                    .line_height(m::line_px(if small { 12.0 } else { 15.0 }))
                    .font_weight(FontWeight(600.0))
                    .text_color(cx.theme().foreground)
                    .cursor_pointer()
                    .active(|style| style.opacity(0.7))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.go_to_artist(
                            ArtistRef {
                                id: artist_id,
                                name: click_name.clone(),
                                avatar_url: String::new(),
                            },
                            cx,
                        );
                    }))
                    .child(artist.clone())
                    .into_any_element()
            } else {
                div()
                    .truncate()
                    .mt(px(HERO_ARTIST_GAP))
                    .text_size(m::text_px(if small { 12.0 } else { 15.0 }))
                    .line_height(m::line_px(if small { 12.0 } else { 15.0 }))
                    .font_weight(FontWeight(600.0))
                    .text_color(cx.theme().foreground)
                    .child(artist.clone())
                    .into_any_element()
            };
            hero_copy = hero_copy.child(artist_element);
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
            .items_center();
        if has_tracks {
            actions = actions.child(play).child(shuffle);
        }
        actions = actions.child(library);
        if description_truncated {
            // 只有简介被截断时才需要全文入口，放在操作按钮之后避免干扰简介阅读。
            actions = actions.child(
                album_header_button(
                    cx,
                    window,
                    "album-description-more",
                    &t!("common.view_description"),
                    false,
                )
                .on_click(cx.listener(|this, _, _, cx| this.open_description(cx))),
            );
        }
        hero_copy = hero_copy.child(actions);
        let hero = h_flex()
            .w_full()
            .items_start()
            .gap(px(hero_gap))
            .p(px(hero_padding))
            .mb(px(48.0))
            .rounded(m::radius_md())
            .bg(m::surface_raised())
            .shadow(vec![
                BoxShadow::new(px(0.0), px(4.0), m::alpha(0x00000012)).blur_radius(px(14.0))
            ])
            .child(cover)
            .child(hero_copy);

        let tracks = div()
            .v_flex()
            .w_full()
            .child(numbered_song_head(small))
            .child(numbered_song_table(
                self,
                cx,
                &self.smooth_scroll,
                window,
                NumberedSongTable {
                    id: "album-tracks-virtual",
                    id_prefix: "album-track",
                    scroll: self.scroll.playlist_song_scroll.clone(),
                    small: layout.compact_song_rows(),
                    rows: self
                        .playlist_detail
                        .songs
                        .len()
                        .min(self.playlist_detail.visible),
                    songs: &self.playlist_detail.songs,
                    show_artist: true,
                    play: AppShell::play_playlist_song,
                    current,
                    playing,
                },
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
                        load_more_button("album-load-more", self.playlist_detail.more_loading)
                            .on_click(cx.listener(|this, _, _, cx| this.load_more_current(cx))),
                    ))
                },
            );
        let track_list = if self.auth.auth_state.is_signed_in() {
            content_list_state(
                cx,
                &self.playlist_detail.detail_state,
                &t!("common.loading_songs"),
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
            let sign_in = detail_button(cx, window, "album-sign-in", &t!("auth.sign_in"), true)
                .on_click(cx.listener(|this, _, _, cx| this.open_sign_in(cx)));
            content_empty_state(
                cx,
                "♪",
                &t!("album.sign_in_tracks"),
                "",
                Some(sign_in.into_any_element()),
            )
        };

        let track_note = if track_count > 0 {
            Some(
                note_text(cx, &t!("common.count_tracks", count = track_count_label))
                    .into_any_element(),
            )
        } else {
            None
        };
        let mut root = div()
            .v_flex()
            .w_full()
            .max_w(px(m::DETAIL_MAX_WIDTH))
            .mx_auto()
            .child(hero)
            .child(
                div()
                    .v_flex()
                    .mb(px(48.0))
                    .child(content_section_heading(&t!("album.tracks"), track_note))
                    .child(track_list),
            );

        // 详情就绪后才挂载推荐区块，避免详情加载中/失败时出现无意义的推荐骨架。
        if self.auth.auth_state.is_signed_in()
            && matches!(self.playlist_detail.detail_state, HomeLoadState::Ready)
        {
            // 加载器已把接口结果或本地缓存兜底写入 similar，这里只过滤当前专辑。
            let related: Vec<CatalogAlbum> = self
                .album_detail
                .similar
                .iter()
                .filter(|album| album.id != id)
                .cloned()
                .collect();
            let heading = if artist.is_empty() {
                t!("album.related").to_string()
            } else {
                t!("album.more_by", artist = artist).to_string()
            };
            // 骨架/错误态不构建虚拟网格，避免缓存兜底列表参与窗口化计算。
            let related_grid = layout.cover_grid(m::DETAIL_MAX_WIDTH);
            let related_content = if matches!(self.album_detail.similar_state, HomeLoadState::Ready)
            {
                virtual_album_grid_from(
                    self,
                    cx,
                    &self.smooth_scroll,
                    window,
                    VirtualCoverGrid {
                        id: "album-related-virtual",
                        id_prefix: "album-related",
                        columns: related_grid.columns,
                        max_width: related_grid.card_width,
                        scroll: self.scroll.album_related_scroll.clone(),
                    },
                    &related,
                )
            } else {
                div().into_any_element()
            };
            let section = div()
                .v_flex()
                .mb(px(24.0))
                .child(content_section_heading(&heading, None))
                .child(content_list_state(
                    cx,
                    &self.album_detail.similar_state,
                    &t!("album.loading_related"),
                    ContentEmpty {
                        glyph: "◉",
                        title: &t!("album.no_related"),
                        detail: &t!("album.no_related_hint"),
                        action: None,
                    },
                    "album-related-retry",
                    retry_album_related,
                    related.is_empty(),
                    ContentSkeleton::Grid {
                        cards: related_grid.columns * 2,
                        columns: related_grid.columns,
                        card_width: related_grid.card_width,
                        text_layout: CoverTextLayout::album(),
                    },
                    related_content,
                ));
            let pending = self.lazy_section_pending(LazySection::AlbumRelated);
            root = root.child(lazy_section(
                cx,
                LazySection::AlbumRelated,
                pending,
                section,
            ));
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
                self.search
                    .albums
                    .iter()
                    .find(|album| album.id == id)
                    .map(|album| album.artist.name.clone())
                    .filter(|artist| !artist.is_empty())
            })
            .or_else(|| {
                Some(self.album_detail.meta.artist.clone()).filter(|artist| !artist.is_empty())
            })
            .or_else(|| {
                songs
                    .first()
                    .map(|song| song.artist().to_string())
                    .filter(|artist| !artist.is_empty())
            })
            .unwrap_or_default()
    }

    pub(crate) fn related_albums(&self, current_id: u64, artist: &str) -> Vec<CatalogAlbum> {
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
                artist_id: album.artist.id,
                cover_url: album.cover_url.clone().unwrap_or_default(),
                track_count: album.track_count,
            });
        }
        related
    }
}

impl AppShell {
    /// 专辑页数据：已收藏专辑的完整列表。
    pub(crate) fn load_library_albums(&mut self, cx: &mut Context<Self>) {
        self.albums_revision += 1;
        let revision = self.albums_revision;
        self.library_albums.clear();
        if self.auth.auth_state == AuthState::SignedOut {
            self.library_albums_state = HomeLoadState::Idle;
            return;
        }
        self.library_albums_state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.albums_task = cx.spawn(async move |_, cx| {
            let request = PageRequest::new(LIBRARY_ALBUM_LIMIT, 0);
            let result =
                offload_request(async move { service.favorited_albums(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.albums_revision != revision {
                    return;
                }
                match result {
                    Ok(albums) => {
                        this.library_albums = albums;
                        this.library_albums_state = HomeLoadState::Ready;
                        // 首页只展示前几张，直接复用专辑页结果，避免重复请求。
                        let home_albums: Vec<CatalogAlbum> = this
                            .library_albums
                            .iter()
                            .take(HOME_ALBUM_LIMIT as usize)
                            .cloned()
                            .collect();
                        this.home.albums = home_albums;
                        this.home.albums_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Saved albums failed: {error}");
                        let message = error.to_string();
                        this.library_albums_state = HomeLoadState::Failed(message.clone());
                        this.home.albums_state = HomeLoadState::Failed(message);
                    }
                }
                cx.notify();
            });
        });
    }
}
