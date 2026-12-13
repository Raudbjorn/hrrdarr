//! Transport for remote libSQL databases (Hrana over HTTP) on the current rustls stack.
//!
//! libsql's own `tls` feature pins hyper-rustls 0.25, which pulls the legacy rustls 0.22 /
//! rustls-webpki 0.102 stack (docs/security-advisories.md). That feature is disabled; libsql's
//! hyper 0.14 client instead dials through this connector. It mirrors what the feature provided:
//! `http` URLs use plain TCP, `https` URLs (libsql maps `libsql://` and scheme-less URLs to
//! `https://`) use TLS with platform certificate verification, and every other scheme is refused.
//! Unlike the previous connector, TCP connection and TLS handshake are time-bounded.
use hyper::client::connect::{Connected, Connection, HttpConnector};
use rustls::pki_types::ServerName;
use std::{
    future::Future,
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tower_service::Service;

/// Bounds DNS resolution plus TCP connection establishment.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Bounds the TLS handshake after the TCP connection exists.
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Connector handed to `libsql::Builder::new_remote(..).connector(..)`.
#[derive(Clone)]
pub struct RemoteConnector {
    http: HttpConnector,
    tls: TlsConnector,
}

impl RemoteConnector {
    /// Production configuration: the operating system's certificate verifier (the same verifier
    /// reqwest uses for provider traffic), with the aws-lc-rs crypto provider.
    pub fn platform() -> Result<Self, rustls::Error> {
        use rustls_platform_verifier::BuilderVerifierExt;
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_platform_verifier()?
        .with_no_client_auth();
        Ok(Self::with_tls_config(Arc::new(config)))
    }

    /// Uses the supplied client configuration for `https` URLs (for example a private root).
    /// The configuration's verifier is used as-is; this type never disables verification.
    pub fn with_tls_config(config: Arc<rustls::ClientConfig>) -> Self {
        let mut http = HttpConnector::new();
        // `https` URLs reach this TCP connector too; TLS is layered on top below.
        http.enforce_http(false);
        http.set_nodelay(true);
        http.set_connect_timeout(Some(CONNECT_TIMEOUT));
        Self {
            http,
            tls: TlsConnector::from(config),
        }
    }
}

fn io_error(kind: io::ErrorKind, message: &'static str) -> BoxError {
    Box::new(io::Error::new(kind, message))
}

/// TLS server name from the URI host, without IPv6 brackets.
fn server_name(uri: &hyper::Uri) -> Result<ServerName<'static>, BoxError> {
    let host = uri.host().ok_or_else(|| {
        io_error(
            io::ErrorKind::InvalidInput,
            "remote database URL has no host",
        )
    })?;
    let host = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .unwrap_or(host);
    ServerName::try_from(host.to_owned()).map_err(|_| {
        io_error(
            io::ErrorKind::InvalidInput,
            "remote database host is not a valid TLS server name",
        )
    })
}

impl Service<hyper::Uri> for RemoteConnector {
    type Response = RemoteStream;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<RemoteStream, BoxError>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        self.http.poll_ready(cx).map_err(Into::into)
    }

    fn call(&mut self, uri: hyper::Uri) -> Self::Future {
        let tls = match uri.scheme_str() {
            Some("http") => None,
            Some("https") => match server_name(&uri) {
                Ok(name) => Some((self.tls.clone(), name)),
                Err(error) => return Box::pin(async move { Err(error) }),
            },
            Some(_) => {
                return Box::pin(async {
                    Err(io_error(
                        io::ErrorKind::InvalidInput,
                        "unsupported remote database URL scheme",
                    ))
                });
            }
            None => {
                return Box::pin(async {
                    Err(io_error(
                        io::ErrorKind::InvalidInput,
                        "remote database URL has no scheme",
                    ))
                });
            }
        };
        let connecting = self.http.call(uri);
        Box::pin(async move {
            let tcp = connecting.await?;
            let Some((connector, name)) = tls else {
                return Ok(RemoteStream::Plain(tcp));
            };
            let stream = tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, connector.connect(name, tcp))
                .await
                .map_err(|_| {
                    io_error(
                        io::ErrorKind::TimedOut,
                        "remote database TLS handshake timed out",
                    )
                })??;
            Ok(RemoteStream::Tls(Box::new(stream)))
        })
    }
}

/// A plain or TLS connection to the remote database endpoint.
pub enum RemoteStream {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl RemoteStream {
    /// Whether this connection is protected by TLS.
    pub fn is_tls(&self) -> bool {
        matches!(self, Self::Tls(_))
    }
}

impl Connection for RemoteStream {
    fn connected(&self) -> Connected {
        match self {
            Self::Plain(stream) => stream.connected(),
            Self::Tls(stream) => stream.get_ref().0.connected(),
        }
    }
}

impl AsyncRead for RemoteStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for RemoteStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_write(cx, buf),
        }
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write_vectored(cx, bufs),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_write_vectored(cx, bufs),
        }
    }

    fn is_write_vectored(&self) -> bool {
        match self {
            Self::Plain(stream) => stream.is_write_vectored(),
            Self::Tls(stream) => stream.is_write_vectored(),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tls(stream) => Pin::new(stream.as_mut()).poll_shutdown(cx),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn refuses_unknown_schemes_and_scheme_less_references_before_dialing() {
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(rustls::RootCertStore::empty())
        .with_no_client_auth();
        let mut connector = RemoteConnector::with_tls_config(Arc::new(config));
        // `http::Uri` cannot hold a scheme without an authority, so "no host" is only reachable
        // as a relative reference, which also has no scheme.
        for uri in [
            "ws://127.0.0.1:9/",
            "file://localhost/tmp/db",
            "/relative/path",
        ] {
            let uri: hyper::Uri = uri.parse().unwrap();
            let error = match connector.call(uri).await {
                Ok(_) => panic!("unsupported URL accepted"),
                Err(error) => error,
            };
            let error = error.downcast_ref::<io::Error>().unwrap();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        }
    }

    #[test]
    fn server_names_strip_ipv6_brackets_and_reject_invalid_hosts() {
        let name = server_name(&"https://[::1]:8080/".parse().unwrap()).unwrap();
        assert_eq!(name.to_str(), "::1");
        let name = server_name(&"https://db.example.org/".parse().unwrap()).unwrap();
        assert_eq!(name.to_str(), "db.example.org");
        assert!(server_name(&"https://a..b/".parse().unwrap()).is_err());
    }

    #[test]
    fn platform_configuration_builds() {
        assert!(RemoteConnector::platform().is_ok());
    }
}
