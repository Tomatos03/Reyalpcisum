//! 虚拟化专辑/歌单网格：跟随页面滚动只构建可见行，列表增长时不重建整页。

use std::ops::Range;

use gpui::base::{h_flex, VirtualListScrollHandle};
use gpui::{
    AnyElement, Context, Entity, IntoElement, ParentElement as _, Pixels, Styled as _, Window,
};
use reyalpcisum_core::library::model::Song;
use reyalpcisum_core::service::catalog::{CatalogAlbum, CatalogPlaylist, UserSummary};

use super::super::metrics as m;
use super::super::smooth_scroll::SmoothScroll;
use super::super::state::{CollectionKind, FollowTarget, UserRef};
use super::super::AppView;
use super::cover_card::{
    content_album_card, content_playlist_card, content_song_card, CoverTextLayout,
};
use super::profile_card::{FollowState, ProfileCard};
use super::virtual_list::{windowed_rows, RowGeometry, WindowedListSpec};
use gpui::px;

/// 封面网格的行间距（逻辑像素）：文字块与下一排封面之间保留充分留白。
pub(crate) const COVER_GRID_ROW_GAP: f32 = 32.0;

/// 相关推荐区块的行/列间距（逻辑像素）：比首页网格更紧凑。
pub(crate) const COVER_GRID_COMPACT_GAP: f32 = 19.0;

/// 逐行高度：每行 = 卡片宽度 + 该行最高文字块高度 + 行间距。
///
/// 同一行内较矮的卡片底部留白，不拉伸；下一排与最高卡片底部之间
/// 保持固定 `row_gap`。空列表返回空 Vec，最后一排不满列也按一行计算。
pub(crate) fn cover_grid_row_heights<T>(
    items: &[T],
    columns: usize,
    card_width: f32,
    row_gap: f32,
    text_layout: impl Fn(&T) -> CoverTextLayout,
) -> Vec<Pixels> {
    if items.is_empty() {
        return Vec::new();
    }
    let columns = columns.max(1);
    items
        .chunks(columns)
        .map(|chunk| {
            let max_text_height = chunk
                .iter()
                .map(|item| text_layout(item).height())
                .fold(px(0.0), |tallest, height| tallest.max(height));
            // 卡片宽度与行间距是逻辑像素，文字高度同样是实际像素；
            // 三者直接相加即可。
            px(card_width) + max_text_height + px(row_gap)
        })
        .collect()
}

/// 统一行高网格（首页相册）的单行高度：同一屏卡片共享同一文字布局。
pub(crate) fn cover_grid_uniform_row_height(
    card_width: f32,
    text_layout: CoverTextLayout,
    row_gap: f32,
) -> Pixels {
    // 同 `cover_grid_row_heights`：文字高度已是实际像素，只换算宽度与行间距。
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
    view: &AppView,
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: VirtualCoverGrid,
    items: &[T],
    text_layout: impl Fn(&T) -> CoverTextLayout,
    render_card: impl Fn(&AppView, &T, &mut Window, &mut Context<AppView>) -> AnyElement,
) -> AnyElement {
    let columns = spec.columns.max(1);
    let max_width = spec.max_width;
    let row_heights = cover_grid_row_heights(
        items,
        columns,
        spec.max_width,
        COVER_GRID_COMPACT_GAP,
        text_layout,
    );
    let geometry = RowGeometry::from_heights(row_heights);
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
                    let row_width = m::grid_width(chunk.len(), max_width, COVER_GRID_COMPACT_GAP);
                    h_flex()
                        .w(px(row_width))
                        .mx_auto()
                        .min_w_0()
                        .items_start()
                        .gap(px(COVER_GRID_COMPACT_GAP))
                        .children(chunk.iter().map(|item| render_card(this, item, window, cx)))
                        .into_any_element()
                })
                .collect()
        },
    )
}

/// 相关专辑网格：播放态由当前合集与专辑 ID 决定。
pub(crate) fn virtual_album_grid_from(
    view: &AppView,
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: VirtualCoverGrid,
    albums: &[CatalogAlbum],
) -> AnyElement {
    let id_prefix = spec.id_prefix;
    let max_width = spec.max_width;
    virtual_cover_grid(
        view,
        cx,
        smooth,
        window,
        spec,
        albums,
        |_| CoverTextLayout::album(),
        move |this, album, _window, cx| {
            let playing = this.is_collection_playing(CollectionKind::Album, album.id, cx);
            content_album_card(cx, &this.images, album, id_prefix, max_width, playing)
                .into_any_element()
        },
    )
}

/// 相似歌曲网格：卡片不绑定播放态，点击直接以该歌曲为种子继续播放。
pub(crate) fn virtual_song_grid(
    view: &AppView,
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: VirtualCoverGrid,
    songs: &[Song],
) -> AnyElement {
    let id_prefix = spec.id_prefix;
    let max_width = spec.max_width;
    virtual_cover_grid(
        view,
        cx,
        smooth,
        window,
        spec,
        songs,
        |_| CoverTextLayout::song(),
        move |this, song, _window, cx| {
            content_song_card(cx, &this.images, song, id_prefix, max_width).into_any_element()
        },
    )
}

/// 相关歌单网格：卡片带播放态，口径与专辑网格一致。
pub(crate) fn virtual_playlist_grid_from(
    view: &AppView,
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: VirtualCoverGrid,
    playlists: &[CatalogPlaylist],
) -> AnyElement {
    let id_prefix = spec.id_prefix;
    let max_width = spec.max_width;
    virtual_cover_grid(
        view,
        cx,
        smooth,
        window,
        spec,
        playlists,
        |_| CoverTextLayout::playlist(),
        move |this, playlist, _window, cx| {
            let playing = this.is_collection_playing(CollectionKind::Playlist, playlist.id, cx);
            content_playlist_card(cx, &this.images, playlist, id_prefix, max_width, playing)
                .into_any_element()
        },
    )
}

/// 用户资料卡网格：关注与粉丝共用同一套圆形卡片与行窗口化。
#[allow(clippy::too_many_arguments)]
pub(crate) fn virtual_user_grid_from(
    view: &AppView,
    cx: &mut Context<AppView>,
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

/// 虚拟化网格的数据源：从 AppView 读完整列表，列表增长时不重建整页。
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
    pub scroll: VirtualListScrollHandle,
}

/// 专辑卡片跟随页面滚动窗口化：容器保留完整高度，页面只有一个滚动条。
pub(crate) fn virtual_album_grid(
    view: &AppView,
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    spec: VirtualAlbumGrid,
    album_count: usize,
) -> AnyElement {
    let columns = spec.columns.max(1);
    let (source, id_prefix, max_width, scroll, id) = (
        spec.source,
        spec.id_prefix,
        spec.max_width,
        spec.scroll,
        spec.id,
    );
    // 行高与渲染必须基于同一份截断后的数据，避免按完整列表算容器高度。
    let albums: &[CatalogAlbum] = match source {
        VirtualAlbumSource::Library => &view.library_albums,
        VirtualAlbumSource::Discover => &view.discover.albums,
    };
    let albums = &albums[..album_count.min(albums.len())];
    let row_heights =
        cover_grid_row_heights(albums, columns, max_width, COVER_GRID_ROW_GAP, |_| {
            CoverTextLayout::album()
        });
    let geometry = RowGeometry::from_heights(row_heights);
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
                    let row_width = m::grid_width(chunk.len(), max_width, COVER_GRID_COMPACT_GAP);
                    h_flex()
                        .w(px(row_width))
                        .mx_auto()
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
    view: &AppView,
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    columns: usize,
    max_width: f32,
    scroll: VirtualListScrollHandle,
    playlist_count: usize,
) -> AnyElement {
    let columns = columns.max(1);
    let playlists = &view.discover.playlists[..playlist_count.min(view.discover.playlists.len())];
    let row_heights =
        cover_grid_row_heights(playlists, columns, max_width, COVER_GRID_ROW_GAP, |_| {
            CoverTextLayout::playlist()
        });
    let geometry = RowGeometry::from_heights(row_heights);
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
                    let row_width = m::grid_width(chunk.len(), max_width, COVER_GRID_COMPACT_GAP);
                    h_flex()
                        .w(px(row_width))
                        .mx_auto()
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
    view: &AppView,
    cx: &mut Context<AppView>,
    smooth: &Entity<SmoothScroll>,
    window: &mut Window,
    columns: usize,
    max_width: f32,
    scroll: VirtualListScrollHandle,
) -> AnyElement {
    let columns = columns.max(1);
    let playlists = &view.square.playlists;
    let row_heights =
        cover_grid_row_heights(playlists, columns, max_width, COVER_GRID_ROW_GAP, |_| {
            CoverTextLayout::playlist()
        });
    let geometry = RowGeometry::from_heights(row_heights);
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
                    let row_width = m::grid_width(chunk.len(), max_width, COVER_GRID_COMPACT_GAP);
                    h_flex()
                        .w(px(row_width))
                        .mx_auto()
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
    fn row_height_adds_card_width_gap_and_text_once() {
        let heights =
            cover_grid_row_heights(&[0u8], 1, 100.0, 20.0, |_| CoverTextLayout::playlist());
        let expected = px(100.0) + CoverTextLayout::playlist().height() + px(20.0);
        assert_eq!(heights[0], expected);
    }

    #[test]
    fn row_height_uses_tallest_text_layout_in_the_row() {
        let items = [
            CoverTextLayout::playlist(),
            CoverTextLayout::album(),
            CoverTextLayout::playlist(),
            CoverTextLayout::playlist(),
        ];
        let heights = cover_grid_row_heights(&items, 4, 100.0, 20.0, |item| *item);
        let expected = px(100.0) + CoverTextLayout::album().height() + px(20.0);
        assert_eq!(heights, vec![expected]);
    }
}
