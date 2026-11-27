# API 流程说明

- [二维码登录](#二维码登录)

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
