use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use anyhow::{Context as _, ensure};
use gpui::{
    AppContext as _, Application, AsyncApp, EmptyView, GraphicalEnvironment, QuitMode,
    TitlebarOptions, WindowOptions, WindowingModes, WindowingRequest,
};
use x11rb::{
    connection::Connection as _,
    protocol::xproto::{AtomEnum, ConnectionExt as _},
};

use super::xvfb::Xvfb;
use crate::linux_platform;

#[test]
#[ignore = "requires Xvfb and a software GPU renderer"]
fn failed_x11_map_returns_an_error_and_allows_another_open() -> anyhow::Result<()> {
    let (_server, display) = Xvfb::start("800x600x24")?;
    let selector = format!(":{display}");
    let (observer, screen) = x11rb::connect(Some(&selector))?;
    let root = observer.setup().roots[screen].root;
    let result = Rc::new(RefCell::new(None));
    Application::with_platform(linux_platform(WindowingModes::all()))
        .with_windowing(WindowingRequest::Windowed(GraphicalEnvironment {
            x11_display: Some(selector.into()),
            ..Default::default()
        }))
        .with_quit_mode(QuitMode::Explicit)
        .run({
            let result = result.clone();
            move |cx| {
                cx.spawn(async move |cx| {
                    result.replace(Some(check_map_error(cx, observer, root).await));
                    cx.update(|cx| cx.quit());
                })
                .detach();
            }
        });
    result.take().context("X11 scenario did not complete")?
}

async fn check_map_error(
    cx: &mut AsyncApp,
    observer: impl x11rb::connection::Connection + 'static,
    root: u32,
) -> anyhow::Result<()> {
    const TITLE: &str = "GPUI map failure test";
    let queued = Cell::new(true);
    let open = cx.update(|app| {
        app.open_window_guarded::<EmptyView>(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some(TITLE.into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move || {
                if !queued.replace(false) {
                    let children = observer.query_tree(root).unwrap().reply().unwrap().children;
                    let new_window = children
                        .into_iter()
                        .find(|&window| {
                            observer
                                .get_property(
                                    false,
                                    window,
                                    AtomEnum::WM_NAME,
                                    AtomEnum::ANY,
                                    0,
                                    32,
                                )
                                .unwrap()
                                .reply()
                                .is_ok_and(|property| property.value == TITLE.as_bytes())
                        })
                        .expect("the native window exists before mapping");
                    observer
                        .destroy_window(new_window)
                        .unwrap()
                        .check()
                        .unwrap();
                }
                true
            },
            |_, _| panic!("a failed map must not build a view"),
        )
    });
    let error = open.await.expect_err("the server rejected MapWindow");
    ensure!(
        error.to_string().contains("X11 MapWindow failed"),
        "{error:#}"
    );
    ensure!(cx.update(|app| app.windows().is_empty()));

    cx.update(|app| {
        app.open_window_guarded(
            WindowOptions::default(),
            || true,
            |_, app| app.new(|_| EmptyView),
        )
    })
    .await?;
    ensure!(cx.update(|app| app.windows().len() == 1));
    Ok(())
}
