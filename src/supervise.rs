//! Keep the trading loop alive: a panic in one cycle costs one cycle, not the
//! container.
//!
//! `restart: always` is not a supervisor. When the cycle task panicked on
//! 2026-11-24 the process exited 101 and Docker brought the whole engine back
//! from zero — and before that, `main` had already killed it a second time by
//! polling the finished `JoinHandle` again. A panic is a bug in one cycle; the
//! guard, the book and the venue are elsewhere. Restart the cycle, log the
//! panic, keep the board up.

use std::future::Future;
use std::time::Duration;

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Wait before the first restart. Long enough that a panic loop does not spin
/// the CPU or hammer the venue, short enough that a guard is not left
/// unenforced for a meaningful slice of a tick.
const RESTART_MIN: Duration = Duration::from_secs(1);
/// Ceiling on the pause between restarts.
const RESTART_MAX: Duration = Duration::from_secs(60);
/// A run that lasted this long counts as healthy and resets the backoff, so a
/// panic after hours of trading restarts promptly instead of inheriting the
/// pause from a burst that happened at boot.
const HEALTHY_AFTER: Duration = Duration::from_secs(60);

/// The pause schedule, exposed so the tests do not have to sleep for minutes.
#[derive(Clone, Copy, Debug)]
pub struct Backoff {
    pub min: Duration,
    pub max: Duration,
    pub healthy_after: Duration,
}

impl Default for Backoff {
    fn default() -> Self {
        Self {
            min: RESTART_MIN,
            max: RESTART_MAX,
            healthy_after: HEALTHY_AFTER,
        }
    }
}

/// A detached task that is cancelled when its owner goes away.
///
/// `tokio::spawn` is not structured: a child outlives a parent that panics.
/// Without this, the exit guard spawned inside `run` survives the panicked
/// cycle, and the restarted cycle spawns a second one — two writers on the
/// same book, each willing to send a close.
pub struct AbortOnDrop<T>(pub JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl<T> std::ops::Deref for AbortOnDrop<T> {
    type Target = JoinHandle<T>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> std::ops::DerefMut for AbortOnDrop<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Run `run` until `shutdown` is cancelled, restarting it after a panic.
///
/// `run` returning on its own is treated as a restart too: the loop only
/// returns when its exit guard died, and an engine that cannot enforce a stop
/// must not be left flat-footed. It restarts the guard with the loop.
pub async fn supervise<F, Fut>(shutdown: CancellationToken, run: F)
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    supervise_with(shutdown, Backoff::default(), run).await;
}

/// `supervise` with the pause schedule injected.
pub async fn supervise_with<F, Fut>(shutdown: CancellationToken, backoff: Backoff, mut run: F)
where
    F: FnMut() -> Fut + Send + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let mut pause = backoff.min.max(Duration::from_millis(1));
    loop {
        if shutdown.is_cancelled() {
            return;
        }
        let started = tokio::time::Instant::now();
        let mut attempt = tokio::spawn(run());
        let interrupted = tokio::select! {
            () = shutdown.cancelled() => true,
            result = &mut attempt => {
                match result {
                    Ok(()) => {
                        if shutdown.is_cancelled() {
                            return;
                        }
                        tracing::error!("the agent loop returned by itself; restarting it");
                    }
                    Err(err) if err.is_panic() => {
                        let payload = err.into_panic();
                        let message = payload
                            .downcast_ref::<&str>()
                            .copied()
                            .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
                            .unwrap_or("non-string panic payload");
                        tracing::error!(
                            panic = %message,
                            "the agent loop panicked; restarting it"
                        );
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "the agent loop task failed; restarting it");
                    }
                }
                false
            },
        };
        if interrupted {
            // The cycle holds the ledger and may be mid-order: abort it rather
            // than wait for a model call to time out.
            attempt.abort();
            return;
        }
        if started.elapsed() >= backoff.healthy_after {
            pause = backoff.min.max(Duration::from_millis(1));
        }
        tokio::select! {
            () = tokio::time::sleep(pause) => {}
            () = shutdown.cancelled() => return,
        }
        pause = (pause * 2).min(backoff.max);
    }
}

#[cfg(test)]
mod tests {
    use super::{AbortOnDrop, Backoff, supervise_with};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio_util::sync::CancellationToken;

    fn fast() -> Backoff {
        Backoff {
            min: Duration::from_millis(10),
            max: Duration::from_millis(40),
            healthy_after: Duration::from_secs(30),
        }
    }

    #[tokio::test]
    async fn a_panicking_run_is_restarted_and_the_supervisor_survives() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let shutdown = CancellationToken::new();
        let counter = attempts.clone();
        let stop = shutdown.clone();
        let task = tokio::spawn(supervise_with(shutdown.clone(), fast(), move || {
            let counter = counter.clone();
            let stop = stop.clone();
            async move {
                let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
                assert!(n >= 3, "cycle {n} blew up");
                stop.cancel();
            }
        }));
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("the supervisor returns once the last run cancels it")
            .expect("the supervisor task itself does not panic");
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            3,
            "the panicking cycle is retried, not fatal"
        );
    }

    #[tokio::test]
    async fn shutdown_interrupts_a_running_cycle_without_a_restart() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let shutdown = CancellationToken::new();
        let counter = attempts.clone();
        let task = tokio::spawn(supervise_with(shutdown.clone(), fast(), move || {
            let counter = counter.clone();
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                std::future::pending::<()>().await;
            }
        }));
        // Let the first attempt start, then shut down.
        tokio::time::sleep(Duration::from_millis(20)).await;
        shutdown.cancel();
        tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("shutdown is not blocked by the pending cycle")
            .expect("the supervisor task itself does not panic");
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_pause_grows_between_restarts() {
        let stamps = Arc::new(std::sync::Mutex::new(Vec::new()));
        let shutdown = CancellationToken::new();
        let seen = stamps.clone();
        let stop = shutdown.clone();
        let task = tokio::spawn(supervise_with(shutdown.clone(), fast(), move || {
            let seen = seen.clone();
            let stop = stop.clone();
            async move {
                let n = seen.lock().unwrap().len();
                seen.lock().unwrap().push(tokio::time::Instant::now());
                if n >= 2 {
                    stop.cancel();
                    return;
                }
                panic!("attempt {}", n + 1);
            }
        }));
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("the supervisor returns")
            .expect("the supervisor task itself does not panic");
        let stamps = stamps.lock().unwrap();
        assert_eq!(stamps.len(), 3, "three attempts were made");
        let first = stamps[1] - stamps[0];
        let second = stamps[2] - stamps[1];
        assert!(
            first >= Duration::from_millis(10),
            "the first pause honours the floor: {first:?}"
        );
        assert!(
            second >= Duration::from_millis(20),
            "the pause doubles: {second:?}"
        );
    }

    #[tokio::test]
    async fn abort_on_drop_stops_the_child() {
        let ticks = Arc::new(AtomicUsize::new(0));
        let counter = ticks.clone();
        let handle = AbortOnDrop(tokio::spawn(async move {
            loop {
                counter.fetch_add(1, Ordering::SeqCst);
                tokio::task::yield_now().await;
            }
        }));
        tokio::task::yield_now().await;
        drop(handle);
        tokio::task::yield_now().await;
        let stopped = ticks.load(Ordering::SeqCst);
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert_eq!(
            ticks.load(Ordering::SeqCst),
            stopped,
            "the child stops once its owner drops the handle"
        );
        assert!(stopped > 0, "the child ran before it was aborted");
    }
}
