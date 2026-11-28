//! GPUI 工作线程里执行 tokio/ reqwest future 时所需的运行时上下文。

use std::future::Future;
use std::sync::OnceLock;

use futures::future::poll_fn;
use tokio::runtime::Handle;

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
}
