use std::rc::Rc;

use futures::channel::oneshot;
use gpui::{ForegroundExecutor, Task};

#[derive(Default)]
pub(super) struct InitialConfigure {
    pub(super) guard: Option<Rc<dyn Fn() -> bool>>,
    result: Option<Result<(), &'static str>>,
    waiters: Vec<oneshot::Sender<Result<(), &'static str>>>,
}

impl InitialConfigure {
    pub(super) fn wait(&mut self, executor: &ForegroundExecutor) -> Task<anyhow::Result<()>> {
        if let Some(result) = self.result {
            return Task::ready(result.map_err(anyhow::Error::msg));
        }
        let (completion, configured) = oneshot::channel();
        self.waiters.retain(|waiter| !waiter.is_canceled());
        self.waiters.push(completion);
        executor.spawn(async move { configured.await?.map_err(anyhow::Error::msg) })
    }

    pub(super) fn allow_first_frame(&mut self) -> bool {
        if let Some(result) = self.result {
            return result.is_ok();
        }
        let allowed = self.guard.take().is_none_or(|guard| guard());
        self.finish(allowed.then_some(()).ok_or("window mapping was canceled"));
        allowed
    }

    pub(super) fn close(&mut self) {
        if self.result.is_none() {
            self.guard = None;
            self.finish(Err("window closed before its initial configure"));
        }
    }

    fn finish(&mut self, result: Result<(), &'static str>) {
        self.result = Some(result);
        for waiter in self.waiters.drain(..) {
            let _ = waiter.send(result);
        }
    }
}
