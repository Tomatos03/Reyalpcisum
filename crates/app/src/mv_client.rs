//! 主进程侧的 MV 子进程客户端：启动、控制协议、共享内存帧拷贝与关闭。
//!
//! GStreamer 视频插件/解码器一旦加载就不会卸载，因此 MV 解码运行在独立的
//! `--mv-helper` 进程里。关闭 MV 时销毁客户端即可终止子进程，内核会回收
//! 插件映射、解码缓冲与驱动分配。

use std::os::unix::fs::OpenOptionsExt as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use memmap2::Mmap;
use reyalpcisum_core::player::video::{MV_MAX_HEIGHT, MV_MAX_WIDTH};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::process::protocol::ui_mv::{
    MvHelperCommand, MvHelperEvent, MAX_FRAME_BYTES, PROTOCOL_VERSION, SHARED_BYTES, SLOT_COUNT,
};

/// 子进程完成映射并报告 `Ready` 的等待上限。
const READY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
/// 关闭时等待子进程优雅退出的上限；超时直接 kill。
const SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// helper 事件流。`Err` 表示子进程退出、协议损坏或读取失败。
pub(super) type MvEventReceiver = UnboundedReceiver<Result<MvHelperEvent, String>>;

/// 一个已启动并完成握手的 MV helper 进程。
pub(super) struct MvClient {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    shm: Mmap,
    path: PathBuf,
}

impl MvClient {
    /// 创建共享内存并启动 helper，等待 `Ready` 校验通过。
    pub(super) async fn spawn() -> Result<(Self, MvEventReceiver), String> {
        let exe =
            std::env::current_exe().map_err(|error| format!("无法定位可执行文件: {error}"))?;
        let (path, shm) = create_shared()?;

        let mut child = match Command::new(exe)
            .arg("--mv-helper")
            .env("REYALPCISUM_MV_SHM", &path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            // 子进程的诊断留在终端/日志里，不占用协议 stdout。
            .stderr(std::process::Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(child) => child,
            Err(error) => {
                let _ = std::fs::remove_file(&path);
                return Err(format!("启动 MV 播放组件失败: {error}"));
            }
        };

        let stdin = child.stdin.take();
        let stdout = match child.stdout.take() {
            Some(stdout) => stdout,
            None => {
                let _ = child.start_kill();
                let _ = std::fs::remove_file(&path);
                return Err("MV 播放组件没有可读的输出".to_string());
            }
        };

        let (tx, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(read_events(stdout, tx));

        let client = Self {
            child: Some(child),
            stdin,
            shm,
            path,
        };

        let ready = match tokio::time::timeout(READY_TIMEOUT, rx.recv()).await {
            Ok(Some(Ok(MvHelperEvent::Ready {
                version,
                slot_count,
                frame_bytes,
            }))) => validate_ready(version, slot_count, frame_bytes),
            Ok(Some(Ok(_))) => Err("MV 播放组件未按协议发送 Ready".to_string()),
            Ok(Some(Err(error))) => Err(error),
            Ok(None) => Err("MV 播放组件在握手前退出".to_string()),
            Err(_) => Err("等待 MV 播放组件就绪超时".to_string()),
        };

        match ready {
            Ok(()) => Ok((client, rx)),
            Err(error) => {
                // 客户端 Drop 会 kill 子进程并清理共享内存文件。
                drop(client);
                Err(error)
            }
        }
    }

    /// 写入一行 JSON 命令。
    pub(super) async fn send(&mut self, command: &MvHelperCommand) -> Result<(), String> {
        let mut line = serde_json::to_vec(command).map_err(|error| error.to_string())?;
        line.push(b'\n');
        let stdin = self
            .stdin
            .as_mut()
            .ok_or_else(|| "MV 播放组件命令通道已关闭".to_string())?;
        stdin
            .write_all(&line)
            .await
            .map_err(|error| format!("写入 MV 命令失败: {error}"))?;
        stdin
            .flush()
            .await
            .map_err(|error| format!("刷新 MV 命令失败: {error}"))
    }

    /// 把共享内存槽位里的一帧拷入可复用缓冲，返回写入的字节数。
    /// 元数据越界时返回 `None`，不触碰映射，也不修改缓冲。
    pub(super) fn copy_frame_into(
        &self,
        slot: u32,
        width: u32,
        height: u32,
        dest: &mut Vec<u8>,
    ) -> Option<usize> {
        copy_frame_into_buffer(&self.shm, slot, width, height, dest)
    }

    /// 请求子进程退出；超时后强制 kill。共享内存文件同时清理。
    pub(super) async fn shutdown(mut self) {
        let _ = self.send(&MvHelperCommand::Shutdown).await;
        // 关闭 stdin 让 helper 即使没读到 Shutdown 也会因 EOF 退出。
        self.stdin = None;
        let Some(mut child) = self.child.take() else {
            let _ = std::fs::remove_file(&self.path);
            return;
        };
        match tokio::time::timeout(SHUTDOWN_TIMEOUT, child.wait()).await {
            Ok(_) => {}
            Err(_) => {
                let _ = child.start_kill();
                let _ = child.wait().await;
            }
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for MvClient {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
            // Drop 不能 await；在 tokio 上下文里补一个 wait，避免托盘常驻时
            // 留下僵尸 helper。运行时已关闭则交给进程退出回收。
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = child.wait().await;
                });
            }
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

fn validate_ready(version: u32, slot_count: u32, frame_bytes: u64) -> Result<(), String> {
    if version != PROTOCOL_VERSION {
        return Err(format!(
            "MV 播放组件协议版本不匹配（期望 {PROTOCOL_VERSION}，实际 {version}）"
        ));
    }
    if slot_count as usize != SLOT_COUNT {
        return Err(format!(
            "MV 播放组件槽位数不匹配（期望 {SLOT_COUNT}，实际 {slot_count}）"
        ));
    }
    if frame_bytes as usize != MAX_FRAME_BYTES {
        return Err(format!(
            "MV 播放组件帧容量不匹配（期望 {MAX_FRAME_BYTES}，实际 {frame_bytes}）"
        ));
    }
    Ok(())
}

/// 校验帧尺寸并返回紧凑 BGRA 字节数。
pub(super) fn frame_byte_len(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 || width > MV_MAX_WIDTH || height > MV_MAX_HEIGHT {
        return None;
    }
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
}

/// 校验槽位与帧尺寸，返回共享内存中的 `[start, end)` 范围。
fn frame_range(slot: u32, width: u32, height: u32) -> Option<(usize, usize)> {
    let slot = slot as usize;
    if slot >= SLOT_COUNT {
        return None;
    }
    let len = frame_byte_len(width, height)?;
    if len > MAX_FRAME_BYTES {
        return None;
    }
    let start = slot.checked_mul(MAX_FRAME_BYTES)?;
    let end = start.checked_add(len)?;
    Some((start, end))
}

fn copy_frame_into_buffer(
    shm: &[u8],
    slot: u32,
    width: u32,
    height: u32,
    dest: &mut Vec<u8>,
) -> Option<usize> {
    let (start, end) = frame_range(slot, width, height)?;
    let source = shm.get(start..end)?;
    dest.clear();
    dest.reserve_exact(source.len());
    dest.extend_from_slice(source);
    Some(source.len())
}

async fn read_events(stdout: ChildStdout, tx: UnboundedSender<Result<MvHelperEvent, String>>) {
    let mut lines = BufReader::new(stdout).lines();
    loop {
        match lines.next_line().await {
            Ok(Some(line)) => {
                let line = line.trim();
                if line.is_empty() {
                    continue;
                }
                match serde_json::from_str::<MvHelperEvent>(line) {
                    Ok(event) => {
                        if tx.send(Ok(event)).is_err() {
                            break;
                        }
                    }
                    Err(error) => {
                        let _ = tx.send(Err(format!("MV 播放组件协议解析失败: {error}")));
                        break;
                    }
                }
            }
            Ok(None) => {
                let _ = tx.send(Err("MV 播放组件已退出".to_string()));
                break;
            }
            Err(error) => {
                let _ = tx.send(Err(format!("读取 MV 播放组件输出失败: {error}")));
                break;
            }
        }
    }
}

fn create_shared() -> Result<(PathBuf, Mmap), String> {
    static NEXT: AtomicU64 = AtomicU64::new(0);

    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .unwrap_or_else(|| PathBuf::from("/dev/shm"));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.subsec_nanos())
        .unwrap_or(0);
    let path = dir.join(format!(
        "reyalpcisum-mv-{}-{nanos}-{}.shm",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));

    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(|error| format!("创建 MV 共享内存失败: {error}"))?;

    let mapped = file
        .set_len(SHARED_BYTES as u64)
        .map_err(|error| format!("设置 MV 共享内存大小失败: {error}"))
        .and_then(|()| {
            // SAFETY: 文件以读写方式创建，映射长度即文件长度；主进程只读取槽位。
            unsafe { Mmap::map(&file) }.map_err(|error| format!("映射 MV 共享内存失败: {error}"))
        });

    match mapped {
        Ok(shm) => Ok((path, shm)),
        Err(error) => {
            let _ = std::fs::remove_file(&path);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_validation_rejects_mismatches() {
        assert!(
            validate_ready(PROTOCOL_VERSION, SLOT_COUNT as u32, MAX_FRAME_BYTES as u64).is_ok()
        );
        assert!(validate_ready(
            PROTOCOL_VERSION + 1,
            SLOT_COUNT as u32,
            MAX_FRAME_BYTES as u64
        )
        .is_err());
        assert!(validate_ready(
            PROTOCOL_VERSION,
            SLOT_COUNT as u32 + 1,
            MAX_FRAME_BYTES as u64
        )
        .is_err());
        assert!(validate_ready(
            PROTOCOL_VERSION,
            SLOT_COUNT as u32,
            MAX_FRAME_BYTES as u64 + 4
        )
        .is_err());
    }

    #[test]
    fn frame_range_validates_slots_and_dimensions() {
        assert_eq!(
            frame_range(0, MV_MAX_WIDTH, MV_MAX_HEIGHT),
            Some((0, MAX_FRAME_BYTES))
        );
        assert_eq!(
            frame_range(1, MV_MAX_WIDTH, MV_MAX_HEIGHT),
            Some((MAX_FRAME_BYTES, SHARED_BYTES))
        );
        assert_eq!(frame_range(SLOT_COUNT as u32, 2, 2), None);
        assert_eq!(frame_range(0, 0, 2), None);
        assert_eq!(frame_range(0, 2, 0), None);
        assert_eq!(frame_range(0, MV_MAX_WIDTH + 1, 1), None);
        assert_eq!(frame_range(0, 1, MV_MAX_HEIGHT + 1), None);
        assert_eq!(frame_range(0, 2, 2), Some((0, 16)));
    }

    #[test]
    fn copy_frame_into_reuses_destination_buffer() {
        let mut shm = vec![0u8; 64];
        for (index, byte) in shm.iter_mut().enumerate() {
            *byte = index as u8;
        }
        let mut dest = Vec::with_capacity(256);
        dest.extend_from_slice(b"stale");
        let ptr = dest.as_ptr();

        assert_eq!(copy_frame_into_buffer(&shm, 0, 2, 2, &mut dest), Some(16));
        assert_eq!(&dest[..], &shm[..16]);
        assert_eq!(dest.as_ptr(), ptr);

        shm[..16].fill(0xAB);
        assert_eq!(copy_frame_into_buffer(&shm, 0, 2, 2, &mut dest), Some(16));
        assert_eq!(&dest[..], &[0xAB; 16]);
        assert_eq!(dest.as_ptr(), ptr);

        let before = dest.clone();
        assert_eq!(copy_frame_into_buffer(&shm, 2, 2, 2, &mut dest), None);
        assert_eq!(copy_frame_into_buffer(&shm, 0, 0, 2, &mut dest), None);
        assert_eq!(copy_frame_into_buffer(&shm, 1, 1, 1, &mut dest), None);
        assert_eq!(copy_frame_into_buffer(&shm, 0, 8, 8, &mut dest), None);
        assert_eq!(dest, before);
    }
}
