//! Only identity-protected routers mount these endpoints. An unsupervised
//! process can stop, but cannot promise that a replacement will start.
mod updates;
use crate::{
    db::Database,
    diagnostics::{
        VERSION,
        releases::{Package, Source},
    },
    notifications::events::{self, EventKind, Scope},
};
use axum::{Extension, extract::RawQuery, http::StatusCode};
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::Path,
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
use updates::Launcher;
pub use updates::{ReleaseInstallation, Upgrade};

const RESTART: u8 = 1;
const ACK: u8 = 2;
// A delayed ACK may race the worker's timeout. Require explicit confirmation
// so a subsequent, ordinary shutdown cannot accidentally trigger a restart.
const COMMIT: u8 = 3;
const READY: u8 = 4;
const ACK_TIMEOUT: Duration = Duration::from_secs(3);
const TRIAL_TIMEOUT: Duration = Duration::from_secs(180);

/// The supervisor holds the installation lock across worker generations.
/// Never overlap two database owners or retry a failed ordinary start.
pub fn supervise() -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let managed = Launcher::supervisor(&exe)?;
    let launcher = managed.as_ref().map(|(launcher, _)| launcher);
    loop {
        let trial = launcher.map(Launcher::trial).transpose()?.unwrap_or(false);
        let (mut control, child) = UnixStream::pair()?;
        let mut command = if let Some(launcher) = launcher {
            let binary = match launcher.worker_path(trial) {
                Ok((binary, _)) => binary,
                Err(_) if trial => {
                    launcher.recover()?;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let mut command = Command::new(binary);
            command
                .arg(if trial { "--trial" } else { "--supervised" })
                .arg(&launcher.app);
            command
        } else {
            let mut command = Command::new(&exe);
            command.arg("--supervised");
            command
        };
        command.stdin(Stdio::from(OwnedFd::from(child)));
        let result = command.spawn();
        drop(command);
        let mut worker = match result {
            Ok(worker) => worker,
            Err(_) if trial => {
                launcher.unwrap().recover()?;
                continue;
            }
            Err(e) => return Err(e),
        };
        let mut action = [0];
        if let Some(launcher) = launcher.filter(|_| trial) {
            control.set_read_timeout(Some(TRIAL_TIMEOUT))?;
            if control.read_exact(&mut action).is_err() || action[0] != READY {
                // A timed-out candidate must be gone before touching its WAL.
                let _ = worker.kill();
                worker.wait()?;
                launcher.recover()?;
                continue;
            }
            control.set_read_timeout(None)?;
            // A lost ACK after this point cannot roll back a committed worker.
            launcher.commit()?;
            control.write_all(&[ACK])?;
        }
        let restart = control.read_exact(&mut action).is_ok()
            && action[0] == RESTART
            && control.write_all(&[ACK]).is_ok()
            && control.read_exact(&mut action).is_ok()
            && action[0] == COMMIT;
        if !worker.wait()?.success() {
            if let Some(launcher) = launcher {
                launcher.recover()?;
            }
            return Err(io::Error::other("worker exited unsuccessfully"));
        }
        if !restart {
            return Ok(());
        }
    }
}

enum Action {
    Stop,
    Restart,
    Install(Package),
}
type Request = (Action, oneshot::Sender<StatusCode>);
#[derive(Clone)]
pub struct Control {
    tx: mpsc::Sender<Request>,
    supervised: Arc<AtomicBool>,
    launcher: Option<Arc<Launcher>>,
    trial: bool,
}

impl Control {
    pub(crate) fn launcher(&self) -> Option<Arc<Launcher>> {
        self.launcher
            .clone()
            .filter(|_| self.supervised.load(Ordering::Relaxed) && !self.tx.is_closed())
    }

    pub(crate) async fn check_target(&self, db: &Database, source: Arc<Source>) -> io::Result<()> {
        let launcher = self.launcher().ok_or(io::ErrorKind::Unsupported)?;
        crate::backup::upgrade::check_separation(db, &launcher.app).await?;
        tokio::task::spawn_blocking(move || launcher.available(&source).map_err(io::Error::other))
            .await?
    }

    pub(crate) async fn install(&self, package: Package) -> StatusCode {
        self.submit(Action::Install(package)).await
    }

    async fn submit(&self, action: Action) -> StatusCode {
        let (reply, rx) = oneshot::channel();
        if self.tx.try_send((action, reply)).is_err() {
            return StatusCode::CONFLICT;
        }
        rx.await.unwrap_or(StatusCode::CONFLICT)
    }

    pub fn trial(&self) -> bool {
        self.trial
    }

    /// Exercise the actual layered router without accepting connections. The
    /// outbox can only become visible after the durable install decision.
    pub async fn ready(
        &self,
        db: &Database,
        app: &axum::Router,
        bound: std::net::SocketAddr,
        host: &crate::host::HostConfig,
    ) -> Result<(), crate::db::Error> {
        use axum::{
            body::{Body, to_bytes},
            extract::ConnectInfo,
            http::Request,
        };
        use tower_service::Service;
        if !self.trial {
            return Ok(());
        }
        let launcher = self.launcher().ok_or("missing trial supervisor")?;
        let previous = tokio::task::spawn_blocking(move || launcher.previous()).await??;
        for uri in ["/api/v1/auth/status", "/"] {
            let mut request = Request::get(format!("{}{uri}", host.url_base()))
                .header("host", host.local_authority(bound));
            let mut peer = bound;
            if let Some(proxy) = host.trial_proxy() {
                peer.set_ip(proxy);
                request = request
                    .header("x-forwarded-for", "192.0.2.1")
                    .header("x-forwarded-proto", "https");
            }
            let request = request.extension(ConnectInfo(peer)).body(Body::empty())?;
            let response = app.clone().call(request).await?;
            if !response.status().is_success() {
                return Err("trial route unavailable".into());
            }
            let body = to_bytes(response.into_body(), 2 * 1024 * 1024).await?;
            let ready = if uri == "/" {
                std::str::from_utf8(&body)?.contains("hrrdarr-auth")
            } else {
                serde_json::from_slice::<serde_json::Value>(&body)?["configured"] == true
            };
            if !ready {
                return Err("trial response invalid".into());
            }
        }
        let c = db.connect().await?;
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await?;
        events::emit(
            &tx,
            EventKind::ApplicationUpdate,
            Scope::System,
            None,
            &serde_json::json!({"previous_version":previous,"new_version":VERSION,
                "message":format!("Updated hrrdarr from {previous} to {VERSION}.")}),
        )
        .await?;
        tx.commit().await?;
        let mut socket = supervisor_socket()?;
        tokio::time::timeout(TRIAL_TIMEOUT, async {
            socket.write_u8(READY).await?;
            if socket.read_u8().await? != ACK {
                return Err(io::Error::other("trial not committed"));
            }
            Ok(())
        })
        .await??;
        Ok(())
    }
}

pub(crate) async fn restart_available(control: Option<Extension<Control>>) -> axum::Json<bool> {
    axum::Json(
        control
            .is_some_and(|Extension(c)| !c.tx.is_closed() && c.supervised.load(Ordering::Relaxed)),
    )
}

fn supervisor_socket() -> io::Result<tokio::net::UnixStream> {
    let socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    socket.peer_addr()?;
    socket.set_nonblocking(true)?;
    tokio::net::UnixStream::from_std(socket)
}

/// SIGTERM or SIGINT, as `systemctl stop` and Ctrl-C send them. The first one starts the same stop
/// as the API, so that the write-ahead log is folded into the database. A second one ends at once.
fn terminated() -> io::Result<mpsc::Receiver<()>> {
    use tokio::signal::unix::{SignalKind, signal};
    const FORCED: i32 = 130;
    let mut term = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let (tx, rx) = mpsc::channel(1);
    tokio::spawn(async move {
        for forced in [false, true] {
            tokio::select! {
                _ = term.recv() => {},
                _ = interrupt.recv() => {},
            }
            if forced {
                std::process::exit(FORCED);
            }
            let _ = tx.send(()).await;
        }
    });
    Ok(rx)
}

pub fn channel(
    args: &[OsString],
    loopback: bool,
) -> io::Result<(Control, impl Future<Output = Option<Upgrade>> + use<>)> {
    let trial = args.first().is_some_and(|arg| arg == "--trial");
    let supervised = trial || args.first().is_some_and(|arg| arg == "--supervised");
    let mut parent = supervised.then(supervisor_socket).transpose()?;
    let launcher = match args {
        [_, app] if supervised => {
            let launcher = Launcher::worker(Path::new(app), trial)?;
            if trial && !loopback {
                return Err(io::ErrorKind::Unsupported.into());
            }
            loopback.then(|| Arc::new(launcher))
        }
        [_] if supervised && !trial => None,
        _ if supervised => return Err(io::ErrorKind::InvalidInput.into()),
        _ => {
            Launcher::check_standalone()?;
            None
        }
    };
    let (tx, mut rx) = mpsc::channel::<Request>(1);
    let supervised = Arc::new(AtomicBool::new(supervised));
    let control = Control {
        tx,
        supervised: supervised.clone(),
        launcher: launcher.clone(),
        trial,
    };
    let mut terminated = terminated()?;
    Ok((control, async move {
        loop {
            let next = match &mut parent {
                Some(socket) => tokio::select! {
                    request=rx.recv()=>request,
                    _=terminated.recv()=>{println!("event=stop_signal");return None;},
                    _=socket.read_u8()=>{eprintln!("event=supervisor_disconnected");return None;},
                },
                None => tokio::select! {
                    request=rx.recv()=>request,
                    _=terminated.recv()=>{println!("event=stop_signal");return None;},
                },
            };
            let (action, reply) = next?;
            let restart = !matches!(action, Action::Stop);
            let mut plan = None;
            if restart {
                let Some(socket) = &mut parent else {
                    let _ = reply.send(StatusCode::SERVICE_UNAVAILABLE);
                    continue;
                };
                if let Action::Install(package) = action {
                    let Some(app) = launcher.clone() else {
                        let _ = reply.send(StatusCode::CONFLICT);
                        continue;
                    };
                    match tokio::task::spawn_blocking(move || app.begin(package)).await {
                        Ok(Ok(p)) => plan = Some(p),
                        _ => {
                            let _ = reply.send(StatusCode::SERVICE_UNAVAILABLE);
                            continue;
                        }
                    }
                }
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
            return plan;
        }
    }))
}

async fn submit(
    control: Option<Extension<Control>>,
    query: RawQuery,
    action: Action,
) -> StatusCode {
    if query.0.is_some_and(|q| !q.is_empty()) {
        return StatusCode::BAD_REQUEST;
    }
    let Some(Extension(control)) = control else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    control.submit(action).await
}
pub(crate) async fn restart(
    control: Option<Extension<Control>>,
    query: RawQuery,
) -> (StatusCode, axum::Json<bool>) {
    let status = submit(control, query, Action::Restart).await;
    (status, axum::Json(status.is_success()))
}
pub(crate) async fn shutdown(
    control: Option<Extension<Control>>,
    query: RawQuery,
) -> (StatusCode, axum::Json<bool>) {
    let status = submit(control, query, Action::Stop).await;
    (status, axum::Json(status.is_success()))
}
