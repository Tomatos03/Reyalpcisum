# 工作流

## 安装与卸载

```sh
./install.sh                 # 构建 release，安装到 ~/.local
./install.sh --no-build      # 使用已有 target/release/reyalpcisum
sudo ./install.sh --system   # 安装到 /usr/local 与 /usr/share
./install.sh --uninstall
sudo ./install.sh --system --uninstall
```

安装内容：二进制、`.desktop`、D-Bus service、hicolor 图标。桌面项与 D-Bus service 的 ID 都是 `io.github.Tomatos03.Reyalpcisum`。

## 第三方许可证

```sh
./scripts/update-third-party-licenses.sh
```

脚本实际执行：

```sh
cargo about generate --workspace --offline about.hbs --output-file THIRD_PARTY_LICENSES.html
```

- 需要已安装 `cargo-about`。
- 新增依赖后，如果许可证不在 `about.toml` 的 `accepted` 列表，先补列表再生成。
- 生成后同步更新 `THIRD_PARTY_NOTICES.md` 中的人工说明。

## 图标

`install.sh` 发现缺少固定尺寸 PNG 时，会调用 `assets/render-icon-sizes.py` 生成 48/64/128 尺寸。

## 调试

```sh
REYALPCISUM_PERF=1 cargo run -p reyalpcisum-app --release
GPUI_WGPU_BACKENDS=vulkan cargo run -p reyalpcisum-app --release
REYALPCISUM_TRACE_WGPU=1 cargo run -p reyalpcisum-app --release
```

- `REYALPCISUM_PERF=1`：UI 每秒、service 每 5 秒打印 `rss/anon/file/threads`。
- `GPUI_WGPU_BACKENDS` 可取 `auto`、`vulkan`、`gl`；默认优先硬件 Vulkan，失败回退硬件 GL，最后才允许软件 adapter。
- `REYALPCISUM_TRACE_WGPU=1`：打印最终选择的后端与尝试失败的候选。
- 内存观测：`grep -E 'Rss|Anonymous|Private' /proc/<pid>/smaps_rollup`。
