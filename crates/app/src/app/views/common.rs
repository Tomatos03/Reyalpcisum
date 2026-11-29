//! 跨页面共享控件。

use std::time::Duration;

use gpui::base::Switch;
use gpui::base::{h_flex, transition, Easing, StyledExt as _, Transition};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;

use gpui::{
    canvas, div, point, relative, AnyElement, App, Bounds, Context, ElementId, Entity, FontWeight,
    Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Path, PathBuilder, Pixels,
    StatefulInteractiveElement as _, Styled as _, Window,
};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::data::{format_duration, CoverShape, UiAlbum, UiTrack};
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::motion::{motion, set_hovered};
use super::super::AppView;

pub(super) fn page_hover(
    view: &Entity<AppView>,
    key: &str,
) -> impl Fn(&bool, &mut Window, &mut App) {
    let view = view.clone();
    let key = key.to_string();
    move |hovered, _, cx| set_hovered(&view, cx, &key, *hovered)
}

pub(super) fn page_hover_t(
    key: &str,
    window: &mut Window,
    cx: &mut Context<AppView>,
    ms: u64,
) -> f32 {
    let hovered = crate::app::motion::hovered_page(key);
    transition(
        format!("page-hover-{key}"),
        if hovered { 1.0_f32 } else { 0.0 },
        motion(ms),
        window,
        cx,
    )
}

pub(super) struct UiTile {
    pub(super) color: Hsla,
    pub(super) mark: &'static str,
    pub(super) title: &'static str,
    pub(super) subtitle: &'static str,
    pub(super) id: String,
}

pub(super) fn heading(
    cx: &mut Context<AppView>,
    layout: &m::Layout,
    eyebrow: Option<&str>,
    title: &str,
    subtitle: Option<&str>,
    actions: Option<AnyElement>,
) -> impl IntoElement {
    let foreground = cx.theme().foreground;
    let secondary = cx.theme().muted_foreground;
    let small = layout.small;
    let title_size = if small { 28.0 } else { 32.0 };
    let mut copy = div().min_w_0();
    if let Some(eyebrow) = eyebrow {
        copy = copy.child(
            div()
                .mb(px(7.0))
                .text_size(m::text_px(12.0))
                .font_weight(FontWeight(500.0))
                .text_color(secondary)
                .child(eyebrow.to_string()),
        );
    }
    copy = copy.child(
        div()
            .text_size(m::text_px(title_size))
            .line_height(m::line_px(title_size))
            .font_weight(FontWeight(680.0))
            .text_color(foreground)
            .child(title.to_string()),
    );
    if let Some(subtitle) = subtitle {
        copy = copy.child(
            div()
                .mt(px(8.0))
                .text_size(m::text_px(13.0))
                .line_height(m::line_px(13.0))
                .text_color(secondary)
                .child(subtitle.to_string()),
        );
    }
    if small {
        // 纵向堆叠时让文案占满整行，长副标题可以正常换行。
        copy = copy.w_full();
    }

    // 参考稿 `.page-heading`：窄窗口改成纵向堆叠，动作按钮落到标题下方。
    let mut root = h_flex()
        .w_full()
        .gap(px(if small { 14.0 } else { 20.0 }))
        .mb(px(31.0))
        .child(copy);
    root = if small {
        root.flex_col().items_start().justify_start()
    } else {
        root.items_end().justify_between()
    };
    if let Some(actions) = actions {
        root = root.flex_shrink_0().child(actions);
    }
    root
}

pub(super) fn section_heading(title: &str, trailing: Option<AnyElement>) -> impl IntoElement {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(16.0))
        .mb(px(16.0))
        .child(
            div()
                .text_size(m::text_px(17.0))
                .font_weight(FontWeight(660.0))
                .child(title.to_string()),
        )
        .when_some(trailing, |el, trailing| el.child(trailing))
}

pub(super) fn note_text(cx: &mut Context<AppView>, text: &str) -> impl IntoElement {
    div()
        .text_size(m::text_px(11.0))
        .text_color(cx.theme().muted_foreground)
        .child(text.to_string())
}

pub(super) fn soft_button(
    cx: &mut Context<AppView>,
    window: &mut Window,
    id: impl Into<ElementId>,
    label: &str,
) -> Button {
    let id: ElementId = id.into();
    let key = id.to_string();
    let t = page_hover_t(&key, window, cx, 300);
    let view = cx.entity();
    let bg = m::mix(m::soft_black(), m::hover_black(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(cx.theme().muted_foreground)
        .hover(bg)
        .active(m::active_black())
        .shadow(false);
    Button::new(id)
        .custom(variant)
        .label(label.to_string())
        .h(px(34.0))
        .px(px(12.0))
        .rounded(px(9.0))
        .text_size(m::text_px(11.0))
        .font_weight(FontWeight(550.0))
        .on_hover(page_hover(&view, &key))
}

pub(super) fn primary_button(
    cx: &mut Context<AppView>,
    window: &mut Window,
    id: impl Into<ElementId>,
    label: &str,
) -> Button {
    let id: ElementId = id.into();
    let key = id.to_string();
    let t = page_hover_t(&key, window, cx, 300);
    let view = cx.entity();
    let bg = m::mix(cx.theme().primary, m::blue_hover(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(m::primary_foreground())
        .hover(bg)
        .active(m::blue_active())
        .shadow(false);
    Button::new(id)
        .custom(variant)
        .label(label.to_string())
        .h(px(34.0))
        .px(px(12.0))
        .rounded(px(9.0))
        .text_size(m::text_px(11.0))
        .font_weight(FontWeight(600.0))
        .on_hover(page_hover(&view, &key))
}

pub(super) fn link_button(
    cx: &mut Context<AppView>,
    id: impl Into<ElementId>,
    label: &str,
) -> Button {
    let variant = ButtonCustomVariant::new(cx)
        .color(cx.theme().transparent)
        .foreground(cx.theme().primary)
        .hover(m::blue_soft())
        .active(m::blue_soft())
        .shadow(false);
    Button::new(id)
        .custom(variant)
        .label(label.to_string())
        .h(px(16.0))
        .px(px(0.0))
        .text_size(m::text_px(11.0))
}

pub(super) fn pill_button(
    cx: &mut Context<AppView>,
    window: &mut Window,
    id: impl Into<ElementId>,
    label: &str,
    active: bool,
) -> Button {
    let id: ElementId = id.into();
    let key = id.to_string();
    let t = page_hover_t(&key, window, cx, 250);
    let view = cx.entity();
    let base = if active {
        m::surface_selected()
    } else {
        cx.theme().transparent
    };
    let bg = m::mix(base, m::hover_black(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(if active {
            cx.theme().foreground
        } else {
            cx.theme().muted_foreground
        })
        .hover(bg)
        .active(m::active_black())
        .shadow(false);
    Button::new(id)
        .custom(variant)
        .label(label.to_string())
        .h(px(29.0))
        .px(px(10.0))
        .rounded(px(8.0))
        .text_size(m::text_px(10.0))
        .font_weight(if active {
            FontWeight(650.0)
        } else {
            FontWeight::MEDIUM
        })
        .on_hover(page_hover(&view, &key))
        .on_click(|_, _, _| {})
}

pub(super) fn toggle(
    cx: &mut Context<AppView>,
    window: &mut Window,
    id: &'static str,
    label: &str,
    checked: bool,
) -> Switch {
    let view = cx.entity().downgrade();
    // 参考稿 `.toggle`：背景与滑块用 260ms 同一条减速曲线过渡。
    let t = transition(
        format!("settings-toggle-{id}"),
        if checked { 1.0_f32 } else { 0.0 },
        Transition::new(Duration::from_millis(260)).easing(Easing::CubicBezier {
            x1: 0.25,
            y1: 0.1,
            x2: 0.25,
            y2: 1.0,
        }),
        window,
        cx,
    );
    Switch::new(id)
        .checked(checked)
        .w(px(38.0))
        .h(px(22.0))
        .p(px(2.0))
        .flex()
        .items_center()
        .rounded(px(4.0))
        .bg(m::mix(m::toggle_off(), m::blue(), t))
        .child(
            div()
                .w(px(18.0))
                .h(px(18.0))
                .ml(px(16.0 * t))
                .rounded(px(3.0))
                .bg(m::surface_raised()),
        )
        // HTML `:active` 是 scale(.96)；GPUI 没有元素级缩放，用轻微透明度
        // 提供等价的按阻尼感，不改变开关的圆角与尺寸。
        .active(|style| style.opacity(0.92))
        .accessibility_label(label.to_string())
        .on_change(move |next, _, _, cx| {
            if let Some(view) = view.upgrade() {
                view.update(cx, |this, cx| {
                    this.settings.insert(id, next);
                    cx.notify();
                });
            }
        })
}

pub(super) fn symbol_square(size: f32, glyph: &str) -> impl IntoElement {
    let glyph = glyph.to_string();
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(if size >= 90.0 { 13.0 } else { 15.0 }))
        .bg(m::dark_surface())
        .text_size(m::text_px(size * 0.44))
        .font_weight(FontWeight(600.0))
        .text_color(m::cover_white())
        .child(glyph)
}

pub(super) fn avatar_square() -> impl IntoElement {
    div()
        .w(px(66.0))
        .h(px(66.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(m::cover_default())
        .text_size(m::text_px(20.0))
        .font_weight(FontWeight(700.0))
        .text_color(m::secondary())
        .child("MU".to_string())
}

pub(super) fn album_grid(
    cx: &mut Context<AppView>,
    window: &mut Window,
    albums: &'static [UiAlbum],
    limit: usize,
    columns: usize,
    id_prefix: &'static str,
) -> impl IntoElement {
    let foreground = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let limited: Vec<&UiAlbum> = albums.iter().take(limit).collect();
    let mut root = div().v_flex().w_full().gap(px(19.0));
    for chunk in limited.chunks(columns.max(1)) {
        root = root.child(
            h_flex()
                .w_full()
                .gap(px(19.0))
                .children(chunk.iter().map(|album| {
                    album_card(
                        cx,
                        window,
                        *album,
                        foreground,
                        muted,
                        format!("{}-{}", id_prefix, album.title),
                    )
                })),
        );
    }
    root
}

pub(super) fn album_rings(shape: CoverShape) -> AnyElement {
    if matches!(shape, CoverShape::Circle) {
        return div()
            .absolute()
            .inset_0()
            .child(ring(0.74, 0.74, 0.0, 0.28))
            .child(ring(0.45, 0.45, 0.0, 0.30))
            .into_any_element();
    }

    canvas(
        move |bounds, _, _| {
            let (outer, inner) = match shape {
                CoverShape::Square => (
                    rounded_ring_path(bounds, 0.62, 0.62, 10.0, 14.0),
                    rounded_ring_path(bounds, 0.30, 0.30, 7.0, 14.0),
                ),
                CoverShape::Lines => (
                    ellipse_ring_path(bounds, 1.30, 0.40, -35.0),
                    ellipse_ring_path(bounds, 1.30, 0.22, -35.0),
                ),
                CoverShape::Circle => unreachable!(),
            };
            (outer, inner)
        },
        |_, (outer, inner), window, _| {
            window.paint_path(outer, m::cover_white().opacity(0.28));
            window.paint_path(inner, m::cover_white().opacity(0.30));
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

pub(super) fn ring(width: f32, height: f32, radius: f32, opacity: f32) -> impl IntoElement {
    let mut layer = div()
        .absolute()
        .left(relative((1.0 - width) / 2.0))
        .top(relative((1.0 - height) / 2.0))
        .w(relative(width))
        .h(relative(height))
        .border_1()
        .border_color(m::cover_white().opacity(opacity));
    layer = if radius == 0.0 {
        layer.rounded_full()
    } else {
        layer.rounded(px(radius))
    };
    layer
}

pub(super) fn rounded_ring_path(
    bounds: Bounds<Pixels>,
    width_ratio: f32,
    height_ratio: f32,
    radius: f32,
    rotation: f32,
) -> Path<Pixels> {
    let width = bounds.size.width * width_ratio;
    let height = bounds.size.height * height_ratio;
    let half_width = width / 2.0;
    let half_height = height / 2.0;
    let radius = px(radius);
    let mut path = PathBuilder::stroke(px(1.0));
    path.move_to(point(-half_width + radius, -half_height));
    path.line_to(point(half_width - radius, -half_height));
    path.arc_to(
        point(radius, radius),
        px(0.0),
        false,
        true,
        point(half_width, -half_height + radius),
    );
    path.line_to(point(half_width, half_height - radius));
    path.arc_to(
        point(radius, radius),
        px(0.0),
        false,
        true,
        point(half_width - radius, half_height),
    );
    path.line_to(point(-half_width + radius, half_height));
    path.arc_to(
        point(radius, radius),
        px(0.0),
        false,
        true,
        point(-half_width, half_height - radius),
    );
    path.line_to(point(-half_width, -half_height + radius));
    path.arc_to(
        point(radius, radius),
        px(0.0),
        false,
        true,
        point(-half_width + radius, -half_height),
    );
    path.close();
    path.rotate(rotation);
    path.translate(point(
        bounds.origin.x + bounds.size.width / 2.0,
        bounds.origin.y + bounds.size.height / 2.0,
    ));
    path.build().expect("rounded album ring path is valid")
}

pub(super) fn ellipse_ring_path(
    bounds: Bounds<Pixels>,
    width_ratio: f32,
    height_ratio: f32,
    rotation: f32,
) -> Path<Pixels> {
    let radius_x = bounds.size.width * width_ratio / 2.0;
    let radius_y = bounds.size.height * height_ratio / 2.0;
    let mut path = PathBuilder::stroke(px(1.0));
    path.move_to(point(radius_x, px(0.0)));
    path.arc_to(
        point(radius_x, radius_y),
        px(0.0),
        false,
        true,
        point(-radius_x, px(0.0)),
    );
    path.arc_to(
        point(radius_x, radius_y),
        px(0.0),
        false,
        true,
        point(radius_x, px(0.0)),
    );
    path.close();
    path.rotate(rotation);
    path.translate(point(
        bounds.origin.x + bounds.size.width / 2.0,
        bounds.origin.y + bounds.size.height / 2.0,
    ));
    path.build().expect("elliptical album ring path is valid")
}

pub(super) fn album_card(
    cx: &mut Context<AppView>,
    window: &mut Window,
    album: &'static UiAlbum,
    foreground: Hsla,
    muted: Hsla,
    id: String,
) -> AnyElement {
    let t = page_hover_t(&id, window, cx, 450);
    let view = cx.entity();
    div()
        .id(id.clone())
        .mt(px(-2.0 * t))
        .opacity(1.0 - 0.1 * t)
        .flex_1()
        .min_w_0()
        .v_flex()
        .gap(px(0.0))
        .cursor_pointer()
        .active(|style| style.opacity(0.78))
        .on_hover(page_hover(&view, &id))
        .child(
            div()
                .v_flex()
                .w_full()
                .child(
                    div()
                        .relative()
                        .w_full()
                        .aspect_ratio(1.0)
                        .overflow_hidden()
                        .rounded(px(13.0))
                        .bg(album.color)
                        .child(album_rings(album.shape))
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .text_size(m::text_px(32.0))
                                        .font_weight(FontWeight(750.0))
                                        .text_color(m::cover_white())
                                        .child(album.mark.to_string()),
                                ),
                        ),
                )
                .child(
                    div()
                        .mt(px(10.0))
                        .w_full()
                        .truncate()
                        .text_size(m::text_px(12.0))
                        .font_weight(FontWeight(650.0))
                        .text_color(foreground)
                        .child(album.title.to_string()),
                )
                .child(
                    div()
                        .mt(px(4.0))
                        .w_full()
                        .truncate()
                        .text_size(m::text_px(11.0))
                        .text_color(muted)
                        .child(format!("{} · {}", album.artist, album.year)),
                ),
        )
        .into_any_element()
}

pub(super) fn quick_tile(cx: &mut Context<AppView>, window: &mut Window, tile: &UiTile) -> Button {
    let key = tile.id.clone();
    let t = page_hover_t(&key, window, cx, 300);
    let view = cx.entity();
    let bg = m::mix(m::soft_black(), m::hover_black(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(cx.theme().foreground)
        .hover(bg)
        .active(m::active_black())
        .shadow(false);
    Button::new(key.clone())
        .custom(variant)
        .accessibility_label(format!("Play {}", tile.title))
        .flex_1()
        .min_w_0()
        .mt(px(-1.0 * t))
        .h(px(64.0))
        .p(px(11.0))
        .rounded(px(12.0))
        .on_hover(page_hover(&view, &key))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .w(px(42.0))
                        .h(px(42.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(9.0))
                        .bg(tile.color)
                        .text_size(m::text_px(15.0))
                        .font_weight(FontWeight(700.0))
                        .text_color(m::cover_white())
                        .child(tile.mark.to_string()),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_size(m::text_px(11.0))
                                .font_weight(FontWeight(650.0))
                                .child(tile.title.to_string()),
                        )
                        .child(
                            div()
                                .mt(px(4.0))
                                .w_full()
                                .truncate()
                                .text_size(m::text_px(10.0))
                                .text_color(cx.theme().muted_foreground)
                                .child(tile.subtitle.to_string()),
                        ),
                ),
        )
}

pub(super) fn song_head(small: bool) -> impl IntoElement {
    let title = "Title".to_string();
    let album = "Album".to_string();
    let date = "Date added".to_string();
    let time = "Time".to_string();
    let mut head = h_flex()
        .w_full()
        .items_center()
        .gap(px(15.0))
        .px(px(12.0))
        .pb(px(8.0))
        .text_size(m::text_px(10.0))
        .text_color(m::muted())
        .child(
            div()
                .min_w(px(if small { 0.0 } else { 190.0 }))
                .flex_1()
                .child(title),
        );
    // 窄窗口隐藏专辑/日期两列，只保留标题与时长（参考稿 650px 断点）。
    if !small {
        head = head
            .child(div().w(px(180.0)).min_w(px(120.0)).child(album))
            .child(div().w(px(170.0)).min_w(px(110.0)).child(date));
    }
    head.child(
        div()
            .w(px(if small { 50.0 } else { 54.0 }))
            .flex_shrink_0()
            .text_right()
            .child(time),
    )
}

pub(super) fn song_table(rows: Vec<AnyElement>, small: bool) -> impl IntoElement {
    div()
        .v_flex()
        .w_full()
        .child(song_head(small))
        .children(rows)
}

pub(super) fn demo_song_row(
    cx: &mut Context<AppView>,
    window: &mut Window,
    track: &UiTrack,
    id_prefix: &str,
    small: bool,
) -> Button {
    let key = format!("{}-{}", id_prefix, track.title);
    let t = page_hover_t(&key, window, cx, 260);
    let view = cx.entity();
    let bg = m::mix(cx.theme().transparent, m::hover_black(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(cx.theme().foreground)
        .hover(bg)
        .active(m::active_black())
        .shadow(false);

    let mut row = h_flex().w_full().items_center().gap(px(15.0)).child(
        h_flex()
            .min_w(px(if small { 0.0 } else { 190.0 }))
            .flex_1()
            .items_center()
            .gap(px(11.0))
            .child(
                div()
                    .w(px(39.0))
                    .h(px(39.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.0))
                    .bg(track.color)
                    .text_size(m::text_px(11.0))
                    .font_weight(FontWeight(700.0))
                    .text_color(m::cover_white())
                    .child(track.mark.to_string()),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(m::text_px(11.0))
                            .font_weight(FontWeight(650.0))
                            .child(track.title.to_string()),
                    )
                    .child(
                        div()
                            .mt(px(4.0))
                            .w_full()
                            .truncate()
                            .text_size(m::text_px(10.0))
                            .text_color(m::muted())
                            .child(track.artist.to_string()),
                    ),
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
                    .child(track.album.to_string()),
            )
            .child(
                div()
                    .w(px(170.0))
                    .min_w(px(110.0))
                    .truncate()
                    .text_size(m::text_px(10.0))
                    .text_color(m::muted())
                    .child(track.date.to_string()),
            );
    }
    row = row.child(
        div()
            .w(px(if small { 50.0 } else { 54.0 }))
            .flex_shrink_0()
            .text_right()
            .text_size(m::text_px(10.0))
            .text_color(cx.theme().muted_foreground)
            .child(format_duration(track.duration)),
    );

    Button::new(key.clone())
        .custom(variant)
        .accessibility_label(format!("Play {}", track.title))
        .w_full()
        .h(px(58.0))
        .px(px(12.0))
        .py(px(5.0))
        .rounded(px(11.0))
        .on_hover(page_hover(&view, &key))
        .child(row)
}

pub(super) fn core_song_row(
    cx: &mut Context<AppView>,
    window: &mut Window,
    song: &reyalpcisum_core::library::model::Song,
) -> Button {
    let song_id = song.id();
    let key = format!("search-song-{song_id}");
    let t = page_hover_t(&key, window, cx, 260);
    let view = cx.entity();
    let bg = m::mix(cx.theme().transparent, m::hover_black(), t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(cx.theme().foreground)
        .hover(bg)
        .active(m::active_black())
        .shadow(false);
    let title = song.title().to_string();
    let artist = song.artist().to_string();
    let duration = super::super::state::format_duration(song.duration());

    Button::new(("search-song", song_id))
        .custom(variant)
        .accessibility_label(format!("Play {title}"))
        .w_full()
        .h(px(58.0))
        .px(px(12.0))
        .py(px(5.0))
        .rounded(px(11.0))
        .on_hover(page_hover(&view, &key))
        .on_click(cx.listener(move |this, _, _, cx| {
            if this.songs.iter().any(|song| song.id() == song_id) {
                this.play_song_id(song_id);
                cx.notify();
            }
        }))
        .child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(15.0))
                .child(
                    div()
                        .min_w(px(190.0))
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .w_full()
                                .truncate()
                                .text_size(m::text_px(11.0))
                                .font_weight(FontWeight(650.0))
                                .child(title),
                        )
                        .child(
                            div()
                                .mt(px(4.0))
                                .w_full()
                                .truncate()
                                .text_size(m::text_px(10.0))
                                .text_color(m::muted())
                                .child(artist),
                        ),
                )
                .child(
                    div()
                        .w(px(180.0))
                        .min_w(px(120.0))
                        .truncate()
                        .text_size(m::text_px(10.0))
                        .text_color(m::muted())
                        .child("—".to_string()),
                )
                .child(
                    div()
                        .w(px(170.0))
                        .min_w(px(110.0))
                        .truncate()
                        .text_size(m::text_px(10.0))
                        .text_color(m::muted())
                        .child("—".to_string()),
                )
                .child(
                    div()
                        .w(px(54.0))
                        .text_right()
                        .text_size(m::text_px(10.0))
                        .text_color(cx.theme().muted_foreground)
                        .child(duration),
                ),
        )
}

pub(super) fn setting_row(
    cx: &mut Context<AppView>,
    name: &str,
    description: &str,
    control: AnyElement,
) -> AnyElement {
    h_flex()
        .w_full()
        .min_h(px(60.0))
        .items_center()
        .gap(px(14.0))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .truncate()
                        .text_size(m::text_px(11.0))
                        .font_weight(FontWeight(620.0))
                        .text_color(cx.theme().foreground)
                        .child(name.to_string()),
                )
                .child(
                    div()
                        .mt(px(4.0))
                        .truncate()
                        .text_size(m::text_px(10.0))
                        .line_height(m::line_px(10.0))
                        .text_color(cx.theme().muted_foreground)
                        .child(description.to_string()),
                ),
        )
        .child(div().flex_shrink_0().child(control))
        .into_any_element()
}

pub(super) fn settings_group(title: &str, rows: Vec<AnyElement>) -> impl IntoElement {
    div()
        .mb(px(22.0))
        .w_full()
        .child(
            div()
                .mb(px(9.0))
                .pl(px(2.0))
                .text_size(m::text_px(11.0))
                .font_weight(FontWeight(700.0))
                .text_color(m::secondary())
                .child(title.to_string()),
        )
        .child(
            div()
                .v_flex()
                .px(px(16.0))
                .py(px(5.0))
                .gap(px(1.0))
                .rounded(px(13.0))
                .bg(m::soft_black())
                .children(rows),
        )
}

// Search results use a larger demo pool than the other pages. Titles and
// dates are owned because every version is generated at render time.
