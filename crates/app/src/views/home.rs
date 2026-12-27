//! 首页视图：欢迎卡片、最近播放、收藏专辑都来自 API，不再填充静态演示数据。

use rust_i18n::t;

use std::ops::Range;

use gpui::base::{h_flex, transition, StyledExt as _};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;

use gpui::{
    div, img, AnyElement, Context, ElementId, Entity, FontWeight, InteractiveElement as _,
    IntoElement, MouseButton, ObjectFit, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};
use reyalpcisum_core::library::model::Song;

use crate::image_cache::BoundedImageCache;

// 尺寸使用固定逻辑像素 token；响应式布局按断点和可用宽度调整。
use super::super::metrics as m;
use super::super::motion::motion;
use super::super::presentation::{cover_mark, SongRowCache};
use gpui::px;

use super::super::state::{ArtistRef, AuthState, CollectionKind, NavPage, View};
use super::super::AppShell;
use crate::load::offload_request;
use crate::runtime;
use crate::state::{HomeLoadState, PLAYLIST_LIMIT};
use reyalpcisum_core::service::catalog::UserPlaylistRequest;
use reyalpcisum_core::service::music::ServiceError;
use reyalpcisum_core::service::profile::CachedSession;

use crate::component::*;
use crate::settings_store::SongListStyle;

/// 三块内容共用的状态渲染：骨架 / 失败重试 / 空 / 正常内容。
fn home_section_content(
    cx: &mut Context<AppShell>,
    state: &HomeLoadState,
    loading: &str,
    empty: ContentEmpty<'_>,
    retry_id: &'static str,
    is_empty: bool,
    skeleton: ContentSkeleton,
    content: AnyElement,
) -> AnyElement {
    content_list_state(
        cx,
        state,
        loading,
        empty,
        retry_id,
        AppShell::load_home,
        is_empty,
        skeleton,
        content,
    )
}

/// 最近播放磁贴：用曲目 ID 做 ElementId，封面走共享图片缓存，首字灰阶兜底。
fn recent_song_tile(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    images: &Entity<BoundedImageCache>,
    rows: &SongRowCache,
    song: &Song,
    current: Option<u64>,
    playing: bool,
) -> Button {
    let song_id = song.id();
    let row = rows.get_or_insert("home-recent", song);
    let key = row.key.clone();
    let is_current = current == Some(song_id);
    let t = page_hover_t(key.clone(), window, cx, 300);
    let active_t = transition(
        format!("home-recent-now-playing-{key}"),
        if is_current { 1.0_f32 } else { 0.0 },
        motion(240),
        window,
        cx,
    );
    let hover_bg = m::mix(m::soft_black(), m::hover_black(), t);
    let current_bg = m::mix(m::blue_soft(), m::blue_soft_active(), t);
    let bg = m::mix(hover_bg, current_bg, active_t);
    let title_color = m::mix(m::button_neutral_foreground_hover(), m::blue(), active_t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(m::button_neutral_foreground_hover())
        .hover(bg)
        .active(m::active_black())
        .shadow(false);

    let title: SharedString = row.title.clone();
    let artist: SharedString = if row.artist.is_empty() {
        t!("common.unknown_artist").into()
    } else {
        row.artist.clone()
    };
    let artist_element: AnyElement = match row.artist_id.filter(|_| !row.artist.is_empty()) {
        Some(artist_id) => {
            let artist_name = row.artist.to_string();
            div()
                .id(ElementId::Name(format!("{}-artist", row.key).into()))
                .mt(px(4.0))
                .max_w_full()
                .truncate()
                .text_size(m::text_px(10.0))
                .text_color(cx.theme().muted_foreground)
                .cursor_pointer()
                .hover(|style| style.text_color(m::blue()))
                .active(|style| style.opacity(0.7))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.go_to_artist(
                        ArtistRef {
                            id: artist_id,
                            name: artist_name.clone(),
                            avatar_url: String::new(),
                        },
                        cx,
                    );
                }))
                .child(artist)
                .into_any_element()
        }
        None => div()
            .mt(px(4.0))
            .w_full()
            .truncate()
            .text_size(m::text_px(10.0))
            .text_color(cx.theme().muted_foreground)
            .child(artist)
            .into_any_element(),
    };
    let color = row.color;
    let mark = row.mark.clone();
    let fallback = {
        let mark = mark.clone();
        move || {
            div()
                .w(px(42.0))
                .h(px(42.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(m::radius_sm())
                .bg(color)
                .text_size(m::text_px(15.0))
                .font_weight(FontWeight(700.0))
                .text_color(m::cover_white())
                .child(mark.clone())
                .into_any_element()
        }
    };
    let cover_inner: AnyElement = match row.thumbnail_url.clone() {
        Some(url) => img(url)
            .image_cache(images)
            .id(("home-recent-cover", song.id()))
            .w(px(42.0))
            .h(px(42.0))
            .flex_shrink_0()
            .rounded(m::radius_sm())
            .object_fit(ObjectFit::Cover)
            .with_fallback(fallback)
            .into_any_element(),
        None => fallback(),
    };
    let cover = div()
        .relative()
        .w(px(42.0))
        .h(px(42.0))
        .flex_shrink_0()
        .child(cover_inner)
        .when(active_t > NOW_PLAYING_EPSILON, |el| {
            el.child(
                div()
                    .absolute()
                    .right(px(2.0))
                    .bottom(px(2.0))
                    .p(px(3.0))
                    .rounded(m::radius_xs())
                    .bg(m::alpha(0x1D1D1FB8))
                    .flex()
                    .items_center()
                    .justify_center()
                    .opacity(active_t)
                    .child(now_playing_bars(playing, 1.0)),
            )
        });

    Button::new(ElementId::NamedInteger("home-recent".into(), song.id()))
        .custom(variant)
        .accessibility_label(if is_current {
            t!("common.now_playing_title", title = title.as_ref())
        } else {
            t!("common.play_title", title = title.as_ref())
        })
        .flex_1()
        .min_w_0()
        .mt(px(-1.0 * t))
        .h(px(64.0))
        .p(px(11.0))
        .rounded(m::radius_md())
        .on_hover(page_hover(key, window))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.play_home_recent_song(song_id, cx);
        }))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(12.0))
                .child(cover)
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
                                .text_color(title_color)
                                .child(title),
                        )
                        .child(artist_element),
                ),
        )
}

impl AppShell {
    /// 未登录时的首页分支：只保留引导与探索入口，不加载账号数据。
    pub(super) fn render_signed_out_home_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let restoring = self.auth.auth_state == AuthState::Restoring;
        let explore = SoftButton::new("home-guest-explore", t!("home.explore_music")).on_click(
            cx.listener(|this, _, _, cx| {
                this.push_view(View::Discover, cx);
            }),
        );
        let sign_in = primary_button(cx, window, "home-guest-sign-in", &t!("auth.sign_in"))
            .w_full()
            .h(px(40.0))
            .mt(px(4.0))
            .rounded(m::radius_md())
            .text_size(m::text_px(12.0))
            .on_click(cx.listener(|this, _, _, cx| this.open_sign_in(cx)));
        let eyebrow = t!("library.eyebrow").to_string();

        div()
            .v_flex()
            .w_full()
            .child(heading(
                cx,
                layout,
                Some(eyebrow.as_str()),
                &t!("nav.home"),
                None,
                Some(explore.into_any_element()),
            ))
            .child(
                div()
                    .w_full()
                    .mb(px(37.0))
                    .p(px(if layout.small { 28.0 } else { 44.0 }))
                    .flex()
                    .flex_col()
                    .items_center()
                    .text_center()
                    .gap(px(14.0))
                    .child(
                        div()
                            .w(px(72.0))
                            .h(px(72.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(m::radius_xl())
                            .bg(m::blue_soft())
                            .text_color(m::blue())
                            .text_size(m::text_px(30.0))
                            .font_weight(FontWeight(650.0))
                            .child("♫"),
                    )
                    .child(
                        div()
                            .mt(px(6.0))
                            .text_size(m::text_px(23.0))
                            .line_height(m::line_px(28.0))
                            .font_weight(FontWeight(680.0))
                            .child(if restoring {
                                t!("home.restoring")
                            } else {
                                t!("home.starts_here")
                            }),
                    )
                    .child(
                        div()
                            .max_w(px(420.0))
                            .text_size(m::text_px(13.0))
                            .line_height(m::line_px(19.0))
                            .text_color(cx.theme().muted_foreground)
                            .child(if restoring {
                                t!("home.verifying")
                            } else {
                                t!("home.sign_in_hint")
                            }),
                    )
                    .child(div().mt(px(10.0)).w(px(160.0)).child(sign_in))
                    .child(
                        div()
                            .mt(px(2.0))
                            .text_size(m::text_px(11.0))
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("home.guest_hint")),
                    ),
            )
    }

    pub(super) fn render_home_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let see_all = link_button(cx, "home-see-all", &t!("common.see_all")).on_click(cx.listener(
            |this, _, _, cx| {
                this.push_view(View::RecentlyPlayed, cx);
            },
        ));
        let view_albums = link_button(cx, "home-view-albums", &t!("home.view_albums")).on_click(
            cx.listener(|this, _, _, cx| {
                this.push_view(View::Albums, cx);
            }),
        );

        let welcome_title = match (&self.home.user, &self.home.user_state) {
            (Some(profile), HomeLoadState::Ready | HomeLoadState::Loading) => {
                t!("home.welcome_back_name", name = profile.nickname).to_string()
            }
            _ => t!("home.welcome_back").to_string(),
        };
        let welcome_detail = match &self.home.user_state {
            HomeLoadState::Failed(error) => error.clone(),
            HomeLoadState::Ready if self.home.user.is_none() => {
                t!("home.personalize_hint").to_string()
            }
            _ => t!("home.pick_up_hint").to_string(),
        };
        let avatar: AnyElement = match &self.home.user {
            Some(profile) if !profile.avatar_url.is_empty() => {
                let mark = cover_mark(&profile.nickname, '♪');
                img(crate::image_url::avatar_medium(&profile.avatar_url))
                    .image_cache(&self.images)
                    .id(("home-avatar", profile.uid))
                    .w(px(66.0))
                    .h(px(66.0))
                    .rounded(m::radius_lg())
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(move || symbol_square(66.0, &mark).into_any_element())
                    .into_any_element()
            }
            _ => symbol_square(66.0, "♫").into_any_element(),
        };

        // 网格按行虚拟化：接口数据即使超量，也只为可见行创建卡片元素。
        let recent_columns = layout.cover_grid(m::PAGE_MAX_WIDTH).columns;
        // 首页固定展示两行，按当前列数截取，避免第二行出现空缺。
        let recent_display = (recent_columns * 2).min(self.home.recent.len());
        let style = self.song_list_style();
        let list_small = layout.compact_song_rows();
        let (current_song_id, playing) = {
            let player = self.shared.read(cx).player();
            (player.song_id(), player.state().is_playing())
        };
        let recent_content = match style {
            SongListStyle::Cover => {
                let recent_rows = recent_display.div_ceil(recent_columns);
                let recent_row_height = px(64.0 + 14.0);
                let recent_scroll = self.scroll.home_recent_scroll.clone();
                let recent_grid = virtual_rows(
                    cx,
                    &self.smooth_scroll,
                    VirtualListSpec {
                        id: "home-recent-grid",
                        scroll: recent_scroll,
                        row_height: recent_row_height,
                        columns: recent_columns,
                        rows: recent_rows,
                        height: virtual_grid_height(window, recent_rows, recent_row_height),
                    },
                    move |this, visible_range: Range<usize>, window, cx| {
                        let images = &this.images;
                        let rows = &this.song_row_cache;
                        this.home.recent[..recent_display]
                            .chunks(recent_columns)
                            .enumerate()
                            .filter(|(index, _)| visible_range.contains(index))
                            .map(|(_, chunk)| {
                                // 磁贴本身是 flex_1：行保持满宽，最后一行不足列数时
                                // 也由现有卡片均分剩余空间，不再居中或留下右侧空白。
                                h_flex()
                                    .w_full()
                                    .gap(px(m::GRID_GAP))
                                    .children(chunk.iter().map(|song| {
                                        recent_song_tile(
                                            cx,
                                            window,
                                            images,
                                            rows,
                                            song,
                                            current_song_id,
                                            playing,
                                        )
                                    }))
                                    .into_any_element()
                            })
                            .collect()
                    },
                );
                home_section_content(
                    cx,
                    &self.home.recent_state,
                    &t!("common.loading_recent"),
                    ContentEmpty {
                        glyph: "♪",
                        title: &t!("home.no_recent"),
                        detail: &t!("home.no_recent_hint"),
                        action: None,
                    },
                    "home-recent-retry",
                    recent_rows == 0,
                    ContentSkeleton::Songs {
                        rows: 3,
                        small: false,
                    },
                    recent_grid,
                )
            }
            SongListStyle::Index => {
                let recent_table = div()
                    .v_flex()
                    .w_full()
                    .child(numbered_song_head(style, list_small))
                    .child(numbered_song_table(
                        self,
                        cx,
                        &self.smooth_scroll,
                        window,
                        NumberedSongTable {
                            id: "home-recent-songs-virtual",
                            id_prefix: "home-recent",
                            scroll: self.scroll.home_recent_scroll.clone(),
                            small: list_small,
                            rows: recent_display,
                            songs: &self.home.recent[..recent_display],
                            show_artist: true,
                            play: AppShell::play_home_recent_song,
                            current: current_song_id,
                            playing,
                        },
                    ))
                    .into_any_element();
                home_section_content(
                    cx,
                    &self.home.recent_state,
                    &t!("common.loading_recent"),
                    ContentEmpty {
                        glyph: "♪",
                        title: &t!("home.no_recent"),
                        detail: &t!("home.no_recent_hint"),
                        action: None,
                    },
                    "home-recent-retry",
                    recent_display == 0,
                    ContentSkeleton::Songs {
                        rows: 5,
                        small: list_small,
                    },
                    recent_table,
                )
            }
        };

        let album_grid_metrics = layout.album_grid(m::PAGE_MAX_WIDTH);
        let natural_album_columns = album_grid_metrics.columns;
        let album_display = (natural_album_columns * 2).min(self.home.albums.len());
        // 单行不足自然列数时收窄列数；卡片宽度走共享的单行规则，
        // 随内容区宽度线性缩小而不是固定放大，多行网格保持自然列宽。
        let (album_columns, card_width) =
            m::album_single_row_metrics(album_grid_metrics, album_display, COVER_GRID_COMPACT_GAP);
        let album_rows = album_display.div_ceil(album_columns);
        let album_row_height =
            cover_grid_uniform_row_height(card_width, CoverTextLayout::album(), COVER_GRID_ROW_GAP);
        let album_scroll = self.scroll.home_album_scroll.clone();
        let album_grid = virtual_rows(
            cx,
            &self.smooth_scroll,
            VirtualListSpec {
                id: "home-album-grid",
                scroll: album_scroll,
                row_height: album_row_height,
                columns: album_columns,
                rows: album_rows,
                height: virtual_grid_height(window, album_rows, album_row_height),
            },
            move |this, visible_range: Range<usize>, _window, cx| {
                this.home.albums[..album_display]
                    .chunks(album_columns)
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
                                    "home-albums",
                                    card_width,
                                    playing,
                                )
                            }))
                            .into_any_element()
                    })
                    .collect()
            },
        );
        let album_content = home_section_content(
            cx,
            &self.home.albums_state,
            &t!("home.loading_albums"),
            ContentEmpty {
                glyph: "◉",
                title: &t!("home.no_albums"),
                detail: &t!("home.no_albums_hint"),
                action: None,
            },
            "home-albums-retry",
            album_rows == 0,
            ContentSkeleton::Grid {
                cards: 3,
                columns: album_columns,
                card_width,
                text_layout: CoverTextLayout::album(),
            },
            album_grid,
        );
        let eyebrow = t!("library.eyebrow").to_string();

        div()
            .v_flex()
            .w_full()
            .gap(px(0.0))
            .child(heading(
                cx,
                layout,
                Some(eyebrow.as_str()),
                &t!("nav.home"),
                None,
                None,
            ))
            .child(
                div()
                    .mb(px(32.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(25.0))
                    .p(px(22.0))
                    .px(px(24.0))
                    .rounded(m::radius_lg())
                    .bg(m::surface_group())
                    .child(
                        div()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(m::text_px(21.0))
                                    .font_weight(FontWeight(680.0))
                                    .child(welcome_title),
                            )
                            .child(
                                div()
                                    .mt(px(6.0))
                                    .text_size(m::text_px(12.0))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(welcome_detail),
                            ),
                    )
                    .child(avatar),
            )
            .child(
                div()
                    .mb(px(37.0))
                    .v_flex()
                    .gap(px(14.0))
                    .child(section_heading(
                        &t!("nav.recent"),
                        Some(see_all.into_any_element()),
                    ))
                    .child(recent_content),
            )
            .child(
                div()
                    .mb(px(37.0))
                    .v_flex()
                    .child(section_heading(
                        &t!("home.library_albums"),
                        Some(view_albums.into_any_element()),
                    ))
                    .child(album_content),
            )
    }
}

impl AppShell {
    /// 首页用户资料在 tokio 运行时请求；最近播放与收藏专辑复用列表页的
    /// 200 条结果（首页只截取前几条），避免同一接口在启动时请求两遍。
    /// 已缓存的头像与昵称会保留到服务端确认，避免启动时闪烁。
    pub(crate) fn load_home(&mut self, cx: &mut Context<Self>) {
        self.song_row_cache.clear();
        self.home.revision += 1;
        let revision = self.home.revision;
        self.home.recent.clear();
        self.home.albums.clear();
        // Restoring 也需要发起校验请求，只有明确的 SignedOut 才跳过。
        if self.auth.auth_state == AuthState::SignedOut {
            self.clear_account_data();
            // Discover 页不依赖登录：游客也能看到推荐歌单与新碟。
            self.load_discover(cx);
            cx.notify();
            return;
        }
        self.home.user_state = HomeLoadState::Loading;
        self.home.recent_state = HomeLoadState::Loading;
        self.home.albums_state = HomeLoadState::Loading;
        // 列表页与首页并行取数；侧边栏计数等它们回来后统一刷新。
        self.load_library(cx);
        self.load_library_albums(cx);
        self.load_discover(cx);
        cx.notify();

        let service = self.service.clone();
        let (user_tx, user_rx) = tokio::sync::oneshot::channel();
        runtime::handle().spawn(async move {
            let result = service.login_status().await;
            let _ = user_tx.send(result);
        });

        self.tasks.home_task = cx.spawn(async move |this, cx| {
            let user = match user_rx.await {
                Ok(result) => result,
                Err(_) => Err(ServiceError::Request(
                    t!("auth.login_status_cancelled").to_string(),
                )),
            };
            let _ = this.update(cx, |view, cx| {
                if view.home.revision != revision {
                    return;
                }
                let mut invalid_session = false;
                match user {
                    Ok(Some(profile)) => {
                        let session =
                            CachedSession::new(profile.clone(), view.auth.session_refreshable);
                        if let Some(store) = &view.auth.profile_store {
                            if let Err(error) = store.save(&session) {
                                eprintln!("Saving session cache failed: {error}");
                            }
                        }
                        view.home.user = Some(profile);
                        view.home.user_state = HomeLoadState::Ready;
                        view.auth.auth_state = AuthState::SignedIn;
                        // 喜欢成员集合只依赖 uid，与歌单列表并行加载；
                        // 心形不必等收藏页排序与详情。
                        view.load_liked_members(cx);
                        view.load_playlists(cx);
                        if view.router.page() == NavPage::Playlist {
                            view.load_playlist(cx);
                        }
                    }
                    Ok(None) => invalid_session = true,
                    Err(error) => {
                        if matches!(error, ServiceError::AuthRequired(_)) {
                            invalid_session = true;
                        } else {
                            eprintln!("Home profile failed: {error}");
                            view.home.user_state = HomeLoadState::Failed(error.to_string());
                        }
                    }
                }
                if invalid_session {
                    view.invalidate_session();
                }
                cx.notify();
            });
        });
    }

    /// 侧边栏歌单；需要在登录资料拿到 uid 之后调用。
    fn load_playlists(&mut self, cx: &mut Context<Self>) {
        self.catalog.revision += 1;
        let revision = self.catalog.revision;
        self.catalog.playlists.clear();
        let Some(uid) = self.home.user.as_ref().map(|user| user.uid) else {
            self.catalog.state = HomeLoadState::Idle;
            return;
        };
        self.catalog.state = HomeLoadState::Loading;
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.playlists_task = cx.spawn(async move |_, cx| {
            let request = UserPlaylistRequest::new(uid).with_page(PLAYLIST_LIMIT, 0);
            let result =
                offload_request(async move { service.user_playlists(&request).await }).await;
            let _ = view.update(cx, |this, cx| {
                if this.catalog.revision != revision {
                    return;
                }
                match result {
                    Ok(playlists) => {
                        let favorite_id = playlists
                            .iter()
                            .find(|item| item.is_liked)
                            .map(|item| item.id);
                        let favorite_changed = this.catalog.favorite_playlist_id != favorite_id;
                        this.catalog.favorite_playlist_id = favorite_id;
                        this.catalog.favorite_playlist_known = favorite_id.is_some();
                        this.catalog.playlists = playlists;
                        this.catalog.state = HomeLoadState::Ready;
                        // 红心歌单 ID 已解析，可以给成员快照补排序与详情。
                        this.maybe_load_liked_details(cx);
                        // 冷启动时详情可能先于歌单列表加载，此时要用刚解析出的红心 ID 重拉，
                        // 否则该入口会停留在未重排的 trackIds 之外的顺序。
                        let showing_favorite = favorite_id.is_some()
                            && this.router.current().playlist_id() == favorite_id;
                        if this.router.page() == NavPage::Playlist
                            && ((favorite_changed && showing_favorite)
                                || matches!(this.playlist_detail.detail_state, HomeLoadState::Idle))
                        {
                            this.load_playlist(cx);
                        }
                    }
                    Err(ServiceError::AuthRequired(_)) => this.invalidate_session(),
                    Err(error) => {
                        eprintln!("User playlists failed: {error}");
                        this.catalog.state = HomeLoadState::Failed(error.to_string());
                        // 歌单列表失败时成员快照照常可用；详情退回 `likelist` 顺序。
                        this.maybe_load_liked_details(cx);
                    }
                }
                cx.notify();
            });
        });
    }
}
