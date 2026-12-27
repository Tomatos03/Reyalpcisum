//! 页面渲染：按导航页面拆分，视图共享控件见 `crate::component`。

mod albums;
mod artist;
mod charts;
mod desktop_lyrics_settings;
mod discover;
mod favorites;
mod home;
mod login;
mod new_releases;
mod playlist;
mod profile;
mod queue;
mod recent;
pub(super) mod search;
mod square;
mod user;

use gpui::base::StyledExt as _;

use gpui::{div, AnyElement, Context, IntoElement, ParentElement as _, Styled as _, Window};

// 尺寸使用固定逻辑像素 token；响应式布局按断点和可用宽度调整。
use super::metrics as m;
use super::state::{CollectionKind, View};
use super::AppShell;
use gpui::px;

impl AppShell {
    pub(super) fn render_page(
        &mut self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // 先克隆当前路由，避免 match 的不可变借用横跨后面会修改 `self` 的渲染调用。
        let view = self.router.current().clone();
        let body: AnyElement = match view {
            View::Home => {
                if self.auth.auth_state.is_signed_in() {
                    self.render_home_page(layout, window, cx).into_any_element()
                } else {
                    self.render_signed_out_home_page(layout, window, cx)
                        .into_any_element()
                }
            }
            View::Queue => self
                .render_queue_page(layout, window, cx)
                .into_any_element(),
            View::RecentlyPlayed => self
                .render_recent_page(layout, window, cx)
                .into_any_element(),
            View::Albums => self
                .render_albums_page(layout, window, cx)
                .into_any_element(),
            View::Favorites => self
                .render_favorites_page(layout, window, cx)
                .into_any_element(),
            View::Discover => self
                .render_discover_page(layout, window, cx)
                .into_any_element(),
            View::Charts => self
                .render_charts_page(layout, window, cx)
                .into_any_element(),
            View::Chart(_) => self
                .render_chart_detail_page(layout, window, cx)
                .into_any_element(),
            View::NewReleases => self
                .render_new_releases_page(layout, window, cx)
                .into_any_element(),
            View::PlaylistSquare => self
                .render_square_page(layout, window, cx)
                .into_any_element(),
            View::Search => self
                .render_search_page(layout, window, cx)
                .into_any_element(),
            View::Profile => self
                .render_profile_page(layout, window, cx)
                .into_any_element(),
            View::Playlist(collection) => {
                if collection.kind == CollectionKind::Album {
                    self.render_album_detail_page(layout, window, cx)
                        .into_any_element()
                } else {
                    self.render_playlist_page(layout, window, cx)
                        .into_any_element()
                }
            }
            View::Login => self
                .render_login_page(layout, window, cx)
                .into_any_element(),
            View::Artist(_) => self
                .render_artist_page(layout, window, cx)
                .into_any_element(),
            View::User(_) => self.render_user_page(layout, window, cx).into_any_element(),
        };

        div()
            .v_flex()
            .w_full()
            .min_w_0()
            .max_w(px(m::PAGE_MAX_WIDTH))
            .mx_auto()
            .child(body)
            .into_any_element()
    }
}
