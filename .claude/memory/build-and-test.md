# 构建与测试

## 环境

Linux（Wayland 或 X11）、Rust stable、Vulkan 或 OpenGL、PulseAudio/PipeWire。桌面歌词需要 X11/XWayland。

Debian / Ubuntu 构建依赖：

```sh
sudo apt install build-essential clang pkg-config libssl-dev libfontconfig-dev \
  libwayland-dev libxkbcommon-x11-dev libx11-xcb-dev libzstd-dev \
  libasound2-dev libvulkan1 \
  libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev
```

运行时 GStreamer 插件：

```sh
sudo apt install gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
  gstreamer1.0-libav gstreamer1.0-plugins-bad
```

## 常用命令

```sh
cargo check --workspace
cargo test --workspace
cargo test -p reyalpcisum-core <test_name>   # 单个测试
cargo run -p reyalpcisum-app                 # 开发构建
cargo run -p reyalpcisum-app --release       # release 构建
cargo build --release -p reyalpcisum-app
```

- 首次构建会编译 GPUI 与 GStreamer 绑定，耗时明显长于普通 Rust 项目。
- 改视图后优先用 `cargo check --workspace`，比完整构建快。
- release 构建使用 fat LTO、`codegen-units = 1`、`strip = true`，链接阶段很慢，这是预期行为。

## GStreamer 检查

播放或 MV 失败时先确认插件可用：

```sh
gst-inspect-1.0 playbin
gst-inspect-1.0 appsink
```
