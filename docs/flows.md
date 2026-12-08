# API 与播放流程说明

本文说明 Reyalpcisum 中五类运行时流程：账号登录与会话恢复、二维码登录、Cookie 与会话缓存生命周期、GStreamer 播放、MPRIS 桌面媒体控制。

本文是流程说明，不是参数字典。具体字段以 `crates/core/src/service/dto.rs` 和 SDK 响应为准。

## 目录

- [读图约定](#读图约定)
- [总体分层](#总体分层)
- [账号登录与会话恢复](#账号登录与会话恢复)
- [二维码登录](#二维码登录)
- [Cookie 与会话缓存生命周期](#cookie-与会话缓存生命周期)
- [GStreamer 播放流程](#gstreamer-播放流程)
- [MPRIS 媒体控制流程](#mpris-媒体控制流程)
- [验证入口](#验证入口)

## 读图约定

- **调用方**：UI、命令行探针或测试入口；本文不假定具体界面实现。
- **MusicService**：封装 `ncm-api-rs`，负责请求构造、响应解码、错误转换；所有克隆共享同一个 `ApiClient`。
- **CookieStore**：持久化 `cookie.txt`，只接受包含 `MUSIC_U` 的会话。
- **ProfileStore**：持久化 `session.json` 中的最小用户资料与 `refreshable` 标记。
- **AuthFlow**：登录页与启动恢复状态机；用 revision 阻止旧异步任务写 UI。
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
- 登录页状态机在 `AppShell / AuthFlow`；`MusicService` 只负责请求、cookie 与共享客户端，不做界面状态判断。
- `GstreamerPlayer` 不访问网络；它只播放已解析出的 URL。
- `PlayerController` 是 MPRIS 与 UI 的共同入口，避免两套控制逻辑各自改状态。

## 账号登录与会话恢复

### 目标

把邮箱/手机号登录、启动恢复、会话刷新、缓存展示和失效清理收敛到一条可验证链路：服务端明确确认前不把“仅有 cookie”当成已登录；网络错误不误清会话；登录态变化对所有服务持有者生效。

### 参与方

- **AuthFlow**：登录页与启动恢复的状态机，位于 `crates/app/src/auth.rs`；持有任务、revision、按钮状态与错误文案。
- **AppShell**：持有 `AuthState`、用户资料缓存入口和 `MusicService`，负责首页/标题栏/个人页渲染。
- **MusicService**：封装 `ncm-api-rs`，负责登录请求、cookie 提取与共享 API 客户端。
- **CookieStore / ProfileStore**：分别持久化 `cookie.txt` 与 `session.json`，权限均为 `0600`。
- **ApiClient**：所有 `MusicService` 克隆共享同一个实例；cookie 变化对下一次请求生效。

### 登录接口映射

| 场景 | 服务方法 | 关键参数 / 行为 |
|---|---|---|
| 邮箱登录 | `login_email` | `email` / `password`；SDK 内部对密码做 MD5 |
| 手机密码登录 | `login_phone` | `phone` / `password`，默认 `countrycode=86` |
| 手机验证码登录 | `login_phone_with_captcha` | `phone` / `captcha`；验证码优先 |
| 发送验证码 | `send_login_captcha` | `phone` / `ctcode=86`；UI 60 秒冷却 |
| 会话刷新 | `refresh_login` | 仅账号密码登录可用；二维码 cookie 不刷新 |
| 登录状态 | `login_status` | 校验会话并返回最小用户资料 |
| 应用会话 | `apply_cookie` | 校验 `MUSIC_U`、写盘、更新共享客户端 |
| 清除会话 | `clear_cookie` | 清空共享客户端与 cookie 文件 |

### 邮箱与手机登录

```mermaid
sequenceDiagram
    autonumber
    participant UI as 登录页
    participant AF as AuthFlow
    participant SVC as MusicService
    participant CS as CookieStore
    participant PS as ProfileStore
    participant NCM as 网易云 API

    UI->>AF: 提交账号与凭据
    AF->>AF: 校验输入，设置 login_busy
    AF->>SVC: login_email / login_phone / login_phone_with_captcha
    SVC->>NCM: 登录请求
    NCM-->>SVC: code 200 与 cookie
    SVC->>SVC: 提取 cookie，要求 MUSIC_U
    SVC-->>AF: cookie
    AF->>SVC: apply_cookie(cookie)
    SVC->>CS: save cookie.txt 0600
    SVC->>SVC: 更新共享 ApiClient
    AF->>PS: 清除上一账号缓存
    AF->>AF: AuthState = SignedIn
    AF->>SVC: load_home → login_status
    SVC-->>AF: UserProfile
    AF->>PS: save session.json (uid/nickname/avatar/refreshable)
```

登录失败时不进入 `SignedIn`，错误文案显示在登录页。验证码发送成功只设置冷却，不直接登录。

### 启动恢复状态

| 状态 | 触发条件 | 界面与请求 |
|---|---|---|
| `SignedOut` | 无有效 cookie；cookie 文件缺少 `MUSIC_U` | 清理孤立 `session.json`，显示未登录首页，不发登录态请求 |
| `Restoring` | 有有效 cookie，但没有缓存资料 | 按未登录渲染并显示 “Restoring your session…”，后台校验后再确认 |
| `SignedIn` | 有有效 cookie + 缓存资料，或服务端确认登录 | 先展示缓存昵称/头像；后台校验并更新缓存 |

启动顺序：

1. `CookieStore::load` → 只包含 `MUSIC_U` 的 cookie 才算有效；否则清理孤立缓存。
2. `ProfileStore::load` → 读取 `uid` / `nickname` / `avatar_url` / `refreshable`。
3. 若 `refreshable=true`，后台先调用 `login_refresh` 并应用新 cookie；刷新失败只记日志，不退出登录。
4. 并发调用 `login_status`、最近播放、收藏专辑。
5. `login_status` 从 `/api/w/nuser/account/get` 响应的**顶层** `profile` 读取用户资料（兼容旧的 `data.profile` 包装）；返回有效资料则确认 `SignedIn` 并刷新 `session.json`，返回空资料或任一请求返回 301 则清理会话。

### 共享会话

`MusicService` 内部把 `ApiClient` 放在 `Arc<Mutex<...>>` 中。请求前只克隆客户端快照，不持锁跨 `await`。

因此 `AppShell`、`AppHost`、播放控制器持有的服务克隆共享登录态：登录、刷新或退出后，**下一次请求**使用新 cookie；已经发出的请求仍可能使用旧快照，这是可接受的最终一致行为。

### 退出登录

```mermaid
sequenceDiagram
    autonumber
    participant UI as 标题栏或个人页
    participant AF as AuthFlow
    participant SVC as MusicService
    participant CS as CookieStore
    participant PS as ProfileStore
    participant NCM as 网易云 API

    UI->>AF: 确认退出
    AF->>SVC: clone service（保留旧 cookie）
    AF->>AF: 停止二维码/登录/验证码任务
    AF->>AF: AuthState = SignedOut，清空首页账号数据
    AF->>CS: clear
    AF->>PS: clear
    AF->>NCM: 用旧 cookie 调用 logout
    Note over AF,NCM: 服务端失败只记录日志，不阻止本地退出
```

### 边界

- 网络错误只显示失败状态，不清 cookie 和缓存；只有 301 或明确返回空资料才清理会话。
- 离线时缓存资料可能继续显示：当前缓存没有 TTL，也没有“未验证”标记。
- 运行中会话过期依赖下一次请求兜底，没有定时校验或 301 后自动刷新重试。
- revision 阻止旧异步结果写 UI，但不 abort 已发出的 HTTP 请求。
- cookie 与资料缓存都是 `0600` 明文文件，没有接入系统 keyring。

---

## 二维码登录

### 目标

从网易云获取二维码 key，由 `qrurl` 本地生成实际可扫描的二维码，轮询扫码状态，并把 803 返回的会话 cookie 安全交给 `MusicService`。

### 参与方

- **调用方**：登录页状态机 AuthFlow；负责展示二维码、状态文案、倒计时与错误。
- **MusicService**：调用 `login_qr_key` / `login_qr_create` / `login_qr_check`，解析响应并提取 cookie。
- **qrcode crate**：根据 `qrurl` 生成二维码模块，再由 UI 编码成 PNG；SDK 不生成二维码图片。
- **网易云接口**：`unikey`、`qr/create`、`qr/check`。

### 时序

```mermaid
sequenceDiagram
    autonumber
    participant UI as 登录页
    participant AF as AuthFlow
    participant SVC as MusicService
    participant API as ApiClient
    participant NCM as 网易云接口

    UI->>AF: 进入二维码登录
    AF->>SVC: qr_key(QrKeyRequest)
    SVC->>API: login_qr_key
    API->>NCM: 请求 unikey
    NCM-->>API: code 200 与 unikey
    API-->>SVC: ApiResponse
    SVC-->>AF: key

    AF->>SVC: qr_create(QrCreateRequest key, qrimg=true)
    SVC->>API: login_qr_create
    Note over API: SDK 0.1.0 不访问 NCM，只返回本地 qrurl
    API-->>SVC: qrurl（qrimg 为空）
    SVC-->>AF: QrCreateData
    AF->>AF: qrurl → qrcode → PNG → 显示

    loop 每 2 秒轮询
        AF->>SVC: qr_check(QrCheckRequest key)
        SVC->>API: login_qr_check
        API->>NCM: 查询扫码状态
        NCM-->>API: code 与 message
        API-->>SVC: ApiResponse
        SVC->>SVC: 解析 800-803，提取 cookie
        SVC-->>AF: QrLoginStatus

        alt code 800
            AF->>AF: 等待 1 秒后自动换码
            AF->>SVC: 再次 qr_key → qr_create
            Note over AF: 最多自动换 3 次，之后提示手动刷新
        else code 801
            AF->>AF: 等待扫码，继续轮询
        else code 802
            AF->>AF: 等待手机确认，继续轮询
        else code 803
            AF->>AF: apply_cookie(cookie) 并进入已登录
            Note over AF,SVC: 结束轮询；后续见“账号登录与会话恢复”
        else 其他 code
            AF->>AF: 显示 Unexpected 并结束轮询
        end
    end
```

### 字段映射

| 步骤 | 请求结构 | 响应结构 | 关键字段 | 本项目处理 |
|---|---|---|---|---|
| 获取 key | `QrKeyRequest` | `QrKeyResponse` | `unikey` | 作为后续请求 key |
| 生成二维码 | `QrCreateRequest` | `QrCreateResponse` | `data.qrurl`、`data.qrimg` | 请求带 `key` 和 `qrimg=true`；只使用 `qrurl` 生成本地图 |
| 检查状态 | `QrCheckRequest` | `QrCheckResponse` | `code`、`message`、`cookie` | 从响应体和 `Set-Cookie` 提取会话 cookie，要求含 `MUSIC_U` |

### 状态语义

| 状态码 | `QrLoginStatus` | 含义 |
|---|---|---|
| 800 | `Expired` | 二维码过期；自动换新码，最多 3 次，之后交还用户 |
| 801 | `WaitingScan` | 已生成，等待扫码 |
| 802 | `WaitingConfirm` | 已扫码，等待手机确认；二维码上叠加灰色覆层并显示确认提示 |
| 803 | `Success { cookie }` | 登录成功；cookie 无 `MUSIC_U` 时视为失败 |
| 其他 | `Unexpected` | 非预期状态，按错误处理 |

### 边界

- 800-803 是流程状态，不是接口失败；`qr_check` 不走统一的 `check_api_code`。
- HTTP 非 200 和网络异常转成 `ServiceError`，供登录页显示。
- 二维码 PNG 在本地生成，不展示假二维码；`qrimg` 为空不影响可用性。
- 803 的 cookie 可能来自响应体 `cookie` 或 `Set-Cookie`；提取时会剥离 `Path` / `Expires` / `Max-Age` / `Domain` 等属性。
- 切页、退出、重新登录通过 revision 让旧轮询结果失效；不会取消已经发出的 HTTP 请求。

## Cookie 与会话缓存生命周期

### 目标

把登录凭据与最小用户资料持久化到 Linux XDG 配置目录，并在启动恢复、登录成功、刷新成功、退出登录四个时机正确读写。

路径：

```text
<config_home>/reyalpcisum/cookie.txt
<config_home>/reyalpcisum/session.json
```

`XDG_CONFIG_HOME` 必须是绝对路径；否则回退到 `$HOME/.config`。两个文件权限均为 `0600`。

### 保存内容

| 文件 | 内容 | 说明 |
|---|---|---|
| `cookie.txt` | `MUSIC_U=...; __csrf=...` | 凭据；`has_cookie()` 只认包含 `MUSIC_U` 的文件 |
| `session.json` | `profile`、`refreshable` | `profile` 含 `uid` / `nickname` / `avatar_url`；`refreshable=false` 表示二维码登录，跳过 `login_refresh` |

`session.json` 损坏时会删除缓存并按“有 cookie、无缓存”的 `Restoring` 状态处理。

### 四个时机

```mermaid
sequenceDiagram
    autonumber
    participant App as AppShell / AuthFlow
    participant Store as CookieStore
    participant Profile as ProfileStore
    participant SVC as MusicService
    participant API as 共享 ApiClient
    participant NCM as 网易云 API

    Note over App,NCM: 时机一 启动恢复
    App->>SVC: has_cookie()
    SVC->>Store: load
    Store-->>SVC: 仅 MUSIC_U cookie 有效
    App->>Profile: load session.json
    Profile-->>App: CachedSession
    App->>SVC: from_cookie_store / refresh_login
    SVC->>NCM: login_refresh（仅 refreshable）
    SVC->>API: 更新 cookie（若刷新成功）

    Note over App,NCM: 时机二 登录成功
    App->>SVC: apply_cookie(cookie)
    SVC->>Store: save 0600
    SVC->>API: set_cookie
    App->>SVC: login_status
    SVC-->>App: UserProfile
    App->>Profile: save session.json 0600

    Note over App,NCM: 时机三 运行中失效
    SVC-->>App: ServiceError::AuthRequired
    App->>Store: clear
    App->>Profile: clear
    App->>API: clear_cookie（共享客户端）

    Note over App,NCM: 时机四 退出登录
    App->>SVC: clone service（保留旧 cookie）
    App->>SVC: clear_cookie
    SVC->>Store: clear
    App->>Profile: clear
    App->>NCM: logout（用旧 cookie）
```

### 方法职责

| 对象 | 方法 | 行为 |
|---|---|---|
| `CookieStore` | `load()` | 读取并 `trim`；不存在、空文件或缺少 `MUSIC_U` 都不作为有效登录 |
| `CookieStore` | `save(cookie)` | 创建目录后覆盖写入，权限 `0600` |
| `CookieStore` | `clear()` | 删除文件；不存在视为成功 |
| `ProfileStore` | `load()` | 读取 `CachedSession`；JSON 损坏时删除并返回 `None` |
| `ProfileStore` | `save(session)` | 写入最小资料和 `refreshable`，权限 `0600` |
| `ProfileStore` | `clear()` | 删除 `session.json` |
| `MusicService` | `from_cookie_store(store)` | 只把有效会话 cookie 注入客户端 |
| `MusicService` | `has_cookie()` | 判断持久 cookie 是否包含 `MUSIC_U` |
| `MusicService` | `apply_cookie(cookie)` | 校验 `MUSIC_U`；先写盘，再更新共享 `ApiClient` |
| `MusicService` | `clear_cookie()` | 清 cookie 文件并重建为无 cookie 客户端 |
| `MusicService` | `accept_qr_login(status)` | 只对 `Success` 且 cookie 有效时调用 `apply_cookie` |

### 边界

- 网络错误不清 cookie、不删缓存；只有明确失效才清理。
- 所有 `MusicService` 克隆共享 `ApiClient`，但请求前克隆客户端快照；在途请求仍可能带旧 cookie。
- `login_refresh` 只用于账号密码登录；二维码 cookie 的 `refreshable=false`。
- 退出时服务端 logout 失败只记日志，本地会话仍清理。
- cookie 与资料都是 `0600` 明文，没有系统 keyring；缓存没有 TTL 或“未验证”标记。

---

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
- 主题：遵循 `.claude/memory/design.md` 的 Apple 风格；色值只在 `crates/app/src/theme.rs` 声明，视图层只读 `cx.theme()`：Apple 灰背景、黑/灰文字、Apple 蓝强调。不使用渐变背景或装饰动画。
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
