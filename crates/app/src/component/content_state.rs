//! 内容区块的通用状态控件：骨架屏、空态、失败重试与区块标题。

use rust_i18n::t;

use gpui::base::{h_flex, StyledExt as _};
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, AnyElement, Context, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    Styled as _,
};

use super::super::metrics as m;
use super::super::AppShell;
use super::button::link_button;
use super::cover_card::CoverTextLayout;
use super::media::symbol_square;
use super::song_table::{song_cover_size, song_row_height};
use super::text::{note_text, section_heading};
use crate::state::HomeLoadState;
use gpui::px;

pub(crate) enum ContentSkeleton {
    Songs {
        rows: usize,
        small: bool,
    },
    Grid {
        cards: usize,
        columns: usize,
        card_width: f32,
        text_layout: CoverTextLayout,
    },
    /// 排行榜卡片：窄封面 + 标题/频率 + 三行预览，占位高度接近真实卡片。
    ChartCards {
        cards: usize,
        columns: usize,
        card_width: f32,
    },
}

/// 空态文案与动作由各页面提供，统一使用同一套留白与排版。
pub(crate) struct ContentEmpty<'a> {
    pub glyph: &'a str,
    pub title: &'a str,
    pub detail: &'a str,
    pub action: Option<AnyElement>,
}

fn skeleton_song_row(index: usize, small: bool) -> AnyElement {
    div()
        .id(("content-skeleton-row", index))
        .h(px(song_row_height(small)))
        .w_full()
        .flex()
        .items_center()
        .gap(px(15.0))
        .opacity(0.72)
        .child(
            div()
                .w(px(song_cover_size(small)))
                .h(px(song_cover_size(small)))
                .flex_shrink_0()
                .rounded(m::radius_sm())
                .bg(m::surface_control()),
        )
        .child(
            div()
                .v_flex()
                .flex_1()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(if small { 140.0 } else { 190.0 }))
                        .h(px(9.0))
                        .rounded_full()
                        .bg(m::surface_soft()),
                )
                .child(
                    div()
                        .w(px(if small { 90.0 } else { 120.0 }))
                        .h(px(8.0))
                        .rounded_full()
                        .bg(m::soft_black()),
                ),
        )
        .when(!small, |row| {
            row.child(
                div()
                    .w(px(180.0))
                    .h(px(9.0))
                    .rounded_full()
                    .bg(m::surface_soft()),
            )
            .child(
                div()
                    .w(px(140.0))
                    .h(px(9.0))
                    .rounded_full()
                    .bg(m::surface_soft()),
            )
        })
        .child(
            div()
                .w(px(44.0))
                .h(px(8.0))
                .rounded_full()
                .bg(m::soft_black()),
        )
        .into_any_element()
}

/// 骨架屏只使用中性灰阶，宽度与真实行/卡片对位，避免加载完成时的跳动。
pub(crate) fn content_skeleton(
    cx: &mut Context<AppShell>,
    kind: ContentSkeleton,
    label: &str,
) -> AnyElement {
    let mut root = div().w_full().v_flex().gap(px(12.0));
    match kind {
        ContentSkeleton::Songs { rows, small } => {
            root = root.children((0..rows.max(1)).map(|index| skeleton_song_row(index, small)));
        }
        ContentSkeleton::Grid {
            cards,
            columns,
            card_width,
            text_layout,
        } => {
            let text_height = text_layout.height().as_f32();
            let indexes: Vec<usize> = (0..cards.max(1)).collect();
            for chunk in indexes.chunks(columns.max(1)) {
                root = root.child(h_flex().w_full().min_w_0().gap(px(m::GRID_GAP)).children(
                    chunk.iter().map(|index| {
                        div()
                            .id(("content-skeleton-card", *index))
                            .w(px(card_width))
                            .flex_shrink_0()
                            .h(px(card_width + text_height))
                            .p(px(12.0))
                            .v_flex()
                            .gap(px(10.0))
                            .rounded(m::radius_md())
                            .bg(m::surface_group())
                            .child(
                                div()
                                    .w_full()
                                    .h(px((card_width - 24.0).max(1.0)))
                                    .rounded(m::radius_md())
                                    .bg(m::surface_control()),
                            )
                            .child(
                                div()
                                    .w(px(110.0))
                                    .h(px(9.0))
                                    .rounded_full()
                                    .bg(m::surface_soft()),
                            )
                            .child(
                                div()
                                    .w(px(76.0))
                                    .h(px(8.0))
                                    .rounded_full()
                                    .bg(m::soft_black()),
                            )
                    }),
                ));
            }
        }
        ContentSkeleton::ChartCards {
            cards,
            columns,
            card_width,
        } => {
            let indexes: Vec<usize> = (0..cards.max(1)).collect();
            for chunk in indexes.chunks(columns.max(1)) {
                root = root.child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_start()
                        .gap(px(m::GRID_GAP))
                        .children(chunk.iter().map(|index| {
                            let preview_line = |line: usize, title_width: f32| {
                                h_flex()
                                    .w_full()
                                    .min_w_0()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .w(px(8.0))
                                            .h(px(8.0))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(m::soft_black()),
                                    )
                                    .child(div().w(px(title_width)).h(px(8.0)).rounded_full().bg(
                                        if line == 0 {
                                            m::surface_soft()
                                        } else {
                                            m::soft_black()
                                        },
                                    ))
                                    .child(
                                        div()
                                            .w(px(54.0))
                                            .h(px(8.0))
                                            .rounded_full()
                                            .bg(m::soft_black()),
                                    )
                            };
                            div()
                                .id(("content-skeleton-chart", *index))
                                .w(px(card_width))
                                .flex_shrink_0()
                                .p(px(12.0))
                                .v_flex()
                                .gap(px(10.0))
                                .rounded(m::radius_md())
                                .bg(m::surface_group())
                                .child(
                                    h_flex()
                                        .w_full()
                                        .min_w_0()
                                        .items_center()
                                        .gap(px(12.0))
                                        .child(
                                            div()
                                                .w(px(48.0))
                                                .h(px(48.0))
                                                .flex_shrink_0()
                                                .rounded(m::radius_sm())
                                                .bg(m::surface_control()),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .v_flex()
                                                .gap(px(8.0))
                                                .child(
                                                    div()
                                                        .w(px(112.0))
                                                        .h(px(9.0))
                                                        .rounded_full()
                                                        .bg(m::surface_soft()),
                                                )
                                                .child(
                                                    div()
                                                        .w(px(72.0))
                                                        .h(px(8.0))
                                                        .rounded_full()
                                                        .bg(m::soft_black()),
                                                ),
                                        ),
                                )
                                .child(preview_line(0, 96.0))
                                .child(preview_line(1, 78.0))
                                .child(preview_line(2, 88.0))
                        })),
                );
            }
        }
    }
    if !label.is_empty() {
        root = root.child(div().mt(px(6.0)).child(note_text(cx, label)));
    }
    root.into_any_element()
}

/// 独立空页面：图标、标题、说明与可选动作，避免只剩一行提示文本。
pub(crate) fn content_empty_state(
    cx: &mut Context<AppShell>,
    glyph: &str,
    title: &str,
    detail: &str,
    action: Option<AnyElement>,
) -> AnyElement {
    let mut root = div()
        .w_full()
        .min_h(px(240.0))
        .p(px(36.0))
        .v_flex()
        .items_center()
        .justify_center()
        .text_center()
        .gap(px(14.0))
        .rounded(m::radius_lg())
        .bg(m::surface_group())
        .child(symbol_square(56.0, glyph))
        .child(
            div()
                .text_size(m::text_px(15.0))
                .font_weight(FontWeight(650.0))
                .child(title.to_string()),
        )
        .child(
            div()
                .max_w(px(360.0))
                .text_size(m::text_px(11.0))
                .line_height(m::line_px(17.0))
                .text_color(cx.theme().muted_foreground)
                .child(detail.to_string()),
        );
    if let Some(action) = action {
        root = root.child(div().mt(px(6.0)).child(action));
    }
    root.into_any_element()
}

/// 请求失败：与空态区分，明确告知失败原因并提供重试入口。
pub(crate) fn content_error_state(
    cx: &mut Context<AppShell>,
    message: &str,
    action: Option<AnyElement>,
) -> AnyElement {
    content_empty_state(cx, "!", &t!("common.load_failed"), message, action)
}

/// 各 API 区块共用的状态渲染：骨架 / 失败重试 / 空页面 / 正常内容。
#[allow(clippy::too_many_arguments)]
pub(crate) fn content_list_state(
    cx: &mut Context<AppShell>,
    state: &HomeLoadState,
    loading: &str,
    empty: ContentEmpty<'_>,
    retry_id: &'static str,
    retry: fn(&mut AppShell, &mut Context<AppShell>),
    is_empty: bool,
    skeleton: ContentSkeleton,
    content: AnyElement,
) -> AnyElement {
    match state {
        HomeLoadState::Idle | HomeLoadState::Loading => content_skeleton(cx, skeleton, loading),
        HomeLoadState::Failed(error) => {
            let retry_button = link_button(cx, retry_id, &t!("common.retry"))
                .on_click(cx.listener(move |this, _, _, cx| retry(this, cx)))
                .into_any_element();
            content_error_state(cx, error, Some(retry_button))
        }
        HomeLoadState::Ready if is_empty => {
            content_empty_state(cx, empty.glyph, empty.title, empty.detail, empty.action)
        }
        HomeLoadState::Ready => content,
    }
}

/// 统一的区块标题，带可选的右侧计数/链接。
pub(crate) fn content_section_heading(title: &str, trailing: Option<AnyElement>) -> AnyElement {
    section_heading(title, trailing).into_any_element()
}

/// 无标题的数量行：仅在存在计数时渲染，右对齐并保留 `section_heading` 的底部间距。
pub(crate) fn content_section_note(
    cx: &mut Context<AppShell>,
    note: Option<String>,
) -> Option<AnyElement> {
    note.filter(|text| !text.is_empty()).map(|note| {
        h_flex()
            .w_full()
            .items_center()
            .justify_end()
            .mb(px(16.0))
            .child(note_text(cx, &note))
            .into_any_element()
    })
}
