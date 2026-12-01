//! 与参考 HTML 对齐的底部播放条：曲目卡片、进度、播放控制与歌词入口。
//!
//! 视觉 token 全部来自 `metrics`，交互只读取共享状态并向播放控制器发送命令。

use std::time::Duration;

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::{h_flex, transition, Disableable as _, Easing, StyledExt as _, Transition};
use gpui::component::{
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    Icon, Sizable as _,
};
use gpui::prelude::FluentBuilder as _;

use gpui::{
    canvas, div, img, point, relative, AnyElement, Bounds, Context, DispatchPhase, Entity,
    FontWeight, Hitbox, HitboxBehavior, Hsla, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement as _, Path, PathBuilder,
    Pixels, Styled as _, StyledImage as _, WeakEntity, Window,
};
use reyalpcisum_core::library::queue::RepeatMode;
use reyalpcisum_core::player::controller::PlayerControllerCommand;

use super::metrics::sp as px;
use super::motion::motion;
use super::{
    metrics,
    state::{format_duration, NavPage, ProgressState, SharedState},
    window_rounding,
};

/// 音量图标四级：0 静音、1..=33 低、34..=66 中、67..=100 高。
/// 播放条的水杯与沉浸页共用，保证同一个音量在两处显示相同状态。
pub(super) fn volume_icon(volume: u32) -> IconName {
    match volume.min(100) {
        0 => IconName::VolumeX,
        1..=33 => IconName::Volume,
        34..=66 => IconName::Volume1,
        _ => IconName::Volume2,
    }
}

/// `state::format_duration` pads minutes to two digits; the HTML footer shows `1:15`.
pub(super) fn clock(duration: Duration) -> String {
    let padded = format_duration(duration);
    padded
        .strip_prefix('0')
        .filter(|rest| rest.starts_with(':'))
        .unwrap_or(&padded)
        .to_string()
}

/// 播放条进度条与时间：单独 Entity，让 20Hz 进度只重绘这一小块。
/// 父视图只传入布局尺寸，不在自己的 render 里读取进度。
pub(super) struct PlayerProgressView {
    shared: Entity<SharedState>,
    progress: Entity<ProgressState>,
    control_height: f32,
    time_width: f32,
    time_padding: f32,
    time_font_size: f32,
}

impl PlayerProgressView {
    pub(super) fn new(shared: Entity<SharedState>, progress: Entity<ProgressState>) -> Self {
        Self {
            shared,
            progress,
            control_height: 64.0,
            time_width: 34.0,
            time_padding: 0.0,
            time_font_size: 10.0,
        }
    }

    /// 父布局变化时更新尺寸；不需要 notify，因为父视图本来就在重绘。
    pub(super) fn set_metrics(
        &mut self,
        control_height: f32,
        time_width: f32,
        time_padding: f32,
        time_font_size: f32,
    ) {
        self.control_height = control_height;
        self.time_width = time_width;
        self.time_padding = time_padding;
        self.time_font_size = time_font_size;
    }
}

impl gpui::Render for PlayerProgressView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let progress_state = self.progress.read(cx);
        let scrub = self.shared.read(cx).scrub_preview();
        let duration = progress_state.duration();
        let position = progress_state.position();
        let progress = match scrub {
            Some((fraction, _)) => fraction as f64,
            None if duration.is_zero() => 0.0_f64,
            None => (position.as_secs_f64() / duration.as_secs_f64()).clamp(0.0, 1.0),
        };
        let shown_position = scrub.map(|(_, target)| target).unwrap_or(position);

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .child(
                div()
                    .absolute()
                    .right_0()
                    .top_0()
                    .h_full()
                    .w(relative((1.0 - progress) as f32))
                    .rounded_tr(px(15.0))
                    .rounded_br(px(15.0))
                    .when(progress <= 0.0, |el| {
                        el.rounded_tl(px(15.0)).rounded_bl(px(15.0))
                    })
                    .bg(metrics::player_progress_remaining()),
            )
            .child(
                div()
                    .relative()
                    .w(px(self.time_width))
                    .flex_shrink_0()
                    .pl(px(self.time_padding))
                    .text_size(metrics::text_px(self.time_font_size))
                    .text_color(metrics::text())
                    .child(clock(shown_position)),
            )
            .child(
                div()
                    .relative()
                    .ml_auto()
                    .w(px(self.time_width))
                    .flex_shrink_0()
                    .pr(px(self.time_padding))
                    .text_right()
                    .text_size(metrics::text_px(self.time_font_size))
                    .text_color(metrics::surface_raised())
                    .child(clock(duration)),
            )
    }
}

/// 已喜欢状态用的实心爱心；形状与内置的 Heart 图标一致。
/// 播放条与沉浸页共用，避免两处视觉不一致。
pub(super) const FILLED_HEART_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M2 9.5a5.5 5.5 0 0 1 9.591-3.676.56.56 0 0 0 .818 0A5.49 5.49 0 0 1 22 9.5c0 2.29-1.5 4-3 5.5l-5.492 5.313a2 2 0 0 1-3 .019L5 15c-1.5-1.5-3-3.2-3-5.5" fill="currentColor"/></svg>"#;

/// 与 HTML `volumePercentFromPointer` 一致：线性换算，不做边缘吸附。
pub(super) fn volume_percent_from_y(y: f32, top: f32, bottom: f32) -> u32 {
    if bottom <= top {
        return 0;
    }

    (((bottom - y) / (bottom - top)) * 100.0)
        .round()
        .clamp(0.0, 100.0) as u32
}

/// 播放条每个控件用自身 id 读取悬停进度，避免多个按钮共用同一状态。
fn hover_progress(
    _view: &super::AppView,
    key: &str,
    ms: u64,
    window: &mut Window,
    cx: &mut Context<super::AppView>,
) -> f32 {
    let hovered = super::motion::hovered_page(key);
    transition(
        format!("player-hover-{key}"),
        if hovered { 1.0_f32 } else { 0.0 },
        motion(ms),
        window,
        cx,
    )
}

/// 底部播放条的播放模式三态：列表循环 → 单曲循环 → 随机播放。
/// 下一态总是由当前 `PlayerSnapshot` 推导，视图不保存本地副本。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlaybackMode {
    ListLoop,
    SingleLoop,
    Shuffle,
}

impl PlaybackMode {
    /// 随机优先于循环；`RepeatMode::None` 与 `All` 都显示为列表循环。
    fn from_state(shuffle: bool, repeat: RepeatMode) -> Self {
        if shuffle {
            Self::Shuffle
        } else if repeat == RepeatMode::One {
            Self::SingleLoop
        } else {
            Self::ListLoop
        }
    }

    fn next(self) -> Self {
        match self {
            Self::ListLoop => Self::SingleLoop,
            Self::SingleLoop => Self::Shuffle,
            Self::Shuffle => Self::ListLoop,
        }
    }

    /// 切换到该模式需要发送的 `(shuffle, repeat)`；调用方先发 shuffle 再发 repeat。
    fn commands(self) -> (bool, RepeatMode) {
        match self {
            Self::ListLoop => (false, RepeatMode::All),
            Self::SingleLoop => (false, RepeatMode::One),
            Self::Shuffle => (true, RepeatMode::All),
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::ListLoop => IconName::Repeat,
            Self::SingleLoop => IconName::Repeat1,
            Self::Shuffle => IconName::Shuffle,
        }
    }

    /// tooltip 与 accessibility label 共用当前模式名。
    fn label(self) -> String {
        match self {
            Self::ListLoop => t!("player.mode_repeat_all").to_string(),
            Self::SingleLoop => t!("player.mode_repeat_one").to_string(),
            Self::Shuffle => t!("player.mode_shuffle").to_string(),
        }
    }
}

/// ButtonCustomVariant 的 hover 层会覆盖 color，因此两层都写同一个插值结果。
fn hover_variant(
    t: f32,
    bg: Hsla,
    bg_hover: Hsla,
    fg: Hsla,
    fg_hover: Hsla,
    active: Hsla,
    cx: &mut Context<super::AppView>,
) -> ButtonCustomVariant {
    let bg = metrics::mix(bg, bg_hover, t);
    ButtonCustomVariant::new(cx)
        .color(bg)
        .hover(bg)
        .foreground(metrics::mix(fg, fg_hover, t))
        .active(active)
}

impl super::AppView {
    pub(super) fn update_volume(&self, volume: u32, cx: &mut Context<Self>) {
        let volume = volume.min(100);
        // 拖拽时按 1% 粒度去重，避免指针水平移动时重复发送命令/重绘。
        if self.shared.read(cx).volume_dragging() && self.shared.read(cx).display_volume() == volume
        {
            return;
        }
        self.shared.update(cx, |shared, cx| {
            shared.set_display_volume(volume);
            cx.notify();
        });
        self.send_command(PlayerControllerCommand::SetVolume { volume });
    }

    /// 结束音量拖拽；允许在 `&self` 的监听器里统一收尾。
    pub(super) fn end_volume_drag(&self, cx: &mut Context<Self>) {
        self.shared.update(cx, |shared, cx| {
            shared.set_volume_dragging(false);
            cx.notify();
        });
    }

    /// 进度条按下/拖动：只更新预览，不改播放位置。
    pub(super) fn update_scrub(&self, fraction: f32, cx: &mut Context<Self>) {
        let duration = self.progress.read(cx).duration();
        if duration.is_zero() {
            return;
        }
        let fraction = fraction.clamp(0.0, 1.0);
        self.shared.update(cx, |shared, cx| {
            shared.set_scrub_preview(Some((fraction, duration.mul_f32(fraction))));
            shared.set_scrub_dragging(true);
            cx.notify();
        });
        if reyalpcisum_desktop_lyrics::enabled() {
            self.host.wake_osd();
        }
    }

    /// 松手：只在这里真正 seek，拖动过程不发命令。
    pub(super) fn finish_scrub(&self, cx: &mut Context<Self>) {
        let target = {
            let shared = self.shared.read(cx);
            if !shared.scrub_dragging() {
                return;
            }
            shared.scrub_preview().map(|(_, target)| target)
        };
        self.shared.update(cx, |shared, cx| {
            shared.set_scrub_dragging(false);
            cx.notify();
        });
        if let Some(position) = target {
            self.send_command(PlayerControllerCommand::Seek { position });
        }
    }

    pub(super) fn render_player_bar(
        &self,
        layout: &metrics::Layout,
        immersive: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let player = self.shared.read(cx).player().clone();
        let has_track = player.track().is_some();
        let playing = has_track && player.state().is_playing();
        let favorite = has_track && self.shared.read(cx).favorite();
        let shuffle = player.shuffle();
        let repeat = player.repeat();
        let volume = self.shared.read(cx).display_volume();
        let volume_expanded = self.shared.read(cx).volume_expanded();

        // 与参考 HTML 一致：水位 240ms、杯子升降 380ms，统一 cubic-bezier(.25,.1,.25,1)。
        let volume_ratio = volume.min(100) as f32 / 100.0;
        let volume_dragging = self.shared.read(cx).volume_dragging();
        let cup_ease = Easing::CubicBezier {
            x1: 0.25,
            y1: 0.1,
            x2: 0.25,
            y2: 1.0,
        };
        let cup_expansion = transition(
            ("player-volume", "expansion"),
            if volume_expanded { 1.0_f32 } else { 0.0 },
            Transition::new(Duration::from_millis(380)).easing(cup_ease.clone()),
            window,
            cx,
        );
        // 拖拽时直接跟手；静止时才让水位做缓动，避免松手后回跳。
        let level_motion = if volume_dragging {
            Transition::new(Duration::ZERO)
        } else {
            Transition::new(Duration::from_millis(240)).easing(cup_ease)
        };
        let fill_ratio = transition(
            ("player-volume", "level"),
            volume_ratio,
            level_motion,
            window,
            cx,
        );

        // 进度条与时间由 PlayerProgressView 独立渲染，
        // 20Hz 进度不会让这里连同标题栏、侧栏和当前页面一起重建。

        let title = player
            .track()
            .map(|track| track.title().to_string())
            .unwrap_or_else(|| t!("player.nothing_playing").to_string());
        let artist = player
            .track()
            .map(|track| track.artist().to_string())
            .unwrap_or_else(|| t!("player.start_hint").to_string());
        let monogram = player
            .track()
            .and_then(|track| track.title().chars().next())
            .unwrap_or('?')
            .to_string();
        let player_width = layout.viewport_width;
        let icon_width = if player_width <= 650.0 { 52.2 } else { 57.6 };
        // 三个区域等分播放条剩余空间，进度条只保留最小可读宽度。
        let progress_min_width = if player_width <= 650.0 {
            68.0
        } else if player_width <= 900.0 {
            80.0
        } else {
            140.0
        };
        // 开关按钮宽高比固定 0.9 : 1（58 × 64，紧凑模式 52.2 × 58）。
        let lyrics_switch_width = icon_width;
        let compact_player = player_width <= 650.0;
        let artwork_width = if compact_player { 42.0 } else { 49.0 };
        let artwork_height = if compact_player { 48.0 } else { 49.0 };

        let artwork: AnyElement = match player
            .track()
            .and_then(|track| track.art_url().map(|url| (track.id(), url.to_string())))
        {
            Some((id, url)) => img(crate::app::image_url::row(url))
                .image_cache(&self.images)
                .id(("player-artwork", id))
                .w(px(artwork_width))
                .h(px(artwork_height))
                .rounded(px(10.0))
                .object_fit(ObjectFit::Cover)
                .with_fallback(move || {
                    div()
                        .w(px(artwork_width))
                        .h(px(artwork_height))
                        .rounded(px(10.0))
                        .bg(metrics::dark_surface())
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(metrics::text_px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(metrics::surface_raised())
                        .child(monogram.clone())
                        .into_any_element()
                })
                .into_any_element(),
            // 有歌曲但没有封面时退回首字母；完全没有歌曲时用中性音符占位。
            None if has_track => div()
                .w(px(artwork_width))
                .h(px(artwork_height))
                .rounded(px(10.0))
                .bg(metrics::dark_surface())
                .flex()
                .items_center()
                .justify_center()
                .text_size(metrics::text_px(12.0))
                .font_weight(FontWeight::BOLD)
                .text_color(metrics::surface_raised())
                .child(monogram)
                .into_any_element(),
            None => div()
                .w(px(artwork_width))
                .h(px(artwork_height))
                .rounded(px(10.0))
                .bg(metrics::dark_surface())
                .flex()
                .items_center()
                .justify_center()
                .child(
                    Icon::new(IconName::Music2)
                        .with_size(px(18.0))
                        .text_color(metrics::muted()),
                )
                .into_any_element(),
        };

        // 参考稿：transport 组 180ms，其余 player-button / expand 260ms，
        // 收藏当前歌曲 220ms；每个按钮按自己的 id 读取独立悬停进度。
        let transparent = metrics::alpha(0x00000000);
        let prev_t = hover_progress(self, "player-previous", 180, window, cx);
        let play_t = hover_progress(self, "player-play", 180, window, cx);
        let next_t = hover_progress(self, "player-next", 180, window, cx);
        let play_mode_t = hover_progress(self, "player-play-mode", 260, window, cx);
        let volume_t = hover_progress(self, "player-volume", 260, window, cx);
        let queue_t = hover_progress(self, "player-queue", 260, window, cx);
        let desktop_lyrics_t = hover_progress(self, "player-desktop-lyrics", 260, window, cx);
        let desktop_lyrics_active = self.shared.read(cx).osd_enabled();
        let expand_t = hover_progress(self, "player-expand", 260, window, cx);
        let favorite_t = hover_progress(self, "player-favorite", 220, window, cx);
        let playback_mode = PlaybackMode::from_state(shuffle, repeat);
        let play_mode_label = playback_mode.label();
        let favorite_base_fg = if favorite {
            metrics::blue()
        } else {
            metrics::muted()
        };
        let favorite_fg = metrics::mix(favorite_base_fg, metrics::blue(), favorite_t);
        let favorite_icon = if favorite {
            Icon::new(IconName::Heart).data(FILLED_HEART_SVG)
        } else {
            Icon::new(IconName::Heart)
        };

        let bar_height = if compact_player { 76.0 } else { 84.0 };
        let control_height = if compact_player { 58.0 } else { 64.0 };
        // 参考 HTML：音量图标圆心距按钮底部 32px——收起时居中，展开时贴近杯底。
        let icon_size = 16.0;
        let icon_bottom = (control_height - icon_size) / 2.0;
        let cup_height = control_height + (180.0 - control_height) * cup_expansion;
        let cup_offset = -116.0 * cup_expansion;
        let cup_radius = 15.0 + cup_expansion;
        let empty_height = (cup_height * (1.0 - fill_ratio)).max(0.0);
        let fill_height = (cup_height - empty_height).max(0.0);
        let icon_top = cup_height - icon_bottom - icon_size;
        // 上一首 / 播放 / 下一首是一个整体，宽度按 1 : 2 : 1 分配。
        let transport_side_width = if player_width <= 650.0 { 24.0 } else { 36.0 };
        let transport_play_width = transport_side_width * 2.0;
        let transport_surface = |width: f32, background: Hsla, button: Button| -> AnyElement {
            div()
                .w(px(width))
                .h(px(control_height))
                .rounded(px(15.0))
                .bg(background)
                .child(button)
                .into_any_element()
        };
        let now_playing_height = if compact_player { 62.0 } else { 64.0 };
        let now_playing_min_width = if compact_player {
            48.0
        } else if player_width <= 1120.0 {
            145.0
        } else {
            190.0
        };
        let time_width = if compact_player {
            39.0
        } else if player_width <= 900.0 {
            47.0
        } else {
            59.0
        };
        let time_padding = if compact_player {
            7.0
        } else if player_width <= 900.0 {
            9.0
        } else {
            13.0
        };
        let time_font_size = if compact_player { 9.0 } else { 10.0 };
        self.player_progress.update(cx, |view, _| {
            view.set_metrics(control_height, time_width, time_padding, time_font_size);
        });

        div()
            .w_full()
            .h(px(bar_height))
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(if compact_player { 7.0 } else { 8.0 }))
            .px(px(if compact_player { 6.0 } else { 10.0 }))
            .py(px(if compact_player { 6.0 } else { 9.0 }))
            .bg(metrics::player_surface())
            // 沉浸页完全展开时整体透明：避免覆盖层圆角的抗锯齿叠在浅色播放条上。
            .when(immersive, |el| el.opacity(0.0))
            // gpui-pre 在子元素之后绘制父级边框，音量杯放大后会被顶边横线穿过；
            // 保留 1px 边框占位，但改为透明，再用首个子元素画这条细线。
            .border_t_1()
            .border_color(metrics::alpha(0x00000000))
            .when(!layout.fullscreen, |el| {
                el.rounded_bl(window_rounding::radius())
                    .rounded_br(window_rounding::radius())
            })
            .text_color(metrics::text())
            // 播放条浮在内容之上：遮挡背后列表行的点击。
            .occlude()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(1.0))
                    .bg(metrics::border_black()),
            )
            // Now playing
            .child(
                div()
                    .flex_1()
                    .min_w(px(now_playing_min_width))
                    .h(px(now_playing_height))
                    .flex()
                    .items_center()
                    .pl(px(if compact_player { 6.0 } else { 7.0 }))
                    .pr(px(if compact_player { 6.0 } else { 9.0 }))
                    .py(px(if compact_player { 6.0 } else { 7.0 }))
                    .rounded(px(15.0))
                    .bg(metrics::surface_control())
                    .hover(|style| style.bg(metrics::surface_hover()))
                    .child(artwork)
                    .when(!compact_player, |now_playing| {
                        now_playing
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .pl(px(11.0))
                                    .v_flex()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(metrics::text_px(12.0))
                                            .font_weight(FontWeight(670.0))
                                            .text_color(metrics::text())
                                            .child(title),
                                    )
                                    .child(
                                        div()
                                            .mt(px(4.0))
                                            .truncate()
                                            .text_size(metrics::text_px(10.0))
                                            .text_color(metrics::muted())
                                            .child(artist),
                                    ),
                            )
                            .child(
                                Button::new("player-favorite")
                                    .custom(hover_variant(
                                        favorite_t,
                                        metrics::surface_control(),
                                        metrics::surface_hover(),
                                        favorite_base_fg,
                                        metrics::blue(),
                                        metrics::active_black(),
                                        cx,
                                    ))
                                    .icon(favorite_icon.with_size(px(15.0)).text_color(favorite_fg))
                                    .tooltip(if !has_track {
                                        t!("player.no_track_to_like")
                                    } else if favorite {
                                        t!("player.remove_liked")
                                    } else {
                                        t!("player.add_liked")
                                    })
                                    .accessibility_label(if has_track {
                                        t!("player.add_liked")
                                    } else {
                                        t!("player.no_track_to_like")
                                    })
                                    .disabled(!has_track)
                                    .with_size(px(20.0))
                                    .w(px(29.0))
                                    .h(px(29.0))
                                    .min_w(px(29.0))
                                    .p(px(0.0))
                                    .rounded(px(8.0))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.toggle_like(cx);
                                    })),
                            )
                    }),
            )
            // The light base is played; the dark overlay is the remaining track.
            .child(
                div()
                    .id("player-progress")
                    .relative()
                    .flex_basis(relative(0.0))
                    .flex_grow(2.0)
                    .flex_shrink(1.0)
                    .min_w(px(progress_min_width))
                    .h(px(control_height))
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .rounded(px(15.0))
                    .bg(metrics::surface_control())
                    .when(has_track, |el| {
                        el.hover(|style| style.bg(metrics::surface_hover()))
                    })
                    // 进度填充与时间交给独立 Entity；父视图不读取 ProgressState。
                    .child(self.player_progress.clone())
                    // 没有歌曲时不注册进度拖动热区，只显示空进度。
                    .when(has_track, |el| {
                        let view = cx.entity();
                        el.child(
                            canvas(
                                move |bounds, window, _| {
                                    window.insert_hitbox(bounds, HitboxBehavior::Normal)
                                },
                                move |_, hitbox, window, _| {
                                    // 沉浸页展开时播放条是透明的，不注册拖动监听：
                                    // 否则会和沉浸页的进度条抢同一次拖拽。
                                    if !immersive {
                                        register_scrub_pointer(window, &view.downgrade(), &hitbox);
                                    }
                                },
                            )
                            .absolute()
                            .inset_0(),
                        )
                    }),
            )
            .child(
                div()
                    .h(px(control_height))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(1.0))
                    .px(px(4.0))
                    .rounded(px(15.0))
                    .bg(metrics::surface_control())
                    .child(
                        Button::new("player-previous")
                            .custom(hover_variant(
                                prev_t,
                                transparent,
                                metrics::surface_hover(),
                                metrics::player_control(),
                                metrics::text(),
                                metrics::active_black(),
                                cx,
                            ))
                            .icon(Icon::new(IconName::SkipBack).with_size(px(16.0)))
                            .tooltip(t!("player.previous"))
                            .accessibility_label(t!("player.previous"))
                            .w(px(transport_side_width))
                            .h(px(control_height))
                            .min_w(px(transport_side_width))
                            .p(px(0.0))
                            .on_click(cx.listener(move |this, _, _, _| {
                                if has_track {
                                    this.send_command(PlayerControllerCommand::Previous);
                                }
                            })),
                    )
                    .child(
                        Button::new("player-play")
                            .custom(hover_variant(
                                play_t,
                                transparent,
                                metrics::surface_hover(),
                                metrics::text(),
                                metrics::text(),
                                metrics::active_black(),
                                cx,
                            ))
                            .icon(
                                Icon::new(if playing {
                                    IconName::Pause
                                } else {
                                    IconName::Play
                                })
                                .with_size(px(18.0)),
                            )
                            .tooltip(if playing {
                                t!("player.pause")
                            } else {
                                t!("player.play")
                            })
                            .accessibility_label(if playing {
                                t!("player.pause")
                            } else {
                                t!("player.play")
                            })
                            .with_size(px(24.0))
                            .w(px(transport_play_width))
                            .h(px(control_height))
                            .min_w(px(transport_play_width))
                            .p(px(0.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if has_track {
                                    this.toggle_playback(cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("player-next")
                            .custom(hover_variant(
                                next_t,
                                transparent,
                                metrics::surface_hover(),
                                metrics::player_control(),
                                metrics::text(),
                                metrics::active_black(),
                                cx,
                            ))
                            .icon(Icon::new(IconName::SkipForward).with_size(px(16.0)))
                            .tooltip(t!("player.next"))
                            .accessibility_label(t!("player.next"))
                            .w(px(transport_side_width))
                            .h(px(control_height))
                            .min_w(px(transport_side_width))
                            .p(px(0.0))
                            .on_click(cx.listener(move |this, _, _, _| {
                                if has_track {
                                    this.send_command(PlayerControllerCommand::Next);
                                }
                            })),
                    ),
            )
            .child(transport_surface(
                icon_width,
                metrics::surface_control(),
                Button::new("player-play-mode")
                    .custom(hover_variant(
                        play_mode_t,
                        transparent,
                        metrics::player_surface_hover(),
                        metrics::player_control(),
                        metrics::text(),
                        metrics::active_black(),
                        cx,
                    ))
                    .icon(Icon::new(playback_mode.icon()).with_size(px(16.0)))
                    .tooltip(play_mode_label.clone())
                    .accessibility_label(play_mode_label)
                    .w(px(icon_width))
                    .h(px(control_height))
                    .min_w(px(icon_width))
                    .p(px(0.0))
                    .rounded(px(15.0))
                    .on_click(cx.listener(move |this, _, _, _| {
                        // 顺序固定：先同步 shuffle，再同步 repeat，避免中间态被外部观察。
                        let (shuffle, repeat) = playback_mode.next().commands();
                        this.send_command(PlayerControllerCommand::SetShuffle { enabled: shuffle });
                        this.send_command(PlayerControllerCommand::SetRepeat { mode: repeat });
                    })),
            ))
            .child(transport_surface(
                lyrics_switch_width,
                if desktop_lyrics_active {
                    metrics::blue_soft()
                } else {
                    metrics::surface_control()
                },
                Button::new("player-desktop-lyrics")
                    .custom(hover_variant(
                        desktop_lyrics_t,
                        transparent,
                        metrics::surface_hover(),
                        if desktop_lyrics_active {
                            metrics::blue()
                        } else {
                            metrics::player_control()
                        },
                        metrics::blue(),
                        metrics::mix(
                            if desktop_lyrics_active {
                                metrics::blue()
                            } else {
                                metrics::player_control()
                            },
                            metrics::active_black(),
                            0.92,
                        ),
                        cx,
                    ))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight(600.0))
                            .text_color(if desktop_lyrics_active {
                                metrics::blue()
                            } else {
                                metrics::player_control()
                            })
                            .child("词"),
                    )
                    .tooltip(if desktop_lyrics_active {
                        t!("player.lyrics_off")
                    } else {
                        t!("player.lyrics_on")
                    })
                    .accessibility_label(if desktop_lyrics_active {
                        t!("player.lyrics_off")
                    } else {
                        t!("player.lyrics_on")
                    })
                    .w(px(lyrics_switch_width))
                    .h(px(control_height))
                    .min_w(px(lyrics_switch_width))
                    .p(px(0.0))
                    .rounded(px(15.0))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.host.toggle_desktop_lyrics(cx);
                    })),
            ))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .ml_auto()
                    .items_center()
                    .gap(px(8.0))
                    .when(!compact_player, |right| {
                        let pointer_view = cx.entity();
                        right.child(
                            Button::new("player-volume")
                                .custom(hover_variant(
                                    volume_t,
                                    transparent,
                                    transparent,
                                    metrics::player_control(),
                                    metrics::player_control(),
                                    transparent,
                                    cx,
                                ))
                                .child(
                                    div()
                                        .relative()
                                        .w_full()
                                        .h_full()
                                        // 杯壁与水位由 canvas 按同一个圆角形状切分绘制：
                                        // 两段各自的外轮廓只被抗锯齿裁剪一次，不会叠出暗边。
                                        .child(
                                            canvas(
                                                move |bounds, window, _| {
                                                    window.insert_hitbox(
                                                        bounds,
                                                        HitboxBehavior::Normal,
                                                    )
                                                },
                                                move |bounds, hitbox, window, _| {
                                                    paint_volume_cup(
                                                        window, bounds, fill_ratio, cup_radius,
                                                    );
                                                    // 沉浸页展开时播放条是透明的，不注册指针监听：
                                                    // 否则会和沉浸页的音量条抢同一次拖拽。
                                                    if !immersive {
                                                        register_volume_pointer(
                                                            window,
                                                            &pointer_view,
                                                            &hitbox,
                                                        );
                                                    }
                                                },
                                            )
                                            .absolute()
                                            .inset_0(),
                                        )
                                        .child(
                                            // 水位以下：浅色水面上的图标用深色描绘。
                                            div()
                                                .absolute()
                                                .left_0()
                                                .right_0()
                                                .bottom_0()
                                                .h(px(fill_height))
                                                .overflow_hidden()
                                                .child(
                                                    div()
                                                        .absolute()
                                                        .left_0()
                                                        .right_0()
                                                        .bottom(px(icon_bottom))
                                                        .flex()
                                                        .justify_center()
                                                        .child(
                                                            Icon::new(volume_icon(volume))
                                                                .with_size(px(icon_size))
                                                                .text_color(
                                                                    metrics::player_control(),
                                                                ),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            // 水位以上：深色杯壁上的图标用白色描绘。
                                            div()
                                                .absolute()
                                                .left_0()
                                                .right_0()
                                                .top_0()
                                                .h(px(empty_height))
                                                .overflow_hidden()
                                                .child(
                                                    div()
                                                        .absolute()
                                                        .left_0()
                                                        .right_0()
                                                        .top(px(icon_top))
                                                        .flex()
                                                        .justify_center()
                                                        .child(
                                                            Icon::new(volume_icon(volume))
                                                                .with_size(px(icon_size))
                                                                .text_color(metrics::cover_white()),
                                                        ),
                                                ),
                                        ),
                                )
                                // 展开后不再显示 "Volume" 文本提示，避免遮挡长杯体。
                                .when(!volume_expanded, |button| {
                                    button.tooltip(t!("player.volume", volume = volume))
                                })
                                .accessibility_label(t!("player.volume", volume = volume))
                                .w(px(icon_width))
                                .h(px(cup_height))
                                .min_w(px(icon_width))
                                .mt(px(cup_offset))
                                .p(px(0.0))
                                .rounded(px(cup_radius))
                                // 展开后杯体高出播放条，需要自己遮挡背景内容。
                                .occlude()
                                .on_mouse_down_out(cx.listener(
                                    move |this, _: &gpui::MouseDownEvent, _, cx| {
                                        if !this.shared.read(cx).volume_expanded() {
                                            return;
                                        }
                                        this.shared.update(cx, |shared, cx| {
                                            shared.set_volume_expanded(false);
                                            cx.notify();
                                        });
                                    },
                                ))
                                .on_key_down(cx.listener(
                                    move |this, event: &gpui::KeyDownEvent, _, cx| {
                                        let step = if event.keystroke.modifiers.shift {
                                            10
                                        } else {
                                            2
                                        };
                                        match event.keystroke.key.as_str() {
                                            "enter" | "space" => {
                                                cx.stop_propagation();
                                                let expanded =
                                                    this.shared.read(cx).volume_expanded();
                                                this.shared.update(cx, |shared, cx| {
                                                    shared.set_volume_expanded(!expanded);
                                                    cx.notify();
                                                });
                                            }
                                            "up" | "right" => {
                                                cx.stop_propagation();
                                                this.update_volume(
                                                    volume.saturating_add(step).min(100),
                                                    cx,
                                                );
                                            }
                                            "down" | "left" => {
                                                cx.stop_propagation();
                                                this.update_volume(volume.saturating_sub(step), cx);
                                            }
                                            "home" => {
                                                cx.stop_propagation();
                                                this.update_volume(0, cx);
                                            }
                                            "end" => {
                                                cx.stop_propagation();
                                                this.update_volume(100, cx);
                                            }
                                            _ => {}
                                        }
                                    },
                                ))
                                .into_any_element(),
                        )
                    })
                    .when(player_width > 900.0, |right| {
                        right.child(transport_surface(
                            icon_width,
                            metrics::surface_control(),
                            Button::new("player-queue")
                                .custom(hover_variant(
                                    queue_t,
                                    transparent,
                                    metrics::surface_hover(),
                                    metrics::player_control(),
                                    metrics::text(),
                                    metrics::active_black(),
                                    cx,
                                ))
                                .icon(Icon::new(IconName::ListMusic).with_size(px(16.0)))
                                .tooltip(t!("player.queue"))
                                .accessibility_label(t!("player.queue"))
                                .w(px(icon_width))
                                .h(px(control_height))
                                .min_w(px(icon_width))
                                .p(px(0.0))
                                .rounded(px(15.0))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.go_to_view(NavPage::Queue, None, cx);
                                })),
                        ))
                    })
                    .child(transport_surface(
                        icon_width,
                        metrics::surface_control(),
                        Button::new("player-expand")
                            .custom(hover_variant(
                                expand_t,
                                transparent,
                                metrics::surface_hover(),
                                metrics::player_control(),
                                metrics::text(),
                                metrics::active_black(),
                                cx,
                            ))
                            .icon(Icon::new(IconName::ChevronUp).with_size(px(16.0)))
                            .tooltip(t!("player.expand"))
                            .accessibility_label(t!("player.expand"))
                            .w(px(icon_width))
                            .h(px(control_height))
                            .min_w(px(icon_width))
                            .p(px(0.0))
                            .rounded(px(15.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.shared.update(cx, |shared, cx| {
                                    shared.set_show_lyrics(true);
                                    cx.notify();
                                });
                            })),
                    )),
            )
    }
}

/// 圆角矩形填充路径，用于杯壁与满杯时的水面。
///
/// `bounds` 与 `radius` 都是实际像素（已含窗口缩放），所以这里直接用 gpui 的
/// 原始 `px`，不能再用模块级的缩放别名（否则坐标会被二次放大）。
fn rounded_rect_path(bounds: Bounds<Pixels>, radius: f32) -> Path<Pixels> {
    let px = gpui::px;
    let left = bounds.left().as_f32();
    let top = bounds.top().as_f32();
    let right = bounds.right().as_f32();
    let bottom = bounds.bottom().as_f32();
    let corner = point(px(radius), px(radius));

    let mut path = PathBuilder::fill();
    path.move_to(point(px(left + radius), px(top)));
    path.line_to(point(px(right - radius), px(top)));
    path.arc_to(
        corner,
        px(0.0),
        false,
        true,
        point(px(right), px(top + radius)),
    );
    path.line_to(point(px(right), px(bottom - radius)));
    path.arc_to(
        corner,
        px(0.0),
        false,
        true,
        point(px(right - radius), px(bottom)),
    );
    path.line_to(point(px(left + radius), px(bottom)));
    path.arc_to(
        corner,
        px(0.0),
        false,
        true,
        point(px(left), px(bottom - radius)),
    );
    path.line_to(point(px(left), px(top + radius)));
    path.arc_to(
        corner,
        px(0.0),
        false,
        true,
        point(px(left + radius), px(top)),
    );
    path.close();
    path.build().expect("volume cup path is valid")
}

/// 水线处的水平内缩量，以及水线是否落在上方 / 下方圆角区内。
/// 直边段两个圆弧求出的内缩量都等于半径，取较小值即可。
fn cup_water_edges(top: f32, bottom: f32, water_top: f32, radius: f32) -> (f32, bool, bool) {
    let top_dy = (top + radius - water_top).clamp(0.0, radius);
    let bottom_dy = (water_top - (bottom - radius)).clamp(0.0, radius);
    let top_dx = (radius * radius - top_dy * top_dy).max(0.0).sqrt();
    let bottom_dx = (radius * radius - bottom_dy * bottom_dy).max(0.0).sqrt();
    (top_dx.min(bottom_dx), top_dy > 0.0, bottom_dy > 0.0)
}

/// 水位以下的部分：顶边平直，底角沿用杯子圆角。
/// 水线落在上方或下方圆弧区时，顶边的两端按圆弧交点内缩。
fn cup_water_path(bounds: Bounds<Pixels>, water_top: Pixels, radius: f32) -> Option<Path<Pixels>> {
    let px = gpui::px;
    // 入参半径是参考稿单位，先换算成实际像素。
    let radius = metrics::scaled(radius);
    let left = bounds.left().as_f32();
    let top = bounds.top().as_f32();
    let right = bounds.right().as_f32();
    let bottom = bounds.bottom().as_f32();
    let water_top = water_top.as_f32().clamp(top, bottom);

    if water_top <= top {
        return Some(rounded_rect_path(bounds, radius));
    }
    if water_top >= bottom {
        return None;
    }

    let (dx, top_arcs, bottom_arcs) = cup_water_edges(top, bottom, water_top, radius);
    let x_left = left + radius - dx;
    let x_right = right - radius + dx;
    let corner = point(px(radius), px(radius));

    let mut path = PathBuilder::fill();
    path.move_to(point(px(x_left), px(water_top)));
    path.line_to(point(px(x_right), px(water_top)));
    if top_arcs {
        // 补完右上圆弧，再沿右边向下。
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(right), px(top + radius)),
        );
    }
    if !bottom_arcs {
        path.line_to(point(px(right), px(bottom - radius)));
    }
    path.arc_to(
        corner,
        px(0.0),
        false,
        true,
        point(px(right - radius), px(bottom)),
    );
    path.line_to(point(px(left + radius), px(bottom)));
    if bottom_arcs {
        // 水线在下方圆弧内：左边界直接沿左下圆弧回到水线。
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(x_left), px(water_top)),
        );
    } else {
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(left), px(bottom - radius)),
        );
        path.line_to(point(px(left), px(top + radius)));
        if top_arcs {
            path.arc_to(
                corner,
                px(0.0),
                false,
                true,
                point(px(x_left), px(water_top)),
            );
        }
    }
    path.close();
    Some(path.build().expect("volume water path is valid"))
}

/// 水位以上的部分：底边就是水线，顶角沿用杯子圆角。
fn cup_air_path(bounds: Bounds<Pixels>, water_top: Pixels, radius: f32) -> Option<Path<Pixels>> {
    let px = gpui::px;
    let radius = metrics::scaled(radius);
    let left = bounds.left().as_f32();
    let top = bounds.top().as_f32();
    let right = bounds.right().as_f32();
    let bottom = bounds.bottom().as_f32();
    let water_top = water_top.as_f32().clamp(top, bottom);

    if water_top <= top {
        return None;
    }
    if water_top >= bottom {
        return Some(rounded_rect_path(bounds, radius));
    }

    let (dx, top_arcs, bottom_arcs) = cup_water_edges(top, bottom, water_top, radius);
    let x_left = left + radius - dx;
    let x_right = right - radius + dx;
    let corner = point(px(radius), px(radius));

    let mut path = PathBuilder::fill();
    path.move_to(point(px(left + radius), px(top)));
    path.line_to(point(px(right - radius), px(top)));
    if top_arcs {
        // 水线在上方圆弧内：右上圆弧只画到水线为止。
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(x_right), px(water_top)),
        );
        path.line_to(point(px(x_left), px(water_top)));
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(left + radius), px(top)),
        );
    } else {
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(right), px(top + radius)),
        );
        if bottom_arcs {
            // 水线在下方圆弧内：右下圆弧一直画到水线。
            path.line_to(point(px(right), px(bottom - radius)));
            path.arc_to(
                corner,
                px(0.0),
                false,
                true,
                point(px(x_right), px(water_top)),
            );
        } else {
            path.line_to(point(px(right), px(water_top)));
        }
        path.line_to(point(px(x_left), px(water_top)));
        if bottom_arcs {
            // 左下圆弧逆着外轮廓方向向上回到左边（顺时针遍历）。
            path.arc_to(
                corner,
                px(0.0),
                false,
                true,
                point(px(left), px(bottom - radius)),
            );
        }
        path.line_to(point(px(left), px(top + radius)));
        path.arc_to(
            corner,
            px(0.0),
            false,
            true,
            point(px(left + radius), px(top)),
        );
    }
    path.close();
    Some(path.build().expect("volume air path is valid"))
}

/// 先画水面再画杯壁：两段各自的圆角边只被抗锯齿裁剪一次，
/// 不会像两层色块叠放那样在杯角/水线处叠出暗边。
fn paint_volume_cup(window: &mut Window, bounds: Bounds<Pixels>, fill_ratio: f32, radius: f32) {
    let water_top = bounds.top() + bounds.size.height * (1.0 - fill_ratio.clamp(0.0, 1.0));
    if let Some(water) = cup_water_path(bounds, water_top, radius) {
        window.paint_path(water, metrics::surface_control());
    }
    if let Some(air) = cup_air_path(bounds, water_top, radius) {
        window.paint_path(air, metrics::volume_empty());
    }
}

/// 与 HTML 的 `setPointerCapture` 等价：按下时开始拖拽，之后窗口里任何位置的
/// move/up 都继续作用于水位轨道，因此不需要额外覆盖整窗的捕获层。
/// 进度条拖动：按下开始预览，窗口内任意位置的 move 继续跟手，松手时才 seek。
pub(super) fn register_scrub_pointer(
    window: &mut Window,
    view: &WeakEntity<super::AppView>,
    hitbox: &Hitbox,
) {
    let left = hitbox.bounds.left().as_f32();
    let width = hitbox.bounds.size.width.as_f32().max(1.0);
    let fraction_at = move |x: f32| ((x - left) / width).clamp(0.0, 1.0);

    let down_hitbox = hitbox.clone();
    let down_view = view.clone();
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble
            || event.button != MouseButton::Left
            || !down_hitbox.is_hovered(window)
        {
            return;
        }
        let fraction = fraction_at(event.position.x.as_f32());
        let _ = down_view.update(cx, |this, cx| this.update_scrub(fraction, cx));
        cx.stop_propagation();
    });

    let move_view = view.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        let dragging = move_view
            .read_with(cx, |this, app| this.shared.read(app).scrub_dragging())
            .unwrap_or(false);
        if phase != DispatchPhase::Bubble || !dragging {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            let _ = move_view.update(cx, |this, cx| this.finish_scrub(cx));
            return;
        }
        let fraction = fraction_at(event.position.x.as_f32());
        let _ = move_view.update(cx, |this, cx| this.update_scrub(fraction, cx));
    });

    let up_view = view.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        let dragging = up_view
            .read_with(cx, |this, app| this.shared.read(app).scrub_dragging())
            .unwrap_or(false);
        if phase != DispatchPhase::Bubble || event.button != MouseButton::Left || !dragging {
            return;
        }
        let fraction = fraction_at(event.position.x.as_f32());
        let _ = up_view.update(cx, |this, cx| {
            this.update_scrub(fraction, cx);
            this.finish_scrub(cx);
        });
    });
}

fn register_volume_pointer(window: &mut Window, view: &Entity<super::AppView>, hitbox: &Hitbox) {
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

        let expanded = down_view.read(cx).shared.read(cx).volume_expanded();
        if !expanded {
            down_view.update(cx, |this, cx| {
                this.shared.update(cx, |shared, cx| {
                    shared.set_volume_expanded(true);
                    cx.notify();
                });
            });
            cx.stop_propagation();
            return;
        }

        // 参考 HTML：展开后底部 34px 是收起热区。
        if event.position.y.as_f32() >= bottom - metrics::scaled(34.0) {
            down_view.update(cx, |this, cx| {
                this.shared.update(cx, |shared, cx| {
                    shared.set_volume_expanded(false);
                    cx.notify();
                });
            });
            cx.stop_propagation();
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

#[cfg(test)]
mod tests {
    use gpui::assets::IconName;
    use gpui::{point, px, size, Bounds};

    use reyalpcisum_core::library::queue::RepeatMode;

    use super::{
        cup_air_path, cup_water_edges, cup_water_path, volume_icon, volume_percent_from_y,
        PlaybackMode,
    };

    #[test]
    fn volume_icon_reflects_the_level() {
        assert!(matches!(volume_icon(0), IconName::VolumeX));
        assert!(matches!(volume_icon(1), IconName::Volume));
        assert!(matches!(volume_icon(33), IconName::Volume));
        assert!(matches!(volume_icon(34), IconName::Volume1));
        assert!(matches!(volume_icon(66), IconName::Volume1));
        assert!(matches!(volume_icon(67), IconName::Volume2));
        assert!(matches!(volume_icon(100), IconName::Volume2));
        assert!(matches!(volume_icon(120), IconName::Volume2));
    }

    #[test]
    fn playback_mode_prefers_shuffle_over_repeat() {
        assert_eq!(
            PlaybackMode::from_state(true, RepeatMode::None),
            PlaybackMode::Shuffle
        );
        assert_eq!(
            PlaybackMode::from_state(true, RepeatMode::All),
            PlaybackMode::Shuffle
        );
        assert_eq!(
            PlaybackMode::from_state(true, RepeatMode::One),
            PlaybackMode::Shuffle
        );
        assert_eq!(
            PlaybackMode::from_state(false, RepeatMode::One),
            PlaybackMode::SingleLoop
        );
        assert_eq!(
            PlaybackMode::from_state(false, RepeatMode::All),
            PlaybackMode::ListLoop
        );
        assert_eq!(
            PlaybackMode::from_state(false, RepeatMode::None),
            PlaybackMode::ListLoop
        );
    }

    #[test]
    fn playback_mode_cycles_list_single_shuffle() {
        let mut mode = PlaybackMode::ListLoop;
        for expected in [
            PlaybackMode::SingleLoop,
            PlaybackMode::Shuffle,
            PlaybackMode::ListLoop,
        ] {
            mode = mode.next();
            assert_eq!(mode, expected);
        }
    }

    #[test]
    fn playback_mode_maps_to_controller_commands() {
        assert_eq!(PlaybackMode::ListLoop.commands(), (false, RepeatMode::All));
        assert_eq!(
            PlaybackMode::SingleLoop.commands(),
            (false, RepeatMode::One)
        );
        assert_eq!(PlaybackMode::Shuffle.commands(), (true, RepeatMode::All));
    }

    #[test]
    fn volume_drag_follows_track_position() {
        assert_eq!(volume_percent_from_y(100.0, 100.0, 280.0), 100);
        assert_eq!(volume_percent_from_y(90.0, 100.0, 280.0), 100);
        assert_eq!(volume_percent_from_y(280.0, 100.0, 280.0), 0);
        assert_eq!(volume_percent_from_y(300.0, 100.0, 280.0), 0);
        assert_eq!(volume_percent_from_y(190.0, 100.0, 280.0), 50);
    }

    #[test]
    fn cup_water_line_insets_into_the_corner_arcs() {
        // 水线在直边上时左右不内缩。
        assert_eq!(
            cup_water_edges(0.0, 180.0, 120.0, 16.0),
            (16.0, false, false)
        );
        // 水线进入上方圆弧时按圆弧水平内缩。
        let (dx, top_arcs, bottom_arcs) = cup_water_edges(0.0, 180.0, 8.0, 16.0);
        assert!(top_arcs && !bottom_arcs);
        assert!((dx - 13.8564).abs() < 0.01);
        // 水线落在杯口时圆弧收成一点。
        assert_eq!(cup_water_edges(0.0, 180.0, 0.0, 16.0), (0.0, true, false));
        // 水线进入下方圆弧时同样按圆弧内缩。
        let (dx, top_arcs, bottom_arcs) = cup_water_edges(0.0, 180.0, 172.0, 16.0);
        assert!(!top_arcs && bottom_arcs);
        assert!((dx - 13.8564).abs() < 0.01);
        // 水线落在杯底。
        assert_eq!(cup_water_edges(0.0, 180.0, 180.0, 16.0), (0.0, false, true));
    }

    #[test]
    fn cup_paths_stay_inside_the_cup_for_every_level() {
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(58.0), px(180.0)),
        };
        for step in 0..=100 {
            let water_top = 180.0 * (1.0 - step as f32 / 100.0);
            let paths = [
                (cup_water_path(bounds, px(water_top), 16.0), true),
                (cup_air_path(bounds, px(water_top), 16.0), false),
            ];
            for (path, is_water) in paths {
                let Some(path) = path else { continue };
                assert!(
                    !path.vertices.is_empty(),
                    "level {step} produced no geometry"
                );
                for vertex in &path.vertices {
                    let x = vertex.xy_position.x.as_f32();
                    let y = vertex.xy_position.y.as_f32();
                    // 圆角矩形包含判定：把点夹到内矩形，到内矩形距离不得越过半径。
                    let nearest_x = x.clamp(16.0, 42.0);
                    let nearest_y = y.clamp(16.0, 164.0);
                    let distance = ((x - nearest_x).powi(2) + (y - nearest_y).powi(2)).sqrt();
                    assert!(
                        distance <= 16.15,
                        "level {step}: ({x}, {y}) is outside the cup silhouette"
                    );
                    // 水面不得漫到水线以上，杯壁不得压到水线以下：
                    // 这条不变量能拓出水位落在上下圆角区时的几何错误。
                    if is_water {
                        assert!(
                            y >= water_top - 0.01,
                            "level {step}: water vertex y {y} above the water line {water_top}"
                        );
                    } else {
                        assert!(
                            y <= water_top + 0.01,
                            "level {step}: air vertex y {y} below the water line {water_top}"
                        );
                    }
                }
            }
        }
    }
}
