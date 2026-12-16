//! Only identity-protected routers mount these endpoints. An unsupervised
//! process can stop, but cannot promise that a replacement will start.
use axum::{Extension, extract::RawQuery, http::StatusCode};
use std::{
    io::{self, Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{mpsc, oneshot},
};

const RESTART: u8 = 1;
const ACK: u8 = 2;
// A delayed ACK may race the worker's timeout. Require explicit confirmation
// so a subsequent, ordinary shutdown cannot accidentally trigger a restart.
const COMMIT: u8 = 3;
const ACK_TIMEOUT: Duration = Duration::from_secs(3);

/// The supervisor owns the other end of the worker's private stdin socket.
/// Never respawn a failed process, or overlap two database owners.
pub fn supervise() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    loop {
        let (mut control, child) = UnixStream::pair()?;
        let mut worker = Command::new(&exe)
            .arg("--supervised")
            .stdin(Stdio::from(OwnedFd::from(child)))
            .spawn()?;
        let mut action = [0];
        let restart = control.read_exact(&mut action).is_ok()
            && action[0] == RESTART
            && control.write_all(&[ACK]).is_ok()
            && control.read_exact(&mut action).is_ok()
            && action[0] == COMMIT;
        if !worker.wait()?.success() {
            return Err(io::Error::other("worker exited unsuccessfully"));
        }
        if !restart {
            return Ok(());
        }
    }
}

type Request = (bool, oneshot::Sender<StatusCode>);
#[derive(Clone)]
pub struct Control {
    tx: mpsc::Sender<Request>,
    supervised: Arc<AtomicBool>,
}

pub(crate) async fn restart_available(control: Option<Extension<Control>>) -> axum::Json<bool> {
    axum::Json(
        control
            .is_some_and(|Extension(c)| !c.tx.is_closed() && c.supervised.load(Ordering::Relaxed)),
    )
}

pub fn channel(supervised: bool) -> io::Result<(Control, impl Future<Output = ()>)> {
    let mut parent = if supervised {
        let socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
        socket.peer_addr()?;
        socket.set_nonblocking(true)?;
        Some(tokio::net::UnixStream::from_std(socket)?)
    } else {
        None
    };
    let (tx, mut rx) = mpsc::channel::<Request>(1);
    let supervised = Arc::new(AtomicBool::new(supervised));
    let control = Control {
        tx,
        supervised: supervised.clone(),
    };
    Ok((control, async move {
        loop {
            let next = match &mut parent {
                Some(socket) => tokio::select! {
                    request=rx.recv()=>request,
                    _=socket.read_u8()=>{eprintln!("event=supervisor_disconnected");return;},
                },
                None => rx.recv().await,
            };
            let Some((restart, reply)) = next else { return };
            if restart {
                let Some(socket) = &mut parent else {
                    let _ = reply.send(StatusCode::SERVICE_UNAVAILABLE);
                    continue;
                };
                let ack = tokio::time::timeout(ACK_TIMEOUT, async {
                    socket.write_u8(RESTART).await?;
                    if socket.read_u8().await? != ACK {
                        return Err(io::Error::other("unexpected supervisor acknowledgement"));
                    }
                    socket.write_u8(COMMIT).await
                })
                .await;
                if !matches!(ack, Ok(Ok(()))) {
                    supervised.store(false, Ordering::Relaxed);
                    let _ = reply.send(StatusCode::SERVICE_UNAVAILABLE);
                    eprintln!("event=supervisor_ack_failed");
                    parent = None;
                    continue;
                }
            }
            let _ = reply.send(StatusCode::OK);
            println!("event=graceful_stop restart={restart}");
            return;
        }
    }))
}

async fn submit(control: Option<Extension<Control>>, query: RawQuery, restart: bool) -> StatusCode {
    if query.0.is_some_and(|q| !q.is_empty()) {
        return StatusCode::BAD_REQUEST;
    }
    let Some(Extension(Control { tx, .. })) = control else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    let (reply, rx) = oneshot::channel();
    if tx.try_send((restart, reply)).is_err() {
        return StatusCode::CONFLICT;
    }
    rx.await.unwrap_or(StatusCode::CONFLICT)
}
pub(crate) async fn restart(
    control: Option<Extension<Control>>,
    query: RawQuery,
) -> (StatusCode, axum::Json<bool>) {
    let status = submit(control, query, true).await;
    (status, axum::Json(status.is_success()))
}
pub(crate) async fn shutdown(
    control: Option<Extension<Control>>,
    query: RawQuery,
) -> (StatusCode, axum::Json<bool>) {
    let status = submit(control, query, false).await;
    (status, axum::Json(status.is_success()))
}
