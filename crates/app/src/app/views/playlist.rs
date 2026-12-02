//! 歌单详情页：封面、标题与曲目全部来自接口。
//!
//! 页面只保留真实可执行的动作：播放整份歌单、播放单曲、登录。
//! 没有接口支撑的「保存歌单 / 更多操作」不再展示，避免用 toast 假装功能已完成。

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::{h_flex, StyledExt as _};
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;

use gpui::{
    div, img, AnyElement, BoxShadow, Context, ElementId, Entity, FontWeight,
    InteractiveElement as _, IntoElement, ObjectFit, ParentElement as _, Styled as _,
    StyledImage as _, Window,
};
use reyalpcisum_core::library::model::PlaylistUser;

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::format::{format_count, format_date};
use super::super::image_cache::BoundedImageCache;
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::state::LazySection;
use super::super::{AppView, HomeLoadState};

use crate::app::component::*;

/// 简介在头部最多占三行，超出部分通过全文弹窗阅读。
const DESCRIPTION_MAX_LINES: usize = 3;

/// content_list_state 的 retry 只接受 fn 指针；当前歌单身份已存进视图状态。
fn retry_playlist(this: &mut AppView, cx: &mut Context<AppView>) {
    this.load_playlist(cx);
}

/// 相似歌曲只在区块滚动可见后加载，重试同样经由懒加载入口重新触发。
fn retry_similar_songs(this: &mut AppView, cx: &mut Context<AppView>) {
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
    img(crate::app::image_url::avatar(url))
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
        .py(px(4.0))
        .rounded_full()
        .bg(m::surface_control())
        .text_size(m::text_px(9.0))
        .line_height(m::line_px(9.0))
        .text_color(m::secondary())
        .child(tag.to_string())
        .into_any_element()
}

impl AppView {
    pub(super) fn render_playlist_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
        let signed_in = self.auth.auth_state.is_signed_in();
        let name = self.navigation.playlist_name.clone();
        let meta = &self.playlist_detail.meta;

        // 数量优先取歌单接口的 trackCount，缺失时用详情接口加载的完整 ID 数兜底。
        let current = self
            .navigation
            .playlist_id
            .and_then(|id| self.catalog.playlists.iter().find(|item| item.id == id));
        let track_count = if meta.track_count > 0 {
            meta.track_count
        } else {
            current
                .map(|item| item.track_count)
                .unwrap_or(self.playlist_detail.song_ids.len() as u64)
        };
        let track_count_label = format_count(track_count);

        let cover_size = if small { 168.0 } else { 220.0 };
        let cover_radius = if small {
            m::radius_lg().as_f32()
        } else {
            m::radius_2xl().as_f32()
        };
        let cover_url = meta
            .cover_url
            .clone()
            .filter(|url| !url.is_empty())
            .or_else(|| current.map(|item| item.cover_url.clone()))
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| self.navigation.playlist_cover.clone());
        let cover_id = self.navigation.playlist_id.unwrap_or(0);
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
                    img(crate::app::image_url::hero(cover_url))
                        .image_cache(&self.images)
                        .id(("playlist-cover", cover_id))
                        .w_full()
                        .h_full()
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

        let mut copy = div().min_w_0().flex_1().v_flex().child(
            div()
                .max_w(px(620.0))
                .line_clamp(2)
                .text_ellipsis()
                .text_size(m::text_px(if small { 28.0 } else { 38.0 }))
                .line_height(m::line_px(if small { 30.0 } else { 40.0 }))
                .font_weight(FontWeight(680.0))
                .child(name.clone()),
        );

        if let Some(creator) = meta.creator.as_ref() {
            copy = copy.child(
                h_flex()
                    .mt(px(12.0))
                    .items_center()
                    .gap(px(8.0))
                    .child(avatar_circle(
                        &self.images,
                        ("playlist-creator-avatar", creator.id()),
                        creator,
                        22.0,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(m::text_px(12.0))
                            .font_weight(FontWeight(600.0))
                            .child(creator.nickname().to_string()),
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
        if !meta_parts.is_empty() {
            copy = copy.child(
                div()
                    .mt(px(8.0))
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
            copy = copy.child(stats.mt(px(10.0)));
        }

        if !meta.tags.is_empty() {
            copy = copy.child(
                h_flex()
                    .mt(px(10.0))
                    .flex_wrap()
                    .gap(px(6.0))
                    .children(meta.tags.iter().map(|tag| tag_chip(tag))),
            );
        }

        // 简介宽度按 hero 的实际可用宽度估算，再用 clamp_description 预裁剪，
        // 修复 line_clamp 不跨显式换行限行的问题。
        let content_width = layout.content_width().min(980.0);
        let hero_padding = if small { 20.0 } else { 28.0 };
        let hero_gap = if small { 18.0 } else { 30.0 };
        let copy_width = if small {
            (content_width - 2.0 * hero_padding).max(0.0)
        } else {
            (content_width - 2.0 * hero_padding - hero_gap - cover_size).max(0.0)
        };
        let (description_text, description_truncated) = if meta.description.is_empty() {
            (String::new(), false)
        } else {
            clamp_description(
                &meta.description,
                copy_width.min(620.0),
                11.0 + 3.0,
                DESCRIPTION_MAX_LINES,
            )
        };
        if !description_text.is_empty() {
            copy = copy.child(
                div()
                    .mt(px(10.0))
                    .max_w(px(620.0))
                    .line_clamp(DESCRIPTION_MAX_LINES)
                    .text_ellipsis()
                    .text_size(m::text_px(11.0))
                    .line_height(m::line_px(17.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(description_text),
            );
        }

        let mut actions = h_flex().mt(px(14.0)).items_center().gap(px(9.0));
        let mut has_actions = false;
        if let Some(first_id) = first_id {
            actions = actions.child(
                detail_button(cx, window, "playlist-play", &t!("playlist.play"), true)
                    .icon(Icon::new(IconName::Play).w(px(11.0)).h(px(11.0)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.play_playlist_song(first_id, cx);
                        cx.notify();
                    })),
            );
            has_actions = true;
        }
        if description_truncated {
            actions = actions.child(
                link_button(
                    cx,
                    "playlist-description-more",
                    &t!("common.view_description"),
                )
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
            .child(numbered_song_head(small))
            .child(numbered_song_table(
                self,
                cx,
                &self.smooth_scroll,
                window,
                NumberedSongTable {
                    id: "playlist-songs-virtual",
                    id_prefix: "playlist-track",
                    scroll: self.scroll.playlist_song_scroll.clone(),
                    small,
                    rows: self
                        .playlist_detail
                        .songs
                        .len()
                        .min(self.playlist_detail.visible),
                    play: AppView::play_playlist_song,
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
                ContentSkeleton::Songs { rows: 6, small },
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
            .max_w(px(980.0))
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
                            columns: layout.album_columns,
                            max_width: layout.card_width_within(layout.album_columns, 980.0),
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
                        cards: layout.album_columns.max(1) * 2,
                        columns: layout.album_columns,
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
