use futures::{FutureExt as _, channel::oneshot, future::Shared};

/// A backend event that can be observed even if it arrives before the first waiter.
pub(super) struct InitialDisplay {
    complete: Option<oneshot::Sender<()>>,
    ready: Shared<oneshot::Receiver<()>>,
}

impl InitialDisplay {
    pub(super) fn new() -> Self {
        let (complete, ready) = oneshot::channel();
        Self {
            complete: Some(complete),
            ready: ready.shared(),
        }
    }

    pub(super) fn complete(&mut self) {
        if let Some(complete) = self.complete.take() {
            let _ = complete.send(());
        }
    }

    pub(super) fn cancel(&mut self) {
        drop(self.complete.take());
    }

    pub(super) fn wait(&self) -> impl Future<Output = anyhow::Result<()>> + use<> {
        let ready = self.ready.clone();
        async move {
            ready
                .await
                .map_err(|_| anyhow::anyhow!("window closed before its initial display"))
        }
    }
}

#[cfg(test)]
mod tests {
    use futures::FutureExt as _;

    use super::InitialDisplay;

    #[test]
    fn initial_display_completes_current_and_late_waiters() {
        let mut display = InitialDisplay::new();
        let mut waiting = Box::pin(display.wait());
        assert!(waiting.as_mut().now_or_never().is_none());
        display.complete();
        assert!(waiting.now_or_never().unwrap().is_ok());
        assert!(display.wait().now_or_never().unwrap().is_ok());
    }

    #[test]
    fn closing_before_initial_display_cancels_waiters() {
        let mut display = InitialDisplay::new();
        let waiting = display.wait();
        display.cancel();
        assert!(waiting.now_or_never().unwrap().is_err());
    }
}
