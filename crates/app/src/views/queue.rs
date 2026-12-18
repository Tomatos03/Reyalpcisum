//! 播放队列页：展示完整播放队列，并标记当前正在播放的曲目。
//!
//! 队列 ID 由控制器通过 `QueueChanged` 发布到共享快照，当前曲目 ID 来自播放快照；
//! 这一页只读取它们并把「播放某首」转换回控制器命令，不保存额外的队列副本。

use rust_i18n::t;

use std::ops::Range;

use gpui::assets::IconName;
use gpui::base::{h_flex, transition, Disableable as _, StyledExt as _};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, img, AnyElement, Context, ElementId, Entity, FontWeight, Hsla, InteractiveElement as _,
    IntoElement, MouseButton, ObjectFit, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};
use reyalpcisum_core::library::model::Song;
use reyalpcisum_core::player::controller::{track_info_from_song, PlayerControllerCommand};
use reyalpcisum_core::service::dto::ResolvedSongUrl;

use super::super::format::format_count;
use super::super::image_cache::BoundedImageCache;
use super::super::metrics as m;
use super::super::motion::motion;
use super::super::presentation::{cover_color, cover_mark, SongRowCache};
use super::super::state::{ArtistRef, NavPage, View};
use super::super::AppShell;
use crate::app_shell::RESIZE_EDGE;
use crate::component::*;
use gpui::{point, px};

const COVER_SIZE: f32 = 40.0;
/// 队列页右上角悬浮定位按钮的边长与图标尺寸（固定逻辑像素）。
const LOCATE_BUTTON_SIZE: f32 = 32.0;
const LOCATE_ICON_SIZE: f32 = 16.0;
/// 内容区滚动条占位（4px 两侧留白 + 8px 滑块）与按钮的安全间距。
const CONTENT_SCROLLBAR_WIDTH: f32 = 16.0;
const LOCATE_SCROLLBAR_GAP: f32 = 4.0;
/// 列表按固定行高窗口化。
/// 行高 = 内容高度（紧凑 52 / 常规 62）+ 上下 7px 留白 + 2px 行间距离。
const QUEUE_ROW_HEIGHT: f32 = 76.0;
const COMPACT_QUEUE_ROW_HEIGHT: f32 = 66.0;

fn queue_row_height(small: bool) -> f32 {
    if small {
        COMPACT_QUEUE_ROW_HEIGHT
    } else {
        QUEUE_ROW_HEIGHT
    }
}

/// 封面缩略图与首字占位共用一套主题色，不引入新的视觉语言。
fn cover_thumb(
    images: &Entity<BoundedImageCache>,
    id: u64,
    color: Hsla,
    mark: SharedString,
    thumbnail_url: Option<SharedString>,
    size: f32,
) -> AnyElement {
    let fallback = {
        let mark = mark.clone();
        move || {
            div()
                .w(px(size))
                .h(px(size))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(m::radius_sm())
                .bg(color)
                .text_size(m::text_px(size * 0.3))
                .font_weight(FontWeight(700.0))
                .text_color(m::cover_white())
                .child(mark.clone())
                .into_any_element()
        }
    };
    match thumbnail_url {
        Some(url) => img(url)
            .image_cache(images)
            .id(("queue-cover", id))
            .w(px(size))
            .h(px(size))
            .flex_shrink_0()
            .rounded(m::radius_sm())
            .object_fit(ObjectFit::Cover)
            .with_fallback(fallback)
            .into_any_element(),
        None => fallback(),
    }
}

/// 当前曲之后的行可以调整顺序；当前曲及其之前的行只展示，不参与重排。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ReorderSlot {
    upcoming_index: usize,
    can_move_up: bool,
    can_move_down: bool,
}

fn reorder_slot(
    queue_len: usize,
    current_index: Option<usize>,
    row_index: usize,
) -> Option<ReorderSlot> {
    let base = current_index.map(|ix| ix + 1).unwrap_or(0);
    if row_index < base {
        return None;
    }
    let upcoming_index = row_index - base;
    let upcoming_len = queue_len.saturating_sub(base);
    Some(ReorderSlot {
        upcoming_index,
        can_move_up: upcoming_index > 0,
        can_move_down: upcoming_index + 1 < upcoming_len,
    })
}

/// 队列页使用与窗口化列表相同的锚点算法估算可见区间，只用于按需补详情。
fn queue_visible_range(
    view: &AppShell,
    cx: &Context<AppShell>,
    window: &Window,
    geometry: &RowGeometry,
) -> Range<usize> {
    if geometry.is_empty() {
        return 0..0;
    }
    let page = &view.scroll.content_scroll;
    let viewport = page.bounds();
    let has_viewport = viewport.size.height.as_f32() > 1.0;
    let viewport_top = if has_viewport {
        viewport.top().as_f32()
    } else {
        0.0
    };
    let viewport_height = if has_viewport {
        viewport.size.height.as_f32()
    } else {
        window.viewport_size().height.as_f32() - 160.0
    };
    let anchor = view.scroll.queue_song_scroll.base_handle().bounds();
    let previous_scroll = view.smooth_scroll.read(cx).previous_page_scroll_y.as_f32();
    let current_scroll = page.offset().y.as_f32();
    let (anchor_top, scroll_delta) = if anchor.size.height.as_f32() > 0.0 {
        (anchor.top().as_f32(), current_scroll - previous_scroll)
    } else {
        (viewport_top, 0.0)
    };
    windowed_range(
        viewport_top,
        viewport_height,
        anchor_top,
        scroll_delta,
        geometry,
    )
}

/// 当前曲之后第 `index` 首上/下移动一位；`base` 是当前曲目之后的起始位置，
/// 因此上移不会越过正在播放的曲目。
fn reorder_indices(
    len: usize,
    base: usize,
    index: usize,
    direction: isize,
) -> Option<(usize, usize)> {
    let from = base.checked_add(index)?;
    let to = from as isize + direction;
    if to < base as isize || to >= len as isize {
        return None;
    }
    Some((from, to as usize))
}

/// 在视图侧交换顺序，并把完整队列交给控制器；控制器不会重新加载当前曲目。
fn move_queue_track(
    this: &mut AppShell,
    current_id: Option<u64>,
    upcoming_index: usize,
    direction: isize,
    cx: &mut Context<AppShell>,
) {
    let mut song_ids = this.shared.read(cx).player().queue_ids().to_vec();
    let base = current_id
        .and_then(|id| song_ids.iter().position(|&song_id| song_id == id))
        .map(|ix| ix + 1)
        .unwrap_or(0);
    let Some((from, to)) = reorder_indices(song_ids.len(), base, upcoming_index, direction) else {
        return;
    };
    song_ids.swap(from, to);
    // 整条队列被重新提交；service 会同步清除，UI 先本地清掉避免等待回推。
    this.shared.update(cx, |shared, _| {
        shared.set_playing_collection(None);
    });
    this.send_command(PlayerControllerCommand::ReorderQueue { song_ids });
    cx.notify();
}

/// 计算把队列第 `index` 行中心对齐到窗口垂直中央所需的目标滚动偏移。
///
/// `list_top` 是列表锚点在当前窗口中的顶部坐标（已含标题区偏移），
/// `current_offset` 必须来自与锚点相同的布局帧。结果夹取到
/// `[-max_offset, 0]`；输入无效、索引越界或与当前偏移相差不足 0.5px
/// 时返回 `None`，表示无需滚动。
fn queue_locate_scroll_target(
    geometry: &RowGeometry,
    index: usize,
    list_top: f32,
    viewport_height: f32,
    current_offset: f32,
    max_offset: f32,
) -> Option<f32> {
    let rows = geometry.rows();
    if rows == 0
        || index >= rows
        || !list_top.is_finite()
        || !viewport_height.is_finite()
        || viewport_height <= 0.0
        || !current_offset.is_finite()
        || !max_offset.is_finite()
    {
        return None;
    }
    let row_center =
        list_top + geometry.offset(index).as_f32() + geometry.height(index).as_f32() / 2.0;
    if !row_center.is_finite() {
        return None;
    }
    let target_y = viewport_height / 2.0;
    let desired = current_offset + (target_y - row_center);
    if !desired.is_finite() {
        return None;
    }
    let clamped = desired.clamp(-max_offset.max(0.0), 0.0);
    if !clamped.is_finite() || (clamped - current_offset).abs() < 0.5 {
        return None;
    }
    Some(clamped)
}

/// 悬浮按钮右边缘距离内容区右边缘的缩进：对齐页面内容右边缘，
/// 同时避开右侧滚动条与缩放手柄命中区，窄窗口下也不越出内容区。
fn queue_locate_right_inset(layout: &m::Layout) -> f32 {
    let column_width = (layout.viewport_width - layout.sidebar_width).max(0.0);
    let available = (column_width - 2.0 * layout.content_padding_x).max(0.0);
    let page_width = available.min(m::PAGE_MAX_WIDTH);
    let content_inset = layout.content_padding_x + (available - page_width) / 2.0;
    let scrollbar_safe = RESIZE_EDGE + CONTENT_SCROLLBAR_WIDTH + LOCATE_SCROLLBAR_GAP;
    let inset = content_inset.max(scrollbar_safe);
    inset.min((column_width - LOCATE_BUTTON_SIZE).max(0.0))
}

impl AppShell {
    /// 为队列页渲染固定在内容区右下角的“定位当前播放歌曲”按钮。
    /// 只读取渲染时的播放快照决定禁用状态；点击时再读取最新队列与当前曲目。
    pub(crate) fn render_queue_locate_button(
        &mut self,
        layout: &m::Layout,
        page_layout: &m::Layout,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let small = page_layout.small;
        let enabled = {
            let shared = self.shared.read(cx);
            let player = shared.player();
            let has_queue = !player.queue_ids().is_empty();
            let current_in_queue = player
                .song_id()
                .is_some_and(|id| player.queue_id_set().contains(&id));
            has_queue && current_in_queue
        };
        let label = t!("queue.locate_current").to_string();
        let variant = ButtonCustomVariant::new(cx)
            .color(m::surface_raised())
            .hover(m::button_neutral_hover())
            .active(m::button_neutral_active())
            .foreground(m::button_neutral_foreground_hover())
            .shadow(false);
        div()
            .absolute()
            .bottom(px(layout.content_padding_bottom))
            .right(px(queue_locate_right_inset(layout)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Button::new("queue-locate-current")
                    .custom(variant)
                    .icon(
                        Icon::new(IconName::Crosshair)
                            .w(px(LOCATE_ICON_SIZE))
                            .h(px(LOCATE_ICON_SIZE)),
                    )
                    .tooltip(label.clone())
                    .accessibility_label(label)
                    .w(px(LOCATE_BUTTON_SIZE))
                    .h(px(LOCATE_BUTTON_SIZE))
                    .min_w(px(LOCATE_BUTTON_SIZE))
                    .p(px(0.0))
                    .rounded(m::radius_lg())
                    .disabled(!enabled)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.locate_queue_current_track(small, false, window, cx);
                    })),
            )
            .into_any_element()
    }

    /// 把当前播放曲目平滑滚动到窗口客户区垂直中央。
    /// 首帧锚点尚未完成布局时延迟一帧重试，重试仍无有效锚点则安全无操作。
    fn locate_queue_current_track(
        &mut self,
        small: bool,
        retry: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.router.page() != NavPage::Queue {
            return;
        }
        let (index, total) = {
            let shared = self.shared.read(cx);
            let player = shared.player();
            let Some(current_id) = player.song_id() else {
                return;
            };
            let queue_ids = player.queue_ids();
            let Some(index) = queue_ids.iter().position(|&id| id == current_id) else {
                return;
            };
            (index, queue_ids.len())
        };
        let anchor = self.scroll.queue_song_scroll.base_handle().bounds();
        let anchor_height = anchor.size.height.as_f32();
        if !anchor_height.is_finite() || anchor_height <= 0.0 {
            if !retry {
                let view = cx.entity().downgrade();
                window.on_next_frame(move |window, cx| {
                    if let Some(view) = view.upgrade() {
                        view.update(cx, |this, cx| {
                            this.locate_queue_current_track(small, true, window, cx);
                        });
                    }
                });
            }
            return;
        }
        let geometry = RowGeometry::uniform(px(queue_row_height(small)), total);
        let viewport_height = window.viewport_size().height.as_f32();
        let current_offset = self.smooth_scroll.read(cx).frame_page_scroll_y().as_f32();
        let max_offset = self.scroll.content_scroll.max_offset().y.as_f32();
        let Some(target) = queue_locate_scroll_target(
            &geometry,
            index,
            anchor.top().as_f32(),
            viewport_height,
            current_offset,
            max_offset,
        ) else {
            return;
        };
        let smooth_enabled = self.setting_enabled("settings-smooth-scroll") && !cx.reduce_motion();
        if smooth_enabled {
            let handle = self.scroll.content_scroll.clone();
            self.smooth_scroll.update(cx, |smooth, smooth_cx| {
                smooth.animate_to(
                    "app-content",
                    handle,
                    point(px(0.0), px(target)),
                    window,
                    smooth_cx,
                );
            });
        } else {
            self.scroll
                .content_scroll
                .set_offset(point(px(0.0), px(target)));
            self.smooth_scroll.update(cx, |smooth, _| {
                smooth.snap_to("app-content", px(target));
            });
            cx.notify();
        }
    }

    pub(super) fn render_queue_page(
        &mut self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
        let player = self.shared.read(cx).player().clone();
        let current_id = player.song_id();
        let playing = player.state().is_playing();
        let queue_ids = player.queue_ids().to_vec();
        let total = queue_ids.len();
        let current_index =
            current_id.and_then(|id| queue_ids.iter().position(|&song_id| song_id == id));
        // 队列可能包含整张歌单或全部搜索结果：只为当前可见窗口补详情。
        let row_height = queue_row_height(small);
        let geometry = RowGeometry::uniform(px(row_height), total);
        let visible = queue_visible_range(self, cx, window, &geometry);
        let visible_start = visible.start.min(total);
        let visible_end = visible.end.min(total);
        self.ensure_queue_song_details(&queue_ids[visible_start..visible_end], cx);

        let count = t!("common.count_tracks", count = format_count(total as u64)).to_string();
        let browse = SoftButton::new("queue-browse-recent", t!("queue.browse_recent")).on_click(
            cx.listener(|this, _, _, cx| {
                this.push_view(View::RecentlyPlayed, cx);
            }),
        );
        let empty = content_empty_state(
            cx,
            "≡",
            &t!("queue.empty"),
            &t!("queue.empty_hint"),
            Some(browse.into_any_element()),
        );

        // 与曲目/专辑页一致，按页面视口只构建可见区间，容器仍保留完整高度。
        let list = if total == 0 {
            empty
        } else {
            div()
                .w_full()
                .child(queue_head(small))
                .child(windowed_rows(
                    self,
                    cx,
                    &self.smooth_scroll,
                    window,
                    WindowedListSpec {
                        id: "queue-tracks-windowed",
                        scroll: self.scroll.queue_song_scroll.clone(),
                        geometry,
                        columns: 1,
                    },
                    move |this, range, window, cx| {
                        range
                            .filter_map(|offset| {
                                let song_id = *queue_ids.get(offset)?;
                                let reorder = reorder_slot(total, current_index, offset);
                                Some(queue_row(
                                    cx,
                                    window,
                                    &this.images,
                                    &this.song_row_cache,
                                    song_id,
                                    this.queue_songs.get(&song_id),
                                    offset + 1,
                                    current_id,
                                    playing,
                                    reorder,
                                    small,
                                ))
                            })
                            .collect()
                    },
                ))
                .into_any_element()
        };

        div()
            .v_flex()
            .w_full()
            .child(heading(cx, layout, None, &t!("player.queue"), None, None))
            .child(
                div()
                    .mt(px(20.0))
                    .child(section_heading(
                        &t!("queue.all_tracks"),
                        Some(note_text(cx, &count).into_any_element()),
                    ))
                    .child(div().mt(px(14.0)).child(list)),
            )
    }
}

fn queue_head(small: bool) -> impl IntoElement {
    let mut head = h_flex()
        .w_full()
        .items_center()
        .gap(px(13.0))
        .px(px(11.0))
        .pb(px(9.0))
        .text_size(m::text_px(10.0))
        .text_color(m::muted())
        .child(div().w(px(if small { 22.0 } else { 30.0 })).child("#"))
        .child(div().min_w_0().flex_1().child(t!("table.track")));
    if !small {
        head = head.child(div().w(px(140.0)).min_w(px(115.0)).child(t!("table.album")));
    }
    head.child(
        div()
            .w(px(if small { 45.0 } else { 54.0 }))
            .flex_shrink_0()
            .text_right()
            .child(t!("table.time")),
    )
    .child(
        div()
            .w(px(90.0))
            .flex_shrink_0()
            .text_right()
            .child(t!("table.order")),
    )
}

#[allow(clippy::too_many_arguments)]
fn queue_row(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    images: &Entity<BoundedImageCache>,
    rows: &SongRowCache,
    song_id: u64,
    song: Option<&Song>,
    index: usize,
    current_id: Option<u64>,
    playing: bool,
    reorder: Option<ReorderSlot>,
    small: bool,
) -> AnyElement {
    let key = format!("queue-track-{song_id}");
    let hover_t = page_hover_t(&key, window, cx, 240);
    let is_current = current_id == Some(song_id);
    // 与「我的喜欢」页一致：当前曲切歌时背景、标题和指示槽平滑过渡。
    let active_t = transition(
        format!("now-playing-{key}"),
        if is_current { 1.0_f32 } else { 0.0 },
        motion(240),
        window,
        cx,
    );
    let hover_bg = m::mix(cx.theme().transparent, m::hover_black(), hover_t);
    let current_bg = m::mix(m::blue_soft(), m::blue_soft_active(), hover_t);
    let row_bg = m::mix(hover_bg, current_bg, active_t);
    let title_color = m::mix(m::button_neutral_foreground_hover(), m::blue(), active_t);
    let variant = ButtonCustomVariant::new(cx)
        .color(cx.theme().transparent)
        .hover(cx.theme().transparent)
        .foreground(m::button_neutral_foreground_hover())
        .active(m::active_black())
        .shadow(false);
    // 缺详情时不查缓存，保持原有的加载占位。
    let row = song.map(|song| rows.get_or_insert("queue", song));
    let title: SharedString = match row.as_ref() {
        Some(v) if v.title.is_empty() => t!("common.unknown_title").into(),
        Some(v) => v.title.clone(),
        None => t!("load_more.loading").into(),
    };
    let artist: SharedString = match row.as_ref() {
        Some(v) if v.artist.is_empty() => t!("common.unknown_artist").into(),
        Some(v) => v.artist.clone(),
        None => "—".into(),
    };
    let album: SharedString = row
        .as_ref()
        .filter(|v| !v.album.is_empty())
        .map(|v| v.album.clone())
        .unwrap_or_else(|| "—".into());
    let duration: SharedString = row
        .as_ref()
        .map(|v| v.duration.clone())
        .unwrap_or_else(|| "--:--".into());
    let artist_element: AnyElement = match song
        .and_then(|song| song.artist_id())
        .filter(|_| song.map(|song| !song.artist().is_empty()).unwrap_or(false))
    {
        Some(artist_id) => {
            let click_name = artist.to_string();
            div()
                .id(ElementId::Name(format!("queue-artist-{song_id}").into()))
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
                            name: click_name.clone(),
                            avatar_url: String::new(),
                        },
                        cx,
                    );
                }))
                .child(artist.clone())
                .into_any_element()
        }
        None => div()
            .mt(px(4.0))
            .max_w_full()
            .truncate()
            .text_size(m::text_px(10.0))
            .text_color(cx.theme().muted_foreground)
            .child(artist.clone())
            .into_any_element(),
    };
    let accessible_label = if is_current {
        t!("common.now_playing_title", title = title.as_ref()).to_string()
    } else {
        t!(
            "common.play_artist_title",
            artist = artist.as_ref(),
            title = title.as_ref()
        )
        .to_string()
    };
    let cover = match row.as_ref() {
        Some(v) => cover_thumb(
            images,
            song_id,
            v.color,
            v.mark.clone(),
            v.thumbnail_url.clone(),
            COVER_SIZE,
        ),
        None => cover_thumb(
            images,
            song_id,
            cover_color(song_id),
            cover_mark(title.as_ref(), '♪').into(),
            None,
            COVER_SIZE,
        ),
    };

    let mut content = h_flex()
        .w_full()
        .items_center()
        .gap(px(13.0))
        .child(
            div()
                .relative()
                .w(px(if small { 22.0 } else { 30.0 }))
                .h(px(NOW_PLAYING_BARS_HEIGHT))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .opacity(1.0 - active_t)
                        .text_size(m::text_px(10.0))
                        .text_color(m::muted())
                        .child(format!("{index:02}")),
                )
                .when(active_t > NOW_PLAYING_EPSILON, |el| {
                    el.child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .opacity(active_t)
                            .child(now_playing_bars(playing, 1.0)),
                    )
                }),
        )
        .child(
            h_flex()
                .min_w(px(if small { 0.0 } else { 220.0 }))
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(11.0))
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
        );
    if !small {
        content = content.child(
            div()
                .w(px(140.0))
                .min_w(px(115.0))
                .truncate()
                .text_size(m::text_px(10.0))
                .text_color(cx.theme().muted_foreground)
                .child(album),
        );
    }
    content = content.child(
        div()
            .w(px(if small { 45.0 } else { 54.0 }))
            .flex_shrink_0()
            .text_right()
            .text_size(m::text_px(10.0))
            .text_color(cx.theme().muted_foreground)
            .child(duration),
    );

    let select = Button::new(ElementId::NamedInteger("queue-track".into(), song_id))
        .custom(variant)
        .accessibility_label(accessible_label)
        .min_w_0()
        .flex_1()
        .min_h(px(if small { 52.0 } else { 62.0 }))
        .p(px(0.0))
        .on_click(cx.listener(move |this, _, _, cx| {
            // 起点详情只在点击时构造，避免每一帧为每个可见行克隆标题/URL。
            let start = this.queue_songs.get(&song_id);
            let start_track = start.and_then(track_info_from_song);
            let start_source = start.and_then(|song| {
                song.audio_url().map(|url| ResolvedSongUrl {
                    url: url.to_string(),
                    trial: song.audio_trial(),
                })
            });
            this.send_command(PlayerControllerCommand::JumpTo {
                song_id,
                start_source,
                start_track,
            });
            this.show_preview_toast(t!("queue.playing_selected").to_string(), cx);
            cx.notify();
        }))
        .child(content);

    let up_key = format!("queue-move-up-{song_id}");
    let down_key = format!("queue-move-down-{song_id}");
    let up_t = page_hover_t(&up_key, window, cx, 220);
    let down_t = page_hover_t(&down_key, window, cx, 220);
    let can_move_up = reorder.is_some_and(|slot| slot.can_move_up);
    let can_move_down = reorder.is_some_and(|slot| slot.can_move_down);
    let up_label = t!("queue.move_up").to_string();
    let down_label = t!("queue.move_down").to_string();
    let up_variant = ButtonCustomVariant::new(cx)
        .color(cx.theme().transparent)
        .hover(cx.theme().transparent)
        .foreground(m::mix(
            m::muted(),
            cx.theme().foreground,
            if can_move_up { up_t } else { 0.0 },
        ))
        .active(m::active_black())
        .shadow(false);
    let down_variant = ButtonCustomVariant::new(cx)
        .color(cx.theme().transparent)
        .hover(cx.theme().transparent)
        .foreground(m::mix(
            m::muted(),
            cx.theme().foreground,
            if can_move_down { down_t } else { 0.0 },
        ))
        .active(m::active_black())
        .shadow(false);

    let move_up = div()
        .id(ElementId::Name(format!("queue-up-hover-{song_id}").into()))
        .on_hover(page_hover(&up_key))
        .child(
            Button::new(ElementId::NamedInteger("queue-move-up".into(), song_id))
                .custom(up_variant)
                .icon(Icon::new(IconName::ChevronUp).w(px(14.0)).h(px(14.0)))
                .tooltip(up_label.clone())
                .accessibility_label(up_label)
                .w(px(26.0))
                .h(px(26.0))
                .p(px(0.0))
                .rounded(m::radius_sm())
                .disabled(!can_move_up)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(slot) = reorder {
                        move_queue_track(this, current_id, slot.upcoming_index, -1, cx);
                    }
                })),
        );
    let move_down = div()
        .id(ElementId::Name(
            format!("queue-down-hover-{song_id}").into(),
        ))
        .on_hover(page_hover(&down_key))
        .child(
            Button::new(ElementId::NamedInteger("queue-move-down".into(), song_id))
                .custom(down_variant)
                .icon(Icon::new(IconName::ChevronDown).w(px(14.0)).h(px(14.0)))
                .tooltip(down_label.clone())
                .accessibility_label(down_label)
                .w(px(26.0))
                .h(px(26.0))
                .p(px(0.0))
                .rounded(m::radius_sm())
                .disabled(!can_move_down)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(slot) = reorder {
                        move_queue_track(this, current_id, slot.upcoming_index, 1, cx);
                    }
                })),
        );

    div()
        .id(ElementId::Name(format!("queue-row-{song_id}").into()))
        .w_full()
        .h(px(queue_row_height(small)))
        .flex()
        .items_center()
        .gap(px(8.0))
        .px(px(11.0))
        .py(px(7.0))
        .rounded(m::radius_md())
        .bg(row_bg)
        .on_hover(page_hover(&key))
        .child(select)
        .child(
            h_flex()
                .w(px(90.0))
                .flex_shrink_0()
                .justify_end()
                .gap(px(1.0))
                .child(move_up)
                .child(move_down),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reorder_slot_only_exposes_tracks_after_current() {
        assert_eq!(reorder_slot(5, Some(2), 0), None);
        assert_eq!(reorder_slot(5, Some(2), 2), None);
        assert_eq!(
            reorder_slot(5, Some(2), 3),
            Some(ReorderSlot {
                upcoming_index: 0,
                can_move_up: false,
                can_move_down: true,
            })
        );
        assert_eq!(
            reorder_slot(5, Some(2), 4),
            Some(ReorderSlot {
                upcoming_index: 1,
                can_move_up: true,
                can_move_down: false,
            })
        );
    }

    #[test]
    fn reorder_slot_without_current_exposes_the_whole_queue() {
        assert_eq!(
            reorder_slot(2, None, 0),
            Some(ReorderSlot {
                upcoming_index: 0,
                can_move_up: false,
                can_move_down: true,
            })
        );
        assert_eq!(
            reorder_slot(2, None, 1),
            Some(ReorderSlot {
                upcoming_index: 1,
                can_move_up: true,
                can_move_down: false,
            })
        );
    }

    #[test]
    fn moving_up_twice_does_not_cross_the_current_track() {
        assert_eq!(reorder_indices(4, 1, 0, -1), None);
        assert_eq!(reorder_indices(4, 1, 1, -1), Some((2, 1)));
        assert_eq!(reorder_indices(4, 1, 2, 1), None);
    }

    #[test]
    fn reorder_respects_the_queue_bounds() {
        assert_eq!(reorder_indices(3, 0, 2, 1), None);
        assert_eq!(reorder_indices(3, 0, 0, 1), Some((0, 1)));
    }

    fn locate_target(
        geometry: &RowGeometry,
        index: usize,
        list_top: f32,
        current_offset: f32,
        max_offset: f32,
    ) -> Option<f32> {
        queue_locate_scroll_target(geometry, index, list_top, 800.0, current_offset, max_offset)
    }

    #[test]
    fn locate_middle_track_centers_on_window_middle() {
        let geometry = RowGeometry::uniform(px(queue_row_height(false)), 100);
        // 行中心在 120 + 10 * 76 + 38 = 918；窗口中心 400；当前偏移 -500。
        let target = locate_target(&geometry, 10, 120.0, -500.0, 5_000.0);
        assert_eq!(target, Some(-1018.0));
    }

    #[test]
    fn locate_first_track_clamps_to_top() {
        let geometry = RowGeometry::uniform(px(queue_row_height(false)), 5);
        // 行中心在 -262，窗口中心 400；朝正向滚动被夹到 0。
        let target = locate_target(&geometry, 0, -300.0, -500.0, 5_000.0);
        assert_eq!(target, Some(0.0));
    }

    #[test]
    fn locate_last_track_clamps_to_max_offset() {
        let geometry = RowGeometry::uniform(px(queue_row_height(false)), 100);
        // 末行行中心 7262；目标 -7362 被夹到最大负偏移 -2000。
        let target = locate_target(&geometry, 99, -300.0, -500.0, 2_000.0);
        assert_eq!(target, Some(-2000.0));
    }

    #[test]
    fn locate_uses_compact_and_regular_row_heights() {
        let regular = RowGeometry::uniform(px(queue_row_height(false)), 100);
        let compact = RowGeometry::uniform(px(queue_row_height(true)), 100);
        assert_eq!(
            locate_target(&regular, 10, 120.0, -500.0, 5_000.0),
            Some(-1018.0)
        );
        assert_eq!(
            locate_target(&compact, 10, 120.0, -500.0, 5_000.0),
            Some(-913.0)
        );
    }

    #[test]
    fn locate_skips_when_already_centered() {
        let geometry = RowGeometry::uniform(px(queue_row_height(false)), 10);
        // 第 5 行中心在 418；列表顶部 -18 时正好对齐窗口中心 400。
        assert_eq!(locate_target(&geometry, 5, -18.0, -500.0, 5_000.0), None);
        // 相差不足 0.5px 也视为已居中。
        assert_eq!(locate_target(&geometry, 5, -18.3, -500.0, 5_000.0), None);
    }

    #[test]
    fn locate_handles_non_finite_and_invalid_inputs_safely() {
        let geometry = RowGeometry::uniform(px(queue_row_height(false)), 10);
        assert_eq!(locate_target(&geometry, 10, 0.0, 0.0, 100.0), None);
        assert_eq!(
            queue_locate_scroll_target(&geometry, 3, f32::NAN, 800.0, 0.0, 100.0),
            None
        );
        assert_eq!(
            queue_locate_scroll_target(&geometry, 3, 0.0, f32::INFINITY, 0.0, 100.0),
            None
        );
        assert_eq!(
            queue_locate_scroll_target(&geometry, 3, 0.0, 800.0, f32::NAN, 100.0),
            None
        );
        assert_eq!(
            queue_locate_scroll_target(&geometry, 3, 0.0, 800.0, 0.0, f32::INFINITY),
            None
        );
        assert_eq!(
            queue_locate_scroll_target(&geometry, 3, 0.0, 0.0, 0.0, 100.0),
            None
        );
        let empty = RowGeometry::uniform(px(queue_row_height(false)), 0);
        assert_eq!(locate_target(&empty, 0, 0.0, 0.0, 100.0), None);
    }
}
