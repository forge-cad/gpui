use std::{sync::mpsc, thread, time::Duration};

use anyhow::Context as _;
use smol::{
    io::{AsyncBufReadExt as _, BufReader},
    process::{Child, Command, Stdio},
};

pub(super) struct Xvfb(Child);

impl Xvfb {
    pub(super) fn start(screen: &str) -> anyhow::Result<(Self, u16)> {
        let mut server = Self(
            Command::new("Xvfb")
                .args([
                    "-displayfd",
                    "1",
                    "-screen",
                    "0",
                    screen,
                    "-ac",
                    "-nolisten",
                    "tcp",
                    "-noreset",
                ])
                .stdout(Stdio::piped())
                .spawn()?,
        );
        let stdout = server.0.stdout.take().unwrap();
        let (ready, display) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let result = smol::block_on(async {
                let mut line = String::new();
                BufReader::new(stdout).read_line(&mut line).await?;
                line.trim()
                    .parse()
                    .context("Xvfb did not return a display number")
            });
            let _ = ready.send(result);
        });
        let display = display.recv_timeout(Duration::from_secs(10))??;
        Ok((server, display))
    }
}

impl Drop for Xvfb {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = smol::block_on(self.0.status());
    }
}
