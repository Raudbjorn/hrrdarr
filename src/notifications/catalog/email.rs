//! One SMTP envelope per notification delivery. TLS is mandatory, including
//! for relays that offer unauthenticated delivery. No partial RCPT acceptance.
use super::{
    BOTH, Build, Config, EventKind, Field, Implementation, ImplementationKind, Message,
    SettingValue, clip,
};
use crate::notifications::{dispatcher::DeliveryError, transport::ip_denied};
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Tokio1Executor,
    message::Mailbox,
    transport::smtp::{
        authentication::Credentials,
        client::{Tls, TlsParameters},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::IpAddr,
    time::Duration,
};

const MAX_RECIPIENTS: usize = 32;
const MAX_QUOTED_ADDRESS_BYTES: usize = 64;
const MAX_BODY_BYTES: usize = 32 * 1024;
const DEADLINE: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_SENDS: usize = 4;
static SENDS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(MAX_SENDS);

pub(super) fn implementation() -> Implementation {
    Implementation {
        name: "email",
        label: "Email (SMTP)",
        description: "Send through a certificate-verified SMTP server. Separate addresses with commas; each is user@example.com or Name <user@example.com>. Test sends an email to every configured recipient.",
        kind: ImplementationKind::Message,
        domains: BOTH,
        fields: || {
            vec![
            Field::text("server","SMTP hostname or IP").required(),
            Field::number("port","Port",1,65535).default_int(587),
            Field::select("encryption","Encryption","starttls",&["starttls","tls"]).help("STARTTLS is required on submission ports. Choose tls for implicit TLS, normally port 465."),
            Field::text("username","Username"),
            Field::secret("password","Password").help("Set with username. Re-enter when changing the server, port, TLS mode or username."),
            Field::text("from","From").required(),
            Field::text("to","To").required(),
            Field::text("cc","Cc"),
            Field::text("bcc","Bcc"),
        ]
        },
        build: Build::Email,
    }
}

fn address(label: &str, raw: &str) -> Result<Mailbox, String> {
    raw.parse().map_err(|_| {
        let shown = clip(raw, MAX_QUOTED_ADDRESS_BYTES);
        let more = if shown.len() < raw.len() { "…" } else { "" };
        format!("{label}: \"{shown}{more}\" is not an email address")
    })
}
/// Splits on commas, except inside a quoted display name such as "Doe, Jane".
fn entries(raw: &str) -> impl Iterator<Item = &str> {
    let (mut quoted, mut escaped) = (false, false);
    raw.split(move |ch| {
        if std::mem::take(&mut escaped) {
            return false;
        }
        match ch {
            '\\' => escaped = quoted,
            '"' => quoted = !quoted,
            ',' => return !quoted,
            _ => {}
        }
        false
    })
    .map(str::trim)
}
fn compose(c: &Config<'_>, title: &str, text: &str) -> Result<lettre::Message, String> {
    let mut mail = lettre::Message::builder()
        .from(address("From", c.text("from"))?)
        .subject(clip(title, 256));
    let mut seen = BTreeSet::new();
    for (field, label) in [("to", "To"), ("cc", "Cc"), ("bcc", "Bcc")] {
        let Some(raw) = c.opt(field) else {
            if field == "to" {
                return Err("Missing SMTP recipient".into());
            }
            continue;
        };
        for entry in entries(raw) {
            let mailbox = address(label, entry)?;
            // The address alone identifies a recipient, whatever name it carries.
            if !seen.insert(mailbox.email.to_string().to_ascii_lowercase())
                || seen.len() > MAX_RECIPIENTS
            {
                return Err("Provide up to 32 distinct SMTP recipients".into());
            }
            mail = match field {
                "to" => mail.to(mailbox),
                "cc" => mail.cc(mailbox),
                _ => mail.bcc(mailbox),
            };
        }
    }
    mail.body(clip(text, MAX_BODY_BYTES))
        .map_err(|_| "Invalid SMTP message".into())
}

pub(crate) fn validate(
    settings: &BTreeMap<String, SettingValue>,
    has_password: bool,
) -> Result<(), String> {
    let secrets = BTreeMap::new();
    let config = Config {
        settings,
        secrets: &secrets,
    };
    let server = config.text("server");
    if let Ok(ip) = server.parse::<IpAddr>() {
        if ip_denied(ip) {
            return Err("SMTP address is denied".into());
        }
    } else if server.len() > 253
        || server.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
        })
    {
        return Err("Invalid SMTP server name".into());
    }
    if has_password != config.opt("username").is_some() {
        return Err("Set SMTP username and password together".into());
    }
    compose(&config, "Test", "Test")?;
    Ok(())
}

fn failure(code: &'static str, retryable: bool) -> DeliveryError {
    DeliveryError {
        code,
        retryable,
        retry_after: None,
    }
}
pub(crate) async fn send(c: &Config<'_>, m: &Message) -> Result<bool, DeliveryError> {
    if m.kind == EventKind::Rename {
        return Ok(false);
    }
    let params =
        TlsParameters::new(c.text("server").to_owned()).map_err(|_| failure("smtp_tls", false))?;
    tokio::time::timeout(DEADLINE, send_inner(c, m, params))
        .await
        .map_err(|_| failure("smtp_timeout", true))?
}

async fn send_inner(
    c: &Config<'_>,
    m: &Message,
    params: TlsParameters,
) -> Result<bool, DeliveryError> {
    let invalid = || failure("smtp_configuration", false);
    let _permit = SENDS
        .acquire()
        .await
        .map_err(|_| failure("smtp_busy", true))?;
    let mail = compose(c, &m.title, &m.text).map_err(|_| invalid())?;
    let port = c
        .int("port")
        .and_then(|n| u16::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or_else(invalid)?;
    let server = c.text("server");
    // Dial only a policy-approved address. Retain the original hostname
    // for certificate verification, with no second DNS lookup by lettre.
    let ip = tokio::net::lookup_host((server, port))
        .await
        .map_err(|_| failure("smtp_dns", true))?
        .map(|address| address.ip())
        .find(|ip| !ip_denied(*ip))
        .ok_or_else(|| failure("host_denied", false))?;

    let tls = match c.text("encryption") {
        "starttls" => Tls::Required(params),
        "tls" => Tls::Wrapper(params),
        _ => return Err(invalid()),
    };
    let mut client = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(ip.to_string())
        .port(port)
        .tls(tls)
        .timeout(Some(IO_TIMEOUT))
        .allow_partial_recipients(false);
    match (c.opt("username"), c.opt("password")) {
        (Some(name), Some(password)) => {
            client = client.credentials(Credentials::new(name.to_owned(), password.to_owned()))
        }
        (None, None) => {}
        _ => return Err(invalid()),
    }
    client
        .build::<Tokio1Executor>()
        .send(mail)
        .await
        .map_err(|error| {
            if error.is_permanent() {
                failure("smtp_rejected", false)
            } else if error.is_tls() {
                failure("smtp_tls", false)
            } else if error.is_timeout() {
                failure("smtp_timeout", true)
            } else {
                failure("smtp_unavailable", true)
            }
        })?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn email_envelope_keeps_bcc_out_of_message_headers() {
        let settings = BTreeMap::from([
            (
                "from".into(),
                SettingValue::Text("sender@example.com".into()),
            ),
            (
                "to".into(),
                SettingValue::Text("one@example.com, two@example.com".into()),
            ),
            ("cc".into(), SettingValue::Text("copy@example.com".into())),
            (
                "bcc".into(),
                SettingValue::Text("hidden@example.com".into()),
            ),
        ]);
        let secrets = BTreeMap::new();
        let mail = compose(
            &Config {
                settings: &settings,
                secrets: &secrets,
            },
            "Movie Added",
            "Film",
        )
        .unwrap();
        assert_eq!(mail.envelope().to().len(), 4);
        let formatted = String::from_utf8(mail.formatted()).unwrap();
        assert!(formatted.contains("copy@example.com"));
        assert!(!formatted.contains("hidden@example.com"));
    }

    #[test]
    fn email_addresses_accept_display_names_and_name_the_invalid_field() {
        let secrets = BTreeMap::new();
        let send = |changes: &[(&str, &str)]| {
            let mut settings = BTreeMap::from([
                (
                    "from".into(),
                    SettingValue::Text("hrrdarr <sender@example.com>".into()),
                ),
                ("to".into(), SettingValue::Text("one@example.com".into())),
            ]);
            for (field, value) in changes {
                settings.insert((*field).into(), SettingValue::Text((*value).into()));
            }
            compose(
                &Config {
                    settings: &settings,
                    secrets: &secrets,
                },
                "Movie Added",
                "Film",
            )
        };
        let mail = send(&[
            (
                "to",
                r#""Doe, \"J\" Jane" <jane@example.com>, two@example.com"#,
            ),
            ("cc", "Copy <copy@example.com>"),
        ])
        .unwrap();
        assert_eq!(
            mail.envelope().from().map(ToString::to_string).as_deref(),
            Some("sender@example.com")
        );
        let to: Vec<_> = mail
            .envelope()
            .to()
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            to,
            ["jane@example.com", "two@example.com", "copy@example.com"]
        );
        let formatted = String::from_utf8(mail.formatted()).unwrap();
        assert!(formatted.contains("hrrdarr"), "{formatted}");

        for (field, label) in [("from", "From"), ("to", "To"), ("cc", "Cc"), ("bcc", "Bcc")] {
            assert_eq!(
                send(&[(field, "hrr-test")]).unwrap_err(),
                format!("{label}: \"hrr-test\" is not an email address")
            );
        }
        assert_eq!(
            send(&[("cc", "copy@example.com, broken")]).unwrap_err(),
            "Cc: \"broken\" is not an email address"
        );
        // A pasted wall of text must not come back whole.
        assert!(send(&[("bcc", &"x".repeat(4000))]).unwrap_err().len() < 128);
        // A display name does not make a repeated recipient distinct.
        assert_eq!(
            send(&[("cc", "One <ONE@example.com>")]).unwrap_err(),
            "Provide up to 32 distinct SMTP recipients"
        );
    }

    #[tokio::test]
    async fn email_delivers_over_verified_loopback_tls() {
        deliver_to_fixture(false).await;
    }

    #[tokio::test]
    async fn email_authenticates_only_after_starttls() {
        deliver_to_fixture(true).await;
    }

    async fn deliver_to_fixture(starttls: bool) {
        use crate::{api::MediaDomain, notifications::events::test_message};
        use lettre::transport::smtp::client::Certificate;
        use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
        use std::sync::Arc;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        const CA: &[u8] = include_bytes!("../../../tests/fixtures/remote-tls/ca.cert.der");
        const LEAF: &[u8] = include_bytes!("../../../tests/fixtures/remote-tls/leaf.cert.der");
        const KEY: &[u8] = include_bytes!("../../../tests/fixtures/remote-tls/leaf.key.der");
        let server = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(LEAF.to_vec())],
            PrivatePkcs8KeyDer::from(KEY.to_vec()).into(),
        )
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let relay = tokio::spawn(async move {
            let mut stream = listener.accept().await.unwrap().0;
            if starttls {
                let mut plain = BufReader::new(stream);
                plain.write_all(b"220 fixture ESMTP\r\n").await.unwrap();
                let mut line = String::new();
                plain.read_line(&mut line).await.unwrap();
                assert!(line.starts_with("EHLO "));
                // Offer AUTH before encryption too. The relay must see STARTTLS first.
                plain
                    .write_all(b"250-fixture\r\n250-AUTH PLAIN\r\n250 STARTTLS\r\n")
                    .await
                    .unwrap();
                line.clear();
                plain.read_line(&mut line).await.unwrap();
                assert!(line.trim() == "STARTTLS");
                plain.write_all(b"220 Ready\r\n").await.unwrap();
                stream = plain.into_inner();
            }
            let tls = tokio_rustls::TlsAcceptor::from(Arc::new(server))
                .accept(stream)
                .await
                .unwrap();
            let mut client = BufReader::new(tls);
            if !starttls {
                client.write_all(b"220 fixture ESMTP\r\n").await.unwrap();
            }
            let mut hello = String::new();
            client.read_line(&mut hello).await.unwrap();
            assert!(hello.starts_with("EHLO "));
            if starttls {
                client
                    .write_all(b"250-fixture\r\n250 AUTH PLAIN\r\n")
                    .await
                    .unwrap();
                let mut auth = String::new();
                client.read_line(&mut auth).await.unwrap();
                assert!(auth.starts_with("AUTH PLAIN "));
                client.write_all(b"235 Authenticated\r\n").await.unwrap();
            } else {
                client.write_all(b"250 fixture\r\n").await.unwrap();
            }
            for (prefix, response) in [
                ("MAIL FROM:<sender@example.com>", "250 OK\r\n"),
                ("RCPT TO:<viewer@example.com>", "250 OK\r\n"),
                ("DATA", "354 Continue\r\n"),
            ] {
                let mut line = String::new();
                client.read_line(&mut line).await.unwrap();
                assert!(line.starts_with(prefix), "{line}");
                client.write_all(response.as_bytes()).await.unwrap();
            }
            let mut data = String::new();
            while !data.ends_with("\r\n.\r\n") {
                assert!(data.len() < MAX_BODY_BYTES);
                assert_ne!(client.read_line(&mut data).await.unwrap(), 0);
            }
            assert!(data.contains("Subject: "));
            client.write_all(b"250 Accepted\r\n").await.unwrap();
            let mut quit = String::new();
            client.read_line(&mut quit).await.unwrap();
            assert_eq!(quit.trim(), "QUIT");
            client.write_all(b"221 bye\r\n").await.unwrap();
        });
        let mut settings = BTreeMap::from([
            (
                "from".into(),
                SettingValue::Text("sender@example.com".into()),
            ),
            ("to".into(), SettingValue::Text("viewer@example.com".into())),
            ("server".into(), SettingValue::Text("127.0.0.1".into())),
            ("port".into(), SettingValue::Int(i64::from(port))),
            ("encryption".into(), SettingValue::Text("tls".into())),
        ]);
        let mut secrets = BTreeMap::new();
        if starttls {
            settings.insert("encryption".into(), SettingValue::Text("starttls".into()));
            settings.insert("username".into(), SettingValue::Text("fixture".into()));
            secrets.insert("password".into(), "fixture-only".into());
        }
        let config = Config {
            settings: &settings,
            secrets: &secrets,
        };
        let params = TlsParameters::builder("127.0.0.1".into())
            .add_root_certificate(Certificate::from_der(CA.to_vec()).unwrap())
            .build()
            .unwrap();
        let message = test_message(if starttls {
            MediaDomain::Tv
        } else {
            MediaDomain::Movies
        });
        let result = tokio::time::timeout(DEADLINE, send_inner(&config, &message, params))
            .await
            .unwrap();
        tokio::time::timeout(DEADLINE, relay)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result, Ok(true));
    }
}
