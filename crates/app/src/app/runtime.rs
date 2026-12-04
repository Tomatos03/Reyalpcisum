//! GPUI 工作线程里执行 tokio/ reqwest future 时所需的运行时上下文。

use std::future::Future;
use std::sync::OnceLock;

use futures::future::poll_fn;
use tokio::runtime::Handle;
use tokio::task::AbortHandle;

static HANDLE: OnceLock<Handle> = OnceLock::new();

pub fn install(handle: Handle) {
    let _ = HANDLE.set(handle);
}

pub fn handle() -> Handle {
    HANDLE.get().expect("tokio runtime 尚未安装").clone()
}

/// 每次 poll 都进入 tokio runtime，避免 GPUI 工作线程缺少 IO driver。
pub async fn scope<F: Future>(future: F) -> F::Output {
    let handle = handle();
    let mut future = Box::pin(future);
    poll_fn(move |cx| {
        let _guard = handle.enter();
        future.as_mut().poll(cx)
    })
    .await
}

/// 在等待方被提前丢弃时 abort 对应的 worker 任务。
struct AbortOnDrop(Option<AbortHandle>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

/// 把网络请求、JSON 解析与 DTO 转换放到 tokio worker 上执行。
///
/// `runtime::scope` 只负责让 future 处于 tokio 上下文中，poll 仍发生在 GPUI
/// 前台（主）线程；`offload` 则把整个 future 搬进 tokio worker，结果再通过
/// `JoinHandle` 送回前台。等待方被丢弃（例如页面切换取消 `Task`）时会同步
/// abort worker，保持与直接 await 相同的取消语义。
///
/// 返回 `None` 表示 worker 被取消或 panic。
pub async fn offload<T, F>(future: F) -> Option<T>
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    let task = handle().spawn(future);
    // 正常完成后 drop 守卫时 abort 是空操作；提前取消时才会真正生效。
    let _abort = AbortOnDrop(Some(task.abort_handle()));
    task.await.ok()
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;
    use std::time::Duration;

    use super::*;

    static TEST_RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("test tokio runtime")
    });

    #[test]
    fn scope_provides_runtime_on_plain_thread() {
        install(TEST_RUNTIME.handle().clone());
        std::thread::spawn(|| {
            futures::executor::block_on(scope(async {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }));
        })
        .join()
        .expect("plain thread should not panic");
    }

    #[test]
    fn offload_returns_result_from_worker_thread() {
        install(TEST_RUNTIME.handle().clone());
        let caller = std::thread::current().id();
        let worker =
            futures::executor::block_on(offload(async move { std::thread::current().id() }))
                .expect("worker should finish");
        assert_ne!(worker, caller);
    }
}
