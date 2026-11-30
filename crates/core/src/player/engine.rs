//! GStreamer `playbin` 适配层。
//!
//! 当前实现只处理命令到 playbin 的映射，以及 bus 消息到 `PlayerEvent` 的转换。
//! 调用方应保证构造和命令调用发生在同一线程（应用主线程）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use gst::prelude::*;
use gstreamer as gst;

use crate::player::model::{
    AudioDevice, PlaybackState, PlayerCommand, PlayerError, PlayerEvent,
};

/// GStreamer 播放引擎。持有 playbin、事件通道和 bus watch 守卫。
pub struct GstreamerPlayer {
    pipeline: gst::Element,
    events: Sender<PlayerEvent>,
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
        let stop = Arc::new(AtomicBool::new(false));
        let suppress_state_events = Arc::new(AtomicBool::new(false));
        let worker = spawn_bus_worker(
            pipeline.clone(),
            bus,
            events.clone(),
            Arc::clone(&stop),
            Arc::clone(&suppress_state_events),
        );

        Ok((
            Self {
                pipeline,
                events,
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
                self.pipeline.set_property("uri", url.as_str());
                self.pipeline
                    .set_state(gst::State::Playing)
                    .map_err(state_error)?;
            }
            PlayerCommand::Play => {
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
                let sink = self.create_audio_sink(device.as_deref())?;
                self.pipeline.set_property("audio-sink", sink);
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

    /// 让设备提供者自己创建 sink 元素，避免假设
    /// `pulsesink device=<id>` 在所有平台上都成立。
    fn create_audio_sink(&self, id: Option<&str>) -> Result<Option<gst::Element>, PlayerError> {
        let Some(id) = id else {
            return Ok(None);
        };
        let (_, device) = monitored_audio_devices()
            .into_iter()
            .find(|(device, _)| device.id == id)
            .ok_or_else(|| PlayerError::Create(format!("音频设备已不可用：{id}")))?;
        let sink = device.create_element(None).map_err(|error| {
            PlayerError::Create(format!("创建音频输出元素失败：{error}"))
        })?;
        Ok(Some(sink))
    }
}

/// 枚举系统音频输出设备（Audio/Sink）。只保留 PulseAudio / PipeWire
/// 提供的 sink，它们的 `node.name` 是可跨重启保存的稳定身份。
pub fn list_audio_devices() -> Vec<AudioDevice> {
    monitored_audio_devices()
        .into_iter()
        .map(|(device, _)| device)
        .collect()
}

/// 同时返回 GStreamer 设备对象，供 `create_element()` 使用。
fn monitored_audio_devices() -> Vec<(AudioDevice, gst::Device)> {
    if gst::init().is_err() {
        return Vec::new();
    }
    let monitor = gst::DeviceMonitor::new();
    // 这只是粗筛：Audio/Sink 祖先类。真正的 provider 校验在下面。
    monitor.add_filter(Some("Audio/Sink"), None);
    let mut devices: Vec<(AudioDevice, gst::Device)> = monitor
        .devices()
        .into_iter()
        .filter_map(|device| {
            let properties = device.properties()?;
            match properties.name().as_str() {
                "pulse-proplist" | "pipewire-proplist" => {}
                _ => return None,
            }
            let id = properties.get::<String>("node.name").ok()?;
            if id.is_empty() {
                return None;
            }
            // 优先用 PulseAudio / PipeWire 的短别名，避免下拉框显示不下；
            // 没有别名时才回退到完整描述。
            let display_name = [
                "node.nick",
                "device.nick",
                "node.description",
                "device.description",
            ]
            .iter()
            .find_map(|key| properties.get::<String>(*key).ok())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| device.display_name().to_string());
            let description = [
                "node.description",
                "device.description",
            ]
            .iter()
            .find_map(|key| properties.get::<String>(*key).ok())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| display_name.clone());
            Some((
                AudioDevice {
                    id,
                    display_name,
                    description,
                },
                device,
            ))
        })
        .collect();
    devices.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    devices.dedup_by(|a, b| a.0.id == b.0.id);
    devices.sort_by(|a, b| a.0.display_name.cmp(&b.0.display_name));
    devices
}

impl Drop for GstreamerPlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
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
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut last_state: Option<PlaybackState> = None;
        let timeout = gst::ClockTime::from_mseconds(100);
        let watched = &[
            gst::MessageType::Eos,
            gst::MessageType::Error,
            gst::MessageType::StateChanged,
        ];

        while !stop.load(Ordering::Relaxed) {
            let Some(message) = bus.timed_pop_filtered(timeout, watched) else {
                continue;
            };

            let keep_going = match message.view() {
                gst::MessageView::Eos(..) => {
                    emit(&events, PlayerEvent::EndOfStream)
                        && emit(
                            &events,
                            PlayerEvent::StateChanged {
                                state: PlaybackState::Ended,
                            },
                        )
                }
                gst::MessageView::Error(error) => {
                    let message = error.error().to_string();
                    emit(
                        &events,
                        PlayerEvent::Failed {
                            message: message.clone(),
                        },
                    ) && emit(
                        &events,
                        PlayerEvent::StateChanged {
                            state: PlaybackState::Failed(message),
                        },
                    )
                }
                gst::MessageView::StateChanged(changed) => {
                    if suppress_state_events.load(Ordering::Relaxed) {
                        true
                    } else {
                        let is_pipeline = message
                            .src()
                            .is_some_and(|src| src == pipeline.upcast_ref::<gst::Object>());
                        if !is_pipeline {
                            true
                        } else {
                            match from_gst_state(changed.current()) {
                                Some(state) if last_state.as_ref() != Some(&state) => {
                                    last_state = Some(state.clone());
                                    emit(&events, PlayerEvent::StateChanged { state })
                                }
                                _ => true,
                            }
                        }
                    }
                }
                _ => true,
            };

            if !keep_going || stop.load(Ordering::Relaxed) {
                break;
            }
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
