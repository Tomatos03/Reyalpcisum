//! MV 卡片：16:9 封面 + 右下角时长徽标 + 单行标题。
//!
//! 组件不依赖 `AppShell`，只负责展示；点击行为由调用方绑定到艺人页或 MV 播放层。

use std::time::Duration;

use rust_i18n::t;

use gpui::base::StyledExt as _;
use gpui::{
    div, img, AnyElement, Entity, FontWeight, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    StyledImage as _,
};
use reyalpcisum_core::service::catalog::ArtistMv;

use crate::image_cache::BoundedImageCache;
use crate::state::format_duration;

use super::super::metrics as m;
use gpui::px;

/// 卡片所在页面：决定文字配色与元素 id 命名空间。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MvCardTone {
    /// 艺人页等浅/深色主题页面。
    Page,
    /// MV 播放覆盖层等固定深色页面。
    Overlay,
}

/// 卡片宽度模式：艺人页网格由 Grid 列宽决定，播放层相关视频保持固定宽度。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum MvCardWidth {
    Fixed(f32),
    Fill,
}

impl MvCardTone {
    fn title_color(self) -> gpui::Hsla {
        match self {
            Self::Page => m::text(),
            Self::Overlay => m::immersive_text(),
        }
    }

    fn cover_id(self, id: u64) -> (&'static str, u64) {
        match self {
            Self::Page => ("mv-cover", id),
            Self::Overlay => ("mv-more-cover", id),
        }
    }

    fn card_id(self, id: u64) -> (&'static str, u64) {
        match self {
            Self::Page => ("mv-card", id),
            Self::Overlay => ("mv-more-card", id),
        }
    }
}

/// 时长文案：`0` 表示接口未提供时长，不显示徽标。
fn mv_duration_label(duration_ms: u64) -> Option<String> {
    (duration_ms > 0).then(|| format_duration(Duration::from_millis(duration_ms)))
}

/// 无封面或加载失败时的灰底占位，居中展示播放符号。
fn mv_cover_placeholder() -> AnyElement {
    div()
        .w_full()
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .rounded(m::radius_md())
        .bg(m::cover_default())
        .text_size(m::text_px(16.0))
        .text_color(m::secondary())
        .child("▷")
        .into_any_element()
}

/// 单张 MV 卡片。宽度由调用方按当前布局传入；点击由调用方绑定。
pub(crate) fn mv_card(
    images: &Entity<BoundedImageCache>,
    mv: &ArtistMv,
    width: MvCardWidth,
    tone: MvCardTone,
) -> gpui::Stateful<gpui::Div> {
    let id = mv.id;
    let title: SharedString = if mv.name.is_empty() {
        t!("common.unknown_title").to_string().into()
    } else {
        mv.name.clone().into()
    };

    // 封面固定为 16:9，图片只填满封面容器；标题与艺人行在容器之后排版。
    let cover: AnyElement = if mv.cover_url.is_empty() {
        mv_cover_placeholder()
    } else {
        img(crate::image_url::mv_cover(&mv.cover_url))
            .image_cache(images)
            .id(tone.cover_id(id))
            .w_full()
            .h_full()
            .rounded(m::radius_md())
            .object_fit(ObjectFit::Cover)
            .with_loading(|| {
                div()
                    .w_full()
                    .h_full()
                    .rounded(m::radius_md())
                    .bg(m::cover_default())
                    .into_any_element()
            })
            .with_fallback(|| mv_cover_placeholder())
            .into_any_element()
    };

    // 圆角直接由图片/占位块自身承担；外层不再二次裁剪，避免 GPUI
    // 双层圆角叠出方形边或白边。徽标距离边缘足够远，也不需要裁剪。
    let mut cover_frame = div()
        .relative()
        .w_full()
        .aspect_ratio(16.0 / 9.0)
        .flex_shrink_0()
        .overflow_hidden()
        .child(cover);
    if let Some(label) = mv_duration_label(mv.duration_ms) {
        cover_frame = cover_frame.child(
            div()
                .absolute()
                .right(px(8.0))
                .bottom(px(8.0))
                .h(px(18.0))
                .px(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(m::radius_xs())
                .bg(m::alpha(0x000000B8))
                .text_size(m::text_px(10.0))
                .font_weight(FontWeight(600.0))
                .text_color(m::cover_white())
                .child(label),
        );
    }

    let title_row = div()
        .w_full()
        .truncate()
        .text_size(m::text_px(12.0))
        .line_height(m::line_px(16.0))
        .font_weight(FontWeight(600.0))
        .text_color(tone.title_color())
        .child(title.clone());

    // 卡片本身不铺底色、不描边、不加内边距：只保留视频封面与文字，
    // 与专辑/歌单封面卡的排版保持一致。
    let card = div()
        .id(tone.card_id(id))
        .flex_shrink_0()
        .v_flex()
        .gap(px(10.0))
        .cursor_pointer()
        .active(|style| style.opacity(0.92))
        .aria_label(title)
        .child(cover_frame)
        .child(title_row);

    match width {
        MvCardWidth::Fixed(max_width) => card.w(px(max_width)),
        MvCardWidth::Fill => card.w_full().min_w_0(),
    }
}

#[cfg(test)]
mod tests {
    use super::mv_duration_label;

    #[test]
    fn duration_label_formats_millis_as_minutes_and_seconds() {
        assert_eq!(mv_duration_label(245_000), Some("04:05".to_string()));
        assert_eq!(mv_duration_label(0), None);
    }
}
