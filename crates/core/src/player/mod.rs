//! 播放内核：命令、状态、事件与 GStreamer 适配。
//!
//! UI 只依赖这里的接口，不直接访问 GStreamer。

pub(crate) mod audio;
pub mod controller;
pub mod engine;
pub mod model;
pub mod mpris;
pub(crate) mod prefetch;
pub mod video;

use std::sync::OnceLock;

/// 播放链路诊断开关：`REYALPCISUM_TRACE_PLAYER=1` 后打印命令与状态事件。
pub(crate) fn trace_enabled() -> bool {
    static TRACE: OnceLock<bool> = OnceLock::new();
    *TRACE.get_or_init(|| {
        std::env::var("REYALPCISUM_TRACE_PLAYER")
            .map(|value| value != "0")
            .unwrap_or(false)
    })
}
