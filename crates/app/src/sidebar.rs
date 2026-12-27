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
    div, AnyElement, Context, ElementId, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window,
};

use super::component::text::{measure_text_width, CachedWeightWidths, WeightWidths};
use super::format::format_count;
use super::metrics as m;
use super::motion::set_hovered_and_notify;
use super::state::{CollectionKind, CollectionRef, NavPage, View};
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

/// 侧栏固定导航项；用静态槽位保存宽度缓存，不随历史条目增长。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FixedNavSlot {
    Home,
    Recent,
    Albums,
    Favorites,
    Discover,
    Charts,
    NewReleases,
    Square,
}

impl FixedNavSlot {
    const COUNT: usize = 8;

    fn index(self) -> usize {
        match self {
            Self::Home => 0,
            Self::Recent => 1,
            Self::Albums => 2,
            Self::Favorites => 3,
            Self::Discover => 4,
            Self::Charts => 5,
            Self::NewReleases => 6,
            Self::Square => 7,
        }
    }
}

/// 一个导航项的标签与徽标在两种字重下的宽度。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct NavWidths {
    label: WeightWidths,
    badge: WeightWidths,
}

impl NavWidths {
    fn for_active(self, active: bool) -> (Pixels, Pixels) {
        if active {
            (self.label.bold, self.badge.bold)
        } else {
            (self.label.normal, self.badge.normal)
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct SidebarEntryMeasure {
    label: CachedWeightWidths,
    badge: CachedWeightWidths,
}

impl SidebarEntryMeasure {
    fn resolve<F>(&mut self, label: &str, badge: Option<&str>, mut measure: F) -> NavWidths
    where
        F: FnMut(&str, Pixels, FontWeight) -> Pixels,
    {
        let label = self.label.resolve(label, |weight| {
            measure(label, m::text_px(NAV_TEXT_SIZE), weight)
        });
        let badge = match badge {
            Some(value) => self
                .badge
                .resolve(value, |weight| measure(value, m::text_px(10.0), weight)),
            None => {
                self.badge.clear();
                WeightWidths::default()
            }
        };
        NavWidths { label, badge }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct PlaylistMeasureEntry {
    id: u64,
    measure: SidebarEntryMeasure,
}

/// 当前侧栏条目的宽度缓存；只保存宽度值与文本指纹，不保留名称字符串副本。
#[derive(Default)]
pub(crate) struct SidebarMeasureCache {
    fixed: [SidebarEntryMeasure; FixedNavSlot::COUNT],
    playlists: Vec<PlaylistMeasureEntry>,
}

impl SidebarMeasureCache {
    /// 列表变短时裁剪缓存，使条目数始终不超过当前侧栏歌单数。
    pub(crate) fn sync_playlist_count(&mut self, len: usize) {
        self.playlists.truncate(len);
    }

    /// 语言切换后让固定导航项的翻译文案在下一次渲染时重测。
    pub(crate) fn invalidate_fixed(&mut self) {
        self.fixed = [SidebarEntryMeasure::default(); FixedNavSlot::COUNT];
    }

    fn resolve_fixed<F>(
        &mut self,
        slot: FixedNavSlot,
        label: &str,
        badge: Option<&str>,
        measure: F,
    ) -> NavWidths
    where
        F: FnMut(&str, Pixels, FontWeight) -> Pixels,
    {
        self.fixed[slot.index()].resolve(label, badge, measure)
    }

    fn resolve_playlist<F>(&mut self, index: usize, id: u64, name: &str, measure: F) -> NavWidths
    where
        F: FnMut(&str, Pixels, FontWeight) -> Pixels,
    {
        if self.playlists.len() <= index {
            self.playlists
                .resize_with(index + 1, PlaylistMeasureEntry::default);
        }
        let entry = &mut self.playlists[index];
        if entry.id != id {
            *entry = PlaylistMeasureEntry {
                id,
                measure: SidebarEntryMeasure::default(),
            };
        }
        entry.measure.resolve(name, None, measure)
    }
}

/// 与 `.truncate()` 的真实可用宽度对齐：图标、间距和徽标都会占位。
fn nav_truncated(content_width: f32, widths: NavWidths, active: bool, has_badge: bool) -> bool {
    let (label_width, badge_width) = widths.for_active(active);
    let badge_gap = if has_badge { px(11.0) } else { px(0.0) };
    let available_width =
        px(content_width) - px(24.0) - px(NAV_ICON_SIZE) - px(11.0) - badge_gap - badge_width;
    available_width > px(0.0) && label_width > available_width
}

impl AppShell {
    fn fixed_nav_truncated(
        &self,
        slot: FixedNavSlot,
        label: &str,
        badge: Option<&str>,
        active: bool,
        compact: bool,
        content_width: f32,
        window: &Window,
    ) -> bool {
        if compact {
            return false;
        }
        let widths = {
            let mut cache = self.sidebar_measure_cache.borrow_mut();
            cache.resolve_fixed(slot, label, badge, |text, size, weight| {
                measure_text_width(text, size, weight, window)
            })
        };
        nav_truncated(content_width, widths, active, badge.is_some())
    }

    fn playlist_nav_truncated(
        &self,
        index: usize,
        id: u64,
        name: &str,
        active: bool,
        compact: bool,
        content_width: f32,
        window: &Window,
    ) -> bool {
        if compact {
            return false;
        }
        let widths = {
            let mut cache = self.sidebar_measure_cache.borrow_mut();
            cache.resolve_playlist(index, id, name, |text, size, weight| {
                measure_text_width(text, size, weight, window)
            })
        };
        nav_truncated(content_width, widths, active, false)
    }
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
        self.sidebar_measure_cache
            .borrow_mut()
            .sync_playlist_count(self.catalog.playlists.len());
        // 专辑详情借用了 Playlist 视图状态，侧边栏仍然属于 Albums。
        let showing_album = self.router.page() == NavPage::Playlist
            && self.router.current().playlist_kind() == CollectionKind::Album;
        // 导航项可用宽度：侧栏内边距之外的整行宽度，文字测量与截断判断共用。
        let nav_content_width = layout.sidebar_width - 2.0 * (9.0 + 5.0 * expanded);

        let home_label = t!("nav.home").to_string();
        let home_active = self.router.page() == NavPage::Home;
        let home_truncated = self.fixed_nav_truncated(
            FixedNavSlot::Home,
            &home_label,
            None,
            home_active,
            compact,
            nav_content_width,
            window,
        );
        let recent_label = t!("nav.recent").to_string();
        let recent_badge = count_badge(self.library.songs.len());
        let recent_active = self.router.page() == NavPage::RecentlyPlayed;
        let recent_truncated = self.fixed_nav_truncated(
            FixedNavSlot::Recent,
            &recent_label,
            recent_badge.as_deref(),
            recent_active,
            compact,
            nav_content_width,
            window,
        );
        let albums_label = t!("nav.albums").to_string();
        let albums_badge = count_badge(self.library_albums.len());
        let albums_active = self.router.page() == NavPage::Albums || showing_album;
        let albums_truncated = self.fixed_nav_truncated(
            FixedNavSlot::Albums,
            &albums_label,
            albums_badge.as_deref(),
            albums_active,
            compact,
            nav_content_width,
            window,
        );
        let favorites_label = t!("nav.favorites").to_string();
        let favorites_badge = count_badge(self.liked.song_ids.len());
        let favorites_active = self.router.page() == NavPage::Favorites;
        let favorites_truncated = self.fixed_nav_truncated(
            FixedNavSlot::Favorites,
            &favorites_label,
            favorites_badge.as_deref(),
            favorites_active,
            compact,
            nav_content_width,
            window,
        );
        let library = div()
            .v_flex()
            .when(!compact, |el| {
                el.child(section_label("library", t!("nav.library"), expanded))
            })
            .child(nav_item(
                cx,
                window,
                "sidebar-home".to_string(),
                home_label,
                IconName::House,
                None,
                home_active,
                crate::motion::hovered_page("sidebar-home"),
                View::Home,
                compact,
                expanded,
                home_truncated,
                false,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-recent".to_string(),
                recent_label,
                IconName::ListMusic,
                recent_badge,
                recent_active,
                crate::motion::hovered_page("sidebar-recent"),
                View::RecentlyPlayed,
                compact,
                expanded,
                recent_truncated,
                false,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-albums".to_string(),
                albums_label,
                IconName::Disc3,
                albums_badge,
                albums_active,
                crate::motion::hovered_page("sidebar-albums"),
                View::Albums,
                compact,
                expanded,
                albums_truncated,
                false,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-favorites".to_string(),
                favorites_label,
                IconName::Heart,
                favorites_badge,
                favorites_active,
                crate::motion::hovered_page("sidebar-favorites"),
                View::Favorites,
                compact,
                expanded,
                favorites_truncated,
                false,
            ));

        let discover_label = t!("nav.discover").to_string();
        let discover_active = self.router.page() == NavPage::Discover;
        let discover_truncated = self.fixed_nav_truncated(
            FixedNavSlot::Discover,
            &discover_label,
            None,
            discover_active,
            compact,
            nav_content_width,
            window,
        );
        let charts_label = t!("nav.charts").to_string();
        let charts_active = matches!(self.router.page(), NavPage::Charts | NavPage::Chart);
        let charts_truncated = self.fixed_nav_truncated(
            FixedNavSlot::Charts,
            &charts_label,
            None,
            charts_active,
            compact,
            nav_content_width,
            window,
        );
        let new_releases_label = t!("nav.new_releases").to_string();
        let new_releases_active = self.router.page() == NavPage::NewReleases;
        let new_releases_truncated = self.fixed_nav_truncated(
            FixedNavSlot::NewReleases,
            &new_releases_label,
            None,
            new_releases_active,
            compact,
            nav_content_width,
            window,
        );
        let square_label = t!("nav.playlist_square").to_string();
        let square_active = self.router.page() == NavPage::PlaylistSquare;
        let square_truncated = self.fixed_nav_truncated(
            FixedNavSlot::Square,
            &square_label,
            None,
            square_active,
            compact,
            nav_content_width,
            window,
        );
        let explore = div()
            .v_flex()
            .when(!compact, |el| {
                el.child(section_label("explore", t!("nav.explore"), expanded))
            })
            .child(nav_item(
                cx,
                window,
                "sidebar-discover".to_string(),
                discover_label,
                IconName::Compass,
                None,
                discover_active,
                crate::motion::hovered_page("sidebar-discover"),
                View::Discover,
                compact,
                expanded,
                discover_truncated,
                false,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-charts".to_string(),
                charts_label,
                IconName::ChartNoAxesColumn,
                None,
                charts_active,
                crate::motion::hovered_page("sidebar-charts"),
                View::Charts,
                compact,
                expanded,
                charts_truncated,
                false,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-new-releases".to_string(),
                new_releases_label,
                IconName::Sparkles,
                None,
                new_releases_active,
                crate::motion::hovered_page("sidebar-new-releases"),
                View::NewReleases,
                compact,
                expanded,
                new_releases_truncated,
                false,
            ))
            .child(nav_item(
                cx,
                window,
                "sidebar-square".to_string(),
                square_label,
                IconName::Grid2x2,
                None,
                square_active,
                crate::motion::hovered_page("sidebar-square"),
                View::PlaylistSquare,
                compact,
                expanded,
                square_truncated,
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
        for (index, playlist) in self.catalog.playlists.iter().enumerate() {
            let name = &playlist.name;
            let active = !showing_album
                && self.router.page() == NavPage::Playlist
                && self.router.current().playlist_id() == Some(playlist.id);
            let truncated = self.playlist_nav_truncated(
                index,
                playlist.id,
                name,
                active,
                compact,
                nav_content_width,
                window,
            );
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
                View::Playlist(CollectionRef::playlist(
                    playlist.id,
                    playlist.name.clone(),
                    playlist.cover_url.clone(),
                )),
                compact,
                expanded,
                truncated,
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
    let hover_target = window.current_view();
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
        .on_hover(move |hovered, _, cx| {
            set_hovered_and_notify(cx, hover_target, "sidebar-create-playlist", *hovered);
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

fn nav_item(
    cx: &mut Context<AppShell>,
    window: &mut Window,
    key: String,
    label: String,
    icon: IconName,
    count: Option<String>,
    active: bool,
    hovered: bool,
    view: View,
    compact: bool,
    expanded: f32,
    truncated: bool,
    can_edit_playlist: bool,
) -> AnyElement {
    let label = SharedString::from(label);
    let hover_target = window.current_view();
    let nav_weight = if active {
        FontWeight(700.0)
    } else {
        FontWeight::NORMAL
    };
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
    let menu_playlist = if can_edit_playlist {
        match &view {
            View::Playlist(collection) => Some(collection.clone()),
            _ => None,
        }
    } else {
        None
    };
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
        .on_hover(move |hovered, _, cx| {
            set_hovered_and_notify(cx, hover_target, hover_key.as_str(), *hovered);
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.push_view(view.clone(), cx);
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

#[cfg(test)]
mod tests {
    use super::{
        nav_truncated, FixedNavSlot, NavWidths, SidebarMeasureCache, WeightWidths, NAV_TEXT_SIZE,
    };
    use crate::metrics as m;
    use gpui::{px, FontWeight, Pixels};

    fn fake_width(text: &str, size: Pixels, weight: FontWeight) -> Pixels {
        let bold = if weight == FontWeight(700.0) {
            100.0
        } else {
            0.0
        };
        px(text.len() as f32 + f32::from(size) + bold)
    }

    #[test]
    fn fixed_nav_reuses_both_weights_and_badge_until_text_changes() {
        let mut cache = SidebarMeasureCache::default();
        let calls = std::cell::Cell::new(0usize);
        let mut measure = |text: &str, size: Pixels, weight: FontWeight| {
            calls.set(calls.get() + 1);
            fake_width(text, size, weight)
        };

        let first = cache.resolve_fixed(FixedNavSlot::Home, "Home", Some("12"), &mut measure);
        assert_eq!(calls.get(), 4);
        assert_eq!(
            first.label.normal,
            fake_width("Home", m::text_px(NAV_TEXT_SIZE), FontWeight::NORMAL)
        );
        assert_eq!(
            first.label.bold,
            fake_width("Home", m::text_px(NAV_TEXT_SIZE), FontWeight(700.0))
        );
        assert_eq!(
            first.badge.normal,
            fake_width("12", m::text_px(10.0), FontWeight::NORMAL)
        );

        // 同一文案与计数（含选中态切换）直接复用两种字重宽度。
        let again = cache.resolve_fixed(FixedNavSlot::Home, "Home", Some("12"), &mut measure);
        assert_eq!(again, first);
        assert_eq!(calls.get(), 4);

        // 翻译文案变化：只重测标签，不重测未变的徽标。
        let translated =
            cache.resolve_fixed(FixedNavSlot::Home, "Accueil", Some("12"), &mut measure);
        assert_eq!(calls.get(), 6);
        assert_ne!(translated.label, first.label);
        assert_eq!(translated.badge, first.badge);

        // 计数显示变化：只重测徽标。
        let counted =
            cache.resolve_fixed(FixedNavSlot::Home, "Accueil", Some("1.2K"), &mut measure);
        assert_eq!(calls.get(), 8);
        assert_eq!(counted.label, translated.label);
        assert_ne!(counted.badge, translated.badge);

        // 徽标隐藏后再出现必须重测；隐藏本身不触发测量。
        let hidden = cache.resolve_fixed(FixedNavSlot::Home, "Accueil", None, &mut measure);
        assert_eq!(calls.get(), 8);
        assert_eq!(hidden.badge, WeightWidths::default());
        let shown = cache.resolve_fixed(FixedNavSlot::Home, "Accueil", Some("12"), &mut measure);
        assert_eq!(calls.get(), 10);
        assert_eq!(shown.badge, first.badge);

        cache.invalidate_fixed();
        let _ = cache.resolve_fixed(FixedNavSlot::Home, "Accueil", Some("12"), &mut measure);
        assert_eq!(calls.get(), 14);
    }

    #[test]
    fn playlist_cache_keys_by_id_and_name_and_trims_with_list() {
        let mut cache = SidebarMeasureCache::default();
        let calls = std::cell::Cell::new(0usize);
        let mut measure = |text: &str, size: Pixels, weight: FontWeight| {
            calls.set(calls.get() + 1);
            fake_width(text, size, weight)
        };

        let first = cache.resolve_playlist(0, 7, "Chill", &mut measure);
        assert_eq!(calls.get(), 2);
        let again = cache.resolve_playlist(0, 7, "Chill", &mut measure);
        assert_eq!(again, first);
        assert_eq!(calls.get(), 2);

        let renamed = cache.resolve_playlist(0, 7, "Focuses", &mut measure);
        assert_eq!(calls.get(), 4);
        assert_ne!(renamed, first);

        let reidentified = cache.resolve_playlist(0, 8, "Focuses", &mut measure);
        assert_eq!(calls.get(), 6);
        assert_eq!(reidentified, renamed);

        let _ = cache.resolve_playlist(1, 9, "Second", &mut measure);
        assert_eq!(calls.get(), 8);
        assert_eq!(cache.playlists.len(), 2);

        cache.sync_playlist_count(1);
        assert_eq!(cache.playlists.len(), 1);
        let _ = cache.resolve_playlist(0, 8, "Focuses", &mut measure);
        assert_eq!(calls.get(), 8);

        cache.sync_playlist_count(0);
        assert_eq!(cache.playlists.len(), 0);
    }

    #[test]
    fn fixed_nav_slots_keep_unique_indices() {
        let slots = [
            FixedNavSlot::Home,
            FixedNavSlot::Recent,
            FixedNavSlot::Albums,
            FixedNavSlot::Favorites,
            FixedNavSlot::Discover,
            FixedNavSlot::Charts,
            FixedNavSlot::NewReleases,
            FixedNavSlot::Square,
        ];
        assert_eq!(FixedNavSlot::COUNT, slots.len());
        for (index, slot) in slots.iter().enumerate() {
            assert_eq!(slot.index(), index);
        }
    }

    #[test]
    fn truncation_matches_previous_available_width_formula() {
        let widths = NavWidths {
            label: WeightWidths {
                normal: px(100.0),
                bold: px(110.0),
            },
            badge: WeightWidths {
                normal: px(20.0),
                bold: px(22.0),
            },
        };

        // 200 - 24 - 16 - 11 - 11 - 20 = 118，标签 100 不截断。
        assert!(!nav_truncated(200.0, widths, false, true));
        // 150 - 24 - 16 - 11 - 11 - 20 = 68，标签 100 截断。
        assert!(nav_truncated(150.0, widths, false, true));
        // 无徽标时不留徽标间距：150 - 24 - 16 - 11 = 99，标签 100 截断。
        assert!(nav_truncated(150.0, widths, false, false));
        // 选中态使用 700 加粗宽度：160 - 24 - 16 - 11 - 11 - 22 = 76。
        assert!(nav_truncated(160.0, widths, true, true));
    }
}
