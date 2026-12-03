//! 圆形头像资料卡：头像 + 名称 + 角色副标题 + 关注按钮。
//!
//! 搜索页的歌手与用户结果共用同一套版式。卡片本身不可点击，只有关注按钮
//! 参与交互；行高由 `metrics::profile_card_row_height` 统一给出，组件内部的
//! 固定间距必须与它保持同一来源，否则虚拟滚动会逐行累积错位。

use rust_i18n::t;

use gpui::base::StyledExt as _;
use gpui::component::ActiveTheme;
use gpui::{
    div, img, AnyElement, App, BoxShadow, ClickEvent, ElementId, Entity, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, MouseButton, ObjectFit, ParentElement as _, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window,
};

use crate::app::image_cache::BoundedImageCache;

use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::hover::{page_hover, page_hover_t};

/// 关注按钮的四种状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FollowState {
    /// 该对象不支持关注，不渲染按钮（但仍保留按钮占位以维持行高）。
    Hidden,
    /// 可以关注。
    Idle,
    /// 请求进行中，按钮禁用。
    Pending,
    /// 已关注。
    Followed,
}

type ClickListener = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;
type HoverListener = Box<dyn Fn(&bool, &mut Window, &mut App) + 'static>;

/// 圆形头像资料卡。`RenderOnce` 在绘制时才拿到 `Window`，
/// 悬停过渡交给 keyed transition 逐帧插值。
#[derive(IntoElement)]
pub(crate) struct ProfileCard {
    id: u64,
    prefix: &'static str,
    name: SharedString,
    avatar_url: Option<SharedString>,
    fallback: char,
    avatar_size: f32,
    max_width: f32,
    images: Entity<BoundedImageCache>,
    follow_state: FollowState,
    follow_hovered: bool,
    on_click: Option<ClickListener>,
    on_follow_click: Option<ClickListener>,
    on_follow_hover: Option<HoverListener>,
}

impl ProfileCard {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        id: u64,
        prefix: &'static str,
        name: SharedString,
        avatar_url: Option<SharedString>,
        fallback: char,
        avatar_size: f32,
        max_width: f32,
        images: Entity<BoundedImageCache>,
    ) -> Self {
        Self {
            id,
            prefix,
            name,
            avatar_url,
            fallback,
            avatar_size,
            max_width,
            images,
            follow_state: FollowState::Idle,
            follow_hovered: false,
            on_click: None,
            on_follow_click: None,
            on_follow_hover: None,
        }
    }

    /// 卡片本体点击（关注按钮已 `stop_propagation`，不会误触）。
    pub(crate) fn on_click(
        mut self,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(listener));
        self
    }

    /// 设置关注按钮状态；`Hidden` 时不显示按钮。
    pub(crate) fn follow(mut self, state: FollowState) -> Self {
        self.follow_state = state;
        self
    }

    /// 由调用方写入关注按钮的悬停状态（`Followed` 悬停时切换为「取消关注」）。
    pub(crate) fn follow_hovered(mut self, hovered: bool) -> Self {
        self.follow_hovered = hovered;
        self
    }

    pub(crate) fn on_follow_click(
        mut self,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_follow_click = Some(Box::new(listener));
        self
    }

    pub(crate) fn on_follow_hover(
        mut self,
        listener: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_follow_hover = Some(Box::new(listener));
        self
    }
}

impl RenderOnce for ProfileCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            prefix,
            name,
            avatar_url,
            fallback,
            avatar_size,
            max_width,
            images,
            follow_state,
            follow_hovered,
            on_click,
            on_follow_click,
            on_follow_hover,
        } = self;

        let key = format!("{prefix}-profile-{id}");
        let t = page_hover_t(&key, window, cx, 280);

        // 圆形头像随悬停放大 8%；外层只做固定占位，不裁剪任何内容。
        // 放大后的圆形从中心向四周溢出，落入头像与名称之间及行间留白。
        let inner = avatar_size * (1.0 + 0.08 * t);
        let inset = (avatar_size - inner) * 0.5;
        let initial: SharedString = fallback.to_string().into();
        let media: AnyElement = match avatar_url.as_deref().filter(|url| !url.is_empty()) {
            Some(url) => {
                let loading_initial = initial.clone();
                let error_initial = initial.clone();
                img(crate::app::image_url::avatar(url))
                    .image_cache(&images)
                    .id(ElementId::NamedInteger(prefix.into(), id))
                    .w(px(inner))
                    .h(px(inner))
                    .flex_shrink_0()
                    // 图片自身裁成圆形，不依赖父容器。
                    .rounded_full()
                    .object_fit(ObjectFit::Cover)
                    .with_loading(move || {
                        avatar_fallback(inner, avatar_size, loading_initial.clone())
                    })
                    .with_fallback(move || {
                        avatar_fallback(inner, avatar_size, error_initial.clone())
                    })
                    .into_any_element()
            }
            None => avatar_fallback(inner, avatar_size, initial),
        };

        // 占位尺寸恒为 avatar_size，保证名称与关注按钮不随悬停位移；
        // 圆形元素绝对定位居中并随 t 放大，阴影也跟着增长后的圆形绘制。
        let avatar = div()
            .w(px(avatar_size))
            .h(px(avatar_size))
            .flex_shrink_0()
            .relative()
            .child(
                div()
                    .absolute()
                    .left(px(inset))
                    .top(px(inset))
                    .w(px(inner))
                    .h(px(inner))
                    .rounded_full()
                    .bg(m::cover_default())
                    .shadow(vec![BoxShadow::new(px(0.0), px(4.0), m::alpha(0x00000014))
                        .blur_radius(px(12.0))])
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(media),
            );

        let follow_slot = div()
            .mt(px(m::PROFILE_NAME_BUTTON_GAP))
            .h(px(m::PROFILE_BUTTON_HEIGHT))
            .flex()
            .items_center()
            .justify_center()
            .child(follow_pill(
                id,
                prefix,
                follow_state,
                follow_hovered,
                t,
                cx,
                on_follow_click,
                on_follow_hover,
            ));

        let card = div()
            .id(ElementId::Name(key.clone().into()))
            .flex_1()
            .min_w_0()
            .max_w(px(max_width))
            .relative()
            // 上浮 5px，给悬停一点物理抬升感；过渡由 keyed transition 求值。
            .top(px(-5.0) * t)
            .v_flex()
            .items_center()
            .on_hover(page_hover(&key))
            .child(avatar)
            .child(
                div()
                    .w_full()
                    .mt(px(m::PROFILE_AVATAR_NAME_GAP))
                    .truncate()
                    .text_center()
                    .line_height(m::line_px(m::PROFILE_NAME_TEXT_SIZE))
                    .text_size(m::text_px(m::PROFILE_NAME_TEXT_SIZE))
                    .font_weight(FontWeight(600.0))
                    .text_color(cx.theme().foreground)
                    .child(name),
            )
            .child(follow_slot);

        let clickable = on_click.is_some();
        let mut root = card;
        if clickable {
            root = root.cursor_pointer().active(|style| style.opacity(0.97));
        }
        if let Some(on_click) = on_click {
            root = root.on_click(move |event, window, cx| on_click(event, window, cx));
        }
        root
    }
}

fn avatar_fallback(size: f32, avatar_size: f32, initial: SharedString) -> AnyElement {
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .rounded_full()
        .bg(m::user_avatar())
        .flex()
        .items_center()
        .justify_center()
        .text_size(m::text_px((avatar_size * 0.36).max(16.0)))
        .font_weight(FontWeight(600.0))
        .text_color(m::user_avatar_foreground())
        .child(initial)
        .into_any_element()
}

/// 关注胶囊。艺人详情页与搜索页共用同一套视觉与四态行为。
pub(crate) fn follow_pill(
    id: u64,
    prefix: &'static str,
    state: FollowState,
    hovered: bool,
    card_hover: f32,
    cx: &mut App,
    on_click: Option<ClickListener>,
    on_hover: Option<HoverListener>,
) -> AnyElement {
    // Hidden 不画按钮，但保留同高占位，保证虚拟滚动的行高不变。
    if state == FollowState::Hidden {
        return div().h(px(m::PROFILE_BUTTON_HEIGHT)).into_any_element();
    }

    let interactive = matches!(state, FollowState::Idle | FollowState::Followed);
    let (label, bg, fg, border): (SharedString, Hsla, Hsla, Option<Hsla>) = match state {
        FollowState::Followed if hovered => (
            t!("common.unfollow").to_string().into(),
            m::destructive_soft(),
            m::button_destructive_foreground(),
            Some(m::destructive_soft()),
        ),
        FollowState::Followed => (
            t!("common.following").to_string().into(),
            cx.theme().transparent,
            m::button_neutral_foreground_hover(),
            Some(m::border_black()),
        ),
        FollowState::Pending => (
            t!("common.processing").to_string().into(),
            m::button_neutral(),
            m::secondary(),
            None,
        ),
        _ => (
            t!("common.follow").to_string().into(),
            m::button_neutral(),
            m::button_neutral_foreground_hover(),
            None,
        ),
    };

    // 参考稿的胶囊按钮默认略透明，卡片悬停时清晰；已关注悬停时完全显示。
    let opacity = match state {
        FollowState::Pending => 0.6,
        FollowState::Followed if hovered => 1.0,
        FollowState::Followed => 0.62 + 0.38 * card_hover,
        _ => 0.72 + 0.28 * card_hover,
    };
    let mut button = div()
        .id(ElementId::Name(format!("{prefix}-follow-{id}").into()))
        .h(px(m::PROFILE_BUTTON_HEIGHT))
        .min_w(px(84.0))
        .px(px(20.0))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(m::text_px(12.0))
        .font_weight(FontWeight(600.0))
        .text_color(fg)
        .bg(bg)
        .opacity(opacity)
        .aria_label(label.clone())
        .child(label);

    if let Some(border) = border {
        button = button.border_1().border_color(border);
    }

    if let Some(on_hover) = on_hover {
        button = button.on_hover(move |hovered, window, cx| on_hover(hovered, window, cx));
    }

    if interactive {
        button = button.cursor_pointer();
        if let Some(on_click) = on_click {
            button = button
                .active(|style| style.opacity(0.9))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    on_click(event, window, cx);
                });
        }
    } else {
        button = button.cursor_default();
    }

    button.into_any_element()
}
