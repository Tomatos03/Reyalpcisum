//! service 与 UI 子进程之间的本地 IPC。
//!
//! 传输格式固定为「4 字节大端长度 + JSON」，只走 `$XDG_RUNTIME_DIR` 下的
//! Unix socket。socket 只允许同一 UID 连接；协议版本不匹配时由调用方拒绝。

use std::io::{self, Read, Write};
use std::path::PathBuf;

use reyalpcisum_core::player::controller::{PlayerControllerCommand, PlayerControllerEvent};
use reyalpcisum_core::service::dto::AudioQuality;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::update::UpdateStatus;

pub(crate) const PROTOCOL_VERSION: u32 = 3;
/// 单帧上限：歌词/大队列也能放下，同时避免异常长度把内存打满。
pub(crate) const MAX_FRAME_BYTES: usize = 8 * 1024 * 1024;
const SOCKET_DIR: &str = "reyalpcisum";
const SOCKET_FILE: &str = "ui.sock";

/// UI 子进程发给 service 的命令。播放命令直接复用领域类型，避免两套协议漂移。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum UiCommand {
    /// 连接后的第一帧；版本不匹配由 service 关闭连接。
    Hello {
        protocol: u32,
    },
    /// UI 已创建窗口，可用于托盘/第二实例的激活确认。
    Ready,
    /// UI 已处理对应 `seq` 的 Activate，window 已激活/聚焦。
    Activated {
        seq: u64,
    },
    /// UI 主动关闭到托盘；service 保留播放/托盘/OSD。
    Detach,
    /// 退出整个应用。
    Quit,
    Player(PlayerControllerCommand),
    SetOsdEnabled(bool),
    SetSystemDark(bool),
    SetLiked(bool),
    SetTrayTheme(bool),
    SetLocale(String),
    SetAudioQuality(AudioQuality),
    /// MV 覆盖层开关：service 的播放循环据此拒绝启动音乐，避免叠音。
    SetMvActive(bool),
    /// UI 的桌面歌词外观已写入本地配置；service 以这份快照为准。
    SetLyricsConfig(LyricsConfigIpc),
    /// UI 登录/登出/刷新后写入了 cookie，service 需要重新加载会话。
    SyncSession,
    /// 设置页请求检查更新；网络请求只能由 service 发起。
    CheckUpdate,
}

/// 设置页可修改的桌面歌词外观字段；OSD 的位置/锁定等运行时状态仍归 service。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LyricsConfigIpc {
    pub theme: u8,
    pub opacity: u8,
    pub base: [u8; 4],
    pub active: [u8; 4],
}

/// 当前播放状态的完整投影；`revision` 用于 UI 丢弃重复快照。
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct PlayerStateIpc {
    pub revision: u64,
    pub events: Vec<PlayerControllerEvent>,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ProgressIpc {
    pub position_ms: u64,
    pub duration_ms: u64,
}

/// service 发给 UI 的事件。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) enum ServiceEvent {
    /// 首连/重连的完整状态；之后只发送变化项。
    Snapshot {
        player: PlayerStateIpc,
        progress: ProgressIpc,
        volume: u32,
        osd_enabled: bool,
    },
    Player(PlayerStateIpc),
    Progress(ProgressIpc),
    Volume(u32),
    OsdEnabled(bool),
    /// 托盘/第二实例要求显示窗口；窗口不存在时 service 自己拉起 UI。
    Activate {
        token: Option<String>,
        open_settings: bool,
        /// 显示请求序号；UI 以 `UiCommand::Activated { seq }` 确认处理完毕。
        seq: u64,
    },
    /// 托盘「加入喜欢」：喜欢列表逻辑在 UI 进程，service 只转发动作。
    ToggleLike,
    /// 更新检查结果；`manual` 区分设置页点击与启动后台检查。
    UpdateStatus {
        manual: bool,
        status: UpdateStatus,
    },
    /// service 正在退出，UI 应清理窗口并结束。
    Shutdown,
}

/// `$XDG_RUNTIME_DIR/reyalpcisum/ui.sock`；没有运行时目录时返回 `None`。
pub(crate) fn socket_path() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .map(|base| base.join(SOCKET_DIR).join(SOCKET_FILE))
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
    use reyalpcisum_core::player::controller::PlayerControllerCommand;
    use reyalpcisum_core::player::model::{PlaybackState, TrackInfo};
    use std::time::Duration;

    fn sample_event() -> ServiceEvent {
        ServiceEvent::Player(PlayerStateIpc {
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

        let event = sample_event();
        write_frame(&mut server, &event).await.unwrap();
        let received: ServiceEvent = read_frame(&mut client).await.unwrap().unwrap();
        assert!(matches!(received, ServiceEvent::Player(_)));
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
    fn lyrics_config_round_trips_as_a_command() {
        let config = LyricsConfigIpc {
            theme: 2,
            opacity: 40,
            base: [0xFF, 0xFF, 0xFF, 0xFF],
            active: [0x00, 0x71, 0xE3, 0xFF],
        };
        let bytes = serde_json::to_vec(&UiCommand::SetLyricsConfig(config)).unwrap();
        let decoded: UiCommand = serde_json::from_slice(&bytes).unwrap();
        match decoded {
            UiCommand::SetLyricsConfig(decoded) => assert_eq!(decoded, config),
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn blocking_frame_round_trips_ui_handshake() {
        let mut buffer = Vec::new();
        let command = UiCommand::Hello {
            protocol: PROTOCOL_VERSION,
        };
        write_frame_blocking(&mut buffer, &command).unwrap();
        let mut reader = buffer.as_slice();
        let decoded: UiCommand = read_frame_blocking(&mut reader).unwrap().unwrap();
        assert!(matches!(decoded, UiCommand::Hello { protocol } if protocol == PROTOCOL_VERSION));
        assert!(read_frame_blocking::<_, UiCommand>(&mut reader)
            .unwrap()
            .is_none());
    }

    #[test]
    fn playback_state_round_trips_as_part_of_event() {
        let event = PlayerControllerEvent::StateChanged {
            state: PlaybackState::Failed("boom".into()),
        };
        let encoded = serde_json::to_vec(&event).unwrap();
        let decoded: PlayerControllerEvent = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded, event);
    }
}
