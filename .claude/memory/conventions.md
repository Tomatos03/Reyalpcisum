# 项目约定

## 开发阶段

- 项目处于 dev 时期，总是破坏性重构：不做向后兼容、不保留废弃 API、不写迁移层。

## Vendor patch

- `vendor/gpui-component`、`vendor/gpui-pre`、`vendor/gpui-pre-linux`、`vendor/gpui-pre-wgpu` 是本地 patch，通过根 `Cargo.toml` 的 `[patch.crates-io]` 接入。
- 修改上游行为优先改 vendor patch，不要在业务层叠加 workaround；升级依赖时检查这些 patch 是否仍能应用。
- `.zed/settings.json` 让 rust-analyzer 排除 `vendor/**`，vendor 内改动不参与常规索引。

## 文案与标识

- 用户可见文案走 `crates/app/locales/ui.yml`，由 `rust_i18n::i18n!("locales", fallback = "en")` 加载；新增词条要同时补 `en` 与 `zh-CN`。
- 桌面项、D-Bus service 与 well-known bus name 共用 `io.github.Tomatos03.Reyalpcisum`；改名要同步 `assets/`、`install.sh` 与代码。
- `APP_ID`、`APP_NAME`、`PROJECT_URL`、`PROJECT_AUTHOR` 定义在 `crates/app/src/main.rs`。

## 平台与进程边界

- 桌面歌词仅支持 X11 / XWayland；原生 Wayland 会话下不可用，不要按原生 Wayland 窗口修。
- UI 不直接发网络请求；登录态由 service 持有，经 IPC 同步。
- 托盘、MPRIS、桌面歌词和单实例都属于 service；不要把它们挪进 UI 进程。
