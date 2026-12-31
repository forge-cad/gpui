use anyhow::Context as _;
use futures::channel::oneshot;
use gpui::{GraphicalEnvironment, Platform as _, X11SocketOpener};

use crate::linux::PreparedX11Connection;

use super::LinuxPlatform;

#[derive(Default)]
pub(super) enum X11Startup {
    #[default]
    Process,
    SocketOpener(X11SocketOpener),
    Preparing(oneshot::Receiver<anyhow::Result<Box<PreparedX11Connection>>>),
    Prepared(anyhow::Result<Box<PreparedX11Connection>>),
}

impl X11Startup {
    /// Returns whether the switch can continue. The worker wakes the loop when setup is ready.
    pub(super) fn ready_to_attach(
        &mut self,
        platform: &LinuxPlatform,
        environment: &GraphicalEnvironment,
    ) -> bool {
        match self {
            Self::SocketOpener(opener)
                if environment
                    .x11_authority_file
                    .as_ref()
                    .map_or(environment.x11_authority_hostname.is_some(), |path| {
                        !path.as_os_str().is_empty()
                    })
                    && !platform.connection.borrow().has_windows() =>
            {
                // Resolve the authority only after choosing a transport. An automatic selector
                // can fall back to TCP, which uses libxcb's existing authority lookup.
                let environment = environment.clone();
                let opener = opener.clone();
                let signal = platform.common.borrow().signal.clone();
                let (sender, receiver) = oneshot::channel();
                platform
                    .background_executor()
                    .spawn(async move {
                        let result = PreparedX11Connection::connect(&environment, Some(opener));
                        sender.send(result.map(Box::new)).ok();
                        signal.wakeup();
                    })
                    .detach();
                *self = Self::Preparing(receiver);
                false
            }
            Self::Preparing(receiver) => {
                let result = match receiver.try_recv() {
                    Ok(None) => return false,
                    Ok(Some(result)) => result,
                    Err(error) => Err(error).context("X11 connection setup was canceled"),
                };
                *self = Self::Prepared(result);
                true
            }
            _ => true,
        }
    }

    pub(super) fn connect(
        self,
        environment: &GraphicalEnvironment,
    ) -> anyhow::Result<PreparedX11Connection> {
        match self {
            Self::Process => PreparedX11Connection::connect(environment, None),
            Self::SocketOpener(opener) => PreparedX11Connection::connect(environment, Some(opener)),
            Self::Prepared(result) => result.map(|connection| *connection),
            Self::Preparing(_) => unreachable!("X11 setup is still pending"),
        }
    }
}
