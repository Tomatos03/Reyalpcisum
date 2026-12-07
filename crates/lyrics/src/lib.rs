//! X11/XWayland 桌面歌词 OSD。
//!
//! 主程序保持 native Wayland；本 crate 在独立线程连接 `DISPLAY`（GNOME 下是
//! XWayland），创建 `override-redirect` 透明窗口，并用 XShape input region
//! 控制可交互区域：普通模式整卡接收输入，穿透模式整卡放行、由卡片上沿的
//! 悬停带唤出工具栏。

mod config;
mod icons;
mod projection;
mod render;
mod toolbar;
mod wakeup;
mod window;

use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

pub use config::*;
pub use projection::{
    char_progress, project, Projection, ScrollTwoLineView, TimelineChar, TimelineLine,
};

/// 桌面歌词的一行：已点亮部分 + 待唱部分。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OsdLine {
    pub current: String,
    pub pending: String,
    /// `pending` 第一个字符已经点亮的比例（0.0..1.0）：逐字过渡时
    /// 在该字符内部按水平方向从左向右推进。正常流程不会出现 1.0
    /// （该字符已经并入 `current`），仅作兜底。
    pub partial: f32,
}

/// 双行歌词的槽位：第一槽固定在卡片左上，第二槽固定在右下。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OsdSlot {
    #[default]
    First,
    Second,
}

/// 桌面歌词的一帧（初始快照 / 本地投影结果）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OsdFrame {
    /// 左上槽位；单行模式下就是活跃行。
    pub first: OsdLine,
    /// 右下槽位；单行或没有下一行时为 `None`。
    pub second: Option<OsdLine>,
    /// 活跃行所在槽位，渲染器据此选择强调色，不靠槽位顺序猜测。
    pub active_slot: OsdSlot,
    pub playing: bool,
    /// 占位提示帧：没有歌曲 / 加载中 / 时间轴为空。
    /// 渲染器忽略显示模式与第二槽位，将提示文本在卡片内水平、垂直居中。
    pub centered_hint: bool,
    /// 滚动双行视图；交错 / 单行模式或占位帧为 `None`。
    pub scroll_two_line: Option<ScrollTwoLineView>,
}

impl OsdFrame {
    /// 占位提示帧：只含一行提示文本，并标记为需要居中显示。
    ///
    /// 是否占位由显式字段决定，不依赖文案内容，避免文案变化或 i18n 后失效。
    pub fn placeholder(text: impl Into<String>) -> Self {
        Self {
            first: OsdLine {
                current: text.into(),
                pending: String::new(),
                partial: 0.0,
            },
            second: None,
            active_slot: OsdSlot::First,
            playing: false,
            centered_hint: true,
            scroll_two_line: None,
        }
    }

    /// 当前活跃行。`active_slot` 与内容不一致时回退到左上槽位，避免 panic。
    pub fn active_line(&self) -> &OsdLine {
        match self.active_slot {
            OsdSlot::Second => self.second.as_ref().unwrap_or(&self.first),
            OsdSlot::First => &self.first,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OsdMode {
    /// 正常歌词。
    Lyrics,
    /// 正在加载歌曲（尚无可用播放地址）。
    Loading,
    /// 歌曲已在播放，正在等待歌词。
    LyricsLoading,
    /// 当前歌曲没有歌词，或歌词请求失败。
    NoLyrics,
    /// 播放失败。
    Error,
    /// 没有歌曲 / 已停止。
    Idle,
}

impl OsdMode {
    /// 是否需要加载呼吸动画（Loading / LyricsLoading）。
    pub fn is_loading(self) -> bool {
        matches!(self, Self::Loading | Self::LyricsLoading)
    }
}

/// 桌面歌词占位文案。由 app 推送本地化字符串，OSD crate 不内置中文。
#[derive(Clone, Debug, Default)]
pub struct OsdHints {
    pub song_loading: String,
    pub lyrics_loading: String,
    pub idle: String,
    pub no_lyrics: String,
    pub playback_failed: String,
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
    /// `enable(initial)` 的初始快照。
    Frame(OsdFrame),
    SetTimeline(Vec<TimelineLine>),
    SetClock(ClockAnchor),
    SetMode(OsdMode),
    /// 更新占位文案（语言切换等）。
    SetHints(OsdHints),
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
    /// 本实例自己的唤醒写端：Drop 时即使全局写端已被新实例替换也能唤醒旧线程。
    wake: UnixStream,
    /// 唤醒管道写端的代际编号；Drop 时只清理自己安装的那一份。
    wake_id: u64,
}

impl OsdController {
    pub fn start(initial: OsdFrame, hints: OsdHints) -> anyhow::Result<Self> {
        if std::env::var_os("DISPLAY").is_none() {
            anyhow::bail!("DISPLAY is not set; desktop lyrics require XWayland/X11");
        }
        let (tx, rx): (Sender<OsdCommand>, Receiver<OsdCommand>) = mpsc::channel();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let ready_for_error = ready_tx.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        // 命令与 config 写入都通过这对 socketpair 唤醒空闲中的 OSD 主循环。
        let (wake_reader, wake_writer) = wakeup::pair()?;
        let wake = wake_writer.try_clone()?;
        let wake_id = wakeup::install(wake_writer);
        let worker = match thread::Builder::new()
            .name("reyalpcisum-osd".to_owned())
            .spawn(move || {
                if let Err(error) =
                    window::run(rx, worker_stop, initial, hints, ready_tx, wake_reader)
                {
                    let _ = ready_for_error.try_send(Err(error.to_string()));
                    eprintln!("desktop lyrics OSD stopped: {error}");
                }
            }) {
            Ok(worker) => worker,
            Err(error) => {
                wakeup::clear(wake_id);
                return Err(error.into());
            }
        };
        match ready_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                stop.store(true, Ordering::Release);
                let _ = worker.join();
                wakeup::clear(wake_id);
                return Err(anyhow::anyhow!(error));
            }
            Err(_) => {
                stop.store(true, Ordering::Release);
                let _ = worker.join();
                wakeup::clear(wake_id);
                return Err(anyhow::anyhow!("OSD thread stopped during initialization"));
            }
        }
        Ok(Self {
            tx,
            stop,
            worker: Some(worker),
            wake,
            wake_id,
        })
    }

    pub fn send(&self, command: OsdCommand) {
        let _ = self.tx.send(command);
        wakeup::wake_stream(&self.wake);
    }

    pub fn is_running(&self) -> bool {
        !self.stop.load(Ordering::Acquire)
    }
}

impl Drop for OsdController {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.send(OsdCommand::Quit);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        wakeup::clear(self.wake_id);
    }
}

/// 全局 OSD 实例，供 app 的播放事件与未来的开关按钮共用。
static OSD: Mutex<Option<OsdController>> = Mutex::new(None);

/// 打开 OSD；已打开时只更新首帧与占位文案。失败不会 panic，仅返回错误给 UI。
pub fn enable(initial: OsdFrame, hints: OsdHints) -> anyhow::Result<()> {
    let mut slot = OSD
        .lock()
        .map_err(|_| anyhow::anyhow!("OSD lock poisoned"))?;
    if let Some(osd) = slot.as_ref() {
        if osd.is_running() {
            osd.send(OsdCommand::SetHints(hints));
            osd.send(OsdCommand::Frame(initial));
            osd.send(OsdCommand::SetVisible(true));
            return Ok(());
        }
    }
    *slot = Some(OsdController::start(initial, hints)?);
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

/// 更新占位文案；语言切换时由 app 调用。
pub fn publish_hints(hints: OsdHints) {
    if let Ok(slot) = OSD.lock() {
        if let Some(osd) = slot.as_ref() {
            osd.send(OsdCommand::SetHints(hints));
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

/// 一次性应用 UI 进程送来的外观快照，并立即重绘已开启的 OSD。
pub fn apply_appearance(theme: u8, opacity: u8, base: (u8, u8, u8, u8), active: (u8, u8, u8, u8)) {
    config::apply_appearance(theme, opacity, base, active);
    if let Ok(slot) = OSD.lock() {
        if let Some(osd) = slot.as_ref() {
            osd.send(OsdCommand::RefreshTheme);
        }
    }
}

/// 右上角叉按钮点击后，OSD 线程只发通知，不直接操作 GPUI 实体。
struct CloseSignal {
    tx: UnboundedSender<()>,
    rx: Mutex<Option<UnboundedReceiver<()>>>,
}

fn close_signal() -> &'static CloseSignal {
    static SIGNAL: OnceLock<CloseSignal> = OnceLock::new();
    SIGNAL.get_or_init(|| {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        CloseSignal {
            tx,
            rx: Mutex::new(Some(rx)),
        }
    })
}

/// 异步接收 OSD 关闭信号；主程序空闲 await，不再定时 `try_recv`。
pub fn take_close_receiver() -> Option<UnboundedReceiver<()>> {
    close_signal().rx.lock().ok()?.take()
}

struct EventSignal {
    tx: UnboundedSender<OsdEvent>,
    rx: Mutex<Option<UnboundedReceiver<OsdEvent>>>,
}

fn event_signal() -> &'static EventSignal {
    static SIGNAL: OnceLock<EventSignal> = OnceLock::new();
    SIGNAL.get_or_init(|| {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        EventSignal {
            tx,
            rx: Mutex::new(Some(rx)),
        }
    })
}

/// 异步接收 OSD 工具栏事件；OSD 未开启时任务只是挂起在通道上。
pub fn take_event_receiver() -> Option<UnboundedReceiver<OsdEvent>> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholder_frame_is_marked_centered() {
        let frame = OsdFrame::placeholder("等待播放歌曲");
        assert!(frame.centered_hint);
        assert!(frame.second.is_none());
        assert_eq!(frame.active_line().current, "等待播放歌曲");
        assert!(frame.active_line().pending.is_empty());
        assert!(!OsdFrame::default().centered_hint);
    }

    #[test]
    fn paused_clock_does_not_advance() {
        let anchor = ClockAnchor {
            position: Duration::from_secs(12),
            at: Instant::now() - Duration::from_secs(5),
            playing: false,
        };

        assert_eq!(anchor.estimated_position(), Duration::from_secs(12));
    }

    #[test]
    fn playing_clock_advances_from_the_anchor() {
        let anchor = ClockAnchor {
            position: Duration::from_secs(12),
            at: Instant::now() - Duration::from_secs(2),
            playing: true,
        };

        assert!(anchor.estimated_position() >= Duration::from_secs(14));
    }
}
