//! 播放内核：命令、状态、事件与 GStreamer 适配。
//!
//! UI 只依赖这里的接口，不直接访问 GStreamer。

pub mod controller;
pub mod engine;
pub mod model;
pub mod mpris;
