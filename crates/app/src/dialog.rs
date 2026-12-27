//! 通用对话框：Apple 风格的确认弹窗与按钮。

use gpui::base::{transition, Disableable as _, StyledExt as _};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::{
    div, point, px, AnyElement, App, BoxShadow, ClickEvent, Context, Div, Entity, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window,
};

use super::metrics as m;
use super::motion::{motion, set_hovered_and_notify};
use super::AppShell;

/// 对齐 HTML 对话框按钮的 `hover/active` 180–260ms 过渡，取中值 220ms。
const DIALOG_MOTION_MS: u64 = 220;

/// 按钮角色：取消为 Apple 灰，确认按语义使用蓝色或红色。
#[derive(Clone, Copy)]
pub(super) enum DialogAction {
    Cancel,
    Primary,
    Destructive,
}

/// 对话框按钮的渲染代理。
///
/// 调用点只有 `Context<AppShell>`；`RenderOnce` 在真正绘制时才拿到 `Window`，
/// 这样才能把 hover/active 的颜色交给 `transition` 逐帧求值。
#[derive(IntoElement)]
pub(super) struct DialogButton {
    id: SharedString,
    label: SharedString,
    action: DialogAction,
    view: Entity<AppShell>,
    disabled: bool,
    click: Option<Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>>,
}

impl DialogButton {
    /// 保留调用方原有的 `.on_click(cx.listener(...))` 写法。
    pub(super) fn on_click(
        mut self,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.click = Some(Box::new(listener));
        self
    }

    pub(super) fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for DialogButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let (bg, fg, hover, pressed): (Hsla, Hsla, Hsla, Hsla) = match self.action {
            DialogAction::Cancel => (
                m::button_neutral(),
                m::button_neutral_foreground_hover(),
                m::button_neutral_hover(),
                m::button_neutral_active(),
            ),
            DialogAction::Primary => (
                m::button_accent_background(),
                m::button_foreground(),
                m::button_accent_background_hover(),
                m::button_accent_background_active(),
            ),
            DialogAction::Destructive => (
                m::destructive(),
                m::button_foreground(),
                m::destructive_hover(),
                m::destructive_active(),
            ),
        };

        let hover_target = window.current_view();
        let key = self.id.to_string();
        let press_key = format!("{key}:press");
        let hovered = crate::motion::hovered_page(key.as_str());
        let pressed_now = crate::motion::hovered_page(press_key.as_str());
        let hover_t = transition(
            format!("dialog-{key}-hover"),
            if hovered || pressed_now { 1.0_f32 } else { 0.0 },
            motion(DIALOG_MOTION_MS),
            window,
            cx,
        );
        let press_t = transition(
            format!("dialog-{key}-active"),
            if pressed_now { 1.0_f32 } else { 0.0 },
            motion(DIALOG_MOTION_MS),
            window,
            cx,
        );
        // 底色从常态 -> hover -> active 依次插值；hover/active 变体回填同一
        // 颜色，按钮自身的交互样式就不会覆盖这项过渡。
        let bg = m::mix(m::mix(bg, hover, hover_t), pressed, press_t);
        let variant = ButtonCustomVariant::new(cx)
            .color(bg)
            .foreground(fg)
            .hover(bg)
            .active(bg)
            .shadow(false);

        let mut button = Button::new(self.id.clone())
            .custom(variant)
            .label(self.label)
            .h(px(40.0))
            .min_w(px(96.0))
            .px(px(20.0))
            .rounded_full()
            .text_size(m::text_px(13.0))
            .font_weight(FontWeight(600.0));

        let _view = self.view.clone();
        let hover_key = key.clone();
        button = button.on_hover(move |hovered, _, cx| {
            set_hovered_and_notify(cx, hover_target, hover_key.as_str(), *hovered);
        });
        let _view = self.view.clone();
        let press_key_down = press_key.clone();
        button = button.on_mouse_down(MouseButton::Left, move |_, _, cx| {
            set_hovered_and_notify(cx, hover_target, press_key_down.as_str(), true);
        });
        let _view = self.view.clone();
        let press_key_up = press_key.clone();
        let hover_key_up = key.clone();
        button = button.on_mouse_up(MouseButton::Left, move |_, _, cx| {
            set_hovered_and_notify(cx, hover_target, press_key_up.as_str(), false);
            // 在按钮内松手时 hover 仍然成立，否则高亮会在按下期间提前回落。
            set_hovered_and_notify(cx, hover_target, hover_key_up.as_str(), true);
        });
        let _view = self.view.clone();
        let hover_key_out = key.clone();
        button = button.on_mouse_up_out(MouseButton::Left, move |_, _, cx| {
            set_hovered_and_notify(cx, hover_target, press_key.as_str(), false);
            set_hovered_and_notify(cx, hover_target, hover_key_out.as_str(), false);
        });

        if self.disabled {
            button = button.disabled(true).opacity(0.5);
        }
        match self.click {
            Some(click) if !self.disabled => button.on_click(click),
            _ => button,
        }
    }
}

/// 对话框统一按钮外观。调用方再用 `.on_click(cx.listener(...))` 绑定行为。
pub(super) fn dialog_button(
    cx: &mut Context<AppShell>,
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    action: DialogAction,
) -> DialogButton {
    DialogButton {
        id: id.into(),
        label: label.into(),
        action,
        view: cx.entity(),
        disabled: false,
        click: None,
    }
}

/// 所有对话框共用的卡片表面：无渐变、圆角 18、微阴影、大量留白。
pub(super) fn dialog_surface(progress: f32) -> Div {
    div()
        .w(px(360.0))
        .max_w(px(360.0))
        .v_flex()
        .items_center()
        .gap(px(20.0))
        .p(px(32.0))
        .rounded(m::radius_xl())
        .bg(m::surface_raised())
        .shadow(vec![BoxShadow {
            color: m::alpha(0x00000014),
            offset: point(px(0.0), px(4.0)),
            blur_radius: px(12.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .opacity(progress)
        .top(px((1.0 - progress) * 10.0))
}

/// 通用确认对话框：标题居中、正文克制、两个等权动作按钮。
///
/// `progress` 为 0..1 的入场进度，由调用方用 `transition` 驱动；
/// 内容在进度归零前保持挂载，以便淡出。
pub(super) fn confirm_dialog(
    title: impl Into<SharedString>,
    message: impl Into<SharedString>,
    cancel: impl IntoElement,
    confirm: impl IntoElement,
    progress: f32,
) -> AnyElement {
    // 使用固定逻辑像素：对话框始终紧凑，不随窗口尺寸放大。
    div()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .right(px(0.0))
        .bottom(px(0.0))
        .flex()
        .items_center()
        .justify_center()
        .bg(m::alpha(0x00000033))
        .opacity(progress)
        // 遮住背后所有交互（标题栏 / 侧栏 / 内容 / 播放条）。
        .occlude()
        .child(
            dialog_surface(progress)
                .child(
                    div()
                        .w_full()
                        .text_center()
                        .child(
                            div()
                                .text_size(m::text_px(17.0))
                                .font_weight(FontWeight(650.0))
                                .text_color(m::text())
                                .child(title.into()),
                        )
                        .child(
                            div()
                                .mt(px(10.0))
                                .text_size(m::text_px(13.0))
                                .line_height(m::line_px(13.0))
                                .text_color(m::secondary())
                                .child(message.into()),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(12.0))
                        .child(
                            div()
                                .id("dialog-cancel-press")
                                .active(|style| style.opacity(0.96))
                                .child(cancel),
                        )
                        .child(
                            div()
                                .id("dialog-confirm-press")
                                .active(|style| style.opacity(0.96))
                                .child(confirm),
                        ),
                ),
        )
        .into_any_element()
}
