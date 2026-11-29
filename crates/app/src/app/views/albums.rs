//! 专辑页视图。

use gpui::base::{h_flex, StyledExt as _};

use gpui::{div, Context, IntoElement, ParentElement as _, Styled as _, Window};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::super::data::ALBUMS;
use super::super::metrics as m;
use super::super::metrics::sp as px;
use super::super::AppView;

use super::common::*;

impl AppView {
    pub(super) fn render_albums_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let sort = soft_button(cx, window, "albums-sort", "Recently added");
        let mut note = h_flex().gap(px(8.0));
        note = note.child(note_text(cx, "24 albums").into_any_element());

        div()
            .v_flex()
            .w_full()
            .child(heading(
                cx,
                layout,
                None,
                "Albums",
                None,
                Some(sort.into_any_element()),
            ))
            .child(
                div()
                    .v_flex()
                    .mb(px(37.0))
                    .child(section_heading("Albums", Some(note.into_any_element())))
                    .child(album_grid(
                        cx,
                        window,
                        &ALBUMS,
                        ALBUMS.len(),
                        layout.album_columns,
                        "library-albums",
                    )),
            )
    }
}
