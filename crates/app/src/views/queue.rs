//! 播放队列页：展示当前播放的曲目与本次会话中接下来要播放的曲目。
//!
//! 队列 ID 由控制器通过 `QueueChanged` 发布到共享快照，当前曲目 ID 来自播放快照；
//! 这一页只读取它们并把「播放某首」转换回控制器命令，不保存额外的队列副本。

use rust_i18n::t;

use std::ops::Range;

use gpui::assets::IconName;
use gpui::base::{h_flex, Disableable as _, StyledExt as _};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, img, point, AnyElement, BoxShadow, Context, ElementId, Entity, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, ObjectFit, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};
use reyalpcisum_core::library::model::Song;
use reyalpcisum_core::player::controller::{track_info_from_song, PlayerControllerCommand};
use reyalpcisum_core::service::dto::ResolvedSongUrl;

use super::super::format::format_count;
use super::super::image_cache::BoundedImageCache;
use super::super::metrics as m;
use super::super::presentation::{cover_color, cover_mark, SongRowCache};
use super::super::state::{ArtistRef, View};
use super::super::AppShell;
use crate::component::*;
use gpui::px;

const COVER_SIZE: f32 = 40.0;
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

/// 当前曲目面板的封面：详情来源可能是播放快照而非队列行，沿用原样构造。
fn current_cover_thumb(
    images: &Entity<BoundedImageCache>,
    id: u64,
    title: &str,
    cover_url: Option<&str>,
    size: f32,
) -> AnyElement {
    cover_thumb(
        images,
        id,
        cover_color(id),
        cover_mark(title, '♪').into(),
        cover_url
            .filter(|url| !url.is_empty())
            .map(crate::image_url::cover_medium)
            .map(SharedString::from),
        size,
    )
}

/// 当前曲目之后的部分才是「Up next」；当前曲目不在队列里时整队都算待播。
fn upcoming_ids(queue_ids: &[u64], current_id: Option<u64>) -> &[u64] {
    let Some(ix) = current_id.and_then(|id| queue_ids.iter().position(|&song_id| song_id == id))
    else {
        return queue_ids;
    };
    &queue_ids[(ix + 1).min(queue_ids.len())..]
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

/// Up next 第 `index` 首上/下移动一位；`base` 是当前曲目之后的起始位置，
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

impl AppShell {
    pub(super) fn render_queue_page(
        &mut self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let small = layout.small;
        let player = self.shared.read(cx).player().clone();
        let current_id = player.song_id();
        let queue_ids = player.queue_ids();
        let current_song = current_id.and_then(|id| self.queue_songs.get(&id));

        let (title, artist, artist_id, album, art_url) = match current_song {
            Some(song) => {
                let name = song.artist();
                (
                    song.title().to_string(),
                    if name.is_empty() {
                        t!("common.unknown_artist").to_string()
                    } else {
                        name.to_string()
                    },
                    song.artist_id().filter(|_| !name.is_empty()),
                    song.album().to_string(),
                    song.cover_url().map(str::to_string),
                )
            }
            None => match player.track() {
                Some(track) => {
                    let name = track.artist();
                    (
                        track.title().to_string(),
                        if name.is_empty() {
                            t!("common.unknown_artist").to_string()
                        } else {
                            name.to_string()
                        },
                        track.artist_id().filter(|_| !name.is_empty()),
                        String::new(),
                        track.art_url().map(str::to_string),
                    )
                }
                // 曲目已确定但详情还没到：显示加载占位，不误报“无歌曲”。
                None if current_id.is_some() => (
                    t!("lyrics.song_loading").to_string(),
                    t!("load_more.loading").to_string(),
                    None,
                    String::new(),
                    None,
                ),
                None => (
                    t!("player.nothing_playing").to_string(),
                    t!("player.start_hint").to_string(),
                    None,
                    String::new(),
                    None,
                ),
            },
        };
        let subtitle: AnyElement = match artist_id {
            Some(artist_id) => {
                let click_name = artist.clone();
                let artist_link = div()
                    .id(ElementId::Name("queue-current-artist".into()))
                    .min_w_0()
                    .max_w_full()
                    .truncate()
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
                    .child(artist);
                if album.is_empty() {
                    artist_link.into_any_element()
                } else {
                    h_flex()
                        .min_w_0()
                        .max_w_full()
                        .items_center()
                        .child(artist_link)
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .child(format!(" · {album}")),
                        )
                        .into_any_element()
                }
            }
            None => {
                let text = if album.is_empty() {
                    artist
                } else {
                    t!("common.artist_album", artist = artist, album = album).to_string()
                };
                div().max_w_full().truncate().child(text).into_any_element()
            }
        };

        let upcoming = upcoming_ids(queue_ids, current_id);
        let total = upcoming.len();
        // 队列可能包含整张歌单或全部搜索结果：只为当前可见窗口补详情。
        let row_height = queue_row_height(small);
        let geometry = RowGeometry::uniform(px(row_height), total);
        let visible = queue_visible_range(self, cx, window, &geometry);
        let visible_start = visible.start.min(total);
        let visible_end = visible.end.min(total);
        self.ensure_queue_song_details(&upcoming[visible_start..visible_end], cx);

        let cover = current_cover_thumb(
            &self.images,
            current_id.unwrap_or(0),
            &title,
            art_url.as_deref(),
            if small { 64.0 } else { 76.0 },
        );
        let current_panel = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(if small { 13.0 } else { 18.0 }))
            .when(small, |el| el.items_start())
            .p(px(if small { 14.0 } else { 20.0 }))
            .rounded(m::radius_lg())
            .bg(m::surface_group())
            .shadow(vec![BoxShadow {
                color: m::alpha(0x0000000A),
                offset: point(px(0.0), px(4.0)),
                blur_radius: px(12.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .child(cover)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .v_flex()
                    .items_start()
                    .child(
                        div()
                            .mt(px(7.0))
                            .w_full()
                            .truncate()
                            .text_size(m::text_px(if small { 17.0 } else { 20.0 }))
                            .font_weight(FontWeight(700.0))
                            .text_color(cx.theme().foreground)
                            .child(title),
                    )
                    .child(
                        div()
                            .mt(px(3.0))
                            .max_w_full()
                            .truncate()
                            .text_size(m::text_px(11.0))
                            .text_color(cx.theme().muted_foreground)
                            .child(subtitle),
                    ),
            )
            .when(!small, |el| {
                el.child(note_text(cx, &t!("queue.current_track")))
            });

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
                        id: "queue-upcoming-windowed",
                        scroll: self.scroll.queue_song_scroll.clone(),
                        geometry,
                        columns: 1,
                    },
                    move |this, range, window, cx| {
                        range
                            .filter_map(|offset| {
                                let song_id = *upcoming.get(offset)?;
                                Some(queue_row(
                                    cx,
                                    window,
                                    &this.images,
                                    &this.song_row_cache,
                                    song_id,
                                    this.queue_songs.get(&song_id),
                                    offset + 1,
                                    total,
                                    current_id,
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
            .child(current_panel)
            .child(
                div()
                    .mt(px(30.0))
                    .child(section_heading(
                        &t!("queue.up_next"),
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
    total: usize,
    current_id: Option<u64>,
    small: bool,
) -> AnyElement {
    let key = format!("queue-track-{song_id}");
    let t = page_hover_t(&key, window, cx, 240);
    let row_bg = m::mix(cx.theme().transparent, m::hover_black(), t);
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
    let accessible_label = t!(
        "common.play_artist_title",
        artist = artist.as_ref(),
        title = title.as_ref()
    )
    .to_string();
    let title_clone = title.clone();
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
                .w(px(if small { 22.0 } else { 30.0 }))
                .flex_shrink_0()
                .text_size(m::text_px(10.0))
                .text_color(cx.theme().muted_foreground)
                .child(format!("{index:02}")),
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
    let up_label = t!("queue.move_up", title = title_clone).to_string();
    let down_label = t!("queue.move_down", title = title_clone).to_string();
    let up_variant = ButtonCustomVariant::new(cx)
        .color(cx.theme().transparent)
        .hover(cx.theme().transparent)
        .foreground(m::mix(
            m::muted(),
            cx.theme().foreground,
            if index == 0 { 0.0 } else { up_t },
        ))
        .active(m::active_black())
        .shadow(false);
    let down_variant = ButtonCustomVariant::new(cx)
        .color(cx.theme().transparent)
        .hover(cx.theme().transparent)
        .foreground(m::mix(
            m::muted(),
            cx.theme().foreground,
            if index + 1 == total { 0.0 } else { down_t },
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
                .disabled(index == 0)
                .on_click(cx.listener(move |this, _, _, cx| {
                    move_queue_track(this, current_id, index.saturating_sub(1), -1, cx);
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
                .disabled(index + 1 == total)
                .on_click(cx.listener(move |this, _, _, cx| {
                    move_queue_track(this, current_id, index.saturating_sub(1), 1, cx);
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
    fn upcoming_excludes_current_and_keeps_order() {
        let ids = vec![1, 2, 3];
        assert_eq!(upcoming_ids(&ids, Some(2)), &[3]);
    }

    #[test]
    fn upcoming_is_empty_after_the_last_track() {
        let ids = vec![1, 2];
        assert!(upcoming_ids(&ids, Some(2)).is_empty());
    }

    #[test]
    fn all_songs_are_upcoming_before_playback_starts() {
        let ids = vec![1, 2];
        assert_eq!(upcoming_ids(&ids, None), &[1, 2]);
    }

    #[test]
    fn current_missing_from_queue_keeps_whole_queue_upcoming() {
        let ids = vec![1, 2, 3];
        assert_eq!(upcoming_ids(&ids, Some(9)), &[1, 2, 3]);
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
}
