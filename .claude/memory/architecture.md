# 架构

详细设计、取值依据与已知边界见 `docs/architecture.md`；接口与状态机见 `docs/api-flows.md`、`docs/API.md`。这里只记录改动时最容易破坏的边界。

## Crate 职责

- `crates/core`（`reyalpcisum-core`）：领域模型、队列、网易云服务、GStreamer 播放内核、MPRIS。不依赖 `app`。
- `crates/app`（`reyalpcisum-app`）：GPUI 视图、主题与尺寸 token、托盘、进程管理、IPC、MV 覆盖层；二进制名 `reyalpcisum`。
- `crates/lyrics`（`reyalpcisum-desktop-lyrics`）：X11 / XWayland 桌面歌词 OSD。
- `vendor/gpui-component`、`vendor/gpui`、`vendor/gpui_platform_linux`、`vendor/gpui_renderer_wgpu`：本地 patch 的 GPUI 依赖，通过根 `Cargo.toml` 的 `[patch.crates-io]` 生效。

## 进程模型

- 默认启动无窗口 service；UI 是 `reyalpcisum --ui` 子进程，只在连上 service 后创建窗口。
- service 持有播放器、队列、托盘、MPRIS、桌面歌词与单实例仲裁，并且不连接 Wayland/X11。
- UI 与 service 各持有一个 `MusicService`：UI 负责登录、浏览、搜索与封面图，service 负责播放地址与歌词。cookie 由 UI 写入，登录/登出后 UI 发 `UiCommand::SyncSession`，service 重新加载会话。
- 关闭到托盘时 UI 进程直接退出，由 service 按需重新拉起；不要假设 UI 进程常驻。
- `--mv-helper` 仅在打开 MV 时创建，只承载视频管线；关闭覆盖层或主窗口时直接终止。
- 单实例仲裁在创建 tokio runtime 之前完成；第二个实例只负责转发显示请求后退出。
- `--mv-helper` 的分流必须在单实例仲裁、tokio 与 GPUI 初始化之前。

## IPC

- socket：`$XDG_RUNTIME_DIR/reyalpcisum/ui.sock`。
- 协议版本 5，单帧上限 8 MiB；MV 使用 NDJSON + 共享内存（3 个 1080p 槽位，无空闲槽位时丢帧）。
- socket 目录权限 `0700`，socket 文件权限 `0600`。
- 更新检查由 service 发起，UI 只显示结果并打开 Release 页。

## 线程与内存

线程数显式指定，不跟随 `available_parallelism()`：

| 进程 | tokio worker | GPUI worker |
| --- | --- | --- |
| service | 3 | 2 |
| UI | 6 | 6 |

- 阻塞池上限统一为 16。
- 封面缓存上限 96 条 / 32 MiB，离开视口超过 2 秒后淘汰。
- 启动时 `mallopt(M_MMAP_THRESHOLD, 128 KiB)`，让帧缓冲释放后归还内核。
- release 的 `opt-level = 3`、`lto = "fat"`、`codegen-units = 1`、`panic = "abort"`、`strip = true` 是有意选择；不要为缩小体积改回。

调整进程边界、线程数或缓存上限前，先读 `docs/architecture.md` 的实测数据。
