# 架构与实现说明

本文面向贡献者，说明代码分层、进程模型与关键内存取舍。产品介绍与安装见 [README](../README.md)。

## 分层

```mermaid
flowchart TB
    UI["UI 子进程（--ui）<br/>GPUI 视图 / 主题 / 图片缓存 / MV 覆盖层"]
    SVC["service 进程（默认）<br/>播放 / 队列 / 登录 / 托盘 / MPRIS / 桌面歌词 / 单实例"]
    MV["mv-helper 子进程<br/>GStreamer 视频管线"]
    NCM[网易云 API]
    GST[GStreamer 音频]
    BUS[Session D-Bus]

    UI <-->|"ui.sock：快照与命令"| SVC
    UI -->|"登录 / 浏览 / 搜索 / 封面"| NCM
    SVC --> NCM
    SVC --> GST
    SVC <--> BUS
    SVC -->|"NDJSON + 共享内存"| MV
```

## Crate 结构

| 路径 | package | 职责 |
| --- | --- | --- |
| `crates/core` | `reyalpcisum-core` | 领域模型、队列、网易云服务、GStreamer 播放内核、MPRIS |
| `crates/app` | `reyalpcisum-app` | GPUI 视图、主题与尺寸 token、托盘、进程管理、IPC、MV 覆盖层；二进制名 `reyalpcisum` |
| `crates/lyrics` | `reyalpcisum-desktop-lyrics` | X11 / XWayland 桌面歌词 OSD |
| `vendor/gpui-component` | — | 本地 patch 的 gpui-component 1.0.0，开放窗口外框宽度 setter 与 Custom 按钮背景修复（圆角使用上游 Theme::window_radius） |
| `vendor/gpui`、`vendor/gpui_platform_linux`、`vendor/gpui_renderer_wgpu` | — | 本地 patch 的 GPUI 0.3.0 核心、Linux 平台与 wgpu 后端，用于激活 token、线程/字体策略与后端回退 |

`app` 依赖 `core`，`core` 不依赖 `app`。

## 进程模型

默认启动的是无窗口 service，主窗口由 `--ui` 子进程承载。

### service

- 不连接 Wayland/X11：GPUI 以 `WindowingRequest::Headless` 启动，使用 `NoopTextSystem`，GPUI worker 固定为 2，避免把系统字体数据库映射进后台进程。
- 持有播放器、队列、登录态、托盘、MPRIS、桌面歌词与单实例仲裁。
- 单实例仲裁在创建 tokio runtime 之前完成；第二个实例只负责把显示请求转交给已有进程。
- 通过 D-Bus service 文件支持 `DBusActivatable`，桌面启动与再次点击图标都会走单实例路径。
- 监听 `$XDG_RUNTIME_DIR/reyalpcisum/ui.sock`，按需拉起 UI 子进程。

### UI 子进程

- 入口为 `reyalpcisum --ui`，只在连接 service 成功后创建窗口。
- 创建窗口时重放 service 的首帧事件，恢复队列选中行、收藏态与播放状态。
- 选择“关闭到托盘”时 UI 进程直接退出，Mesa/LLVM、wgpu、字体映射与全部 GUI 堆由内核回收；托盘再次显示窗口时由 service 重新拉起。
- 通过 `--settings`、`--token` 等内部参数响应托盘菜单。

IPC 协议版本为 9，单帧上限 8 MiB。socket 目录权限 `0700`、socket 文件权限 `0600`，仅同一用户可连接。

### mv-helper

- 仅在打开 MV 时创建，只承载视频管线；音乐播放仍在 service 的音频管线中。
- 视频分支为 `videoconvert ! videoscale ! capsfilter(BGRA, ≤1920×1080) ! appsink`。
- 主进程创建 2 个 1080p 共享内存槽位；helper 在没有空闲槽位时丢帧，UI 最多同时持有 current + retiring 两张 `RenderImage`。
- 关闭覆盖层或主窗口时直接终止 helper，GStreamer 插件、解码缓冲与驱动分配由内核一次性回收。视频插件一旦加载就不会在当前进程内卸载，这是必须拆分进程的原因。

## 线程配置

线程数显式指定，不跟随 CPU 核数：

| 进程 | tokio worker | GPUI worker |
| --- | --- | --- |
| service | 3 | 2 |
| UI | 6 | 6 |

阻塞池上限统一为 16。取值依据：

- 16 核实测，12 个并发 SDK 请求在 4 worker 为 313ms、16 worker 为 278ms；4 是拐点，取 6 留余量。
- 24 张 512² PNG 解码在 4/6/8/16 worker 下为 367/324/297/215ms，16 多占约 10MB；取 6 兼顾突发封面。

## 内存取舍

- 进程启动时 `mallopt(M_MMAP_THRESHOLD, 128 KiB)`，让每帧 3.7–8.3 MiB 的临时帧缓冲走 mmap，释放后归还内核。
- 封面缓存软上限 96 条 / 32 MiB，淘汰通过 `Window::defer` 延迟到本帧绘制完成后执行（同帧多次 load 只调度一次），并先用最近渲染帧实际绘制的图片（含复用 paint 的视图）刷新可见条目的最近使用时间，再只淘汰已完成、未在最近帧绘制、离开视口超过 2 秒且不在失败退避中的最旧条目；失败请求按 2–60 秒指数退避重试。硬上限 48 MiB / 144 条，软淘汰后仍超限时优先按 LRU 淘汰未在最近帧绘制、已完成的条目（允许未满 2 秒，跳过加载中的条目），若可淘汰候选都已绘制才兜底淘汰已绘制的最旧已完成条目以保证严格上界。GPUI 非活跃图片 atlas 上限为 16 MiB，离开视口的纹理在帧结束时按最久未用淘汰。
- Release 配置：`opt-level = 3`、`lto = "fat"`、`codegen-units = 1`、`panic = "abort"`、`strip = true`。
- 本机 release 隔离冒烟（私有 D-Bus、无 OSD、未播放）：service RSS ≈ 33MB、14 线程，`/proc/<pid>/maps` 不含 `libLLVM`、`libgallium`、`libvulkan`、`libEGL`、`libwayland`。播放解码后会随 GStreamer 编解码插件上升，但 GUI 部分在关闭窗口后仍会整体回收。

## 播放与登录流程

- UI 与 service 都直接访问网易云：UI 持有 `MusicService` 负责登录、浏览与搜索，并用自带 HTTP 客户端取封面；service 持有另一个 `MusicService` 负责播放地址与歌词。cookie 由 UI 写入 `cookie.txt`，登录/登出/刷新后经 `UiCommand::SyncSession` 通知 service 重新加载会话。
- 通过封面卡启动的当前合集身份（`CollectionKind` + id）只在 service 内存中保存，并随 `PlayerStateIpc` 的首帧快照与状态更新同步到 UI；它不写入磁盘，其他播放入口、整条队列替换或清空时会同步清除。UI 仍按当前播放状态判断合集是否处于活跃播放。
- 更新检查由 service 在启动后与设置页请求时发起，UI 只显示结果并负责打开 Release 页。
- `PlayerController` 是播放状态、队列与循环模式的唯一拥有者；`GstreamerPlayer` 只执行播放命令并上报底层事件。
- MPRIS 只把 D-Bus 方法转成控制器命令，并把控制器事件同步回 D-Bus。
- 登录支持二维码、手机号与邮箱；cookie 写入 XDG 配置目录的 `cookie.txt`，最小用户资料写入 `session.json`。启动时先展示缓存，再异步校验。
- 二维码状态机与账号登录切换用 revision 阻止旧异步任务回写 UI。

更细的接口与状态机说明见 [flows.md](flows.md)，网易云 SDK 接口见 [api.md](api.md)。

## 桌面集成

- 托盘：`ksni` 提供 StatusNotifierItem 菜单，亮色/暗色各一套简化波形图标，随界面主题切换。
- 媒体控制：`mpris-server` 暴露 `org.mpris.MediaPlayer2.reyalpcisum`。
- 桌面歌词：`crates/lyrics` 在独立线程连接 `DISPLAY`（GNOME 下为 XWayland），创建 `override-redirect` 透明窗口，并用 XShape input region 控制点击穿透。
- 安装：`install.sh` 安装二进制、`.desktop`、图标与 D-Bus service；默认用户级安装，`--system` 安装到 `/usr/local` 与 `/usr/share`。

## 调试与验证

```sh
# 编译与测试
cargo check --workspace
cargo test --workspace

# 运行 release
cargo run -p reyalpcisum-app --release

# GStreamer 插件
gst-inspect-1.0 playbin
gst-inspect-1.0 appsink

# 内存观测
REYALPCISUM_PERF=1 cargo run -p reyalpcisum-app --release
# 或
grep -E 'Rss|Anonymous|Private' /proc/<pid>/smaps_rollup
```

可选环境变量：

- `REYALPCISUM_PERF=1`：UI 每秒、service 每 5 秒打印 `rss/anon/file/threads`。
- `GPUI_WGPU_BACKENDS=auto|vulkan|gl`：强制后端测试；默认优先硬件 Vulkan，失败回退硬件 GL，最后才允许软件 adapter。
- `REYALPCISUM_TRACE_WGPU=1`：打印最终选择的后端与尝试失败的候选。

## 已知边界

- 未接入 `xdg-desktop-portal`；更新检查只提示并打开 Release 页，不在应用内下载或替换二进制。
- 桌面歌词仅支持 X11 / XWayland，原生 Wayland 会话下不可用。
- 运行中会话过期依赖下一次请求兜底，没有定时校验或 301 自动刷新重试。
- 本项目处于开发阶段，配置与内部接口可能发生破坏性变更。
