//! 服务层：把外部 API 的错误与数据转成领域类型。
//!
//! UI 与 service 进程各持有一个 `MusicService`，共享同一份 cookie 文件；
//! 调用方在异步任务里发请求，再把结果写回各自的视图状态。

mod cache;
pub mod catalog;
pub mod cookie;
pub mod dto;
mod lyric_cache;
pub mod music;
pub mod profile;
mod song_meta;
