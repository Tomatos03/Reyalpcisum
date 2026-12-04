//! 单实例：用 D-Bus well-known name 仲裁主实例，第二实例通过
//! `org.freedesktop.Application` 把「显示主窗口 + activation token」转交给主实例。
//!
//! Linux 桌面点击图标会直接 exec 新进程；若不拦截，托盘里的旧实例会与新实例
//! 同时运行、出现两个托盘和两份播放器。这里不自己维护锁文件或 socket：
//!
//! - 主实例请求 `BUS_NAME` 并在 `OBJECT_PATH` 导出 `org.freedesktop.Application`；
//! - name 被占用说明已有实例，调用它的 `Activate` 后退出；
//! - 方法只有在 GPUI 任务确认窗口已显示后才返回成功，发起方因此不会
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

/// 单实例仲裁用的 well-known bus name。
pub const BUS_NAME: &str = "io.github.Tomatos03.Reyalpcisum";
/// bus name 的点换斜杠、横线换下划线得到对象路径。
pub const OBJECT_PATH: &str = "/io/github/Tomatos03/Reyalpcisum";
const APPLICATION_INTERFACE: &str = "org.freedesktop.Application";
/// 桌面启动器放在 platform data 里的 Wayland activation token 键名。
const ACTIVATION_TOKEN_KEY: &str = "activation-token";

/// 等待仲裁线程报告结果的上限；超时说明 bus 异常，此时绝不能再起副本。
const READY_TIMEOUT: Duration = Duration::from_secs(5);
/// 第二实例转发 `Activate` 的总等待上限。
const FORWARD_TIMEOUT: Duration = Duration::from_secs(3);
/// 共享连接上的单次 D-Bus 调用超时（RequestName / Activate）。
const ACTIVATE_TIMEOUT: Duration = Duration::from_secs(1);
/// 主实例仍占用 name 但暂时拒绝激活时的重试间隔，避免空转。
const RETRY_DELAY: Duration = Duration::from_millis(50);

/// 第二次启动要转交给主实例的请求。
pub struct ShowRequest {
    /// 启动器给出的 Wayland activation token；缺失时退回普通激活请求。
    pub token: Option<String>,
    /// GPUI 任务调用 `show_main_window` 成功后发送；D-Bus 方法 await 它。
    pub ack: tokio::sync::oneshot::Sender<()>,
}

pub enum Acquired {
    /// 当前进程是主实例；`InstanceGuard` 必须活到进程退出以保持 bus name。
    Primary(InstanceGuard, UnboundedReceiver<ShowRequest>),
    /// 已把显示请求交给运行中的主实例，本进程应直接退出。
    Forwarded,
    /// name 被占用且激活失败；调用方必须退出，不能启动副本。
    Failed(anyhow::Error),
    /// session bus 不可用；按普通启动继续（单实例关闭）。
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
        .method_timeout(ACTIVATE_TIMEOUT)
        .serve_at(OBJECT_PATH, ApplicationActivation { requests: sender })
        .build()
        .await
    {
        Ok(connection) => connection,
        Err(error) => return Acquired::Unavailable(anyhow::Error::new(error)),
    };

    let claimed = claim_name(&connection).await;
    match claimed {
        Ok(()) => Acquired::Primary(InstanceGuard::new(connection), requests),
        Err(zbus::Error::NameTaken) => forward(connection, requests, token).await,
        Err(error) => Acquired::Unavailable(anyhow::Error::new(error)),
    }
}

/// 在当前连接上请求 well-known name；被占用时返回 `NameTaken`。
async fn claim_name(connection: &zbus::Connection) -> zbus::Result<()> {
    connection.request_name(BUS_NAME).await
}

/// 仅用于 live 测试：直接建连并导出接口。
#[cfg(test)]
async fn build_primary() -> zbus::Result<(zbus::Connection, UnboundedReceiver<ShowRequest>)> {
    let (sender, requests) = mpsc::unbounded_channel();
    let connection = zbus::connection::Builder::session()
        .serve_at(OBJECT_PATH, ApplicationActivation { requests: sender })
        .name(BUS_NAME)
        .build()
        .await?;
    Ok((connection, requests))
}

/// 第二实例：复用同一条连接调用 `Activate`；失败时在同一连接上重试抢 name。
async fn forward(
    connection: zbus::Connection,
    requests: UnboundedReceiver<ShowRequest>,
    token: Option<String>,
) -> Acquired {
    let deadline = Instant::now() + FORWARD_TIMEOUT;
    let mut last_error = anyhow::anyhow!("no response");
    loop {
        match activate(&connection, token.as_deref()).await {
            Ok(()) => return Acquired::Forwarded,
            Err(error) => last_error = error,
        }
        if Instant::now() >= deadline {
            break;
        }

        // 旧实例可能正在退出：name 已释放，直接在同一连接上抢回 name。
        let claimed = claim_name(&connection).await;
        match claimed {
            Ok(()) => return Acquired::Primary(InstanceGuard::new(connection), requests),
            Err(zbus::Error::NameTaken) => {}
            Err(error) => return Acquired::Unavailable(anyhow::Error::new(error)),
        }

        // 主实例仍在但暂时拒绝激活时退避；该线程尚未开始服务调用，阻塞它没有副作用。
        std::thread::sleep(RETRY_DELAY);
        if Instant::now() >= deadline {
            break;
        }
    }

    Acquired::Failed(anyhow::anyhow!(
        "{BUS_NAME} 已被占用但未接受激活请求: {last_error}"
    ))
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
