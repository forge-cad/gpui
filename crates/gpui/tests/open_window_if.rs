use std::{cell::Cell, rc::Rc};

use gpui::{Empty, TestAppContext, WindowOptions};

#[gpui::test]
async fn open_window_if_skips_a_request_canceled_after_queueing(cx: &mut TestAppContext) {
    let live = Rc::new(Cell::new(true));
    let request = cx.update(|cx| {
        let live = live.clone();
        cx.open_window_if::<Empty>(
            WindowOptions::default(),
            move || live.get(),
            |_, _| panic!("a canceled open must not construct its root view"),
        )
    });
    live.set(false);
    assert_eq!(
        request.await.unwrap_err().to_string(),
        "window creation was canceled"
    );
    assert!(cx.windows().is_empty());
}
