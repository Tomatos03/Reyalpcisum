//! 收藏页视图：数据来自“我喜欢的音乐”接口，不再使用静态演示数据。
//!
//! 数量取 `liked_song_ids`（`likelist` 接口），行内容取 `liked_songs`
//! （`songs_by_ids` 接口，由 `likelist` 返回的 ID 批量补全）。

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::{h_flex, StyledExt as _};
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;

use gpui::{
    div, img, AnyElement, Context, Entity, FontWeight, InteractiveElement as _, IntoElement,
    ObjectFit, ParentElement as _, Styled as _, StyledImage as _, Window,
};

// 尺寸使用固定逻辑像素 token；响应式布局按断点和可用宽度调整。
use super::super::format::format_count;
use super::super::metrics as m;
use super::super::{AppShell, SongListSource};
use crate::load::{
    end_notice_for_result, offload_request, should_auto_load, visible_after_append,
    LOAD_MORE_THROTTLE,
};
use crate::state::{HomeLoadState, NavPage, LIKED_DETAIL_LIMIT, LIKED_DETAIL_PAGE, LIST_PAGE_STEP};
use gpui::px;
use reyalpcisum_core::library::model::Song;
use reyalpcisum_core::service::catalog::{
    ordered_liked_song_ids_from, UserPlaylistRequest, UserRequest,
};
use reyalpcisum_core::service::dto::PlaylistDetailRequest;
use reyalpcisum_core::service::music::ServiceError;
use std::time::{Duration, Instant};

use crate::component::*;
use crate::image_cache::BoundedImageCache;

/// 首曲封面：仅在存在喜欢歌曲且第一首封面 URL 非空时返回 `(url, song_id)`。
fn first_liked_cover(songs: &[Song]) -> Option<(&str, u64)> {
    let first = songs.first()?;
    let url = first.cover_url().filter(|url| !url.is_empty())?;
    Some((url, first.id()))
}

/// 顶部歌单卡片的方形封面位：有首曲封面时展示封面 + 半透明黑遮罩 + 居中白心，
/// 否则（无喜欢歌曲、加载中或加载失败）回退到灰底白心的 `symbol_square`。
fn liked_cover_square(
    size: f32,
    cover: Option<(&str, u64)>,
    images: &Entity<BoundedImageCache>,
) -> AnyElement {
    let Some((url, song_id)) = cover else {
        return symbol_square(size, "♥").into_any_element();
    };
    let radius = if size >= 90.0 {
        m::radius_md()
    } else {
        m::radius_lg()
    };
    let fallback = move || symbol_square(size, "♥").into_any_element();
    div()
        .relative()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .child(
            img(crate::image_url::card_shared(url))
                .image_cache(images)
                .id(("favorites-cover", song_id))
                .w(px(size))
                .h(px(size))
                .rounded(radius)
                .object_fit(ObjectFit::Cover)
                .with_loading(fallback)
                .with_fallback(move || symbol_square(size, "♥").into_any_element()),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(radius)
                .bg(m::alpha(0x00000080)),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .text_size(m::text_px(size * 0.44))
                .font_weight(FontWeight(600.0))
                .text_color(m::cover_white())
                .child("♥"),
        )
        .into_any_element()
}

impl AppShell {
    pub(super) fn render_favorites_page(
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
        let count = self.liked.song_ids.len();
        let count_label = format_count(count as u64);
        let first_id = self
            .liked
            .song_ids
            .first()
            .copied()
            .or_else(|| self.liked.songs.first().map(|song| song.id()));
        // 点播放把整份喜欢列表设为队列，并从第一首开始。
        let play = primary_button(cx, window, "favorites-play", &t!("player.play")).on_click(
            cx.listener(move |this, _, _, cx| {
                if let Some(song_id) = first_id {
                    this.play_liked_song(song_id, cx);
                    cx.notify();
                } else {
                    this.show_preview_toast(t!("favorites.nothing_to_play").to_string(), cx);
                }
            }),
        );
        let shuffle = secondary_button(cx, window, "favorites-shuffle", &t!("player.shuffle"))
            .icon(Icon::new(IconName::Shuffle).w(px(13.0)).h(px(13.0)))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.liked.song_ids.is_empty() && this.liked.songs.is_empty() {
                    this.show_preview_toast(t!("favorites.nothing_to_play").to_string(), cx);
                } else {
                    this.play_liked_shuffled(cx);
                    cx.notify();
                }
            }));
        let actions = h_flex()
            .items_center()
            .gap(px(8.0))
            .child(play)
            .child(shuffle);

        let show_end = self.liked.end_notice && !self.liked.songs.is_empty();

        let content = div()
            .v_flex()
            .w_full()
            .child(song_head(style, list_small, false, true))
            .child(song_virtual_table(
                self,
                cx,
                &self.smooth_scroll,
                window,
                VirtualSongTable {
                    id: "favorites-liked-virtual",
                    id_prefix: "favorites",
                    small: list_small,
                    source: SongListSource::Liked,
                    limit: self.liked.visible,
                    play: AppShell::play_liked_song,
                    scroll: self.scroll.liked_song_scroll.clone(),
                    rows: self.liked.songs.len(),
                    current,
                    playing,
                    show_date: false,
                    flush_cover: true,
                },
            ))
            .when(show_end, |el| {
                el.child(load_more_end_row(&t!("load_more.end")))
            })
            .when(
                !show_end
                    && self.use_button_load()
                    && (self.liked.visible < self.liked.songs.len()
                        || self.liked.song_cursor < self.liked.song_ids.len()),
                |el| {
                    el.child(load_more_row(
                        load_more_button("favorites-load-more", self.liked.more_loading)
                            .on_click(cx.listener(|this, _, _, cx| this.load_more_current(cx))),
                    ))
                },
            )
            .into_any_element();

        // 未登录时 liked 接口不会请求，直接展示登录引导。
        let sign_in_action = primary_button(cx, window, "favorites-sign-in", &t!("auth.sign_in"))
            .on_click(cx.listener(|this, _, _, cx| this.open_sign_in(cx)))
            .into_any_element();
        let sign_in = content_empty_state(
            cx,
            "♥",
            &t!("favorites.empty"),
            &t!("favorites.sign_in_hint"),
            Some(sign_in_action),
        );

        let list = if self.auth.auth_state.is_signed_in() {
            content_list_state(
                cx,
                &self.liked.state,
                &t!("common.loading_liked_songs"),
                ContentEmpty {
                    glyph: "♥",
                    title: &t!("favorites.empty"),
                    detail: &t!("favorites.empty_hint"),
                    action: None,
                },
                "favorites-retry",
                AppShell::retry_liked_songs,
                self.liked.songs.is_empty(),
                ContentSkeleton::Songs {
                    rows: 5,
                    small: list_small,
                },
                content,
            )
        } else {
            sign_in
        };
        let eyebrow = t!("library.eyebrow").to_string();

        div()
            .v_flex()
            .w_full()
            .child(heading(
                cx,
                layout,
                Some(eyebrow.as_str()),
                &t!("nav.favorites"),
                None,
                None,
            ))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(if small { 12.0 } else { 20.0 }))
                    .p(px(if small { 14.0 } else { 20.0 }))
                    .mb(px(28.0))
                    .rounded(m::radius_lg())
                    .bg(m::surface_favorites())
                    .child(liked_cover_square(
                        if small { 70.0 } else { 96.0 },
                        first_liked_cover(&self.liked.songs),
                        &self.images,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .text_size(m::text_px(10.0))
                                    .font_weight(FontWeight(650.0))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t!("favorites.playlist_label")),
                            )
                            .child(
                                div()
                                    .mt(px(5.0))
                                    .text_size(m::text_px(24.0))
                                    .font_weight(FontWeight(700.0))
                                    .child(t!("favorites.liked_songs")),
                            )
                            .child(
                                div()
                                    .mt(px(4.0))
                                    .text_size(m::text_px(11.0))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t!(
                                        "favorites.count_curated",
                                        count = count_label.clone()
                                    )),
                            ),
                    )
                    .when(!small, |el| el.child(actions)),
            )
            .child(
                div().mb(px(16.0)).v_flex().child(section_heading(
                    &t!("favorites.liked_tracks"),
                    Some(
                        note_text(cx, &t!("common.count_songs", count = count_label))
                            .into_any_element(),
                    ),
                )),
            )
            .child(list)
    }
}

impl AppShell {
    /// 喜欢成员集合：只取 `likelist` 的 ID，心形、托盘与收藏计数只依赖它。
    /// 与歌单列表并行加载，不等待收藏页排序与详情。
    pub(crate) fn load_liked_members(&mut self, cx: &mut Context<Self>) {
        let Some(uid) = self.home.user.as_ref().map(|user| user.uid) else {
            self.liked.members_state = HomeLoadState::Idle;
            self.liked.state = HomeLoadState::Idle;
            return;
        };
        self.song_row_cache.clear();
        self.liked.members_revision = self.liked.members_revision.wrapping_add(1);
        let revision = self.liked.members_revision;
        let epoch = self.liked.epoch;
        let mutation_seq = self.liked.mutation_seq;
        // 新的成员快照会让旧详情使用的 ID 集合过期。
        self.liked.revision = self.liked.revision.wrapping_add(1);
        self.liked.details_loading = false;
        self.liked.members_state = HomeLoadState::Loading;
        self.liked.state = HomeLoadState::Loading;
        // 刷新期间保留旧 `song_ids`：切歌仍要从已喜欢的权威集合派生按钮状态。
        self.liked.song_cursor = 0;
        self.liked.more_loading = false;
        self.liked.more_error = None;
        self.liked.last_load = None;
        self.liked.visible = LIST_PAGE_STEP;
        self.liked.end_notice = false;
        self.library.last_list_scroll_load = None;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.liked_members_task = cx.spawn(async move |_, cx| {
            let result =
                offload_request(
                    async move { service.liked_song_ids(&UserRequest::new(uid)).await },
                )
                .await;
            let _ = view.update(cx, |this, cx| {
                if this.liked.epoch != epoch || this.liked.members_revision != revision {
                    return;
                }
                match result {
                    Ok(ids) => {
                        if this.liked.mutation_seq != mutation_seq {
                            // 拉取期间有点赞写入：本次快照可能已过期，
                            // 由写回路径触发的新一轮成员加载接管。
                            return;
                        }
                        this.liked.song_ids = ids;
                        this.liked.members_state = HomeLoadState::Ready;
                        let current_song_id = this.shared.read(cx).player().song_id();
                        this.sync_favorite(current_song_id);
                        this.maybe_load_liked_details(cx);
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Liked song ids failed: {error}");
                        let message = error.to_string();
                        this.liked.members_state = HomeLoadState::Failed(message.clone());
                        this.liked.state = HomeLoadState::Failed(message);
                    }
                }
                cx.notify();
            });
        });
    }

    /// 收藏页详情：红心歌单排序 + 前 200 首详情。依赖成员快照与歌单列表，
    /// 但成员快照本身不等这一步，心形不会被详情请求拖慢。
    pub(crate) fn maybe_load_liked_details(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.liked.members_state, HomeLoadState::Ready) || self.liked.details_loading {
            return;
        }
        // 歌单列表仍在解析红心 ID 时先等一轮，避免收藏页退回未排序顺序。
        if matches!(self.catalog.state, HomeLoadState::Loading) {
            return;
        }
        let Some(uid) = self.home.user.as_ref().map(|user| user.uid) else {
            return;
        };
        self.song_row_cache.clear();
        self.liked.details_loading = true;
        let revision = self.liked.revision;
        let epoch = self.liked.epoch;
        let mutation_seq = self.liked.mutation_seq;
        let liked_ids = self.liked.song_ids.clone();
        // `Some(None)` 表示已确认没有红心歌单；`None` 表示前 60 个歌单里没找到，
        // 详情阶段再全量探测一次，保持与旧加载路径一致的排序回退。
        let favorite_playlist: Option<Option<u64>> = self
            .catalog
            .favorite_playlist_known
            .then_some(self.catalog.favorite_playlist_id);
        self.liked.state = HomeLoadState::Loading;
        self.liked.song_cursor = 0;
        self.liked.more_loading = false;
        self.liked.more_error = None;
        self.liked.last_load = None;
        self.liked.visible = LIST_PAGE_STEP;
        self.liked.end_notice = false;
        self.library.last_list_scroll_load = None;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.liked_details_task = cx.spawn(async move |_, cx| {
            let result: Result<(Vec<u64>, Vec<Song>), ServiceError> = offload_request(async move {
                let favorite_id = match favorite_playlist {
                    Some(known) => known,
                    None => {
                        let request = UserPlaylistRequest::new(uid).with_page(1000, 0);
                        match service.favorite_playlist_id(&request).await {
                            Ok(id) => id,
                            Err(error)
                                if matches!(
                                    &error,
                                    ServiceError::AuthRequired(_)
                                        | ServiceError::Api { code: 301, .. }
                                ) =>
                            {
                                return Err(error);
                            }
                            Err(error) => {
                                eprintln!("Favorite playlist lookup failed: {error}");
                                None
                            }
                        }
                    }
                };
                let ids = match favorite_id {
                    Some(playlist_id) if !liked_ids.is_empty() => {
                        match service
                            .playlist_detail(&PlaylistDetailRequest::new(playlist_id))
                            .await
                        {
                            Ok(detail) => ordered_liked_song_ids_from(&liked_ids, &detail),
                            Err(error)
                                if matches!(
                                    &error,
                                    ServiceError::AuthRequired(_)
                                        | ServiceError::Api { code: 301, .. }
                                ) =>
                            {
                                return Err(error);
                            }
                            Err(error) => {
                                eprintln!("Favorite playlist detail failed: {error}");
                                liked_ids
                            }
                        }
                    }
                    _ => liked_ids,
                };
                let shown: Vec<u64> = ids.iter().take(LIKED_DETAIL_LIMIT).copied().collect();
                let songs = service
                    .songs_by_ids_report(&shown)
                    .await?
                    .into_complete_songs()?;
                Ok((ids, songs))
            })
            .await;
            let _ = view.update(cx, |this, cx| {
                if this.liked.epoch != epoch || this.liked.revision != revision {
                    return;
                }
                this.liked.details_loading = false;
                if this.liked.mutation_seq != mutation_seq {
                    // 已有更新的本地点赞写入，旧快照不能把它们覆盖回去。
                    this.liked.state = HomeLoadState::Ready;
                    let current = this.shared.read(cx).player().song_id();
                    this.sync_favorite(current);
                    cx.notify();
                    return;
                }
                match result {
                    Ok((ids, songs)) => {
                        this.liked.song_ids = ids;
                        this.liked.songs = songs;
                        // 游标按 ID 推进：接口返回的详情可能缺项，不能用歌曲数当游标。
                        this.liked.song_cursor = this.liked.song_ids.len().min(LIKED_DETAIL_LIMIT);
                        this.liked.more_loading = false;
                        this.liked.more_error = None;
                        this.liked.state = HomeLoadState::Ready;
                        let current_song_id = this.shared.read(cx).player().song_id();
                        this.sync_favorite(current_song_id);
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("Liked songs failed: {error}");
                        this.liked.state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 收藏页失败重试：成员快照失败时先重拉成员，只有详情失败时只重拉详情。
    pub(crate) fn retry_liked_songs(&mut self, cx: &mut Context<Self>) {
        if matches!(self.liked.members_state, HomeLoadState::Ready) {
            self.reload_liked_details(cx);
        } else {
            self.load_liked_members(cx);
        }
    }

    /// 成员快照已就绪但详情未跟上时，作废旧详情并重新拉取。
    pub(crate) fn reload_liked_details(&mut self, cx: &mut Context<Self>) {
        self.liked.revision = self.liked.revision.wrapping_add(1);
        self.liked.details_loading = false;
        self.liked.state = HomeLoadState::Loading;
        self.liked.song_cursor = 0;
        self.liked.more_loading = false;
        self.liked.more_error = None;
        self.liked.last_load = None;
        self.liked.visible = LIST_PAGE_STEP;
        self.liked.end_notice = false;
        self.maybe_load_liked_details(cx);
    }

    /// 喜欢列表还有未展开详情的 ID 时可以继续补页。
    /// 首次详情未就绪时不能补页：首屏行还没建立，游标推进会让两者互相覆盖。
    pub(crate) fn liked_can_advance(&self) -> bool {
        matches!(self.liked.state, HomeLoadState::Ready)
            && !self.liked.details_loading
            && !self.liked.more_loading
            && !self.liked.end_notice
            && self.liked.more_error.is_none()
            && self.liked.song_cursor < self.liked.song_ids.len()
    }

    /// 把下一页喜欢的歌曲 ID 补成详情；虚拟列表滚到接近末尾时自动调用。
    pub(crate) fn advance_liked_cursor(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.liked_can_advance() {
            return false;
        }
        let start = self.liked.song_cursor;
        let end = (start + LIKED_DETAIL_PAGE).min(self.liked.song_ids.len());
        let ids = self.liked.song_ids[start..end].to_vec();
        self.liked.more_loading = true;
        self.liked.more_error = None;
        self.liked.last_load = Some(Instant::now());
        let revision = self.liked.revision;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.likes_task = cx.spawn(async move |_, cx| {
            let result = offload_request(async move {
                service
                    .songs_by_ids_report(&ids)
                    .await?
                    .into_complete_songs()
            })
            .await;
            let _ = view.update(cx, |this, cx| {
                this.liked.more_loading = false;
                if this.liked.revision != revision {
                    return;
                }
                match result {
                    Ok(songs) => {
                        let added = songs.len();
                        this.liked.song_cursor = end;
                        this.liked.songs.extend(songs);
                        // 按钮模式一次点击就应看到新行；滚动模式在底部同样立即补显，
                        // 避免“数据已到但界面还停在旧长度”的空窗。
                        let immediate = this.use_button_load() || this.content_near_bottom();
                        this.liked.visible = visible_after_append(
                            immediate,
                            this.liked.visible,
                            this.liked.songs.len(),
                        );
                        this.liked.end_notice = end_notice_for_result(
                            added,
                            this.liked.song_cursor < this.liked.song_ids.len(),
                        );
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("More liked songs failed: {error}");
                        this.liked.more_error = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        });
        true
    }

    /// 列表复用页面滚动条：滚到阈值就推进喜欢列表的下一页。
    pub(crate) fn maybe_load_liked_more(&mut self, cx: &mut Context<Self>) {
        let viewing_liked = self.router.page() == NavPage::Favorites;
        if !should_auto_load(
            self.settings_ui.load_more_on_scroll,
            self.page_forces_button_load(),
            viewing_liked && self.content_near_bottom(),
            self.liked.more_loading,
            self.liked
                .last_load
                .is_some_and(|at| at.elapsed() < LOAD_MORE_THROTTLE),
        ) {
            return;
        }
        // 失败后允许继续滚动重试，但要留出冷却时间避免逐帧重发。
        if self.liked.more_error.is_some()
            && self
                .liked
                .last_load
                .is_some_and(|at| at.elapsed() < Duration::from_secs(3))
        {
            return;
        }
        self.liked.more_error = None;
        self.advance_liked_cursor(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: u64, cover: Option<&str>) -> Song {
        Song::new(id, format!("song {id}"), "artist", Duration::from_secs(60)).with_meta(
            String::new(),
            cover.map(str::to_string),
            None,
        )
    }

    #[test]
    fn first_liked_cover_returns_first_song_cover() {
        let songs = vec![song(7, Some("https://example.com/7.jpg")), song(8, None)];
        assert_eq!(
            first_liked_cover(&songs),
            Some(("https://example.com/7.jpg", 7))
        );
    }

    #[test]
    fn first_liked_cover_none_when_no_songs() {
        assert_eq!(first_liked_cover(&[]), None);
    }

    #[test]
    fn first_liked_cover_none_when_cover_empty() {
        let songs = vec![song(7, Some(""))];
        assert_eq!(first_liked_cover(&songs), None);
        let songs = vec![song(7, None)];
        assert_eq!(first_liked_cover(&songs), None);
    }
}
