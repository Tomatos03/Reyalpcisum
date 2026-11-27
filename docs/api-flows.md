# API 流程说明

- [二维码登录](#二维码登录)
- [Cookie 的恢复、保存与清除](#cookie-的恢复保存与清除)
- [GStreamer 播放流程](#gstreamer-播放流程)

## 二维码登录

```mermaid
sequenceDiagram
    autonumber
    participant UI as UI 视图
    participant SVC as MusicService
    participant API as ApiClient
    participant NCM as 网易云接口

    UI->>SVC: qr_key(QrKeyRequest)
    SVC->>API: login_qr_key(&Query)
    API->>NCM: POST /api/login/qrcode/unikey
    NCM-->>API: { code: 200, unikey }
    API-->>SVC: ApiResponse { status, body, cookie }
    SVC->>SVC: check_response + decode QrKeyResponse
    SVC-->>UI: String key

    UI->>SVC: qr_create(QrCreateRequest::new(key))
    SVC->>API: login_qr_create(&Query)
    API-->>SVC: { code: 200, data: { qrurl, qrimg } }
    SVC->>SVC: decode QrCreateResponse
    SVC-->>UI: QrCreateData { qrurl, qrimg }

    UI->>UI: 用 qrurl 渲染二维码（SDK 不生成 qrimg）

    loop 每 2-3 秒轮询
        UI->>SVC: qr_check(QrCheckRequest::new(key))
        SVC->>API: login_qr_check(&Query)
        API->>NCM: POST /api/login/qrcode/client/login
        NCM-->>API: { code, message, cookie? }
        API-->>SVC: ApiResponse { status, body, cookie[] }
        SVC->>SVC: decode QrCheckResponse

        alt code = 800
            SVC-->>UI: QrLoginStatus::Expired
            UI->>UI: 提示二维码过期，重新开始
        else code = 801
            SVC-->>UI: QrLoginStatus::WaitingScan
            UI->>UI: 等待用户扫码
        else code = 802
            SVC-->>UI: QrLoginStatus::WaitingConfirm
            UI->>UI: 提示用户在手机上确认
        else code = 803
            SVC->>SVC: 取 body.cookie 或响应头 cookie
            SVC-->>UI: QrLoginStatus::Success { cookie }
            UI->>UI: 保存 cookie 并进入主界面
        else 其他 code
            SVC-->>UI: QrLoginStatus::Unexpected { code, message }
            UI->>UI: 显示错误
        end
    end
```

### 请求与响应结构

| 步骤 | 请求结构 | 关键参数 | 响应结构 |
|---|---|---|---|
| 获取 key | `QrKeyRequest` | 无 | `QrKeyResponse { code, unikey }` |
| 生成二维码 | `QrCreateRequest` | `key` | `QrCreateResponse { code, data: QrCreateData { qrurl, qrimg } }` |
| 检查状态 | `QrCheckRequest` | `key` | `QrCheckResponse { code, message, cookie? }` |

`QrLoginStatus` 将接口的数字状态码转成有语义的枚举，UI 不需要直接匹配魔法数字。

### 错误与边界

- HTTP 状态非 200、网络失败：转成 `ServiceError::Request` 或 `ServiceError::Api`，供 UI 显示。
- 800-803 是**登录流程状态**，不是接口错误；`qr_check` 不调用 `check_api_code`，而是映射为 `QrLoginStatus`。
- 803 的 cookie 优先取响应体的 `cookie`；若响应体没有，则合并 `ApiResponse.cookie` 响应头。
- SDK 的 `login_qr_create` 不生成二维码图片，`qrimg` 为空字符串；本项目使用 `qrurl` 自行渲染二维码。

## Cookie 的恢复、保存与清除

`CookieStore` 在 Linux 下按 XDG 约定保存登录凭据：优先 `XDG_CONFIG_HOME`（必须是绝对路径），否则回退到 `$HOME/.config`。文件路径为：

```text
<config_home>/reyalpcisum/cookie.txt
```

cookie 是登录凭据，文件权限固定为 `0600`（仅当前用户可读写）。

```mermaid
sequenceDiagram
    autonumber
    participant App as 应用启动 / UI
    participant Store as CookieStore
    participant SVC as MusicService
    participant API as ApiClient

    rect rgb(240, 248, 255)
    Note over App,API: 启动时恢复
    App->>Store: CookieStore::new("reyalpcisum").load()
    Store-->>App: Option<String> cookie
    App->>SVC: MusicService::from_cookie_store(store)
    SVC->>Store: load()
    SVC->>API: create_client(cookie)
    end

    rect rgb(245, 255, 245)
    Note over App,API: 登录成功后保存
    App->>SVC: accept_qr_login(QrLoginStatus::Success { cookie })
    SVC->>API: set_cookie(cookie)
    SVC->>Store: save(cookie) → 0600
    end

    rect rgb(255, 245, 245)
    Note over App,API: 退出登录时清除
    App->>SVC: clear_cookie()
    SVC->>API: create_client(None)
    SVC->>Store: clear()
    end
```

### 接口行为

| 方法 | 行为 |
|---|---|
| `CookieStore::load()` | 读文件并 `trim`；文件不存在或内容为空返回 `None` |
| `CookieStore::save(cookie)` | 建目录后覆盖写入，强制权限 `0600` |
| `CookieStore::clear()` | 删除文件；文件不存在视为成功 |
| `MusicService::from_cookie_store(store)` | 启动时用已保存 cookie 构造服务 |
| `MusicService::apply_cookie(cookie)` | 更新当前会话的 cookie，并写入存储（若绑定） |
| `MusicService::accept_qr_login(status)` | 仅处理 `Success`，自动应用并持久化 cookie |
| `MusicService::clear_cookie()` | 重建无 cookie 客户端，并删除持久化文件 |

### 错误与边界

- `XDG_CONFIG_HOME` 必须是绝对路径；否则忽略并使用 `$HOME/.config`。
- 如果 `XDG_CONFIG_HOME` 与 `HOME` 都不存在，`CookieStore::new` 返回 `io::Error`。
- `MusicService::new(cookie)` 不绑定存储，只作用于当前会话；需要持久化时使用 `from_cookie_store`。
- 803 成功但未拿到 cookie 时，`accept_qr_login` 不写入文件。

## GStreamer 播放流程

`GstreamerPlayer` 将 `PlayerCommand` 映射到 GStreamer `playbin`，并通过独立线程轮询 bus，把消息转换成 `PlayerEvent`。播放地址仍由 `MusicService::song_url` 提供。

### 播放内部结构与消息回传

实线是音频数据路径，虚线是消息与事件路径；音频数据不经过 `PlayerEvent` 通道。

```mermaid
flowchart LR
    App[应用或 UI] --> Player[GstreamerPlayer]
    Player --> Pipeline[playbin 管线]

    subgraph GS[GStreamer 内部流水线]
        Source[网络音频源] --> TypeFind[格式识别]
        TypeFind --> Decode[解封装 解码]
        Decode --> Convert[格式转换 重采样 音量]
        Convert --> Sink[音频输出元素]
    end

    Pipeline --> Source
    Sink --> SoundServer[PulseAudio 或 PipeWire]
    SoundServer --> ALSA[ALSA 内核层]
    ALSA --> Device[声卡或蓝牙设备]

    Pipeline -. GstBus 消息 .-> Bus[GstBus]
    Bus -. 100ms 轮询 .-> Worker[bus 轮询线程]
    Worker -. PlayerEvent .-> App
```

### 播放时序

```mermaid
sequenceDiagram
    autonumber
    participant UI as UI / 调用方
    participant SVC as MusicService
    participant P as GstreamerPlayer
    participant W as Bus 轮询线程
    participant G as GStreamer playbin

    UI->>SVC: song_url(SongUrlRequest::new(id))
    SVC-->>UI: String url

    UI->>P: GstreamerPlayer::new()
    P->>G: gst::init() + ElementFactory::make("playbin").build()
    P->>W: spawn: timed_pop_filtered(EOS / Error / StateChanged)
    P-->>UI: (player, Receiver<PlayerEvent>)

    UI->>P: handle(Load { url })
    P->>G: set_state(Null) → set_property("uri", url) → set_state(Playing)

    loop 每 100ms
        W->>G: 轮询 bus 消息
        G-->>W: StateChanged(current)
        W-->>UI: PlayerEvent::StateChanged
    end

    UI->>P: handle(Pause)
    P->>G: set_state(Paused)
    G-->>W: StateChanged(Paused)
    W-->>UI: StateChanged(Paused)

    UI->>P: handle(Play)
    P->>G: set_state(Playing)
    G-->>W: StateChanged(Playing)
    W-->>UI: StateChanged(Playing)

    UI->>P: handle(Stop)
    P->>P: suppress_state_events = true
    P->>G: set_state(Null)
    P-->>UI: StateChanged(Idle)

    Note over W,G: Stop 后的中间状态被抑制，避免 Paused / Loading 覆盖 Idle
    Note over UI,G: Drop 时停止轮询线程，并将 playbin 设回 Null
```

### 命令与事件映射

| `PlayerCommand` | GStreamer 行为 |
|---|---|
| `Load { url }` | `set_state(Null)` → 设置 `uri` → `set_state(Playing)` |
| `Play` | `set_state(Playing)` |
| `Pause` | `set_state(Paused)` |
| `Stop` | `set_state(Null)`，并直接发送 `Idle`，抑制中间状态事件 |
| `Seek { position }` | `seek_simple(FLUSH \| KEY_UNIT, ClockTime)` |
| `SetVolume { volume }` | 设置 `volume` 属性，百分比如 `50` 转为 `0.5` |

| `PlayerEvent` | 触发来源 |
|---|---|
| `StateChanged` | 过滤后的 pipeline 状态变化，或 `Stop` 命令的显式 `Idle` |
| `PositionChanged` / `DurationChanged` | 预留给上层周期查询 `position()` / `duration()` |
| `EndOfStream` | bus 的 `EOS` 消息，同时发送 `Ended` 状态 |
| `Failed` | bus 的 `Error` 消息，同时发送 `Failed` 状态 |

### 实现要点

- 使用 `ElementFactory::make("playbin").build()` 创建播放管线。
- 不使用 `bus.add_watch`，因为它依赖 GLib 主循环；本项目改为独立线程轮询 `timed_pop_filtered`。
- 只处理来自 pipeline 自身的 `StateChanged`，并做相邻状态去重，忽略子进程的内部状态噪声。
- `position()` 与 `duration()` 用 GStreamer query 返回 `std::time::Duration`，已用真实歌曲 URL 验证。
- 真实验证路径见 `examples/playback_probe.rs`：搜索 → 播放 URL → 播放 → 暂停 → 恢复 → 停止，事件顺序为 `Loading → Paused → Playing → Paused → Playing → Idle`。
