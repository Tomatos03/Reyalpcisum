//! MV 视频引擎：`playbin` + `appsink`。
//!
//! 与音乐引擎一样，调用方应保证构造与命令调用发生在主线程；解码与 bus 轮询
//! 各自在独立 worker 线程中运行。视频帧通过有界通道交给 UI，队列满时丢帧，
//! 绝不阻塞 streaming thread。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer_app as gst_app;
use gstreamer_video::prelude::*;
use gstreamer_video::{VideoFrameRef, VideoInfo};
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::mpsc::{self, Receiver, Sender, UnboundedReceiver, UnboundedSender};

use super::audio;
use super::model::{PlaybackState, PlayerError};

/// 视频帧在进入 UI 前被缩放到这个上限；默认自动 720p，允许用户主动选择 1080p。
pub const MV_MAX_WIDTH: u32 = 1920;
pub const MV_MAX_HEIGHT: u32 = 1080;
/// 自动清晰度仍按 720p 选择。
pub const MV_AUTO_MAX_HEIGHT: u32 = 720;
/// Rust 侧帧队列容量；配合 appsink 的 `max-buffers=2` 限制整条链路延迟。
pub const MV_FRAME_QUEUE_CAP: usize = 2;

/// 一帧来自 appsink 的 BGRA 视频样本。
///
/// 样本本身持有 GStreamer buffer 引用，在写入共享内存槽位前不会被 GStreamer
/// 复用；不再在 Rust 侧分配整帧 `Vec<u8>`。
pub struct MvVideoFrame {
    pub width: u32,
    pub height: u32,
    /// 视频帧时间戳。
    pub pts: Option<Duration>,
    sample: gst::Sample,
}

impl MvVideoFrame {
    /// 把本帧 BGRA 像素按行写入 `dest` 开头，返回写入的紧凑字节数。
    ///
    /// 校验尺寸、stride 与源/目标长度；校验失败时不写入并返回 `None`。
    pub fn write_bgra(&self, dest: &mut [u8]) -> Option<usize> {
        let caps = self.sample.caps()?;
        let info = VideoInfo::from_caps(caps).ok()?;
        let buffer = self.sample.buffer()?;
        let frame = VideoFrameRef::from_buffer_ref_readable(buffer, &info).ok()?;
        let width = frame.width();
        let height = frame.height();
        if width != self.width || height != self.height {
            return None;
        }
        let stride = frame.plane_stride()[0].max(0) as usize;
        let data = frame.plane_data(0).ok()?;
        copy_frame_bytes(data, width, height, stride, dest)
    }
}

pub enum MvVideoCommand {
    Load {
        url: String,
    },
    Play,
    Pause,
    Seek {
        position: Duration,
    },
    SetVolume {
        volume: u32,
    },
    Stop,
    /// 在不销毁播放器的前提下切换清晰度地址，并恢复到指定位置与播放状态。
    Switch {
        url: String,
        position: Duration,
        autoplay: bool,
    },
}

pub enum MvVideoEvent {
    StateChanged { state: PlaybackState },
    EndOfStream,
    Failed { message: String },
}

/// GStreamer MV 播放器。`playbin` 同时负责画面与声音。
pub struct MvVideoPlayer {
    pipeline: gst::Element,
    bus: gst::Bus,
    events: UnboundedSender<MvVideoEvent>,
    suppress_state_events: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    loaded_uri: Mutex<Option<String>>,
    app_sink_worker: Option<JoinHandle<()>>,
    bus_worker: Option<JoinHandle<()>>,
}

impl MvVideoPlayer {
    pub fn new(
        volume: u32,
        audio_device: Option<String>,
    ) -> Result<
        (
            Self,
            UnboundedReceiver<MvVideoEvent>,
            Receiver<MvVideoFrame>,
        ),
        PlayerError,
    > {
        gst::init().map_err(|error| PlayerError::Init(error.to_string()))?;

        let pipeline = gst::ElementFactory::make("playbin")
            .build()
            .map_err(|error| PlayerError::Create(error.to_string()))?;
        let bus = pipeline
            .bus()
            .ok_or_else(|| PlayerError::Create("MV playbin 没有 bus".into()))?;

        let (video_sink, app_sink) = build_video_sink()?;
        pipeline.set_property("video-sink", &video_sink);
        // 使用用户当前选择的输出设备；不可用时回退系统默认 sink。
        audio::apply_audio_sink(&pipeline, audio_device.as_deref(), true)?;
        pipeline.set_property("volume", f64::from(volume.clamp(0, 100)) / 100.0);

        let (events, event_receiver) = mpsc::unbounded_channel();
        let (frames, frame_receiver) = mpsc::channel(MV_FRAME_QUEUE_CAP);
        let stop = Arc::new(AtomicBool::new(false));
        let suppress_state_events = Arc::new(AtomicBool::new(false));

        let bus_worker = spawn_bus_worker(
            pipeline.clone(),
            bus.clone(),
            events.clone(),
            Arc::clone(&stop),
            Arc::clone(&suppress_state_events),
        );
        let app_sink_worker = spawn_app_sink_worker(app_sink.clone(), frames, Arc::clone(&stop));

        Ok((
            Self {
                pipeline,
                bus,
                events,
                suppress_state_events,
                stop,
                loaded_uri: Mutex::new(None),
                app_sink_worker: Some(app_sink_worker),
                bus_worker: Some(bus_worker),
            },
            event_receiver,
            frame_receiver,
        ))
    }

    /// 把命令应用到 MV `playbin`。
    pub fn handle(&self, command: &MvVideoCommand) -> Result<(), PlayerError> {
        match command {
            MvVideoCommand::Load { url } => {
                self.suppress_state_events.store(false, Ordering::Relaxed);
                self.pipeline
                    .set_state(gst::State::Null)
                    .map_err(state_error)?;
                self.pipeline.set_property("uri", url.as_str());
                *self
                    .loaded_uri
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = Some(url.clone());
                self.pipeline
                    .set_state(gst::State::Playing)
                    .map_err(state_error)?;
            }
            MvVideoCommand::Play => {
                let has_uri = self
                    .loaded_uri
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .as_deref()
                    .is_some_and(|uri| !uri.is_empty());
                if !has_uri {
                    return Err(PlayerError::State("尚未加载 MV 地址，无法播放".to_string()));
                }
                self.suppress_state_events.store(false, Ordering::Relaxed);
                self.pipeline
                    .set_state(gst::State::Playing)
                    .map_err(state_error)?;
            }
            MvVideoCommand::Pause => {
                self.suppress_state_events.store(false, Ordering::Relaxed);
                self.pipeline
                    .set_state(gst::State::Paused)
                    .map_err(state_error)?;
            }
            MvVideoCommand::Seek { position } => {
                let millis = u64::try_from(position.as_millis()).unwrap_or(u64::MAX);
                let target = gst::ClockTime::from_mseconds(millis.min(i64::MAX as u64));
                self.pipeline
                    .seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, target)
                    .map_err(|error| PlayerError::Seek(error.to_string()))?;
            }
            MvVideoCommand::SetVolume { volume } => {
                let percent = (*volume).clamp(0, 100);
                self.pipeline
                    .set_property("volume", f64::from(percent) / 100.0);
            }
            MvVideoCommand::Stop => {
                self.suppress_state_events.store(true, Ordering::Relaxed);
                if let Err(error) = self.pipeline.set_state(gst::State::Null) {
                    self.suppress_state_events.store(false, Ordering::Relaxed);
                    return Err(state_error(error));
                }
                *self
                    .loaded_uri
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = None;
                emit(
                    &self.events,
                    MvVideoEvent::StateChanged {
                        state: PlaybackState::Idle,
                    },
                );
            }
            MvVideoCommand::Switch {
                url,
                position,
                autoplay,
            } => {
                self.suppress_state_events.store(false, Ordering::Relaxed);
                self.pipeline
                    .set_state(gst::State::Null)
                    .map_err(state_error)?;
                self.pipeline.set_property("uri", url.as_str());
                *self
                    .loaded_uri
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = Some(url.clone());
                let target_state = if *autoplay {
                    gst::State::Playing
                } else {
                    gst::State::Paused
                };
                self.pipeline.set_state(target_state).map_err(state_error)?;
                if !position.is_zero() {
                    let millis = u64::try_from(position.as_millis()).unwrap_or(u64::MAX);
                    let target = gst::ClockTime::from_mseconds(millis.min(i64::MAX as u64));
                    self.pipeline
                        .seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, target)
                        .map_err(|error| PlayerError::Seek(error.to_string()))?;
                }
            }
        }
        Ok(())
    }

    pub fn position(&self) -> Option<Duration> {
        let time: gst::ClockTime = self.pipeline.query_position()?;
        Some(Duration::from_millis(time.mseconds()))
    }

    pub fn duration(&self) -> Option<Duration> {
        let time: gst::ClockTime = self.pipeline.query_duration()?;
        Some(Duration::from_millis(time.mseconds()))
    }
}

impl Drop for MvVideoPlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // bus worker 阻塞在 pop_filtered 上；flush 让它尽快返回。
        self.bus.set_flushing(true);
        let _ = self.pipeline.set_state(gst::State::Null);
        if let Some(worker) = self.app_sink_worker.take() {
            let _ = worker.join();
        }
        if let Some(worker) = self.bus_worker.take() {
            let _ = worker.join();
        }
    }
}

/// 构造 `videoconvert ! videoscale ! capsfilter ! appsink`，并作为 playbin
/// 的 `video-sink`。caps 上限保证源分辨率再高，进入 Rust 的帧也不会超过 720p。
fn build_video_sink() -> Result<(gst::Element, gst_app::AppSink), PlayerError> {
    let convert = gst::ElementFactory::make("videoconvert")
        .build()
        .map_err(|error| PlayerError::Create(error.to_string()))?;
    let scale = gst::ElementFactory::make("videoscale")
        .build()
        .map_err(|error| PlayerError::Create(error.to_string()))?;
    let caps = gst::Caps::builder("video/x-raw")
        .field("format", "BGRA")
        .field("width", gst::IntRange::new(1, MV_MAX_WIDTH as i32))
        .field("height", gst::IntRange::new(1, MV_MAX_HEIGHT as i32))
        .build();
    let capsfilter = gst::ElementFactory::make("capsfilter")
        .property("caps", &caps)
        .build()
        .map_err(|error| PlayerError::Create(error.to_string()))?;
    let app_sink_element = gst::ElementFactory::make("appsink")
        .property("max-buffers", MV_FRAME_QUEUE_CAP as u32)
        .property("drop", true)
        .property("sync", true)
        .property("enable-last-sample", false)
        .build()
        .map_err(|error| PlayerError::Create(error.to_string()))?;
    let app_sink = app_sink_element
        .clone()
        .downcast::<gst_app::AppSink>()
        .map_err(|_| PlayerError::Create("appsink 元素类型不匹配".into()))?;

    let bin = gst::Bin::new();
    bin.add_many([&convert, &scale, &capsfilter, &app_sink_element])
        .map_err(|error| PlayerError::Create(error.to_string()))?;
    gst::Element::link_many([&convert, &scale, &capsfilter, &app_sink_element])
        .map_err(|error| PlayerError::Create(error.to_string()))?;

    let sink_pad = convert
        .static_pad("sink")
        .ok_or_else(|| PlayerError::Create("videoconvert 缺少 sink pad".into()))?;
    let ghost = gst::GhostPad::with_target(&sink_pad)
        .map_err(|error| PlayerError::Create(error.to_string()))?;
    ghost
        .set_active(true)
        .map_err(|error| PlayerError::Create(error.to_string()))?;
    bin.add_pad(&ghost)
        .map_err(|error| PlayerError::Create(error.to_string()))?;

    Ok((bin.upcast(), app_sink))
}

fn spawn_app_sink_worker(
    app_sink: gst_app::AppSink,
    frames: Sender<MvVideoFrame>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut dropped = 0u64;
        let mut last_report = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            let Some(sample) = app_sink.try_pull_sample(gst::ClockTime::from_mseconds(100)) else {
                continue;
            };
            let Some(frame) = frame_from_sample(sample) else {
                continue;
            };
            let size = (frame.width, frame.height);
            match frames.try_send(frame) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => dropped = dropped.saturating_add(1),
                // UI 已关闭：停止拉帧，避免继续占用解码资源。
                Err(TrySendError::Closed(_)) => break,
            }
            if trace_enabled() && last_report.elapsed() >= Duration::from_secs(5) {
                eprintln!(
                    "[mv-trace] frame {}x{} queue_depth={} dropped_total={}",
                    size.0,
                    size.1,
                    MV_FRAME_QUEUE_CAP.saturating_sub(frames.capacity()),
                    dropped,
                );
                last_report = Instant::now();
            }
        }
    })
}

fn frame_from_sample(sample: gst::Sample) -> Option<MvVideoFrame> {
    let (width, height) = {
        let caps = sample.caps()?;
        let info = VideoInfo::from_caps(caps).ok()?;
        let buffer = sample.buffer()?;
        let frame = VideoFrameRef::from_buffer_ref_readable(buffer, &info).ok()?;
        let width = frame.width();
        let height = frame.height();
        let stride = frame.plane_stride()[0].max(0) as usize;
        let data = frame.plane_data(0).ok()?;
        // 入队前只校验布局，不拷贝像素；真正写入共享内存发生在 helper 事件循环。
        frame_layout(data.len(), width, height, stride)?;
        (width, height)
    };

    let pts = sample
        .buffer()
        .and_then(|buffer| buffer.pts())
        .map(|time| Duration::from_millis(time.mseconds()));

    Some(MvVideoFrame {
        width,
        height,
        pts,
        sample,
    })
}

/// 校验 BGRA 平面布局，返回 `(每行有效字节数, 紧凑帧字节数)`。
fn frame_layout(data_len: usize, width: u32, height: u32, stride: usize) -> Option<(usize, usize)> {
    if width == 0 || height == 0 {
        return None;
    }
    let width = width as usize;
    let height = height as usize;
    let row_bytes = width.checked_mul(4)?;
    if stride < row_bytes {
        return None;
    }
    let len = row_bytes.checked_mul(height)?;
    // 最后一行可能没有完整 stride，只要求到 row_bytes 为止。
    let needed = if stride == row_bytes {
        len
    } else {
        stride
            .checked_mul(height.checked_sub(1)?)?
            .checked_add(row_bytes)?
    };
    if data_len < needed {
        return None;
    }
    Some((row_bytes, len))
}

/// 把 BGRA 平面按行拷入 `dest` 开头，返回写入的紧凑字节数。
///
/// videoconvert 输出的行通常已经紧凑（stride == row_bytes），此时整块一次
/// memcpy；只有带行填充的源才逐行拷贝，避免每帧多出 height 次小拷贝。
fn copy_frame_bytes(
    data: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    dest: &mut [u8],
) -> Option<usize> {
    let (row_bytes, len) = frame_layout(data.len(), width, height, stride)?;
    let dest = dest.get_mut(..len)?;
    if stride == row_bytes {
        dest.copy_from_slice(&data[..len]);
    } else {
        let height = height as usize;
        for row in 0..height {
            let start = row * stride;
            dest[row * row_bytes..(row + 1) * row_bytes]
                .copy_from_slice(&data[start..start + row_bytes]);
        }
    }
    Some(len)
}

fn spawn_bus_worker(
    pipeline: gst::Element,
    bus: gst::Bus,
    events: UnboundedSender<MvVideoEvent>,
    stop: Arc<AtomicBool>,
    suppress_state_events: Arc<AtomicBool>,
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
            // 带超时轮询而不是永久阻塞：`gst_bus_set_flushing` 在部分版本不会
            // 唤醒 `timed_pop_filtered(NONE, ..)`，Drop 时会卡在 join 上。
            let Some(message) = bus.timed_pop_filtered(gst::ClockTime::from_mseconds(100), watched)
            else {
                continue;
            };

            match message.view() {
                gst::MessageView::Eos(..) => {
                    last_state = Some(PlaybackState::Ended);
                    emit(&events, MvVideoEvent::EndOfStream);
                }
                gst::MessageView::Error(error) => {
                    emit(
                        &events,
                        MvVideoEvent::Failed {
                            message: error.error().to_string(),
                        },
                    );
                    break;
                }
                gst::MessageView::StateChanged(changed) => {
                    let suppressed = suppress_state_events.load(Ordering::Relaxed);
                    let src = message.src().cloned();
                    let is_pipeline = src
                        .as_ref()
                        .is_some_and(|src| src.as_ptr() == pipeline_object.as_ptr());
                    let mapped = from_gst_state(changed.current());

                    if suppressed {
                        if is_pipeline && mapped.as_ref() == Some(&PlaybackState::Idle) {
                            suppress_state_events.store(false, Ordering::Relaxed);
                            last_state = Some(PlaybackState::Idle);
                        }
                    } else if is_pipeline {
                        if let Some(state) = mapped {
                            if last_state.as_ref() != Some(&state) {
                                last_state = Some(state.clone());
                                emit(&events, MvVideoEvent::StateChanged { state });
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    })
}

fn emit(sender: &UnboundedSender<MvVideoEvent>, event: MvVideoEvent) {
    let _ = sender.send(event);
}

fn trace_enabled() -> bool {
    static TRACE: OnceLock<bool> = OnceLock::new();
    *TRACE.get_or_init(|| {
        std::env::var("REYALPCISUM_TRACE_MV")
            .map(|value| value != "0")
            .unwrap_or(false)
    })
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

#[cfg(test)]
mod tests {
    use super::copy_frame_bytes;

    #[test]
    fn copies_tightly_packed_frame_into_destination() {
        let data = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
        let mut dest = [0u8; 16];
        assert_eq!(copy_frame_bytes(&data, 2, 2, 8, &mut dest), Some(16));
        assert_eq!(&dest[..], &data[..]);
    }

    #[test]
    fn strips_row_padding_when_writing_destination() {
        let data = [
            1u8, 2, 3, 4, //
            99, 99, 99, 99, //
            5, 6, 7, 8,
        ];
        let mut dest = [0u8; 8];
        assert_eq!(copy_frame_bytes(&data, 1, 2, 8, &mut dest), Some(8));
        assert_eq!(&dest[..], &[1u8, 2, 3, 4, 5, 6, 7, 8][..]);
    }

    #[test]
    fn writes_only_prefix_of_larger_destination() {
        let data = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let mut dest = [0xAAu8; 12];
        assert_eq!(copy_frame_bytes(&data, 1, 2, 4, &mut dest), Some(8));
        assert_eq!(&dest[..8], &data[..]);
        assert_eq!(&dest[8..], &[0xAA; 4]);
    }

    #[test]
    fn rejects_short_buffers_destinations_and_empty_frames() {
        let short = [0u8; 15];
        let mut dest = [0u8; 16];
        assert_eq!(copy_frame_bytes(&short, 2, 2, 8, &mut dest), None);

        let mut short_dest = [0u8; 15];
        assert_eq!(copy_frame_bytes(&[0u8; 16], 2, 2, 8, &mut short_dest), None);

        assert_eq!(copy_frame_bytes(&[], 0, 2, 8, &mut dest), None);
        assert_eq!(copy_frame_bytes(&[0u8; 8], 2, 0, 8, &mut dest), None);
        // stride 小于一行所需字节。
        assert_eq!(copy_frame_bytes(&[0u8; 8], 3, 1, 8, &mut dest), None);
        // 尺寸乘法溢出。
        assert_eq!(
            copy_frame_bytes(&[0u8; 16], u32::MAX, 2, 8, &mut dest),
            None
        );
    }
}
