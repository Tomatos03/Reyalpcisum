//! GStreamer `playbin` 适配层。
//!
//! 当前实现只处理命令到 playbin 的映射，以及 bus 消息到 `PlayerEvent` 的转换。
//! 调用方应保证构造和命令调用发生在同一线程（应用主线程）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use gst::prelude::*;
use gstreamer as gst;
use tokio::sync::Notify;

use crate::player::audio;
use crate::player::model::{AudioDevice, PlaybackState, PlayerCommand, PlayerError, PlayerEvent};
use crate::player::trace_enabled;

/// 播放引擎的最小接口，控制器依赖它而不是具体的 GStreamer 实现。
///
/// 生产代码使用 [`GstreamerPlayer`]；测试可以注入一个只记录命令的假引擎。
pub trait PlayerEngine {
    fn handle(&self, command: &PlayerCommand) -> Result<(), PlayerError>;
    fn position(&self) -> Option<Duration>;
    fn duration(&self) -> Option<Duration>;

    /// 新 bus 事件到达时唤醒播放循环；不支持异步唤醒的引擎返回 `None`。
    fn event_wakeup(&self) -> Option<Arc<Notify>> {
        None
    }
}

/// GStreamer 播放引擎。持有 playbin、事件通道和 bus watch 守卫。
pub struct GstreamerPlayer {
    pipeline: gst::Element,
    bus: gst::Bus,
    events: Sender<PlayerEvent>,
    events_notify: Arc<Notify>,
    /// playbin 在进入 Paused/Playing 后会把 `uri` 属性读回 null；
    /// 自己记录加载过的地址，避免 Play 被误判为“尚未加载”。
    loaded_uri: Mutex<Option<String>>,
    /// 目标音频设备 ID（或旧配置里的显示名）；`None` 表示系统默认。
    /// 启动时只记录，首次 Load 才枚举设备。
    audio_device: Mutex<Option<String>>,
    /// playbin 的 audio-sink 是否已按 `audio_device` 配置。
    audio_sink_ready: AtomicBool,
    suppress_state_events: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl GstreamerPlayer {
    pub fn new() -> Result<(Self, Receiver<PlayerEvent>), PlayerError> {
        gst::init().map_err(|error| PlayerError::Init(error.to_string()))?;

        let pipeline = gst::ElementFactory::make("playbin")
            .build()
            .map_err(|error| PlayerError::Create(error.to_string()))?;
        let bus = pipeline
            .bus()
            .ok_or_else(|| PlayerError::Create("playbin 没有 bus".into()))?;

        let (events, receiver) = mpsc::channel();
        let events_notify = Arc::new(Notify::new());
        let stop = Arc::new(AtomicBool::new(false));
        let suppress_state_events = Arc::new(AtomicBool::new(false));
        let worker = spawn_bus_worker(
            pipeline.clone(),
            bus.clone(),
            events.clone(),
            Arc::clone(&stop),
            Arc::clone(&suppress_state_events),
            Arc::clone(&events_notify),
        );

        Ok((
            Self {
                pipeline,
                bus,
                events,
                events_notify,
                loaded_uri: Mutex::new(None),
                audio_device: Mutex::new(None),
                // 未收到 SetAudioDevice 时 playbin 使用系统默认 sink。
                audio_sink_ready: AtomicBool::new(true),
                suppress_state_events,
                stop,
                worker: Some(worker),
            },
            receiver,
        ))
    }

    /// 把播放命令应用到 playbin。
    pub fn handle(&self, command: &PlayerCommand) -> Result<(), PlayerError> {
        match command {
            PlayerCommand::Load { url } => {
                self.suppress_state_events.store(false, Ordering::Relaxed);
                self.pipeline
                    .set_state(gst::State::Null)
                    .map_err(state_error)?;
                // 输出设备也懒加载：首次 Load 时才枚举设备，避免启动阶段扫描。
                if !self.audio_sink_ready.load(Ordering::Relaxed) {
                    self.apply_audio_sink(true)?;
                }
                self.pipeline.set_property("uri", url.as_str());
                *self
                    .loaded_uri
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = Some(url.clone());
                self.pipeline
                    .set_state(gst::State::Playing)
                    .map_err(state_error)?;
            }
            PlayerCommand::Play => {
                // 管线还没加载 URI 时，set_state(Playing) 不会报错但也不会播放；
                // 这里返回明确错误，避免 UI 以为“播放成功”。
                let has_uri = self
                    .loaded_uri
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .as_deref()
                    .is_some_and(|uri| !uri.is_empty());
                if !has_uri {
                    return Err(PlayerError::State("尚未加载音频地址，无法播放".to_string()));
                }
                self.suppress_state_events.store(false, Ordering::Relaxed);
                self.pipeline
                    .set_state(gst::State::Playing)
                    .map_err(state_error)?;
            }
            PlayerCommand::Pause => {
                self.suppress_state_events.store(false, Ordering::Relaxed);
                self.pipeline
                    .set_state(gst::State::Paused)
                    .map_err(state_error)?;
            }
            PlayerCommand::Stop => {
                self.suppress_state_events.store(true, Ordering::Relaxed);
                if let Err(error) = self.pipeline.set_state(gst::State::Null) {
                    self.suppress_state_events.store(false, Ordering::Relaxed);
                    return Err(state_error(error));
                }
                *self
                    .loaded_uri
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = None;
                if trace_enabled() {
                    eprintln!("[player-trace] engine command=Stop -> emit Idle (bus suppressed until Null)");
                }
                emit(
                    &self.events,
                    PlayerEvent::StateChanged {
                        state: PlaybackState::Idle,
                    },
                );
            }
            PlayerCommand::Seek { position } => {
                let millis = u64::try_from(position.as_millis()).unwrap_or(u64::MAX);
                let target = gst::ClockTime::from_mseconds(millis.min(i64::MAX as u64));
                self.pipeline
                    .seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, target)
                    .map_err(|error| PlayerError::Seek(error.to_string()))?;
            }
            PlayerCommand::SetVolume { volume } => {
                let percent = (*volume).clamp(0, 100);
                self.pipeline
                    .set_property("volume", f64::from(percent) / 100.0);
            }
            PlayerCommand::SetAudioDevice { device } => {
                *self
                    .audio_device
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = device.clone();
                self.audio_sink_ready.store(false, Ordering::Relaxed);
                // 还没加载音频时只记录，等 Load 再枚举；正在播放则立即切换。
                let loaded = self
                    .loaded_uri
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .as_deref()
                    .is_some_and(|uri| !uri.is_empty());
                if loaded {
                    self.apply_audio_sink(false)?;
                }
            }
        }
        Ok(())
    }

    /// 查询当前播放位置。
    pub fn position(&self) -> Option<Duration> {
        let time: gst::ClockTime = self.pipeline.query_position()?;
        Some(Duration::from_millis(time.mseconds()))
    }

    /// 查询当前媒体总时长。
    pub fn duration(&self) -> Option<Duration> {
        let time: gst::ClockTime = self.pipeline.query_duration()?;
        Some(Duration::from_millis(time.mseconds()))
    }

    /// 按当前目标设备重建 audio-sink；`fallback` 为真时设备不可用就退回系统默认。
    fn apply_audio_sink(&self, fallback: bool) -> Result<(), PlayerError> {
        let device = self
            .audio_device
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        audio::apply_audio_sink(&self.pipeline, device.as_deref(), fallback)?;
        self.audio_sink_ready.store(true, Ordering::Relaxed);
        Ok(())
    }
}

/// 枚举系统音频输出设备（Audio/Sink）。只保留 PulseAudio / PipeWire
/// 提供的 sink，它们的 `node.name` 是可跨重启保存的稳定身份。
pub fn list_audio_devices() -> Vec<AudioDevice> {
    audio::monitored_audio_devices()
        .into_iter()
        .map(|(device, _)| device)
        .collect()
}

impl PlayerEngine for GstreamerPlayer {
    fn handle(&self, command: &PlayerCommand) -> Result<(), PlayerError> {
        GstreamerPlayer::handle(self, command)
    }

    fn position(&self) -> Option<Duration> {
        GstreamerPlayer::position(self)
    }

    fn duration(&self) -> Option<Duration> {
        GstreamerPlayer::duration(self)
    }

    fn event_wakeup(&self) -> Option<Arc<Notify>> {
        Some(Arc::clone(&self.events_notify))
    }
}

impl Drop for GstreamerPlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // bus worker 阻塞在 pop_filtered 上；flush 让 pop 立即返回 None，
        // 否则 join 会一直等到下一条 bus 消息。
        self.bus.set_flushing(true);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

fn spawn_bus_worker(
    pipeline: gst::Element,
    bus: gst::Bus,
    events: Sender<PlayerEvent>,
    stop: Arc<AtomicBool>,
    suppress_state_events: Arc<AtomicBool>,
    events_notify: Arc<Notify>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut last_state: Option<PlaybackState> = None;
        let watched = &[
            gst::MessageType::Eos,
            gst::MessageType::Error,
            gst::MessageType::StateChanged,
        ];
        let pipeline_object: gst::Object = pipeline.clone().upcast();

        while !stop.load(Ordering::Relaxed) {
            // `pop_filtered` 只取队列中已有的消息，队列为空时立刻返回 `None`；
            // 这里需要阻塞等待，否则 worker 启动后第一轮就会退出，
            // 控制器再也收不到任何 bus 状态（点歌后卡在 Loading）。
            // `Drop` 时由 `set_flushing(true)` 让阻塞的 pop 返回 `None`。
            let Some(message) = bus.timed_pop_filtered(gst::ClockTime::NONE, watched) else {
                break;
            };

            let keep_going = match message.view() {
                gst::MessageView::Eos(..) => {
                    // 只发 EndOfStream；控制器负责广播 Ended 并决定是否自动下一首。
                    // 若这里再补一条 StateChanged(Ended)，它会晚于下一首的 Loading
                    // 到达，把新状态覆盖回 Ended。
                    last_state = Some(PlaybackState::Ended);
                    emit(&events, PlayerEvent::EndOfStream)
                }
                gst::MessageView::Error(error) => {
                    let message = error.error().to_string();
                    let state = PlaybackState::Failed(message.clone());
                    last_state = Some(state.clone());
                    emit(&events, PlayerEvent::Failed { message })
                        && emit(&events, PlayerEvent::StateChanged { state })
                }
                gst::MessageView::StateChanged(changed) => {
                    let suppressed = suppress_state_events.load(Ordering::Relaxed);
                    let src = message.src().cloned();
                    // 只接受 playbin 自身的 StateChanged。内部 sink/bin 也会发
                    // 状态变化，但它们是子集的瞬时状态，不能代表整条管线。
                    let is_pipeline = src
                        .as_ref()
                        .is_some_and(|src| src.as_ptr() == pipeline_object.as_ptr());
                    let mapped = from_gst_state(changed.current());

                    if trace_enabled() {
                        eprintln!(
                            "[player-trace] bus StateChanged src={:?} pipeline_src={} old={:?} current={:?} pending={:?} suppress={} mapped={:?}",
                            src.as_ref().map(|src| src.name().to_string()),
                            is_pipeline,
                            changed.old(),
                            changed.current(),
                            changed.pending(),
                            suppressed,
                            mapped,
                        );
                    }

                    if suppressed {
                        // Stop 的 Null 转换完成后立刻解除抑制，避免永久吞掉后续事件。
                        if is_pipeline && mapped.as_ref() == Some(&PlaybackState::Idle) {
                            suppress_state_events.store(false, Ordering::Relaxed);
                            last_state = Some(PlaybackState::Idle);
                        }
                        true
                    } else if !is_pipeline {
                        true
                    } else {
                        match mapped {
                            Some(state) if last_state.as_ref() != Some(&state) => {
                                last_state = Some(state.clone());
                                emit(&events, PlayerEvent::StateChanged { state })
                            }
                            _ => true,
                        }
                    }
                }
                _ => true,
            };

            if !keep_going || stop.load(Ordering::Relaxed) {
                break;
            }
            events_notify.notify_one();
        }
    })
}

fn emit(sender: &Sender<PlayerEvent>, event: PlayerEvent) -> bool {
    sender.send(event).is_ok()
}

fn state_error(error: gst::StateChangeError) -> PlayerError {
    PlayerError::State(error.to_string())
}

fn from_gst_state(state: gst::State) -> Option<PlaybackState> {
    match state {
        gst::State::Null => Some(PlaybackState::Idle),
        gst::State::Ready => Some(PlaybackState::Loading),
        gst::State::Paused => Some(PlaybackState::Paused),
        gst::State::Playing => Some(PlaybackState::Playing),
        _ => None,
    }
}
