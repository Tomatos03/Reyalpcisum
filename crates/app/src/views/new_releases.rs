//! 新发行页：新碟 / 新歌 / 新 MV。
//!
//! - 顶部下划线 tab 切换三类内容，右侧地区下拉按 tab 独立保存；
//! - 新碟支持「最新发行 / 本周热门 / 本月热门」纯文字筛选与按钮分页；
//! - 新歌走 `top_song`（最多 100 首），新 MV 走 `mv_all`（`order=最新`，每页 30 条）；
//! - 新歌与新 MV 不做假分页。切换 tab 首次按需加载，已加载数据保留。

use std::collections::HashSet;

use rust_i18n::t;

use gpui::base::{h_flex, StyledExt as _};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui::component::tab::{Tab, TabBar};
use gpui::{
    div, Anchor, AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window,
};
use reyalpcisum_core::service::catalog::{CatalogAlbum, CatalogPage, HotAlbumPeriod};

use super::super::metrics as m;
use super::super::state::{HomeLoadState, NewReleasePeriod, NewReleaseRegion, NewReleasesTab};
use super::super::AppShell;
use super::discover::discover_request;
use crate::component::*;
use crate::load::offload_request;
use gpui::px;

/// 新碟每页条数（最新发行与热门榜单共用）。
const NEW_RELEASES_ALBUM_PAGE: u32 = 24;
/// 最新 MV 一次请求条数。
const NEW_RELEASES_MV_LIMIT: u32 = 30;
/// 地区筛选菜单最大高度，与 Discover 曲风菜单保持一致。
const REGION_MENU_MAX_HEIGHT: f32 = 180.0;

const ALBUM_SONG_REGIONS: [NewReleaseRegion; 5] = [
    NewReleaseRegion::All,
    NewReleaseRegion::Chinese,
    NewReleaseRegion::Western,
    NewReleaseRegion::Korean,
    NewReleaseRegion::Japanese,
];

const MV_REGIONS: [NewReleaseRegion; 6] = [
    NewReleaseRegion::All,
    NewReleaseRegion::Mainland,
    NewReleaseRegion::Gangtai,
    NewReleaseRegion::Western,
    NewReleaseRegion::Japanese,
    NewReleaseRegion::Korean,
];

fn region_options(tab: NewReleasesTab) -> &'static [NewReleaseRegion] {
    match tab {
        NewReleasesTab::Albums | NewReleasesTab::Songs => &ALBUM_SONG_REGIONS,
        NewReleasesTab::Mvs => &MV_REGIONS,
    }
}

fn region_label(region: NewReleaseRegion) -> String {
    match region {
        NewReleaseRegion::All => t!("new_releases.region_all").to_string(),
        NewReleaseRegion::Chinese => t!("new_releases.region_chinese").to_string(),
        NewReleaseRegion::Mainland => t!("new_releases.region_mainland").to_string(),
        NewReleaseRegion::Gangtai => t!("new_releases.region_gangtai").to_string(),
        NewReleaseRegion::Western => t!("new_releases.region_western").to_string(),
        NewReleaseRegion::Korean => t!("new_releases.region_korean").to_string(),
        NewReleaseRegion::Japanese => t!("new_releases.region_japanese").to_string(),
    }
}

/// 新碟 / 新歌接口的 `area` 参数（`album_new` 与 `top_album` 共用）。
fn region_album_area(region: NewReleaseRegion) -> &'static str {
    match region {
        NewReleaseRegion::Chinese => "ZH",
        NewReleaseRegion::Western => "EA",
        NewReleaseRegion::Korean => "KR",
        NewReleaseRegion::Japanese => "JP",
        _ => "ALL",
    }
}

/// 新歌速递 `top_song` 的 `type` 参数：全部 0 / 华语 7 / 欧美 96 / 韩国 16 / 日本 8。
fn region_song_type(region: NewReleaseRegion) -> u32 {
    match region {
        NewReleaseRegion::Chinese => 7,
        NewReleaseRegion::Western => 96,
        NewReleaseRegion::Korean => 16,
        NewReleaseRegion::Japanese => 8,
        _ => 0,
    }
}

/// 最新 MV 的 `area` 参数（`mv_all`）：全部 / 内地 / 港台 / 欧美 / 日本 / 韩国。
fn region_mv_area(region: NewReleaseRegion) -> &'static str {
    match region {
        NewReleaseRegion::Mainland => "内地",
        NewReleaseRegion::Gangtai => "港台",
        NewReleaseRegion::Western => "欧美",
        NewReleaseRegion::Japanese => "日本",
        NewReleaseRegion::Korean => "韩国",
        _ => "全部",
    }
}

fn period_label(period: NewReleasePeriod) -> String {
    match period {
        NewReleasePeriod::Latest => t!("new_releases.period_latest").to_string(),
        NewReleasePeriod::WeekHot => t!("new_releases.period_week").to_string(),
        NewReleasePeriod::MonthHot => t!("new_releases.period_month").to_string(),
    }
}

fn album_period_filter(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    id: &'static str,
    period: NewReleasePeriod,
    active: bool,
) -> AnyElement {
    let key = format!("new-releases-period-{id}");
    let hover_t = page_hover_t(key.clone(), window, cx, 240);
    let color = if active {
        m::text()
    } else {
        m::mix(m::secondary(), m::text(), hover_t)
    };
    div()
        .id(key.clone())
        .cursor_pointer()
        .px(px(2.0))
        .py(px(3.0))
        .rounded(m::radius_sm())
        .text_size(m::text_px(12.0))
        .font_weight(if active {
            FontWeight(650.0)
        } else {
            FontWeight(500.0)
        })
        .text_color(color)
        .active(|style| style.opacity(0.7))
        .on_hover(page_hover(key, window))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.select_new_releases_period(period, cx);
            cx.notify();
        }))
        .child(period_label(period))
        .into_any_element()
}

impl AppShell {
    fn new_releases_region_filter(&self, cx: &mut Context<Self>) -> AnyElement {
        let key = "new-releases-region-filter";
        let variant = ButtonCustomVariant::new(cx)
            .color(m::button_neutral())
            .foreground(m::button_neutral_foreground_hover())
            .hover(m::button_neutral())
            .active(m::button_neutral_active())
            .shadow(false);
        let tab = self.new_releases.tab;
        let current = self.new_releases.region_for_tab(tab);
        let options = region_options(tab);
        let view = cx.entity();

        Button::new(key)
            .custom(variant)
            .accessibility_label(t!("new_releases.region_filter").to_string())
            .label(region_label(current))
            .h(px(29.0))
            .px(px(13.0))
            .rounded_full()
            .text_size(m::text_px(10.0))
            .font_weight(FontWeight(600.0))
            .dropdown_caret(true)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                let mut menu = menu.scrollable(true).max_h(px(REGION_MENU_MAX_HEIGHT));
                for &option in options {
                    let active = option == current;
                    let view = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(region_label(option))
                            .checked(active)
                            .on_click(move |_, _, cx| {
                                view.update(cx, |this, cx| {
                                    this.select_new_releases_region(tab, option, cx);
                                    cx.notify();
                                });
                            }),
                    );
                }
                menu
            })
            .into_any_element()
    }

    pub(super) fn render_new_releases_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let eyebrow = t!("new_releases.eyebrow").to_string();
        let title = t!("nav.new_releases").to_string();
        let head = heading(
            cx,
            layout,
            Some(eyebrow.as_str()),
            &title,
            None,
            None,
        );

        let tabs = TabBar::new("new-releases-tabs")
            .underline()
            .bar_border(false)
            .w_full()
            .suffix(self.new_releases_region_filter(cx))
            .selected_index(self.new_releases.tab.index())
            .children([
                Tab::new().label(t!("new_releases.tab_albums").to_string()),
                Tab::new().label(t!("new_releases.tab_songs").to_string()),
                Tab::new().label(t!("new_releases.tab_mvs").to_string()),
            ])
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                this.select_new_releases_tab(NewReleasesTab::from_index(*index), cx);
            }));
        let tab_row = div().w_full().min_w_0().mb(px(18.0)).child(tabs);

        let content: AnyElement = match self.new_releases.tab {
            NewReleasesTab::Albums => self.render_new_releases_albums(layout, window, cx),
            NewReleasesTab::Songs => self.render_new_releases_songs(layout, window, cx),
            NewReleasesTab::Mvs => self.render_new_releases_mvs(layout, window, cx),
        };

        div()
            .v_flex()
            .w_full()
            .child(head)
            .child(tab_row)
            .child(content)
    }

    fn render_new_releases_albums(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.new_releases.albums_state.clone();
        let album_grid = layout.cover_grid(m::PAGE_MAX_WIDTH);
        let period_row = h_flex()
            .w_full()
            .items_center()
            .gap(px(22.0))
            .mb(px(16.0))
            .children(
                [
                    ("latest", NewReleasePeriod::Latest),
                    ("week", NewReleasePeriod::WeekHot),
                    ("month", NewReleasePeriod::MonthHot),
                ]
                .into_iter()
                .map(|(id, period)| {
                    album_period_filter(
                        cx,
                        window,
                        id,
                        period,
                        self.new_releases.album_period == period,
                    )
                }),
            );

        let albums = &self.new_releases.albums;
        let grid: AnyElement = if albums.is_empty() {
            div().into_any_element()
        } else {
            virtual_album_grid_from(
                self,
                cx,
                &self.smooth_scroll,
                window,
                VirtualCoverGrid {
                    id: "new-releases-albums-virtual",
                    id_prefix: "new-releases-albums",
                    columns: album_grid.columns,
                    max_width: album_grid.card_width,
                    scroll: self.scroll.new_releases_album_scroll.clone(),
                },
                albums,
            )
        };

        let mut body = div().v_flex().w_full().child(grid);
        if let Some(notice) = &self.new_releases.albums_notice {
            body = body.child(div().mt(px(12.0)).child(note_text(cx, notice)));
        }
        if matches!(state, HomeLoadState::Ready) && !albums.is_empty() {
            if self.new_releases.albums_has_more {
                body = body.child(load_more_row(
                    load_more_button(
                        "new-releases-albums-more",
                        self.new_releases.albums_loading_more,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.load_more_new_releases_albums(cx);
                        cx.notify();
                    })),
                ));
            } else {
                body = body.child(load_more_end_row(&t!("load_more.end")));
            }
        }

        let content = content_list_state(
            cx,
            &state,
            &t!("new_releases.loading_albums"),
            ContentEmpty {
                glyph: "◉",
                title: &t!("new_releases.no_albums"),
                detail: &t!("new_releases.no_albums_hint"),
                action: None,
            },
            "new-releases-albums-retry",
            AppShell::load_new_releases_albums,
            albums.is_empty(),
            ContentSkeleton::Grid {
                cards: album_grid.columns.max(1) * 2,
                columns: album_grid.columns,
                card_width: album_grid.card_width,
                text_layout: CoverTextLayout::album(),
            },
            body.into_any_element(),
        );

        div()
            .v_flex()
            .w_full()
            .child(period_row)
            .child(content)
            .into_any_element()
    }

    fn render_new_releases_songs(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.new_releases.songs_state.clone();
        let small = layout.small;
        let (current, playing) = {
            let player = self.shared.read(cx).player();
            (player.song_id(), player.state().is_playing())
        };
        let has_songs = !self.new_releases.songs.is_empty();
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
                    id: "new-releases-songs-virtual",
                    id_prefix: "new-release-song",
                    scroll: self.scroll.new_releases_song_scroll.clone(),
                    small: layout.compact_song_rows(),
                    rows: self.new_releases.songs.len(),
                    songs: &self.new_releases.songs,
                    show_artist: true,
                    play: AppShell::play_new_releases_song,
                    current,
                    playing,
                },
            ))
            .into_any_element();

        content_list_state(
            cx,
            &state,
            &t!("new_releases.loading_songs"),
            ContentEmpty {
                glyph: "♪",
                title: &t!("new_releases.no_songs"),
                detail: &t!("new_releases.no_songs_hint"),
                action: None,
            },
            "new-releases-songs-retry",
            AppShell::load_new_releases_songs,
            !has_songs,
            ContentSkeleton::Songs {
                rows: 8,
                small: layout.compact_song_rows(),
            },
            tracks,
        )
    }

    fn render_new_releases_mvs(
        &self,
        layout: &m::Layout,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.new_releases.mvs_state.clone();
        let mv_grid = layout.mv_grid(m::PAGE_MAX_WIDTH);
        let has_mvs = !self.new_releases.mvs.is_empty();
        let grid = div()
            .w_full()
            .grid()
            .grid_cols(mv_grid.columns.max(1) as u16)
            .gap(px(m::GRID_GAP))
            .children(self.new_releases.mvs.iter().map(|mv| {
                let id = mv.id;
                mv_card(&self.images, mv, MvCardWidth::Fill, MvCardTone::Page).on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.focus_handle.focus(window, cx);
                        this.open_mv(id, window, cx);
                    }),
                )
            }));

        let mut body = div().v_flex().w_full().child(grid);
        if let Some(notice) = &self.new_releases.mvs_notice {
            body = body.child(div().mt(px(12.0)).child(note_text(cx, notice)));
        }
        if matches!(state, HomeLoadState::Ready) && has_mvs {
            if self.new_releases.mvs_has_more {
                body = body.child(load_more_row(
                    load_more_button("new-releases-mvs-more", self.new_releases.mvs_loading_more)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.load_more_new_releases_mvs(cx);
                            cx.notify();
                        })),
                ));
            } else {
                body = body.child(load_more_end_row(&t!("load_more.end")));
            }
        }

        content_list_state(
            cx,
            &state,
            &t!("new_releases.loading_mvs"),
            ContentEmpty {
                glyph: "▷",
                title: &t!("new_releases.no_mvs"),
                detail: &t!("new_releases.no_mvs_hint"),
                action: None,
            },
            "new-releases-mvs-retry",
            AppShell::load_new_releases_mvs,
            !has_mvs,
            ContentSkeleton::Grid {
                cards: mv_grid.columns.max(1) * 2,
                columns: mv_grid.columns,
                card_width: mv_grid.card_width,
                text_layout: CoverTextLayout::album(),
            },
            body.into_any_element(),
        )
    }
}

impl AppShell {
    /// 当前 tab 尚未加载时发起首屏请求；已有数据则保留。
    pub(crate) fn ensure_new_releases_tab(&mut self, cx: &mut Context<Self>) {
        match self.new_releases.tab {
            NewReleasesTab::Albums
                if matches!(self.new_releases.albums_state, HomeLoadState::Idle) =>
            {
                self.load_new_releases_albums(cx);
            }
            NewReleasesTab::Songs
                if matches!(self.new_releases.songs_state, HomeLoadState::Idle) =>
            {
                self.load_new_releases_songs(cx);
            }
            NewReleasesTab::Mvs if matches!(self.new_releases.mvs_state, HomeLoadState::Idle) => {
                self.load_new_releases_mvs(cx);
            }
            _ => {}
        }
    }

    pub(crate) fn select_new_releases_tab(&mut self, tab: NewReleasesTab, cx: &mut Context<Self>) {
        if self.new_releases.tab == tab {
            return;
        }
        self.new_releases.tab = tab;
        self.ensure_new_releases_tab(cx);
        cx.notify();
    }

    pub(crate) fn select_new_releases_region(
        &mut self,
        tab: NewReleasesTab,
        region: NewReleaseRegion,
        cx: &mut Context<Self>,
    ) {
        if self.new_releases.region_for_tab(tab) == region {
            return;
        }
        self.new_releases.set_region_for_tab(tab, region);
        match tab {
            NewReleasesTab::Albums => self.load_new_releases_albums(cx),
            NewReleasesTab::Songs => self.load_new_releases_songs(cx),
            NewReleasesTab::Mvs => self.load_new_releases_mvs(cx),
        }
        cx.notify();
    }

    pub(crate) fn select_new_releases_period(
        &mut self,
        period: NewReleasePeriod,
        cx: &mut Context<Self>,
    ) {
        if self.new_releases.album_period == period {
            return;
        }
        self.new_releases.album_period = period;
        self.load_new_releases_albums(cx);
        cx.notify();
    }

    /// 新碟首屏：最新发行按 `album_new` 分页，本周/本月热门走 `top_album`。
    pub(crate) fn load_new_releases_albums(&mut self, cx: &mut Context<Self>) {
        self.new_releases.albums_revision = self.new_releases.albums_revision.wrapping_add(1);
        let revision = self.new_releases.albums_revision;
        let region = self.new_releases.album_region;
        let period = self.new_releases.album_period;
        self.new_releases.albums.clear();
        self.new_releases.albums_state = HomeLoadState::Loading;
        self.new_releases.album_offset = 0;
        self.new_releases.albums_has_more = false;
        self.new_releases.albums_loading_more = false;
        self.new_releases.albums_notice = None;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.new_releases_albums_task = cx.spawn(async move |_, cx| {
            let area = region_album_area(region);
            let result = offload_request(async move {
                match period {
                    NewReleasePeriod::Latest => {
                        discover_request(service.new_albums(area, NEW_RELEASES_ALBUM_PAGE, 0))
                            .await
                            .map(latest_albums_page)
                    }
                    NewReleasePeriod::WeekHot => {
                        discover_request(service.hot_albums(
                            area,
                            HotAlbumPeriod::Week,
                            NEW_RELEASES_ALBUM_PAGE,
                            0,
                        ))
                        .await
                    }
                    NewReleasePeriod::MonthHot => {
                        discover_request(service.hot_albums(
                            area,
                            HotAlbumPeriod::Month,
                            NEW_RELEASES_ALBUM_PAGE,
                            0,
                        ))
                        .await
                    }
                }
            })
            .await;

            let _ = view.update(cx, |this, cx| {
                if this.new_releases.albums_revision != revision {
                    return;
                }
                match result {
                    Ok(page) => {
                        let mut seen = HashSet::new();
                        let mut items = Vec::with_capacity(page.items.len());
                        for album in page.items {
                            if album.id != 0
                                && !album.name.trim().is_empty()
                                && seen.insert(album.id)
                            {
                                items.push(album);
                            }
                        }
                        this.new_releases.album_offset =
                            page.next_cursor.min(u32::MAX as u64) as u32;
                        this.new_releases.albums_has_more = page.has_more;
                        this.new_releases.albums = items;
                        this.new_releases.albums_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("New releases albums failed: {error}");
                        this.new_releases.albums_state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 新碟加载更多：按 ID 去重追加；空页或不足一页时终止分页。
    pub(crate) fn load_more_new_releases_albums(&mut self, cx: &mut Context<Self>) {
        if self.new_releases.albums_loading_more || !self.new_releases.albums_has_more {
            return;
        }
        self.new_releases.albums_loading_more = true;
        self.new_releases.albums_notice = None;
        let revision = self.new_releases.albums_revision;
        let region = self.new_releases.album_region;
        let period = self.new_releases.album_period;
        let offset = self.new_releases.album_offset;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.new_releases_album_more_task = cx.spawn(async move |_, cx| {
            let area = region_album_area(region);
            let result = offload_request(async move {
                match period {
                    NewReleasePeriod::Latest => {
                        discover_request(service.new_albums(area, NEW_RELEASES_ALBUM_PAGE, offset))
                            .await
                            .map(|items| {
                                let returned = items.len();
                                let has_more =
                                    returned > 0 && returned as u32 >= NEW_RELEASES_ALBUM_PAGE;
                                CatalogPage {
                                    items,
                                    next_cursor: (offset as u64).saturating_add(returned as u64),
                                    has_more,
                                }
                            })
                    }
                    NewReleasePeriod::WeekHot => {
                        discover_request(service.hot_albums(
                            area,
                            HotAlbumPeriod::Week,
                            NEW_RELEASES_ALBUM_PAGE,
                            offset,
                        ))
                        .await
                    }
                    NewReleasePeriod::MonthHot => {
                        discover_request(service.hot_albums(
                            area,
                            HotAlbumPeriod::Month,
                            NEW_RELEASES_ALBUM_PAGE,
                            offset,
                        ))
                        .await
                    }
                }
            })
            .await;

            let _ = view.update(cx, |this, cx| {
                if this.new_releases.albums_revision != revision {
                    return;
                }
                this.new_releases.albums_loading_more = false;
                match result {
                    Ok(page) => {
                        let returned = page.items.len();
                        let mut seen: HashSet<u64> = this
                            .new_releases
                            .albums
                            .iter()
                            .map(|album| album.id)
                            .collect();
                        for album in page.items {
                            if album.id != 0
                                && !album.name.trim().is_empty()
                                && seen.insert(album.id)
                            {
                                this.new_releases.albums.push(album);
                            }
                        }
                        this.new_releases.album_offset =
                            page.next_cursor.min(u32::MAX as u64) as u32;
                        this.new_releases.albums_has_more = page.has_more && returned > 0;
                        this.new_releases.albums_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("New releases albums load more failed: {error}");
                        this.new_releases.albums_notice = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 新歌速递首屏；接口返回最多 100 首，不分页。
    pub(crate) fn load_new_releases_songs(&mut self, cx: &mut Context<Self>) {
        self.new_releases.songs_revision = self.new_releases.songs_revision.wrapping_add(1);
        let revision = self.new_releases.songs_revision;
        let region = self.new_releases.song_region;
        self.new_releases.songs.clear();
        self.new_releases.songs_state = HomeLoadState::Loading;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.new_releases_songs_task = cx.spawn(async move |_, cx| {
            let area_type = region_song_type(region);
            let result =
                offload_request(
                    async move { discover_request(service.new_songs(area_type)).await },
                )
                .await;
            let _ = view.update(cx, |this, cx| {
                if this.new_releases.songs_revision != revision {
                    return;
                }
                match result {
                    Ok(songs) => {
                        this.new_releases.songs = songs;
                        this.new_releases.songs_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("New releases songs failed: {error}");
                        this.new_releases.songs_state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 最新 MV 首屏：`mv_all`（`order=最新`）按 offset / limit 分页。
    pub(crate) fn load_new_releases_mvs(&mut self, cx: &mut Context<Self>) {
        self.new_releases.mvs_revision = self.new_releases.mvs_revision.wrapping_add(1);
        let revision = self.new_releases.mvs_revision;
        let region = self.new_releases.mv_region;
        self.new_releases.mvs.clear();
        self.new_releases.mvs_state = HomeLoadState::Loading;
        self.new_releases.mv_offset = 0;
        self.new_releases.mvs_has_more = false;
        self.new_releases.mvs_loading_more = false;
        self.new_releases.mvs_notice = None;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.new_releases_mvs_task = cx.spawn(async move |_, cx| {
            let area = region_mv_area(region);
            let result = offload_request(async move {
                discover_request(service.latest_mvs(area, NEW_RELEASES_MV_LIMIT, 0)).await
            })
            .await;
            let _ = view.update(cx, |this, cx| {
                if this.new_releases.mvs_revision != revision {
                    return;
                }
                match result {
                    Ok(page) => {
                        let mut seen = HashSet::new();
                        this.new_releases.mvs = page
                            .items
                            .into_iter()
                            .filter(|mv| mv.id != 0 && seen.insert(mv.id))
                            .collect();
                        this.new_releases.mv_offset = page.next_cursor.min(u32::MAX as u64) as u32;
                        this.new_releases.mvs_has_more = page.has_more;
                        this.new_releases.mvs_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("New releases MVs failed: {error}");
                        this.new_releases.mvs_state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 最新 MV 加载更多：按 ID 去重追加，服务端 `hasMore` 或返回空页时终止。
    pub(crate) fn load_more_new_releases_mvs(&mut self, cx: &mut Context<Self>) {
        if self.new_releases.mvs_loading_more || !self.new_releases.mvs_has_more {
            return;
        }
        self.new_releases.mvs_loading_more = true;
        self.new_releases.mvs_notice = None;
        let revision = self.new_releases.mvs_revision;
        let region = self.new_releases.mv_region;
        let offset = self.new_releases.mv_offset;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.new_releases_mv_more_task = cx.spawn(async move |_, cx| {
            let area = region_mv_area(region);
            let result = offload_request(async move {
                discover_request(service.latest_mvs(area, NEW_RELEASES_MV_LIMIT, offset)).await
            })
            .await;
            let _ = view.update(cx, |this, cx| {
                if this.new_releases.mvs_revision != revision {
                    return;
                }
                this.new_releases.mvs_loading_more = false;
                match result {
                    Ok(page) => {
                        let returned = page.items.len();
                        let mut seen: HashSet<u64> =
                            this.new_releases.mvs.iter().map(|mv| mv.id).collect();
                        for mv in page.items {
                            if mv.id != 0 && seen.insert(mv.id) {
                                this.new_releases.mvs.push(mv);
                            }
                        }
                        this.new_releases.mv_offset = page.next_cursor.min(u32::MAX as u64) as u32;
                        this.new_releases.mvs_has_more = page.has_more && returned > 0;
                        this.new_releases.mvs_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("New releases MVs load more failed: {error}");
                        this.new_releases.mvs_notice = Some(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }
}

fn latest_albums_page(items: Vec<CatalogAlbum>) -> CatalogPage<CatalogAlbum> {
    let returned = items.len();
    CatalogPage {
        items,
        next_cursor: returned as u64,
        has_more: returned > 0 && returned as u32 >= NEW_RELEASES_ALBUM_PAGE,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        region_album_area, region_mv_area, region_options, region_song_type, ALBUM_SONG_REGIONS,
        MV_REGIONS,
    };
    use crate::state::{NewReleaseRegion, NewReleasesTab};

    #[test]
    fn region_options_match_tab_capabilities() {
        assert_eq!(region_options(NewReleasesTab::Albums), &ALBUM_SONG_REGIONS);
        assert_eq!(region_options(NewReleasesTab::Songs), &ALBUM_SONG_REGIONS);
        assert_eq!(region_options(NewReleasesTab::Mvs), &MV_REGIONS);
        assert_eq!(region_options(NewReleasesTab::Albums).len(), 5);
        assert_eq!(region_options(NewReleasesTab::Mvs).len(), 6);
    }

    #[test]
    fn region_parameters_follow_interface_codes() {
        assert_eq!(region_album_area(NewReleaseRegion::All), "ALL");
        assert_eq!(region_album_area(NewReleaseRegion::Chinese), "ZH");
        assert_eq!(region_album_area(NewReleaseRegion::Western), "EA");
        assert_eq!(region_album_area(NewReleaseRegion::Korean), "KR");
        assert_eq!(region_album_area(NewReleaseRegion::Japanese), "JP");

        assert_eq!(region_song_type(NewReleaseRegion::All), 0);
        assert_eq!(region_song_type(NewReleaseRegion::Chinese), 7);
        assert_eq!(region_song_type(NewReleaseRegion::Western), 96);
        assert_eq!(region_song_type(NewReleaseRegion::Korean), 16);
        assert_eq!(region_song_type(NewReleaseRegion::Japanese), 8);

        assert_eq!(region_mv_area(NewReleaseRegion::All), "全部");
        assert_eq!(region_mv_area(NewReleaseRegion::Mainland), "内地");
        assert_eq!(region_mv_area(NewReleaseRegion::Gangtai), "港台");
        assert_eq!(region_mv_area(NewReleaseRegion::Western), "欧美");
        assert_eq!(region_mv_area(NewReleaseRegion::Japanese), "日本");
        assert_eq!(region_mv_area(NewReleaseRegion::Korean), "韩国");
    }
}
