use std::{
    io,
    os::unix::net::{SocketAddr, UnixListener, UnixStream},
    path::PathBuf,
};

use futures::io::AsyncReadExt as _;
use smol::{Async, Task, future::race, io::copy};

/// Only the listener belongs to this task. Accepted streams survive listener replacement.
pub(super) fn relay_abstract_socket(
    address: &SocketAddr,
    destination: PathBuf,
) -> io::Result<Task<()>> {
    let listener = Async::new(UnixListener::bind_addr(address)?)?;
    Ok(smol::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let destination = destination.clone();
            smol::spawn(async move {
                let Ok(server) = Async::<UnixStream>::connect(destination).await else {
                    return;
                };
                let (mut client_in, mut client_out) = client.split();
                let (mut server_in, mut server_out) = server.split();
                let _ = race(
                    copy(&mut client_in, &mut server_out),
                    copy(&mut server_in, &mut client_out),
                )
                .await;
            })
            .detach();
        }
    }))
}
