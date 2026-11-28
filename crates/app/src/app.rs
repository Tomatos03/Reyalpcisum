//! 基础界面：侧边栏、搜索、歌曲列表和底部播放条。
//!
//! 视图只保存展示状态；网络与播放命令分别交给服务层和播放控制器。

mod cover;
pub mod http;
mod playback;
pub mod runtime;
pub mod theme;

use std::rc::Rc;
use std::time::Duration;

use gpui::base::{h_flex, Disableable as _, Selectable as _, StyledExt as _};
use gpui::component::input::{Input, InputEvent, InputState};

use gpui::component::{
    button::{Button, ButtonVariants as _},
    progress::Progress,
    v_virtual_list, ActiveTheme, Icon, IconName, Sizable as _,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, img, px, size, AnyElement, AppContext as _, Context, Entity, InteractiveElement as _,
    IntoElement, ObjectFit, ParentElement as _, Render, Styled as _, StyledImage as _,
    Subscription, Task, Window,
};
use reyalpcisum_core::library::model::{Lyric, Song};
use reyalpcisum_core::library::queue::RepeatMode;
use reyalpcisum_core::player::controller::{PlayerControllerCommand, PlayerControllerEvent};
use reyalpcisum_core::player::model::{PlaybackState, TrackInfo};
use reyalpcisum_core::service::cookie::CookieStore;
use reyalpcisum_core::service::dto::SearchRequest;
use reyalpcisum_core::service::music::{MusicService, ServiceError};
use tokio::sync::mpsc::{self, UnboundedSender};

pub struct AppView {
    query: Entity<InputState>,
    songs: Vec<Song>,
    search_status: SearchStatus,
    search_revision: u64,
    selected_song_id: Option<u64>,
    player: PlayerSnapshot,
    service: MusicService,
    images: Entity<cover::RecentImageCache>,
    command_tx: UnboundedSender<PlayerControllerCommand>,
    search_task: Task<()>,
    _playback_task: Task<()>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Debug)]
enum SearchStatus {
    Idle,
    Loading,
    Failed(String),
}

#[derive(Clone, Debug)]
struct PlayerSnapshot {
    state: PlaybackState,
    song_id: Option<u64>,
    track: Option<TrackInfo>,
    position: Duration,
    duration: Duration,
    volume: u32,
    repeat: RepeatMode,
    shuffle: bool,
    lyric: Lyric,
    error: Option<String>,
}

impl PlayerSnapshot {
    fn new() -> Self {
        Self {
            state: PlaybackState::Idle,
            song_id: None,
            track: None,
            position: Duration::ZERO,
            duration: Duration::ZERO,
            volume: 100,
            repeat: RepeatMode::All,
            shuffle: false,
            lyric: Lyric::default(),
            error: None,
        }
    }
}

impl AppView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("搜索歌曲或歌手"));
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let service = restored_service();
        let images = cover::RecentImageCache::new(24, cx);

        let subscription = cx.subscribe_in(&query, window, |this, state, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let text = state.read(cx).value().to_string();
                this.start_search(text, cx);
            }
        });

        let playback_task =
            playback::start(service.clone(), cx.entity().downgrade(), command_rx, cx);

        Self {
            query,
            songs: Vec::new(),
            search_status: SearchStatus::Idle,
            search_revision: 0,
            selected_song_id: None,
            player: PlayerSnapshot::new(),
            service,
            images,
            command_tx,
            search_task: Task::ready(()),
            _playback_task: playback_task,
            _subscriptions: vec![subscription],
        }
    }

    /// 播放控制器的唯一事件入口；事件由后台任务转发到前台视图。
    pub(super) fn apply_playback_event(
        &mut self,
        event: PlayerControllerEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            PlayerControllerEvent::StateChanged { state } => self.player.state = state,
            PlayerControllerEvent::CurrentSongChanged { song_id } => {
                self.player.song_id = song_id;
                if song_id.is_some() {
                    self.selected_song_id = song_id;
                }
            }
            PlayerControllerEvent::TrackInfoChanged { track } => self.player.track = track,
            PlayerControllerEvent::LyricChanged { lyric } => self.player.lyric = lyric,
            PlayerControllerEvent::PositionChanged { position } => self.player.position = position,
            PlayerControllerEvent::DurationChanged { duration } => self.player.duration = duration,
            PlayerControllerEvent::VolumeChanged { volume } => self.player.volume = volume,
            PlayerControllerEvent::RepeatModeChanged { mode } => self.player.repeat = mode,
            PlayerControllerEvent::ShuffleChanged { enabled } => self.player.shuffle = enabled,
            PlayerControllerEvent::EndOfQueue => {}
            PlayerControllerEvent::Failed { message } => self.player.error = Some(message),
        }
        cx.notify();
    }

    fn start_search(&mut self, query: String, cx: &mut Context<Self>) {
        let keywords = query.trim().to_string();
        if keywords.is_empty() {
            return;
        }

        self.search_revision += 1;
        let revision = self.search_revision;
        self.search_status = SearchStatus::Loading;
        cx.notify();

        let service = self.service();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        runtime::handle().spawn(async move {
            let result = service.search(&SearchRequest::new(keywords)).await;
            let _ = sender.send(result);
        });

        self.search_task = cx.spawn(async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(_) => Err(ServiceError::Request("搜索任务已取消".into())),
            };
            let _ = this.update(cx, |view, cx| {
                if view.search_revision != revision {
                    return;
                }
                match result {
                    Ok(songs) => {
                        view.songs = songs;
                        view.search_status = SearchStatus::Idle;
                    }
                    Err(error) => {
                        eprintln!("搜索失败：{error}");
                        view.search_status = SearchStatus::Failed(error.to_string());
                    }
                }
                cx.notify();
            });
        });
    }

    fn service(&self) -> MusicService {
        self.service.clone()
    }

    fn send_command(&self, command: PlayerControllerCommand) {
        let _ = self.command_tx.send(command);
    }

    fn play_song_id(&mut self, song_id: u64) {
        if !self.songs.iter().any(|song| song.id() == song_id) {
            return;
        }
        let song_ids = self.songs.iter().map(Song::id).collect();
        self.selected_song_id = Some(song_id);
        self.send_command(PlayerControllerCommand::PlayQueueAt {
            song_ids,
            start_song_id: song_id,
        });
    }

    fn toggle_playback(&self) {
        let command = if self.player.state.is_playing() {
            PlayerControllerCommand::Pause
        } else {
            PlayerControllerCommand::Resume
        };
        self.send_command(command);
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .w_40()
            .flex_shrink_0()
            .v_flex()
            .gap_3()
            .p_6()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .child(div().text_lg().child("Reyalpcisum"))
            .child(div().text_sm().child("搜索"))
    }

    fn render_results(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = if self.songs.is_empty() {
            let message = match &self.search_status {
                SearchStatus::Idle => "输入关键词后按 Enter 搜索歌曲".into(),
                SearchStatus::Loading => "正在搜索…".into(),
                SearchStatus::Failed(message) => format!("搜索失败：{message}"),
            }
            .to_string();
            div()
                .flex_1()
                .p_6()
                .text_sm()
                .text_color(cx.theme().foreground)
                .child(message)
        } else {
            let row_height = window.rem_size() * 3.8;
            let view_handle = cx.entity().downgrade();
            let sizes = Rc::new(
                (0..self.songs.len())
                    .map(|_| size(px(1.0), row_height))
                    .collect(),
            );
            div()
                .flex_1()
                .h_full()
                .min_w_0()
                .min_h_0()
                .w_full()
                .p_3()
                .child(v_virtual_list(
                    cx.entity(),
                    "song-results",
                    sizes,
                    move |view, visible_range, _, cx| {
                        visible_range
                            .map(|ix| {
                                let song = &view.songs[ix];
                                let song_id = song.id();
                                let selected = view.selected_song_id == Some(song_id);
                                let artist = song.artist().to_string();
                                let duration = format_duration(song.duration());

                                Button::new(("song", song_id))
                                    .w_full()
                                    .py_2()
                                    .ghost()
                                    .selected(selected)
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .gap_3()
                                            .min_w_0()
                                            .items_center()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .child(song.title().to_string()),
                                            )
                                            .child(
                                                div()
                                                    .w_24()
                                                    .text_sm()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(artist),
                                            )
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(duration),
                                            ),
                                    )
                                    .on_click({
                                        let view_handle = view_handle.clone();
                                        move |_, _, cx| {
                                            let _ = view_handle.update(cx, |view, cx| {
                                                view.play_song_id(song_id);
                                                cx.notify();
                                            });
                                        }
                                    })
                            })
                            .collect()
                    },
                ))
        };

        h_flex()
            .items_stretch()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(content)
            .when(!self.player.lyric.lines().is_empty(), |el| {
                el.child(self.render_lyrics(cx))
            })
    }

    /// 当前行按播放进度逐字点亮；减少动态效果时整行同时点亮。
    fn render_lyrics(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let lines = self.player.lyric.lines();
        let index = self
            .player
            .lyric
            .line_index_at(self.player.position)
            .unwrap_or(0);
        let line = &lines[index];
        let chars: Vec<char> = line.text().chars().collect();
        let next_time = lines
            .get(index + 1)
            .map(|next| next.time())
            .unwrap_or_else(|| line.time() + Duration::from_secs(2));
        let span = next_time.saturating_sub(line.time());
        let filled = if cx.reduce_motion() || span.is_zero() {
            chars.len()
        } else {
            let elapsed = self.player.position.saturating_sub(line.time());
            ((elapsed.as_secs_f64() / span.as_secs_f64()) * chars.len() as f64) as usize
        }
        .min(chars.len());
        let active: String = chars[..filled].iter().collect();
        let pending: String = chars[filled..].iter().collect();
        let upcoming = lines
            .get(index + 1)
            .map(|line| line.text().to_string())
            .unwrap_or_default();

        div()
            .w_72()
            .flex_shrink_0()
            .v_flex()
            .gap_3()
            .p_6()
            .rounded_lg()
            .shadow_sm()
            .border_l_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("歌词"),
            )
            .child(
                div().text_lg().child(
                    h_flex()
                        .child(div().text_color(cx.theme().primary).child(active))
                        .child(div().text_color(cx.theme().muted_foreground).child(pending)),
                ),
            )
            .when(!upcoming.is_empty(), |el| {
                el.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(upcoming),
                )
            })
    }

    fn render_player_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let has_song = self.player.song_id.is_some();
        let title = self
            .player
            .track
            .as_ref()
            .map(|track| track.title().to_string())
            .unwrap_or_else(|| "未播放".to_string());
        let artist = self
            .player
            .track
            .as_ref()
            .map(|track| track.artist().to_string())
            .unwrap_or_default();
        let progress = if self.player.duration.is_zero() {
            0.0
        } else {
            (self.player.position.as_secs_f64() / self.player.duration.as_secs_f64() * 100.0) as f32
        };
        let status = format!(
            "{} / {}",
            format_duration(self.player.position),
            format_duration(self.player.duration)
        );
        let cover: AnyElement = match self
            .player
            .track
            .as_ref()
            .and_then(|track| track.art_url().map(|url| (track.id(), url.to_string())))
        {
            Some((id, url)) => img(url)
                .image_cache(&self.images)
                .id(("cover", id))
                .w_12()
                .h_12()
                .rounded_lg()
                .object_fit(ObjectFit::Cover)
                .with_fallback(|| div().child("封面").into_any_element())
                .into_any_element(),
            None => div()
                .w_12()
                .h_12()
                .rounded_lg()
                .bg(cx.theme().muted)
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(cx.theme().background)
                .child("封面")
                .into_any_element(),
        };

        div()
            .v_flex()
            .gap_3()
            .p_4()
            .bg(cx.theme().background)
            .rounded_lg()
            .shadow_sm()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .gap_3()
                    .items_center()
                    .child(cover)
                    .child(
                        div()
                            .v_flex()
                            .min_w_0()
                            .child(title)
                            .when(!artist.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(artist),
                                )
                            }),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("previous")
                            .label("上一首")
                            .disabled(!has_song)
                            .on_click(cx.listener(|this, _, _, _| {
                                this.send_command(PlayerControllerCommand::Previous);
                            })),
                    )
                    .child(
                        Button::new("toggle-play")
                            .label(if self.player.state.is_playing() {
                                "暂停"
                            } else {
                                "播放"
                            })
                            .disabled(!has_song)
                            .on_click(cx.listener(|this, _, _, _| this.toggle_playback())),
                    )
                    .child(
                        Button::new("next")
                            .label("下一首")
                            .disabled(!has_song)
                            .on_click(cx.listener(|this, _, _, _| {
                                this.send_command(PlayerControllerCommand::Next);
                            })),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(status),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(Progress::new("playback-progress").value(progress).xsmall())
                    .when_some(self.player.error.as_ref(), |el, error| {
                        el.child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(error.clone()),
                        )
                    }),
            )
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                h_flex()
                    .items_stretch()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_sidebar(cx))
                    .child(
                        div()
                            .v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_3()
                                    .p_5()
                                    .items_center()
                                    .border_b_1()
                                    .border_color(cx.theme().border)
                                    .child(
                                        Input::new(&self.query)
                                            .id("search-input")
                                            .w_full()
                                            .prefix(Icon::new(IconName::Search).small()),
                                    )
                                    .child(Button::new("search").primary().label("搜索").on_click(
                                        cx.listener(|this, _, _, cx| {
                                            let text = this.query.read(cx).value().to_string();
                                            this.start_search(text, cx);
                                        }),
                                    )),
                            )
                            .child(self.render_results(window, cx)),
                    ),
            )
            .child(self.render_player_bar(cx))
    }
}

fn restored_service() -> MusicService {
    let Ok(store) = CookieStore::new("reyalpcisum") else {
        return MusicService::new(None);
    };
    MusicService::from_cookie_store(store).unwrap_or_else(|_| MusicService::new(None))
}

fn format_duration(duration: Duration) -> String {
    let total = duration.as_secs();
    format!("{:02}:{:02}", total / 60, total % 60)
}
