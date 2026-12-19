use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::LazyLock;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Shared bounded Tokio runtime (replaces Python's thread-per-task model).
static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    Builder::new_multi_thread()
        .worker_threads(4)
        .thread_name("polyphony-rt")
        .enable_all()
        .build()
        .expect("Failed to create Tokio runtime")
});

static USER_PRIORITY_COUNT: AtomicUsize = AtomicUsize::new(0);
static USER_PRIORITY_NOTIFY: LazyLock<Notify> = LazyLock::new(Notify::new);

pub fn runtime() -> &'static Runtime {
    &RUNTIME
}

pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    RUNTIME.spawn(future)
}

pub fn spawn_blocking<F, R>(f: F) -> JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    RUNTIME.spawn_blocking(f)
}

/// RAII guard that pauses background work (prefetch, cache, sync) while a user action runs.
pub struct UserPriorityGuard;

impl UserPriorityGuard {
    pub fn acquire() -> Self {
        USER_PRIORITY_COUNT.fetch_add(1, Ordering::AcqRel);
        Self
    }
}

impl Drop for UserPriorityGuard {
    fn drop(&mut self) {
        let prev = USER_PRIORITY_COUNT.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            USER_PRIORITY_NOTIFY.notify_waiters();
        }
    }
}

pub fn is_user_priority_active() -> bool {
    USER_PRIORITY_COUNT.load(Ordering::Acquire) > 0
}

/// Waits asynchronously until no user-priority operation is active, or until canceled.
/// Returns `false` if canceled while waiting.
pub async fn wait_if_user_priority(cancel: &CancellationToken) -> bool {
    loop {
        if cancel.is_cancelled() {
            return false;
        }
        if USER_PRIORITY_COUNT.load(Ordering::Acquire) == 0 {
            return true;
        }
        let notified = USER_PRIORITY_NOTIFY.notified();
        // Double-check after registering waiter to avoid lost wakeups.
        if USER_PRIORITY_COUNT.load(Ordering::Acquire) == 0 {
            return true;
        }
        tokio::select! {
            _ = cancel.cancelled() => return false,
            _ = notified => {}
        }
    }
}
