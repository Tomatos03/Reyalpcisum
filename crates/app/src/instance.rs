//! 单实例：用 D-Bus well-known name 仲裁主实例，第二实例通过
//! `org.freedesktop.Application` 把「显示主窗口 + activation token」转交给主实例。
//!
//! Linux 桌面点击图标会直接 exec 新进程；若不拦截，托盘里的旧实例会与新实例
//! 同时运行、出现两个托盘和两份播放器。这里不自己维护锁文件或 socket：
//!
//! - 主实例用 `DO_NOT_QUEUE` 请求 `BUS_NAME`（不允许替换），并在 `OBJECT_PATH`
//!   导出 `org.freedesktop.Application`；
//! - name 被占用说明已有实例，调用它的 `Activate` 后退出；任何异常都退出而非
//!   启动第二个 service；
//! - 方法只有在 UI 确认窗口已激活后才返回成功，发起方因此不会
//!   「请求已发出但窗口从未出现」；
//! - 退出时先丢弃连接，bus 立刻释放 name，新启动不会把请求交给正在死亡的实例。
//!
//! zbus 连接的后台任务只在有线程处于 `zbus::block_on` 时运行，所以主实例用一条
//! 专用线程常驻 `block_on`；连接本身只保存在 `InstanceGuard` 里。

use std::collections::HashMap;
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{self, UnboundedReceiver};
use zbus::fdo::{RequestNameFlags, RequestNameReply};

/// 单实例仲裁用的 well-known bus name。
pub const BUS_NAME: &str = "io.github.Tomatos03.Reyalpcisum";
/// bus name 的点换斜杠、横线换下划线得到对象路径。
pub const OBJECT_PATH: &str = "/io/github/Tomatos03/Reyalpcisum";
const APPLICATION_INTERFACE: &str = "org.freedesktop.Application";
/// 桌面启动器放在 platform data 里的 Wayland activation token 键名。
const ACTIVATION_TOKEN_KEY: &str = "activation-token";

/// 等待仲裁线程报告结果的上限；超时说明 bus 异常，此时绝不能再起副本。
/// 必须覆盖一次「窗口已关闭到托盘后重新显示」的冷启动：拉起 `--ui`、连接 IPC、
/// 创建窗口都由主实例在 Activate 内完成。
const READY_TIMEOUT: Duration = Duration::from_secs(20);
/// 共享连接上的单次 D-Bus 调用超时（RequestName / Activate）。Activate 要等主实例
/// 把窗口拉起来，不能沿用 1 秒；RequestName 在健康 bus 上是亚毫秒级。
const METHOD_TIMEOUT: Duration = Duration::from_secs(15);
/// 激活失败后等待旧实例释放 name 的窗口。该窗口内的申请仍是非替换式，不会抢走
/// 仍存活的实例。
const CLAIM_GRACE: Duration = Duration::from_secs(1);
const CLAIM_RETRY: Duration = Duration::from_millis(50);

/// 第二次启动要转交给主实例的请求。
pub struct ShowRequest {
    /// 启动器给出的 Wayland activation token；缺失时退回普通激活请求。
    pub token: Option<String>,
    /// GPUI 任务在 UI 确认窗口已激活（`UiCommand::Activated`）后发送；D-Bus 方法 await 它。
    pub ack: tokio::sync::oneshot::Sender<()>,
}

pub enum Acquired {
    /// 当前进程是主实例；`InstanceGuard` 必须活到进程退出以保持 bus name。
    Primary(InstanceGuard, UnboundedReceiver<ShowRequest>),
    /// 已把显示请求交给运行中的主实例，本进程应直接退出。
    Forwarded,
    /// 无法完成仲裁（name 被占用但激活失败，或 D-Bus 出错）；调用方必须退出，
    /// 不能启动第二个 service。
    Failed(anyhow::Error),
    /// session bus 不可用；调用方同样必须退出：无法仲裁时启动副本会留下两个
    /// 托盘与两份播放器。
    Unavailable(anyhow::Error),
}

/// 主实例的 bus name 所有权；`release()` 丢弃连接让 bus 立刻回收 name。
pub struct InstanceGuard {
    connection: Mutex<Option<zbus::Connection>>,
}

impl InstanceGuard {
    fn new(connection: zbus::Connection) -> Self {
        Self {
            connection: Mutex::new(Some(connection)),
        }
    }

    /// 单实例不可用时的空守卫。
    pub fn disabled() -> Self {
        Self {
            connection: Mutex::new(None),
        }
    }

    /// 退出时第一优先调用：丢弃连接，让 bus 释放 name。
    pub fn release(&self) {
        let mut slot = self
            .connection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slot.take();
    }

    /// D-Bus 连接是否已被对端关闭（例如 session bus 重启）。
    /// 已 `release()` 或单实例不可用时返回 `false`。
    pub fn is_closed(&self) -> bool {
        self.connection.lock().ok().is_some_and(|slot| {
            slot.as_ref()
                .is_some_and(|connection| connection.is_closed())
        })
    }
}

/// 判定当前进程是否应该成为主实例；会把请求转交给运行中的实例。
pub fn acquire() -> Acquired {
    let token = activation_token();
    let (ready_tx, ready_rx) = sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name("reyalpcisum-dbus".into())
        .spawn(move || run_instance_thread(token, ready_tx));
    if let Err(error) = spawned {
        return Acquired::Unavailable(anyhow::anyhow!("无法启动 D-Bus 线程: {error}"));
    }

    match ready_rx.recv_timeout(READY_TIMEOUT) {
        Ok(acquired) => acquired,
        Err(RecvTimeoutError::Timeout) => {
            Acquired::Failed(anyhow::anyhow!("等待 {BUS_NAME} 的 D-Bus 仲裁超时"))
        }
        Err(RecvTimeoutError::Disconnected) => Acquired::Failed(anyhow::anyhow!(
            "D-Bus 仲裁线程在报告结果前退出（{BUS_NAME}）"
        )),
    }
}

/// 仲裁线程：先尝试成为主实例，失败则转交请求。
fn run_instance_thread(token: Option<String>, ready: SyncSender<Acquired>) {
    zbus::block_on(async move {
        match claim_or_forward(token).await {
            Acquired::Primary(guard, requests) => {
                if ready.send(Acquired::Primary(guard, requests)).is_err() {
                    return;
                }
                // 关键：保持 zbus 运行时存活，让连接的后台任务持续处理 D-Bus 调用。
                std::future::pending::<()>().await;
            }
            other => {
                let _ = ready.send(other);
            }
        }
    });
}

/// 先抢 name；已被占用则用同一条连接激活现有实例，必要时在旧实例退出后重抢 name。
async fn claim_or_forward(token: Option<String>) -> Acquired {
    // 一条连接同时承担「转发 Activate」和「抢占 name 成为主实例」两种角色。
    // 先导出接口；后续 request_name 成功时接口已经就绪，不会漏掉激活调用。
    let (sender, requests) = mpsc::unbounded_channel();
    let connection = match zbus::connection::Builder::session()
        .method_timeout(METHOD_TIMEOUT)
        .serve_at(OBJECT_PATH, ApplicationActivation { requests: sender })
        .build()
        .await
    {
        Ok(connection) => connection,
        Err(error) => return Acquired::Unavailable(anyhow::Error::new(error)),
    };

    match claim_name(&connection).await {
        Ok(()) => Acquired::Primary(InstanceGuard::new(connection), requests),
        Err(zbus::Error::NameTaken) => forward(connection, requests, token).await,
        // 无法判断 name 是否被占用时绝不能再起副本。
        Err(error) => Acquired::Failed(anyhow::Error::new(error)),
    }
}

/// 在当前连接上请求 well-known name；被占用时返回 `NameTaken`。
///
/// 必须显式使用 `DO_NOT_QUEUE`（不加 `ALLOW_REPLACEMENT` / `REPLACE_EXISTING`）：
/// zbus 的 `request_name` 默认带 `REPLACE_EXISTING`，而主实例默认又允许被替换，
/// 于是第二个进程会把正在运行的实例顶掉，自己变成主实例。
async fn claim_name(connection: &zbus::Connection) -> zbus::Result<()> {
    match connection
        .request_name_with_flags(BUS_NAME, RequestNameFlags::DO_NOT_QUEUE)
        .await?
    {
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => Ok(()),
        // `DO_NOT_QUEUE` 下被占用应只得到 `Exists`；其余回复一律按已占用处理。
        RequestNameReply::InQueue | RequestNameReply::Exists => Err(zbus::Error::NameTaken),
    }
}

/// 仅用于 live 测试：直接建连并导出接口。
#[cfg(test)]
async fn build_primary() -> zbus::Result<(zbus::Connection, UnboundedReceiver<ShowRequest>)> {
    let (sender, requests) = mpsc::unbounded_channel();
    let connection = zbus::connection::Builder::session()
        .serve_at(OBJECT_PATH, ApplicationActivation { requests: sender })
        .name(BUS_NAME)
        // 测试必须模拟真实主实例：name 不可被第二个连接替换。
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .build()
        .await?;
    Ok((connection, requests))
}

/// 第二实例：复用同一条连接调用 `Activate`；只有旧实例确实退出后才接手 name。
async fn forward(
    connection: zbus::Connection,
    requests: UnboundedReceiver<ShowRequest>,
    token: Option<String>,
) -> Acquired {
    let error = match activate(&connection, token.as_deref()).await {
        Ok(()) => return Acquired::Forwarded,
        Err(error) => error,
    };

    // 旧实例可能刚好在激活失败后退出。`claim_name` 只做非替换式申请，
    // 因此这里不可能从仍然存活的实例手里抢走 name。
    let deadline = Instant::now() + CLAIM_GRACE;
    loop {
        match claim_name(&connection).await {
            Ok(()) => return Acquired::Primary(InstanceGuard::new(connection), requests),
            Err(zbus::Error::NameTaken) if Instant::now() < deadline => {
                // 给正在退出的旧实例一点释放 name 的时间。
                std::thread::sleep(CLAIM_RETRY);
            }
            Err(zbus::Error::NameTaken) => {
                return Acquired::Failed(anyhow::anyhow!(
                    "{BUS_NAME} 已被占用但未接受激活请求: {error}"
                ));
            }
            Err(claim_error) => {
                return Acquired::Failed(anyhow::anyhow!(
                    "{BUS_NAME} 激活失败: {error}; 重新申请 name 失败: {claim_error}"
                ));
            }
        }
    }
}

/// 在共享连接上调用运行中实例的 `Activate`。
async fn activate(connection: &zbus::Connection, token: Option<&str>) -> anyhow::Result<()> {
    let proxy = zbus::Proxy::new(connection, BUS_NAME, OBJECT_PATH, APPLICATION_INTERFACE).await?;

    let mut platform_data: HashMap<String, zbus::OwnedVariant> = HashMap::new();
    if let Some(token) = token {
        platform_data.insert(
            ACTIVATION_TOKEN_KEY.to_string(),
            zbus::Variant::from(token).try_into_owned()?,
        );
    }

    proxy
        .call::<_, _, ()>("Activate", &(platform_data,))
        .await?;
    Ok(())
}

/// `org.freedesktop.Application` 的最小实现：两种入口都只负责显示主窗口。
struct ApplicationActivation {
    requests: mpsc::UnboundedSender<ShowRequest>,
}

#[zbus::interface(name = "org.freedesktop.Application")]
impl ApplicationActivation {
    async fn activate(
        &self,
        platform_data: HashMap<String, zbus::OwnedVariant>,
    ) -> zbus::fdo::Result<()> {
        self.request_show(platform_data).await
    }

    async fn open(
        &self,
        _uris: Vec<String>,
        platform_data: HashMap<String, zbus::OwnedVariant>,
    ) -> zbus::fdo::Result<()> {
        // 当前应用不打开文件；与 Activate 一样只负责显示主窗口。
        self.request_show(platform_data).await
    }
}

impl ApplicationActivation {
    /// 把显示请求交给 GPUI 任务，并等它确认窗口已显示才回应 D-Bus。
    async fn request_show(
        &self,
        platform_data: HashMap<String, zbus::OwnedVariant>,
    ) -> zbus::fdo::Result<()> {
        let token = token_from_platform_data(&platform_data);

        let (ack, shown) = tokio::sync::oneshot::channel();
        self.requests
            .send(ShowRequest { token, ack })
            .map_err(|_| zbus::fdo::Error::Failed("UI is not accepting requests".into()))?;
        shown
            .await
            .map_err(|_| zbus::fdo::Error::Failed("UI stopped before showing the window".into()))
    }
}

/// 从 platform data 读取 activation token；缺失、类型不符或空白都视为无 token。
fn token_from_platform_data(platform_data: &HashMap<String, zbus::OwnedVariant>) -> Option<String> {
    platform_data
        .get(ACTIVATION_TOKEN_KEY)
        .and_then(|value| String::try_from(value.clone()).ok())
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

fn activation_token() -> Option<String> {
    std::env::var("XDG_ACTIVATION_TOKEN")
        .ok()
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn platform_data(key: &str, value: &str) -> HashMap<String, zbus::OwnedVariant> {
        let mut data = HashMap::new();
        data.insert(
            key.to_string(),
            zbus::Variant::from(value)
                .try_into_owned()
                .expect("token value"),
        );
        data
    }

    #[test]
    #[ignore = "needs a live session bus and busctl"]
    fn live_acquire_release_name() {
        if std::process::Command::new("busctl")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipped: busctl not available");
            return;
        }
        let (guard, _requests) = match acquire() {
            Acquired::Primary(guard, requests) => (guard, requests),
            Acquired::Unavailable(error) => {
                eprintln!("skipped: no session bus: {error}");
                return;
            }
            Acquired::Forwarded => {
                eprintln!("skipped: {BUS_NAME} already owned by a running instance");
                return;
            }
            Acquired::Failed(error) => panic!("acquire failed: {error}"),
        };
        assert!(name_has_owner(), "{BUS_NAME} should be owned after acquire");

        guard.release();
        let deadline = Instant::now() + Duration::from_secs(3);
        while name_has_owner() {
            assert!(Instant::now() < deadline, "{BUS_NAME} should be released");
            std::thread::sleep(Duration::from_millis(50));
        }
        eprintln!("live acquire/release OK");
    }

    fn name_has_owner() -> bool {
        // 不能看 `busctl list`：service 文件存在时 name 会以 (activatable) 常驻。
        std::process::Command::new("busctl")
            .args([
                "--user",
                "call",
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
                "GetNameOwner",
                "s",
                BUS_NAME,
            ])
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    /// `release()` 是主动退出，不应被当成连接异常；真正的连接断开才应触发 watchdog。
    #[test]
    #[ignore = "needs a live session bus"]
    fn live_guard_distinguishes_release_from_connection_loss() {
        zbus::block_on(async {
            let connection = match zbus::connection::Builder::session().build().await {
                Ok(connection) => connection,
                Err(error) => {
                    eprintln!("skipped: no session bus: {error}");
                    return;
                }
            };
            let guard = InstanceGuard::new(connection.clone());
            assert!(!guard.is_closed());

            // 模拟 session bus 重启：底层 socket 被关闭。
            connection.close().await.ok();
            assert!(guard.is_closed(), "连接断开必须被检测到");

            // 主动退出后不再报告异常。
            guard.release();
            assert!(!guard.is_closed());
        });
    }

    /// 回归测试：第二个连接的申请必须得到 `NameTaken`，不能把主实例顶掉。
    #[test]
    #[ignore = "needs a live session bus"]
    fn live_second_claim_does_not_replace_primary() {
        zbus::block_on(async {
            let first = match zbus::connection::Builder::session().build().await {
                Ok(connection) => connection,
                Err(error) => {
                    eprintln!("skipped: no session bus: {error}");
                    return;
                }
            };
            match claim_name(&first).await {
                Ok(()) => {}
                Err(zbus::Error::NameTaken) => {
                    eprintln!("skipped: {BUS_NAME} already owned by a running instance");
                    return;
                }
                Err(error) => panic!("first claim failed: {error}"),
            }

            let second = zbus::connection::Builder::session()
                .build()
                .await
                .expect("second connection");
            assert!(
                matches!(claim_name(&second).await, Err(zbus::Error::NameTaken)),
                "第二个连接不得替换主实例"
            );

            drop(second);
            let _ = first.release_name(BUS_NAME).await;
        });
    }

    #[test]
    #[ignore = "needs a live session bus"]
    fn live_bus_serves_application_interface() {
        zbus::block_on(async {
            let (_connection, mut requests) = match build_primary().await {
                Ok(primary) => primary,
                Err(zbus::Error::NameTaken) => {
                    eprintln!("skipped: {BUS_NAME} is owned by a running instance");
                    return;
                }
                Err(error) => panic!("claim bus name: {error}"),
            };
            let client = zbus::Connection::session()
                .await
                .expect("client connection");

            let introspectable = zbus::Proxy::new(
                &client,
                BUS_NAME,
                OBJECT_PATH,
                "org.freedesktop.DBus.Introspectable",
            )
            .await
            .expect("introspect proxy");
            let xml: String = introspectable
                .call("Introspect", &())
                .await
                .expect("introspect");

            let call = async {
                let proxy = zbus::Proxy::new(&client, BUS_NAME, OBJECT_PATH, APPLICATION_INTERFACE)
                    .await
                    .expect("application proxy");
                let mut platform_data: HashMap<String, zbus::OwnedVariant> = HashMap::new();
                platform_data.insert(
                    ACTIVATION_TOKEN_KEY.to_string(),
                    zbus::Variant::from("live-token")
                        .try_into_owned()
                        .expect("token"),
                );
                let result: zbus::Result<()> = proxy.call("Activate", &(platform_data,)).await;
                result.expect("Activate returns after ack")
            };
            let serve = async {
                let request = requests.recv().await.expect("show request");
                assert_eq!(request.token.as_deref(), Some("live-token"));
                request.ack.send(()).expect("ack accepted");
            };
            futures::join!(call, serve);

            assert!(xml.contains("org.freedesktop.Application"), "{xml}");
            assert!(xml.contains("method name=\"Activate\""), "{xml}");
            assert!(xml.contains("method name=\"Open\""), "{xml}");
            eprintln!("live introspection OK");
        });
    }

    #[test]
    fn object_path_matches_bus_name() {
        assert_eq!(
            BUS_NAME.replace('-', "_").replace('.', "/"),
            OBJECT_PATH[1..]
        );
    }

    #[test]
    fn reads_activation_token_from_platform_data() {
        assert_eq!(
            token_from_platform_data(&platform_data(ACTIVATION_TOKEN_KEY, "token")),
            Some("token".into())
        );
        assert_eq!(
            token_from_platform_data(&platform_data(ACTIVATION_TOKEN_KEY, "  ")),
            None
        );
        assert_eq!(
            token_from_platform_data(&platform_data("other", "token")),
            None
        );
        assert_eq!(token_from_platform_data(&HashMap::new()), None);
    }
}
