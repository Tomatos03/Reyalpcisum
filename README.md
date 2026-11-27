# Reyalpcisum

Linux 专用、GPUI 自绘、低内存的网易云音乐客户端骨架。目标不是"再做一个 Electron 壳"，而是把浏览器引擎彻底去掉：窗口与控件由 GPUI 直接绘制，播放交给 GStreamer，网络只走 Rust 异步客户端。

## 铁律

- 只支持 Linux；不引入 Electron / WebView / Node.js。
- Skill 规范：先完成能力拆解再写 UI；所有颜色读 `cx.theme()`，所有间距/字号走 rem helpers，不写死像素与色值。
- 重复元素用领域 ID 做 `ElementId`，不用列表下标。
- UI 不直接发网络请求；先经模型/服务层，再经事件回到视图。
- Release 构建用 `panic = "abort"`、`lto = "thin"`、`strip = "symbols"` 控制体积与内存。

## 构建路线（每步都能独立验证）

### 1. 最小窗口（已完成）

`src/main.rs` 引导：`application → with_assets(AllAssets) → init → open_window`；`src/app.rs` 用主题 token 画一个居中文本。

验证：`cargo run`，看到 reyalpcisum 窗口；`cargo check` 无错误。

### 2. 领域模型（下一步）

把"歌 / 歌单 / 播放队列 / 播放状态"表达为纯 Rust 类型与状态机，先不带网络与 UI：

- `src/library/model.rs`：`Song`、`Playlist`、`Lyric`。
- `src/library/queue.rs`：当前队列、游标、循环/随机模式；操作是显式方法而非散落的 `bool`。
- 单元测试：下一曲边界（末尾/循环）、随机不重复、切换歌单不应清空正在播放的歌。

验收：`cargo test` 全绿，且此时可以 `cargo run` 看到窗口没变化。

### 3. 网易云 API

引入 `ncm-api-rs`，封一个服务层：`search` / `playlist_detail` / `song_url` / `lyric` / 二维码登录；cookie 落到 XDG 配置目录。用 `tokio` 异步，错误先转成 UI 可显示的状态而不是 panic。

验收：命令行子命令或测试能拿到搜索结果与播放 URL；失败时有明确错误文案。

### 4. 播放内核

`gstreamer-rs` 的 `playbin`：网络音频、音量、设备切换、缓冲、无缝切换交给系统。视图只订阅播放状态与进度事件。接 `mpris-server` 让媒体键/桌面控制可用。

验收：能播第 3 步拿到的 URL，暂停/恢复/上一首/下一首都更新状态；关窗口能干净停流。

### 5. 基础界面

侧边栏 + 搜索框（`InputState`）+ 歌曲列表（虚拟化，如 `VirtualList`）+ 底部播放条。事件通道把播放状态、进度、队列变化推给视图，视图通过 action 把用户意图发回播放内核。

验收：搜索 → 双击歌曲 → 播放条显示封面/歌名/进度 → 下一首，全程键盘可达。

### 6. 视觉打磨

封面按显示尺寸解码 + 有界 LRU 缓存；从封面取主色做渐变背景；逐字歌词；频谱/唱片动画。动画要尊重"减少动态效果"偏好，不能只为好看。

### 7. Linux 系统集成

`xdg-desktop-portal`（`ashpd`）打开文件/目录；`ksni` 托盘；设置页与快捷键；`.desktop` 文件与 `app_id = "reyalpcisum"` 对应。

### 8. 发布与内存

`cargo run --release`；用 `/usr/bin/time -v` 与 `smaps_rollup` 记录 RSS；压缩图片缓存与列表渲染后复测。

## 下一步从这里开始

打开 `src/app.rs`，把 `AppView` 拆成 `Sidebar`、`SongList`、`PlayerBar` 前，先做路线图第 2 步的 `library` 模块并写测试；UI 只读取它的状态。
