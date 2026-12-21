//! UI 进程与 `--mv-helper` 子进程之间的控制协议。
//!
//! 协议只传元数据；像素放在共享内存的固定槽位里，避免把每帧 3.7–8.3 MiB
//! 的 BGRA 数据塞进管道或 JSON。子进程独占 GStreamer 视频插件与解码器，
//! UI 进程关闭 MV 时直接终止子进程，由内核回收这部分内存。

use reyalpcisum_core::player::model::PlaybackState;
use reyalpcisum_core::player::video::{MV_MAX_HEIGHT, MV_MAX_WIDTH};
use serde::{Deserialize, Serialize};

/// 协议版本；UI 进程与 helper 必须一致。
pub(crate) const PROTOCOL_VERSION: u32 = 1;
/// 共享内存帧槽位数量。2 个槽位支持 UI 进程拷贝当前帧时 helper 写入另一个空闲槽位，无空闲槽位时丢帧。
pub(crate) const SLOT_COUNT: usize = 2;
/// 单个槽位的字节数：按 1080p BGRA 预留，清晰度切换不需要重新映射。
pub(crate) const MAX_FRAME_BYTES: usize = MV_MAX_WIDTH as usize * MV_MAX_HEIGHT as usize * 4;

/// 共享内存总字节数。
pub(crate) const SHARED_BYTES: usize = MAX_FRAME_BYTES * SLOT_COUNT;

/// UI 进程 → helper。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum MvHelperCommand {
    /// 重建管线并加载新地址；同时应用音量与输出设备。
    Load {
        request: u64,
        url: String,
        volume: u32,
        device: Option<String>,
    },
    Play {
        request: u64,
    },
    Pause {
        request: u64,
    },
    Seek {
        request: u64,
        position_ms: u64,
    },
    /// 不销毁播放器，切换清晰度地址并恢复位置与播放状态。
    Switch {
        request: u64,
        url: String,
        position_ms: u64,
        autoplay: bool,
    },
    /// 停止当前媒体但保留进程，用于打开下一个 MV 前立即静音。
    Stop,
    /// UI 进程已消费完该槽位，可以覆盖。
    Ack {
        slot: u32,
    },
    Shutdown,
}

/// helper → UI 进程。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum MvHelperEvent {
    Ready {
        version: u32,
        slot_count: u32,
        frame_bytes: u64,
    },
    StateChanged {
        request: u64,
        state: MvHelperState,
    },
    Duration {
        request: u64,
        ms: u64,
    },
    Position {
        request: u64,
        ms: u64,
    },
    Frame {
        request: u64,
        slot: u32,
        width: u32,
        height: u32,
        pts_ms: Option<u64>,
    },
    EndOfStream {
        request: u64,
    },
    Bye,
}

/// 协议内的播放状态；`PlaybackState` 属于领域模型，不直接参与序列化。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum MvHelperState {
    Idle,
    Loading,
    Playing,
    Paused,
    Ended,
    Failed(String),
}

impl From<PlaybackState> for MvHelperState {
    fn from(state: PlaybackState) -> Self {
        match state {
            PlaybackState::Idle => Self::Idle,
            PlaybackState::Loading => Self::Loading,
            PlaybackState::Playing => Self::Playing,
            PlaybackState::Paused => Self::Paused,
            PlaybackState::Ended => Self::Ended,
            PlaybackState::Failed(message) => Self::Failed(message),
        }
    }
}

impl From<MvHelperState> for PlaybackState {
    fn from(state: MvHelperState) -> Self {
        match state {
            MvHelperState::Idle => Self::Idle,
            MvHelperState::Loading => Self::Loading,
            MvHelperState::Playing => Self::Playing,
            MvHelperState::Paused => Self::Paused,
            MvHelperState::Ended => Self::Ended,
            MvHelperState::Failed(message) => Self::Failed(message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip_command(command: MvHelperCommand) {
        let line = serde_json::to_string(&command).expect("serialize command");
        let decoded: MvHelperCommand = serde_json::from_str(&line).expect("deserialize command");
        assert_eq!(decoded, command);
    }

    fn roundtrip_event(event: MvHelperEvent) {
        let line = serde_json::to_string(&event).expect("serialize event");
        let decoded: MvHelperEvent = serde_json::from_str(&line).expect("deserialize event");
        assert_eq!(decoded, event);
    }

    #[test]
    fn commands_roundtrip() {
        roundtrip_command(MvHelperCommand::Load {
            request: 7,
            url: "https://example.invalid/mv.mp4".into(),
            volume: 72,
            device: Some("alsa_output.pci".into()),
        });
        roundtrip_command(MvHelperCommand::Play { request: 7 });
        roundtrip_command(MvHelperCommand::Pause { request: 7 });
        roundtrip_command(MvHelperCommand::Seek {
            request: 7,
            position_ms: 1234,
        });
        roundtrip_command(MvHelperCommand::Switch {
            request: 8,
            url: "https://example.invalid/mv1080.mp4".into(),
            position_ms: 1234,
            autoplay: true,
        });
        roundtrip_command(MvHelperCommand::Stop);
        roundtrip_command(MvHelperCommand::Ack { slot: 1 });
        roundtrip_command(MvHelperCommand::Shutdown);
    }

    #[test]
    fn events_roundtrip() {
        roundtrip_event(MvHelperEvent::Ready {
            version: PROTOCOL_VERSION,
            slot_count: SLOT_COUNT as u32,
            frame_bytes: MAX_FRAME_BYTES as u64,
        });
        roundtrip_event(MvHelperEvent::StateChanged {
            request: 3,
            state: MvHelperState::Playing,
        });
        roundtrip_event(MvHelperEvent::StateChanged {
            request: 3,
            state: MvHelperState::Failed("boom".into()),
        });
        roundtrip_event(MvHelperEvent::Duration {
            request: 3,
            ms: 60_000,
        });
        roundtrip_event(MvHelperEvent::Position { request: 3, ms: 42 });
        roundtrip_event(MvHelperEvent::Frame {
            request: 3,
            slot: 1,
            width: 1280,
            height: 720,
            pts_ms: Some(42),
        });
        roundtrip_event(MvHelperEvent::EndOfStream { request: 3 });
        roundtrip_event(MvHelperEvent::Bye);
    }

    #[test]
    fn playback_state_maps_both_ways() {
        for state in [
            PlaybackState::Idle,
            PlaybackState::Loading,
            PlaybackState::Playing,
            PlaybackState::Paused,
            PlaybackState::Ended,
            PlaybackState::Failed("x".into()),
        ] {
            let encoded: MvHelperState = state.clone().into();
            let decoded: PlaybackState = encoded.into();
            assert_eq!(decoded, state);
        }
    }
}
