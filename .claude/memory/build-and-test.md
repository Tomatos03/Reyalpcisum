# Build and Test

## Environment

Linux (Wayland or X11), Rust stable, Vulkan or OpenGL, PulseAudio/PipeWire. Desktop lyrics require X11/XWayland.

Debian / Ubuntu build dependencies:

```sh
sudo apt install build-essential clang pkg-config libssl-dev libfontconfig-dev \
  libwayland-dev libxkbcommon-x11-dev libx11-xcb-dev libzstd-dev \
  libasound2-dev libvulkan1 \
  libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev
```

Runtime GStreamer plugins:

```sh
sudo apt install gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
  gstreamer1.0-libav gstreamer1.0-plugins-bad
```

## Common Commands

```sh
cargo check --workspace
cargo test --workspace
cargo test -p reyalpcisum-core <test_name>   # single test
cargo run -p reyalpcisum-app                 # dev build
cargo run -p reyalpcisum-app --release       # release build
cargo build --release -p reyalpcisum-app
```

- The first build compiles GPUI and GStreamer bindings, so it takes noticeably longer than a typical Rust project.
- After view changes, prefer `cargo check --workspace`; it is faster than a full build.
- Release builds use fat LTO, `codegen-units = 1`, and `strip = true`, so a slow link stage is expected.

## GStreamer Checks

If playback or MV fails, first verify the plugins are available:

```sh
gst-inspect-1.0 playbin
gst-inspect-1.0 appsink
```
