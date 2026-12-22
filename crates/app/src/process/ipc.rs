//! service 与 UI 子进程之间的 Unix socket 与帧传输。
//!
//! 传输格式固定为「4 字节大端长度 + JSON」，只走 `$XDG_RUNTIME_DIR` 下的
//! Unix socket。socket 只允许同一 UID 连接；协议版本不匹配时由调用方拒绝。

use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::Serialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::UnixListener;

pub(crate) const PROTOCOL_VERSION: u32 = 9;
/// 单帧上限：歌词/大队列也能放下，同时避免异常长度把内存打满。
pub(crate) const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
const SOCKET_DIR: &str = "reyalpcisum";
const SOCKET_FILE: &str = "ui.sock";

/// `$XDG_RUNTIME_DIR/reyalpcisum/ui.sock`；没有运行时目录时返回 `None`。
pub(crate) fn socket_path() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .map(|base| base.join(SOCKET_DIR).join(SOCKET_FILE))
}

/// 在 `timeout` 内重试连接 Unix socket；UI 启动时用来等待 service 完成 bind。
pub(crate) fn connect_blocking(
    path: &Path,
    timeout: Duration,
) -> io::Result<std::os::unix::net::UnixStream> {
    let deadline = Instant::now() + timeout;
    loop {
        match std::os::unix::net::UnixStream::connect(path) {
            Ok(stream) => return Ok(stream),
            Err(error) if Instant::now() >= deadline => return Err(error),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// socket 路径的 `(dev, ino)`。`fstat` 监听 fd 得到的是 sockfs 的 inode，
/// 与路径上的文件 inode 不同，所以必须在 bind 之后记录路径本身。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SocketId {
    dev: u64,
    ino: u64,
}

fn socket_id(path: &Path) -> io::Result<SocketId> {
    use std::os::unix::fs::MetadataExt as _;

    let metadata = std::fs::metadata(path)?;
    Ok(SocketId {
        dev: metadata.dev(),
        ino: metadata.ino(),
    })
}

/// `0700`（`rwx------`）：只有所有者能进入和写入 socket 目录，其他用户无法抢占入口。
const SOCKET_DIR_MODE: u32 = 0o700;
/// `0600`（`rw-------`）：Unix socket 能否连接由文件权限位决定，只允许同 UID。
const SOCKET_FILE_MODE: u32 = 0o600;

pub(crate) fn bind(path: &Path) -> io::Result<(UnixListener, SocketId)> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("IPC socket 没有父目录"))?;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(SOCKET_DIR_MODE))?;

    // 有活监听者时绝不 unlink：那会把正在运行的 service 的 UI 入口偷走。
    match std::os::unix::net::UnixStream::connect(path) {
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!("IPC socket 已被其他 service 占用: {}", path.display()),
            ));
        }
        // 不存在或只是残留 socket 文件，可以安全清理。
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) => {}
        Err(error) => return Err(error),
    }

    // socket 文件可能是残留的旧 socket, 先尝试删除后再执行 bind。
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(SOCKET_FILE_MODE))?;
    let id = socket_id(path)?;
    Ok((listener, id))
}

/// 路径是否仍是 bind 时那个 socket；被删除或被别的进程替换时返回 `false`。
pub(crate) fn socket_path_is(path: &Path, expected: SocketId) -> bool {
    socket_id(path).is_ok_and(|id| id == expected)
}

/// 当前 UID；用于校验 Unix socket 对端。
pub(crate) fn current_uid() -> u32 {
    // SAFETY: geteuid 只读取当前进程的凭据，没有内存安全前提。
    unsafe { libc::geteuid() }
}

/// 检查对端是否与当前进程同 UID。
pub(crate) fn peer_is_same_uid(stream: &tokio::net::UnixStream) -> io::Result<bool> {
    Ok(stream.peer_cred()?.uid() == current_uid())
}

/// 写一帧 JSON。零长度和超大帧直接报错，调用方负责关闭连接。
pub(crate) fn encode_frame<T: Serialize>(value: &T) -> io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    if bytes.is_empty() || bytes.len() > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("IPC 帧长度非法: {}", bytes.len()),
        ));
    }
    Ok(bytes)
}

pub(crate) async fn write_frame<W, T>(writer: &mut W, value: &T) -> io::Result<()>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let bytes = encode_frame(value)?;
    writer
        .write_all(&(bytes.len() as u32).to_be_bytes())
        .await?;
    writer.write_all(&bytes).await?;
    writer.flush().await
}

/// 同步写一帧；UI 握手与 `Quit`/`Detach` 需要保证在退出前落盘。
pub(crate) fn write_frame_blocking<W, T>(writer: &mut W, value: &T) -> io::Result<()>
where
    W: Write,
    T: Serialize,
{
    let bytes = encode_frame(value)?;
    writer.write_all(&(bytes.len() as u32).to_be_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()
}

/// 读一帧 JSON。连接正常结束时返回 `Ok(None)`。
pub(crate) async fn read_frame<R, T>(reader: &mut R) -> io::Result<Option<T>>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let Some(len) = read_len_async(reader).await? else {
        return Ok(None);
    };
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await?;
    serde_json::from_slice(&payload)
        .map(Some)
        .map_err(io::Error::other)
}

/// 同步读一帧；只用于 UI 握手阶段。
pub(crate) fn read_frame_blocking<R, T>(reader: &mut R) -> io::Result<Option<T>>
where
    R: Read,
    T: DeserializeOwned,
{
    let Some(len) = read_len_blocking(reader)? else {
        return Ok(None);
    };
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    serde_json::from_slice(&payload)
        .map(Some)
        .map_err(io::Error::other)
}

fn check_len(len: usize) -> io::Result<usize> {
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("IPC 帧长度非法: {len}"),
        ));
    }
    Ok(len)
}

async fn read_len_async<R: AsyncRead + Unpin>(reader: &mut R) -> io::Result<Option<usize>> {
    let mut header = [0u8; 4];
    let mut filled = 0;
    while filled < header.len() {
        let read = reader.read(&mut header[filled..]).await?;
        if read == 0 {
            return if filled == 0 {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "IPC 长度头被截断",
                ))
            };
        }
        filled += read;
    }
    check_len(u32::from_be_bytes(header) as usize).map(Some)
}

fn read_len_blocking<R: Read>(reader: &mut R) -> io::Result<Option<usize>> {
    let mut header = [0u8; 4];
    let mut filled = 0;
    while filled < header.len() {
        let read = reader.read(&mut header[filled..])?;
        if read == 0 {
            return if filled == 0 {
                Ok(None)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "IPC 长度头被截断",
                ))
            };
        }
        filled += read;
    }
    check_len(u32::from_be_bytes(header) as usize).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::protocol::service_ui::{PlayerStateIpc, ServiceCommand, UiCommand};
    use reyalpcisum_core::player::controller::{PlayerControllerCommand, PlayerControllerEvent};
    use reyalpcisum_core::player::model::TrackInfo;
    use std::time::Duration;

    fn sample_command() -> ServiceCommand {
        ServiceCommand::Player(PlayerStateIpc {
            revision: 1,
            events: vec![PlayerControllerEvent::TrackInfoChanged {
                track: Some(
                    TrackInfo::new(
                        42,
                        "晴天",
                        "周杰伦",
                        Duration::from_secs(269),
                        Some("https://example.com/cover.jpg".into()),
                    )
                    .with_artist_id(Some(7)),
                ),
            }],
            playing_collection: None,
            song_id: Some(42),
            lyric_state: Some(reyalpcisum_core::player::model::LyricState::Loading),
            queue_ids: Some(std::sync::Arc::new(vec![42])),
        })
    }

    #[tokio::test]
    async fn frame_round_trips_commands_and_events() {
        let (mut client, mut server) = tokio::io::duplex(64 * 1024);
        let command = UiCommand::Player(PlayerControllerCommand::PlayQueue {
            song_ids: vec![1, 2, 3],
        });
        write_frame(&mut client, &command).await.unwrap();
        let received: UiCommand = read_frame(&mut server).await.unwrap().unwrap();
        assert!(matches!(
            received,
            UiCommand::Player(PlayerControllerCommand::PlayQueue { song_ids })
                if song_ids == vec![1, 2, 3]
        ));

        let event = sample_command();
        write_frame(&mut server, &event).await.unwrap();
        let received: ServiceCommand = read_frame(&mut client).await.unwrap().unwrap();
        assert!(matches!(received, ServiceCommand::Player(_)));
    }

    #[tokio::test]
    async fn eof_returns_none() {
        let (mut client, server) = tokio::io::duplex(64);
        drop(server);
        let result: io::Result<Option<UiCommand>> = read_frame(&mut client).await;
        assert!(matches!(result, Ok(None)));
    }

    #[tokio::test]
    async fn truncated_header_is_an_error_not_clean_eof() {
        let (mut client, mut server) = tokio::io::duplex(64);
        client.write_all(&[0, 0]).await.unwrap();
        drop(client);
        let result: io::Result<Option<UiCommand>> = read_frame(&mut server).await;
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::UnexpectedEof));
    }

    #[tokio::test]
    async fn oversized_frame_is_rejected_before_allocating() {
        let (mut client, mut server) = tokio::io::duplex(64);
        client
            .write_all(&((MAX_FRAME_BYTES + 1) as u32).to_be_bytes())
            .await
            .unwrap();
        let result: io::Result<Option<UiCommand>> = read_frame(&mut server).await;
        assert!(matches!(result, Err(error) if error.kind() == io::ErrorKind::InvalidData));
    }

    #[test]
    fn blocking_frame_round_trips_ui_handshake() {
        let mut buffer = Vec::new();
        let command = UiCommand::VersionCheck {
            protocol_version: PROTOCOL_VERSION,
        };
        write_frame_blocking(&mut buffer, &command).unwrap();
        let mut reader = buffer.as_slice();
        let decoded: UiCommand = read_frame_blocking(&mut reader).unwrap().unwrap();
        assert!(
            matches!(decoded, UiCommand::VersionCheck { protocol_version } if protocol_version == PROTOCOL_VERSION)
        );
        assert!(read_frame_blocking::<_, UiCommand>(&mut reader)
            .unwrap()
            .is_none());
    }

    /// 只有残留文件可以被清理；仍在监听的 socket 绝不能被第二个 service 抢走。
    #[test]
    fn bind_never_steals_a_live_socket() {
        // `bind` 使用 tokio 的 UnixListener，必须在 runtime 上下文中调用。
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let _guard = runtime.enter();

        let dir =
            std::env::temp_dir().join(format!("reyalpcisum-ipc-test-{}-steal", std::process::id()));
        let path = dir.join("ui.sock");

        let (live, _) = bind(&path).expect("首次绑定");
        let stolen = bind(&path);
        assert!(
            matches!(
                stolen,
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse
            ),
            "必须拒绝覆盖仍在监听的 socket"
        );
        drop(live);

        // 监听者退出后只剩残留文件，应允许接管。
        let (rebind, _) = bind(&path).expect("残留 socket 应可清理");
        drop(rebind);

        std::fs::remove_file(&path).ok();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn socket_id_detects_path_removal_and_replacement() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("test runtime");
        let _guard = runtime.enter();

        let dir =
            std::env::temp_dir().join(format!("reyalpcisum-ipc-test-{}-id", std::process::id()));
        let path = dir.join("ui.sock");

        let (listener, id) = bind(&path).expect("bind");
        assert!(socket_path_is(&path, id), "自己绑定的 socket 应匹配");

        std::fs::remove_file(&path).ok();
        assert!(!socket_path_is(&path, id), "路径被删后应不匹配");

        // 同一路径被重新绑定后 inode 改变，也必须判定为「不再是我的」。
        let (replacement, _) = bind(&path).expect("replacement bind");
        assert!(!socket_path_is(&path, id), "路径被替换后应不匹配");

        drop(replacement);
        drop(listener);
        std::fs::remove_file(&path).ok();
        std::fs::remove_dir_all(&dir).ok();
    }
}
