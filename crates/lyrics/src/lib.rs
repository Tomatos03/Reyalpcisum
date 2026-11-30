//! X11/XWayland 桌面歌词 OSD。
//!
//! 主程序保持 native Wayland；本 crate 在独立线程连接 `DISPLAY`（GNOME 下是
//! XWayland），创建 `override-redirect` 透明窗口，并用 XShape input region
//! 实现文字区域鼠标穿透、空白区域拖拽。

mod config;
mod icons;
mod projection;
mod render;
mod toolbar;
mod window;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub use config::*;
pub use projection::{project, Projection, TimelineLine};

/// 桌面歌词的一行：已点亮部分 + 待唱部分。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OsdLine {
    pub current: String,
    pub pending: String,
}

/// 桌面歌词的一帧（初始快照 / 本地投影结果）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OsdFrame {
    /// 当前两行中的第一行（左上）；只剩一行时也用它。
    pub first: OsdLine,
    /// 当前两行中的第二行（右下）；只剩一行时为 `None`。
    pub second: Option<OsdLine>,
    pub playing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OsdMode {
    Lyrics,
    Loading,
    Idle,
}

/// 播放时钟锚点：OSD 用本地时钟在锚点之后插值。
#[derive(Clone, Copy, Debug)]
pub struct ClockAnchor {
    pub position: Duration,
    pub at: Instant,
    pub playing: bool,
}

impl ClockAnchor {
    pub fn estimated_position(&self) -> Duration {
        let advance = if self.playing {
            self.at.elapsed()
        } else {
            Duration::ZERO
        };
        self.position.saturating_add(advance)
    }
}

/// 工具栏按钮发给主程序的事件。
#[derive(Clone, Copy, Debug)]
pub enum OsdEvent {
    Prev,
    PlayPause,
    Next,
    ToggleLike,
    ToggleLock,
    TogglePassthrough,
    OpenSettings,
    Close,
}

#[derive(Clone, Debug)]
pub enum OsdCommand {
    /// 兼容 `enable(initial)` 的初始快照。
    Frame(OsdFrame),
    SetTimeline(Vec<TimelineLine>),
    SetClock(ClockAnchor),
    SetMode(OsdMode),
    SetVisible(bool),
    SetLocked(bool),
    /// 系统明暗变化（auto 主题跟随）。
    SetSystemDark(bool),
    /// 主题 / 外观配置变化，强制重绘两层窗口。
    RefreshTheme,
    Quit,
}

/// OSD 线程句柄。Drop 时停止线程，X11 连接断开后窗口由 X server 销毁。
pub struct OsdController {
    tx: Sender<OsdCommand>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl OsdController {
    pub fn start(initial: OsdFrame) -> anyhow::Result<Self> {
        if std::env::var_os("DISPLAY").is_none() {
            anyhow::bail!("DISPLAY is not set; desktop lyrics require XWayland/X11");
        }
        let (tx, rx): (Sender<OsdCommand>, Receiver<OsdCommand>) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let ready_for_error = ready_tx.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let worker = thread::Builder::new()
            .name("reyalpcisum-osd".to_owned())
            .spawn(move || {
                if let Err(error) = window::run(rx, worker_stop, initial, ready_tx) {
                    let _ = ready_for_error.try_send(Err(error.to_string()));
                    eprintln!("desktop lyrics OSD stopped: {error}");
                }
            })?;
        match ready_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                stop.store(true, Ordering::Release);
                let _ = worker.join();
                return Err(anyhow::anyhow!(error));
            }
            Err(_) => {
                stop.store(true, Ordering::Release);
                let _ = worker.join();
                return Err(anyhow::anyhow!("OSD thread stopped during initialization"));
            }
        }
        Ok(Self {
            tx,
            stop,
            worker: Some(worker),
        })
    }

    pub fn send(&self, command: OsdCommand) {
        let _ = self.tx.send(command);
    }

    pub fn is_running(&self) -> bool {
        !self.stop.load(Ordering::Acquire)
    }
}

impl Drop for OsdController {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.tx.send(OsdCommand::Quit);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// 全局 OSD 实例，供 app 的播放事件与未来的开关按钮共用。
static OSD: Mutex<Option<OsdController>> = Mutex::new(None);

/// 打开 OSD；已打开时只更新首帧。失败不会 panic，仅返回错误给 UI。
pub fn enable(initial: OsdFrame) -> anyhow::Result<()> {
    let mut slot = OSD
        .lock()
        .map_err(|_| anyhow::anyhow!("OSD lock poisoned"))?;
    if let Some(osd) = slot.as_ref() {
        if osd.is_running() {
            osd.send(OsdCommand::Frame(initial));
            osd.send(OsdCommand::SetVisible(true));
            return Ok(());
        }
    }
    *slot = Some(OsdController::start(initial)?);
    Ok(())
}

pub fn disable() {
    if let Ok(mut slot) = OSD.lock() {
        *slot = None;
    }
}

pub fn enabled() -> bool {
    OSD.lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(OsdController::is_running))
        .unwrap_or(false)
}

/// 切歌时一次性推送完整歌词时间轴。
pub fn publish_timeline(lines: Vec<TimelineLine>) {
    if let Ok(slot) = OSD.lock() {
        if let Some(osd) = slot.as_ref() {
            osd.send(OsdCommand::SetTimeline(lines));
        }
    }
}

/// 播放 / 暂停 / seek / 拖动预览时推送时钟锚点。
pub fn publish_clock(position: Duration, playing: bool) {
    if let Ok(slot) = OSD.lock() {
        if let Some(osd) = slot.as_ref() {
            osd.send(OsdCommand::SetClock(ClockAnchor {
                position,
                at: Instant::now(),
                playing,
            }));
        }
    }
}

pub fn publish_mode(mode: OsdMode) {
    if let Ok(slot) = OSD.lock() {
        if let Some(osd) = slot.as_ref() {
            osd.send(OsdCommand::SetMode(mode));
        }
    }
}

pub fn set_visible(visible: bool) {
    if let Ok(slot) = OSD.lock() {
        if let Some(osd) = slot.as_ref() {
            osd.send(OsdCommand::SetVisible(visible));
        }
    }
}

pub fn set_locked(locked: bool) {
    if let Ok(slot) = OSD.lock() {
        if let Some(osd) = slot.as_ref() {
            osd.send(OsdCommand::SetLocked(locked));
        }
    }
}

/// 把系统明暗状态推给 OSD；主题为 auto 时生效。
pub fn set_system_dark(dark: bool) {
    config::set_system_dark(dark);
    if let Ok(slot) = OSD.lock() {
        if let Some(osd) = slot.as_ref() {
            osd.send(OsdCommand::SetSystemDark(dark));
        }
    }
}

/// 设置主题并通知 OSD 重绘。
pub fn set_theme(value: u8) {
    config::set_theme(value);
    if let Ok(slot) = OSD.lock() {
        if let Some(osd) = slot.as_ref() {
            osd.send(OsdCommand::RefreshTheme);
        }
    }
}

/// 右上角叉按钮点击后，OSD 线程只发通知，不直接操作 GPUI 实体。
struct CloseSignal {
    tx: Sender<()>,
    rx: Mutex<Option<Receiver<()>>>,
}

fn close_signal() -> &'static CloseSignal {
    static SIGNAL: OnceLock<CloseSignal> = OnceLock::new();
    SIGNAL.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        CloseSignal {
            tx,
            rx: Mutex::new(Some(rx)),
        }
    })
}

pub fn take_close_receiver() -> Option<Receiver<()>> {
    close_signal().rx.lock().ok()?.take()
}

struct EventSignal {
    tx: Sender<OsdEvent>,
    rx: Mutex<Option<Receiver<OsdEvent>>>,
}

fn event_signal() -> &'static EventSignal {
    static SIGNAL: OnceLock<EventSignal> = OnceLock::new();
    SIGNAL.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        EventSignal {
            tx,
            rx: Mutex::new(Some(rx)),
        }
    })
}

pub fn take_event_receiver() -> Option<Receiver<OsdEvent>> {
    event_signal().rx.lock().ok()?.take()
}

pub(crate) fn notify_event(event: OsdEvent) {
    let _ = event_signal().tx.send(event);
}

pub(crate) fn notify_close() {
    let _ = close_signal().tx.send(());
}

/// OSD 本地动画帧间隔（约 60fps）。
pub const ANIMATION_INTERVAL: Duration = Duration::from_millis(16);
