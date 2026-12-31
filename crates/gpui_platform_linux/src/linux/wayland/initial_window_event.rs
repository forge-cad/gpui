use futures::channel::oneshot;
use gpui::{ForegroundExecutor, Task};

#[derive(Default)]
pub(super) struct InitialWindowEvent {
    result: Option<Result<(), &'static str>>,
    waiters: Vec<oneshot::Sender<Result<(), &'static str>>>,
}

impl InitialWindowEvent {
    pub(super) fn wait(&mut self, executor: &ForegroundExecutor) -> Task<anyhow::Result<()>> {
        if let Some(result) = self.result {
            return Task::ready(result.map_err(anyhow::Error::msg));
        }
        let (completion, event) = oneshot::channel();
        self.waiters.retain(|waiter| !waiter.is_canceled());
        self.waiters.push(completion);
        executor.spawn(async move { event.await?.map_err(anyhow::Error::msg) })
    }

    pub(super) fn has_failed(&self) -> bool {
        self.result.is_some_and(|result| result.is_err())
    }

    pub(super) fn finish(&mut self, result: Result<(), &'static str>) {
        if self.result.is_none() {
            self.result = Some(result);
            for waiter in self.waiters.drain(..) {
                let _ = waiter.send(result);
            }
        }
    }
}
