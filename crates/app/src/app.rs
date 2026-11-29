//! 主窗口：标题栏、侧边栏、内容页、播放条与沉浸式播放页。
//!
//! 布局、尺寸与配色以 `linux_music_desktop.html` 为基准；网络与播放仍由
//! core 的服务层和播放控制器负责。

use std::collections::HashMap;
use std::time::{Duration, Instant};

mod auth;
mod close_action;
mod close_dialog;
mod data;
mod dialog;
pub mod host;
pub mod http;
mod immersive;
mod metrics;
mod motion;
mod playback;
mod player;
pub mod runtime;
mod sidebar;
pub mod state;
pub mod theme;
mod titlebar;
mod tray;
mod views;
pub(crate) mod window_rounding;

use gpui::base::{transition, Easing, Transition};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::scroll::{Scrollbar, ScrollbarAxis};
use gpui::component::select::{SearchableVec, SelectEvent, SelectState};
use gpui::component::{ActiveTheme, IndexPath};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, ease_out_quint, size, Animation, AnimationExt as _, App, AppContext as _, Bounds, Context,
    ElementId, Entity, FocusHandle, Focusable as _, FontWeight, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Render, RetainAllImageCache, ScrollHandle,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, Window,
    WindowAppearance, WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowOptions,
};
use reyalpcisum_core::library::model::Song;
use reyalpcisum_core::library::queue::RepeatMode;
use reyalpcisum_core::player::controller::{PlayerControllerCommand, PlayerControllerEvent};
use reyalpcisum_core::service::catalog::{CatalogAlbum, PageRequest, UserProfile};
use reyalpcisum_core::service::cookie::CookieStore;
use reyalpcisum_core::service::dto::{LikeRequest, SearchAlbum, SearchRequest, SearchType};
use reyalpcisum_core::service::music::{MusicService, ServiceError};
use reyalpcisum_core::service::profile::{CachedSession, ProfileStore};

// 所有参考稿像素都经过窗口缩放，窗口全屏/缩小时整体等比变化。
use self::metrics::sp as px;

use close_action::CloseAction;
use host::AppHost;
use state::{
    AuthState, LoginTab, NavPage, QrStatus, SearchFilter, SharedState, ThemeChoice, ViewState,
    SEARCH_PAGE_ALBUMS, SEARCH_PAGE_SONGS,
};

/// 首页各区块一次取几条。
const HOME_RECENT_LIMIT: u32 = 6;
const HOME_ALBUM_LIMIT: u32 = 6;

/// 活跃歌词换行时的一次平滑重定位；用户的滚动/按下会立即中断它。
#[derive(Clone, Copy)]
struct LyricsFollowAnim {
    from: f32,
    to: f32,
    started_at: Instant,
    duration: Duration,
}

pub struct AppView {
    query: Entity<InputState>,
    new_playlist_input: Entity<InputState>,
    playlists: Vec<String>,
    create_playlist_open: bool,
    /// 退出登录的二次确认弹窗。
    logout_confirm_open: bool,

    /// 标题栏用户区的下拉菜单。
    user_menu_open: bool,
    /// 会话状态：有 cookie 与服务端已确认登录是两件事。
    auth_state: AuthState,
    /// 当前 cookie 是否来自可刷新的账号登录（二维码 cookie 不可刷新）。
    session_refreshable: bool,
    /// 最小用户资料缓存；与 cookie 一起生效、一起清除。
    profile_store: Option<ProfileStore>,
    /// 登录页当前选中的方式、真实二维码会话和表单状态。
    login_tab: LoginTab,
    qr_status: QrStatus,
    qr_key: String,
    qr_image: Option<std::sync::Arc<gpui::Image>>,
    phone_code_mode: bool,
    login_busy: bool,
    captcha_sending: bool,
    captcha_sent: bool,
    login_error: Option<String>,
    login_revision: u64,
    captcha_revision: u64,
    login_account: Entity<InputState>,
    login_password: Entity<InputState>,
    login_code: Entity<InputState>,
    songs: Vec<Song>,
    /// 首页三块数据各自持有加载状态，避免一处失败拖垮整页。
    home_user: Option<UserProfile>,
    home_user_state: HomeLoadState,
    home_recent: Vec<Song>,
    home_recent_state: HomeLoadState,
    home_albums: Vec<CatalogAlbum>,
    home_albums_state: HomeLoadState,
    home_revision: u64,
    search_albums: Vec<SearchAlbum>,
    song_count: u64,
    album_count: u64,
    song_has_more: bool,
    album_has_more: bool,
    search_more_loading: bool,
    search_status: SearchStatus,
    search_query: String,
    search_filter: SearchFilter,
    search_song_cursor: usize,
    search_album_cursor: usize,
    last_search_scroll_load: Option<Instant>,
    search_revision: u64,
    selected_song_id: Option<u64>,
    playing: bool,
    nav: NavPage,
    playlist_name: String,
    view_history: Vec<ViewState>,
    history_index: usize,
    settings: HashMap<&'static str, bool>,
    /// 记住的关窗行为；为 Ask 时每次询问。
    close_preference: CloseAction,

    /// 主题偏好与已应用到组件主题的模式（避免每帧重复切换）。
    theme_choice: ThemeChoice,
    /// 托盘图标主题；跟随系统时与窗口外观一致。
    tray_theme_choice: ThemeChoice,
    applied_dark: Option<bool>,
    /// 设置页的下拉选择状态（跨帧持有，避免每帧重建菜单）。
    theme_select: Entity<SelectState<SearchableVec<&'static str>>>,
    tray_theme_select: Entity<SelectState<SearchableVec<&'static str>>>,
    close_action_select: Entity<SelectState<SearchableVec<&'static str>>>,
    output_device_select: Entity<SelectState<SearchableVec<&'static str>>>,
    shared: Entity<SharedState>,
    service: MusicService,
    /// 托盘“显示主面板”需要把焦点交回根视图。
    focus_handle: FocusHandle,

    /// 沉浸页歌词列表的滚动位置（滚动条隐藏，只保留滚动能力）。
    lyrics_scroll: ScrollHandle,
    /// 内容区滚动位置：搜索结果接近底部时自动加载下一页。
    content_scroll: ScrollHandle,
    /// 已发起自动定位的歌词行；只在活跃行变化时重新发起。
    centered_lyric: Option<usize>,
    /// 当前正在播放的歌词行；打断重定位时用来标记"这一行已经处理过"。
    active_lyric_index: Option<usize>,
    /// 正在进行的歌词重定位动画；用户滚动会直接清空它。
    lyrics_follow_anim: Option<LyricsFollowAnim>,
    images: Entity<RetainAllImageCache>,
    /// 长寿命宿主保存播放/托盘命令；窗口重建不中断播放。
    host: AppHost,
    search_task: Task<()>,
    home_task: Task<()>,
    favorite_task: Task<()>,
    qr_task: Task<()>,
    login_task: Task<()>,
    captcha_task: Task<()>,
    restore_task: Task<()>,
    toast_message: Option<String>,
    toast_visible: bool,
    toast_task: Task<()>,
    /// 侧边栏当前悬停的条目 key（驱动 320ms 背景/文字色过渡）。
    hovered_nav: Option<String>,
    /// 标题栏窗口按钮当前悬停的按钮 key（驱动 240ms 背景/图标色过渡）。
    hovered_control: Option<String>,
    /// 页面/播放条控件当前悬停的 key（驱动各控件的参考稿过渡）。
    hovered_page: Option<String>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Debug)]
enum SearchStatus {
    Idle,
    Loading,
    Failed(String),
}

/// 首页区块统一的加载状态。
#[derive(Clone, Debug)]
enum HomeLoadState {
    Idle,
    Loading,
    Ready,
    Failed(String),
}

impl AppView {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        shared: Entity<SharedState>,
        host: AppHost,
        service: MusicService,
    ) -> Self {
        let query = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search songs, albums, artists...")
                .clean_on_escape()
        });
        host.bind_view(cx.entity().downgrade());
        // 封面缓存保留所有已加载图片，窗口生命周期内不会淘汰。
        let images = RetainAllImageCache::new(cx);
        let focus_handle = cx.focus_handle().tab_stop(true);
        focus_handle.focus(window, cx);

        let subscription =
            cx.subscribe_in(&query, window, |this, state, event, _, cx| match event {
                InputEvent::PressEnter { .. } => {
                    let text = state.read(cx).value().to_string();
                    this.search_query = text.clone();
                    this.search_filter = SearchFilter::All;
                    this.go_to_view(NavPage::Search, None, cx);
                    this.start_search(text, cx);
                }
                InputEvent::Change | InputEvent::Focus | InputEvent::Blur => cx.notify(),
            });

        let new_playlist_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Playlist name")
                .default_value("New playlist")
        });
        let login_account =
            cx.new(|cx| InputState::new(window, cx).placeholder("Email or phone number"));
        let login_password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Password")
                .masked(true)
        });
        let login_code =
            cx.new(|cx| InputState::new(window, cx).placeholder("Verification code"));
        // 设置页下拉框的选中项需要跨帧保留，统一在这里创建状态。
        let mut select = |items: Vec<&'static str>, selected: usize| {
            cx.new(|cx| {
                SelectState::new(
                    SearchableVec::new(items),
                    Some(IndexPath::new(selected)),
                    window,
                    cx,
                )
            })
        };
        let close_preference = CloseAction::load();
        let theme_select = select(vec!["Light", "Dark", "Follow system"], 2);
        let tray_theme_select = select(vec!["Light", "Dark", "Follow system"], 2);
        let close_action_select = select(CloseAction::LABELS.to_vec(), close_preference.index());
        let output_device_select =
            select(vec!["System default", "Built-in speakers", "Headphones"], 0);
        let theme_subscription = cx.subscribe(
            &theme_select,
            |this, _, event: &SelectEvent<SearchableVec<&'static str>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    this.theme_choice = match *value {
                        "Dark" => ThemeChoice::Dark,
                        "Follow system" => ThemeChoice::System,
                        _ => ThemeChoice::Light,
                    };
                    cx.notify();
                }
            },
        );

        let tray_theme_subscription = cx.subscribe(
            &tray_theme_select,
            |this, _, event: &SelectEvent<SearchableVec<&'static str>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    this.tray_theme_choice = match *value {
                        "Dark" => ThemeChoice::Dark,
                        "Follow system" => ThemeChoice::System,
                        _ => ThemeChoice::Light,
                    };
                    cx.notify();
                }
            },
        );

        let close_action_subscription = cx.subscribe(
            &close_action_select,
            |this, _, event: &SelectEvent<SearchableVec<&'static str>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    let action = CloseAction::from_label(value);
                    this.close_preference = action;
                    action.save();
                    cx.notify();
                }
            },
        );

        let create_playlist_subscription =
            cx.subscribe_in(&new_playlist_input, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_new_playlist(cx);
                }
            });

        let login_subscription =
            cx.subscribe_in(&login_password, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_login(cx);
                }
            });
        let login_code_subscription =
            cx.subscribe_in(&login_code, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && this.phone_code_mode {
                    this.submit_login(cx);
                }
            });

        // 系统级关窗（Alt+F4 / 窗口管理器）也走同一份确认流程。
        let weak_view = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = weak_view.update(cx, |this, cx| this.request_close(window, cx));
            false
        });

        // 窗口失活（点击应用外部 / Alt-Tab）时关闭标题栏语境菜单。
        let activation_subscription = cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.close_user_menu(cx);
            }
        });

        let profile_store = ProfileStore::new(crate::APP_ID).ok();
        let has_cookie = service.has_cookie();
        let cached_session = profile_store
            .as_ref()
            .and_then(|store| store.load().ok())
            .flatten();
        let (auth_state, cached_profile, session_refreshable) = if !has_cookie {
            if let Some(store) = &profile_store {
                if let Err(error) = store.clear() {
                    eprintln!("Clearing orphaned session cache failed: {error}");
                }
            }
            (AuthState::SignedOut, None, false)
        } else if let Some(session) = cached_session {
            (AuthState::SignedIn, Some(session.profile), session.refreshable)
        } else {
            (AuthState::Restoring, None, false)
        };
        let cached_home_state = if cached_profile.is_some() {
            HomeLoadState::Ready
        } else {
            HomeLoadState::Idle
        };

        let mut view = Self {
            query,
            new_playlist_input,
            playlists: vec![
                "Recently Played".to_string(),
                "Chill".to_string(),
                "Focus".to_string(),
            ],
            create_playlist_open: false,
            logout_confirm_open: false,
            user_menu_open: false,
            auth_state,
            session_refreshable,
            profile_store,
            login_tab: LoginTab::Qr,
            qr_status: QrStatus::Idle,
            qr_key: String::new(),
            qr_image: None,
            phone_code_mode: false,
            login_busy: false,
            captcha_sending: false,
            captcha_sent: false,
            login_error: None,
            login_revision: 0,
            captcha_revision: 0,
            login_account,
            login_password,
            login_code,
            search_status: SearchStatus::Idle,
            search_query: String::new(),
            home_user: cached_profile,
            home_user_state: cached_home_state,
            home_recent: Vec::new(),
            home_recent_state: HomeLoadState::Idle,
            home_albums: Vec::new(),
            home_albums_state: HomeLoadState::Idle,
            home_revision: 0,
            songs: Vec::new(),
            search_albums: Vec::new(),
            song_count: 0,
            album_count: 0,
            song_has_more: false,
            album_has_more: false,
            search_more_loading: false,
            search_filter: SearchFilter::All,
            search_song_cursor: 0,
            search_album_cursor: 0,
            last_search_scroll_load: None,
            search_revision: 0,
            selected_song_id: None,
            playing: false,
            nav: NavPage::Home,
            playlist_name: "Recently Played".to_string(),
            view_history: vec![ViewState {
                nav: NavPage::Home,
                playlist: None,
                query: String::new(),
                filter: SearchFilter::All,
            }],
            history_index: 0,
            settings: HashMap::from([
                ("settings-autoplay", true),
                ("settings-normalize", false),
                ("settings-crossfade", false),
                ("settings-compact", false),
                ("settings-history", true),
                ("settings-clear-history", false),
                ("settings-remember-close", false),
            ]),
            close_preference,
            theme_select,
            tray_theme_select,
            close_action_select,
            output_device_select,
            theme_choice: ThemeChoice::System,
            tray_theme_choice: ThemeChoice::System,
            applied_dark: None,
            shared,
            service,
            focus_handle,
            lyrics_scroll: ScrollHandle::new(),
            content_scroll: ScrollHandle::new(),
            centered_lyric: None,
            active_lyric_index: None,
            lyrics_follow_anim: None,
            images,
            host,
            search_task: Task::ready(()),
            home_task: Task::ready(()),
            favorite_task: Task::ready(()),
            qr_task: Task::ready(()),
            login_task: Task::ready(()),
            captcha_task: Task::ready(()),
            restore_task: Task::ready(()),
            toast_message: None,
            toast_visible: false,
            toast_task: Task::ready(()),
            hovered_nav: None,
            hovered_control: None,
            hovered_page: None,
            _subscriptions: vec![
                subscription,
                create_playlist_subscription,
                login_subscription,
                login_code_subscription,
                theme_subscription,
                tray_theme_subscription,
                close_action_subscription,
                activation_subscription,
            ],
        };
        view.restore_session(cx);
        view
    }

    /// 首页三个区块在 tokio 运行时并发请求，结果回到主线程视图各自更新。
    /// 已缓存的头像与昵称会保留到服务端确认，避免启动时闪烁。
    fn load_home(&mut self, cx: &mut Context<Self>) {
        self.home_revision += 1;
        let revision = self.home_revision;
        self.home_recent.clear();
        self.home_albums.clear();
        // Restoring 也需要发起校验请求，只有明确的 SignedOut 才跳过。
        if self.auth_state == AuthState::SignedOut {
            self.home_user = None;
            self.home_user_state = HomeLoadState::Idle;
            self.home_recent_state = HomeLoadState::Idle;
            self.home_albums_state = HomeLoadState::Idle;
            cx.notify();
            return;
        }
        self.home_user_state = HomeLoadState::Loading;
        self.home_recent_state = HomeLoadState::Loading;
        self.home_albums_state = HomeLoadState::Loading;
        cx.notify();

        let service = self.service.clone();
        let (user_tx, user_rx) = tokio::sync::oneshot::channel();
        let (recent_tx, recent_rx) = tokio::sync::oneshot::channel();
        let (albums_tx, albums_rx) = tokio::sync::oneshot::channel();

        let user_service = service.clone();
        runtime::handle().spawn(async move {
            let result = user_service.login_status().await;
            let _ = user_tx.send(result);
        });
        let recent_service = service.clone();
        runtime::handle().spawn(async move {
            let result = recent_service
                .recently_played_songs(HOME_RECENT_LIMIT)
                .await;
            let _ = recent_tx.send(result);
        });
        runtime::handle().spawn(async move {
            let request = PageRequest::new(HOME_ALBUM_LIMIT, 0);
            let result = service.favorited_albums(&request).await;
            let _ = albums_tx.send(result);
        });

        self.home_task = cx.spawn(async move |this, cx| {
            let user = match user_rx.await {
                Ok(result) => result,
                Err(_) => Err(ServiceError::Request(
                    "Login status request was cancelled".into(),
                )),
            };
            let recent = match recent_rx.await {
                Ok(result) => result,
                Err(_) => Err(ServiceError::Request(
                    "Recent plays request was cancelled".into(),
                )),
            };
            let albums = match albums_rx.await {
                Ok(result) => result,
                Err(_) => Err(ServiceError::Request(
                    "Saved albums request was cancelled".into(),
                )),
            };
            let _ = this.update(cx, |view, cx| {
                if view.home_revision != revision {
                    return;
                }
                let mut invalid_session = false;
                match user {
                    Ok(Some(profile)) => {
                        let session =
                            CachedSession::new(profile.clone(), view.session_refreshable);
                        if let Some(store) = &view.profile_store {
                            if let Err(error) = store.save(&session) {
                                eprintln!("Saving session cache failed: {error}");
                            }
                        }
                        view.home_user = Some(profile);
                        view.home_user_state = HomeLoadState::Ready;
                        view.auth_state = AuthState::SignedIn;
                    }
                    Ok(None) => invalid_session = true,
                    Err(error) => {
                        if matches!(error, ServiceError::AuthRequired(_)) {
                            invalid_session = true;
                        } else {
                            eprintln!("Home profile failed: {error}");
                            view.home_user_state = HomeLoadState::Failed(error.to_string());
                        }
                    }
                }
                match recent {
                    Ok(songs) => {
                        view.home_recent = songs;
                        view.home_recent_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        if matches!(error, ServiceError::AuthRequired(_)) {
                            invalid_session = true;
                        } else {
                            eprintln!("Recent plays failed: {error}");
                            view.home_recent_state = HomeLoadState::Failed(error.to_string());
                        }
                    }
                }
                match albums {
                    Ok(albums) => {
                        view.home_albums = albums;
                        view.home_albums_state = HomeLoadState::Ready;
                    }
                    Err(error) => {
                        if matches!(error, ServiceError::AuthRequired(_)) {
                            invalid_session = true;
                        } else {
                            eprintln!("Saved albums failed: {error}");
                            view.home_albums_state = HomeLoadState::Failed(error.to_string());
                        }
                    }
                }
                if invalid_session {
                    view.invalidate_session();
                }
                cx.notify();
            });
        });
    }

    /// cookie 失效或用户退出：清掉内存状态、cookie 与资料缓存。
    fn invalidate_session(&mut self) {
        self.auth_state = AuthState::SignedOut;
        self.session_refreshable = false;
        self.home_user = None;
        self.home_user_state = HomeLoadState::Idle;
        self.home_recent.clear();
        self.home_recent_state = HomeLoadState::Idle;
        self.home_albums.clear();
        self.home_albums_state = HomeLoadState::Idle;
        if let Some(store) = &self.profile_store {
            if let Err(error) = store.clear() {
                eprintln!("Clearing session cache failed: {error}");
            }
        }
        if let Err(error) = self.service.clear_cookie() {
            eprintln!("Clearing expired session failed: {error}");
        }
    }

    pub(super) fn go_to_view(
        &mut self,
        nav: NavPage,
        playlist: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let (query, filter) = if nav == NavPage::Search && !self.search_query.is_empty() {
            (self.search_query.clone(), self.search_filter)
        } else {
            (String::new(), SearchFilter::All)
        };
        let next = ViewState {
            nav,
            playlist: playlist.map(str::to_string),
            query,
            filter,
        };
        if next == self.view_history[self.history_index] {
            return;
        }

        self.view_history.truncate(self.history_index + 1);
        self.view_history.push(next);
        self.history_index = self.view_history.len() - 1;
        let current = self.view_history[self.history_index].clone();
        self.apply_view(&current);
        cx.notify();
    }

    fn apply_view(&mut self, view: &ViewState) {
        self.nav = view.nav;
        self.playlist_name = view
            .playlist
            .clone()
            .unwrap_or_else(|| "Recently Played".to_string());
        self.search_query = view.query.clone();
        self.search_filter = view.filter;
    }

    pub(super) fn step_history(&mut self, delta: isize, cx: &mut Context<Self>) {
        let target = self.history_index as isize + delta;
        if target < 0 || target >= self.view_history.len() as isize {
            return;
        }
        self.history_index = target as usize;
        let view = self.view_history[self.history_index].clone();
        self.apply_view(&view);
        cx.notify();
    }

    pub(super) fn history_back_available(&self) -> bool {
        self.history_index > 0
    }

    pub(super) fn history_forward_available(&self) -> bool {
        self.history_index + 1 < self.view_history.len()
    }

    pub(super) fn open_create_playlist(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.new_playlist_input.update(cx, |state, cx| {
            state.set_value("New playlist", window, cx);
            state.focus(window, cx);
        });
        self.create_playlist_open = true;
        cx.notify();
    }

    fn submit_new_playlist(&mut self, cx: &mut Context<Self>) {
        let name = self.new_playlist_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        if !self.playlists.contains(&name) {
            self.playlists.push(name.clone());
        }
        self.create_playlist_open = false;
        self.go_to_view(NavPage::Playlist, Some(&name), cx);
        self.show_preview_toast(format!("Created playlist · {name}"), cx);
    }

    fn render_create_playlist_dialog(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let cancel = dialog::dialog_button(
            cx,
            "create-playlist-cancel",
            "Cancel",
            dialog::DialogAction::Cancel,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.create_playlist_open = false;
            cx.notify();
        }));
        let confirm = dialog::dialog_button(
            cx,
            "create-playlist-confirm",
            "Create",
            dialog::DialogAction::Primary,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.submit_new_playlist(cx);
        }));

        div()
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .right(px(0.0))
            .bottom(px(0.0))
            .flex()
            .items_center()
            .justify_center()
            .bg(metrics::alpha(0x00000033))
            .occlude()
            .child(
                dialog::dialog_surface(1.0)
                    .child(
                        div()
                            .text_size(metrics::text_px(17.0))
                            .font_weight(FontWeight(650.0))
                            .text_color(metrics::text())
                            .child("New playlist"),
                    )
                    .child(
                        Input::new(&self.new_playlist_input)
                            .w_full()
                            .text_size(metrics::text_px(13.0)),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(12.0))
                            .child(cancel)
                            .child(confirm),
                    ),
            )
    }

    fn render_logout_confirm_dialog(
        &self,
        progress: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let cancel =
            dialog::dialog_button(cx, "logout-cancel", "Cancel", dialog::DialogAction::Cancel)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.logout_confirm_open = false;
                    cx.notify();
                }));
        let confirm = dialog::dialog_button(
            cx,
            "logout-confirm",
            "Sign out",
            dialog::DialogAction::Destructive,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.confirm_logout(cx);
        }));

        dialog::confirm_dialog(
            "Sign out?",
            "This will sign out of the current account and clear your saved session.",
            cancel,
            confirm,
            progress,
        )
    }

    pub(super) fn open_logout_confirm(&mut self, cx: &mut Context<Self>) {
        self.user_menu_open = false;
        self.logout_confirm_open = true;
        cx.notify();
    }

    pub(super) fn toggle_user_menu(&mut self, cx: &mut Context<Self>) {
        self.user_menu_open = !self.user_menu_open;
        cx.notify();
    }

    pub(super) fn close_user_menu(&mut self, cx: &mut Context<Self>) {
        if self.user_menu_open {
            self.user_menu_open = false;
            cx.notify();
        }
    }

    fn confirm_logout(&mut self, cx: &mut Context<Self>) {
        self.perform_logout(cx);
    }

    /// 关窗入口：询问框已打开时直接关主窗口，否则按偏好执行。
    pub(super) fn request_close(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.host.close_dialog_is_open() {
            self.host.close_main_window(cx);
            return;
        }
        match self.close_preference {
            CloseAction::Ask => self.host.open_close_dialog(cx),
            CloseAction::Quit => self.host.quit(cx),
            CloseAction::Minimize => self.host.close_main_window(cx),
        }
    }

    pub(super) fn open_sign_in(&mut self, cx: &mut Context<Self>) {
        self.close_user_menu(cx);
        if self.nav != NavPage::Login {
            self.go_to_view(NavPage::Login, None, cx);
        }
        if self.login_tab == LoginTab::Qr {
            self.start_qr_login(cx);
        }
    }


    pub(super) fn show_preview_toast(
        &mut self,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.toast_message = Some(message.into());
        self.toast_visible = true;
        self.toast_task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |view, cx| {
                view.toast_visible = false;
                cx.notify();
            });
            // 等淡出动画结束后再移除文本。
            cx.background_executor()
                .timer(Duration::from_millis(220))
                .await;
            let _ = this.update(cx, |view, cx| {
                view.toast_message = None;
                cx.notify();
            });
        });
        cx.notify();
    }

    /// 播放事件写入共享状态，主窗口和沉浸式播放页都会收到通知。
    pub(super) fn apply_playback_event(
        &mut self,
        event: PlayerControllerEvent,
        cx: &mut Context<Self>,
    ) {
        // 只有会改变托盘标题/菜单的事件才回写，避免每帧 D-Bus 往返。
        let sync_tray = matches!(
            &event,
            PlayerControllerEvent::StateChanged { .. }
                | PlayerControllerEvent::TrackInfoChanged { .. }
                | PlayerControllerEvent::RepeatModeChanged { .. }
        );

        if let PlayerControllerEvent::CurrentSongChanged {
            song_id: Some(song_id),
        } = &event
        {
            self.selected_song_id = Some(*song_id);
        }
        // 换曲时旧的进度预览已经无意义。
        if matches!(event, PlayerControllerEvent::CurrentSongChanged { .. }) {
            self.shared.update(cx, |shared, cx| {
                if shared.scrub_preview().is_some() {
                    shared.set_scrub_preview(None);
                    shared.set_scrub_dragging(false);
                    cx.notify();
                }
            });
        }
        if let PlayerControllerEvent::StateChanged { state } = &event {
            self.playing = state.is_playing();
        }
        // 播放内核回传的音量写回乐观值（拖拽中不回写，否则会把 UI 拉回旧值）。
        if let PlayerControllerEvent::VolumeChanged { volume } = &event {
            let volume = *volume;
            self.shared.update(cx, |shared, cx| {
                if !shared.volume_dragging() && shared.display_volume() != volume {
                    shared.set_display_volume(volume);
                    cx.notify();
                }
            });
        }
        // 拖动进度条松手后，等播放位置落到目标附近再清掉预览，避免回跳。
        if let PlayerControllerEvent::PositionChanged { position } = &event {
            let position = *position;
            self.shared.update(cx, |shared, cx| {
                if let Some((_, target)) = shared.scrub_preview() {
                    if !shared.scrub_dragging()
                        && position.abs_diff(target) <= Duration::from_millis(2000)
                    {
                        shared.set_scrub_preview(None);
                        cx.notify();
                    }
                }
            });
        }
        self.shared.update(cx, |shared, cx| {
            shared.player_mut().apply(event);
            cx.notify();
        });
        if sync_tray {
            let shared = self.shared.read(cx);
            let player = shared.player();
            let title = player
                .track()
                .map(|track| track.title().to_string())
                .unwrap_or_else(|| "Reyalpcisum".to_string());
            self.host
                .tray_sync(player.state().is_playing(), &title, player.repeat());
        }
        cx.notify();
    }

    fn start_search(&mut self, query: String, cx: &mut Context<Self>) {
        let keywords = query.trim().to_string();
        if keywords.is_empty() {
            return;
        }

        self.search_query = keywords.clone();
        self.search_filter = SearchFilter::All;
        self.search_song_cursor = 0;
        self.search_album_cursor = 0;
        self.songs.clear();
        self.search_albums.clear();
        self.song_count = 0;
        self.album_count = 0;
        self.song_has_more = false;
        self.album_has_more = false;
        self.search_revision += 1;
        let revision = self.search_revision;
        self.search_status = SearchStatus::Loading;
        cx.notify();

        let service = self.service.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let song_request =
            SearchRequest::new(keywords.clone()).with_limit(SEARCH_PAGE_SONGS as u32);
        let album_request = SearchRequest::new(keywords)
            .with_limit(SEARCH_PAGE_ALBUMS as u32)
            .with_kind(SearchType::Album);
        runtime::handle().spawn(async move {
            let songs = service.search(&song_request).await;
            let albums = service.search(&album_request).await;
            let _ = sender.send((songs, albums));
        });

        self.search_task = cx.spawn(async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(_) => (
                    Err(ServiceError::Request("Search request was cancelled".into())),
                    Err(ServiceError::Request("Search request was cancelled".into())),
                ),
            };
            let _ = this.update(cx, |view, cx| {
                if view.search_revision != revision {
                    return;
                }
                match result {
                    (Ok(songs), Ok(albums)) => {
                        view.song_count = songs.song_count;
                        view.album_count = albums.album_count;
                        view.song_has_more = songs
                            .has_more
                            .unwrap_or(view.song_count > songs.songs.len() as u64);
                        view.album_has_more = albums
                            .has_more
                            .unwrap_or(view.album_count > albums.albums.len() as u64);
                        view.search_song_cursor = songs.songs.len();
                        view.search_album_cursor = albums.albums.len();
                        view.songs = songs.songs;
                        view.search_albums = albums.albums;
                        view.search_status = SearchStatus::Idle;
                    }
                    (Err(error), _) | (_, Err(error)) => {
                        eprintln!("Search failed: {error}");
                        view.search_status = SearchStatus::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    /// 内容区是否已接近底部（对齐参考稿 `maybeLoadMore` 的 160px 预加载距离）。
    fn search_near_bottom(&self) -> bool {
        let offset = self.content_scroll.offset().y;
        let max = self.content_scroll.max_offset().y;
        // GPUI 的滚动偏移是负值，`max + offset` 即离底部还剩多少。
        max + offset <= px(160.0)
    }

    /// 单曲/专辑 tab 的搜索结果是滚动加载的，这里推进一页游标。
    /// 返回是否真的前进了（到底后返回 false，避免自动填充死循环）。
    fn advance_search_cursor(
        &mut self,
        filter: Option<SearchFilter>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.nav != NavPage::Search || self.search_more_loading {
            return false;
        }

        let (kind, limit, offset, has_more, total) = match filter.unwrap_or(self.search_filter) {
            SearchFilter::Songs => (
                SearchType::Single,
                SEARCH_PAGE_SONGS as u32,
                self.search_song_cursor as u32,
                self.song_has_more,
                self.song_count,
            ),
            SearchFilter::Albums => (
                SearchType::Album,
                SEARCH_PAGE_ALBUMS as u32,
                self.search_album_cursor as u32,
                self.album_has_more,
                self.album_count,
            ),
            SearchFilter::All => return false,
        };
        if !has_more || offset as u64 >= total {
            return false;
        }

        self.search_more_loading = true;
        self.last_search_scroll_load = Some(Instant::now());
        let revision = self.search_revision;
        let request = SearchRequest::new(self.search_query.clone())
            .with_limit(limit)
            .with_offset(offset)
            .with_kind(kind);
        let service = self.service.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        runtime::handle().spawn(async move {
            let result = service.search(&request).await;
            let _ = sender.send((kind, result));
        });

        self.search_task = cx.spawn(async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(_) => (
                    kind,
                    Err(ServiceError::Request("Search request was cancelled".into())),
                ),
            };
            let _ = this.update(cx, |view, cx| {
                view.search_more_loading = false;
                if view.search_revision != revision {
                    return;
                }
                match result {
                    (SearchType::Single, Ok(result)) => {
                        let added = result.songs.len();
                        let total = result.song_count;
                        view.song_has_more = result
                            .has_more
                            .unwrap_or(total > (offset as usize + added) as u64);
                        view.song_count = total;
                        view.songs.extend(result.songs);
                        view.search_song_cursor += added;
                        view.search_status = SearchStatus::Idle;
                    }
                    (SearchType::Album, Ok(result)) => {
                        let added = result.albums.len();
                        let total = result.album_count;
                        view.album_has_more = result
                            .has_more
                            .unwrap_or(total > (offset as usize + added) as u64);
                        view.album_count = total;
                        view.search_albums.extend(result.albums);
                        view.search_album_cursor += added;
                        view.search_status = SearchStatus::Idle;
                    }
                    (_, Err(error)) => {
                        eprintln!("Search more failed: {error}");
                        view.search_status = SearchStatus::Failed(error.to_string());
                    }
                    _ => {}
                }
                cx.notify();
            });
        });
        true
    }

    /// 滚动监听：位置到阈值就推进一页（不看滚动方向，向上滚也允许多加载）。
    fn maybe_load_search_more(&mut self, cx: &mut Context<Self>) {
        if !self.search_near_bottom() {
            return;
        }
        if self
            .last_search_scroll_load
            .is_some_and(|at| at.elapsed() < Duration::from_millis(250))
        {
            return;
        }
        self.advance_search_cursor(None, cx);
    }

    /// 当前 tab 是否还有下一页可加载。
    fn search_can_advance(&self, filter: Option<SearchFilter>) -> bool {
        match filter.unwrap_or(self.search_filter) {
            SearchFilter::Songs => {
                self.song_has_more && (self.search_song_cursor as u64) < self.song_count
            }
            SearchFilter::Albums => {
                self.album_has_more && (self.search_album_cursor as u64) < self.album_count
            }
            SearchFilter::All => false,
        }
    }

    /// 刚切到单曲/专辑 tab 时内容可能还没填满视口，参考稿会继续加载直到
    /// 哨兵离开可视区。回调在下一帧执行，那时才能拿到新内容的高度，所以先
    /// 等两帧再检查。
    fn schedule_search_fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.on_next_frame(window, |_this, window, cx| {
            cx.on_next_frame(window, |this, window, cx| {
                this.fill_search_results(window, cx);
            });
        });
    }

    fn fill_search_results(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.nav != NavPage::Search
            || !self.search_can_advance(None)
            || !self.search_near_bottom()
        {
            return;
        }
        if self.advance_search_cursor(None, cx) {
            // 继续下一帧填充，直到内容超出一屏或游标到底。
            cx.on_next_frame(window, |this, window, cx| {
                this.fill_search_results(window, cx);
            });
        }
    }

    /// 点击搜索框以外的位置时让它失焦（参考稿依赖浏览器原生焦点行为）。
    fn blur_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focused = self.query.read(cx).focus_handle(cx).is_focused(window);
        if !focused {
            return;
        }
        window.blur(cx);
        cx.notify();
    }

    /// 用户滚动/按下歌词：立即中断进行中的重定位动画。
    ///
    /// 程序化居中走 `ScrollHandle::set_offset`，不产生 `ScrollEvent`，
    /// 因此这里只响应真实的滚轮/触控滚动与按下。把 `centered_lyric` 标成
    /// 当前行，避免同一行在下一帧又触发一次居中。
    pub(super) fn interrupt_lyrics_follow(&mut self) {
        if self.lyrics_follow_anim.take().is_some()
            || self.centered_lyric != self.active_lyric_index
        {
            self.centered_lyric = self.active_lyric_index;
        }
    }

    fn send_command(&self, command: PlayerControllerCommand) {
        let _ = self.host.commands.send(command);
    }

    fn play_song_id(&mut self, song_id: u64) {
        if !self.songs.iter().any(|song| song.id() == song_id) {
            return;
        }
        let song_ids = self.songs.iter().map(Song::id).collect();
        let start_url = self
            .songs
            .iter()
            .find(|song| song.id() == song_id)
            .and_then(|song| song.audio_url().map(str::to_string));
        self.selected_song_id = Some(song_id);
        self.send_command(PlayerControllerCommand::PlayQueueAt {
            song_ids,
            start_song_id: song_id,
            start_url,
        });
    }

    fn toggle_playback(&self) {
        let command = if self.playing {
            PlayerControllerCommand::Pause
        } else {
            PlayerControllerCommand::Resume
        };
        self.send_command(command);
    }

    fn cycle_repeat(&self, cx: &Context<Self>) {
        let mode = match self.shared.read(cx).player().repeat() {
            RepeatMode::None => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::None,
        };
        self.send_command(PlayerControllerCommand::SetRepeat { mode });
    }

    /// 托盘菜单只发命令；状态仍由视图的播放事件回写。
    fn handle_tray_command(
        &mut self,
        command: tray::TrayCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            tray::TrayCommand::ShowMainWindow { token } => {
                // 把 SNI 给的用户手势 token 交给 GPUI；compositor 才允许激活/恢复窗口。
                if let Some(token) = token {
                    window.set_activation_token(token);
                }
                window.activate_window();
                self.focus_handle.focus(window, cx);
            }
            tray::TrayCommand::TogglePlayback => self.toggle_playback(),
            tray::TrayCommand::Previous => {
                self.send_command(PlayerControllerCommand::Previous);
            }
            tray::TrayCommand::Next => self.send_command(PlayerControllerCommand::Next),
            tray::TrayCommand::ToggleRepeat => self.cycle_repeat(cx),
            tray::TrayCommand::AddFavorite => self.add_favorite(cx),
            tray::TrayCommand::Quit => self.host.open_close_dialog(cx),
        }
    }

    /// 托盘“加入喜欢”：没有当前歌曲时给出明确提示。
    fn add_favorite(&mut self, cx: &mut Context<Self>) {
        let Some(song_id) = self.shared.read(cx).player().song_id() else {
            self.show_preview_toast("No song is playing", cx);
            return;
        };
        let service = self.service.clone();
        let view = cx.entity().downgrade();
        self.show_preview_toast("Adding to favorites…", cx);
        self.favorite_task = cx.spawn(async move |_, cx| {
            let result = runtime::scope(service.like_song(&LikeRequest::new(song_id))).await;
            let _ = view.update(cx, |this, cx| {
                let message = match result {
                    Ok(()) => "Added to favorites".to_string(),
                    Err(ServiceError::Api { code: 301, .. }) => {
                        "Sign in to Netease Cloud Music first".to_string()
                    }
                    Err(error) => format!("Could not add to favorites: {error}"),
                };
                this.show_preview_toast(message, cx);
            });
        });
    }

    fn setting_enabled(&self, key: &'static str) -> bool {
        self.settings.get(key).copied().unwrap_or(false)
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 主题：下拉选择即时生效；"跟随系统" 跟随窗口的明暗外观。
        let dark = match self.theme_choice {
            ThemeChoice::Light => false,
            ThemeChoice::Dark => true,
            ThemeChoice::System => window.appearance() == WindowAppearance::Dark,
        };
        metrics::set_dark(dark);
        // 托盘主题独立选择；"跟随系统" 与窗口外观保持一致。
        let tray_dark = match self.tray_theme_choice {
            ThemeChoice::Light => false,
            ThemeChoice::Dark => true,
            ThemeChoice::System => window.appearance() == WindowAppearance::Dark,
        };
        self.host.tray_set_theme(tray_dark);
        if self.applied_dark != Some(dark) {
            self.applied_dark = Some(dark);
            theme::apply_mode(dark, cx);
            self.host.tray_set_theme(dark);
        }

        // 本帧整体等比缩放：窗口全屏/变大时字号、间距与控件一起放大。
        metrics::set_window_scale(metrics::window_scale(window));
        let layout = metrics::Layout::from_window(window);

        // 窗口变大后单曲/专辑结果可能又装不满视口，继续按游标补充。
        if self.nav == NavPage::Search && self.search_can_advance(None) && self.search_near_bottom()
        {
            self.schedule_search_fill(window, cx);
        }

        // 沉浸式播放页：对齐 HTML 的 480ms 上滑/下滑。
        let lyrics_open = transition(
            ("immersive-lyrics", "open"),
            if self.shared.read(cx).show_lyrics() {
                1.0_f32
            } else {
                0.0_f32
            },
            Transition::new(Duration::from_millis(480)).easing(Easing::CubicBezier {
                x1: 0.25,
                y1: 0.1,
                x2: 0.25,
                y2: 1.0,
            }),
            window,
            cx,
        );
        // Toast：对齐 HTML 的 220ms 淡入/淡出 + 8px 上浮。
        let toast_open = transition(
            ("app-toast", "open"),
            if self.toast_visible { 1.0_f32 } else { 0.0_f32 },
            Transition::new(Duration::from_millis(220)).easing(Easing::CubicBezier {
                x1: 0.25,
                y1: 0.1,
                x2: 0.25,
                y2: 1.0,
            }),
            window,
            cx,
        );
        let toast = self.toast_message.as_deref().map(|message| {
            div()
                .absolute()
                .bottom(px(32.0 + (1.0 - toast_open) * 8.0))
                .left(px(0.0))
                .right(px(0.0))
                .flex()
                .justify_center()
                .opacity(toast_open)
                .child(
                    div()
                        .rounded_full()
                        .bg(metrics::dark_surface())
                        .text_color(metrics::cover_white())
                        .shadow_xs()
                        .px(px(14.0))
                        .py(px(8.0))
                        .text_size(metrics::text_px(11.0))
                        .child(message.to_string()),
                )
        });
        // 确认对话框：220ms 淡入 + 10px 上浮，统一丝滑减速曲线。
        let confirm_dialog_open = transition(
            ("dialog-confirm", "open"),
            if self.logout_confirm_open {
                1.0_f32
            } else {
                0.0_f32
            },
            Transition::new(Duration::from_millis(220)).easing(Easing::CubicBezier {
                x1: 0.25,
                y1: 0.1,
                x2: 0.25,
                y2: 1.0,
            }),
            window,
            cx,
        );

        // 沉浸页完全展开后，把背后的常规界面透明化：覆盖层圆角的抗锯齿
        // 不再叠在浅色标题栏/播放条上，四角就不会出现白边。
        let immersive_open = lyrics_open >= 0.999;
        let root_background = if immersive_open {
            data::immersive_tint(self.shared.read(cx).player().track())
        } else {
            metrics::surface()
        };
        let root = div()
            .relative()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .track_focus(&self.focus_handle)
            .bg(root_background)
            .text_color(cx.theme().foreground)
            // 参考稿的搜索框靠浏览器原生焦点失焦；GPUI 需要手动处理：
            // 点击任意非搜索框位置时让输入框失焦（搜索框自身会 stop_propagation）。
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.blur_search(window, cx);
                    this.close_user_menu(cx);
                }),
            )
            .child(self.render_titlebar(&layout, immersive_open, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .when(immersive_open, |el| el.opacity(0.0))
                    .child(self.render_sidebar(&layout, window, cx))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .child(
                                div()
                                    .id("app-content-scroll")
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.content_scroll)
                                    // 对齐参考稿：结果接近底部时自动加载下一页。
                                    .on_scroll(cx.listener(|this, _: &gpui::ScrollEvent, _, cx| {
                                        this.maybe_load_search_more(cx);
                                    }))
                                    .when(!layout.fullscreen, |el| {
                                        el.rounded_br(window_rounding::radius())
                                    })
                                    .px(px(layout.content_padding_x))
                                    .pt(px(layout.content_padding_top))
                                    .pb(px(layout.content_padding_bottom))
                                    .child(
                                        div()
                                            .w_full()
                                            .child(self.render_page(window, cx))
                                            // 对齐 HTML `.page`：320ms 淡入 + 5px 上移。
                                            .with_animation(
                                                ElementId::Name(
                                                    format!(
                                                        "page-{}-{}",
                                                        self.nav.label(),
                                                        self.playlist_name
                                                    )
                                                    .into(),
                                                ),
                                                Animation::new(Duration::from_millis(320))
                                                    .with_easing(ease_out_quint()),
                                                |el, delta| {
                                                    el.opacity(0.65 + 0.35 * delta)
                                                        .top(px(5.0 * (1.0 - delta)))
                                                },
                                            ),
                                    ),
                            )
                            // 滚动条必须放在滚动容器外面：放到里面会跟着内容一起滚走。
                            .child(
                                div().absolute().inset_0().child(
                                    Scrollbar::new(&self.content_scroll)
                                        .id("app-content-scrollbar")
                                        .axis(ScrollbarAxis::Vertical)
                                        .viewport_from_layout(),
                                ),
                            ),
                    ),
            )
            .child(self.render_player_bar(&layout, immersive_open, window, cx))
            .when(lyrics_open > 0.0, |el| {
                el.child(self.render_fullscreen_lyrics(window, cx, lyrics_open))
            })
            .when(self.create_playlist_open, |el| {
                el.child(self.render_create_playlist_dialog(cx))
            })
            .when(confirm_dialog_open > 0.0, |el| {
                el.child(self.render_logout_confirm_dialog(confirm_dialog_open, cx))
            })
            .when_some(toast, |el, toast| el.child(toast));
        window_rounding::round_untiled(root, window)
    }
}

/// 打开主窗口。托盘激活 token 由 `Window::set_activation_token` 运行时注入。
pub(crate) fn open_main_window(
    cx: &mut App,
    host: AppHost,
    token: Option<String>,
) -> anyhow::Result<gpui::WindowHandle<AppView>> {
    let shared = host.shared.clone();
    let service = host.service.clone();
    let bounds = Bounds::centered(None, size(px(1480.0), px(940.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(800.0), px(600.0))),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some("reyalpcisum".to_string()),
        ..Default::default()
    };

    let host_for_view = host.clone();
    let result = cx.open_window(options, move |window, cx| {
        if let Some(token) = token.clone() {
            window.set_activation_token(token);
        }
        cx.new(|cx| AppView::new(window, cx, shared, host_for_view.clone(), service))
    });
    if let Ok(handle) = &result {
        let main_id = handle.window_id();
        let host_for_close = host;
        std::mem::forget(cx.on_window_closed(move |cx, id| {
            if id == main_id {
                host_for_close.close_dialog_window(cx);
            }
        }));
    }
    result
}

pub(crate) fn restored_service() -> MusicService {
    let Ok(store) = CookieStore::new("reyalpcisum") else {
        return MusicService::new(None);
    };
    MusicService::from_cookie_store(store).unwrap_or_else(|_| MusicService::new(None))
}
