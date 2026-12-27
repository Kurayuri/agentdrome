//! Detached cleanup work. The caller closes admission synchronously, then
//! drains this batch outside graph locks before publishing a successor.
use agentdrome_contracts::{Fault, Outcome};
use futures_util::FutureExt;
use std::{
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    time::Duration,
};
use tokio::{
    runtime::Handle,
    task::JoinHandle,
    time::{Instant, timeout_at},
};

const GRACE: Duration = Duration::from_secs(10);
type Job = Pin<Box<dyn Future<Output = Outcome<()>> + Send>>;
type Callback = Box<dyn FnOnce() -> Outcome<()> + Send>;

pub(super) enum Release {
    Sync(Callback),
    Task(Handle, JoinHandle<Outcome<()>>),
    Async(Handle, Box<dyn FnOnce() -> Job + Send>),
}

fn failed() -> Fault {
    Fault::new(
        "cleanup_failed",
        "One or more service resources failed to close",
    )
}

fn sync(release: Callback) -> bool {
    matches!(catch_unwind(AssertUnwindSafe(release)), Ok(Ok(())))
}

impl Release {
    fn runtime(&self) -> Option<Handle> {
        match self {
            Self::Sync(_) => None,
            Self::Task(runtime, _) | Self::Async(runtime, _) => Some(runtime.clone()),
        }
    }

    async fn close(self, by: Instant) -> bool {
        match self {
            Self::Sync(release) => sync(release),
            Self::Task(_, task) => match timeout_at(by, task).await {
                Ok(Ok(Ok(()))) => true,
                Ok(Err(e)) => e.is_cancelled(),
                _ => false,
            },
            Self::Async(_, release) => {
                let work = async move { timeout_at(by, release()).await };
                matches!(AssertUnwindSafe(work).catch_unwind().await, Ok(Ok(Ok(()))))
            }
        }
    }
}

/// Even a runtime shutting down may drop a cleanup job before its first poll.
/// Its remaining synchronous handles still have to close exactly once.
#[derive(Default)]
struct Batch(Vec<Release>);

impl Batch {
    fn sync_remaining(&mut self) -> Outcome<()> {
        let mut success = true;
        while let Some(action) = self.0.pop() {
            if let Release::Sync(callback) = action {
                success &= sync(callback);
            }
        }
        success.then_some(()).ok_or_else(failed)
    }

    async fn drain(mut self, by: Instant) -> Outcome<()> {
        let mut success = true;
        while let Some(action) = self.0.pop() {
            // Attempt every remaining release after an error or timeout.
            success &= action.close(by).await;
        }
        success.then_some(()).ok_or_else(failed)
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        let _ = self.sync_remaining();
    }
}

#[derive(Default)]
#[must_use = "finish the cleanup outside graph locks before restarting a service"]
pub struct Cleanup(Batch);

impl Cleanup {
    pub(crate) fn is_empty(&self) -> bool {
        let Batch(actions) = &self.0;
        actions.is_empty()
    }

    pub(super) fn new(releases: Vec<Release>) -> Self {
        // Abort first so a pending release cannot let another task keep
        // producing events. Join in reverse owner order when draining.
        for action in releases.iter().rev() {
            if let Release::Task(_, task) = action {
                task.abort();
            }
        }
        Self(Batch(releases))
    }

    fn start(&mut self, grace: Duration) -> Outcome<Option<JoinHandle<Outcome<()>>>> {
        let mut batch = std::mem::take(&mut self.0);
        let Some(handle) = batch.0.iter().find_map(Release::runtime) else {
            batch.sync_remaining()?;
            return Ok(None);
        };
        // One finite job per retired batch. If the waiter is cancelled this
        // task continues cleanup in order, without spawning a periodic worker.
        let handle = Handle::try_current().unwrap_or(handle);
        Ok(Some(handle.spawn(batch.drain(Instant::now() + grace))))
    }

    pub async fn finish(mut self) -> Outcome<()> {
        match self.start(GRACE)? {
            Some(job) => job.await.map_err(|_| failed())?,
            None => Ok(()),
        }
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        // Explicit finish is required for a verified asynchronous shutdown.
        // A dropped batch still stops work and attempts every cleanup.
        let _ = self.start(GRACE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::pending;
    use tokio::sync::oneshot;

    fn signal() -> (Release, oneshot::Receiver<()>) {
        let (done, observer) = oneshot::channel();
        (
            Release::Sync(Box::new(move || {
                let _ = done.send(());
                Ok(())
            })),
            observer,
        )
    }

    #[tokio::test]
    async fn one_hung_disposer_does_not_skip_earlier_releases() {
        let (last, completed) = signal();
        let stuck = Release::Async(Handle::current(), Box::new(|| Box::pin(pending())));
        let mut cleanup = Cleanup::new(vec![last, stuck]);
        let drain = cleanup.start(Duration::from_millis(20)).unwrap().unwrap();
        let fault = tokio::time::timeout(Duration::from_secs(1), drain)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(fault.code, "cleanup_failed");
        completed.await.unwrap();
    }

    #[tokio::test]
    async fn task_failure_and_async_panic_still_release_the_other_handles() {
        let (last, completed) = signal();
        let task = tokio::spawn(async { Err(Fault::new("private", "secret")) });
        while !task.is_finished() {
            tokio::task::yield_now().await;
        }
        let job = Release::Task(Handle::current(), task);
        let panic = Release::Async(
            Handle::current(),
            Box::new(|| Box::pin(async { panic!("release failed") })),
        );
        let error = Cleanup::new(vec![last, panic, job])
            .finish()
            .await
            .unwrap_err();
        assert_eq!(error.code, "cleanup_failed");
        assert!(!error.message.contains("secret"));
        completed.await.unwrap();
    }

    #[tokio::test]
    async fn unawaited_batches_still_release_their_handles() {
        let (last, completed) = signal();
        let (done, async_completed) = oneshot::channel();
        let first = Release::Async(
            Handle::current(),
            Box::new(move || {
                Box::pin(async move {
                    let _ = done.send(());
                    Ok(())
                })
            }),
        );
        drop(Cleanup::new(vec![last, first]));
        tokio::time::timeout(Duration::from_secs(1), async {
            async_completed.await.unwrap();
            completed.await.unwrap();
        })
        .await
        .unwrap();
    }
}
