//! 普通用户详情页：圆形头像、真实元数据、关注按钮与歌单/关注/粉丝三个区块。
//!
//! 所有内容都来自接口；缺失字段直接省略，不使用演示数据，也不铺背景图。

use rust_i18n::t;

use gpui::base::{h_flex, StyledExt as _, VirtualListScrollHandle};
use gpui::component::tab::{Tab, TabBar};
use gpui::component::ActiveTheme;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, img, AnyElement, BoxShadow, Context, FontWeight, InteractiveElement as _, IntoElement,
    ObjectFit, ParentElement as _, Styled as _, StyledImage as _, Window,
};
use reyalpcisum_core::service::catalog::{CatalogPlaylist, UserSummary};

// 尺寸使用固定逻辑像素 token；响应式布局按断点和可用宽度调整。
use super::super::format::format_count;
use super::super::metrics as m;
use super::super::state::{FollowTarget, UserTab};
use super::super::{AppShell, HomeLoadState};
use gpui::px;

use crate::component::*;

const USER_AVATAR_SIZE: f32 = 160.0;
const USER_AVATAR_SIZE_SMALL: f32 = 120.0;
const HERO_DESCRIPTION_GAP: f32 = 8.0;
const HERO_ACTIONS_GAP: f32 = 10.0;
const BRIEF_MAX_LINES: usize = 3;

fn retry_user(this: &mut AppShell, cx: &mut Context<AppShell>) {
    this.load_user(cx);
}

fn retry_user_playlists(this: &mut AppShell, cx: &mut Context<AppShell>) {
    this.load_user_playlists(cx);
}

fn retry_user_following(this: &mut AppShell, cx: &mut Context<AppShell>) {
    this.load_user_following(cx);
}

fn retry_user_followers(this: &mut AppShell, cx: &mut Context<AppShell>) {
    this.load_user_followers(cx);
}

fn load_more_user_following(this: &mut AppShell, cx: &mut Context<AppShell>) {
    this.load_more_user_following(cx);
}

fn load_more_user_followers(this: &mut AppShell, cx: &mut Context<AppShell>) {
    this.load_more_user_followers(cx);
}

fn user_initial(name: &str) -> String {
    name.chars()
        .find(|ch| !ch.is_whitespace())
        .map(|ch| ch.to_uppercase().collect())
        .unwrap_or_else(|| "♪".to_string())
}

/// 圆形头像占位：灰底 + 昵称首字，深色模式下由 `m::` 自动切换。
fn user_avatar_placeholder(size: f32, glyph: &str) -> AnyElement {
    div()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(m::user_avatar())
        .text_size(m::text_px(size * 0.36))
        .font_weight(FontWeight(650.0))
        .text_color(m::user_avatar_foreground())
        .child(glyph.to_string())
        .into_any_element()
}

/// 详情弹窗按钮与艺人页保持同一高度与圆角。
fn hero_button(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    id: &'static str,
    label: &str,
) -> gpui::component::button::Button {
    detail_button(cx, window, id, label, false)
        .h(px(34.0))
        .px(px(12.0))
        .rounded(m::radius_sm())
}

impl AppShell {
    pub(super) fn render_user_page(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body: AnyElement = match self.user.meta_state {
            HomeLoadState::Ready => self.render_user_loaded(layout, window, cx),
            _ => content_list_state(
                cx,
                &self.user.meta_state,
                &t!("user.loading"),
                ContentEmpty {
                    glyph: "♪",
                    title: &t!("user.load_failed"),
                    detail: "",
                    action: None,
                },
                "user-retry",
                retry_user,
                false,
                ContentSkeleton::Grid {
                    cards: layout.cover_grid(m::DETAIL_MAX_WIDTH).columns * 2,
                    columns: layout.cover_grid(m::DETAIL_MAX_WIDTH).columns,
                    card_width: layout.cover_grid(m::DETAIL_MAX_WIDTH).card_width,
                    text_layout: CoverTextLayout::album(),
                },
                div().into_any_element(),
            ),
        };

        div()
            .v_flex()
            .w_full()
            .max_w(px(m::DETAIL_MAX_WIDTH))
            .mx_auto()
            .child(body)
            .into_any_element()
    }

    fn render_user_loaded(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let small = layout.small;
        let meta = &self.user.meta;
        let name = if meta.nickname.is_empty() {
            self.navigation.user_name.clone()
        } else {
            meta.nickname.clone()
        };
        let avatar_size = if small {
            USER_AVATAR_SIZE_SMALL
        } else {
            USER_AVATAR_SIZE
        };
        let glyph = user_initial(&name);
        let avatar: AnyElement = match meta.avatar_url.as_str() {
            url if !url.is_empty() => {
                let fallback = glyph.clone();
                img(crate::image_url::hero(url))
                    .image_cache(&self.images)
                    .id(("user-avatar", meta.uid))
                    .w(px(avatar_size))
                    .h(px(avatar_size))
                    .flex_shrink_0()
                    .rounded_full()
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(move || user_avatar_placeholder(avatar_size, &fallback))
                    .into_any_element()
            }
            _ => user_avatar_placeholder(avatar_size, &glyph),
        };

        // 只展示接口真实提供的数量，0 项直接省略。
        let mut meta_parts = Vec::new();
        if meta.playlist_count > 0 {
            meta_parts.push(format!(
                "{} {}",
                format_count(meta.playlist_count),
                t!("user.playlists_label")
            ));
        }
        if meta.follows > 0 {
            meta_parts.push(format!(
                "{} {}",
                format_count(meta.follows),
                t!("user.following_label")
            ));
        }
        if meta.followeds > 0 {
            meta_parts.push(format!(
                "{} {}",
                format_count(meta.followeds),
                t!("user.followers_label")
            ));
        }
        let meta_line = meta_parts.join(" · ");

        let hero_padding = if small { 20.0 } else { 28.0 };
        let hero_gap = if small { 18.0 } else { 32.0 };
        let content_width = layout.content_width_capped(m::DETAIL_MAX_WIDTH);
        let copy_width = (content_width - 2.0 * hero_padding - hero_gap - avatar_size).max(0.0);
        let description_width = copy_width.min(560.0);
        let signature = meta.signature.trim();
        let (brief_text, _) = if signature.is_empty() {
            (String::new(), false)
        } else {
            clamp_description(signature, description_width, 14.0, BRIEF_MAX_LINES)
        };
        let brief_text = brief_text.trim().to_string();

        let self_uid = self.home.user.as_ref().map(|user| user.uid);
        let is_self = self_uid == Some(meta.uid);
        let target = FollowTarget::User(meta.uid);
        let pending = self.search.follow_pending.contains(&target);
        let followed = self.followed_state(target).unwrap_or(meta.followed);
        let follow = if is_self {
            FollowState::Hidden
        } else if pending {
            FollowState::Pending
        } else if followed {
            FollowState::Followed
        } else {
            FollowState::Idle
        };
        let follow_hovered = self.search.follow_hovered.contains(&target);
        let uid = meta.uid;
        let follow_click = cx.listener(move |this, _, _, cx| this.toggle_follow_user(uid, cx));
        let follow_hover = cx.listener(move |this, hovered: &bool, _, cx| {
            let target = FollowTarget::User(uid);
            let changed = if *hovered {
                this.search.follow_hovered.insert(target)
            } else {
                this.search.follow_hovered.remove(&target)
            };
            if changed {
                cx.notify();
            }
        });
        let follow_pill = follow_pill(
            uid,
            "user",
            follow,
            follow_hovered,
            1.0,
            cx,
            Some(Box::new(follow_click)),
            Some(Box::new(follow_hover)),
        );

        let has_details = !meta.signature.is_empty()
            || meta.playlist_count > 0
            || meta.follows > 0
            || meta.followeds > 0
            || meta.level > 0;

        let mut actions = h_flex()
            .mt(px(HERO_ACTIONS_GAP))
            .gap(px(8.0))
            .items_center()
            .child(follow_pill);
        if has_details {
            actions = actions.child(
                hero_button(cx, window, "user-description-more", &t!("user.details"))
                    .on_click(cx.listener(|this, _, _, cx| this.open_description(cx))),
            );
        }

        let mut copy = div()
            .min_w_0()
            .flex_1()
            .v_flex()
            .child(
                div()
                    .text_size(m::text_px(10.0))
                    .text_color(m::muted())
                    .child(t!("user.kind").to_string()),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .mt(px(6.0))
                    .max_w(px(640.0))
                    .text_size(m::text_px(if small { 22.0 } else { 34.0 }))
                    .line_height(m::line_px(if small { 24.0 } else { 37.0 }))
                    .font_weight(FontWeight(720.0))
                    .text_color(cx.theme().foreground)
                    .child(name),
            );
        if !meta_line.is_empty() {
            copy = copy.child(
                div()
                    .truncate()
                    .mt(px(8.0))
                    .text_size(m::text_px(11.0))
                    .line_height(m::line_px(11.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(meta_line),
            );
        }
        if !brief_text.is_empty() {
            copy = copy.child(
                div()
                    .mt(px(HERO_DESCRIPTION_GAP))
                    .w_full()
                    .max_w(px(560.0))
                    .line_clamp(BRIEF_MAX_LINES)
                    .text_ellipsis()
                    .text_size(m::text_px(11.0))
                    .line_height(m::line_px(17.0))
                    .text_color(cx.theme().muted_foreground)
                    .child(brief_text),
            );
        }
        copy = copy.child(actions);

        let hero = h_flex()
            .w_full()
            .items_start()
            .gap(px(hero_gap))
            .p(px(hero_padding))
            .mb(px(48.0))
            .rounded(m::radius_md())
            .bg(m::surface_raised())
            .shadow(vec![
                BoxShadow::new(px(0.0), px(4.0), m::alpha(0x00000012)).blur_radius(px(14.0))
            ])
            .child(avatar)
            .child(copy);

        let tabs = TabBar::new("user-tabs")
            .underline()
            .selected_index(self.user.tab.index())
            .children([
                Tab::new().label(t!("user.tab_playlists").to_string()),
                Tab::new().label(t!("user.tab_following").to_string()),
                Tab::new().label(t!("user.tab_followers").to_string()),
            ])
            .on_click(cx.listener(|this, index: &usize, _, cx| {
                this.select_user_tab(UserTab::from_index(*index), cx);
            }));

        let content: AnyElement = match self.user.tab {
            UserTab::Playlists => self.render_user_playlists(layout, window, cx),
            UserTab::Following => self.render_user_following(layout, window, cx),
            UserTab::Followers => self.render_user_followers(layout, window, cx),
        };

        div()
            .v_flex()
            .w_full()
            .child(hero)
            .child(div().w_full().mb(px(22.0)).child(tabs))
            .child(div().v_flex().w_full().mb(px(48.0)).child(content))
            .into_any_element()
    }

    fn render_user_playlists(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let playlist_grid = layout.cover_grid(m::DETAIL_MAX_WIDTH);
        let columns = playlist_grid.columns;
        let loaded = self.user.playlists.len();
        // 区块计数以实际渲染的歌单为准；资料里的 playlistCount 可能包含
        // 对当前查看者不可见的歌单，不应和网格数量不一致。
        let note = (loaded > 0).then(|| {
            note_text(
                cx,
                &format!(
                    "{} {}",
                    format_count(loaded as u64),
                    t!("user.playlists_label")
                ),
            )
            .into_any_element()
        });
        let heading = content_section_heading(&t!("user.tab_playlists"), note);

        if loaded == 0 {
            return div()
                .v_flex()
                .w_full()
                .child(heading)
                .child(content_list_state(
                    cx,
                    &self.user.playlists_state,
                    &t!("user.loading_playlists"),
                    ContentEmpty {
                        glyph: "♫",
                        title: &t!("user.no_playlists"),
                        detail: "",
                        action: None,
                    },
                    "user-playlists-retry",
                    retry_user_playlists,
                    true,
                    ContentSkeleton::Grid {
                        cards: columns * 2,
                        columns,
                        card_width: playlist_grid.card_width,
                        text_layout: CoverTextLayout::playlist(),
                    },
                    div().into_any_element(),
                ))
                .into_any_element();
        }

        let playlists: &[CatalogPlaylist] = &self.user.playlists;
        let grid = virtual_playlist_grid_from(
            self,
            cx,
            &self.smooth_scroll,
            window,
            VirtualCoverGrid {
                id: "user-playlists-virtual",
                id_prefix: "user-playlists",
                columns,
                max_width: playlist_grid.card_width,
                scroll: self.scroll.user_playlist_scroll.clone(),
            },
            playlists,
        );

        div()
            .v_flex()
            .w_full()
            .child(heading)
            .child(grid)
            .when(self.user.playlist_has_more, |el| {
                el.child(load_more_row(
                    load_more_button("user-playlists-more", self.user.playlists_more_loading)
                        .on_click(cx.listener(|this, _, _, cx| this.load_more_user_playlists(cx))),
                ))
            })
            .when(!self.user.playlist_has_more, |el| {
                el.child(load_more_end_row(&t!("load_more.end")))
            })
            .into_any_element()
    }

    fn render_user_following(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let empty_title = if self.user.following_private {
            t!("user.private_list")
        } else {
            t!("user.no_following")
        };
        self.render_user_people(
            layout,
            window,
            cx,
            UserPeople {
                state: &self.user.following_state,
                users: &self.user.following,
                scroll: self.scroll.user_following_scroll.clone(),
                id_prefix: "user-following",
                retry_id: "user-following-retry",
                retry: retry_user_following,
                loading: &t!("user.loading_following"),
                empty_title: empty_title.as_ref(),
                heading: &t!("user.tab_following"),
                count_label: &t!("user.following_label"),
                more_loading: self.user.following_more_loading,
                has_more: self.user.following_has_more,
                more_id: "user-following-more",
                load_more: load_more_user_following,
            },
        )
    }

    fn render_user_followers(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let empty_title = if self.user.followers_private {
            t!("user.private_list")
        } else {
            t!("user.no_followers")
        };
        self.render_user_people(
            layout,
            window,
            cx,
            UserPeople {
                state: &self.user.followers_state,
                users: &self.user.followers,
                scroll: self.scroll.user_followers_scroll.clone(),
                id_prefix: "user-followers",
                retry_id: "user-followers-retry",
                retry: retry_user_followers,
                loading: &t!("user.loading_followers"),
                empty_title: empty_title.as_ref(),
                heading: &t!("user.tab_followers"),
                count_label: &t!("user.followers_label"),
                more_loading: self.user.followers_more_loading,
                has_more: self.user.followers_has_more,
                more_id: "user-followers-more",
                load_more: load_more_user_followers,
            },
        )
    }

    /// 关注与粉丝共用同一套圆形资料卡网格、分页与状态布局。
    fn render_user_people(
        &self,
        layout: &m::Layout,
        window: &mut Window,
        cx: &mut Context<Self>,
        people: UserPeople<'_>,
    ) -> AnyElement {
        let count = people.users.len() as u64;
        let note = (count > 0).then(|| {
            note_text(
                cx,
                &format!("{} {}", format_count(count), people.count_label),
            )
            .into_any_element()
        });
        let heading = content_section_heading(people.heading, note);
        let content_width = layout.content_width_capped(m::DETAIL_MAX_WIDTH);
        let columns = m::profile_columns(content_width);
        let card_width = m::profile_card_width(content_width, columns);
        if people.users.is_empty() {
            return div()
                .v_flex()
                .w_full()
                .child(heading)
                .child(content_list_state(
                    cx,
                    people.state,
                    people.loading,
                    ContentEmpty {
                        glyph: "☺",
                        title: people.empty_title,
                        detail: "",
                        action: None,
                    },
                    people.retry_id,
                    people.retry,
                    true,
                    ContentSkeleton::Grid {
                        cards: columns * 2,
                        columns,
                        card_width,
                        text_layout: CoverTextLayout::album(),
                    },
                    div().into_any_element(),
                ))
                .into_any_element();
        }

        let grid = virtual_user_grid_from(
            self,
            cx,
            &self.smooth_scroll,
            window,
            VirtualCoverGrid {
                id: people.id_prefix,
                id_prefix: people.id_prefix,
                columns,
                max_width: card_width,
                scroll: people.scroll,
            },
            people.users,
            people.id_prefix,
            layout.small,
        );

        div()
            .v_flex()
            .w_full()
            .child(heading)
            .child(grid)
            .when(people.has_more, |el| {
                el.child(load_more_row(
                    load_more_button(people.more_id, people.more_loading)
                        .on_click(cx.listener(move |this, _, _, cx| (people.load_more)(this, cx))),
                ))
            })
            .when(!people.has_more, |el| {
                el.child(load_more_end_row(&t!("load_more.end")))
            })
            .into_any_element()
    }
}

struct UserPeople<'a> {
    state: &'a HomeLoadState,
    users: &'a [UserSummary],
    scroll: VirtualListScrollHandle,
    id_prefix: &'static str,
    retry_id: &'static str,
    retry: fn(&mut AppShell, &mut Context<AppShell>),
    loading: &'a str,
    empty_title: &'a str,
    heading: &'a str,
    count_label: &'a str,
    more_loading: bool,
    has_more: bool,
    more_id: &'static str,
    load_more: fn(&mut AppShell, &mut Context<AppShell>),
}

#[cfg(test)]
mod tests {
    use super::user_initial;

    #[test]
    fn user_initial_uses_first_visible_character() {
        assert_eq!(user_initial("  tomato"), "T");
        assert_eq!(user_initial("张三"), "张");
        assert_eq!(user_initial("   "), "♪");
    }
}
