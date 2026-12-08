//! 进程角色与进程间通信。
//!
//! `main.rs` 按参数分成 service、UI 与 mv-helper 三个进程角色；这里收纳它们
//! 各自的入口与共享 IPC 协议。单实例仲裁属于会话层，见 `crate::instance`。

pub(crate) mod ipc;
pub(crate) mod mv;
pub(crate) mod protocol;
pub(crate) mod service;
pub(crate) mod ui;
