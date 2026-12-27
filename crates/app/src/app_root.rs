//! 主窗口根视图与区域缓存视图。
//!
//! 根视图只负责窗口级事务：主题同步、layout 与过渡采样、覆盖层以及整体
//! flex 结构。侧栏、标题栏、内容区、播放条与沉浸页各自是独立 Entity，
//! 通过 `.cached(style)` 挂载，只有实体被通知或显式 bounds 变化时才重建。

use gpui::{
    AnyElement, AppContext as _, Context, Entity, IntoElement, Render, Subscription, Window,
};

use crate::metrics;
use crate::perf::{self, RenderKind};
use crate::render_target;
use crate::state::SharedState;

use super::app_shell::AppShell;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegionKind {
    Sidebar,
    Titlebar,
    Content,
    PlayerBar,
    Immersive,
}

impl RegionKind {
    fn render_kind(self) -> RenderKind {
        match self {
            Self::Sidebar => RenderKind::Sidebar,
            Self::Titlebar => RenderKind::Titlebar,
            Self::Content => RenderKind::Content,
            Self::PlayerBar => RenderKind::PlayerBar,
            Self::Immersive => RenderKind::Immersive,
        }
    }
}

pub(crate) struct RegionHandles {
    pub(crate) sidebar: Entity<RegionView>,
    pub(crate) titlebar: Entity<RegionView>,
    pub(crate) content: Entity<RegionView>,
    pub(crate) player_bar: Entity<RegionView>,
    pub(crate) immersive: Entity<RegionView>,
}

/// 根视图每帧写入、区域渲染时读取的派生布局与过渡值。
#[derive(Clone, PartialEq)]
pub(crate) struct RegionLayout {
    pub(crate) layout: metrics::Layout,
    pub(crate) page_layout: metrics::Layout,
    pub(crate) sidebar_expanded: f32,
    pub(crate) lyrics_open: f32,
    pub(crate) immersive_open: bool,
    pub(crate) immersive_background: gpui::Hsla,
    pub(crate) dark: bool,
    pub(crate) window_radius: u16,
}

/// 根视图派生输入变化时，各区域是否必须被定向失效。
///
/// 区域 bounds 变化本身会绕过缓存，这里只补齐 bounds 不变但内容依赖
/// 变化的场景（如全屏圆角、主题、沉浸页过渡进度）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RegionDirtyMask {
    pub(crate) sidebar: bool,
    pub(crate) titlebar: bool,
    pub(crate) content: bool,
    pub(crate) player_bar: bool,
    pub(crate) immersive: bool,
}

impl RegionDirtyMask {
    pub(crate) fn between(previous: &RegionLayout, next: &RegionLayout) -> Self {
        let layout = &next.layout;
        let previous_layout = &previous.layout;
        let theme_changed = next.dark != previous.dark;
        let radius_changed = next.window_radius != previous.window_radius;
        Self {
            sidebar: theme_changed
                || radius_changed
                || layout.sidebar_width != previous_layout.sidebar_width
                || layout.titlebar_height != previous_layout.titlebar_height
                || layout.fullscreen != previous_layout.fullscreen
                || next.sidebar_expanded != previous.sidebar_expanded
                || next.immersive_open != previous.immersive_open,
            titlebar: theme_changed
                || radius_changed
                || layout.viewport_width != previous_layout.viewport_width
                || layout.sidebar_width != previous_layout.sidebar_width
                || layout.titlebar_height != previous_layout.titlebar_height
                || layout.fullscreen != previous_layout.fullscreen
                || next.immersive_open != previous.immersive_open,
            content: theme_changed
                || radius_changed
                || layout != previous_layout
                || next.page_layout != previous.page_layout
                || next.immersive_open != previous.immersive_open,
            player_bar: theme_changed
                || radius_changed
                || layout.viewport_width != previous_layout.viewport_width
                || layout.player_bar_height != previous_layout.player_bar_height
                || layout.fullscreen != previous_layout.fullscreen
                || next.immersive_open != previous.immersive_open,
            immersive: theme_changed
                || radius_changed
                || layout.fullscreen != previous_layout.fullscreen
                || next.lyrics_open != previous.lyrics_open
                || next.immersive_background != previous.immersive_background,
        }
    }

    /// 在当前帧立即把区域标脏，不走跨帧 `App::notify`，避免派生属性晚一帧生效。
    pub(crate) fn notify(self, regions: &RegionHandles, window: &mut Window) {
        if self.sidebar {
            window.mark_view_dirty_now(regions.sidebar.entity_id());
        }
        if self.titlebar {
            window.mark_view_dirty_now(regions.titlebar.entity_id());
        }
        if self.content {
            window.mark_view_dirty_now(regions.content.entity_id());
        }
        if self.player_bar {
            window.mark_view_dirty_now(regions.player_bar.entity_id());
        }
        if self.immersive {
            window.mark_view_dirty_now(regions.immersive.entity_id());
        }
    }
}

pub(crate) struct RegionView {
    shell: Entity<AppShell>,
    kind: RegionKind,
    _subscription: Subscription,
    /// 区域渲染直接读取 SharedState 的字段；缓存视图不会被普通实体读取失效，
    /// 必须显式观察，否则播放状态/歌词/合集身份等只 notify shared 的变化会陈旧。
    _shared_subscription: Option<Subscription>,
}

impl RegionView {
    fn new(
        shell: Entity<AppShell>,
        shared: Entity<SharedState>,
        kind: RegionKind,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.observe(&shell, |_, _, cx| cx.notify());
        let shared_subscription = matches!(
            kind,
            RegionKind::Content | RegionKind::PlayerBar | RegionKind::Immersive
        )
        .then(|| cx.observe(&shared, |_, _, cx| cx.notify()));
        Self {
            shell,
            kind,
            _subscription: subscription,
            _shared_subscription: shared_subscription,
        }
    }
}

impl Render for RegionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        perf::note_render(self.kind.render_kind());
        let region_id = cx.entity_id();
        let _target = render_target::enter_region(region_id);
        if self.kind == RegionKind::Content {
            // 页面重绘前清掉上一帧由内容区登记的虚拟列表区域；缓存命中时保留。
            let smooth = self.shell.read(cx).smooth_scroll.clone();
            smooth.update(cx, |smooth, _| smooth.clear_areas_owned_by(region_id));
        }
        let shell = self.shell.clone();
        let kind = self.kind;
        shell.update(cx, |shell, cx| shell.render_region(kind, window, cx))
    }
}

pub(crate) struct AppRoot {
    shell: Entity<AppShell>,
    regions: RegionHandles,
    _subscription: Subscription,
}

impl AppRoot {
    pub(crate) fn new(cx: &mut Context<Self>, shell: Entity<AppShell>) -> Self {
        let shared = shell.read(cx).shared.clone();
        let sidebar =
            cx.new(|cx| RegionView::new(shell.clone(), shared.clone(), RegionKind::Sidebar, cx));
        let titlebar =
            cx.new(|cx| RegionView::new(shell.clone(), shared.clone(), RegionKind::Titlebar, cx));
        let content =
            cx.new(|cx| RegionView::new(shell.clone(), shared.clone(), RegionKind::Content, cx));
        let player_bar =
            cx.new(|cx| RegionView::new(shell.clone(), shared.clone(), RegionKind::PlayerBar, cx));
        let immersive =
            cx.new(|cx| RegionView::new(shell.clone(), shared, RegionKind::Immersive, cx));
        let subscription = cx.observe(&shell, |_, _, cx| cx.notify());
        Self {
            shell,
            regions: RegionHandles {
                sidebar,
                titlebar,
                content,
                player_bar,
                immersive,
            },
            _subscription: subscription,
        }
    }

    pub(crate) fn shell(&self) -> &Entity<AppShell> {
        &self.shell
    }
}

impl Render for AppRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        perf::note_render(RenderKind::Root);
        let perf_frame = perf::begin_frame();
        let root_id = cx.entity_id();
        let _target = render_target::enter_region(root_id);
        let shell = self.shell.clone();
        let regions = &self.regions;
        let root = shell.update(cx, |shell, cx| {
            shell.render_root(window, cx, regions, root_id)
        });
        perf::end_frame(perf_frame);
        root
    }
}

impl AppShell {
    pub(crate) fn render_region(
        &mut self,
        kind: RegionKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let frame = self
            .frame_region_layout
            .clone()
            .expect("AppRoot must render before regions");
        match kind {
            RegionKind::Sidebar => self
                .render_sidebar(
                    &frame.layout,
                    frame.sidebar_expanded,
                    frame.immersive_open,
                    window,
                    cx,
                )
                .into_any_element(),
            RegionKind::Titlebar => self
                .render_titlebar(&frame.layout, frame.immersive_open, window, cx)
                .into_any_element(),
            RegionKind::Content => self
                .render_content(
                    &frame.layout,
                    &frame.page_layout,
                    frame.immersive_open,
                    window,
                    cx,
                )
                .into_any_element(),
            RegionKind::PlayerBar => self
                .render_player_bar(&frame.layout, frame.immersive_open, window, cx)
                .into_any_element(),
            RegionKind::Immersive => self
                .render_fullscreen_lyrics(window, cx, frame.lyrics_open, frame.immersive_background)
                .into_any_element(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(width: f32, height: f32) -> metrics::Layout {
        metrics::Layout::from_size(width, height, false)
    }

    fn frame(width: f32, height: f32) -> RegionLayout {
        let layout = layout(width, height);
        RegionLayout {
            page_layout: layout.clone(),
            layout,
            sidebar_expanded: 0.5,
            lyrics_open: 0.0,
            immersive_open: false,
            immersive_background: metrics::immersive_background(),
            dark: false,
            window_radius: crate::window_rounding::DEFAULT_WINDOW_RADIUS,
        }
    }

    #[test]
    fn dirty_mask_only_notifies_regions_whose_inputs_changed() {
        let base = frame(1480.0, 940.0);

        let mut compact = base.clone();
        compact.layout.compact_list = true;
        let mask = RegionDirtyMask::between(&base, &compact);
        assert_eq!(
            mask,
            RegionDirtyMask {
                content: true,
                ..Default::default()
            }
        );

        let mut wider_sidebar = base.clone();
        wider_sidebar.layout.sidebar_width += 20.0;
        wider_sidebar.sidebar_expanded = 0.8;
        let mask = RegionDirtyMask::between(&base, &wider_sidebar);
        assert!(mask.sidebar && mask.titlebar && mask.content);
        assert!(!mask.player_bar && !mask.immersive);

        let mut taller_player = base.clone();
        taller_player.layout.player_bar_height += 10.0;
        let mask = RegionDirtyMask::between(&base, &taller_player);
        // 播放条高度同时改变内容区底部留白，因此内容区也需要重绘。
        assert_eq!(
            mask,
            RegionDirtyMask {
                content: true,
                player_bar: true,
                ..Default::default()
            }
        );

        let mut immersive = base.clone();
        immersive.lyrics_open = 0.4;
        immersive.immersive_background = metrics::surface();
        let mask = RegionDirtyMask::between(&base, &immersive);
        assert_eq!(
            mask,
            RegionDirtyMask {
                immersive: true,
                ..Default::default()
            }
        );

        let mut fullscreen = base.clone();
        fullscreen.layout.fullscreen = true;
        let mask = RegionDirtyMask::between(&base, &fullscreen);
        assert!(mask.sidebar && mask.titlebar && mask.content && mask.player_bar && mask.immersive);

        let mut dark = base.clone();
        dark.dark = true;
        let mask = RegionDirtyMask::between(&base, &dark);
        assert!(mask.sidebar && mask.titlebar && mask.content && mask.player_bar && mask.immersive);

        let mut rounded = base.clone();
        rounded.window_radius = 42;
        let mask = RegionDirtyMask::between(&base, &rounded);
        assert!(mask.sidebar && mask.titlebar && mask.content && mask.player_bar && mask.immersive);

        let mask = RegionDirtyMask::between(&base, &base);
        assert_eq!(mask, RegionDirtyMask::default());
    }
}
