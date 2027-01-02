//! Optional native TLS termination using the repository's single rustls stack.
use axum::serve::Listener;
use rustls::{
    ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use std::{
    future::Future,
    io::{self, Read},
    net::SocketAddr,
    path::Path,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

const MAX_PATH_BYTES: usize = 4096;
const MAX_CERT_BYTES: u64 = 256 * 1024;
const MAX_KEY_BYTES: u64 = 64 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const INVALID: &str = "invalid_tls_configuration";

#[derive(Clone)]
pub struct TlsConfig {
    server: Arc<ServerConfig>,
}

impl std::fmt::Debug for TlsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TlsConfig(configured)")
    }
}

impl TlsConfig {
    pub(super) fn from_env() -> Result<Option<Self>, &'static str> {
        let cert = super::environment_value("HRRDARR_TLS_CERT_PATH")?;
        let key = super::environment_value("HRRDARR_TLS_KEY_PATH")?;
        let mode = super::environment_value("HRRDARR_TLS")?;
        match (cert, key, mode.as_deref()) {
            (None, None, Some("native")) => Err(INVALID),
            (None, None, _) => Ok(None),
            (Some(_), None, _) | (None, Some(_), _) => Err(INVALID),
            (Some(_), Some(_), Some("proxy" | "off")) => Err(INVALID),
            (Some(cert), Some(key), None | Some("native")) => {
                Self::from_pem_files(Path::new(&cert), Path::new(&key)).map(Some)
            }
            (Some(_), Some(_), Some(_)) => Err(INVALID),
        }
    }

    pub fn from_pem_files(cert_path: &Path, key_path: &Path) -> Result<Self, &'static str> {
        validate_path(cert_path)?;
        validate_path(key_path)?;
        let cert_pem = read_bounded(cert_path, MAX_CERT_BYTES)?;
        let key_pem = read_bounded(key_path, MAX_KEY_BYTES)?;
        Self::from_pem_bytes(&cert_pem, &key_pem)
    }

    pub fn from_pem_bytes(cert_pem: &[u8], key_pem: &[u8]) -> Result<Self, &'static str> {
        let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(cert_pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| INVALID)?;
        if certs.is_empty() {
            return Err(INVALID);
        }
        let key = PrivateKeyDer::from_pem_slice(key_pem).map_err(|_| INVALID)?;
        let mut config = ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|_| INVALID)?
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|_| INVALID)?;
        // Axum is configured for HTTP/1.1 (plus WebSocket upgrades); keep ALPN aligned.
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Self {
            server: Arc::new(config),
        })
    }

    pub fn acceptor(&self) -> TlsAcceptor {
        TlsAcceptor::from(self.server.clone())
    }
}

fn validate_path(path: &Path) -> Result<(), &'static str> {
    let Some(raw) = path.to_str() else {
        return Err(INVALID);
    };
    if raw.is_empty() || raw.len() > MAX_PATH_BYTES || raw.bytes().any(|b| b.is_ascii_control()) {
        return Err(INVALID);
    }
    Ok(())
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, &'static str> {
    // Symlinks are allowed because certificate managers (e.g. Let's Encrypt, Kubernetes secrets)
    // publish active files via symlinks; require the resolved target to be a bounded regular file.
    let file = std::fs::File::open(path).map_err(|_| INVALID)?;
    let meta = file.metadata().map_err(|_| INVALID)?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > limit {
        return Err(INVALID);
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INVALID)?;
    if bytes.is_empty() || bytes.len() as u64 > limit {
        return Err(INVALID);
    }
    Ok(bytes)
}

type AcceptFuture = Pin<Box<dyn Future<Output = io::Result<TlsStream<TcpStream>>> + Send>>;

enum StreamState {
    Handshaking(AcceptFuture),
    Streaming(Box<TlsStream<TcpStream>>),
    Closed,
}

/// Performs the TLS handshake inside the per-connection task so a slow peer never blocks accept().
pub struct TlsIo {
    state: StreamState,
}

impl TlsIo {
    fn new(stream: TcpStream, acceptor: TlsAcceptor) -> Self {
        let future = Box::pin(async move {
            match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await {
                Ok(result) => result,
                Err(_) => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "TLS handshake timed out",
                )),
            }
        });
        Self {
            state: StreamState::Handshaking(future),
        }
    }

    fn poll_ready_stream(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<&mut TlsStream<TcpStream>>> {
        if let StreamState::Handshaking(future) = &mut self.state {
            match future.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Ok(stream)) => {
                    self.state = StreamState::Streaming(Box::new(stream));
                }
                Poll::Ready(Err(err)) => {
                    self.state = StreamState::Closed;
                    return Poll::Ready(Err(err));
                }
            }
        }
        match &mut self.state {
            StreamState::Streaming(stream) => Poll::Ready(Ok(stream)),
            StreamState::Closed => Poll::Ready(Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "TLS stream closed",
            ))),
            StreamState::Handshaking(_) => unreachable!(),
        }
    }
}

impl AsyncRead for TlsIo {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let stream = ready!(self.poll_ready_stream(cx))?;
        Pin::new(stream).poll_read(cx, buf)
    }
}

impl AsyncWrite for TlsIo {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let stream = ready!(self.poll_ready_stream(cx))?;
        Pin::new(stream).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let stream = ready!(self.poll_ready_stream(cx))?;
        Pin::new(stream).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        match &self.state {
            StreamState::Streaming(stream) => stream.is_write_vectored(),
            _ => false,
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.state {
            StreamState::Streaming(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
            StreamState::Handshaking(_) => {
                let stream = ready!(self.poll_ready_stream(cx))?;
                Pin::new(stream).poll_flush(cx)
            }
            StreamState::Closed => Poll::Ready(Ok(())),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.state {
            StreamState::Streaming(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
            StreamState::Handshaking(_) | StreamState::Closed => {
                self.state = StreamState::Closed;
                Poll::Ready(Ok(()))
            }
        }
    }
}

pub struct TlsListener {
    tcp: TcpListener,
    acceptor: TlsAcceptor,
}

impl TlsListener {
    pub fn new(tcp: TcpListener, acceptor: TlsAcceptor) -> Self {
        Self { tcp, acceptor }
    }

    pub fn into_serve_listener(self) -> axum::serve::TapIo<Self, fn(&mut TlsIo)> {
        use axum::serve::ListenerExt as _;
        self.tap_io(|_| {})
    }
}

impl Listener for TlsListener {
    type Io = TlsIo;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        let (stream, addr) = <TcpListener as Listener>::accept(&mut self.tcp).await;
        let _ = stream.set_nodelay(true);
        (TlsIo::new(stream, self.acceptor.clone()), addr)
    }

    fn local_addr(&self) -> io::Result<Self::Addr> {
        self.tcp.local_addr()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};

    fn pem(label: &str, der: &[u8]) -> Vec<u8> {
        let body = STANDARD.encode(der);
        let mut out = format!("-----BEGIN {label}-----\n");
        for chunk in body.as_bytes().chunks(64) {
            out.push_str(std::str::from_utf8(chunk).unwrap());
            out.push('\n');
        }
        out.push_str(&format!("-----END {label}-----\n"));
        out.into_bytes()
    }

    #[test]
    fn valid_pem_builds_and_invalid_inputs_are_rejected() {
        let cert = pem(
            "CERTIFICATE",
            include_bytes!("../../tests/fixtures/remote-tls/leaf.cert.der"),
        );
        let key = pem(
            "PRIVATE KEY",
            include_bytes!("../../tests/fixtures/remote-tls/leaf.key.der"),
        );
        let ca = pem(
            "CERTIFICATE",
            include_bytes!("../../tests/fixtures/remote-tls/ca.cert.der"),
        );
        assert!(TlsConfig::from_pem_bytes(&cert, &key).is_ok());
        // Full chain (leaf + CA) is accepted.
        let mut chain = cert.clone();
        chain.extend_from_slice(&ca);
        assert!(TlsConfig::from_pem_bytes(&chain, &key).is_ok());
        // Mismatched certificate and key, empty inputs, and garbage are rejected.
        assert!(TlsConfig::from_pem_bytes(&ca, &key).is_err());
        assert!(TlsConfig::from_pem_bytes(b"", &key).is_err());
        assert!(TlsConfig::from_pem_bytes(&cert, b"").is_err());
        assert!(TlsConfig::from_pem_bytes(b"not-pem", &key).is_err());
        assert!(TlsConfig::from_pem_bytes(&cert, b"not-pem").is_err());
    }
}
