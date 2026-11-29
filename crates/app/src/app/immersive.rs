//! 全屏歌词覆盖层：对齐参考 HTML 的 `.now-playing-overlay`。
//!
//! 返回值是绝对定位的不透明覆盖层；调用方应把它作为根视图的最后一个 child，
//! 以盖住导航栏和底部播放条。

use std::time::{Duration, Instant};

use gpui::assets::IconName;
use gpui::base::{h_flex, transition, Easing, StyledExt as _, Transition};
use gpui::component::Icon;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    canvas, div, img, point, px, relative, AnyElement, BoxShadow, Context, DispatchPhase,
    ElementId, Entity, FontWeight, Hitbox, HitboxBehavior, Hsla, InteractiveElement as _,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};
use reyalpcisum_core::library::queue::RepeatMode;
use reyalpcisum_core::player::controller::PlayerControllerCommand;

use super::metrics as m;
use super::motion::{motion, set_hovered};

/// 沉浸页辅助按钮的背景/前景色过渡时长（HTML `.overlay-icon-button` 等 180ms）。
const ICON_MOTION_MS: u64 = 180;
use super::player::volume_percent_from_y;
use super::state::lyric_segments;

/// 沉浸页竖向音量条的高度（HTML `.volume-range-control`）。
const VOLUME_TRACK_HEIGHT: f32 = 92.0;

/// 竖向音量条：按下即设定，之后窗口内任意位置的 move/up 都继续跟手。
fn register_immersive_volume_pointer(
    window: &mut Window,
    view: &Entity<super::AppView>,
    hitbox: &Hitbox,
) {
    let top = hitbox.bounds.top().as_f32();
    let bottom = hitbox.bounds.bottom().as_f32();

    let down_hitbox = hitbox.clone();
    let down_view = view.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble
            || event.button != MouseButton::Left
            || !down_hitbox.is_hovered(window)
        {
            return;
        }
        let percent = volume_percent_from_y(event.position.y.as_f32(), top, bottom);
        down_view.update(cx, |this, cx| {
            this.shared.update(cx, |shared, cx| {
                shared.set_volume_dragging(true);
                cx.notify();
            });
            this.update_volume(percent, cx);
        });
        cx.stop_propagation();
    });

    let move_view = view.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble {
            return;
        }
        if !move_view.read(cx).shared.read(cx).volume_dragging() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            move_view.update(cx, |this, cx| this.end_volume_drag(cx));
            return;
        }
        let percent = volume_percent_from_y(event.position.y.as_f32(), top, bottom);
        move_view.update(cx, |this, cx| this.update_volume(percent, cx));
    });

    let up_view = view.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
            return;
        }
        if !up_view.read(cx).shared.read(cx).volume_dragging() {
            return;
        }
        let percent = volume_percent_from_y(event.position.y.as_f32(), top, bottom);
        up_view.update(cx, |this, cx| {
            this.update_volume(percent, cx);
            this.end_volume_drag(cx);
        });
    });
}

/// 沉浸页统一空状态：曲目或歌词缺失时不填充演示内容，只给一句说明。
fn immersive_empty_state(title: &str, detail: &str, s: f32) -> AnyElement {
    div()
        .w_full()
        .v_flex()
        .items_center()
        .justify_center()
        .text_center()
        .gap(px(12.0 * s))
        .child(
            div()
                .w(px(68.0 * s))
                .h(px(68.0 * s))
                .rounded(px(20.0 * s))
                .flex()
                .items_center()
                .justify_center()
                .bg(m::alpha(0xFFFFFF14))
                .child(
                    Icon::new(IconName::Music2)
                        .w(px(30.0 * s))
                        .h(px(30.0 * s))
                        .text_color(m::alpha(0xFFFFFFB8)),
                ),
        )
        .child(
            div()
                .text_size(px(21.0 * s + 3.0))
                .font_weight(FontWeight(650.0))
                .text_color(m::immersive_text())
                .child(title.to_string()),
        )
        .child(
            div()
                .text_size(px(13.0 * s + 3.0))
                .text_color(m::alpha(0xFFFFFF9E))
                .child(detail.to_string()),
        )
        .into_any_element()
}

/// 全屏页内的图标按钮：背景/前景按参考稿 180ms 过渡，保留按下阻尼反馈。
fn immersive_icon_button<F>(
    id: &'static str,
    icon: IconName,
    glyph: f32,
    side: f32,
    color: Hsla,
    dim: bool,
    action: F,
    window: &mut Window,
    cx: &mut Context<super::AppView>,
) -> AnyElement
where
    F: Fn(&mut super::AppView, &mut Window, &mut Context<super::AppView>) + 'static,
{
    let pressed_opacity = if dim { 0.38 } else { 0.92 };
    let hovered = crate::app::motion::hovered_page(id);
    let hover_t = transition(
        format!("immersive-icon-{id}-hover"),
        if hovered { 1.0_f32 } else { 0.0 },
        motion(ICON_MOTION_MS),
        window,
        cx,
    );
    // HTML `.overlay-icon-button:hover` 把底色提到 .10、图标提到纯白；
    // 用同一条进度插值，使进入和离开都平滑。
    let bg = m::mix(m::alpha(0x00000000), m::alpha(0xFFFFFF1A), hover_t);
    let fg = m::mix(color, m::immersive_text(), hover_t);
    let view = cx.entity();

    div()
        .id(id)
        .w(px(side))
        .h(px(side))
        .flex()
        .items_center()
        .justify_center()
        // 圆角随按钮尺寸等比变化（HTML 11/38、10/36、17/52）。
        .rounded(px(side * 0.30))
        .when(dim, |el| el.opacity(0.42))
        .bg(bg)
        .active(move |style| style.bg(m::alpha(0xFFFFFF30)).opacity(pressed_opacity))
        .on_hover(move |hovered, _, cx| set_hovered(&view, cx, id, *hovered))
        .on_click(cx.listener(move |this, _, window, cx| action(this, window, cx)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            // 全屏页整体可拖动窗口；按钮自己吞掉按下事件，避免拖动窗口。
            cx.stop_propagation();
        })
        .child(Icon::new(icon).w(px(glyph)).h(px(glyph)).text_color(fg))
        .into_any_element()
}

impl super::AppView {
    pub(super) fn render_fullscreen_lyrics(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        open_progress: f32,
    ) -> impl IntoElement {
        // 全屏/缩放时整体等比放大缩小（基准稿 1480×940）。
        let s = m::ui_scale(window);
        let scaled = move |value: f32| px(value * s);
        // 参考稿字号整体放大 3px（实际像素，仍参与沉浸页自身缩放）。
        let text = move |value: f32| px(value * s + 3.0);
        // 参考稿 650px 断点：沉浸页从左右双栏改为上下堆叠。
        let narrow = window.viewport_size().width.as_f32() <= 650.0;
        let (player, favorite, volume_open, volume, scrub) = {
            let shared = self.shared.read(cx);
            (
                shared.player().clone(),
                shared.favorite(),
                shared.immersive_volume_open(),
                // 用乐观值：拖拽时立即跟手，不等播放内核回传。
                shared.display_volume(),
                shared.scrub_preview(),
            )
        };
        // 对齐 HTML：音量浮层 180ms 淡入/淡出，并轻微上浮 6px。
        let popover_progress = transition(
            ("immersive-volume", "popover"),
            if volume_open { 1.0_f32 } else { 0.0_f32 },
            Transition::new(Duration::from_millis(180)).easing(Easing::CubicBezier {
                x1: 0.25,
                y1: 0.1,
                x2: 0.25,
                y2: 1.0,
            }),
            window,
            cx,
        );
        let has_song = player.song_id().is_some();
        let playing = player.state().is_playing();
        let repeat = player.repeat();
        let shuffle = player.shuffle();
        let segments = lyric_segments(&player, cx.reduce_motion());
        let active_time = segments.line.as_ref().map(|line| line.time());

        let progress = match scrub {
            Some((fraction, _)) => fraction,
            None if player.duration().is_zero() => 0.0,
            None => (player.position().as_secs_f64() / player.duration().as_secs_f64())
                .clamp(0.0, 1.0) as f32,
        };
        let shown_position = scrub.map(|(_, target)| target).unwrap_or(player.position());
        let volume_fraction = (volume as f32 / 100.0).clamp(0.0, 1.0);

        let title = player
            .track()
            .map(|track| track.title().to_string())
            .unwrap_or_default();
        let artist = player
            .track()
            .map(|track| track.artist().to_string())
            .unwrap_or_default();
        let initial = title
            .chars()
            .next()
            .map(|c| c.to_string())
            .unwrap_or_default();

        // 封面：对齐 HTML 生成图的 400×400 构图（圆环 75%/47%，字 96px）。
        let art_side = px(if narrow {
            400.0 * s
        } else {
            (window.viewport_size().height.as_f32() * 0.56)
                .min(400.0 * s)
                .max(240.0 * s)
        });
        // 左栏宽 minmax(330, 440)，封面自身限宽 400 并居中。
        let column_width = px((art_side.as_f32() + 40.0 * s).min(440.0 * s));
        let ring = |fraction: f32, opacity: u32| -> AnyElement {
            div()
                .absolute()
                .left(relative((1.0 - fraction) / 2.0))
                .top(relative((1.0 - fraction) / 2.0))
                .w(relative(fraction))
                .h(relative(fraction))
                .rounded(px(999.0))
                .border(scaled(2.0))
                .border_color(m::alpha(opacity))
                .into_any_element()
        };
        let monogram_size = art_side.as_f32() * 0.24;
        let monogram = {
            let mark = initial.clone();
            move || -> AnyElement {
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(monogram_size + 3.0))
                    .font_weight(FontWeight(700.0))
                    .text_color(m::alpha(0xFFFFFFF0))
                    .child(mark.clone())
                    .into_any_element()
            }
        };
        let artwork_frame = {
            let side = art_side;
            let radius = px(m::radius_lg().as_f32() * s);
            move || {
                div()
                    .relative()
                    .w(side)
                    .h(side)
                    // 对齐 HTML `--radius-lg: 17px` + 微阴影。
                    .rounded(radius)
                    .bg(m::immersive_artwork())
                    .shadow(vec![BoxShadow {
                        color: m::alpha(0x00000029),
                        blur_radius: px(14.0 * s),
                        spread_radius: px(0.0),
                        offset: point(px(0.0), px(4.0 * s)),
                        inset: false,
                    }])
                    .overflow_hidden()
            }
        };

        let artwork: AnyElement = match player
            .track()
            .and_then(|track| track.art_url().map(|url| (track.id(), url.to_string())))
        {
            Some((id, url)) => artwork_frame()
                .child(ring(0.75, 0xFFFFFF33))
                .child(ring(0.47, 0xFFFFFF3D))
                .child(monogram())
                .child(
                    img(url)
                        .image_cache(&self.images)
                        .id(("immersive-cover", id))
                        .absolute()
                        .inset_0()
                        .w_full()
                        .h_full()
                        // ContentMask 只支持矩形，图片自己也要带上圆角。
                        .rounded(px(m::radius_lg().as_f32() * s))
                        .object_fit(ObjectFit::Cover)
                        .with_fallback(monogram),
                )
                .into_any_element(),
            None => artwork_frame()
                .child(ring(0.75, 0xFFFFFF33))
                .child(ring(0.47, 0xFFFFFF3D))
                .child(monogram())
                .into_any_element(),
        };

        let lyric_data: Vec<(Duration, String)> = player
            .lyric()
            .lines()
            .iter()
            .map(|line| (line.time(), line.text().to_string()))
            .collect();
        let active_index = active_time.and_then(|time| {
            lyric_data
                .iter()
                .position(|(line_time, _)| *line_time == time)
        });

        let active_font = (window.viewport_size().width.as_f32() * 0.019).clamp(19.0 * s, 24.0 * s);
        let lyric_font = (window.viewport_size().width.as_f32() * 0.0165).clamp(17.0 * s, 21.0 * s);
        // 对齐 HTML `.lyrics-lines { max-height: min(570px, 68vh) }`；
        // 窄窗口改为固定高度，让整页可以上下滚动。
        let lyrics_max_height = if narrow {
            (window.viewport_size().height.as_f32() * 0.5)
                .min(480.0 * s)
                .max(260.0 * s)
        } else {
            (window.viewport_size().height.as_f32() * 0.68).min(570.0 * s)
        };
        // 活跃行记录给打断逻辑用：用户滚动时把当前行标记为已处理，
        // 这样同一行不会在下一帧又触发一次居中。
        self.active_lyric_index = active_index;
        if active_index.is_none() {
            self.centered_lyric = None;
            self.lyrics_follow_anim = None;
        }
        // 只有活跃歌词进入下一行时才重新定位，且用平滑滚动而不是瞬间跳转。
        if let Some(index) = active_index {
            if self.centered_lyric != Some(index) {
                self.centered_lyric = Some(index);
                let inactive_height = lyric_font * 1.5 + 4.0 * s;
                let active_height = active_font * 1.5 + 4.0 * s;
                let line_base = if narrow { 0.0 } else { 280.0 * s };
                let line_center =
                    line_base + index as f32 * (inactive_height + 19.0 * s) + active_height / 2.0;
                // GPUI 向下滚动的 offset 是负值，所以对距离取负。
                let target = -((line_center - lyrics_max_height / 2.0).max(0.0));
                self.lyrics_follow_anim = Some(super::LyricsFollowAnim {
                    from: self.lyrics_scroll.offset().y.as_f32(),
                    to: target,
                    started_at: Instant::now(),
                    duration: Duration::from_millis(380),
                });
            }
        }
        // 动画进行中逐帧插值；用户一滚动就会在事件里清掉 anim，
        // 下一帧不再设置 offset，于是在中途被打断。
        if let Some(anim) = self.lyrics_follow_anim {
            let t = (anim.started_at.elapsed().as_secs_f32() / anim.duration.as_secs_f32())
                .clamp(0.0, 1.0);
            let eased = 1.0 - (1.0 - t).powi(3);
            self.lyrics_scroll.set_offset(point(
                px(0.0),
                px(anim.from + (anim.to - anim.from) * eased),
            ));
            if t >= 1.0 {
                self.lyrics_follow_anim = None;
            } else {
                window.request_animation_frame();
            }
        }
        let lyric_rows = lyric_data
            .into_iter()
            .enumerate()
            .map(|(ix, (position, text))| {
                let active = active_index == Some(ix);
                let next = !active && active_index == Some(ix.saturating_sub(1));
                let line_text = if active && active_time.is_some() && !segments.current.is_empty() {
                    format!("{}{}", segments.current, segments.pending)
                } else {
                    text.clone()
                };
                let id = ElementId::NamedInteger(
                    format!("immersive-lyric-{text}").into(),
                    position.as_millis() as u64,
                );
                let font = if active { active_font } else { lyric_font };
                let target_color = if active {
                    m::immersive_text()
                } else if next {
                    m::alpha(0xFFFFFF70)
                } else {
                    m::alpha(0xFFFFFF38)
                };
                // 对齐 HTML `.lyric-line`：颜色 180ms 缓动，当前行左移 4px。
                let lyric_ease = Easing::CubicBezier {
                    x1: 0.25,
                    y1: 0.1,
                    x2: 0.25,
                    y2: 1.0,
                };
                let color = transition(
                    format!("immersive-lyric-color-{ix}"),
                    target_color,
                    Transition::new(Duration::from_millis(180)).easing(lyric_ease.clone()),
                    window,
                    cx,
                );
                let shift = transition(
                    format!("immersive-lyric-shift-{ix}"),
                    if active { 4.0_f32 * s } else { 0.0_f32 },
                    Transition::new(Duration::from_millis(180)).easing(lyric_ease),
                    window,
                    cx,
                );

                div()
                    .id(id)
                    .w_full()
                    .py(scaled(2.0))
                    .pl(px(shift))
                    .rounded(scaled(9.0))
                    .text_size(px(font + 3.0))
                    .line_height(px(font * 1.5))
                    .font_weight(if active {
                        FontWeight(700.0)
                    } else {
                        FontWeight(580.0)
                    })
                    .text_color(color)
                    .hover(|style| style.text_color(m::alpha(0xFFFFFF9E)))
                    .active(|style| style.opacity(0.85))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, _| {
                        this.send_command(PlayerControllerCommand::Seek { position });
                    }))
                    .child(line_text)
            })
            .collect::<Vec<_>>();

        let next_repeat = match repeat {
            RepeatMode::None => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::None,
        };
        let repeat_icon = if repeat == RepeatMode::One {
            IconName::Repeat1
        } else {
            IconName::Repeat
        };
        let play_icon = if playing {
            IconName::Pause
        } else {
            IconName::Play
        };

        let top_bar = div()
            .h(scaled(if narrow { 62.0 } else { 68.0 }))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            })
            .child(immersive_icon_button(
                "immersive-expand",
                IconName::Fullscreen,
                19.0 * s,
                38.0 * s,
                m::alpha(0xFFFFFFB8),
                false,
                |_, window, _| window.toggle_fullscreen(),
                window,
                cx,
            ))
            .child(immersive_icon_button(
                "immersive-close",
                IconName::ChevronDown,
                19.0 * s,
                38.0 * s,
                m::alpha(0xFFFFFFB8),
                false,
                |this, _, cx| {
                    this.shared.update(cx, |shared, cx| {
                        shared.set_show_lyrics(false);
                        cx.notify();
                    });
                },
                window,
                cx,
            ));

        let gap = px(if narrow {
            48.0 * s
        } else {
            (window.viewport_size().width.as_f32() * 0.08).clamp(54.0 * s, 112.0 * s)
        });
        let volume_view = cx.entity();
        let left = div()
            .flex_shrink_0()
            // 对齐 HTML 网格第一列 minmax(330px, 440px)：封面/信息 400 居中。
            .when(narrow, |el| el.w_full())
            .when(!narrow, |el| el.w(column_width))
            .v_flex()
            .items_center()
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            })
            .child(artwork)
            .child(
                h_flex()
                    .mt(scaled(24.0))
                    .w(art_side)
                    .items_center()
                    .gap(scaled(16.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(text(23.0))
                                    .font_weight(FontWeight(650.0))
                                    .text_color(m::immersive_text())
                                    .child(title),
                            )
                            .child(
                                div()
                                    .mt(scaled(6.0))
                                    .truncate()
                                    .text_size(text(13.0))
                                    .text_color(m::alpha(0xFFFFFF9E))
                                    .child(artist),
                            ),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(scaled(3.0))
                            .child(
                                div()
                                    .relative()
                                    .id("immersive-volume-anchor")
                                    .child(immersive_icon_button(
                                        "immersive-volume-toggle",
                                        if volume == 0 {
                                            IconName::VolumeX
                                        } else {
                                            IconName::Volume2
                                        },
                                        19.0 * s,
                                        36.0 * s,
                                        m::alpha(0xFFFFFFC2),
                                        false,
                                        |this, _, cx| {
                                            let open =
                                                !this.shared.read(cx).immersive_volume_open();
                                            this.shared.update(cx, |shared, cx| {
                                                shared.set_immersive_volume_open(open);
                                                cx.notify();
                                            });
                                        },
                                        window,
                                        cx,
                                    ))
                                    .when(popover_progress > 0.0, move |el| {
                                        el.child(
                                            div()
                                                .absolute()
                                                .left(px(-16.0 * s))
                                                .bottom(px(
                                                    46.0 * s + (1.0 - popover_progress) * 6.0 * s,
                                                ))
                                                .w(px(68.0 * s))
                                                .v_flex()
                                                .items_center()
                                                .gap(scaled(9.0))
                                                .p(scaled(8.0))
                                                .pt(scaled(12.0))
                                                .pb(scaled(9.0))
                                                .rounded(scaled(15.0))
                                                .bg(m::alpha(0x00000066))
                                                .shadow_xs()
                                                .opacity(popover_progress)
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation();
                                                })
                                                .child(
                                                    div()
                                                        .text_size(text(10.0))
                                                        .font_weight(FontWeight(600.0))
                                                        .text_color(m::alpha(0xFFFFFF99))
                                                        .child(format!("{volume}%")),
                                                )
                                                .child(
                                                    div()
                                                        .relative()
                                                        .w(px(18.0 * s))
                                                        .h(px(VOLUME_TRACK_HEIGHT * s))
                                                        .child(
                                                            div()
                                                                .absolute()
                                                                .top(px(0.0))
                                                                .left(px(7.0 * s))
                                                                .w(px(4.0 * s))
                                                                .h_full()
                                                                .rounded(px(999.0))
                                                                .bg(m::alpha(0xFFFFFF38)),
                                                        )
                                                        .child(
                                                            div()
                                                                .absolute()
                                                                .bottom(px(0.0))
                                                                .left(px(7.0 * s))
                                                                .w(px(4.0 * s))
                                                                .h(px(
                                                                    VOLUME_TRACK_HEIGHT
                                                                        * s
                                                                        * volume_fraction
                                                                ))
                                                                .rounded(px(999.0))
                                                                .bg(m::immersive_text()),
                                                        )
                                                        .child(
                                                            // 圆心落在水面线上（HTML `translate(-50%, 50%)`）。
                                                            div()
                                                                .absolute()
                                                                .left(px(3.0 * s))
                                                                .bottom(px(
                                                                    VOLUME_TRACK_HEIGHT
                                                                        * s
                                                                        * volume_fraction
                                                                        - 6.0 * s,
                                                                ))
                                                                .w(px(12.0 * s))
                                                                .h(px(12.0 * s))
                                                                .rounded_full()
                                                                .bg(m::immersive_text()),
                                                        )
                                                        .child({
                                                            let view = volume_view.clone();
                                                            canvas(
                                                                move |bounds, window, _| {
                                                                    window.insert_hitbox(
                                                                        bounds,
                                                                        HitboxBehavior::Normal,
                                                                    )
                                                                },
                                                                move |_, hitbox, window, _| {
                                                                    register_immersive_volume_pointer(
                                                                        window, &view, &hitbox,
                                                                    );
                                                                },
                                                            )
                                                            .absolute()
                                                            .inset_0()
                                                        }),
                                                ),
                                        )
                                    }),
                            )
                            .child(immersive_icon_button(
                                "immersive-favorite",
                                IconName::Heart,
                                19.0 * s,
                                36.0 * s,
                                if favorite {
                                    m::immersive_text()
                                } else {
                                    m::alpha(0xFFFFFFC2)
                                },
                                false,
                                |this, _, cx| {
                                    this.shared.update(cx, |shared, cx| {
                                        shared.toggle_favorite();
                                        cx.notify();
                                    });
                                },
                                window,
                                cx,
                            ))
                            .child(immersive_icon_button(
                                "immersive-add-to-queue",
                                IconName::ListPlus,
                                19.0 * s,
                                36.0 * s,
                                m::alpha(0xFFFFFFC2),
                                false,
                                |_, _, _| {},
                                window,
                                cx,
                            )),
                    ),
            )
            .child(
                // 对齐 HTML `.immersive-progress`：进度条在上，时间在下方两端。
                div()
                    .mt(scaled(29.0))
                    .w(art_side)
                    .v_flex()
                    .child(
                        // 16px 高的拖动热区（HTML `.range-control` 高 16，轨道居中）。
                        div()
                            .relative()
                            .w_full()
                            .h(scaled(16.0))
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .top(scaled(6.0))
                                    .h(scaled(4.0))
                                    .rounded(px(999.0))
                                    .bg(m::alpha(0xFFFFFF30))
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(progress))
                                            .rounded(px(999.0))
                                            .bg(m::alpha(0xFFFFFFE6)),
                                    ),
                            )
                            .child({
                                let view = cx.entity();
                                canvas(
                                    move |bounds, window, _| {
                                        window.insert_hitbox(bounds, HitboxBehavior::Normal)
                                    },
                                    move |_, hitbox, window, _| {
                                        super::player::register_scrub_pointer(
                                            window, &view, &hitbox,
                                        );
                                    },
                                )
                                .absolute()
                                .inset_0()
                            }),
                    )
                    .child(
                        div()
                            .mt(scaled(7.0))
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(text(11.0))
                            .text_color(m::alpha(0xFFFFFF9E))
                            .child(super::player::clock(shown_position))
                            .child(super::player::clock(player.duration())),
                    ),
            )
            .child(
                h_flex()
                    .mt(scaled(22.0))
                    .w(art_side)
                    .items_center()
                    .justify_center()
                    .gap(scaled(10.0))
                    .child(immersive_icon_button(
                        "immersive-repeat",
                        repeat_icon,
                        19.0 * s,
                        36.0 * s,
                        if repeat == RepeatMode::None {
                            m::alpha(0xFFFFFFA3)
                        } else {
                            m::immersive_text()
                        },
                        false,
                        move |this, _, _| {
                            this.send_command(PlayerControllerCommand::SetRepeat {
                                mode: next_repeat,
                            });
                        },
                        window,
                        cx,
                    ))
                    .child(immersive_icon_button(
                        "immersive-previous",
                        IconName::SkipBack,
                        19.0 * s,
                        36.0 * s,
                        m::alpha(0xFFFFFFA3),
                        !has_song,
                        move |this, _, _| {
                            if has_song {
                                this.send_command(PlayerControllerCommand::Previous);
                            }
                        },
                        window,
                        cx,
                    ))
                    .child(immersive_icon_button(
                        "immersive-play-toggle",
                        play_icon,
                        22.0 * s,
                        52.0 * s,
                        m::immersive_text(),
                        !has_song,
                        move |this, _, _| {
                            if has_song {
                                this.toggle_playback();
                            }
                        },
                        window,
                        cx,
                    ))
                    .child(immersive_icon_button(
                        "immersive-next",
                        IconName::SkipForward,
                        19.0 * s,
                        36.0 * s,
                        m::alpha(0xFFFFFFA3),
                        !has_song,
                        move |this, _, _| {
                            if has_song {
                                this.send_command(PlayerControllerCommand::Next);
                            }
                        },
                        window,
                        cx,
                    ))
                    .child(immersive_icon_button(
                        "immersive-shuffle",
                        IconName::Shuffle,
                        19.0 * s,
                        36.0 * s,
                        if shuffle {
                            m::immersive_text()
                        } else {
                            m::alpha(0xFFFFFFA3)
                        },
                        false,
                        move |this, _, _| {
                            this.send_command(PlayerControllerCommand::SetShuffle {
                                enabled: !shuffle,
                            });
                        },
                        window,
                        cx,
                    )),
            );

        let has_lyrics = !lyric_rows.is_empty();
        let lyrics_list = div()
            .id("immersive-lyrics-lines")
            .track_scroll(&self.lyrics_scroll)
            .v_flex()
            .gap(scaled(if narrow { 17.0 } else { 19.0 }))
            // 隐藏滚动条（对齐 HTML `scrollbar-width: none`），只保留滚动能力。
            .overflow_y_scroll()
            .max_h(px(lyrics_max_height))
            .pr(scaled(8.0))
            .when(!has_lyrics, |el| {
                el.h(px(lyrics_max_height)).items_center().justify_center()
            })
            .when(narrow, |el| el.pt(scaled(4.0)).pb(scaled(4.0)))
            .when(!narrow && has_lyrics, |el| {
                el.pt(scaled(280.0)).pb(scaled(280.0))
            })
            // 歌词空白处可拖动窗口；歌词行自己会 stop_propagation。
            // 按下也视为用户介入：先中断正在进行的重定位。
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, _| {
                    this.interrupt_lyrics_follow();
                    window.start_window_move();
                }),
            )
            // 真实滚轮/触控滚动会打断进行中的重定位，保留用户当前位置。
            .on_scroll(cx.listener(|this, _: &gpui::ScrollEvent, _, _| {
                this.interrupt_lyrics_follow();
            }))
            .children(lyric_rows)
            .when(!has_lyrics, |el| {
                el.child(immersive_empty_state(
                    "No lyrics available",
                    "Lyrics for this song aren't available yet.",
                    s,
                ))
            });

        let mut right = div().min_w_0().v_flex();
        right = if narrow {
            // 参考稿 `.immersive-lyrics`：窄窗口在封面下方另起一块，顶部细分割线。
            right
                .w_full()
                .pt(scaled(28.0))
                .pb(scaled(10.0))
                .border_t(scaled(1.0))
                .border_color(m::alpha(0xFFFFFF29))
        } else {
            // 高度跟随布局行（而不是窗口视口），否则会超出覆盖层被裁掉。
            right
                .flex_1()
                .h_full()
                .justify_center()
                .py(scaled(12.0))
                .pl(scaled(10.0))
        };
        let right = right.child(lyrics_list);

        // 外层负责把限宽的内容块水平居中（相当于 HTML `margin: 0 auto`）。
        let mut content = div()
            .w_full()
            .max_w(px(if narrow { 430.0 } else { 1160.0 } * s))
            .flex();
        content = if narrow {
            content
                .flex_col()
                .items_center()
                .justify_start()
                .gap(gap)
                .pt(scaled(18.0))
                .pb(scaled(30.0))
        } else {
            content
                .h_full()
                .items_center()
                .justify_center()
                .gap(gap)
                .pt(scaled(20.0))
                .pb(scaled(34.0))
        };

        let overlay = div()
            .id("immersive-overlay-scroll")
            .absolute()
            .left_0()
            .right_0()
            // 从底部滑入：进度 0 时整体位于父容器下缘之外。用百分比位移
            // 而不是窗口高度，展开完成后正好与根视图同尺寸，圆角才能对齐。
            .top(relative(1.0 - open_progress))
            .h_full()
            .flex()
            .flex_col()
            // 窄窗口内容比视口高时整页可滚动（对齐参考稿 `overflow: auto`）。
            .when(narrow, |el| el.overflow_y_scroll())
            .when(!narrow, |el| el.overflow_hidden())
            // 对齐 HTML `.now-playing-overlay` 的水平内边距；里面的 1160 区块自己居中。
            .px(px(
                (window.viewport_size().width.as_f32() * 0.05).clamp(22.0 * s, 68.0 * s)
            ))
            .bg(super::data::immersive_tint(player.track()))
            .text_color(m::immersive_text())
            // 遮住标题栏/侧边栏/内容/播放条，避免点击穿透到背后。
            .occlude()
            .child(top_bar)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(narrow, |el| el.flex_none())
                    .when(!narrow, |el| el.flex_1().min_h_0())
                    .child(if has_song {
                        content.child(left).child(right).into_any_element()
                    } else {
                        content
                            .h_full()
                            .items_center()
                            .justify_center()
                            .child(immersive_empty_state(
                                "Nothing playing",
                                "Choose a song from your library to start listening.",
                                s,
                            ))
                            .into_any_element()
                    }),
            );
        // 覆盖层也要与窗口圆角一致（对应 HTML 桌面容器的 overflow: hidden）。
        super::window_rounding::round_untiled(overlay, window)
    }
}
