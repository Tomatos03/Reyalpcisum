//! 通用按钮控件：软按钮、胶囊按钮与页面基础按钮。

use rust_i18n::t;

use gpui::base::Disableable as _;
use gpui::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui::component::ActiveTheme;
use gpui::{
    div, AnyElement, App, BoxShadow, ClickEvent, Context, ElementId, FontWeight, IntoElement,
    ParentElement as _, RenderOnce, SharedString, Styled as _, Window,
};

// 尺寸使用固定逻辑像素 token；响应式布局按断点和可用宽度调整。
use super::super::metrics as m;
use super::super::AppShell;
use super::hover::{page_hover, page_hover_t};
use gpui::px;

/// 中性软按钮：300ms hover 过渡，行内次要操作使用。
#[derive(IntoElement)]
pub(crate) struct SoftButton {
    id: ElementId,
    label: SharedString,
    disabled: bool,
    height: f32,
    padding_x: f32,
    radius: Option<f32>,
    text_size: f32,
    primary: bool,
    on_click: Option<Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>>,
}

impl SoftButton {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            disabled: false,
            height: 34.0,
            padding_x: 12.0,
            radius: None,
            text_size: 11.0,
            primary: false,
            on_click: None,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// 覆盖默认高度；用于桌面歌词等紧凑分段控件。
    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    pub fn padding_x(mut self, padding_x: f32) -> Self {
        self.padding_x = padding_x;
        self
    }

    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = Some(radius);
        self
    }

    pub fn text_size(mut self, text_size: f32) -> Self {
        self.text_size = text_size;
        self
    }

    /// 选中态使用 Apple 蓝强调色。
    pub fn primary(mut self, primary: bool) -> Self {
        self.primary = primary;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for SoftButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let key: SharedString = self.id.to_string().into();
        let t = page_hover_t(key.clone(), window, cx, 300);
        let (base, hover, active, foreground) = if self.primary {
            (
                m::button_accent_background(),
                m::button_accent_background_hover(),
                m::button_accent_background_active(),
                m::button_foreground(),
            )
        } else {
            (
                m::button_neutral(),
                m::button_neutral_hover(),
                m::button_neutral_active(),
                // 深色下插值两端同为纯白，悬停过程不会短暂变灰。
                m::mix(
                    m::button_neutral_foreground(),
                    m::button_neutral_foreground_hover(),
                    t,
                ),
            )
        };
        let bg = m::mix(base, hover, t);
        let variant = ButtonCustomVariant::new(cx)
            .color(bg)
            .foreground(foreground)
            .hover(bg)
            .active(active)
            .shadow(false);
        let mut button = Button::new(self.id)
            .custom(variant)
            .label(self.label)
            .h(px(self.height))
            .px(px(self.padding_x))
            .rounded(self.radius.map_or_else(m::radius_sm, px))
            .text_size(m::text_px(self.text_size))
            .font_weight(FontWeight(550.0))
            .on_hover(page_hover(key, window));
        if self.disabled {
            button = button.disabled(true);
        }
        if let Some(on_click) = self.on_click {
            button = button.on_click(move |event, window, cx| on_click(event, window, cx));
        }
        button
    }
}

/// 可切换的胶囊按钮：筛选/分段控件使用，激活态字重更重。
#[derive(IntoElement)]
pub(crate) struct PillButton {
    id: ElementId,
    label: SharedString,
    active: bool,
    padding_x: f32,
    text_size: f32,
    on_click: Option<Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>>,
}

impl PillButton {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            active: false,
            padding_x: 10.0,
            text_size: 10.0,
            on_click: None,
        }
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn padding_x(mut self, padding_x: f32) -> Self {
        self.padding_x = padding_x;
        self
    }

    pub fn text_size(mut self, text_size: f32) -> Self {
        self.text_size = text_size;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for PillButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let key: SharedString = self.id.to_string().into();
        let t = page_hover_t(key.clone(), window, cx, 250);
        let (base, hover, active, foreground) = if self.active {
            (
                m::blue_soft(),
                m::blue_soft_active(),
                m::blue_soft_active(),
                m::button_accent_foreground(),
            )
        } else {
            (
                m::button_neutral(),
                m::button_neutral_hover(),
                m::button_neutral_active(),
                m::button_neutral_foreground_hover(),
            )
        };
        let bg = m::mix(base, hover, t);
        let variant = ButtonCustomVariant::new(cx)
            .color(bg)
            .foreground(foreground)
            .hover(bg)
            .active(active)
            .shadow(false);
        let button = Button::new(self.id)
            .custom(variant)
            .label(self.label)
            .h(px(29.0))
            .px(px(self.padding_x))
            .rounded(m::radius_sm())
            .text_size(m::text_px(self.text_size))
            .font_weight(if self.active {
                FontWeight(650.0)
            } else {
                FontWeight::MEDIUM
            })
            .on_hover(page_hover(key, window));
        if let Some(on_click) = self.on_click {
            button.on_click(move |event, window, cx| on_click(event, window, cx))
        } else {
            button.on_click(|_, _, _| {})
        }
    }
}

pub(crate) fn load_more_button(id: impl Into<ElementId>, busy: bool) -> SoftButton {
    let label: SharedString = if busy {
        t!("load_more.loading").into()
    } else {
        t!("settings.load_more").into()
    };
    SoftButton::new(id, label).disabled(busy)
}

pub(crate) fn load_more_row(button: impl IntoElement) -> AnyElement {
    div()
        .w_full()
        .flex()
        .justify_center()
        .py(px(18.0))
        .child(button)
        .into_any_element()
}

/// 没有下一页时的轻量提示，与加载按钮保持同样的上下留白。
pub(crate) fn load_more_end_row(text: &str) -> AnyElement {
    div()
        .w_full()
        .flex()
        .justify_center()
        .py(px(18.0))
        .text_size(m::text_px(10.0))
        .text_color(m::muted())
        .child(text.to_string())
        .into_any_element()
}

fn page_button(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    id: impl Into<ElementId>,
    label: &str,
    primary: bool,
) -> Button {
    let id: ElementId = id.into();
    let key: SharedString = id.to_string().into();
    let t = page_hover_t(key.clone(), window, cx, 300);
    let (base, hover, active, foreground) = if primary {
        (
            m::button_accent_background(),
            m::button_accent_background_hover(),
            m::button_accent_background_active(),
            m::button_foreground(),
        )
    } else {
        (
            m::button_neutral(),
            m::button_neutral_hover(),
            m::button_neutral_active(),
            m::button_neutral_foreground_hover(),
        )
    };
    let bg = m::mix(base, hover, t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(foreground)
        .hover(bg)
        .active(active)
        .shadow(false);
    Button::new(id)
        .custom(variant)
        .label(label.to_string())
        .h(px(34.0))
        .px(px(12.0))
        .rounded(m::radius_sm())
        .text_size(m::text_px(11.0))
        .font_weight(FontWeight(600.0))
        .on_hover(page_hover(key, window))
}

pub(crate) fn primary_button(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    id: impl Into<ElementId>,
    label: &str,
) -> Button {
    page_button(cx, window, id, label, true)
}

/// 与 `primary_button` 同尺寸、同圆角的中性色页面按钮。
pub(crate) fn secondary_button(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    id: impl Into<ElementId>,
    label: &str,
) -> Button {
    page_button(cx, window, id, label, false)
}

/// 详情页按钮：Apple 胶囊形，主按钮蓝色、次按钮中性灰，沿用项目 hover/active 过渡。
pub(crate) fn detail_button(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    id: impl Into<ElementId>,
    label: &str,
    primary: bool,
) -> Button {
    let id: ElementId = id.into();
    let key: SharedString = id.to_string().into();
    let t = page_hover_t(key.clone(), window, cx, 300);
    let (base, hover, active, foreground) = if primary {
        (
            m::button_accent_background(),
            m::button_accent_background_hover(),
            m::button_accent_background_active(),
            m::button_foreground(),
        )
    } else {
        (
            m::button_neutral(),
            m::button_neutral_hover(),
            m::button_neutral_active(),
            m::button_neutral_foreground_hover(),
        )
    };
    let bg = m::mix(base, hover, t);
    let variant = ButtonCustomVariant::new(cx)
        .color(bg)
        .foreground(foreground)
        .hover(bg)
        .active(active)
        .shadow(false);
    let mut button = Button::new(id)
        .custom(variant)
        .label(label.to_string())
        .h(px(38.0))
        .px(px(18.0))
        .rounded_full()
        .text_size(m::text_px(11.0))
        .font_weight(FontWeight(if primary { 620.0 } else { 560.0 }))
        .on_hover(page_hover(key, window));
    if primary {
        button = button.shadow(vec![
            BoxShadow::new(px(0.0), px(4.0), m::alpha(0x00000010)).blur_radius(px(12.0))
        ]);
    }
    button
}

pub(crate) fn link_button(
    cx: &mut Context<AppShell>,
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
