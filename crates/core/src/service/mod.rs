//! 服务层：把外部 API 的错误与数据转成领域类型。
//!
//! UI 不直接调用这里的具体客户端；后续通过事件/命令把结果送回视图。

pub mod catalog;
pub mod cookie;
pub mod dto;
pub mod music;
pub mod profile;
