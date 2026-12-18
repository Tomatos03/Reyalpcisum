//! 搜索页视图。

use std::ops::Range;
use std::rc::Rc;

use rust_i18n::t;

use gpui::base::{h_flex, StyledExt as _, VirtualListScrollHandle};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;
use gpui::rgb;

use gpui::{
    div, img, AnyElement, Context, ElementId, Entity, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, MouseButton, ObjectFit, ParentElement as _, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};

use std::time::{Duration, Instant};

use reyalpcisum_core::library::model::Song as CoreSong;
use reyalpcisum_core::service::catalog::{CatalogAlbum, CatalogPlaylist};
use reyalpcisum_core::service::dto::{
    SearchAlbum as CoreSearchAlbum, SearchPlaylist as CoreSearchPlaylist,
};

use reyalpcisum_core::service::dto::{SearchRequest, SearchType};
use reyalpcisum_core::service::music::ServiceError;

use crate::image_cache::BoundedImageCache;
use crate::load::{end_notice_for_result, should_auto_load, LOAD_MORE_THROTTLE};
use crate::runtime;

// 尺寸使用固定逻辑像素 token；响应式布局按断点和可用宽度调整。
use super::super::metrics as m;
use super::super::smooth_scroll::SmoothScroll;
use super::super::state::{
    format_duration, ArtistRef, CollectionKind, FollowTarget, SearchFilter, UserRef,
};
use super::super::AppShell;
use crate::state::{
    NavPage, SearchStatus, SEARCH_PAGE_ALBUMS, SEARCH_PAGE_ARTISTS, SEARCH_PAGE_PLAYLISTS,
    SEARCH_PAGE_SONGS, SEARCH_PAGE_USERS,
};
use gpui::px;
use gpui::Task;

use crate::component::*;
use crate::component::{FollowState, ProfileCard};

impl AppShell {
    pub(super) fn render_search_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
        let cover_grid = layout.cover_grid(m::PAGE_MAX_WIDTH);
        // 歌手/用户资料卡共用同一套几何，行高必须与组件实际高度一致。
        let profile_content_width = layout.content_width_capped(m::PAGE_MAX_WIDTH);
        let profile_columns = m::profile_columns(profile_content_width);
        let profile_card_width = m::profile_card_width(profile_content_width, profile_columns);
        let profile_avatar_size = m::profile_avatar_size(small, profile_card_width);
        let profile_row_height = m::profile_card_row_height(small, profile_card_width);
        // 视图模型只在搜索结果变化时转换一次；翻页后已加载数量变化也会失效。
        let mut cache = self.search.song_views.borrow_mut();
        let songs = match cache.as_ref() {
            Some((revision, len, data))
                if *revision == self.search.revision && *len == self.search.songs.len() =>
            {
                data.clone()
            }
            _ => {
                let data = Rc::new(
                    self.search
                        .songs
                        .iter()
                        .map(search_song_view)
                        .collect::<Vec<_>>(),
                );
                *cache = Some((self.search.revision, self.search.songs.len(), data.clone()));
                data
            }
        };
        drop(cache);
        let song_total = self.search.song_count as usize;
        let album_total = self.search.album_count as usize;
        let artist_total = self.search.artist_count as usize;
        let playlist_total = self.search.playlist_count as usize;
        let user_total = self.search.user_count as usize;

        let songs_empty = songs.is_empty();
        let albums_empty = self.search.albums.is_empty();
        let artists_empty = self.search.artists.is_empty();
        let playlists_empty = self.search.playlists.is_empty();
        let users_empty = self.search.users.is_empty();
        let no_results =
            songs_empty && albums_empty && artists_empty && playlists_empty && users_empty;
        let current_empty = match self.search.filter {
            SearchFilter::All => false,
            SearchFilter::Songs => songs_empty,
            SearchFilter::Albums => albums_empty,
            SearchFilter::Artists => artists_empty,
            SearchFilter::Playlists => playlists_empty,
            SearchFilter::Users => users_empty,
        };

        let title = if self.search.query.trim().is_empty() {
            t!("search.results").to_string()
        } else {
            t!("search.results_for", query = self.search.query.as_str()).to_string()
        };
        let empty_hint = if self.search.query.trim().is_empty() {
            t!("search.hint").to_string()
        } else {
            t!("search.no_results_hint").to_string()
        };
        let summary =
            (matches!(self.search.status, SearchStatus::Idle) && !no_results).then(|| {
                t!(
                    "search.results_summary",
                    songs = self.search.song_count,
                    albums = self.search.album_count,
                    artists = self.search.artist_count,
                    playlists = self.search.playlist_count,
                    users = self.search.user_count
                )
                .to_string()
            });

        let tab = |cx: &mut Context<Self>,
                   _window: &mut Window,
                   id: &'static str,
                   label: &str,
                   filter: SearchFilter| {
            PillButton::new(id, label)
                .active(self.search.filter == filter)
                .padding_x(12.0)
                .text_size(11.0)
                .on_click(cx.listener(move |this, _, _window, cx| {
                    if this.search.filter == filter {
                        return;
                    }
                    this.search.filter = filter;
                    // 切换结果区后旧的“已到底”提示不再适用。
                    this.search.song_end_notice = false;
                    this.search.album_end_notice = false;
                    this.search.artist_end_notice = false;
                    this.search.playlist_end_notice = false;
                    this.search.user_end_notice = false;
                    // 单曲结果由虚拟列表的可见区间推进游标，其余区块走各自的分页。
                    cx.notify();
                }))
        };

        let mut body = div()
            .v_flex()
            .w_full()
            .gap(px(0.0))
            .child(
                heading(
                    cx,
                    layout,
                    Some(&t!("search.title")),
                    &title,
                    summary.as_deref(),
                    None,
                )
                .into_any_element(),
            )
            .child(
                h_flex()
                    .w_full()
                    .gap(px(7.0))
                    .mb(px(20.0))
                    .child(tab(
                        cx,
                        window,
                        "search-tab-all",
                        &t!("search.filter_all"),
                        SearchFilter::All,
                    ))
                    .child(tab(
                        cx,
                        window,
                        "search-tab-songs",
                        &t!("nav.songs"),
                        SearchFilter::Songs,
                    ))
                    .child(tab(
                        cx,
                        window,
                        "search-tab-albums",
                        &t!("nav.albums"),
                        SearchFilter::Albums,
                    ))
                    .child(tab(
                        cx,
                        window,
                        "search-tab-artists",
                        &t!("search.filter_artists"),
                        SearchFilter::Artists,
                    ))
                    .child(tab(
                        cx,
                        window,
                        "search-tab-playlists",
                        &t!("search.filter_playlists"),
                        SearchFilter::Playlists,
                    ))
                    .child(tab(
                        cx,
                        window,
                        "search-tab-users",
                        &t!("search.filter_users"),
                        SearchFilter::Users,
                    )),
            );

        if matches!(self.search.status, SearchStatus::Loading) {
            return body.child(content_skeleton(
                cx,
                ContentSkeleton::Songs { rows: 5, small },
                &t!("search.searching"),
            ));
        }

        if let SearchStatus::Failed(error) = &self.search.status {
            let retry = link_button(cx, "search-retry", &t!("common.retry"))
                .on_click(cx.listener(|this, _, _, cx| {
                    let query = this.search.query.clone();
                    this.start_search(query, cx);
                }))
                .into_any_element();
            return body.child(content_error_state(cx, error, Some(retry)));
        }

        if no_results || current_empty {
            return body.child(content_empty_state(
                cx,
                "⌕",
                &t!("search.no_results"),
                &empty_hint,
                None,
            ));
        }

        if matches!(self.search.filter, SearchFilter::All | SearchFilter::Songs) && !songs_empty {
            let limit = self.search.song_cursor.min(songs.len());
            let rows = windowed_search_song_list(
                self,
                cx,
                &self.smooth_scroll,
                window,
                songs.clone(),
                limit,
                self.scroll.search_song_scroll.clone(),
                layout.compact_song_rows(),
            );
            let show_song_end = self.search.song_end_notice && !songs.is_empty();
            let song_section = div()
                .mb(px(28.0))
                .v_flex()
                .child(search_result_heading(cx, &t!("nav.songs"), song_total))
                .child(song_head(small, false))
                .child(rows)
                .when(show_song_end, |el| {
                    el.child(load_more_end_row(&t!("load_more.end")))
                })
                .when(
                    !show_song_end
                        && self.use_button_load()
                        && self.search_can_advance(Some(SearchFilter::Songs)),
                    |el| {
                        el.child(load_more_row(
                            load_more_button(
                                "search-songs-load-more",
                                self.search.song_more_loading,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_more_search(SearchFilter::Songs, cx)
                            })),
                        ))
                    },
                );
            body = body.child(song_section);
        }

        if matches!(self.search.filter, SearchFilter::All | SearchFilter::Albums) && !albums_empty {
            // 只转换当前游标截断后的专辑；缓存键含 revision/展示数量/已加载数量。
            let album_loaded = self.search.albums.len();
            let album_visible_count = self.search.album_cursor.min(album_loaded);
            let album_views = {
                let mut cache = self.search.album_views.borrow_mut();
                match cached_search_album_views(
                    &*cache,
                    self.search.revision,
                    album_visible_count,
                    album_loaded,
                ) {
                    Some(views) => views,
                    None => {
                        let views = Rc::new(
                            self.search
                                .albums
                                .iter()
                                .take(album_visible_count)
                                .map(search_album_view)
                                .collect::<Vec<_>>(),
                        );
                        *cache = Some((
                            self.search.revision,
                            album_visible_count,
                            album_loaded,
                            views.clone(),
                        ));
                        views
                    }
                }
            };
            let show_album_end = self.search.album_end_notice && !self.search.albums.is_empty();
            let album_section = div()
                .mb(px(28.0))
                .v_flex()
                .child(search_result_heading(cx, &t!("nav.albums"), album_total))
                .child(windowed_search_album_grid(
                    self,
                    cx,
                    &self.smooth_scroll,
                    window,
                    cover_grid.columns,
                    cover_grid.card_width,
                    album_views,
                    self.scroll.search_album_scroll.clone(),
                ))
                .when(show_album_end, |el| {
                    el.child(load_more_end_row(&t!("load_more.end")))
                })
                .when(
                    !show_album_end
                        && self.use_button_load()
                        && self.search_can_advance(Some(SearchFilter::Albums)),
                    |el| {
                        el.child(load_more_row(
                            load_more_button(
                                "search-albums-load-more",
                                self.search.album_more_loading,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_more_search(SearchFilter::Albums, cx)
                            })),
                        ))
                    },
                );
            body = body.child(album_section);
        }

        if matches!(
            self.search.filter,
            SearchFilter::All | SearchFilter::Artists
        ) && !artists_empty
        {
            let artist_loaded = self.search.artists.len();
            let artist_visible_count = self.search.artist_cursor.min(artist_loaded);
            let show_artist_end = self.search.artist_end_notice && !self.search.artists.is_empty();
            let artist_section = div()
                .mb(px(28.0))
                .v_flex()
                .child(search_result_heading(
                    cx,
                    &t!("search.filter_artists"),
                    artist_total,
                ))
                .child(windowed_search_artist_grid(
                    self,
                    cx,
                    &self.smooth_scroll,
                    window,
                    profile_columns,
                    profile_card_width,
                    profile_avatar_size,
                    profile_row_height,
                    artist_visible_count,
                    self.scroll.search_artist_scroll.clone(),
                ))
                .when(show_artist_end, |el| {
                    el.child(load_more_end_row(&t!("load_more.end")))
                })
                .when(
                    !show_artist_end
                        && self.use_button_load()
                        && self.search_can_advance(Some(SearchFilter::Artists)),
                    |el| {
                        el.child(load_more_row(
                            load_more_button(
                                "search-artists-load-more",
                                self.search.artist_more_loading,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_more_search(SearchFilter::Artists, cx)
                            })),
                        ))
                    },
                );
            body = body.child(artist_section);
        }

        if matches!(
            self.search.filter,
            SearchFilter::All | SearchFilter::Playlists
        ) && !playlists_empty
        {
            // 歌单需要先转换成共享卡片模型；缓存键与专辑区块保持一致。
            let playlist_loaded = self.search.playlists.len();
            let playlist_visible_count = self.search.playlist_cursor.min(playlist_loaded);
            let playlist_views = {
                let mut cache = self.search.playlist_views.borrow_mut();
                match cached_search_playlist_views(
                    &*cache,
                    self.search.revision,
                    playlist_visible_count,
                    playlist_loaded,
                ) {
                    Some(views) => views,
                    None => {
                        let views = Rc::new(
                            self.search
                                .playlists
                                .iter()
                                .take(playlist_visible_count)
                                .map(search_playlist_view)
                                .collect::<Vec<_>>(),
                        );
                        *cache = Some((
                            self.search.revision,
                            playlist_visible_count,
                            playlist_loaded,
                            views.clone(),
                        ));
                        views
                    }
                }
            };
            let show_playlist_end =
                self.search.playlist_end_notice && !self.search.playlists.is_empty();
            let playlist_section = div()
                .mb(px(28.0))
                .v_flex()
                .child(search_result_heading(
                    cx,
                    &t!("search.filter_playlists"),
                    playlist_total,
                ))
                .child(windowed_search_playlist_grid(
                    self,
                    cx,
                    &self.smooth_scroll,
                    window,
                    cover_grid.columns,
                    cover_grid.card_width,
                    playlist_views,
                    self.scroll.search_playlist_scroll.clone(),
                ))
                .when(show_playlist_end, |el| {
                    el.child(load_more_end_row(&t!("load_more.end")))
                })
                .when(
                    !show_playlist_end
                        && self.use_button_load()
                        && self.search_can_advance(Some(SearchFilter::Playlists)),
                    |el| {
                        el.child(load_more_row(
                            load_more_button(
                                "search-playlists-load-more",
                                self.search.playlist_more_loading,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_more_search(SearchFilter::Playlists, cx)
                            })),
                        ))
                    },
                );
            body = body.child(playlist_section);
        }

        if matches!(self.search.filter, SearchFilter::All | SearchFilter::Users) && !users_empty {
            let user_loaded = self.search.users.len();
            let user_visible_count = self.search.user_cursor.min(user_loaded);
            let user_rows = windowed_search_user_grid(
                self,
                cx,
                &self.smooth_scroll,
                window,
                profile_columns,
                profile_card_width,
                profile_avatar_size,
                profile_row_height,
                user_visible_count,
                self.scroll.search_user_scroll.clone(),
            );
            let show_user_end = self.search.user_end_notice && !self.search.users.is_empty();
            let user_section = div()
                .mb(px(28.0))
                .v_flex()
                .child(search_result_heading(
                    cx,
                    &t!("search.filter_users"),
                    user_total,
                ))
                .child(user_rows)
                .when(show_user_end, |el| {
                    el.child(load_more_end_row(&t!("load_more.end")))
                })
                .when(
                    !show_user_end
                        && self.use_button_load()
                        && self.search_can_advance(Some(SearchFilter::Users)),
                    |el| {
                        el.child(load_more_row(
                            load_more_button(
                                "search-users-load-more",
                                self.search.user_more_loading,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.load_more_search(SearchFilter::Users, cx)
                            })),
                        ))
                    },
                );
            body = body.child(user_section);
        }

        body
    }
}

pub(crate) struct SearchSong {
    id: u64,
    title: SharedString,
    artist: SharedString,
    artist_id: Option<u64>,
    album: SharedString,
    published: SharedString,
    thumbnail_url: Option<SharedString>,
    duration: SharedString,
    mark: SharedString,
    color: Hsla,
}

/// 用 ID 派生一个稳定的单色封面占位，避免为真实结果编造封面色值。
fn cover_color(id: u64) -> Hsla {
    const COLORS: [u32; 4] = [0x303035, 0x45454B, 0x5A5A61, 0x77777E];
    let index = (id % COLORS.len() as u64) as usize;
    Hsla::from(rgb(COLORS[index]))
}

fn cover_mark(text: &str, fallback: char, suffix: &str) -> String {
    let initial = text
        .chars()
        .find(|c| !c.is_whitespace())
        .unwrap_or(fallback)
        .to_uppercase()
        .next()
        .unwrap_or(fallback);
    format!("{initial}{suffix}")
}

/// 把接口返回的 Unix 毫秒转为 `YYYY-MM-DD`，不引入额外日期依赖。
fn format_publish_date(millis: Option<u64>) -> String {
    let Some(millis) = millis.filter(|value| *value > 0) else {
        return "—".to_string();
    };
    let days = (millis / 86_400_000) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    format!(
        "{:04}-{:02}-{:02}",
        year + i64::from(month <= 2),
        month,
        day
    )
}

fn search_song_view(song: &CoreSong) -> SearchSong {
    let title = song.title().to_string();
    SearchSong {
        id: song.id(),
        mark: cover_mark(&title, '♪', "").into(),
        color: cover_color(song.id()),
        title: title.clone().into(),
        artist: song.artist().into(),
        artist_id: song.artist_id(),
        album: if song.album().is_empty() {
            "—".into()
        } else {
            song.album().into()
        },
        published: format_publish_date(song.publish_time_ms()).into(),
        // 保留空串为 Some("")，与原来的缩略图回退行为一致。
        thumbnail_url: song
            .cover_url()
            .map(crate::image_url::row)
            .map(SharedString::from),
        duration: format_duration(song.duration()).into(),
    }
}

type SearchAlbumViews = Rc<Vec<CatalogAlbum>>;

/// 搜索结果直接转成共享卡片使用的专辑模型，封面只传原始 URL，
/// 缩略尺寸由共享卡片统一请求。
fn search_album_view(album: &CoreSearchAlbum) -> CatalogAlbum {
    CatalogAlbum {
        id: album.id,
        name: album.name.clone(),
        artist: album.artist.name.clone(),
        artist_id: album.artist.id,
        cover_url: album.cover_url.clone().unwrap_or_default(),
        track_count: album.track_count,
    }
}

/// 缓存键只由 revision、当前展示数量与已加载数量组成；任一变化都必须重建。
fn cached_search_album_views(
    cache: &Option<(u64, usize, usize, SearchAlbumViews)>,
    revision: u64,
    count: usize,
    loaded: usize,
) -> Option<SearchAlbumViews> {
    match cache {
        Some((cached_revision, cached_count, cached_loaded, views))
            if *cached_revision == revision
                && *cached_count == count
                && *cached_loaded == loaded =>
        {
            Some(views.clone())
        }
        _ => None,
    }
}

type SearchPlaylistViews = Rc<Vec<CatalogPlaylist>>;

/// 搜索结果歌单使用共享卡片模型；接口未提供更新时间与收藏标记。
fn search_playlist_view(playlist: &CoreSearchPlaylist) -> CatalogPlaylist {
    CatalogPlaylist {
        id: playlist.id,
        name: playlist.name.clone(),
        cover_url: playlist.cover_url.clone().unwrap_or_default(),
        track_count: playlist.track_count,
        update_time: 0,
        is_liked: false,
        creator_id: 0,
    }
}

/// 与专辑缓存同构：revision、当前展示数量或已加载数量任一变化都重建。
fn cached_search_playlist_views(
    cache: &Option<(u64, usize, usize, SearchPlaylistViews)>,
    revision: u64,
    count: usize,
    loaded: usize,
) -> Option<SearchPlaylistViews> {
    match cache {
        Some((cached_revision, cached_count, cached_loaded, views))
            if *cached_revision == revision
                && *cached_count == count
                && *cached_loaded == loaded =>
        {
            Some(views.clone())
        }
        _ => None,
    }
}

fn search_result_heading(
    cx: &mut Context<AppShell>,
    title: &str,
    count: usize,
) -> impl IntoElement {
    h_flex()
        .mb(px(12.0))
        .gap(px(8.0))
        .items_center()
        .child(
            div()
                .text_size(m::text_px(14.0))
                .font_weight(FontWeight(660.0))
                .child(title.to_string()),
        )
        .child(note_text(cx, &count.to_string()))
}

fn search_song_row(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    images: &Entity<BoundedImageCache>,
    song: &SearchSong,
    small: bool,
) -> Button {
    let key = format!("search-result-song-{}", song.id);
    let t = page_hover_t(&key, window, cx, 260);
    let _view = cx.entity();
    let bg = m::mix(cx.theme().transparent, m::hover_black(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(m::button_neutral_foreground_hover())
        .hover(bg)
        .active(m::active_black())
        .shadow(false);
    let label = t!("common.play_title", title = song.title.as_ref()).to_string();
    let cover_color = song.color;
    let cover_mark = song.mark.clone();
    let artist_element: AnyElement = match song.artist_id.filter(|_| !song.artist.is_empty()) {
        Some(artist_id) => {
            let click_name = song.artist.to_string();
            div()
                .id(ElementId::Name(
                    format!("search-song-artist-{}", song.id).into(),
                ))
                .mt(px(4.0))
                .max_w_full()
                .truncate()
                .text_size(m::text_px(10.0))
                .text_color(m::muted())
                .cursor_pointer()
                .hover(|style| style.text_color(m::blue()))
                .active(|style| style.opacity(0.7))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.go_to_artist(
                        ArtistRef {
                            id: artist_id,
                            name: click_name.clone(),
                            avatar_url: String::new(),
                        },
                        cx,
                    );
                }))
                .child(song.artist.clone())
                .into_any_element()
        }
        None => div()
            .mt(px(4.0))
            .w_full()
            .truncate()
            .text_size(m::text_px(10.0))
            .text_color(m::muted())
            .child(song.artist.clone())
            .into_any_element(),
    };

    let mut row = h_flex().w_full().items_center().gap(px(15.0)).child(
        h_flex()
            .min_w(px(if small { 0.0 } else { 190.0 }))
            .flex_1()
            .items_center()
            .gap(px(11.0))
            .child(match song.thumbnail_url.clone() {
                Some(url) => img(url)
                    .image_cache(images)
                    .id(("search-song-cover", song.id))
                    .w(px(song_cover_size(small)))
                    .h(px(song_cover_size(small)))
                    .rounded(m::radius_sm())
                    .object_fit(ObjectFit::Cover)
                    .with_fallback({
                        let mark = cover_mark;
                        move || {
                            div()
                                .w(px(song_cover_size(small)))
                                .h(px(song_cover_size(small)))
                                .rounded(m::radius_sm())
                                .bg(cover_color)
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(m::text_px(11.0))
                                .font_weight(FontWeight(700.0))
                                .text_color(m::cover_white())
                                .child(mark.clone())
                                .into_any_element()
                        }
                    })
                    .into_any_element(),
                None => div()
                    .w(px(song_cover_size(small)))
                    .h(px(song_cover_size(small)))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(m::radius_sm())
                    .bg(song.color)
                    .text_size(m::text_px(11.0))
                    .font_weight(FontWeight(700.0))
                    .text_color(m::cover_white())
                    .child(song.mark.clone())
                    .into_any_element(),
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .v_flex()
                    .items_start()
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(m::text_px(11.0))
                            .font_weight(FontWeight(650.0))
                            .child(song.title.clone()),
                    )
                    .child(artist_element),
            ),
    );
    if !small {
        row = row
            .child(
                div()
                    .w(px(180.0))
                    .min_w(px(120.0))
                    .truncate()
                    .text_size(m::text_px(10.0))
                    .text_color(m::muted())
                    .child(song.album.clone()),
            )
            .child(
                div()
                    .w(px(170.0))
                    .min_w(px(110.0))
                    .truncate()
                    .text_size(m::text_px(10.0))
                    .text_color(m::muted())
                    .child(song.published.clone()),
            );
    }
    row = row.child(
        div()
            .w(px(if small { 50.0 } else { 54.0 }))
            .flex_shrink_0()
            .text_right()
            .text_size(m::text_px(10.0))
            .text_color(m::muted())
            .child(song.duration.clone()),
    );

    let song_id = song.id;
    Button::new(key.clone())
        .custom(variant)
        .accessibility_label(label)
        .w_full()
        .h(px(song_row_height(small)))
        .px(px(12.0))
        .py(px(if small { 3.0 } else { 5.0 }))
        .rounded(m::radius_md())
        .on_hover(page_hover(&key))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.play_search_song(song_id, cx);
            cx.notify();
        }))
        .child(row)
}

/// 单曲结果使用页面滚动窗口化；列表本身不创建内层滚动条。
fn windowed_search_song_list(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    songs: Rc<Vec<SearchSong>>,
    visible: usize,
    scroll: VirtualListScrollHandle,
    small: bool,
) -> AnyElement {
    let row_height = px(song_row_height(small));
    windowed_rows(
        view,
        cx,
        smooth,
        window,
        WindowedListSpec {
            id: "search-songs-windowed",
            scroll,
            geometry: RowGeometry::uniform(row_height, visible),
            columns: 1,
        },
        move |this, visible_range: Range<usize>, window, cx| {
            let visible = visible.min(songs.len());
            songs
                .iter()
                .take(visible)
                .enumerate()
                .filter(|(index, _)| visible_range.contains(index))
                .map(|(_, song)| {
                    search_song_row(cx, window, &this.images, song, small).into_any_element()
                })
                .collect()
        },
    )
}

/// 专辑网格跟随页面滚动窗口化，保留完整高度但不再创建内部滚动区。
fn windowed_search_album_grid(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    columns: usize,
    max_width: f32,
    views: SearchAlbumViews,
    scroll: VirtualListScrollHandle,
) -> AnyElement {
    let columns = columns.max(1);
    let rows = views.len().div_ceil(columns);
    let row_height =
        cover_grid_uniform_row_height(max_width, CoverTextLayout::album(), COVER_GRID_ROW_GAP);
    let geometry = RowGeometry::uniform(row_height, rows);
    windowed_rows(
        view,
        cx,
        smooth,
        window,
        WindowedListSpec {
            id: "search-albums-windowed",
            scroll,
            geometry,
            columns,
        },
        move |this, visible_range: Range<usize>, _window, cx| {
            // 可见行起点必然是 columns 的整数倍，直接按行切片即可。
            let start = (visible_range.start * columns).min(views.len());
            let end = (visible_range.end * columns).min(views.len());
            if start >= end {
                return Vec::new();
            }
            views[start..end]
                .chunks(columns)
                .map(|chunk| {
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_start()
                        .gap(px(COVER_GRID_COMPACT_GAP))
                        .children(chunk.iter().map(|album| {
                            let playing =
                                this.is_collection_playing(CollectionKind::Album, album.id, cx);
                            content_album_card(
                                cx,
                                &this.images,
                                album,
                                "search-albums",
                                max_width,
                                playing,
                                false,
                            )
                        }))
                        .into_any_element()
                })
                .collect()
        },
    )
}

/// 歌手资料卡网格：圆形头像 + 关注按钮，仍由页面滚动驱动行窗口化。
#[allow(clippy::too_many_arguments)]
fn windowed_search_artist_grid(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    columns: usize,
    card_width: f32,
    avatar_size: f32,
    row_height: Pixels,
    visible: usize,
    scroll: VirtualListScrollHandle,
) -> AnyElement {
    let columns = columns.max(1);
    let rows = visible.div_ceil(columns);
    windowed_rows(
        view,
        cx,
        smooth,
        window,
        WindowedListSpec {
            id: "search-artists-windowed",
            scroll,
            geometry: RowGeometry::uniform(row_height, rows),
            columns,
        },
        move |this, visible_range: Range<usize>, _window, cx| {
            let visible = visible.min(this.search.artists.len());
            let start = (visible_range.start * columns).min(visible);
            let end = (visible_range.end * columns).min(visible);
            if start >= end {
                return Vec::new();
            }
            this.search.artists[start..end]
                .chunks(columns)
                .map(|chunk| {
                    // 行间距由 windowed_rows 的行槽位统一提供，这里不再叠加底边距。
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap(px(m::PROFILE_COLUMN_GAP))
                        .children(chunk.iter().map(|artist| {
                            let id = artist.id;
                            let target = FollowTarget::Artist(id);
                            let pending = this.search.follow_pending.contains(&target);
                            let follow = if pending {
                                FollowState::Pending
                            } else if artist.followed {
                                FollowState::Followed
                            } else {
                                FollowState::Idle
                            };
                            let avatar_url = artist
                                .avatar_url
                                .as_deref()
                                .filter(|url| !url.is_empty())
                                .map(SharedString::from);
                            let fallback = artist
                                .name
                                .chars()
                                .find(|c| !c.is_whitespace())
                                .unwrap_or('♪');
                            let click_name = artist.name.clone();
                            let click_avatar = artist.avatar_url.clone().unwrap_or_default();
                            ProfileCard::new(
                                id,
                                "search-artists",
                                artist.name.clone().into(),
                                avatar_url,
                                fallback,
                                avatar_size,
                                card_width,
                                this.images.clone(),
                            )
                            .follow(follow)
                            .follow_hovered(this.search.follow_hovered.contains(&target))
                            .on_follow_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.toggle_follow_artist(id, cx)
                                }),
                            )
                            .on_follow_hover(cx.listener(move |this, hovered, _, cx| {
                                let target = FollowTarget::Artist(id);
                                let changed = if *hovered {
                                    this.search.follow_hovered.insert(target)
                                } else {
                                    this.search.follow_hovered.remove(&target)
                                };
                                if changed {
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.go_to_artist(
                                        ArtistRef {
                                            id,
                                            name: click_name.clone(),
                                            avatar_url: click_avatar.clone(),
                                        },
                                        cx,
                                    );
                                },
                            ))
                        }))
                        .into_any_element()
                })
                .collect()
        },
    )
}

/// 歌单网格只接收已按游标截断的共享卡片模型，与专辑网格保持同一套几何。
fn windowed_search_playlist_grid(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    columns: usize,
    max_width: f32,
    views: SearchPlaylistViews,
    scroll: VirtualListScrollHandle,
) -> AnyElement {
    let columns = columns.max(1);
    let rows = views.len().div_ceil(columns);
    let row_height =
        cover_grid_uniform_row_height(max_width, CoverTextLayout::playlist(), COVER_GRID_ROW_GAP);
    let geometry = RowGeometry::uniform(row_height, rows);
    windowed_rows(
        view,
        cx,
        smooth,
        window,
        WindowedListSpec {
            id: "search-playlists-windowed",
            scroll,
            geometry,
            columns,
        },
        move |this, visible_range: Range<usize>, _window, cx| {
            let start = (visible_range.start * columns).min(views.len());
            let end = (visible_range.end * columns).min(views.len());
            if start >= end {
                return Vec::new();
            }
            views[start..end]
                .chunks(columns)
                .map(|chunk| {
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_start()
                        .gap(px(COVER_GRID_COMPACT_GAP))
                        .children(chunk.iter().map(|playlist| {
                            let playing = this.is_collection_playing(
                                CollectionKind::Playlist,
                                playlist.id,
                                cx,
                            );
                            content_playlist_card(
                                cx,
                                &this.images,
                                playlist,
                                "search-playlists",
                                max_width,
                                playing,
                            )
                        }))
                        .into_any_element()
                })
                .collect()
        },
    )
}

/// 用户资料卡网格：与歌手共用圆形卡片与页面滚动的行窗口化。
#[allow(clippy::too_many_arguments)]
fn windowed_search_user_grid(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    columns: usize,
    card_width: f32,
    avatar_size: f32,
    row_height: Pixels,
    visible: usize,
    scroll: VirtualListScrollHandle,
) -> AnyElement {
    let columns = columns.max(1);
    let rows = visible.div_ceil(columns);
    windowed_rows(
        view,
        cx,
        smooth,
        window,
        WindowedListSpec {
            id: "search-users-windowed",
            scroll,
            geometry: RowGeometry::uniform(row_height, rows),
            columns,
        },
        move |this, visible_range: Range<usize>, _window, cx| {
            let visible = visible.min(this.search.users.len());
            let start = (visible_range.start * columns).min(visible);
            let end = (visible_range.end * columns).min(visible);
            if start >= end {
                return Vec::new();
            }
            let self_uid = this.home.user.as_ref().map(|user| user.uid);
            this.search.users[start..end]
                .chunks(columns)
                .map(|chunk| {
                    // 行间距由 windowed_rows 的行槽位统一提供，这里不再叠加底边距。
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap(px(m::PROFILE_COLUMN_GAP))
                        .children(chunk.iter().map(|user| {
                            let id = user.uid;
                            let target = FollowTarget::User(id);
                            let pending = this.search.follow_pending.contains(&target);
                            let follow = if self_uid == Some(id) {
                                FollowState::Hidden
                            } else if pending {
                                FollowState::Pending
                            } else if user.followed {
                                FollowState::Followed
                            } else {
                                FollowState::Idle
                            };
                            let avatar_url = user
                                .avatar_url
                                .as_deref()
                                .filter(|url| !url.is_empty())
                                .map(SharedString::from);
                            let fallback = user
                                .nickname
                                .chars()
                                .find(|c| !c.is_whitespace())
                                .unwrap_or('♪');
                            let click_nickname = user.nickname.clone();
                            let click_avatar = user.avatar_url.clone().unwrap_or_default();
                            ProfileCard::new(
                                id,
                                "search-users",
                                user.nickname.clone().into(),
                                avatar_url,
                                fallback,
                                avatar_size,
                                card_width,
                                this.images.clone(),
                            )
                            .follow(follow)
                            .follow_hovered(this.search.follow_hovered.contains(&target))
                            .on_follow_click(
                                cx.listener(move |this, _, _, cx| this.toggle_follow_user(id, cx)),
                            )
                            .on_follow_hover(cx.listener(move |this, hovered, _, cx| {
                                let target = FollowTarget::User(id);
                                let changed = if *hovered {
                                    this.search.follow_hovered.insert(target)
                                } else {
                                    this.search.follow_hovered.remove(&target)
                                };
                                if changed {
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.go_to_user(
                                        UserRef {
                                            uid: id,
                                            nickname: click_nickname.clone(),
                                            avatar_url: click_avatar.clone(),
                                        },
                                        cx,
                                    );
                                },
                            ))
                        }))
                        .into_any_element()
                })
                .collect()
        },
    )
}

#[cfg(test)]
mod search_album_cache_tests {
    use super::*;

    fn album(id: u64) -> CatalogAlbum {
        CatalogAlbum {
            id,
            name: format!("专辑 {id}"),
            artist: "艺人".to_string(),
            artist_id: 0,
            cover_url: String::new(),
            track_count: 0,
        }
    }

    #[test]
    fn cache_hit_requires_same_revision_count_and_loaded_len() {
        let views: SearchAlbumViews = Rc::new(vec![album(1), album(2)]);
        let cache = Some((7, 2, 5, views));
        assert!(cached_search_album_views(&cache, 7, 2, 5).is_some());
        // 新搜索：revision 变化。
        assert!(cached_search_album_views(&cache, 8, 2, 5).is_none());
        // 游标推进：展示数量变化。
        assert!(cached_search_album_views(&cache, 7, 3, 5).is_none());
        // 防御性失效：已加载数量变化。
        assert!(cached_search_album_views(&cache, 7, 2, 6).is_none());
    }

    #[test]
    fn empty_cache_never_hits() {
        let cache: Option<(u64, usize, usize, SearchAlbumViews)> = None;
        assert!(cached_search_album_views(&cache, 0, 0, 0).is_none());
    }

    fn playlist(id: u64) -> CatalogPlaylist {
        CatalogPlaylist {
            id,
            name: format!("歌单 {id}"),
            cover_url: String::new(),
            track_count: 0,
            update_time: 0,
            is_liked: false,
            creator_id: 0,
        }
    }

    #[test]
    fn playlist_cache_hit_requires_same_revision_count_and_loaded_len() {
        let views: SearchPlaylistViews = Rc::new(vec![playlist(1), playlist(2)]);
        let cache = Some((7, 2, 5, views));
        assert!(cached_search_playlist_views(&cache, 7, 2, 5).is_some());
        assert!(cached_search_playlist_views(&cache, 8, 2, 5).is_none());
        assert!(cached_search_playlist_views(&cache, 7, 3, 5).is_none());
        assert!(cached_search_playlist_views(&cache, 7, 2, 6).is_none());
    }
}

/// 搜索命中的首次冷却时长，连续命中按 2 的幂递增。
const SEARCH_RATE_LIMIT_BASE_COOLDOWN: Duration = Duration::from_secs(10);
/// 搜索冷却上限，避免连续命中后无限等待。
const SEARCH_RATE_LIMIT_MAX_COOLDOWN: Duration = Duration::from_secs(300);

/// 连续被限流的搜索请求需要等待多久；命中次数越多等待越久，并封顶。
fn search_cooldown(strikes: u32) -> Duration {
    let factor = 1u32 << strikes.saturating_sub(1).min(5);
    (SEARCH_RATE_LIMIT_BASE_COOLDOWN * factor).min(SEARCH_RATE_LIMIT_MAX_COOLDOWN)
}

impl AppShell {
    /// 搜索是否仍在限流冷却中。
    fn search_rate_limited(&self) -> bool {
        self.search
            .rate_limit_until
            .is_some_and(|until| until > Instant::now())
    }

    /// 记录一次限流：连续命中次数递增，并按次数拉长冷却时长。
    pub(crate) fn note_search_rate_limited(&mut self) {
        self.search.rate_limit_strikes = self.search.rate_limit_strikes.saturating_add(1);
        let cooldown = search_cooldown(self.search.rate_limit_strikes);
        self.search.rate_limit_until = Some(Instant::now() + cooldown);
    }

    /// 冷却结束或有完整成功响应后清除限流状态。
    pub(crate) fn clear_search_rate_limit(&mut self) {
        self.search.rate_limit_until = None;
        self.search.rate_limit_strikes = 0;
    }

    pub(crate) fn start_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.clear_search_rate_limit();
        let keywords = query.trim().to_string();
        if keywords.is_empty() {
            return;
        }

        self.search.query = keywords.clone();
        self.search.filter = SearchFilter::All;
        self.search.song_cursor = 0;
        self.search.album_cursor = 0;
        self.search.artist_cursor = 0;
        self.search.playlist_cursor = 0;
        self.search.user_cursor = 0;
        self.search.songs.clear();
        self.search.albums.clear();
        self.search.artists.clear();
        self.search.playlists.clear();
        self.search.users.clear();
        self.search.song_count = 0;
        self.search.album_count = 0;
        self.search.artist_count = 0;
        self.search.playlist_count = 0;
        self.search.user_count = 0;
        self.search.song_has_more = false;
        self.search.album_has_more = false;
        self.search.artist_has_more = false;
        self.search.playlist_has_more = false;
        self.search.user_has_more = false;
        self.search.song_more_loading = false;
        self.search.album_more_loading = false;
        self.search.artist_more_loading = false;
        self.search.playlist_more_loading = false;
        self.search.user_more_loading = false;
        self.search.song_end_notice = false;
        self.search.album_end_notice = false;
        self.search.artist_end_notice = false;
        self.search.playlist_end_notice = false;
        self.search.user_end_notice = false;
        self.search.last_scroll_load = None;
        self.search.song_more_task = Task::ready(());
        self.search.album_more_task = Task::ready(());
        self.search.artist_more_task = Task::ready(());
        self.search.playlist_more_task = Task::ready(());
        self.search.user_more_task = Task::ready(());
        // 新搜索开始：旧关注请求不得再回写结果。
        self.search.follow_pending.clear();
        self.search.follow_hovered.clear();
        self.search.follow_tasks.clear();
        self.search.revision += 1;
        let revision = self.search.revision;
        self.search.status = SearchStatus::Loading;
        cx.notify();

        let service = self.service.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let song_request =
            SearchRequest::new(keywords.clone()).with_limit(SEARCH_PAGE_SONGS as u32);
        let album_request = SearchRequest::new(keywords.clone())
            .with_limit(SEARCH_PAGE_ALBUMS as u32)
            .with_kind(SearchType::Album);
        let artist_request = SearchRequest::new(keywords.clone())
            .with_limit(SEARCH_PAGE_ARTISTS as u32)
            .with_kind(SearchType::Artist);
        let playlist_request = SearchRequest::new(keywords.clone())
            .with_limit(SEARCH_PAGE_PLAYLISTS as u32)
            .with_kind(SearchType::Playlist);
        let user_request = SearchRequest::new(keywords)
            .with_limit(SEARCH_PAGE_USERS as u32)
            .with_kind(SearchType::User);
        runtime::handle().spawn(async move {
            let (songs, albums, artists, playlists, users) = tokio::join!(
                service.search(&song_request),
                service.search(&album_request),
                service.search(&artist_request),
                service.search(&playlist_request),
                service.search(&user_request),
            );
            let _ = sender.send((songs, albums, artists, playlists, users));
        });

        self.search.search_task = cx.spawn(async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(_) => {
                    let cancelled =
                        || Err(ServiceError::Request(t!("search.cancelled").to_string()));
                    (
                        cancelled(),
                        cancelled(),
                        cancelled(),
                        cancelled(),
                        cancelled(),
                    )
                }
            };
            let _ = this.update(cx, |view, cx| {
                if view.search.revision != revision {
                    return;
                }
                match result {
                    (Ok(songs), Ok(albums), Ok(artists), Ok(playlists), Ok(users)) => {
                        view.search.song_count = songs.song_count;
                        view.search.album_count = albums.album_count;
                        view.search.artist_count = artists.artist_count;
                        view.search.playlist_count = playlists.playlist_count;
                        view.search.user_count = users.user_count;
                        view.search.song_has_more = songs
                            .has_more
                            .unwrap_or(songs.song_count > songs.songs.len() as u64);
                        view.search.album_has_more = albums
                            .has_more
                            .unwrap_or(albums.album_count > albums.albums.len() as u64);
                        view.search.artist_has_more = artists
                            .has_more
                            .unwrap_or(artists.artist_count > artists.artists.len() as u64);
                        view.search.playlist_has_more = playlists
                            .has_more
                            .unwrap_or(playlists.playlist_count > playlists.playlists.len() as u64);
                        view.search.user_has_more = users
                            .has_more
                            .unwrap_or(users.user_count > users.users.len() as u64);
                        view.search.song_cursor = songs.songs.len();
                        view.search.album_cursor = albums.albums.len();
                        view.search.artist_cursor = artists.artists.len();
                        view.search.playlist_cursor = playlists.playlists.len();
                        view.search.user_cursor = users.users.len();
                        view.search.songs = songs.songs;
                        view.search.albums = albums.albums;
                        view.search.artists = artists.artists;
                        view.search.playlists = playlists.playlists;
                        view.search.users = users.users;
                        view.search.status = SearchStatus::Idle;
                    }
                    (Err(error), _, _, _, _)
                    | (_, Err(error), _, _, _)
                    | (_, _, Err(error), _, _)
                    | (_, _, _, Err(error), _)
                    | (_, _, _, _, Err(error)) => {
                        eprintln!("Search failed: {error}");
                        if error.is_rate_limited() {
                            view.note_search_rate_limited();
                        }
                        view.search.status = SearchStatus::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    pub(crate) fn search_more_loading(&self, filter: SearchFilter) -> bool {
        match filter {
            SearchFilter::Songs => self.search.song_more_loading,
            SearchFilter::Albums => self.search.album_more_loading,
            SearchFilter::Artists => self.search.artist_more_loading,
            SearchFilter::Playlists => self.search.playlist_more_loading,
            SearchFilter::Users => self.search.user_more_loading,
            SearchFilter::All => false,
        }
    }

    pub(crate) fn set_search_end_notice(&mut self, filter: SearchFilter, value: bool) {
        match filter {
            SearchFilter::Songs => self.search.song_end_notice = value,
            SearchFilter::Albums => self.search.album_end_notice = value,
            SearchFilter::Artists => self.search.artist_end_notice = value,
            SearchFilter::Playlists => self.search.playlist_end_notice = value,
            SearchFilter::Users => self.search.user_end_notice = value,
            SearchFilter::All => {}
        }
    }

    /// 搜索页的单个结果区按按钮补下一页。
    pub(crate) fn load_more_search(&mut self, filter: SearchFilter, cx: &mut Context<Self>) {
        if self.search_more_loading(filter) {
            return;
        }
        if self.search_rate_limited() {
            self.show_preview_toast(t!("search.rate_limited").to_string(), cx);
            return;
        }
        if !self.advance_search_cursor(Some(filter), cx) {
            self.set_search_end_notice(filter, true);
        }
        cx.notify();
    }

    /// 单分类 tab 的搜索结果是滚动加载的，这里推进一页游标。
    /// 返回是否真的前进了（到底后返回 false，避免自动填充死循环）。
    fn advance_search_cursor(
        &mut self,
        filter: Option<SearchFilter>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.router.page() != NavPage::Search {
            return false;
        }
        let filter = filter.unwrap_or(self.search.filter);
        if self.search_more_loading(filter) || !self.search_can_advance(Some(filter)) {
            return false;
        }

        let (kind, limit, offset, total) = match filter {
            SearchFilter::Songs => (
                SearchType::Single,
                SEARCH_PAGE_SONGS as u32,
                self.search.song_cursor as u32,
                self.search.song_count,
            ),
            SearchFilter::Albums => (
                SearchType::Album,
                SEARCH_PAGE_ALBUMS as u32,
                self.search.album_cursor as u32,
                self.search.album_count,
            ),
            SearchFilter::Artists => (
                SearchType::Artist,
                SEARCH_PAGE_ARTISTS as u32,
                self.search.artist_cursor as u32,
                self.search.artist_count,
            ),
            SearchFilter::Playlists => (
                SearchType::Playlist,
                SEARCH_PAGE_PLAYLISTS as u32,
                self.search.playlist_cursor as u32,
                self.search.playlist_count,
            ),
            SearchFilter::Users => (
                SearchType::User,
                SEARCH_PAGE_USERS as u32,
                self.search.user_cursor as u32,
                self.search.user_count,
            ),
            SearchFilter::All => return false,
        };
        if offset as u64 >= total {
            return false;
        }

        match filter {
            SearchFilter::Songs => self.search.song_more_loading = true,
            SearchFilter::Albums => self.search.album_more_loading = true,
            SearchFilter::Artists => self.search.artist_more_loading = true,
            SearchFilter::Playlists => self.search.playlist_more_loading = true,
            SearchFilter::Users => self.search.user_more_loading = true,
            SearchFilter::All => {}
        }
        self.search.last_scroll_load = Some(Instant::now());
        let revision = self.search.revision;
        let request = SearchRequest::new(self.search.query.clone())
            .with_limit(limit)
            .with_offset(offset)
            .with_kind(kind);
        let service = self.service.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        runtime::handle().spawn(async move {
            let result = service.search(&request).await;
            let _ = sender.send((kind, result));
        });

        let task = cx.spawn(async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(_) => (
                    kind,
                    Err(ServiceError::Request(t!("search.cancelled").to_string())),
                ),
            };
            let _ = this.update(cx, |view, cx| {
                match kind {
                    SearchType::Single => view.search.song_more_loading = false,
                    SearchType::Album => view.search.album_more_loading = false,
                    SearchType::Artist => view.search.artist_more_loading = false,
                    SearchType::Playlist => view.search.playlist_more_loading = false,
                    SearchType::User => view.search.user_more_loading = false,
                    _ => {}
                }
                if view.search.revision != revision {
                    return;
                }
                // 任意分类补页成功说明限流已解除；失败分支自己处理限流计数。
                if matches!(&result, (_, Ok(_))) {
                    view.clear_search_rate_limit();
                }
                match result {
                    (SearchType::Single, Ok(result)) => {
                        let added = result.songs.len();
                        let total = result.song_count;
                        let cursor = view.search.song_cursor + added;
                        let has_more =
                            added > 0 && result.has_more.unwrap_or(total > cursor as u64);
                        view.search.song_has_more = has_more;
                        view.search.song_count = total;
                        view.search.songs.extend(result.songs);
                        view.search.song_cursor = cursor;
                        view.search.song_end_notice = end_notice_for_result(added, has_more);
                        view.search.status = SearchStatus::Idle;
                    }
                    (SearchType::Album, Ok(result)) => {
                        let added = result.albums.len();
                        let total = result.album_count;
                        let cursor = view.search.album_cursor + added;
                        let has_more =
                            added > 0 && result.has_more.unwrap_or(total > cursor as u64);
                        view.search.album_has_more = has_more;
                        view.search.album_count = total;
                        view.search.albums.extend(result.albums);
                        view.search.album_cursor = cursor;
                        view.search.album_end_notice = end_notice_for_result(added, has_more);
                        view.search.status = SearchStatus::Idle;
                    }
                    (SearchType::Artist, Ok(result)) => {
                        let added = result.artists.len();
                        let total = result.artist_count;
                        let cursor = view.search.artist_cursor + added;
                        let has_more =
                            added > 0 && result.has_more.unwrap_or(total > cursor as u64);
                        view.search.artist_has_more = has_more;
                        view.search.artist_count = total;
                        view.search.artists.extend(result.artists);
                        view.search.artist_cursor = cursor;
                        view.search.artist_end_notice = end_notice_for_result(added, has_more);
                        view.search.status = SearchStatus::Idle;
                    }
                    (SearchType::Playlist, Ok(result)) => {
                        let added = result.playlists.len();
                        let total = result.playlist_count;
                        let cursor = view.search.playlist_cursor + added;
                        let has_more =
                            added > 0 && result.has_more.unwrap_or(total > cursor as u64);
                        view.search.playlist_has_more = has_more;
                        view.search.playlist_count = total;
                        view.search.playlists.extend(result.playlists);
                        view.search.playlist_cursor = cursor;
                        view.search.playlist_end_notice = end_notice_for_result(added, has_more);
                        view.search.status = SearchStatus::Idle;
                    }
                    (SearchType::User, Ok(result)) => {
                        let added = result.users.len();
                        let total = result.user_count;
                        let cursor = view.search.user_cursor + added;
                        let has_more =
                            added > 0 && result.has_more.unwrap_or(total > cursor as u64);
                        view.search.user_has_more = has_more;
                        view.search.user_count = total;
                        view.search.users.extend(result.users);
                        view.search.user_cursor = cursor;
                        view.search.user_end_notice = end_notice_for_result(added, has_more);
                        view.search.status = SearchStatus::Idle;
                    }
                    (_, Err(error)) => {
                        // 补页失败只保留现有结果并恢复按钮，不能把另一区块也变成错误页。
                        if error.is_rate_limited() {
                            // 限流：游标与 end_notice 都不动，等冷却结束后可重试。
                            eprintln!("Search more rate limited: {error}");
                            view.note_search_rate_limited();
                        } else {
                            eprintln!("Search more failed: {error}");
                        }
                    }
                    _ => {}
                }
                cx.notify();
            });
        });
        match kind {
            SearchType::Single => self.search.song_more_task = task,
            SearchType::Album => self.search.album_more_task = task,
            SearchType::Artist => self.search.artist_more_task = task,
            SearchType::Playlist => self.search.playlist_more_task = task,
            SearchType::User => self.search.user_more_task = task,
            _ => {}
        }
        true
    }

    /// 滚动监听：位置到阈值就推进一页（不看滚动方向，向上滚也允许多加载）。
    pub(crate) fn maybe_load_search_more(&mut self, cx: &mut Context<Self>) {
        let filter = match self.search.filter {
            SearchFilter::Songs => SearchFilter::Songs,
            SearchFilter::Albums => SearchFilter::Albums,
            SearchFilter::Artists => SearchFilter::Artists,
            SearchFilter::Playlists => SearchFilter::Playlists,
            SearchFilter::Users => SearchFilter::Users,
            SearchFilter::All => return,
        };
        if self.search_rate_limited() {
            return;
        }
        if !should_auto_load(
            self.settings_ui.load_more_on_scroll,
            self.page_forces_button_load(),
            self.content_near_bottom(),
            self.search_more_loading(filter),
            self.search
                .last_scroll_load
                .is_some_and(|at| at.elapsed() < LOAD_MORE_THROTTLE),
        ) {
            return;
        }
        self.advance_search_cursor(Some(filter), cx);
    }

    /// 当前 tab 是否还有下一页可加载。
    pub(crate) fn search_can_advance(&self, filter: Option<SearchFilter>) -> bool {
        match filter.unwrap_or(self.search.filter) {
            SearchFilter::Songs => {
                !self.search.song_end_notice
                    && self.search.song_has_more
                    && (self.search.song_cursor as u64) < self.search.song_count
            }
            SearchFilter::Albums => {
                !self.search.album_end_notice
                    && self.search.album_has_more
                    && (self.search.album_cursor as u64) < self.search.album_count
            }
            SearchFilter::Artists => {
                !self.search.artist_end_notice
                    && self.search.artist_has_more
                    && (self.search.artist_cursor as u64) < self.search.artist_count
            }
            SearchFilter::Playlists => {
                !self.search.playlist_end_notice
                    && self.search.playlist_has_more
                    && (self.search.playlist_cursor as u64) < self.search.playlist_count
            }
            SearchFilter::Users => {
                !self.search.user_end_notice
                    && self.search.user_has_more
                    && (self.search.user_cursor as u64) < self.search.user_count
            }
            SearchFilter::All => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_cooldown_grows_and_caps() {
        assert_eq!(search_cooldown(1), SEARCH_RATE_LIMIT_BASE_COOLDOWN);
        assert_eq!(search_cooldown(2), SEARCH_RATE_LIMIT_BASE_COOLDOWN * 2);
        assert_eq!(search_cooldown(3), SEARCH_RATE_LIMIT_BASE_COOLDOWN * 4);
        assert!(search_cooldown(4) > search_cooldown(3));
        assert!(search_cooldown(5) > search_cooldown(4));
        // 继续命中也只能封顶在最大冷却时长。
        assert_eq!(search_cooldown(6), SEARCH_RATE_LIMIT_MAX_COOLDOWN);
        assert_eq!(search_cooldown(64), SEARCH_RATE_LIMIT_MAX_COOLDOWN);
        assert_eq!(search_cooldown(u32::MAX), SEARCH_RATE_LIMIT_MAX_COOLDOWN);
    }
}
