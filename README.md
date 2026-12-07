<div align="center">
  <img src="assets/reyalpcisum.svg" width="120" height="120" alt="Reyalpcisum" />
  <h1>Reyalpcisum</h1>
  <p>
    <strong>为 Linux 打造的第三方网易云音乐客户端</strong><br />
    GPUI 自绘界面 · 没有 Electron / WebView / Node.js
  </p>
  <p>
    <a href="#-特性">特性</a> ·
    <a href="#-安装">安装</a> ·
    <a href="docs/architecture.md">架构</a>
  </p>
  <p>
    <img alt="Platform" src="https://img.shields.io/badge/platform-Linux-black?style=flat-square" />
    <img alt="UI" src="https://img.shields.io/badge/UI-GPUI-black?style=flat-square" />
    <img alt="License" src="https://img.shields.io/badge/license-MIT-black?style=flat-square" />
    <img alt="Vibe Coding" src="https://img.shields.io/badge/made_with-vibecoding-black?style=flat-square" />
  </p>
</div>

## ✨ 特性

- 🎤 逐字歌词、沉浸式播放页与全屏模式
- 🖥️ X11 / XWayland 桌面歌词
- 📺 MV 播放
- 🎧 MPRIS、系统托盘与 D-Bus 单实例
- 🦀 GPUI 自绘，不使用 Electron / WebView / Node.js
- 🧠 service + UI 双进程，关闭到托盘后回收 GUI 内存

## 📦 安装

### GitHub Releases（推荐）

从 [Releases](https://github.com/Tomatos03/Reyalpcisum/releases) 下载最新的 `.deb`：

```sh
sudo apt install ./reyalpcisum_<version>_amd64.deb
```

卸载：

```sh
sudo apt remove reyalpcisum
```

预编译包目前只提供 `amd64` 架构，构建环境为 Ubuntu 24.04（需要 glibc 2.39 或更新版本）；更新检查会跳转到对应的 Release 页面，不在应用内自动下载或替换二进制。

### 从源码构建

#### 环境要求

- Linux，Wayland 或 X11 会话
- Rust stable（建议使用 [rustup](https://rustup.rs)）
- 可用的 Vulkan 或 OpenGL 驱动
- PulseAudio 或 PipeWire
- 桌面歌词需要 X11 / XWayland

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

检查插件：

```sh
gst-inspect-1.0 playbin
gst-inspect-1.0 appsink
```

其他发行版请安装等价的开发包与 GStreamer 插件。

#### 构建并安装

```sh
git clone https://github.com/Tomatos03/Reyalpcisum.git
cd Reyalpcisum
./install.sh
```

默认安装到 `~/.local`，不需要 `sudo`。脚本会构建 release 二进制，并安装程序、桌面项、图标与 D-Bus service。首次构建需要编译 GPUI 与 GStreamer 绑定，耗时较长。

系统级安装：

```sh
sudo ./install.sh --system
```

卸载：

```sh
./install.sh --uninstall

# 系统级安装对应
sudo ./install.sh --system --uninstall
```

#### 启动

```sh
reyalpcisum
```

也可以从应用菜单启动。若 `~/.local/bin` 不在 `PATH` 中，请使用 `~/.local/bin/reyalpcisum`，或重新登录桌面会话。

## 🧱 项目结构

```text
crates/core     领域模型、网易云服务、GStreamer 播放内核与 MPRIS
crates/app      GPUI 视图、主题、托盘、窗口进程、MV 覆盖层与 IPC
crates/lyrics   X11 / XWayland 桌面歌词 OSD
vendor/         本地 patch 的 gpui-component 与 GPUI 平台 crate
docs/           API、播放流程与架构说明
assets/         图标、托盘图标、桌面项与 D-Bus service
```

详细设计见 [docs/architecture.md](docs/architecture.md)。

## 🖼️ 截图

<table>
  <tr>
    <td width="50%" align="center" valign="top">
      <img src="docs/images/home.png" alt="首页" width="100%" />
      <br />
      <sub>首页</sub>
    </td>
    <td width="50%" align="center" valign="top">
      <img src="docs/images/immersive.png" alt="沉浸播放页" width="100%" />
      <br />
      <sub>沉浸播放</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center" valign="top">
      <img src="docs/images/artist.png" alt="艺人详情页" width="100%" />
      <br />
      <sub>艺人详情</sub>
    </td>
    <td width="50%" align="center" valign="top">
      <img src="docs/images/mv.png" alt="MV 播放页" width="100%" />
      <br />
      <sub>MV 播放</sub>
    </td>
  </tr>
</table>

## ⚠️ 已知限制

- 仅支持 Linux；桌面歌词依赖 X11/XWayland，原生 Wayland 会话下不可用。
- 预编译包仅提供 `amd64` 架构，构建环境为 Ubuntu 24.04（需要 glibc 2.39 或更新版本）。
- 非官方客户端，接口可能随网易云服务调整而失效。

## ⚠️ 免责声明

本项目为非官方客户端，与网易云音乐无任何关联。项目不提供、不托管任何音频内容；音乐、封面与 MV 的版权归原作者及版权方所有。请使用自己的账号并遵守相关服务条款。

## 📜 许可

本项目基于 [MIT License](LICENSE) 开源。

第三方依赖、vendored 代码与系统库的许可证声明见 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)，完整许可证文本见 [THIRD_PARTY_LICENSES.html](THIRD_PARTY_LICENSES.html)。README 截图中的专辑封面、艺人照片等素材版权归原方所有，不包含在本项目的 MIT 授权中。
