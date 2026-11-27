//! 主视图。后续按能力拆分：library / search / player / settings。
//! 第 1 步只验证主题 token、布局与窗口能跑通。

use gpui::component::ActiveTheme;
use gpui::{div, Context, IntoElement, ParentElement as _, Render, Styled as _, Window};

pub struct AppView;

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(div().text_xl().child("Reyalpcisum"))
            .child(div().text_sm().child("第 1 步：GPUI 窗口已启动"))
    }
}
