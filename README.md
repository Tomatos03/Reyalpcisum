# Reyalpcisum

Linux 专用、GPUI 自绘、低内存的网易云音乐客户端骨架。目标不是"再做一个 Electron 壳"，而是把浏览器引擎彻底去掉：窗口与控件由 GPUI 直接绘制，播放交给 GStreamer，网络只走 Rust 异步客户端。

## 铁律

- 只支持 Linux；不引入 Electron / WebView / Node.js。
- Skill 规范：先完成能力拆解再写 UI；所有颜色读 `cx.theme()`，所有间距/字号走 rem helpers，不写死像素与色值。
- 重复元素用领域 ID 做 `ElementId`，不用列表下标。
- UI 不直接发网络请求；先经模型/服务层，再经事件回到视图。
- Release 构建用 `panic = "abort"`、`lto = "thin"`、`strip = "symbols"` 控制体积与内存。

## 包结构

- `crates/core`：package `reyalpcisum-core`，领域模型、网易云服务、GStreamer 播放内核、MPRIS 与验证示例。
- `crates/app`：package `reyalpcisum-app`，GPUI 视图、主题、快捷键与系统能力接线；二进制名仍为 `reyalpcisum`。
- `vendor/gpui-component`：本地 patch 的 gpui-component 0.8.1，开放窗口外框宽度/圆角 setter（与 mditor 做法一致），用于消除窗口圆角外的方形白边。

`app` 依赖 `core`，`core` 不依赖 `app`。

## 构建路线（每步都能独立验证）

### 1. 最小窗口（已完成）

`crates/app/src/main.rs` 引导：`application → with_assets(AllAssets) → init → open_window`；`crates/app/src/app.rs` 承载视图。

验证：`cargo run -p reyalpcisum-app`，看到 reyalpcisum 窗口；`cargo check --workspace` 无错误。

### 2. 领域模型（已完成）

把"歌 / 歌单 / 播放队列 / 播放状态"表达为纯 Rust 类型与状态机，先不带网络与 UI：

- `crates/core/src/library/model.rs`：`Song`、`Playlist`、`Lyric`。
- `crates/core/src/library/queue.rs`：当前队列、游标、循环/随机模式；操作是显式方法而非散落的 `bool`。
- 单元测试：下一曲边界（末尾/循环）、随机不重复、切换歌单不应清空正在播放的歌。

验收：`cargo test --workspace` 全绿，且此时可以 `cargo run -p reyalpcisum-app` 看到窗口没变化。

### 3. 网易云 API（已完成）

引入 `ncm-api-rs`，封一个服务层：`search` / `playlist_detail` / `song_url` / `lyric` / 登录与二维码登录；cookie 与最小用户资料分别落到 XDG 配置目录的 `cookie.txt` / `session.json`，启动先展示缓存再校验。用 `tokio` 异步，错误先转成 UI 可显示的状态而不是 panic。

验收：命令行子命令或测试能拿到搜索结果与播放 URL；失败时有明确错误文案。

### 4. 播放内核（已完成）

`gstreamer-rs` 的 `playbin`：网络音频、音量、设备切换、缓冲、无缝切换交给系统。视图只订阅播放状态与进度事件。接 `mpris-server` 让媒体键/桌面控制可用。

验收：能播第 3 步拿到的 URL，暂停/恢复/上一首/下一首都更新状态；关窗口能干净停流。

### 5. 基础界面（已重构）

布局与配色以根目录 `linux_music_desktop.html` 为 1:1 参考：54px 标题栏（品牌、全局搜索、账户与窗口控件）、224px 侧边栏（Library / Explore / Playlists）、39px/48px 留白的内容页（Home / Songs / Albums / Favorites / Discover / Search / Account / Playlist）、84px 底部播放器，以及 #633f3d 的沉浸式播放页。所有色值集中在 `app/theme.rs` 与 `app/metrics.rs`（Apple 灰阶 + #0071e3），与 HTML 的 CSS 变量一致。

验收：搜索 → 双击歌曲 → 播放条显示封面/歌名/进度 → 下一首，全程键盘可达。

### 6. 视觉打磨（已按 Apple Style 调整）

歌词展示为主窗口内的沉浸式页面（`app/immersive.rs`），覆盖标题栏、内容区和播放条；结构与参考 HTML 的 `.now-playing-overlay` 一致，包含封面、曲目信息、进度/走带控制和右侧歌词栏。点击播放条最右的展开按钮进入。

Apple 灰背景 + 黑/灰文字 + Apple 蓝强调；去掉主色渐变和频谱动画；封面使用 96 条 / 128 MiB 的有界 LRU 缓存（`app/image_cache.rs`），淘汰时释放 GPU 纹理，逐字歌词按播放进度点亮，减少动态效果时整行显示。配色只在 `crates/app/src/theme.rs` 声明，视图层只读 `cx.theme()`。

### 7. Linux 系统集成（完成）

`xdg-desktop-portal`（`ashpd`）打开文件/目录；`ksni` 托盘使用独立的简化波形图标，亮色/暗色主题各一版（`assets/reyalpcisum-tray-light.svg`、`assets/reyalpcisum-tray-dark.svg`，随界面主题切换）；设置页与快捷键；`.desktop` 文件与 `app_id = "reyalpcisum"` 对应。

### 8. 发布与内存

`cargo run -p reyalpcisum-app --release`；用 `/usr/bin/time -v` 与 `smaps_rollup` 记录 RSS；压缩图片缓存与列表渲染后复测。

wgpu 默认优先只初始化硬件 Vulkan；无可用硬件 Vulkan 时回退硬件 GL，最后才允许软件 adapter 兜底。GL 后端会额外映射 Mesa 的 gallium/EGL，部分驱动还会加载 libLLVM，实际内存请用 `smaps_rollup` 复测。可用 `GPUI_WGPU_BACKENDS=auto|vulkan|gl` 强制测试，`REYALPCISUM_TRACE_WGPU=1` 打印最终选择的后端。

#### 进程拆分（默认）

默认启动即为拆分架构：service 只保留托盘、播放、MPRIS、桌面歌词与单实例仲裁，主窗口在 `--ui` 子进程：

```sh
cargo run -p reyalpcisum-app --release
```

- 关闭窗口到托盘时 UI 子进程直接退出，Mesa/LLVM、wgpu、字体映射与全部 GUI 堆由内核回收；托盘再次显示窗口时 service 重新拉起子进程。
- 播放状态、进度、音量、歌词与队列通过 `$XDG_RUNTIME_DIR/reyalpcisum/ui.sock` 同步；socket 仅同 UID 可连。
- service 使用 `NoopTextSystem` 且 GPUI worker 固定为 2，不会把系统字体数据库映射进后台进程。
- `REYALPCISUM_PERF=1` 会打印 `rss/anon/file/threads`（UI 每秒、service 每 5 秒），用于对比拆分前后；验收时确认 service 的 `/proc/<pid>/maps` 不含 `libLLVM`、`libgallium`、`libvulkan_radeon`、`libEGL`。

本机 release 隔离冒烟（私有 D-Bus、无 OSD、未播放）：service RSS ≈ 33MB、14 线程，`maps` 不含 `libLLVM/libgallium/libvulkan/libEGL/libwayland`；播放解码后会随 GStreamer 编解码插件上升，但 GUI 部分在关闭窗口后仍会整体回收。

线程数显式配置，不跟随核数：service tokio=3 / GPUI=2，UI tokio=6 / GPUI=6，阻塞池上限 16。16 核实测：12 个并发 SDK 请求在 4 worker 为 313ms、16 worker 为 278ms，4 是拐点，取 6 留余量；24 张 512² PNG 解码在 4/6/8/16 worker 下为 367/324/297/215ms，16 多占约 10MB，取 6 兼顾突发封面。

`--service` 与 `--ui` 是内部进程入口，不需要手动组合调用。

### 9. MV 播放（MVP）

艺人详情页的 MV 卡片不再打开系统浏览器，而是在主窗口内用独立覆盖层播放。
GStreamer 音视频管线运行在 `reyalpcisum --mv-helper` 子进程中：主进程只负责
网络解析、覆盖层 UI 与共享内存帧拷贝。视频分支为
`videoconvert ! videoscale ! capsfilter(BGRA, ≤1920×1080) ! appsink`，默认自动
选择 720p；用户主动选择 1080P 时管线会输出更大帧，内存会相应上升。

解码必须放在子进程：GStreamer 视频插件（libav、VA-API、Mesa 等）一旦加载就
不会在当前进程内卸载，`set_state(Null)` 与 drop 播放器只能结束管线，无法归还
这部分映射。主进程创建 3 个 1080p 共享内存槽位并通过 NDJSON 控制子进程；helper
在没有空闲槽位时丢帧，UI 最多同时持有 current + retiring 两张 `RenderImage`。
关闭覆盖层或主窗口时直接终止 helper，插件、解码缓冲与驱动分配由内核一次性回收。

运行时 GStreamer 插件依赖（Debian/Ubuntu 包名）：

- `gstreamer1.0-plugins-base`：`playbin`、`videoconvert`、`videoscale`、`appsink`
- `gstreamer1.0-plugins-good`：常见容器/解码器
- `gstreamer1.0-libav`、`gstreamer1.0-plugins-bad`：H.264/H.265 等 MV 编码

可用 `gst-inspect-1.0 playbin` 与 `gst-inspect-1.0 appsink` 检查插件是否安装。
MV 关闭后主进程 RSS 应回落到打开前的水平（仅保留 atlas 中最多两张帧纹理）。
音乐播放仍使用主进程内的音频管线；helper 只承载 MV。

## 下一步从这里开始

剩余：GPUI 按钮组件提供 active 按压状态，但当前框架没有通用的 `active:scale` 样式 API。封面已按显示尺寸通过 CDN `?param=` 取缩略图（`app/image_url.rs`）。下一步进入第 7 步：接入 `xdg-desktop-portal` 与托盘、设置页与快捷键、补 `.desktop` 文件。
