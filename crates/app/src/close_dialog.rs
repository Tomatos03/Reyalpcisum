//! 独立的关窗确认窗口。
//!
//! 它是真正的 GPUI 窗口，不是主窗口里的覆盖层；只有标题栏关闭会用到它，
//! 托盘菜单的 Quit 直接退出。窗口只负责收集选择，结果通过 channel 回到
//! `AppHost` 执行。

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;
use rust_i18n::t;

use gpui::base::{transition, Easing, Switch, Transition};
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, size, App, AppContext as _, Bounds, Context, FontWeight, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Render, StatefulInteractiveElement as _,
    Styled as _, Window, WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowHandle,
    WindowOptions,
};
use tokio::sync::mpsc::UnboundedSender;

use super::close_action::CloseAction;
use super::metrics as m;
use super::window_rounding;

#[derive(Clone, Copy, Debug)]
pub(crate) struct CloseDialogRequest {
    pub action: CloseAction,
    pub remember: bool,
}

pub(crate) struct CloseDialogView {
    action: CloseAction,
    remember: bool,
    commands: UnboundedSender<CloseDialogRequest>,
}

impl CloseDialogView {
    fn choice_row(
        &self,
        cx: &mut Context<Self>,
        id: &'static str,
        label: impl Into<gpui::SharedString>,
        action: CloseAction,
    ) -> impl IntoElement {
        let selected = self.action == action;
        div()
            .id(id)
            .w_full()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(8.0))
            .py(px(7.0))
            .rounded(m::radius_md())
            .hover(|style| style.bg(m::hover_black()))
            .active(|style| style.opacity(0.92))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.action = action;
                cx.notify();
            }))
            .child(
                div()
                    .w(px(16.0))
                    .h(px(16.0))
                    .flex_shrink_0()
                    .rounded_full()
                    .border(px(1.5))
                    .border_color(if selected {
                        m::blue()
                    } else {
                        m::color(0xD2D2D7)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(selected, |el| {
                        el.child(div().w(px(8.0)).h(px(8.0)).rounded_full().bg(m::blue()))
                    }),
            )
            .child(
                div()
                    .text_size(m::text_px(13.0))
                    .text_color(m::text())
                    .child(label.into()),
            )
    }

    fn remember_switch(&self, cx: &mut Context<Self>, window: &mut Window) -> impl IntoElement {
        let view = cx.entity().downgrade();
        let t = transition(
            "close-dialog-remember",
            if self.remember { 1.0_f32 } else { 0.0 },
            Transition::new(Duration::from_millis(260)).easing(Easing::CubicBezier {
                x1: 0.25,
                y1: 0.1,
                x2: 0.25,
                y2: 1.0,
            }),
            window,
            cx,
        );
        Switch::new("close-dialog-remember")
            .checked(self.remember)
            .w(px(38.0))
            .h(px(22.0))
            .p(px(2.0))
            .flex()
            .items_center()
            .rounded(m::radius_xs())
            .bg(m::mix(m::toggle_off(), m::blue(), t))
            .child(
                div()
                    .w(px(18.0))
                    .h(px(18.0))
                    .ml(px(16.0 * t))
                    .rounded(m::radius_xs())
                    .bg(m::surface_raised()),
            )
            .active(|style| style.opacity(0.92))
            .accessibility_label(t!("close.remember").to_string())
            .on_change(move |next: bool, _, _, cx| {
                if let Some(view) = view.upgrade() {
                    view.update(cx, |this, cx| {
                        this.remember = next;
                        cx.notify();
                    });
                }
            })
    }
}

impl Render for CloseDialogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cancel_variant = ButtonCustomVariant::new(cx)
            .color(m::button_accent_background())
            .foreground(m::button_foreground())
            .hover(m::button_accent_background_hover())
            .active(m::button_accent_background_active())
            .shadow(false);
        let cancel = Button::new("close-dialog-cancel")
            .custom(cancel_variant)
            .label(t!("common.cancel"))
            .h(px(40.0))
            .min_w(px(96.0))
            .px(px(20.0))
            .rounded_full()
            .text_size(m::text_px(13.0))
            .font_weight(FontWeight(600.0))
            .on_click(cx.listener(|_, _, window, _| {
                window.remove_window();
            }));
        let confirm_variant = ButtonCustomVariant::new(cx)
            .color(m::button_neutral())
            .foreground(m::button_neutral_foreground_hover())
            .hover(m::button_neutral_hover())
            .active(m::button_neutral_active())
            .shadow(false);
        let confirm_commands = self.commands.clone();
        let confirm = Button::new("close-dialog-confirm")
            .custom(confirm_variant)
            .label(t!("common.confirm"))
            .h(px(40.0))
            .min_w(px(96.0))
            .px(px(20.0))
            .rounded_full()
            .text_size(m::text_px(13.0))
            .font_weight(FontWeight(600.0))
            .on_click(cx.listener(move |this, _, window, _| {
                let _ = confirm_commands.send(CloseDialogRequest {
                    action: this.action,
                    remember: this.remember,
                });
                window.remove_window();
            }));

        let root = div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .bg(m::surface_raised())
            .border(px(1.0))
            .border_color(m::border_black())
            .p(px(22.0))
            .gap(px(12.0))
            .on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .pb(px(10.0))
                    .border_b(px(1.0))
                    .border_color(m::border_black())
                    .child(
                        div()
                            .text_size(m::text_px(16.0))
                            .font_weight(FontWeight(650.0))
                            .text_color(m::text())
                            .child(t!("close.prompt")),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .child(self.choice_row(
                        cx,
                        "close-dialog-tray",
                        t!("close.tray").to_string(),
                        CloseAction::Minimize,
                    ))
                    .child(self.choice_row(
                        cx,
                        "close-dialog-quit",
                        t!("close.quit").to_string(),
                        CloseAction::Quit,
                    )),
            )
            .child(
                gpui::base::h_flex()
                    .w_full()
                    .justify_end()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(m::text_px(12.0))
                            .text_color(m::secondary())
                            .child(t!("close.remember")),
                    )
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(self.remember_switch(cx, window)),
                    ),
            )
            .child(
                gpui::base::h_flex()
                    .w_full()
                    .justify_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(cancel),
                    )
                    .child(
                        div()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(confirm),
                    ),
            );
        window_rounding::round_untiled(root, window)
    }
}

/// 弹出独立确认窗口；重复调用由 `guard` 去重，窗口自行关闭时会复位。
pub(crate) fn open(
    cx: &mut App,
    commands: UnboundedSender<CloseDialogRequest>,
    guard: std::sync::Arc<AtomicBool>,
) -> gpui::Task<Result<WindowHandle<CloseDialogView>>> {
    let bounds = Bounds::centered(None, size(px(380.0), px(260.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("reyalpcisum".to_string()),
        ..Default::default()
    };
    let open = cx.open_window(options, move |_, cx| {
        cx.new(|_| CloseDialogView {
            action: CloseAction::Minimize,
            remember: false,
            commands: commands.clone(),
        })
    });
    cx.spawn(async move |cx| {
        let handle = open.await?;
        let subscription = cx.update(|cx| {
            cx.on_window_closed(move |_, _| {
                guard.store(false, Ordering::Relaxed);
            })
        });
        std::mem::forget(subscription);
        Ok(handle)
    })
}
