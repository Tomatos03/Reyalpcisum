//! 页面渲染：按导航页面拆分，视图共享控件见 `crate::app::component`。

mod albums;
mod artist;
mod desktop_lyrics_settings;
mod discover;
mod favorites;
mod home;
mod login;
mod playlist;
mod profile;
mod queue;
mod recent;
pub(super) mod search;
mod square;
mod user;

use gpui::base::StyledExt as _;

use gpui::{div, AnyElement, Context, IntoElement, ParentElement as _, Styled as _, Window};

// 参考稿像素在渲染时按窗口大小等比缩放。
use super::metrics as m;
use super::metrics::sp as px;
use super::state::{CollectionKind, NavPage};
use super::AppView;

impl AppView {
    pub(super) fn render_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let layout = m::Layout::from_window(window);

        let body: AnyElement = match self.navigation.nav {
            NavPage::Home => {
                if self.auth.auth_state.is_signed_in() {
                    self.render_home_page(&layout, window, cx)
                        .into_any_element()
                } else {
                    self.render_signed_out_home_page(&layout, window, cx)
                        .into_any_element()
                }
            }
            NavPage::Queue => self
                .render_queue_page(&layout, window, cx)
                .into_any_element(),
            NavPage::RecentlyPlayed => self
                .render_recent_page(&layout, window, cx)
                .into_any_element(),
            NavPage::Albums => self
                .render_albums_page(&layout, window, cx)
                .into_any_element(),
            NavPage::Favorites => self
                .render_favorites_page(&layout, window, cx)
                .into_any_element(),
            NavPage::Discover => self
                .render_discover_page(&layout, window, cx)
                .into_any_element(),
            NavPage::PlaylistSquare => self
                .render_square_page(&layout, window, cx)
                .into_any_element(),
            NavPage::Search => self
                .render_search_page(&layout, window, cx)
                .into_any_element(),
            NavPage::Profile => self
                .render_profile_page(&layout, window, cx)
                .into_any_element(),
            NavPage::Playlist => {
                if self.navigation.playlist_kind == CollectionKind::Album {
                    self.render_album_detail_page(&layout, window, cx)
                        .into_any_element()
                } else {
                    self.render_playlist_page(&layout, window, cx)
                        .into_any_element()
                }
            }
            NavPage::Login => self
                .render_login_page(&layout, window, cx)
                .into_any_element(),
            NavPage::Artist => self
                .render_artist_page(&layout, window, cx)
                .into_any_element(),
            NavPage::User => self
                .render_user_page(&layout, window, cx)
                .into_any_element(),
        };

        div()
            .v_flex()
            .w_full()
            .min_w_0()
            .max_w(px(1200.0))
            .mx_auto()
            .child(body)
            .into_any_element()
    }
}
