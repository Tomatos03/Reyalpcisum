# API 与播放流程说明

本文说明 Reyalpcisum 中四类运行时流程：二维码登录、Cookie 生命周期、GStreamer 播放、MPRIS 桌面媒体控制。

本文是流程说明，不是参数字典。具体字段以 `crates/core/src/service/dto.rs` 和 SDK 响应为准。

## 目录

- [读图约定](#读图约定)
- [总体分层](#总体分层)
- [二维码登录](#二维码登录)
- [Cookie 生命周期](#cookie-生命周期)
- [GStreamer 播放流程](#gstreamer-播放流程)
- [MPRIS 媒体控制流程](#mpris-媒体控制流程)
- [验证入口](#验证入口)

## 读图约定

- **调用方**：UI、命令行探针或测试入口；本文不假定具体界面实现。
- **MusicService**：封装 `ncm-api-rs`，负责请求构造、响应解码、错误转换。
- **PlayerController**：播放流程和播放状态的唯一拥有者；持有队列、服务层、播放引擎。
- **GstreamerPlayer**：只执行 GStreamer 播放命令并上报底层事件，不自己保存桌面状态。
- **MprisBridge**：只把 MPRIS 方法转成控制器命令，并把控制器事件同步到 D-Bus。
- **音频数据**不进入 Rust 的事件通道；Rust 侧只处理控制命令与状态事件。

## 总体分层

```mermaid
flowchart TB
    Caller[调用方 UI 或探针]

    subgraph ServiceLayer[服务层]
        Ctrl[PlayerController]
        SVC[MusicService]
        Cookie[CookieStore]
    end

    subgraph PlaybackLayer[播放层]
        Engine[GstreamerPlayer]
        Worker[Bus 轮询线程]
        Pipeline[playbin 管线]
    end

    subgraph DesktopLayer[桌面控制层]
        MPRIS[MprisBridge]
        DBus[Session D-Bus]
    end

    subgraph External[外部系统]
        NCM[网易云 API]
        Sound[PulseAudio 或 PipeWire]
        ALSA[ALSA 内核层]
        Device[声卡或蓝牙设备]
    end

    Caller --> Ctrl
    Ctrl --> SVC
    SVC --> NCM
    Cookie --> SVC

    Ctrl --> Engine
    Engine --> Pipeline
    Pipeline -. GstBus .-> Worker
    Worker -. PlayerEvent .-> Ctrl
    Pipeline --> Sound
    Sound --> ALSA
    ALSA --> Device

    DBus --> MPRIS
    MPRIS --> Ctrl
    Ctrl -. PlayerControllerEvent .-> MPRIS
    MPRIS -. 属性变化 .-> DBus
```

关键边界：

- `MusicService` 不依赖播放器；只返回领域数据或可显示错误。
- `GstreamerPlayer` 不访问网络；它只播放已解析出的 URL。
- `PlayerController` 是 MPRIS 与 UI 的共同入口，避免两套控制逻辑各自改状态。

## 二维码登录

### 目标

从网易云获取二维码 key，展示给用户扫码，并把 803 返回的 cookie 交给 `MusicService::accept_qr_login` 处理。

### 参与方

- **调用方**：发起登录、展示二维码、轮询状态。
- **MusicService**：调用 SDK 的三个登录接口，解析响应。
- **ApiClient**：`ncm-api-rs` 的底层客户端。
- **网易云接口**：`unikey`、`qr/create`、`qr/check`。

### 时序

```mermaid
sequenceDiagram
    autonumber
    participant UI as 调用方
    participant SVC as MusicService
    participant API as ApiClient
    participant NCM as 网易云接口

    UI->>SVC: qr_key(QrKeyRequest)
    SVC->>API: login_qr_key
    API->>NCM: 请求 unikey
    NCM-->>API: code 200 与 unikey
    API-->>SVC: ApiResponse
    SVC->>SVC: 校验并解码 QrKeyResponse
    SVC-->>UI: key

    UI->>SVC: qr_create(QrCreateRequest key)
    SVC->>API: login_qr_create
    Note over API: SDK 本地生成登录链接，不访问 NCM
    API-->>SVC: qrurl 与 qrimg
    SVC-->>UI: QrCreateData
    UI->>UI: 用 qrurl 渲染二维码

    loop 每 2-3 秒轮询
        UI->>SVC: qr_check(QrCheckRequest key)
        SVC->>API: login_qr_check
        API->>NCM: 查询扫码状态
        NCM-->>API: code 与 message
        API-->>SVC: ApiResponse
        SVC->>SVC: 解码 QrCheckResponse
        SVC-->>UI: QrLoginStatus

        alt code 800
            UI->>UI: 结束轮询并重新获取 key
        else code 801
            UI->>UI: 等待扫码，继续轮询
        else code 802
            UI->>UI: 等待手机确认，继续轮询
        else code 803
            UI->>SVC: accept_qr_login(Success cookie)
            Note over UI,SVC: 结束轮询；保存流程见下一节
        else 其他 code
            UI->>UI: 显示 Unexpected 并结束轮询
        end
    end
```

### 字段映射

| 步骤 | 请求结构 | 响应结构 | 关键字段 |
|---|---|---|---|
| 获取 key | `QrKeyRequest` | `QrKeyResponse` | `unikey` |
| 生成二维码 | `QrCreateRequest` | `QrCreateResponse` | `data.qrurl`、`data.qrimg` |
| 检查状态 | `QrCheckRequest` | `QrCheckResponse` | `code`、`message`、`cookie` |

### 状态语义

| 状态码 | `QrLoginStatus` | 含义 |
|---|---|---|
| 800 | `Expired` | 二维码过期，需要重新生成 |
| 801 | `WaitingScan` | 已生成，等待扫码 |
| 802 | `WaitingConfirm` | 已扫码，等待手机确认 |
| 803 | `Success { cookie }` | 登录成功，返回凭据 |
| 其他 | `Unexpected` | 非预期状态，按错误处理 |

### 边界

- 800-803 是流程状态，不是接口失败；`qr_check` 不走统一的 `check_api_code`。
- HTTP 非 200 和网络异常转成 `ServiceError`，供 UI 显示。
- SDK 的 `login_qr_create` 不生成图片，`qrimg` 为空字符串；本项目用 `qrurl` 自行渲染二维码。
- 803 优先使用响应体中的 `cookie` 字符串；若没有，则把 `ApiResponse.cookie` 响应 cookie 列表按分号拼接；两者都可能为空。

## Cookie 生命周期

### 目标

把登录凭据持久化到 Linux XDG 配置目录，并在启动、登录成功、退出登录三个时机正确读写。

路径：

```text
<config_home>/reyalpcisum/cookie.txt
```

`XDG_CONFIG_HOME` 必须是绝对路径；否则回退到 `$HOME/.config`。cookie 文件权限固定为 `0600`。

### 三个时机

```mermaid
sequenceDiagram
    autonumber
    participant App as 应用
    participant Store as CookieStore
    participant SVC as MusicService
    participant API as ApiClient

    Note over App,API: 时机一 启动恢复
    App->>SVC: MusicService::from_cookie_store(store)
    SVC->>Store: load
    Store-->>SVC: Option<String>
    SVC->>API: create_client(cookie)

    Note over App,API: 时机二 二维码登录成功
    App->>SVC: accept_qr_login(Success cookie)
    SVC->>API: set_cookie
    SVC->>Store: save 0600

    Note over App,API: 时机三 退出登录
    App->>SVC: clear_cookie
    SVC->>API: 重建为无 cookie 客户端
    SVC->>Store: clear
```

### 方法职责

| 对象 | 方法 | 行为 |
|---|---|---|
| `CookieStore` | `load()` | 读取并 `trim`；不存在或空文件返回 `None` |
| `CookieStore` | `save(cookie)` | 创建目录后覆盖写入，权限 `0600` |
| `CookieStore` | `clear()` | 删除文件；不存在视为成功 |
| `MusicService` | `from_cookie_store(store)` | 用已保存 cookie 构造服务 |
| `MusicService` | `apply_cookie(cookie)` | 更新当前会话；绑定 `CookieStore` 时同时持久化 |
| `MusicService` | `accept_qr_login(status)` | 只对 `Success` 调用 `apply_cookie` |
| `MusicService` | `clear_cookie()` | 清除会话与文件 |

### 边界

- `MusicService::new(cookie)` 不绑定存储，只影响当前会话。
- 803 成功但没拿到 cookie 时，`accept_qr_login` 不写文件。
- 若 `XDG_CONFIG_HOME` 与 `HOME` 都不存在，`CookieStore::new` 返回 `io::Error`。

## GStreamer 播放流程

### 目标

把“播放某首歌”的命令转换成真实音频输出，并把底层状态变化反馈给 `PlayerController`。

### 三条路径

```mermaid
flowchart LR
    Caller[调用方] --> Ctrl[PlayerController]
    Ctrl --> SVC[MusicService]
    SVC --> Detail[播放 URL 与歌曲详情]
    Ctrl --> Player[GstreamerPlayer]
    Player --> Pipeline[playbin 管线]

    subgraph DataPath[音频数据路径]
        Source[网络音频源] --> Decode[解码与格式转换]
        Decode --> Sink[音频输出元素]
        Sink --> Sound[PulseAudio 或 PipeWire]
        Sound --> ALSA[ALSA 内核层]
        ALSA --> Device[声卡或蓝牙设备]
    end

    Pipeline --> Source

    Pipeline -. GstBus 消息 .-> Worker[bus 轮询线程]
    Worker -. PlayerEvent .-> Ctrl
    Ctrl -. PlayerControllerEvent .-> Caller
```

- **控制命令路径**：调用方 → `PlayerController` → `GstreamerPlayer` → `playbin`。
- **音频数据路径**：网络 → 解码 → 音频输出 → 声音服务 → 设备；不经过 Rust 事件通道。
- **控制事件路径**：playbin 状态、EOS、错误 → GstBus → worker → `PlayerEvent` → `PlayerControllerEvent`。

### 一次完整播放

```mermaid
sequenceDiagram
    autonumber
    participant UI as 调用方
    participant Ctrl as PlayerController
    participant SVC as MusicService
    participant Player as GstreamerPlayer
    participant Worker as Bus 轮询线程
    participant G as GStreamer playbin

    UI->>Ctrl: PlayQueue(song_ids)
    Ctrl->>SVC: song_url(song_id)
    SVC-->>Ctrl: 播放 URL
    Ctrl->>SVC: song_detail(song_id)
    SVC-->>Ctrl: 标题 歌手 时长 封面
    Ctrl->>Player: Load(url)
    Player->>G: Null 到 uri 到 Playing
    Ctrl-->>UI: StateChanged(Loading)
    Ctrl-->>UI: CurrentSongChanged(song_id)
    Ctrl-->>UI: TrackInfoChanged

    loop 上层每 50ms 调用 poll_events
        Ctrl->>Player: position 与 duration 查询
        Player-->>Ctrl: 当前位置与总时长
        Ctrl-->>UI: PositionChanged 与 DurationChanged
        Worker->>G: timed_pop_filtered
        G-->>Worker: StateChanged 或 EOS 或 Error
        Worker-->>Ctrl: PlayerEvent
    end

    UI->>Ctrl: Pause
    Ctrl->>Player: PlayerCommand::Pause
    Player->>G: set_state(Paused)
    G-->>Worker: StateChanged(Paused)
    Worker-->>Ctrl: PlayerEvent
    Ctrl-->>UI: StateChanged(Paused)

    UI->>Ctrl: Resume
    Ctrl->>Player: PlayerCommand::Play
    Player->>G: set_state(Playing)
    G-->>Worker: StateChanged(Playing)
    Worker-->>Ctrl: PlayerEvent
    Ctrl-->>UI: StateChanged(Playing)

    alt 自然播完
        G-->>Worker: EOS
        Worker-->>Ctrl: EndOfStream
        Ctrl-->>UI: StateChanged(Ended)
        Ctrl->>Ctrl: queue.next
        Ctrl->>SVC: 解析下一首 URL 与详情
        Ctrl->>Player: Load
        Ctrl-->>UI: StateChanged(Loading)
    else 用户停止
        UI->>Ctrl: Stop
        Ctrl->>Player: PlayerCommand::Stop
        Ctrl-->>UI: StateChanged(Idle)
    end
```

### 控制器命令与事件

| `PlayerControllerCommand` | 结果 |
|---|---|
| `PlayQueue` / `PlaySong` | 设置队列，解析 URL 与详情，开始播放 |
| `PlayQueueAt` | 设置队列并从指定歌曲开始播放，供搜索结果中点选使用 |
| `Next` / `Previous` | 改队列游标，重新解析并播放 |
| `Pause` / `Resume` / `TogglePlayPause` | 控制播放状态 |
| `Stop` | 停止并回到 `Idle` |
| `Seek` | 跳转到指定位置 |
| `SetVolume` | 设置音量百分比 |
| `SetRepeat` / `Shuffle` / `SetShuffle` | 修改队列模式 |

| `PlayerControllerEvent` | 来源 |
|---|---|
| `StateChanged` | bus 状态事件、加载开始或 `Stop` 的显式 `Idle` |
| `CurrentSongChanged` | 控制器开始加载一首歌 |
| `TrackInfoChanged` | `song_detail` 返回后的标题、歌手、时长、封面 |
| `LyricChanged` | `lyric` 返回后的当前歌曲歌词；切歌时重置 |
| `PositionChanged` / `DurationChanged` | 控制器轮询 GStreamer query 得到 |
| `VolumeChanged` | `SetVolume` 命令成功后发出 |
| `RepeatModeChanged` | `SetRepeat` 命令成功后发出 |
| `ShuffleChanged` | `Shuffle` / `SetShuffle` 命令成功后发出 |
| `EndOfQueue` | 队列结束且不可继续 |
| `Failed` | 服务错误或播放错误 |

### 底层命令与事件

| `PlayerCommand` | GStreamer 行为 |
|---|---|
| `Load { url }` | `set_state(Null)` → 设置 `uri` → `set_state(Playing)` |
| `Play` / `Pause` | `set_state(Playing / Paused)` |
| `Stop` | `set_state(Null)`，并显式发 `Idle`，抑制中间状态 |
| `Seek { position }` | `seek_simple(FLUSH \| KEY_UNIT, ClockTime)` |
| `SetVolume { volume }` | 设置 `volume` 属性，百分比如 `50` 转为 `0.5` |

| `PlayerEvent` | 触发来源 |
|---|---|
| `StateChanged` | 过滤后的 pipeline 状态变化，或 `Stop` 的显式 `Idle` |
| `EndOfStream` | bus 的 `EOS`，控制器随后决定是否自动切下一首 |
| `Failed` | bus 的 `Error` |

`PlaybackState::Ended` 是状态，不是独立的 `PlayerEvent` 变体；控制器在 `EOS` 时发出 `StateChanged { state: Ended }`。

### 边界

- `GstreamerPlayer` 创建 `playbin` 与发送命令应在同一线程；当前要求应用主线程。
- 不使用 `bus.add_watch`：它依赖 GLib 主循环，GPUI 不会自动驱动它。
- 两个轮询频率：GStreamer bus worker 每 100ms 取底层消息；应用/UI 侧每 50ms 调 `PlayerController::poll_events` 收敛事件并查询进度。
- bus worker 只看 pipeline 自身的 `StateChanged`，过滤相邻重复状态；不是每 100ms 都上报一次。
- `Stop` 期间抑制中间状态，避免 `Paused` / `Loading` 覆盖最终 `Idle`。
- `position()` 与 `duration()` 是查询接口；事件由控制器轮询后发出。

## MPRIS 媒体控制流程

### 目标

让桌面和媒体键通过 MPRIS 控制播放器，同时把播放器状态反映到桌面。

### 单一事实来源

`PlayerController` 是唯一状态源：

- D-Bus 方法只发送命令，不直接改 GStreamer。
- MPRIS 属性只消费 `PlayerControllerEvent`，不自己推断状态。

```mermaid
flowchart LR
    Desktop[桌面或媒体键] --> DBus[Session D-Bus]
    DBus --> Bridge[MprisBridge]
    Bridge --> Command[PlayerControllerCommand]
    Command --> Ctrl[PlayerController]
    Ctrl --> Player[GstreamerPlayer]
    Ctrl --> Events[PlayerControllerEvent]
    Events --> Bridge
    Bridge --> Props[PlaybackStatus Metadata Position Volume LoopStatus Shuffle]
    Props --> DBus
```

### 入站：D-Bus 调用如何变成播放动作

```mermaid
sequenceDiagram
    autonumber
    participant Desktop as 桌面或媒体键
    participant DBus as Session D-Bus
    participant Bridge as MprisBridge
    participant Ctrl as PlayerController
    participant Player as GstreamerPlayer

    Desktop->>DBus: PlayPause
    DBus->>Bridge: PlayPause 回调
    Bridge->>Ctrl: TogglePlayPause
    Ctrl->>Player: 根据状态选择底层 Play 或 Pause

    Desktop->>DBus: Next
    DBus->>Bridge: Next 回调
    Bridge->>Ctrl: Next
    Ctrl->>Ctrl: queue.next
    Ctrl->>Player: Load 下一首 URL

    Desktop->>DBus: SetVolume 0.25
    DBus->>Bridge: SetVolume 回调
    Bridge->>Ctrl: SetVolume 25
    Ctrl->>Player: SetVolume 25
```

### 出站：控制器事件如何变成 MPRIS 属性

```mermaid
sequenceDiagram
    autonumber
    participant Ctrl as PlayerController
    participant Bridge as MprisBridge
    participant DBus as Session D-Bus
    participant Desktop as 桌面或媒体键

    Ctrl->>Bridge: StateChanged
    Bridge->>DBus: PlaybackStatus CanPlay CanPause

    Ctrl->>Bridge: TrackInfoChanged
    Bridge->>DBus: Metadata trackid title artist length artUrl

    Ctrl->>Bridge: PositionChanged
    Bridge->>DBus: Position

    Ctrl->>Bridge: VolumeChanged
    Bridge->>DBus: Volume

    Ctrl->>Bridge: RepeatModeChanged
    Bridge->>DBus: LoopStatus

    Ctrl->>Bridge: ShuffleChanged
    Bridge->>DBus: Shuffle

    DBus-->>Desktop: PropertiesChanged
```

### 映射表

| MPRIS 方法或属性写入 | 控制器命令 |
|---|---|
| `Play` / `Pause` / `PlayPause` | `Resume` / `Pause` / `TogglePlayPause`；`Resume` 在底层使用 `PlayerCommand::Play` |
| `Next` / `Previous` / `Stop` | `Next` / `Previous` / `Stop` |
| `Seek` / `SetPosition` | `Seek { position }` |
| `Volume` | `SetVolume { volume }`，0.0-1.0 转为 0-100 |
| `SetLoopStatus` | `SetRepeat`，`None / Track / Playlist` → `RepeatMode::None / One / All` |
| `SetShuffle` | `SetShuffle { enabled }` |

| 控制器事件 | MPRIS 输出 |
|---|---|
| `StateChanged` | `PlaybackStatus`、`CanPlay`、`CanPause` |
| `TrackInfoChanged` | `Metadata`：trackid、title、artist、length、artUrl；trackid 由歌曲 ID 生成 |
| `PositionChanged` | `Position` |
| `VolumeChanged` | `Volume` |
| `RepeatModeChanged` | `LoopStatus` |
| `ShuffleChanged` | `Shuffle` |

`TrackInfo` 来自 `MusicService::song_detail`，不是从 MPRIS 反推。

### 边界

- MPRIS 服务发布名为 `org.mpris.MediaPlayer2.<suffix>`。
- 对象路径为 `/org/mpris/MediaPlayer2`。
- `MprisBridge::run()` 返回 local runtime 任务，需要由应用事件循环驱动。
- 当前负责人仍是 `PlayerController`；MPRIS 不直接访问 GstreamerPlayer。
- 应用主程序尚未启动 MPRIS 服务；目前通过 `crates/core/examples/mpris_probe.rs` 验证，GUI 生命周期接入属于基础 UI 阶段。

## 视觉打磨数据流

- 封面：GPUI 的图片缓存默认无界；本项目用 `RecentImageCache`（容量 24）保留最近绘制的封面，淘汰时释放 GPU 纹理。native 下同时安装 `HttpClient`，否则远程封面一律加载失败。当前仍按源尺寸解码，固定显示框只保证布局不跳动；按显示尺寸解码尚待适配。
- 主题：遵循 `AGENTS.md` 的 Apple 风格；色值只在 `crates/app/src/theme.rs` 声明，视图层只读 `cx.theme()`：Apple 灰背景、黑/灰文字、Apple 蓝强调。不使用渐变背景或装饰动画。
- 歌词：控制器加载歌曲时一并取歌词并发出 `LyricChanged`；视图用 `line_index_at` 找当前行，按当前时间在当前行与下一行之间逐字点亮；减少动态效果时整行同时点亮。
- 按压反馈：按钮使用组件的语义 active 状态与主题 press token，不使用花哨缩放/补间；交互仍可键盘操作。

## 验证入口

| 文件 | 验证内容 |
|---|---|
| `crates/core/examples/smoke.rs` | 搜索、播放 URL、歌词、歌单详情、二维码 key/create/check |
| `crates/core/examples/player_probe.rs` | playbin 创建、本地短 WAV 的 EOS 事件 |
| `crates/core/examples/playback_probe.rs` | 真实 URL 播放、暂停、恢复、停止 |
| `crates/core/examples/controller_probe.rs` | 控制器播放、Next、Stop、进度事件 |
| `crates/core/examples/eos_probe.rs` | Seek 到结尾附近后自动切下一首 |
| `crates/core/examples/mpris_probe.rs` | D-Bus 命令与 MPRIS 属性 Metadata 的双向同步 |
