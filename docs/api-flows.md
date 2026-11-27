# API 流程说明

- [二维码登录](#二维码登录)
- [Cookie 的恢复、保存与清除](#cookie-的恢复保存与清除)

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
