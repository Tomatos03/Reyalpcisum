//! 进程间通信协议类型。
//!
//! 每一条进程间通道对应一个子模块；传输细节留在 `crate::process::ipc`。

pub(crate) mod service_ui;
pub(crate) mod ui_mv;
