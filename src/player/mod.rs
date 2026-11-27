//! 播放内核：把外部命令、播放器状态与播放事件表达为纯类型。
//!
//! GStreamer 适配层放在后续步骤；UI 只依赖这里的接口。

pub mod engine;
pub mod model;
