//! 左侧导航栏：Library / Explore / Playlists 三组入口与新建歌单。
//!
//! 三个计数分别来自最近播放、收藏专辑与喜欢列表接口；
//! 歌单列表来自用户歌单接口（`self.catalog.playlists`）。

use std::time::Duration;

use rust_i18n::t;

use gpui::assets::IconName;
use gpui::base::{h_flex, transition, Easing, StyledExt as _, Transition};
use gpui::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui::component::tooltip::Tooltip;
use gpui::component::{ActiveTheme, Icon};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, AnyElement, Context, ElementId, Font, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _,
    Styled as _, TextRun, Window,
};

use super::format::format_count;
use super::metrics as m;
use super::motion::set_hovered;
use super::state::{CollectionKind, CollectionRef, NavPage};
use super::window_rounding;
use super::AppShell;
use gpui::px;

/// 参考 HTML `.nav-item`：背景 / 文字色 320ms 缓动。
const NAV_MOTION: Duration = Duration::from_millis(320);

/// Home 按钮的文字与图标尺寸，所有导航页按钮共用这一基准。
const NAV_TEXT_SIZE: f32 = 13.0;
const NAV_ICON_SIZE: f32 = 16.0;

/// 侧栏进入图标档后，品牌区收窄为只显示折叠按钮。
const SIDEBAR_BRAND_COMPACT_MAX: f32 = 100.0;

fn nav_ease() -> Easing {
    Easing::CubicBezier {
        x1: 0.25,
        y1: 0.1,
        x2: 0.25,
        y2: 1.0,
    }
}

fn transparent() -> gpui::Hsla {
    m::alpha(0x00000000)
}

/// 数量为 0 时隐藏徽标，不展示扎眼的「0」。
fn count_badge(count: usize) -> Option<String> {
    (count > 0).then(|| format_count(count as u64))
}

impl AppShell {
    pub(super) fn render_sidebar(
        &self,
        layout: &m::Layout,
        expanded: f32,
        immersive: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // 动画结束时宽度才到折叠档，此时才真正移除文字节点；过渡期间靠透明度淡化。
        let compact = layout.sidebar_width <= m::SIDEBAR_COMPACT_WIDTH;
        // 专辑详情借用了 Playlist 视图状态，侧边栏仍然属于 Albums。
        let showing_album = self.navigation.nav == NavPage::Playlist
            && self.navigation.playlist_kind == CollectionKind::Album;
        // 导航项可用宽度：侧栏内边距之外的整行宽度，文字测量与截断判断共用。
        let nav_content_width = layout.sidebar_width - 2.0 * (9.0 + 5.0 * expanded);
        let library = div()
            .v_flex()
            .when(!compact, |el| {
                el.child(section_label("library", t!("nav.library"), expanded))
            })
            .child(nav_item(
                cx,
                window,
                "sidebar-home".to_string(),
                t!("nav.home").to_string(),
                IconName::House,
                None,
                self.navigation.nav == NavPage::Home,
                crate::motion::hovered_page("sidebar-home"),
                NavPage::Home,
                None,
                compact,
                expanded,
                nav_content_width,
                false,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-recent".to_string(),
                t!("nav.recent").to_string(),
                IconName::ListMusic,
                count_badge(self.library.songs.len()),
                self.navigation.nav == NavPage::RecentlyPlayed,
                crate::motion::hovered_page("sidebar-recent"),
                NavPage::RecentlyPlayed,
                None,
                compact,
                expanded,
                nav_content_width,
                false,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-albums".to_string(),
                t!("nav.albums").to_string(),
                IconName::Disc3,
                count_badge(self.library_albums.len()),
                self.navigation.nav == NavPage::Albums || showing_album,
                crate::motion::hovered_page("sidebar-albums"),
                NavPage::Albums,
                None,
                compact,
                expanded,
                nav_content_width,
                false,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-favorites".to_string(),
                t!("nav.favorites").to_string(),
                IconName::Heart,
                count_badge(self.liked.song_ids.len()),
                self.navigation.nav == NavPage::Favorites,
                crate::motion::hovered_page("sidebar-favorites"),
                NavPage::Favorites,
                None,
                compact,
                expanded,
                nav_content_width,
                false,
            ));

        let explore = div()
            .v_flex()
            .when(!compact, |el| {
                el.child(section_label("explore", t!("nav.explore"), expanded))
            })
            .child(nav_item(
                cx,
                window,
                "sidebar-discover".to_string(),
                t!("nav.discover").to_string(),
                IconName::Compass,
                None,
                self.navigation.nav == NavPage::Discover,
                crate::motion::hovered_page("sidebar-discover"),
                NavPage::Discover,
                None,
                compact,
                expanded,
                nav_content_width,
                false,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-square".to_string(),
                t!("nav.playlist_square").to_string(),
                IconName::Grid2x2,
                None,
                self.navigation.nav == NavPage::PlaylistSquare,
                crate::motion::hovered_page("sidebar-square"),
                NavPage::PlaylistSquare,
                None,
                compact,
                expanded,
                nav_content_width,
                false,
            ));

        // 分组标题固定在滚动区上方，只有歌单条目参与滚动。
        // 创建入口收敛为标题行末尾的图标按钮，与标题同步隐藏/淡出。
        let create_playlist_hovered = crate::motion::hovered_page("sidebar-create-playlist");
        let playlists_label = div()
            .h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .when(!compact, |el| {
                el.child(section_label("playlists", t!("nav.playlists"), expanded))
                    .when(self.auth.auth_state.is_signed_in(), |el| {
                        el.child(create_playlist_button(window, cx, create_playlist_hovered))
                    })
            });
        let mut playlists = div().v_flex();
        // 歌单项完全由用户歌单接口提供；详情按 ID 请求，名字只用于展示。
        for playlist in &self.catalog.playlists {
            let name = &playlist.name;
            let active = !showing_album
                && self.navigation.nav == NavPage::Playlist
                && self.navigation.playlist_id == Some(playlist.id);
            let icon = match name.as_str() {
                "Recently Played" => IconName::ListMusic,
                "Chill" => IconName::Disc,
                "Focus" => IconName::Focus,
                _ => IconName::ListMusic,
            };
            // 用歌单 ID 而不是名称：重名不冲突，改名后右键菜单状态也不会丢。
            let key = format!("sidebar-playlist-{}", playlist.id);
            let hovered = crate::motion::hovered_page(key.as_str());
            // 只有当前账号自己的普通歌单才提供右键编辑/删除。
            let can_edit = !playlist.is_liked
                && playlist.creator_id != 0
                && self
                    .home
                    .user
                    .as_ref()
                    .is_some_and(|user| user.uid == playlist.creator_id);
            playlists = playlists.child(nav_item(
                cx,
                window,
                key,
                name.clone(),
                icon,
                None,
                active,
                hovered,
                NavPage::Playlist,
                Some(CollectionRef::playlist(
                    playlist.id,
                    playlist.name.clone(),
                    playlist.cover_url.clone(),
                )),
                compact,
                expanded,
                nav_content_width,
                can_edit,
            ));
        }

        div()
            .w(px(layout.sidebar_width))
            .h_full()
            .relative()
            .flex_shrink_0()
            .v_flex()
            .bg(m::sidebar())
            // 侧栏是整列容器：brand 占据顶部，与导航区共用同一底色与左上圆角。
            .when(!layout.fullscreen, |el| {
                el.rounded_tl(window_rounding::radius())
                    .rounded_bl(window_rounding::radius())
            })
            .when(immersive, |el| el.opacity(0.0))
            .text_color(cx.theme().foreground)
            .child(self.render_brand(layout, cx))
            .child(
                // 内边距从整列移到这里：brand 需要铺满侧栏宽度与标题栏等高。
                div()
                    .v_flex()
                    .flex_1()
                    .min_h_0()
                    .pt(px(15.0))
                    .px(px(9.0 + 5.0 * expanded))
                    .pb(px(60.0 - 43.0 * expanded))
                    .child(library)
                    .child(drag_spacer("sidebar-gap-library", 25.0))
                    .child(explore)
                    .child(drag_spacer("sidebar-gap-explore", 25.0))
                    .child(playlists_label)
                    // 歌单过多时只滚动列表，不移动底部拖拽区；滚动条隐藏以保持简洁。
                    .child(
                        div()
                            .id("sidebar-playlists-scroll")
                            .v_flex()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .scrollbar_width(px(0.0))
                            .child(playlists),
                    )
                    .child(div().h(px(12.0)).id("sidebar-bottom-drag").on_mouse_down(
                        MouseButton::Left,
                        |_, window, _| {
                            window.start_window_move();
                        },
                    )),
            )
    }

    /// 侧栏顶部品牌：高度与标题栏一致，贯穿到窗口左上角。
    ///
    /// 折叠成图标档时只保留折叠按钮，保证还能恢复展开。
    fn render_brand(&self, layout: &m::Layout, cx: &mut Context<Self>) -> impl IntoElement {
        // 品牌沿用应用名与托盘同款主题波形；直接绘制避免位图/矢量资源的缩放裁切。
        let brand_bar = cx.theme().foreground;
        let brand_accent = cx.theme().primary;
        let brand_icon = div()
            .relative()
            .w(px(27.0))
            .h(px(27.0))
            .flex_shrink_0()
            .child(
                div()
                    .absolute()
                    .left(px(4.0))
                    .top(px(8.0))
                    .w(px(5.0))
                    .h(px(12.0))
                    .rounded_full()
                    .bg(brand_bar),
            )
            .child(
                div()
                    .absolute()
                    .left(px(11.0))
                    .top(px(4.0))
                    .w(px(5.0))
                    .h(px(19.0))
                    .rounded_full()
                    .bg(brand_accent),
            )
            .child(
                div()
                    .absolute()
                    .left(px(18.0))
                    .top(px(8.0))
                    .w(px(5.0))
                    .h(px(12.0))
                    .rounded_full()
                    .bg(brand_bar),
            );
        let sidebar_collapsed = layout.sidebar_width <= SIDEBAR_BRAND_COMPACT_MAX;
        let sidebar_toggled = self.setting_enabled("settings-sidebar-collapsed");
        // 按钮在折叠状态下也必须可见，否则没法恢复展开。
        let sidebar_button = |collapsed: bool| {
            div()
                .id("titlebar-sidebar-toggle")
                .cursor_pointer()
                .w(px(25.0))
                .h(px(25.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .rounded(m::radius_sm())
                .bg(if sidebar_toggled {
                    m::blue_soft()
                } else {
                    m::alpha(0x00000000)
                })
                .text_color(if sidebar_toggled {
                    m::blue()
                } else {
                    m::secondary()
                })
                .hover(|style| style.bg(m::hover_black()).text_color(m::text()))
                .active(|style| style.opacity(0.92))
                // brand 整体用于拖动窗口，按钮上的按下不能冒泡过去。
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    let enabled = !this.setting_enabled("settings-sidebar-collapsed");
                    this.settings_ui
                        .settings
                        .insert("settings-sidebar-collapsed", enabled);
                    this.save_settings();
                    cx.notify();
                }))
                .child(
                    Icon::new(if collapsed {
                        IconName::PanelLeftOpen
                    } else {
                        IconName::PanelLeftClose
                    })
                    .w(px(14.0))
                    .h(px(14.0)),
                )
        };

        h_flex()
            .h(px(layout.titlebar_height))
            .w_full()
            .flex_shrink_0()
            .items_center()
            .gap(px(10.0))
            .when(!sidebar_collapsed, |el| el.px(px(22.0)))
            .when(sidebar_collapsed, |el| el.justify_center())
            .child(if sidebar_collapsed {
                sidebar_button(true).into_any_element()
            } else {
                h_flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        h_flex()
                            .id("titlebar-brand-link")
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .rounded(m::radius_sm())
                            // 品牌区域用于拖动窗口，点击链接时不要启动拖拽。
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.open_url(crate::PROJECT_URL);
                            }))
                            .hover(|style| style.opacity(0.72))
                            .active(|style| style.opacity(0.6))
                            .child(brand_icon)
                            .child(
                                div()
                                    .truncate()
                                    .text_size(m::text_px(14.0))
                                    .font_weight(FontWeight(650.0))
                                    .text_color(cx.theme().foreground)
                                    .child(crate::APP_NAME),
                            ),
                    )
                    .child(sidebar_button(false))
                    .into_any_element()
            })
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            })
    }
}

fn drag_spacer(id: &'static str, height: f32) -> impl IntoElement {
    div()
        .w_full()
        .h(px(height))
        .id(id)
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.start_window_move();
        })
}

/// 分组标题：元素 ID 用稳定的英文 key，文案按当前语言解析。
fn section_label(
    key: &'static str,
    label: impl Into<gpui::SharedString>,
    opacity: f32,
) -> impl IntoElement {
    div()
        .id(format!("sidebar-label-{}", key))
        .opacity(opacity)
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.start_window_move();
        })
        .px(px(12.0))
        .mb(px(8.0))
        .text_size(m::text_px(10.0))
        .font_weight(FontWeight(700.0))
        .text_color(m::muted())
        .child(label.into())
}

fn create_playlist_button(
    window: &mut Window,
    cx: &mut Context<AppShell>,
    hovered: bool,
) -> impl IntoElement {
    let hover_t = transition(
        "sidebar-create-playlist-hover",
        if hovered { 1.0_f32 } else { 0.0 },
        Transition::new(NAV_MOTION).easing(nav_ease()),
        window,
        cx,
    );
    let fg = m::mix(m::secondary(), m::text(), hover_t);
    let bg = m::mix(transparent(), m::hover_black(), hover_t);
    let _view = cx.entity();
    div()
        .id("sidebar-new-playlist")
        .cursor_pointer()
        .w(px(26.0))
        .h(px(26.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .rounded(m::radius_sm())
        .text_color(fg)
        .bg(bg)
        .active(|style| style.opacity(0.92))
        .on_hover(move |hovered, window, cx| {
            set_hovered(cx, "sidebar-create-playlist", *hovered);
            window.refresh();
        })
        .on_click(cx.listener(|this, _, window, cx| {
            this.open_create_playlist(window, cx);
        }))
        .child(
            Icon::new(IconName::Plus)
                .w(px(16.0))
                .h(px(16.0))
                .flex_shrink_0()
                .text_color(fg),
        )
}

/// 按当前窗口字体实测文字宽度，用于判断是否真的被截断。
fn text_width(
    text: &str,
    font_size: Pixels,
    weight: FontWeight,
    window: &Window,
    cx: &Context<AppShell>,
) -> Pixels {
    let style = window.text_style();
    let run = TextRun {
        len: text.len(),
        font: Font {
            family: style.font_family,
            features: style.font_features,
            fallbacks: style.font_fallbacks,
            weight,
            style: style.font_style,
        },
        color: cx.theme().foreground,
        ..Default::default()
    };
    window
        .text_system()
        .layout_line(text, font_size, &[run], None)
        .width
}

fn nav_item(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    key: String,
    label: String,
    icon: IconName,
    count: Option<String>,
    active: bool,
    hovered: bool,
    page: NavPage,
    playlist: Option<CollectionRef>,
    compact: bool,
    expanded: f32,
    content_width: f32,
    can_edit_playlist: bool,
) -> AnyElement {
    let label = SharedString::from(label);
    let nav_weight = if active {
        FontWeight(700.0)
    } else {
        FontWeight::NORMAL
    };
    // 与 `.truncate()` 的真实可用宽度对齐：图标、间距和徽标都会占位。
    let label_width = text_width(
        label.as_ref(),
        m::text_px(NAV_TEXT_SIZE),
        nav_weight,
        window,
        cx,
    );
    let badge_width = count
        .as_deref()
        .map(|value| text_width(value, m::text_px(10.0), nav_weight, window, cx))
        .unwrap_or(px(0.0));
    let badge_gap = if count.is_some() { px(11.0) } else { px(0.0) };
    let available_width =
        px(content_width) - px(24.0) - px(NAV_ICON_SIZE) - px(11.0) - badge_gap - badge_width;
    let truncated = !compact && available_width > px(0.0) && label_width > available_width;
    let active_t = transition(
        format!("sidebar-nav-active-{key}"),
        if active { 1.0_f32 } else { 0.0 },
        Transition::new(NAV_MOTION).easing(nav_ease()),
        window,
        cx,
    );
    let hover_t = transition(
        format!("sidebar-nav-hover-{key}"),
        if hovered { 1.0_f32 } else { 0.0 },
        Transition::new(NAV_MOTION).easing(nav_ease()),
        window,
        cx,
    );
    let bg = m::mix(
        m::mix(transparent(), m::hover_black(), hover_t),
        m::blue_soft(),
        active_t,
    );
    let fg = m::mix(
        m::mix(m::secondary(), m::text(), hover_t),
        m::blue(),
        active_t,
    );
    // 数字徽标和文字使用同一套选中/悬停过渡：选中时一起变蓝，
    // 否则会出现背景已高亮但数字仍是灰色的情况。
    let count_fg = m::mix(m::mix(m::muted(), m::text(), hover_t), m::blue(), active_t);
    let _view = cx.entity();
    let hover_key = key.clone();
    let menu_playlist = can_edit_playlist.then(|| playlist.clone()).flatten();
    let row = div()
        .id(ElementId::Name(key.into()))
        .cursor_pointer()
        .w_full()
        .h(px(38.0))
        .my(px(2.0))
        .flex()
        .items_center()
        .justify_center()
        .when(!compact, |el| el.justify_start())
        .px(px(12.0))
        .rounded(m::radius_md())
        .text_left()
        .text_size(m::text_px(NAV_TEXT_SIZE))
        .font_weight(nav_weight)
        // 折叠态文字不渲染，改为悬停显示完整名称；展开态仅在文字被截断时显示。
        // 只挂一次 `.tooltip()`，重复调用会触发 gpui 的 debug_assert。
        .when(truncated || compact, |el| {
            let full_text = label.to_string();
            el.tooltip(move |window, cx| Tooltip::new(full_text.clone()).build(window, cx))
        })
        .text_color(fg)
        .bg(bg)
        .active(|style| style.opacity(0.9))
        .on_hover(move |hovered, window, cx| {
            let key = hover_key.clone();
            set_hovered(cx, key.as_str(), *hovered);
            window.refresh();
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.go_to_view(page, playlist.clone(), None, cx);
        }))
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .text_color(fg)
                .when(compact, |row| row.justify_center())
                .gap(px(11.0))
                .child(
                    Icon::new(icon)
                        .w(px(NAV_ICON_SIZE))
                        .h(px(NAV_ICON_SIZE))
                        .flex_shrink_0()
                        .text_color(fg),
                )
                .when(!compact, |row| {
                    row.child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_color(fg)
                            .opacity(expanded)
                            .child(label.clone()),
                    )
                })
                .when_some((!compact).then_some(count).flatten(), |row, value| {
                    // 徽标的字号只作用于徽标本身；设在整行上会连带缩小标签文字。
                    row.ml_auto().child(
                        div()
                            .text_size(m::text_px(10.0))
                            .text_color(count_fg)
                            .opacity(expanded)
                            .child(value),
                    )
                }),
        );
    let Some(menu_playlist) = menu_playlist else {
        return row.into_any_element();
    };
    let view = cx.entity().downgrade();
    row.context_menu(move |menu, _window, _cx| {
        let edit_view = view.clone();
        let delete_view = view.clone();
        let id = menu_playlist.id;
        let name = menu_playlist.name.clone();
        menu.item(
            PopupMenuItem::new(t!("playlist.edit").to_string())
                .icon(Icon::new(IconName::Pencil))
                .on_click(move |_, window, cx| {
                    let _ = edit_view.update(cx, |this, cx| {
                        this.open_edit_playlist_from_sidebar(id, window, cx);
                    });
                }),
        )
        .separator()
        .item(
            PopupMenuItem::new(t!("playlist.delete").to_string())
                .icon(Icon::new(IconName::Trash))
                .on_click(move |_, _, cx| {
                    let _ = delete_view.update(cx, |this, cx| {
                        this.open_delete_playlist_confirm(id, name.clone(), cx);
                    });
                }),
        )
    })
    .into_any_element()
}
