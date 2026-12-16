# 项目约定

## 开发阶段

- 项目处于 dev 时期，总是破坏性重构：不做向后兼容、不保留废弃 API、不写迁移层。

## 模块文件布局：Rust 2018 风格（foo.rs + foo/）

- crate 根为 `src/main.rs` 或 `src/lib.rs`，在其中用 `mod xxx;` 声明顶层模块。
- 模块路径到文件路径的映射：祖先模块名是目录，自身名是同名 `.rs` 文件。
  - `crate::process` → `src/process.rs`
  - `crate::process::service_ipc` → `src/process/service_ipc.rs`
  - `crate::process::ui_process::render` → `src/process/ui_process/render.rs`
- **不使用 `xxx/mod.rs` 作为模块入口**；只有当一个模块需要子模块时才创建同名目录。
- 模块文档用文件顶部 `//!`；子模块在父模块入口文件中用 `mod xxx;` 声明。
- 优先私有 `mod`，仅在必要时用 `pub(crate) use` 重导出具体类型，而非整个模块。
- 命名：模块/函数 `snake_case`，类型 `UpperCamelCase`；避免 `process::service_process` 这类重复命名（用 `process::service`）。

## 协议文件命名

- 进程间协议统一放在 `crates/app/src/process/protocol/`。
- 文件名 = 两端进程角色，`snake_case`，用 `_` 连接。
- 有创建关系时创建方在前：`service_ui.rs`（service 拉起 UI）、`ui_mv.rs`（UI 拉起 `--mv-helper`）。
- 没有创建关系的对等进程，按固定顺序 `service < ui < mv`。
- 文件名只表示通道两端，不表示消息方向；方向由 `Command` / `Event` 类型表达。
- 传输细节（socket、帧编解码）留在 `process/ipc.rs`；不要把多对进程的协议合并到一个文件。

## Vendor patch

- `vendor/gpui-component`、`vendor/gpui`、`vendor/gpui_platform_linux`、`vendor/gpui_renderer_wgpu` 是本地 patch，通过根 `Cargo.toml` 的 `[patch.crates-io]` 接入。
- 修改上游行为优先改 vendor patch，不要在业务层叠加 workaround；升级依赖时检查这些 patch 是否仍能应用。
- `.zed/settings.json` 让 rust-analyzer 排除 `vendor/**`，vendor 内改动不参与常规索引。

## 文案与标识

- 用户可见文案走 `crates/app/locales/ui.yml`，由 `rust_i18n::i18n!("locales", fallback = "en")` 加载；新增词条要同时补 `en` 与 `zh-CN`。
- 桌面项、D-Bus service 与 well-known bus name 共用 `io.github.Tomatos03.Reyalpcisum`；改名要同步 `assets/`、`install.sh` 与代码。
- `APP_ID`、`APP_NAME`、`PROJECT_URL`、`PROJECT_AUTHOR` 定义在 `crates/app/src/main.rs`。

## 平台与进程边界

- 桌面歌词仅支持 X11 / XWayland；原生 Wayland 会话下不可用，不要按原生 Wayland 窗口修。
- UI 与 service 都直接访问网络：UI 持有 `MusicService` 负责登录、浏览、搜索，并用自带 HTTP 客户端取封面；service 持有另一个 `MusicService` 负责播放地址与歌词。cookie 由 UI 写入，登录/登出后经 `UiCommand::SyncSession` 让 service 重新加载。
- 托盘、MPRIS、桌面歌词和单实例都属于 service；不要把它们挪进 UI 进程。
