use std::rc::Rc;

use super::initial_window_event::InitialWindowEvent;

#[derive(Default)]
pub(super) struct InitialPresentation {
    pub(super) guard: Option<Rc<dyn Fn() -> bool>>,
    pub(super) configured: InitialWindowEvent,
    pub(super) first_frame: InitialWindowEvent,
}

impl InitialPresentation {
    pub(super) fn configure(&mut self) -> bool {
        if self.can_present() {
            self.configured.finish(Ok(()));
            true
        } else {
            false
        }
    }

    pub(super) fn can_present(&mut self) -> bool {
        if self.is_canceled() {
            return false;
        }
        if self.guard.as_ref().is_none_or(|guard| guard()) {
            return true;
        }
        self.guard = None;
        let canceled = Err("window mapping was canceled");
        self.configured.finish(canceled);
        self.first_frame.finish(canceled);
        false
    }

    pub(super) fn is_canceled(&self) -> bool {
        self.first_frame.has_failed()
    }

    pub(super) fn draw(&mut self, draw: impl FnOnce(&mut dyn FnMut() -> bool) -> bool) -> bool {
        let submitted = draw(&mut || self.can_present());
        if submitted {
            self.guard = None;
            self.first_frame.finish(Ok(()));
        }
        submitted
    }

    pub(super) fn close(&mut self) {
        self.guard = None;
        self.configured
            .finish(Err("window closed before its initial configure"));
        self.first_frame
            .finish(Err("window closed before submitting its first frame"));
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use futures::poll;
    use gpui::TestAppContext;

    use super::InitialPresentation;

    #[gpui::test]
    async fn first_frame_wait_stays_pending_until_submission(cx: &mut TestAppContext) {
        let mut initial = InitialPresentation::default();
        let mut first_frame = initial.first_frame.wait(cx.foreground_executor());
        let configured = initial.configured.wait(cx.foreground_executor());
        assert!(initial.configure());
        configured.await.unwrap();

        for _ in 0..2 {
            assert!(!initial.draw(|_| false));
            cx.run_until_parked();
            assert!(poll!(&mut first_frame).is_pending());
        }

        assert!(initial.draw(|can_present| can_present()));
        first_frame.await.unwrap();
        initial
            .first_frame
            .wait(cx.foreground_executor())
            .await
            .unwrap();
    }

    #[gpui::test]
    async fn expiry_after_configure_still_rejects_the_first_frame(cx: &mut TestAppContext) {
        let live = Rc::new(Cell::new(true));
        let mut initial = InitialPresentation {
            guard: Some({
                let live = live.clone();
                Rc::new(move || live.get())
            }),
            ..Default::default()
        };
        assert!(initial.configure());
        assert!(!initial.draw(|_| false));
        let first_frame = initial.first_frame.wait(cx.foreground_executor());

        assert!(!initial.draw(|can_present| {
            // Texture acquisition and rendering can outlast the launch.
            live.set(false);
            can_present()
        }));
        assert!(initial.is_canceled());
        assert!(!initial.can_present());
        assert_eq!(
            first_frame.await.unwrap_err().to_string(),
            "window mapping was canceled"
        );
    }

    #[gpui::test]
    async fn closing_a_configured_window_fails_its_first_frame_wait(cx: &mut TestAppContext) {
        let mut initial = InitialPresentation::default();
        assert!(initial.configure());
        let first_frame = initial.first_frame.wait(cx.foreground_executor());
        initial.close();
        assert_eq!(
            first_frame.await.unwrap_err().to_string(),
            "window closed before submitting its first frame"
        );
        initial
            .configured
            .wait(cx.foreground_executor())
            .await
            .unwrap();
    }
}
