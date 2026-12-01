//! OSD 线程唤醒：命令通道与设置页配置写入通过 1 字节 socketpair 唤醒 `poll`。
//!
//! 主循环空闲时阻塞在 X 连接与唤醒管道的 `poll` 上；任何 `OsdCommand` 或
//! config 写入都会写一个字节，让主循环立即回到事件处理，不再依赖固定 sleep。

use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

static WRITER: Mutex<Option<(u64, UnixStream)>> = Mutex::new(None);
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// 创建一对非阻塞唤醒端点：读端交给 OSD 主循环，写端由 [`install`] 接管
/// （控制器另存一个 clone，用于自身的命令唤醒）。
pub(crate) fn pair() -> std::io::Result<(UnixStream, UnixStream)> {
    let (reader, writer) = UnixStream::pair()?;
    reader.set_nonblocking(true)?;
    writer.set_nonblocking(true)?;
    Ok((reader, writer))
}

/// 安装当前 OSD 实例的写端，返回用于 [`clear`] 的代际编号。
///
/// 旧实例可能在稍后 Drop，代际编号保证它不会误清掉新实例的写端。
pub(crate) fn install(writer: UnixStream) -> u64 {
    let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;
    if let Ok(mut slot) = WRITER.lock() {
        *slot = Some((generation, writer));
    }
    generation
}

pub(crate) fn clear(generation: u64) {
    if let Ok(mut slot) = WRITER.lock() {
        if slot.as_ref().map(|(current, _)| *current) == Some(generation) {
            *slot = None;
        }
    }
}

/// 写入 1 字节唤醒主循环。写端非阻塞，缓冲区已满说明已有待处理唤醒，忽略即可。
pub(crate) fn wake_stream(writer: &UnixStream) {
    let _ = rustix::io::write(writer, &[1]);
}

/// 唤醒当前 OSD 实例（设置页直接写 config 时使用）。
pub(crate) fn wake() {
    let Ok(slot) = WRITER.lock() else {
        return;
    };
    let Some((_, writer)) = slot.as_ref() else {
        return;
    };
    wake_stream(writer);
}
