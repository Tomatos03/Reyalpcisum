//! `reyalpcisum --mv-helper`：在独立进程里运行 GStreamer MV 播放器。
//!
//! GStreamer 视频插件、解码器与驱动分配一旦加载就不会在进程内卸载。把 MV
//! 播放放在这里，主进程关闭覆盖层时终止本进程，RSS 由内核一次性回收。

use std::io::{BufRead as _, BufWriter};
use std::time::{Duration, Instant};

use memmap2::MmapMut;
use reyalpcisum_core::player::model::PlaybackState;
use reyalpcisum_core::player::video::{MvVideoCommand, MvVideoEvent, MvVideoFrame, MvVideoPlayer};
use tokio::sync::mpsc::{self, Receiver, UnboundedReceiver, UnboundedSender};

use super::protocol::ui_mv::{
    MvHelperCommand, MvHelperEvent, MvHelperState, MAX_FRAME_BYTES, PROTOCOL_VERSION, SHARED_BYTES,
    SLOT_COUNT,
};

/// 与主进程 progress 刷新频率保持一致。
const POSITION_INTERVAL: Duration = Duration::from_millis(100);
/// seek 后保持目标位置的窗口，避免 FLUSH 完成前进度条回跳。
const SEEK_HOLD: Duration = Duration::from_secs(1);

pub(crate) fn run() {
    if let Err(error) = run_inner() {
        eprintln!("[mv-helper] {error}");
        std::process::exit(2);
    }
}

fn run_inner() -> Result<(), String> {
    let path = std::env::var_os("REYALPCISUM_MV_SHM")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| "缺少 REYALPCISUM_MV_SHM 环境变量".to_string())?;

    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| format!("打开 MV 共享内存失败: {error}"))?;
    // SAFETY: 文件由父进程以读写方式创建，长度不小于 SHARED_BYTES；双方按槽位访问。
    let shm = unsafe { MmapMut::map_mut(&file) }
        .map_err(|error| format!("映射 MV 共享内存失败: {error}"))?;
    if shm.len() < SHARED_BYTES {
        return Err(format!(
            "MV 共享内存过小（期望 {SHARED_BYTES}，实际 {}）",
            shm.len()
        ));
    }
    // 父进程可能异常退出；映射建立后立即 unlink，双方取消映射时内核回收页面。
    let _ = std::fs::remove_file(&path);

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("创建 MV helper 运行时失败: {error}"))?;
    runtime.block_on(event_loop(shm));
    Ok(())
}

async fn event_loop(mut shm: MmapMut) {
    let (command_tx, mut command_rx) = mpsc::unbounded_channel();
    spawn_command_reader(command_tx);

    let stdout = std::io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    let mut slots = [false; SLOT_COUNT];

    let mut player: Option<MvVideoPlayer> = None;
    let mut events: Option<UnboundedReceiver<MvVideoEvent>> = None;
    let mut frames: Option<Receiver<MvVideoFrame>> = None;

    let mut state = PlaybackState::Idle;
    let mut request = 0u64;
    let mut last_position = Duration::ZERO;
    let mut last_duration = Duration::ZERO;
    let mut seek_target: Option<(Duration, Instant)> = None;

    let ready = MvHelperEvent::Ready {
        version: PROTOCOL_VERSION,
        slot_count: SLOT_COUNT as u32,
        frame_bytes: MAX_FRAME_BYTES as u64,
    };
    if write_event(&mut out, &ready).is_err() {
        return;
    }

    let mut ticker = tokio::time::interval(POSITION_INTERVAL);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    'session: loop {
        tokio::select! {
            command = command_rx.recv() => {
                match command {
                    // None：读线程已结束；Err：父进程退出或协议损坏。
                    None | Some(Err(_)) => break,
                    Some(Ok(MvHelperCommand::Shutdown)) => break,
                    Some(Ok(command)) => {
                        match command {
                            MvHelperCommand::Load { request: next, url, volume, device } => {
                                request = next;
                                last_position = Duration::ZERO;
                                last_duration = Duration::ZERO;
                                seek_target = None;
                                release_player(&mut player, &mut events, &mut frames);
                                state = PlaybackState::Loading;
                                match MvVideoPlayer::new(volume, device) {
                                    Ok((new_player, event_rx, frame_rx)) => {
                                        match new_player.handle(&MvVideoCommand::Load { url }) {
                                            Ok(()) => {
                                                player = Some(new_player);
                                                events = Some(event_rx);
                                                frames = Some(frame_rx);
                                                if send_state(&mut out, request, &state).is_err() {
                                                    break 'session;
                                                }
                                            }
                                            Err(error) => {
                                                drop(new_player);
                                                if fail(&mut out, request, &mut state, error.to_string()).is_err() {
                                                    break 'session;
                                                }
                                            }
                                        }
                                    }
                                    Err(error) => {
                                        if fail(&mut out, request, &mut state, error.to_string()).is_err() {
                                            break 'session;
                                        }
                                    }
                                }
                            }
                            MvHelperCommand::Play { request: target } => {
                                if target != request {
                                    continue;
                                }
                                let Some(active) = player.as_ref() else { continue };
                                match active.handle(&MvVideoCommand::Play) {
                                    Ok(()) => {
                                        state = PlaybackState::Playing;
                                        if send_state(&mut out, request, &state).is_err() {
                                            break 'session;
                                        }
                                    }
                                    Err(error) => {
                                        let message = error.to_string();
                                        release_player(&mut player, &mut events, &mut frames);
                                        if fail(&mut out, request, &mut state, message).is_err() {
                                            break 'session;
                                        }
                                    }
                                }
                            }
                            MvHelperCommand::Pause { request: target } => {
                                if target != request {
                                    continue;
                                }
                                let Some(active) = player.as_ref() else { continue };
                                match active.handle(&MvVideoCommand::Pause) {
                                    Ok(()) => {
                                        state = PlaybackState::Paused;
                                        if send_state(&mut out, request, &state).is_err() {
                                            break 'session;
                                        }
                                    }
                                    Err(error) => {
                                        let message = error.to_string();
                                        release_player(&mut player, &mut events, &mut frames);
                                        if fail(&mut out, request, &mut state, message).is_err() {
                                            break 'session;
                                        }
                                    }
                                }
                            }
                            MvHelperCommand::Seek { request: target, position_ms } => {
                                if target != request {
                                    continue;
                                }
                                let Some(active) = player.as_ref() else { continue };
                                let position = Duration::from_millis(position_ms);
                                match active.handle(&MvVideoCommand::Seek { position }) {
                                    Ok(()) => {
                                        last_position = position;
                                        seek_target = Some((position, Instant::now() + SEEK_HOLD));
                                    }
                                    Err(error) => {
                                        let message = error.to_string();
                                        release_player(&mut player, &mut events, &mut frames);
                                        if fail(&mut out, request, &mut state, message).is_err() {
                                            break 'session;
                                        }
                                    }
                                }
                            }
                            MvHelperCommand::Switch { request: next, url, position_ms, autoplay } => {
                                request = next;
                                let position = Duration::from_millis(position_ms);
                                let Some(active) = player.as_ref() else {
                                    if fail(&mut out, request, &mut state, "MV 播放器未就绪".to_string()).is_err() {
                                        break 'session;
                                    }
                                    continue;
                                };
                                state = PlaybackState::Loading;
                                match active.handle(&MvVideoCommand::Switch { url, position, autoplay }) {
                                    Ok(()) => {
                                        last_position = position;
                                        seek_target = if position.is_zero() {
                                            None
                                        } else {
                                            Some((position, Instant::now() + SEEK_HOLD))
                                        };
                                        if send_state(&mut out, request, &state).is_err() {
                                            break 'session;
                                        }
                                    }
                                    Err(error) => {
                                        let message = error.to_string();
                                        release_player(&mut player, &mut events, &mut frames);
                                        if fail(&mut out, request, &mut state, message).is_err() {
                                            break 'session;
                                        }
                                    }
                                }
                            }
                            MvHelperCommand::Stop => {
                                if let Some(active) = player.as_ref() {
                                    let _ = active.handle(&MvVideoCommand::Stop);
                                }
                                state = PlaybackState::Idle;
                                last_position = Duration::ZERO;
                                seek_target = None;
                                if send_state(&mut out, request, &state).is_err() {
                                    break 'session;
                                }
                            }
                            MvHelperCommand::Ack { slot } => {
                                if let Some(free) = slots.get_mut(slot as usize) {
                                    *free = false;
                                }
                            }
                            MvHelperCommand::Shutdown => break 'session,
                        }
                    }
                }
            }
            event = next_event(&mut events) => {
                match event {
                    None => events = None,
                    Some(MvVideoEvent::StateChanged { state: next }) => {
                        // Load 先 set_state(Null) 会短暂发 Idle；加载期间忽略它，避免闪回。
                        if matches!(state, PlaybackState::Loading)
                            && matches!(next, PlaybackState::Idle)
                        {
                            continue;
                        }
                        if next == state {
                            continue;
                        }
                        state = next;
                        if send_state(&mut out, request, &state).is_err() {
                            break 'session;
                        }
                    }
                    Some(MvVideoEvent::EndOfStream) => {
                        state = PlaybackState::Ended;
                        if write_event(&mut out, &MvHelperEvent::EndOfStream { request }).is_err() {
                            break 'session;
                        }
                    }
                    Some(MvVideoEvent::Failed { message }) => {
                        release_player(&mut player, &mut events, &mut frames);
                        if fail(&mut out, request, &mut state, message).is_err() {
                            break 'session;
                        }
                    }
                }
            }
            frame = next_frame(&mut frames) => {
                let Some(frame) = frame else {
                    frames = None;
                    continue;
                };
                let Some(slot) = slots.iter().position(|used| !*used) else {
                    // 父进程来不及消费：丢帧而不是阻塞解码，和旧的 2 帧队列语义一致。
                    continue;
                };
                let Some(len) = (frame.width as usize)
                    .checked_mul(frame.height as usize)
                    .and_then(|pixels| pixels.checked_mul(4))
                else {
                    continue;
                };
                if len == 0 || len > MAX_FRAME_BYTES {
                    continue;
                }
                let Some(start) = slot.checked_mul(MAX_FRAME_BYTES) else {
                    continue;
                };
                let Some(end) = start.checked_add(len) else {
                    continue;
                };
                let Some(target) = shm.get_mut(start..end) else {
                    continue;
                };
                // 把 appsink 样本的像素行直接写入共享内存槽位，只拷贝一次。
                if frame.write_bgra(target) != Some(len) {
                    continue;
                }
                slots[slot] = true;

                let event = MvHelperEvent::Frame {
                    request,
                    slot: slot as u32,
                    width: frame.width,
                    height: frame.height,
                    pts_ms: frame
                        .pts
                        .map(|pts| u64::try_from(pts.as_millis()).unwrap_or(u64::MAX)),
                };
                if write_event(&mut out, &event).is_err() {
                    break 'session;
                }
            }
            _ = ticker.tick() => {
                if !state.is_playing() {
                    continue;
                }
                let Some(active) = player.as_ref() else { continue };
                if publish_position(
                    &mut out,
                    request,
                    active,
                    &mut last_position,
                    &mut last_duration,
                    &mut seek_target,
                )
                .is_err()
                {
                    break 'session;
                }
            }
        }
    }

    release_player(&mut player, &mut events, &mut frames);
    let _ = write_event(&mut out, &MvHelperEvent::Bye);
}

fn spawn_command_reader(tx: UnboundedSender<Result<MvHelperCommand, String>>) {
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(line) => {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }
                    match serde_json::from_str::<MvHelperCommand>(line) {
                        Ok(command) => {
                            if tx.send(Ok(command)).is_err() {
                                return;
                            }
                        }
                        Err(error) => {
                            let _ = tx.send(Err(format!("解析 MV 命令失败: {error}")));
                            return;
                        }
                    }
                }
                Err(error) => {
                    let _ = tx.send(Err(format!("读取 MV 命令失败: {error}")));
                    return;
                }
            }
        }
        // stdin 关闭即父进程退出。
        let _ = tx.send(Err("父进程已退出".to_string()));
    });
}

fn release_player(
    player: &mut Option<MvVideoPlayer>,
    events: &mut Option<UnboundedReceiver<MvVideoEvent>>,
    frames: &mut Option<Receiver<MvVideoFrame>>,
) {
    *events = None;
    *frames = None;
    if let Some(player) = player.take() {
        // Drop 会停止管线并 join 两个 worker；helper 没有 UI 线程，短暂阻塞可以接受。
        drop(player);
    }
}

fn send_state(
    out: &mut impl std::io::Write,
    request: u64,
    state: &PlaybackState,
) -> std::io::Result<()> {
    write_event(
        out,
        &MvHelperEvent::StateChanged {
            request,
            state: MvHelperState::from(state.clone()),
        },
    )
}

fn fail(
    out: &mut impl std::io::Write,
    request: u64,
    state: &mut PlaybackState,
    message: String,
) -> std::io::Result<()> {
    *state = PlaybackState::Failed(message.clone());
    write_event(
        out,
        &MvHelperEvent::StateChanged {
            request,
            state: MvHelperState::Failed(message),
        },
    )
}

fn write_event(out: &mut impl std::io::Write, event: &MvHelperEvent) -> std::io::Result<()> {
    let line = serde_json::to_string(event)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::Other, error))?;
    out.write_all(line.as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()
}

fn publish_position(
    out: &mut impl std::io::Write,
    request: u64,
    player: &MvVideoPlayer,
    last_position: &mut Duration,
    last_duration: &mut Duration,
    seek_target: &mut Option<(Duration, Instant)>,
) -> std::io::Result<()> {
    let raw_position = player.position().unwrap_or(*last_position);
    let position = match *seek_target {
        Some((target, until)) if Instant::now() < until => {
            if raw_position.abs_diff(target) <= Duration::from_millis(400) {
                *seek_target = None;
                raw_position
            } else {
                target
            }
        }
        Some(_) => {
            *seek_target = None;
            raw_position
        }
        None => raw_position,
    };
    let duration = player
        .duration()
        .unwrap_or(*last_duration)
        .max(*last_duration);
    if position == *last_position && duration == *last_duration {
        return Ok(());
    }
    *last_position = position;
    *last_duration = duration;
    write_event(
        out,
        &MvHelperEvent::Position {
            request,
            ms: to_millis(position),
        },
    )?;
    write_event(
        out,
        &MvHelperEvent::Duration {
            request,
            ms: to_millis(duration),
        },
    )
}

fn to_millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

async fn next_event(
    receiver: &mut Option<UnboundedReceiver<MvVideoEvent>>,
) -> Option<MvVideoEvent> {
    match receiver {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

async fn next_frame(receiver: &mut Option<Receiver<MvVideoFrame>>) -> Option<MvVideoFrame> {
    match receiver {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}
