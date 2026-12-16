# 第三方许可证声明

Reyalpcisum 本身基于 MIT License 发布。本文汇总随仓库分发或运行时使用的第三方组件；完整许可证文本由 `cargo-about` 生成在 [THIRD_PARTY_LICENSES.html](THIRD_PARTY_LICENSES.html)。

## Vendored 代码

以下代码随仓库分发，仍适用各自许可证，不适用本项目的 MIT 授权：

| 路径 | 许可证 | 说明 |
| --- | --- | --- |
| `vendor/gpui-component` | Apache-2.0 | 本地 patch 的 gpui-component 1.0.0；修改窗口外框宽度与按钮背景混合行为。见 `LICENSE-APACHE`。 |
| `vendor/gpui` | Apache-2.0 | 本地 patch 的 GPUI 0.3.0，用于激活 token 与 atlas 增长观测。见 `LICENSE-APACHE`。 |
| `vendor/gpui_platform_linux` | Apache-2.0 | 本地 patch 的 GPUI Linux 平台后端 0.3.0，用于 service/UI 的字体系统、worker 数与窗口行为。见 `LICENSE-APACHE`。 |
| `vendor/gpui_renderer_wgpu` | Apache-2.0 | 本地 patch 的 GPUI wgpu 渲染后端 0.3.0，用于 Vulkan/GL 后端回退与追踪。见 `LICENSE-APACHE`。 |

## 系统依赖

- **GStreamer 1.0**：核心库与多数插件为 LGPL-2.1-or-later；个别插件可能使用其他许可证，以发行版打包信息为准。本项目不随源码分发 GStreamer，运行时使用系统安装的库。若以 AppImage、Flatpak 等形式捆绑 GStreamer，需要随包提供 LGPL 许可证文本，并满足 LGPL 对动态链接、替换/重新链接的要求。
- **PulseAudio / PipeWire**：通过系统音频服务使用，遵循各自系统许可证。

## Rust 依赖

完整依赖列表与许可证文本见 [THIRD_PARTY_LICENSES.html](THIRD_PARTY_LICENSES.html)。生成文件包含 build/dev 依赖，是发布二进制实际依赖的超集。

需要单独留意的运行时依赖：

| 依赖 | 许可证 | 说明 |
| --- | --- | --- |
| `ncm-api-rs` | WTFPL | 网易云 API Rust SDK。 |
| `mpris-server` | MPL-2.0 | MPRIS D-Bus 桥接。MPL-2.0 是文件级 copyleft；本项目未修改其源码。 |
| `webpki-roots` | CDLA-Permissive-2.0 | 根证书数据。 |
| `gstreamer` / `gstreamer-app` / `gstreamer-video` | MIT OR Apache-2.0 | GStreamer Rust 绑定；底层 GStreamer 库为 LGPL-2.1-or-later。 |
| `serde` / `reqwest` / `image` 等 | MIT OR Apache-2.0 | 按 MIT 或 Apache-2.0 任一选项使用；其余依赖的许可证以生成文件为准。 |

## 素材

README 截图中的专辑封面、艺人照片、MV 画面等版权归原权利人所有，不包含在本项目的 MIT 授权中。

## 重新生成

```sh
cargo install cargo-about --locked --features cli
./scripts/update-third-party-licenses.sh
```

`about.toml` 中的 `accepted` 列表只包含与 MIT 兼容的宽松或弱 copyleft 许可证；当前未发现 GPL-only / AGPL-only 依赖。
