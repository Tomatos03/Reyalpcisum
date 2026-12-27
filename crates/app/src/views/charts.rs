//! 排行榜页与榜单详情页：按接口分类浏览全部榜单，并播放单个榜单的完整曲目。
//!
//! 榜单列表来自 `toplist_detail_v2`；榜单详情复用歌单详情接口获取完整曲目。
//! 接口不提供趋势数据，详情页不展示趋势列，也不伪造排名变化。

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::{h_flex, StyledExt as _};
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, img, AnyElement, Context, ElementId, Entity, FontWeight, InteractiveElement as _,
    IntoElement, ObjectFit, ParentElement as _, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};
use reyalpcisum_core::library::model::{PlaylistMeta, Song};
use reyalpcisum_core::service::catalog::{CatalogChart, CatalogChartGroup};
use reyalpcisum_core::service::dto::PlaylistDetailRequest;
use reyalpcisum_core::service::music::ServiceError;

use super::super::format::format_count;
use super::super::image_cache::BoundedImageCache;
use super::super::metrics as m;
use super::super::state::{ChartRef, HomeLoadState, View};
use super::super::AppShell;
use super::discover::discover_request;
use crate::component::*;
use crate::load::offload_request;
use gpui::px;

/// 官方榜分组标识：排序置顶，并是唯一展示预览曲目的分组。
const OFFICIAL_CHART_CATEGORY: &str = "OFFICIAL";
/// 宽窗口下榜单卡片每行三列；窄内容区改为单列。
const CHART_GRID_COLUMNS: usize = 3;
/// 榜单卡片顶部封面边长（逻辑像素）。
const CHART_CARD_COVER_SIZE: f32 = 48.0;
/// 榜单卡片圆角与内边距（逻辑像素）。
const CHART_CARD_PADDING: f32 = 12.0;
/// 榜单卡片预览行中歌手名称的最大宽度（逻辑像素）。
const CHART_PREVIEW_ARTIST_MAX_WIDTH: f32 = 96.0;
/// 分组之间的纵向留白（逻辑像素）。
const CHART_GROUP_GAP: f32 = 28.0;
/// 榜单详情封面边长（逻辑像素）。
const CHART_DETAIL_COVER_SIZE: f32 = 148.0;
const CHART_DETAIL_COVER_SIZE_SMALL: f32 = 120.0;
/// 详情页操作按钮高度，与歌单详情页保持一致。
const CHART_HERO_ACTION_HEIGHT: f32 = 34.0;

/// 当前内容宽度下的列数（窄单列、宽三列）与卡片固定宽度。
fn chart_grid_metrics(layout: &m::Layout) -> (usize, f32) {
    let columns = if layout.small { 1 } else { CHART_GRID_COLUMNS };
    let content_width = layout.content_width_capped(m::PAGE_MAX_WIDTH);
    let gap_total = m::GRID_GAP * columns.saturating_sub(1) as f32;
    let card_width = ((content_width - gap_total) / columns as f32).max(1.0);
    (columns, card_width)
}

/// 无封面或加载失败时的实色占位方块：首字或音符符号。
fn chart_cover_placeholder(size: f32, radius: Pixels, name: &str) -> AnyElement {
    let glyph = name
        .chars()
        .find(|ch| !ch.is_whitespace())
        .map(|ch| ch.to_uppercase().collect::<String>())
        .unwrap_or_else(|| "♭".to_string());
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(radius)
        .bg(m::dark_surface())
        .text_size(m::text_px(if size >= 100.0 { 28.0 } else { 14.0 }))
        .font_weight(FontWeight(700.0))
        .text_color(m::cover_white())
        .child(glyph)
        .into_any_element()
}

fn chart_card(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    images: &Entity<BoundedImageCache>,
    chart: &CatalogChart,
    show_previews: bool,
    card_width: f32,
) -> AnyElement {
    let id = chart.id;
    let name = chart.name.clone();
    let cover_url = chart.cover_url.clone();
    let frequency = chart.update_frequency.trim().to_string();

    let key = crate::motion::composite_key("chart-card", "-", id);
    let hover_t = page_hover_t(key.clone(), window, cx, 200);
    let bg = m::mix(m::surface_raised(), m::surface_hover(), hover_t);

    let cover: AnyElement = if cover_url.is_empty() {
        chart_cover_placeholder(CHART_CARD_COVER_SIZE, m::radius_sm(), &name)
    } else {
        let fallback_name = name.clone();
        img(crate::image_url::row(&cover_url))
            .image_cache(images)
            .id(("chart-card-cover", id))
            .w(px(CHART_CARD_COVER_SIZE))
            .h(px(CHART_CARD_COVER_SIZE))
            .flex_shrink_0()
            .rounded(m::radius_sm())
            .object_fit(ObjectFit::Cover)
            .with_fallback(move || {
                chart_cover_placeholder(CHART_CARD_COVER_SIZE, m::radius_sm(), &fallback_name)
            })
            .into_any_element()
    };

    let top = h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .gap(px(12.0))
        .child(cover)
        .child(
            div()
                .min_w_0()
                .flex_1()
                .v_flex()
                .gap(px(3.0))
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(m::text_px(12.0))
                        .line_height(m::line_px(12.0))
                        .font_weight(FontWeight(640.0))
                        .text_color(cx.theme().foreground)
                        .child(name.clone()),
                )
                .when(!frequency.is_empty(), |el| {
                    el.child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(m::text_px(10.0))
                            .line_height(m::line_px(10.0))
                            .text_color(cx.theme().muted_foreground)
                            .child(frequency.clone()),
                    )
                }),
        );

    let previews = (show_previews && !chart.preview_tracks.is_empty()).then(|| {
        div().w_full().min_w_0().v_flex().gap(px(4.0)).children(
            chart
                .preview_tracks
                .iter()
                .enumerate()
                .map(|(index, track)| {
                    let emphasized = index == 0;
                    let rank = if track.rank > 0 {
                        track.rank.to_string()
                    } else {
                        (index + 1).to_string()
                    };
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(12.0))
                                .flex_shrink_0()
                                .text_size(m::text_px(10.0))
                                .line_height(m::line_px(10.0))
                                .font_weight(if emphasized {
                                    FontWeight(700.0)
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(match index {
                                    0 => m::rank_gold(),
                                    1 => m::rank_silver(),
                                    2 => m::rank_bronze(),
                                    _ => cx.theme().muted_foreground,
                                })
                                .child(rank),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(m::text_px(10.0))
                                .line_height(m::line_px(10.0))
                                .text_color(cx.theme().foreground)
                                .child(track.title.clone()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .max_w(px(CHART_PREVIEW_ARTIST_MAX_WIDTH))
                                .truncate()
                                .text_right()
                                .text_size(m::text_px(10.0))
                                .line_height(m::line_px(10.0))
                                .text_color(cx.theme().muted_foreground)
                                .child(track.artist.clone()),
                        )
                }),
        )
    });

    let click_name = name;
    let click_cover_url = cover_url;
    let click_frequency = frequency;

    div()
        .id(ElementId::NamedInteger(
            SharedString::new_static("chart-card"),
            id,
        ))
        .w(px(card_width))
        .flex_shrink_0()
        .min_w_0()
        .p(px(CHART_CARD_PADDING))
        .v_flex()
        .gap(px(10.0))
        .rounded(m::radius_md())
        .border_1()
        .border_color(m::border_black())
        .bg(bg)
        .cursor_pointer()
        .active(|style| style.opacity(0.92))
        .on_hover(page_hover(key, window))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.push_view(
                View::Chart(ChartRef {
                    id,
                    name: click_name.clone(),
                    cover_url: click_cover_url.clone(),
                    update_frequency: click_frequency.clone(),
                }),
                cx,
            );
        }))
        .child(top)
        .when_some(previews, |card, previews| card.child(previews))
        .into_any_element()
}

fn chart_group(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    images: &Entity<BoundedImageCache>,
    group: &CatalogChartGroup,
    columns: usize,
    card_width: f32,
) -> AnyElement {
    let show_previews = group.category_code == OFFICIAL_CHART_CATEGORY;
    let mut grid = div().v_flex().w_full().gap(px(m::GRID_GAP));
    for chunk in group.charts.chunks(columns.max(1)) {
        grid =
            grid.child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_start()
                    .gap(px(m::GRID_GAP))
                    .children(chunk.iter().map(|chart| {
                        chart_card(cx, window, images, chart, show_previews, card_width)
                    })),
            );
    }
    div()
        .v_flex()
        .w_full()
        .mb(px(CHART_GROUP_GAP))
        .child(content_section_heading(&group.name, None))
        .child(grid)
        .into_any_element()
}

impl AppShell {
    pub(super) fn render_charts_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let eyebrow = t!("charts.eyebrow").to_string();
        let title = t!("nav.charts").to_string();
        let head = heading(cx, layout, Some(eyebrow.as_str()), &title, None, None);

        let (columns, card_width) = chart_grid_metrics(layout);
        let mut body = div().v_flex().w_full();
        for group in &self.charts.groups {
            body = body.child(chart_group(
                cx,
                window,
                &self.images,
                group,
                columns,
                card_width,
            ));
        }

        let content = content_list_state(
            cx,
            &self.charts.state,
            &t!("charts.loading"),
            ContentEmpty {
                glyph: "▤",
                title: &t!("charts.no_charts"),
                detail: &t!("charts.no_charts_hint"),
                action: None,
            },
            "charts-retry",
            AppShell::load_charts,
            self.charts.groups.is_empty(),
            ContentSkeleton::ChartCards {
                cards: columns.saturating_mul(2).max(1),
                columns,
                card_width,
            },
            body.into_any_element(),
        );

        div().v_flex().w_full().child(head).child(content)
    }

    pub(super) fn render_chart_detail_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let small = layout.small;
        let list_small = layout.compact_song_rows();
        let style = self.song_list_style();
        let (current, playing) = {
            let player = self.shared.read(cx).player();
            (player.song_id(), player.state().is_playing())
        };
        let Some(chart) = self
            .chart_detail
            .chart
            .as_ref()
            .or_else(|| self.router.current().chart())
        else {
            return div().into_any_element();
        };
        let id = chart.id;
        let name = chart.name.clone();
        let frequency = chart.update_frequency.trim().to_string();
        let fallback_cover = chart.cover_url.clone();

        let cover_size = if small {
            CHART_DETAIL_COVER_SIZE_SMALL
        } else {
            CHART_DETAIL_COVER_SIZE
        };
        let cover_url = self
            .chart_detail
            .meta
            .cover_url
            .clone()
            .filter(|url| !url.is_empty())
            .unwrap_or(fallback_cover);
        let cover: AnyElement = if cover_url.is_empty() {
            chart_cover_placeholder(cover_size, m::radius_lg(), &name)
        } else {
            let fallback_name = name.clone();
            img(crate::image_url::detail_cover(&cover_url))
                .image_cache(&self.images)
                .id(("chart-detail-cover", id))
                .w(px(cover_size))
                .h(px(cover_size))
                .flex_shrink_0()
                .rounded(m::radius_lg())
                .object_fit(ObjectFit::Cover)
                .with_fallback(move || {
                    chart_cover_placeholder(cover_size, m::radius_lg(), &fallback_name)
                })
                .into_any_element()
        };

        let track_count = if self.chart_detail.meta.track_count > 0 {
            self.chart_detail.meta.track_count
        } else {
            self.chart_detail.songs.len() as u64
        };
        let mut meta_parts = Vec::new();
        if !frequency.is_empty() {
            meta_parts.push(frequency);
        }
        if track_count > 0 {
            meta_parts
                .push(t!("common.count_tracks", count = format_count(track_count)).to_string());
        }
        let meta_text = meta_parts.join(" · ");

        let mut copy = div().min_w_0().flex_1().v_flex().child(
            div()
                .min_w_0()
                .max_w(px(620.0))
                .truncate()
                .text_size(m::text_px(if small { 22.0 } else { 26.0 }))
                .line_height(m::line_px(if small { 24.0 } else { 30.0 }))
                .font_weight(FontWeight(720.0))
                .text_color(cx.theme().foreground)
                .child(name),
        );
        if !meta_text.is_empty() {
            copy = copy.child(
                div()
                    .mt(px(8.0))
                    .truncate()
                    .text_size(m::text_px(11.0))
                    .line_height(m::line_px(11.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(meta_text),
            );
        }

        let ready = matches!(self.chart_detail.state, HomeLoadState::Ready);
        let first_id = self
            .chart_detail
            .song_ids
            .first()
            .copied()
            .or_else(|| self.chart_detail.songs.first().map(Song::id));
        if ready && first_id.is_some() {
            copy = copy.child(
                h_flex().mt(px(14.0)).items_center().gap(px(9.0)).child(
                    detail_button(cx, window, "chart-play-all", &t!("discover.play_all"), true)
                        .h(px(CHART_HERO_ACTION_HEIGHT))
                        .icon(Icon::new(IconName::Play).w(px(11.0)).h(px(11.0)))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.play_all_chart(cx);
                            cx.notify();
                        })),
                ),
            );
        }

        let hero = if small {
            div()
                .w_full()
                .v_flex()
                .items_start()
                .gap(px(18.0))
                .p(px(20.0))
        } else {
            div()
                .w_full()
                .h_flex()
                .items_center()
                .gap(px(24.0))
                .p(px(24.0))
        };
        let hero = hero
            .mb(px(24.0))
            .rounded(m::radius_lg())
            .border_1()
            .border_color(m::border_black())
            .bg(m::surface_raised())
            .child(cover)
            .child(copy);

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
                    id: "chart-songs-virtual",
                    id_prefix: "chart-track",
                    scroll: self.scroll.chart_song_scroll.clone(),
                    small: list_small,
                    rows: self.chart_detail.songs.len(),
                    songs: &self.chart_detail.songs,
                    show_artist: true,
                    play: AppShell::play_chart_song,
                    current,
                    playing,
                },
            ))
            .into_any_element();

        let list = content_list_state(
            cx,
            &self.chart_detail.state,
            &t!("charts.loading_tracks"),
            ContentEmpty {
                glyph: "▤",
                title: &t!("charts.no_tracks"),
                detail: &t!("charts.no_tracks_hint"),
                action: None,
            },
            "chart-detail-retry",
            AppShell::load_chart_detail,
            self.chart_detail.songs.is_empty(),
            ContentSkeleton::Songs {
                rows: 6,
                small: list_small,
            },
            tracks,
        );

        div()
            .v_flex()
            .w_full()
            .max_w(px(m::DETAIL_MAX_WIDTH))
            .mx_auto()
            .child(hero)
            .child(
                div()
                    .v_flex()
                    .w_full()
                    .child(content_section_heading(&t!("charts.tracks"), None))
                    .child(list),
            )
            .into_any_element()
    }
}

impl AppShell {
    /// 排行榜首屏：按分组拉取全部榜单；失败/重试共用同一入口。
    pub(crate) fn load_charts(&mut self, cx: &mut Context<Self>) {
        self.charts.revision = self.charts.revision.wrapping_add(1);
        let revision = self.charts.revision;
        self.charts.groups.clear();
        self.charts.state = HomeLoadState::Loading;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.charts_task = cx.spawn(async move |_, cx| {
            let result =
                offload_request(async move { discover_request(service.chart_groups()).await })
                    .await;
            let _ = view.update(cx, |this, cx| {
                if this.charts.revision != revision {
                    return;
                }
                match result {
                    Ok(mut groups) => {
                        // 官方榜固定置顶，其余分组保持接口顺序。
                        groups.sort_by_key(|group| group.category_code != OFFICIAL_CHART_CATEGORY);
                        this.charts.groups = groups;
                        this.charts.state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("Charts load failed: {error}");
                        this.charts.state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 榜单详情：用榜单 ID 请求歌单详情与完整曲目；每次进入都重新加载。
    pub(crate) fn load_chart_detail(&mut self, cx: &mut Context<Self>) {
        self.song_row_cache.clear();
        self.chart_detail.revision = self.chart_detail.revision.wrapping_add(1);
        let revision = self.chart_detail.revision;
        self.chart_detail.chart = None;
        self.chart_detail.meta = PlaylistMeta::default();
        self.chart_detail.song_ids.clear();
        self.chart_detail.songs.clear();
        let Some(chart) = self.router.current().chart().cloned() else {
            self.chart_detail.state = HomeLoadState::Idle;
            return;
        };
        let id = chart.id;
        self.chart_detail.chart = Some(chart);
        self.chart_detail.state = HomeLoadState::Loading;

        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.tasks.chart_detail_task = cx.spawn(async move |_, cx| {
            let result = offload_request(async move {
                discover_request(async move {
                    let playlist = service
                        .playlist_detail(&PlaylistDetailRequest::new(id))
                        .await?;
                    let name = playlist.name().to_string();
                    let meta = playlist.meta().clone();
                    let song_ids = playlist.song_ids().to_vec();
                    let songs = if song_ids.is_empty() {
                        Vec::new()
                    } else {
                        service
                            .songs_by_ids_report(&song_ids)
                            .await?
                            .into_complete_songs()?
                    };
                    Ok::<_, ServiceError>((name, meta, song_ids, songs))
                })
                .await
            })
            .await;

            let _ = view.update(cx, |this, cx| {
                if this.chart_detail.revision != revision {
                    return;
                }
                match result {
                    Ok((name, meta, song_ids, songs)) => {
                        let cover = meta
                            .cover_url
                            .as_ref()
                            .filter(|url| !url.is_empty())
                            .cloned();
                        if let Some(current) = this.chart_detail.chart.as_mut() {
                            if !name.trim().is_empty() {
                                current.name.clone_from(&name);
                            }
                            if let Some(cover) = cover.as_ref() {
                                current.cover_url.clone_from(cover);
                            }
                        }
                        this.router.update_current(|view| {
                            if let View::Chart(chart) = view {
                                if !name.trim().is_empty() {
                                    chart.name.clone_from(&name);
                                }
                                if let Some(cover) = cover.as_ref() {
                                    chart.cover_url.clone_from(cover);
                                }
                            }
                        });
                        this.chart_detail.meta = meta;
                        this.chart_detail.song_ids = song_ids;
                        this.chart_detail.songs = songs;
                        this.chart_detail.state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        eprintln!("Chart detail failed: {error}");
                        this.chart_detail.state = HomeLoadState::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }
}
