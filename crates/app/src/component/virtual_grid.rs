//! 虚拟化专辑/歌单网格：跟随页面滚动只构建可见行，列表增长时不重建整页。

use std::ops::Range;

use gpui::base::{h_flex, VirtualListScrollHandle};
use gpui::{
    AnyElement, Context, Entity, IntoElement, ParentElement as _, Pixels, Styled as _, Window,
};
use reyalpcisum_core::library::model::Song;
use reyalpcisum_core::service::catalog::{CatalogAlbum, CatalogPlaylist, UserSummary};

use super::super::smooth_scroll::SmoothScroll;
use super::super::state::{CollectionKind, FollowTarget, UserRef};
use super::super::AppShell;
use super::cover_card::{
    content_album_card, content_playlist_card, content_song_card, CoverTextLayout,
};
use super::profile_card::{FollowState, ProfileCard};
use super::virtual_list::{windowed_rows, RowGeometry, WindowedListSpec};
use gpui::px;

/// 封面网格的行间距（逻辑像素）：文字块与下一排封面之间保留充分留白。
pub(crate) const COVER_GRID_ROW_GAP: f32 = 32.0;

/// 发现页专辑网格的行间距（逻辑像素）：`COVER_GRID_ROW_GAP` 的 50%，更紧凑。
pub(crate) const DISCOVER_ALBUM_ROW_GAP: f32 = 16.0;

/// 相关推荐区块的行/列间距（逻辑像素）：比首页网格更紧凑。
pub(crate) const COVER_GRID_COMPACT_GAP: f32 = 19.0;

/// 统一行高网格的单行高度：同一网格内所有卡片共享同一文字布局。
///
/// 当前所有封面/歌单/歌曲网格的文字行数都固定，因此无需逐项遍历数据，
/// 只按卡片宽度 + 文字块高度 + 行间距计算一次。
pub(crate) fn cover_grid_uniform_row_height(
    card_width: f32,
    text_layout: CoverTextLayout,
    row_gap: f32,
) -> Pixels {
    px(card_width) + text_layout.height() + px(row_gap)
}

/// 页面滚动虚拟封面网格的几何与身份，歌曲/专辑网格共用。
pub(crate) struct VirtualCoverGrid {
    pub id: &'static str,
    pub id_prefix: &'static str,
    pub columns: usize,
    pub max_width: f32,
    pub scroll: VirtualListScrollHandle,
}

/// 通用页面滚动虚拟封面网格：按页面滚动只构建可见行，容器保留完整高度，
/// 不创建内部滚动条；具体卡片由调用方闭包提供。
#[allow(clippy::too_many_arguments)]
fn virtual_cover_grid<T>(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: VirtualCoverGrid,
    items: &[T],
    text_layout: CoverTextLayout,
    render_card: impl Fn(&AppShell, &T, f32, &mut Window, &mut Context<AppShell>) -> AnyElement,
) -> AnyElement {
    let natural_columns = spec.columns.max(1);
    let natural_width = spec.max_width;
    let grid_total =
        super::super::metrics::grid_width(natural_columns, natural_width, COVER_GRID_COMPACT_GAP);
    // 单行不足自然列数时收窄列数、放大卡片，让这一行占满内容宽度
    // （受最大宽度限制，避免一两张卡片铺成整行巨幅封面）；多行网格
    // 保持自然列宽，最后一行左对齐，不与上一行错位。
    let columns = if !items.is_empty() && items.len() < natural_columns {
        items.len()
    } else {
        natural_columns
    };
    let card_width = if columns == natural_columns {
        natural_width
    } else {
        ((grid_total - COVER_GRID_COMPACT_GAP * (columns - 1) as f32) / columns as f32)
            .clamp(1.0, super::super::metrics::COVER_MAX_CARD_WIDTH)
    };
    let rows = items.len().div_ceil(columns);
    let row_height = cover_grid_uniform_row_height(card_width, text_layout, COVER_GRID_COMPACT_GAP);
    let geometry = RowGeometry::uniform(row_height, rows);
    windowed_rows(
        view,
        cx,
        smooth,
        window,
        WindowedListSpec {
            id: spec.id,
            scroll: spec.scroll,
            geometry,
            columns,
        },
        move |this, visible_range: Range<usize>, window, cx| {
            items
                .chunks(columns)
                .enumerate()
                .filter(|(index, _)| visible_range.contains(index))
                .map(|(_, chunk)| {
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_start()
                        .gap(px(COVER_GRID_COMPACT_GAP))
                        .children(
                            chunk
                                .iter()
                                .map(|item| render_card(this, item, card_width, window, cx)),
                        )
                        .into_any_element()
                })
                .collect()
        },
    )
}

/// 相关专辑网格：播放态由当前合集与专辑 ID 决定。
pub(crate) fn virtual_album_grid_from(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: VirtualCoverGrid,
    albums: &[CatalogAlbum],
) -> AnyElement {
    let id_prefix = spec.id_prefix;
    virtual_cover_grid(
        view,
        cx,
        smooth,
        window,
        spec,
        albums,
        CoverTextLayout::album(),
        move |this, album, card_width, _window, cx| {
            let playing = this.is_collection_playing(CollectionKind::Album, album.id, cx);
            content_album_card(cx, &this.images, album, id_prefix, card_width, playing)
                .into_any_element()
        },
    )
}

/// 相似歌曲网格：卡片不绑定播放态，点击直接以该歌曲为种子继续播放。
pub(crate) fn virtual_song_grid(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: VirtualCoverGrid,
    songs: &[Song],
) -> AnyElement {
    let id_prefix = spec.id_prefix;
    virtual_cover_grid(
        view,
        cx,
        smooth,
        window,
        spec,
        songs,
        CoverTextLayout::song(),
        move |this, song, card_width, _window, cx| {
            content_song_card(cx, &this.images, song, id_prefix, card_width).into_any_element()
        },
    )
}

/// 相关歌单网格：卡片带播放态，口径与专辑网格一致。
pub(crate) fn virtual_playlist_grid_from(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: VirtualCoverGrid,
    playlists: &[CatalogPlaylist],
) -> AnyElement {
    let id_prefix = spec.id_prefix;
    virtual_cover_grid(
        view,
        cx,
        smooth,
        window,
        spec,
        playlists,
        CoverTextLayout::playlist(),
        move |this, playlist, card_width, _window, cx| {
            let playing = this.is_collection_playing(CollectionKind::Playlist, playlist.id, cx);
            content_playlist_card(cx, &this.images, playlist, id_prefix, card_width, playing)
                .into_any_element()
        },
    )
}

/// 用户资料卡网格：关注与粉丝共用同一套圆形卡片与行窗口化。
#[allow(clippy::too_many_arguments)]
pub(crate) fn virtual_user_grid_from(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: VirtualCoverGrid,
    users: &[UserSummary],
    id_prefix: &'static str,
    small: bool,
) -> AnyElement {
    let columns = spec.columns.max(1);
    let card_width = spec.max_width;
    let row_height = super::super::metrics::profile_card_row_height(small, card_width);
    let avatar_size = super::super::metrics::profile_avatar_size(small, card_width);
    let rows = users.len().div_ceil(columns);
    windowed_rows(
        view,
        cx,
        smooth,
        window,
        WindowedListSpec {
            id: spec.id,
            scroll: spec.scroll,
            geometry: RowGeometry::uniform(row_height, rows),
            columns,
        },
        move |this, visible_range: Range<usize>, _window, cx| {
            let end = (visible_range.end * columns).min(users.len());
            let start = (visible_range.start * columns).min(end);
            if start >= end {
                return Vec::new();
            }
            let self_uid = this.home.user.as_ref().map(|user| user.uid);
            users[start..end]
                .chunks(columns)
                .map(|chunk| {
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap(px(super::super::metrics::PROFILE_COLUMN_GAP))
                        .children(chunk.iter().map(|user| {
                            let uid = user.uid;
                            let target = FollowTarget::User(uid);
                            let pending = this.search.follow_pending.contains(&target);
                            let followed = this.followed_state(target).unwrap_or(user.followed);
                            let follow = if self_uid == Some(uid) {
                                FollowState::Hidden
                            } else if pending {
                                FollowState::Pending
                            } else if followed {
                                FollowState::Followed
                            } else {
                                FollowState::Idle
                            };
                            let avatar_url = (!user.avatar_url.is_empty())
                                .then(|| user.avatar_url.clone().into());
                            let fallback = user
                                .nickname
                                .chars()
                                .find(|ch| !ch.is_whitespace())
                                .unwrap_or('♪');
                            let nickname = user.nickname.clone();
                            let avatar = user.avatar_url.clone();
                            ProfileCard::new(
                                uid,
                                id_prefix,
                                nickname.clone().into(),
                                avatar_url,
                                fallback,
                                avatar_size,
                                card_width,
                                this.images.clone(),
                            )
                            .follow(follow)
                            .follow_hovered(this.search.follow_hovered.contains(&target))
                            .on_follow_click(
                                cx.listener(move |this, _, _, cx| this.toggle_follow_user(uid, cx)),
                            )
                            .on_follow_hover(cx.listener(move |this, hovered, _, cx| {
                                let target = FollowTarget::User(uid);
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
                                            uid,
                                            nickname: nickname.clone(),
                                            avatar_url: avatar.clone(),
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

/// 虚拟化网格的数据源：从 AppShell 读完整列表，列表增长时不重建整页。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum VirtualAlbumSource {
    Library,
    Discover,
}

pub(crate) struct VirtualAlbumGrid {
    pub id: &'static str,
    pub id_prefix: &'static str,
    pub source: VirtualAlbumSource,
    pub columns: usize,
    pub max_width: f32,
    pub row_gap: f32,
    pub scroll: VirtualListScrollHandle,
}

/// 专辑卡片跟随页面滚动窗口化：容器保留完整高度，页面只有一个滚动条。
pub(crate) fn virtual_album_grid(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: VirtualAlbumGrid,
    album_count: usize,
) -> AnyElement {
    let natural_columns = spec.columns.max(1);
    let natural_width = spec.max_width;
    let (source, id_prefix, scroll, id) = (spec.source, spec.id_prefix, spec.scroll, spec.id);
    // 行高与渲染必须基于同一份截断后的数据，避免按完整列表算容器高度。
    let albums: &[CatalogAlbum] = match source {
        VirtualAlbumSource::Library => &view.library_albums,
        VirtualAlbumSource::Discover => &view.discover.albums,
    };
    let albums = &albums[..album_count.min(albums.len())];
    let grid_total =
        super::super::metrics::grid_width(natural_columns, natural_width, COVER_GRID_COMPACT_GAP);
    // 单行不足自然列数时收窄列数、放大卡片，让这一行占满内容宽度
    // （受最大宽度限制，避免一两张卡片铺成整行巨幅封面）；多行网格
    // 保持自然列宽，最后一行左对齐，不与上一行错位。
    let columns = if !albums.is_empty() && albums.len() < natural_columns {
        albums.len()
    } else {
        natural_columns
    };
    let max_width = if columns == natural_columns {
        natural_width
    } else {
        ((grid_total - COVER_GRID_COMPACT_GAP * (columns - 1) as f32) / columns as f32)
            .clamp(1.0, super::super::metrics::COVER_MAX_CARD_WIDTH)
    };
    let rows = albums.len().div_ceil(columns);
    let row_height =
        cover_grid_uniform_row_height(max_width, CoverTextLayout::album(), spec.row_gap);
    let geometry = RowGeometry::uniform(row_height, rows);
    windowed_rows(
        view,
        cx,
        smooth,
        window,
        WindowedListSpec {
            id,
            scroll,
            geometry,
            columns,
        },
        move |this, visible_range: Range<usize>, _window, cx| {
            albums
                .chunks(columns)
                .enumerate()
                .filter(|(index, _)| visible_range.contains(index))
                .map(|(_, chunk)| {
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
                                id_prefix,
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

/// Discover「为你精选」跟随页面滚动，不再使用单独的内部滚动条。
#[allow(clippy::too_many_arguments)]
pub(crate) fn virtual_discover_playlist_grid(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    columns: usize,
    max_width: f32,
    scroll: VirtualListScrollHandle,
    playlist_count: usize,
) -> AnyElement {
    let columns = columns.max(1);
    let playlists = &view.discover.playlists[..playlist_count.min(view.discover.playlists.len())];
    let rows = playlists.len().div_ceil(columns);
    let row_height =
        cover_grid_uniform_row_height(max_width, CoverTextLayout::playlist(), COVER_GRID_ROW_GAP);
    let geometry = RowGeometry::uniform(row_height, rows);
    windowed_rows(
        view,
        cx,
        smooth,
        window,
        WindowedListSpec {
            id: "discover-playlists-virtual",
            scroll,
            geometry,
            columns,
        },
        move |this, visible_range: Range<usize>, _window, cx| {
            playlists
                .chunks(columns)
                .enumerate()
                .filter(|(index, _)| visible_range.contains(index))
                .map(|(_, chunk)| {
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
                                "discover-playlists",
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

/// 歌单广场：真实歌单网格，跟随页面滚动。
pub(crate) fn virtual_square_playlist_grid(
    view: &AppShell,
    cx: &mut Context<AppShell>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    columns: usize,
    max_width: f32,
    scroll: VirtualListScrollHandle,
) -> AnyElement {
    let columns = columns.max(1);
    let playlists = &view.square.playlists;
    let rows = playlists.len().div_ceil(columns);
    let row_height =
        cover_grid_uniform_row_height(max_width, CoverTextLayout::playlist(), COVER_GRID_ROW_GAP);
    let geometry = RowGeometry::uniform(row_height, rows);
    windowed_rows(
        view,
        cx,
        smooth,
        window,
        WindowedListSpec {
            id: "square-playlists-virtual",
            scroll,
            geometry,
            columns,
        },
        move |this, visible_range: Range<usize>, _window, cx| {
            playlists
                .chunks(columns)
                .enumerate()
                .filter(|(index, _)| visible_range.contains(index))
                .map(|(_, chunk)| {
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
                                "square-playlists",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discover_album_row_gap_is_half_of_default() {
        assert_eq!(COVER_GRID_ROW_GAP, 32.0);
        assert_eq!(DISCOVER_ALBUM_ROW_GAP, COVER_GRID_ROW_GAP / 2.0);
        assert_eq!(DISCOVER_ALBUM_ROW_GAP, 16.0);
    }

    #[test]
    fn uniform_row_height_adds_card_width_gap_and_text_once() {
        let playlist = cover_grid_uniform_row_height(100.0, CoverTextLayout::playlist(), 20.0);
        assert_eq!(
            playlist,
            px(100.0) + CoverTextLayout::playlist().height() + px(20.0)
        );

        let album = cover_grid_uniform_row_height(100.0, CoverTextLayout::album(), 20.0);
        assert_eq!(
            album,
            px(100.0) + CoverTextLayout::album().height() + px(20.0)
        );
    }
}
