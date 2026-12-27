//! 歌单详情页：封面、标题与曲目全部来自接口。
//!
//! 页面只保留真实可执行的动作：播放整份歌单、收藏歌单、查看简介、播放单曲、登录。

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::{h_flex, StyledExt as _};
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;

use gpui::{
    div, img, AnyElement, BoxShadow, Context, ElementId, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ObjectFit, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Task, Window,
};
use reyalpcisum_core::library::model::{PlaylistMeta, PlaylistUser, Song};
use reyalpcisum_core::service::catalog::{
    ordered_liked_song_ids_from, AlbumDetail, AlbumDynamic, AlbumRequest, UserRequest,
};
use reyalpcisum_core::service::dto::PlaylistDetailRequest;
use reyalpcisum_core::service::music::{MusicService, ServiceError};

// 尺寸使用固定逻辑像素 token；响应式布局按断点和可用宽度调整。
use super::super::format::{format_count, format_date};
use super::super::image_cache::BoundedImageCache;
use super::super::metrics as m;
use super::super::state::{LazySection, UserRef};
use super::super::AppShell;
use crate::load::{
    end_notice_for_result, offload_request, should_auto_load, visible_after_append,
    LOAD_MORE_THROTTLE,
};
use crate::state::{
    CollectionKind, HomeLoadState, NavPage, View, LIST_PAGE_STEP, PLAYLIST_PAGE_SONGS,
};
use gpui::px;

use crate::component::*;

/// 简介在头部最多占三行，超出部分通过全文弹窗阅读。
const DESCRIPTION_MAX_LINES: usize = 3;

/// 歌单封面在两种断点下的固定边长。桌面端按「所有元信息都在」的高度取值，
/// 让右列能在封面高度内完整展示。
const PLAYLIST_COVER_SIZE: f32 = 248.0;
const PLAYLIST_COVER_SIZE_SMALL: f32 = 200.0;

/// 右列各行的高度与间距（逻辑像素）。除简介外都按固定行高预算，
/// 只有简介会在剩余高度里压缩，保证整列落在封面高度以内。
const HERO_CREATOR_GAP: f32 = 6.0;
const HERO_META_GAP: f32 = 8.0;
const HERO_STATS_GAP: f32 = 8.0;
const HERO_TAGS_GAP: f32 = 8.0;
const HERO_DESCRIPTION_GAP: f32 = 8.0;
const HERO_ACTIONS_GAP: f32 = 10.0;
const HERO_ACTION_HEIGHT: f32 = 34.0;
const HERO_CREATOR_AVATAR: f32 = 22.0;
const HERO_STATS_ICON: f32 = 12.0;
const HERO_TAG_PADDING_Y: f32 = 4.0;

/// content_list_state 的 retry 只接受 fn 指针；当前歌单身份已存进视图状态。
fn retry_playlist(this: &mut AppShell, cx: &mut Context<AppShell>) {
    this.load_playlist(cx);
}

/// 相似歌曲只在区块滚动可见后加载，重试同样经由懒加载入口重新触发。
fn retry_similar_songs(this: &mut AppShell, cx: &mut Context<AppShell>) {
    this.trigger_lazy_section(LazySection::PlaylistSimilarSongs, cx);
}

fn playlist_placeholder(size: f32, radius: f32) -> AnyElement {
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(radius))
        .bg(m::dark_surface())
        .text_size(m::text_px(size * 0.4))
        .font_weight(FontWeight(600.0))
        .text_color(m::cover_white())
        .child("♫")
        .into_any_element()
}

fn avatar_initial(nickname: &str) -> String {
    nickname
        .chars()
        .next()
        .map(|ch| ch.to_uppercase().to_string())
        .unwrap_or_else(|| "M".to_string())
}

fn avatar_fallback(initial: String, size: f32) -> AnyElement {
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(m::user_avatar())
        .text_size(m::text_px(size * 0.4))
        .font_weight(FontWeight(700.0))
        .text_color(m::user_avatar_foreground())
        .child(initial)
        .into_any_element()
}

fn avatar_circle(
    images: &Entity<BoundedImageCache>,
    id: impl Into<ElementId>,
    user: &PlaylistUser,
    size: f32,
) -> AnyElement {
    let initial = avatar_initial(user.nickname());
    let Some(url) = user.avatar_url().filter(|url| !url.is_empty()) else {
        return avatar_fallback(initial, size);
    };
    img(crate::image_url::avatar_tiny(url))
        .image_cache(images)
        .id(id)
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .rounded_full()
        .object_fit(ObjectFit::Cover)
        .with_fallback(move || avatar_fallback(initial.clone(), size))
        .into_any_element()
}

fn tag_chip(tag: &str) -> AnyElement {
    div()
        .px(px(10.0))
        .py(px(HERO_TAG_PADDING_Y))
        .rounded_full()
        .bg(m::surface_control())
        .text_size(m::text_px(9.0))
        .line_height(m::line_px(9.0))
        .text_color(m::secondary())
        .child(tag.to_string())
        .into_any_element()
}

impl AppShell {
    pub(super) fn render_playlist_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
        let list_small = layout.compact_song_rows();
        let style = self.song_list_style();
        let (current, playing) = {
            let player = self.shared.read(cx).player();
            (player.song_id(), player.state().is_playing())
        };
        let signed_in = self.auth.auth_state.is_signed_in();
        let name = self.router.current().playlist_name().to_string();
        let meta = &self.playlist_detail.meta;

        // 数量优先取歌单接口的 trackCount，缺失时用详情接口加载的完整 ID 数兜底。
        let catalog_playlist = self
            .router
            .current()
            .playlist_id()
            .and_then(|id| self.catalog.playlists.iter().find(|item| item.id == id));
        let track_count = if meta.track_count > 0 {
            meta.track_count
        } else {
            catalog_playlist
                .map(|item| item.track_count)
                .unwrap_or(self.playlist_detail.song_ids.len() as u64)
        };
        let track_count_label = format_count(track_count);

        let cover_size = if small {
            PLAYLIST_COVER_SIZE_SMALL
        } else {
            PLAYLIST_COVER_SIZE
        };
        let cover_radius = if small {
            m::radius_lg().as_f32()
        } else {
            m::radius_2xl().as_f32()
        };
        let cover_url = meta
            .cover_url
            .clone()
            .filter(|url| !url.is_empty())
            .or_else(|| catalog_playlist.map(|item| item.cover_url.clone()))
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| self.router.current().playlist_cover().to_string());
        let cover_id = self.router.current().playlist_id().unwrap_or(0);
        let cover: AnyElement = if cover_url.is_empty() {
            playlist_placeholder(cover_size, cover_radius)
        } else {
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
                        .id(("playlist-cover", cover_id))
                        .w_full()
                        .h_full()
                        // 圆角必须落在图片自身：GPUI 的 `paint_image` 会按这里的
                        // corner radii 裁切，外层的 `overflow_hidden` 只做矩形裁剪。
                        .rounded(px(cover_radius))
                        .object_fit(ObjectFit::Cover)
                        .with_fallback(move || playlist_placeholder(cover_size, cover_radius)),
                )
                .into_any_element()
        };

        // 播放整份歌单：从完整 ID 列表的第一首开始，队列包含全部曲目。
        let first_id = self
            .playlist_detail
            .song_ids
            .first()
            .copied()
            .or_else(|| self.playlist_detail.songs.first().map(|song| song.id()));

        // 桌面端右列固定为封面高度，首尾对齐：信息齐全时靠行高预算正好了满，
        // 缺少某些行时由 `justify_between` 把剩余空间均摊到行间，
        // 保证标题顶住封面上缘、最后一个操作项压住封面下缘。
        let mut copy = div().min_w_0().flex_1().v_flex();
        if !small {
            copy = copy.h(px(cover_size)).justify_between();
        }
        copy = copy.child(
            div()
                .min_w_0()
                .max_w(px(620.0))
                .truncate()
                .text_size(m::text_px(if small { 22.0 } else { 34.0 }))
                .line_height(m::line_px(if small { 24.0 } else { 37.0 }))
                .font_weight(FontWeight(720.0))
                .text_color(cx.theme().foreground)
                .child(name.clone()),
        );

        let has_creator = meta.creator.is_some();
        if let Some(creator) = meta.creator.as_ref() {
            let creator_id = creator.id();
            let creator_name = creator.nickname().to_string();
            let click_name = creator_name.clone();
            let creator_avatar = creator.avatar_url().unwrap_or_default().to_string();
            copy = copy.child(
                h_flex()
                    .id(("playlist-creator", creator_id))
                    .mt(px(HERO_CREATOR_GAP))
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .active(|style| style.opacity(0.9))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.go_to_user(
                            UserRef {
                                uid: creator_id,
                                nickname: click_name.clone(),
                                avatar_url: creator_avatar.clone(),
                            },
                            cx,
                        );
                    }))
                    .child(avatar_circle(
                        &self.images,
                        ("playlist-creator-avatar", creator_id),
                        creator,
                        HERO_CREATOR_AVATAR,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(m::text_px(12.0))
                            .line_height(m::line_px(12.0))
                            .font_weight(FontWeight(600.0))
                            .child(creator_name),
                    ),
            );
        }

        let mut meta_parts = Vec::new();
        if track_count > 0 {
            meta_parts
                .push(t!("common.count_tracks", count = track_count_label.clone()).to_string());
        }
        if let Some(date) = format_date(meta.create_time_ms) {
            meta_parts.push(t!("playlist.created_on", date = date).to_string());
        }
        if let Some(date) = format_date(meta.update_time_ms) {
            meta_parts.push(t!("playlist.updated_on", date = date).to_string());
        }
        let has_meta = !meta_parts.is_empty();
        if has_meta {
            copy = copy.child(
                div()
                    .mt(px(HERO_META_GAP))
                    .truncate()
                    .text_size(m::text_px(11.0))
                    .line_height(m::line_px(11.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(meta_parts.join(" · ")),
            );
        }

        let mut stats = h_flex().items_center().gap(px(14.0));
        let mut has_stats = false;
        if meta.play_count > 0 {
            stats = stats.child(stat_item(cx, Icon::new(IconName::Music), meta.play_count));
            has_stats = true;
        }
        if meta.subscribed_count > 0 {
            stats = stats.child(stat_item(
                cx,
                Icon::new(IconName::Heart).data(super::super::player::FILLED_HEART_SVG),
                meta.subscribed_count,
            ));
            has_stats = true;
        }
        if meta.comment_count > 0 {
            stats = stats.child(stat_item(
                cx,
                Icon::new(IconName::MessageCircle),
                meta.comment_count,
            ));
            has_stats = true;
        }
        if meta.share_count > 0 {
            stats = stats.child(stat_item(cx, Icon::new(IconName::Share2), meta.share_count));
            has_stats = true;
        }
        if has_stats {
            copy = copy.child(stats.mt(px(HERO_STATS_GAP)));
        }

        let has_tags = !meta.tags.is_empty();
        if has_tags {
            copy = copy.child(
                h_flex()
                    .mt(px(HERO_TAGS_GAP))
                    .flex_wrap()
                    .gap(px(6.0))
                    .max_h(m::line_px(9.0) + px(HERO_TAG_PADDING_Y * 2.0))
                    .overflow_hidden()
                    .children(meta.tags.iter().map(|tag| tag_chip(tag))),
            );
        }

        // 右列必须整个压在封面高度以内：标题/作者/元信息/统计/标签/按钮都是固定
        // 行高，剩下的高度全部留给简介，简介因此是唯一会被压缩的区块。
        let title_line = m::line_px(if small { 24.0 } else { 37.0 }).as_f32();
        let meta_line = m::line_px(11.0).as_f32();
        let creator_line = px(HERO_CREATOR_AVATAR).as_f32();
        let stats_line = meta_line.max(px(HERO_STATS_ICON).as_f32());
        let tags_line = m::line_px(9.0).as_f32() + px(HERO_TAG_PADDING_Y * 2.0).as_f32();
        let description_line = m::line_px(17.0).as_f32();
        let cover_height = px(cover_size).as_f32();
        let mut reserved = title_line;
        if has_creator {
            reserved += px(HERO_CREATOR_GAP).as_f32() + creator_line;
        }
        if has_meta {
            reserved += px(HERO_META_GAP).as_f32() + meta_line;
        }
        if has_stats {
            reserved += px(HERO_STATS_GAP).as_f32() + stats_line;
        }
        if has_tags {
            reserved += px(HERO_TAGS_GAP).as_f32() + tags_line;
        }
        reserved += px(HERO_ACTIONS_GAP).as_f32() + px(HERO_ACTION_HEIGHT).as_f32();
        // 堆叠布局下列宽不受封面限制，简介按上限展示。
        let description_lines = if meta.description.is_empty() {
            0
        } else if small {
            DESCRIPTION_MAX_LINES
        } else {
            let available = cover_height - reserved - px(HERO_DESCRIPTION_GAP).as_f32();
            ((available / description_line).floor() as i32).clamp(1, DESCRIPTION_MAX_LINES as i32)
                as usize
        };

        // 简介宽度按 hero 的实际可用宽度估算，再用 clamp_description 预裁剪，
        // 修复 line_clamp 不跨显式换行限行的问题。
        let content_width = layout.content_width_capped(m::DETAIL_MAX_WIDTH);
        let hero_padding = if small { 20.0 } else { 28.0 };
        let hero_gap = if small { 18.0 } else { 30.0 };
        let copy_width = if small {
            (content_width - 2.0 * hero_padding).max(0.0)
        } else {
            (content_width - 2.0 * hero_padding - hero_gap - cover_size).max(0.0)
        };
        let (description_text, _description_truncated) = if description_lines == 0 {
            (SharedString::new_static(""), false)
        } else {
            clamp_description_cached(
                &meta.description,
                copy_width.min(620.0),
                11.0 + 3.0,
                description_lines,
            )
        };
        if !description_text.is_empty() {
            copy = copy.child(
                div()
                    .mt(px(HERO_DESCRIPTION_GAP))
                    .max_w(px(620.0))
                    .line_clamp(description_lines)
                    .text_ellipsis()
                    .text_size(m::text_px(11.0))
                    .line_height(m::line_px(17.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(description_text),
            );
        }

        let mut actions = h_flex()
            .mt(px(HERO_ACTIONS_GAP))
            .items_center()
            .gap(px(9.0));
        let mut has_actions = false;
        if let Some(first_id) = first_id {
            let shuffle =
                detail_button(cx, window, "playlist-shuffle", &t!("player.shuffle"), false)
                    .h(px(HERO_ACTION_HEIGHT))
                    .icon(Icon::new(IconName::Shuffle).w(px(13.0)).h(px(13.0)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        // 分页歌单的 `songs` 可能只是已加载部分，优先用完整 song_ids。
                        let ids = if this.playlist_detail.song_ids.is_empty() {
                            this.playlist_detail
                                .songs
                                .iter()
                                .map(Song::id)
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
                        let song_id = ids[(elapsed % ids.len() as u128) as usize];
                        this.play_playlist_shuffled(song_id, cx);
                        cx.notify();
                    }));
            actions = actions
                .child(
                    detail_button(cx, window, "playlist-play", &t!("playlist.play"), true)
                        .h(px(HERO_ACTION_HEIGHT))
                        .icon(Icon::new(IconName::Play).w(px(11.0)).h(px(11.0)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.play_playlist_song(first_id, cx);
                            cx.notify();
                        })),
                )
                .child(shuffle);
            has_actions = true;
        }
        if matches!(self.playlist_detail.detail_state, HomeLoadState::Ready) {
            let is_own_playlist = meta.creator.as_ref().is_some_and(|creator| {
                Some(creator.id()) == self.home.user.as_ref().map(|u| u.uid)
            });
            let is_favorite_playlist = self.catalog.favorite_playlist_id.is_some()
                && self.catalog.favorite_playlist_id == self.router.current().playlist_id();
            if is_own_playlist && !is_favorite_playlist {
                actions = actions
                    .child(
                        detail_button(cx, window, "playlist-edit", &t!("playlist.edit"), false)
                            .h(px(HERO_ACTION_HEIGHT))
                            .icon(Icon::new(IconName::Pencil).w(px(11.0)).h(px(11.0)))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_edit_current_playlist(window, cx)
                            })),
                    )
                    .child(
                        detail_button(cx, window, "playlist-delete", &t!("playlist.delete"), false)
                            .h(px(HERO_ACTION_HEIGHT))
                            .icon(Icon::new(IconName::Trash).w(px(11.0)).h(px(11.0)))
                            .on_click(
                                cx.listener(|this, _, _, cx| this.open_delete_current_playlist(cx)),
                            ),
                    );
                has_actions = true;
            }
            if !is_own_playlist && !is_favorite_playlist {
                let saved = meta.subscribed;
                let label = if saved {
                    t!("playlist.favorited")
                } else {
                    t!("playlist.favorite")
                };
                let icon = if saved {
                    Icon::new(IconName::Heart).data(super::super::player::FILLED_HEART_SVG)
                } else {
                    Icon::new(IconName::Heart)
                };
                actions = actions.child(
                    detail_button(cx, window, "playlist-favorite", &label, false)
                        .h(px(HERO_ACTION_HEIGHT))
                        .icon(icon.w(px(11.0)).h(px(11.0)))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_playlist_favorite(cx))),
                );
                has_actions = true;
            }
        }
        if !meta.description.is_empty() {
            // 实体按钮而不是纯链接：保留背景色，与播放按钮同一行高。
            actions = actions.child(
                detail_button(
                    cx,
                    window,
                    "playlist-description-more",
                    &t!("common.view_description"),
                    false,
                )
                .h(px(HERO_ACTION_HEIGHT))
                .on_click(cx.listener(|this, _, _, cx| this.open_description(cx))),
            );
            has_actions = true;
        }
        if has_actions {
            copy = copy.child(actions);
        }

        let hero = if small {
            div()
                .w_full()
                .v_flex()
                .items_start()
                .gap(px(hero_gap))
                .p(px(hero_padding))
        } else {
            div()
                .w_full()
                .h_flex()
                .items_center()
                .gap(px(hero_gap))
                .p(px(hero_padding))
        };
        let hero = hero
            .mb(px(48.0))
            .rounded(m::radius_md())
            .bg(m::surface_raised())
            .shadow(vec![
                BoxShadow::new(px(0.0), px(4.0), m::alpha(0x00000012)).blur_radius(px(14.0))
            ])
            .child(cover)
            .child(copy);

        let show_end = self.playlist_detail.end_notice && !self.playlist_detail.songs.is_empty();
        let tracks = div()
            .v_flex()
            .w_full()
            .child(numbered_song_head(style, list_small))
            .child(numbered_song_table(
                self,
                cx,
                &self.smooth_scroll,
                window,
                NumberedSongTable {
                    id: "playlist-songs-virtual",
                    id_prefix: "playlist-track",
                    scroll: self.scroll.playlist_song_scroll.clone(),
                    small: list_small,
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
            .when(show_end, |el| {
                el.child(load_more_end_row(&t!("load_more.end")))
            })
            .when(
                !show_end
                    && self.use_button_load()
                    && (self.playlist_detail.visible < self.playlist_detail.songs.len()
                        || self.playlist_detail.song_cursor < self.playlist_detail.song_ids.len()),
                |el| {
                    el.child(load_more_row(
                        load_more_button("playlist-load-more", self.playlist_detail.more_loading)
                            .on_click(cx.listener(|this, _, _, cx| this.load_more_current(cx))),
                    ))
                },
            )
            .into_any_element();

        // 未登录时歌单详情接口不会请求，展示登录引导而不是一直停在加载中。
        let list = if !signed_in {
            let sign_in = detail_button(cx, window, "playlist-sign-in", &t!("auth.sign_in"), true)
                .on_click(cx.listener(|this, _, _, cx| this.open_sign_in(cx)));
            content_empty_state(
                cx,
                "♫",
                &t!("playlist.sign_in_view"),
                &t!("playlist.sign_in_view_hint"),
                Some(sign_in.into_any_element()),
            )
        } else {
            content_list_state(
                cx,
                &self.playlist_detail.detail_state,
                &t!("common.loading_songs"),
                ContentEmpty {
                    glyph: "♫",
                    title: &t!("playlist.empty"),
                    detail: &t!("playlist.empty_hint"),
                    action: None,
                },
                "playlist-retry",
                retry_playlist,
                self.playlist_detail.songs.is_empty(),
                ContentSkeleton::Songs {
                    rows: 6,
                    small: list_small,
                },
                tracks,
            )
        };
        let note = if track_count > 0 {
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
                    .w_full()
                    .child(content_section_heading(&t!("playlist.tracks"), note))
                    .child(list),
            );

        // 详情就绪后才挂载推荐区块，避免详情加载中/失败时出现无意义的推荐骨架。
        if signed_in && matches!(self.playlist_detail.detail_state, HomeLoadState::Ready) {
            // 骨架/错误态不构建虚拟网格，避免在不可见数据上做窗口化计算。
            let similar_grid = layout.cover_grid(m::DETAIL_MAX_WIDTH);
            let similar_content =
                if matches!(self.playlist_detail.similar_state, HomeLoadState::Ready) {
                    virtual_song_grid(
                        self,
                        cx,
                        &self.smooth_scroll,
                        window,
                        VirtualCoverGrid {
                            id: "playlist-similar-virtual",
                            id_prefix: "playlist-similar",
                            columns: similar_grid.columns,
                            max_width: similar_grid.card_width,
                            scroll: self.scroll.playlist_similar_scroll.clone(),
                        },
                        &self.playlist_detail.similar_songs,
                    )
                } else {
                    div().into_any_element()
                };
            let section = div()
                .v_flex()
                .mb(px(24.0))
                .child(content_section_heading(&t!("playlist.similar_songs"), None))
                .child(content_list_state(
                    cx,
                    &self.playlist_detail.similar_state,
                    &t!("playlist.loading_similar_songs"),
                    ContentEmpty {
                        glyph: "♪",
                        title: &t!("playlist.no_similar_songs"),
                        detail: &t!("playlist.no_similar_songs_hint"),
                        action: None,
                    },
                    "playlist-similar-retry",
                    retry_similar_songs,
                    self.playlist_detail.similar_songs.is_empty(),
                    ContentSkeleton::Grid {
                        cards: similar_grid.columns.max(1) * 2,
                        columns: similar_grid.columns,
                        card_width: similar_grid.card_width,
                        text_layout: CoverTextLayout::song(),
                    },
                    similar_content,
                ));
            let pending = self.lazy_section_pending(LazySection::PlaylistSimilarSongs);
            root = root.child(lazy_section(
                cx,
                LazySection::PlaylistSimilarSongs,
                pending,
                section,
            ));
        }

        root
    }
}

/// 详情页一次请求拿到的曲目、元数据与附加区块。
///
/// 歌单与专辑共用同一套加载流程，用具名结构体代替长元组。
struct CollectionDetailLoad {
    detail: AlbumDetail,
    playlist_meta: Option<PlaylistMeta>,
    songs: Vec<Song>,
    dynamic: Option<AlbumDynamic>,
}

/// 请求歌单/专辑详情、首批曲目与专辑动态；动态失败只丢弃动态字段。
async fn fetch_collection_detail(
    service: MusicService,
    id: u64,
    kind: CollectionKind,
    favorite_order_uid: Option<u64>,
) -> Result<CollectionDetailLoad, ServiceError> {
    let dynamic_request = (kind == CollectionKind::Album).then(|| AlbumRequest::new(id));
    let detail_load = async {
        let (detail, playlist_meta) = match kind {
            CollectionKind::Album => (service.album_detail(&AlbumRequest::new(id)).await?, None),
            CollectionKind::Playlist => {
                let playlist = service
                    .playlist_detail(&PlaylistDetailRequest::new(id))
                    .await?;
                // 详情请求仍保留歌单标题与头部元数据；曲目顺序由唯一来源覆盖。
                let song_ids = match favorite_order_uid {
                    Some(uid) => {
                        let liked = service.liked_song_ids(&UserRequest::new(uid)).await?;
                        ordered_liked_song_ids_from(&liked, &playlist)
                    }
                    None => playlist.song_ids().to_vec(),
                };
                (
                    AlbumDetail {
                        name: playlist.name().to_string(),
                        song_ids,
                        ..Default::default()
                    },
                    Some(playlist.meta().clone()),
                )
            }
        };
        let first_ids: Vec<u64> = detail
            .song_ids
            .iter()
            .take(PLAYLIST_PAGE_SONGS)
            .copied()
            .collect();
        let songs = if first_ids.is_empty() {
            Vec::new()
        } else {
            service
                .songs_by_ids_report(&first_ids)
                .await?
                .into_complete_songs()?
        };
        Ok::<_, ServiceError>((detail, playlist_meta, songs))
    };
    // 动态信息与详情/曲目并行；失败只丢弃动态字段，不影响主流程。
    let dynamic_load = async {
        match dynamic_request {
            Some(request) => service.album_dynamic(&request).await.ok(),
            None => None,
        }
    };
    tokio::pin!(detail_load);
    tokio::pin!(dynamic_load);
    let ((detail, playlist_meta, songs), dynamic) = tokio::select! {
        load = &mut detail_load => {
            let load = load?;
            (load, dynamic_load.await)
        }
        dynamic = &mut dynamic_load => {
            let load = detail_load.await?;
            (load, dynamic)
        }
    };
    Ok(CollectionDetailLoad {
        detail,
        playlist_meta,
        songs,
        dynamic,
    })
}

impl AppShell {
    /// 打开歌单或专辑：两者共用同一个详情页，只是取曲目 ID 的接口不同。
    /// 详情按 ID 请求，不依赖它是否出现在侧边栏列表里。
    pub(crate) fn load_playlist(&mut self, cx: &mut Context<Self>) {
        self.song_row_cache.clear();
        // 新详情页会让旧推荐结果失效；同时取消仍在飞行的推荐请求，避免无谓网络开销。
        self.tasks.playlist_similar_task = Task::ready(());
        self.tasks.album_related_task = Task::ready(());
        self.playlist_detail.revision += 1;
        let revision = self.playlist_detail.revision;
        self.playlist_detail.songs.clear();
        self.playlist_detail.song_ids.clear();
        self.playlist_detail.similar_songs.clear();
        self.playlist_detail.similar_state = HomeLoadState::Idle;
        self.playlist_detail.meta = PlaylistMeta::default();
        self.album_detail.similar.clear();
        self.album_detail.similar_state = HomeLoadState::Idle;
        self.album_detail.meta = AlbumDetail::default();
        self.album_detail.dynamic = None;
        self.playlist_detail.visible = LIST_PAGE_STEP;
        self.playlist_detail.song_cursor = 0;
        self.playlist_detail.more_loading = false;
        self.playlist_detail.more_error = None;
        self.playlist_detail.end_notice = false;
        self.playlist_detail.last_scroll_load = None;
        let Some(id) = self.router.current().playlist_id() else {
            self.playlist_detail.detail_state = HomeLoadState::Idle;
            return;
        };
        let kind = self.router.current().playlist_kind();
        // 只有红心歌单详情页改用喜欢列表的服务端顺序；普通歌单与专辑保持原接口顺序。
        let favorite_order_uid = if matches!(kind, CollectionKind::Playlist)
            && Some(id) == self.catalog.favorite_playlist_id
        {
            self.home.user.as_ref().map(|user| user.uid)
        } else {
            None
        };
        self.playlist_detail.detail_state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.playlist_task = cx.spawn(async move |_, cx| {
            let result = offload_request(fetch_collection_detail(
                service,
                id,
                kind,
                favorite_order_uid,
            ))
            .await;
            let _ = view.update(cx, |this, cx| {
                if this.playlist_detail.revision != revision {
                    return;
                }
                match result {
                    Ok(CollectionDetailLoad {
                        detail,
                        playlist_meta,
                        songs,
                        dynamic,
                    }) => {
                        this.router.update_current(|view| {
                            if let View::Playlist(collection) = view {
                                collection.name = detail.name.clone();
                            }
                        });
                        this.playlist_detail.song_ids = detail.song_ids.clone();
                        this.playlist_detail.meta = playlist_meta.unwrap_or_default();
                        this.playlist_detail.songs = songs;
                        this.album_detail.meta = detail;
                        this.album_detail.dynamic = dynamic;
                        // 游标按 ID 推进：详情可能缺项，不能用歌曲数当游标。
                        this.playlist_detail.song_cursor =
                            this.playlist_detail.song_ids.len().min(PLAYLIST_PAGE_SONGS);
                        this.playlist_detail.more_loading = false;
                        this.playlist_detail.more_error = None;
                        this.playlist_detail.detail_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => {
                        this.invalidate_session();
                    }
                    Err(error) => {
                        eprintln!("Collection detail failed: {error}");
                        this.playlist_detail.detail_state =
                            HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 命中返回缓存后的后台刷新：不清空已有视图，只更新元数据并合并曲目。
    ///
    /// 保留已加载前缀、`visible` 与分页游标；刷新失败保留缓存视图并给出提示。
    pub(crate) fn refresh_playlist_cached(&mut self, cx: &mut Context<Self>) {
        self.song_row_cache.clear();
        let Some(id) = self.router.current().playlist_id() else {
            return;
        };
        let kind = self.router.current().playlist_kind();
        let favorite_order_uid = if matches!(kind, CollectionKind::Playlist)
            && Some(id) == self.catalog.favorite_playlist_id
        {
            self.home.user.as_ref().map(|user| user.uid)
        } else {
            None
        };
        self.playlist_detail.revision = self.playlist_detail.revision.wrapping_add(1);
        let revision = self.playlist_detail.revision;
        let cache_generation = self.detail_cache.generation();
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.playlist_task = cx.spawn(async move |_, cx| {
            let result = offload_request(fetch_collection_detail(
                service,
                id,
                kind,
                favorite_order_uid,
            ))
            .await;
            let _ = view.update(cx, |this, cx| {
                if this.playlist_detail.revision != revision
                    || this.detail_cache.generation() != cache_generation
                {
                    return;
                }
                match result {
                    Ok(CollectionDetailLoad {
                        detail,
                        playlist_meta,
                        songs,
                        dynamic,
                    }) => {
                        this.router.update_current(|view| {
                            if let View::Playlist(collection) = view {
                                collection.name = detail.name.clone();
                            }
                        });
                        let new_song_ids = detail.song_ids.clone();
                        let new_len = new_song_ids.len();
                        let old_visible = this.playlist_detail.visible;
                        let old_cursor = this.playlist_detail.song_cursor;
                        let old_end_notice = this.playlist_detail.end_notice;
                        let mut song_map: std::collections::HashMap<u64, Song> = this
                            .playlist_detail
                            .songs
                            .drain(..)
                            .map(|song| (song.id(), song))
                            .collect();
                        for song in songs {
                            song_map.insert(song.id(), song);
                        }
                        // 至少保留已展开的加载前缀；新详情第一页补足初始页大小。
                        let target_cursor = old_cursor
                            .max(new_len.min(PLAYLIST_PAGE_SONGS))
                            .min(new_len);
                        let mut merged = Vec::with_capacity(target_cursor);
                        for song_id in &new_song_ids[..target_cursor] {
                            if let Some(song) = song_map.remove(song_id) {
                                merged.push(song);
                            }
                        }
                        this.playlist_detail.song_ids = new_song_ids;
                        this.playlist_detail.songs = merged;
                        this.playlist_detail.song_cursor = target_cursor;
                        this.playlist_detail.visible = old_visible;
                        this.playlist_detail.end_notice =
                            old_end_notice && target_cursor >= new_len;
                        this.playlist_detail.more_loading = false;
                        this.playlist_detail.more_error = None;
                        this.playlist_detail.last_scroll_load = None;
                        this.playlist_detail.meta = playlist_meta.unwrap_or_default();
                        this.album_detail.meta = detail;
                        this.album_detail.dynamic = dynamic;
                        this.playlist_detail.detail_state = HomeLoadState::Ready;
                        this.song_row_cache.clear();
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Collection detail refresh failed: {error}");
                        // 已有缓存视图不回到空白页，只给出与现有失败处理一致的提示。
                        this.show_preview_toast(t!("common.load_failed").to_string(), cx);
                    }
                }
                cx.notify();
            });
        });
    }

    /// 还有未展开的曲目且没有并发请求时才允许推进游标。
    pub(crate) fn playlist_can_advance(&self) -> bool {
        self.router.page() == NavPage::Playlist
            && !self.playlist_detail.more_loading
            && !self.playlist_detail.end_notice
            && self.playlist_detail.more_error.is_none()
            && !matches!(self.playlist_detail.detail_state, HomeLoadState::Failed(_))
            && self.playlist_detail.song_cursor < self.playlist_detail.song_ids.len()
    }

    /// 把下一页曲目 ID 补成歌曲详情并追加到列表。
    pub(crate) fn advance_playlist_cursor(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.playlist_can_advance() {
            return false;
        }
        let start = self.playlist_detail.song_cursor;
        let end = (start + PLAYLIST_PAGE_SONGS).min(self.playlist_detail.song_ids.len());
        let ids = self.playlist_detail.song_ids[start..end].to_vec();
        let first_page = start == 0;
        self.playlist_detail.more_loading = true;
        self.playlist_detail.more_error = None;
        self.playlist_detail.last_scroll_load = Some(Instant::now());
        let revision = self.playlist_detail.revision;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.playlist_task = cx.spawn(async move |_, cx| {
            let result = offload_request(async move {
                service
                    .songs_by_ids_report(&ids)
                    .await?
                    .into_complete_songs()
            })
            .await;
            let _ = view.update(cx, |this, cx| {
                this.playlist_detail.more_loading = false;
                if this.playlist_detail.revision != revision {
                    return;
                }
                match result {
                    Ok(songs) => {
                        let added = songs.len();
                        // 缺失详情的 ID 也跳过，避免失败时游标停在同一页反复请求。
                        this.playlist_detail.song_cursor = end;
                        this.playlist_detail.songs.extend(songs);
                        let immediate = this.use_button_load() || this.content_near_bottom();
                        this.playlist_detail.visible = visible_after_append(
                            immediate,
                            this.playlist_detail.visible,
                            this.playlist_detail.songs.len(),
                        );
                        this.playlist_detail.end_notice = end_notice_for_result(
                            added,
                            this.playlist_detail.song_cursor < this.playlist_detail.song_ids.len(),
                        );
                        this.playlist_detail.detail_state = HomeLoadState::Ready;
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Playlist songs failed: {error}");
                        let message = error.to_string();
                        if first_page {
                            this.playlist_detail.detail_state = HomeLoadState::Failed(message);
                        } else {
                            this.playlist_detail.more_error = Some(message);
                        }
                    }
                }
                cx.notify();
            });
        });
        true
    }

    /// 滚动到底部附近时推进一页；短间隔内只触发一次。
    pub(crate) fn maybe_load_playlist_more(&mut self, cx: &mut Context<Self>) {
        if !should_auto_load(
            self.settings_ui.load_more_on_scroll,
            self.page_forces_button_load(),
            self.content_near_bottom(),
            self.playlist_detail.more_loading,
            self.playlist_detail
                .last_scroll_load
                .is_some_and(|at| at.elapsed() < LOAD_MORE_THROTTLE),
        ) {
            return;
        }
        if self.playlist_detail.more_error.is_some()
            && self
                .playlist_detail
                .last_scroll_load
                .is_some_and(|at| at.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        self.playlist_detail.more_error = None;
        self.advance_playlist_cursor(cx);
    }
}
