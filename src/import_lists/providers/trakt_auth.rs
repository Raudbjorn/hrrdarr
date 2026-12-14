//! Trakt OAuth protocol: device authorization and single-use refresh-token rotation. Persistence,
//! serialisation and the reconnect state machine live in `import_lists::authorization`; this module
//! only builds requests and classifies responses.
//!
//! Contract (Trakt's published OpenAPI document and authentication guide, read 2026-12-13):
//! * `POST {auth}/oauth/device/code` `{client_id}` returns `device_code`, `user_code`,
//!   `verification_url`, `expires_in` and `interval` (seconds).
//! * `POST {auth}/oauth/device/token` `{code, client_id[, client_secret]}` returns `200` with a token
//!   pair, `400` pending, `404` invalid code, `409` already used, `410` expired, `418` denied and
//!   `429` slow down.
//! * `POST {auth}/oauth/token` `{refresh_token, client_id[, client_secret], redirect_uri,
//!   grant_type=refresh_token}` returns `200` with a replacement pair or `400` with an OAuth error.
//!   Refresh tokens are single-use: a successful exchange invalidates the one that was sent.
//!
//! `client_secret` is optional and deprecated upstream for user sign-in; it is sent only when the
//! list stores one (a self-hosted server is the server-to-server case the guide still permits).
//! Token and device-code lifetimes come from each response's `expires_in`; none is assumed here.
//! Response bodies and token values never enter errors or logs.
use super::FetchError;
use crate::notifications::transport::{Outgoing, Reach, Transport, validate_url};
use serde_json::{Map, Value, json};

/// Authorization host; list reads stay on `https://api.trakt.tv`.
pub const AUTH_ORIGIN: &str = "https://auth.trakt.tv";
/// Redirect URI for applications that authorize through the device flow.
pub const DEFAULT_REDIRECT_URI: &str = "urn:ietf:wg:oauth:2.0:oob";
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_TOKEN_BYTES: usize = 2048;
const MAX_USER_CODE_BYTES: usize = 32;
const MAX_VERIFICATION_URL_BYTES: usize = 512;
/// Sanity bounds on server-provided values. They reject corrupt documents; they are not lifetimes.
pub const MAX_POLL_INTERVAL_SECONDS: i64 = 3600;
const MAX_DEVICE_LIFETIME_SECONDS: i64 = 86_400;
const MAX_TOKEN_LIFETIME_SECONDS: i64 = 315_360_000;
/// RFC 8628 §3.5: after `slow_down` the client adds five seconds to its polling interval.
pub const SLOW_DOWN_STEP_SECONDS: i64 = 5;

/// Application credentials (decrypted list secrets). Never `Debug`.
pub struct App<'a> {
    pub client_id: &'a str,
    pub client_secret: Option<&'a str>,
}
impl App<'_> {
    fn body(&self, mut fields: Map<String, Value>) -> Value {
        fields.insert("client_id".into(), json!(self.client_id));
        if let Some(secret) = self.client_secret {
            fields.insert("client_secret".into(), json!(secret));
        }
        Value::Object(fields)
    }
}

/// A started device authorization. `device_code` is a bearer secret for the poll endpoint.
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_url: String,
    pub expires_in: i64,
    pub interval: i64,
}

/// An issued token pair. Never `Debug`.
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i64,
}

/// One device-token poll.
pub enum Poll {
    Approved(Tokens),
    Pending,
    SlowDown,
    Denied,
    Expired,
    AlreadyUsed,
    InvalidCode,
    /// The application credentials were refused (wrong client id or secret).
    ClientRejected,
    /// The service answered `200` with an unusable document; the pair cannot be recovered.
    InvalidResponse,
    /// No usable answer (transport, timeout, server error, unexpected status); polling again at the
    /// interval is safe because a lost approval surfaces as `409 already used`.
    Unavailable(&'static str),
}

/// One refresh exchange.
pub enum Refresh {
    Rotated(Tokens),
    /// The service refused the refresh token; it cannot work again.
    Rejected,
    /// Never delivered, or refused before processing (`429`): the stored token is still unspent.
    NotConsumed(FetchError),
    /// Delivered or possibly delivered without a usable answer: the stored token may be spent and
    /// must not be replayed.
    Ambiguous,
}

fn visible_ascii(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && value.bytes().all(|b| (0x21..=0x7e).contains(&b))
}
fn text<'a>(object: &'a Map<String, Value>, name: &str, max: usize) -> Option<&'a str> {
    object
        .get(name)
        .and_then(Value::as_str)
        .filter(|v| visible_ascii(v, max))
}
fn seconds(object: &Map<String, Value>, name: &str, min: i64, max: i64) -> Option<i64> {
    object
        .get(name)
        .and_then(Value::as_i64)
        .filter(|v| (min..=max).contains(v))
}

/// Parses a device-code response body.
pub fn parse_device_code(body: &[u8]) -> Result<DeviceCode, FetchError> {
    let document: Value = serde_json::from_slice(body).map_err(|_| FetchError::InvalidResponse)?;
    let object = document.as_object().ok_or(FetchError::InvalidResponse)?;
    let device_code = text(object, "device_code", MAX_TOKEN_BYTES);
    let user_code = text(object, "user_code", MAX_USER_CODE_BYTES)
        .filter(|c| c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    let verification_url = object
        .get("verification_url")
        .and_then(Value::as_str)
        .filter(|u| u.len() <= MAX_VERIFICATION_URL_BYTES)
        .filter(|u| validate_url(u).is_ok());
    // An interval of zero is honoured as the smallest positive one.
    let interval = seconds(object, "interval", 0, MAX_POLL_INTERVAL_SECONDS).map(|i| i.max(1));
    let expires_in = seconds(object, "expires_in", 1, MAX_DEVICE_LIFETIME_SECONDS);
    match (
        device_code,
        user_code,
        verification_url,
        interval,
        expires_in,
    ) {
        (Some(d), Some(u), Some(v), Some(interval), Some(expires_in)) => Ok(DeviceCode {
            device_code: d.to_owned(),
            user_code: u.to_owned(),
            verification_url: v.to_owned(),
            expires_in,
            interval,
        }),
        _ => Err(FetchError::InvalidResponse),
    }
}

/// Parses a token response body (device approval or refresh).
pub fn parse_tokens(body: &[u8]) -> Option<Tokens> {
    let document: Value = serde_json::from_slice(body).ok()?;
    let object = document.as_object()?;
    match object.get("token_type") {
        None | Some(Value::Null) => {}
        Some(Value::String(t)) if t.eq_ignore_ascii_case("bearer") => {}
        Some(_) => return None,
    }
    Some(Tokens {
        access_token: text(object, "access_token", MAX_TOKEN_BYTES)?.to_owned(),
        refresh_token: text(object, "refresh_token", MAX_TOKEN_BYTES)?.to_owned(),
        expires_in: seconds(object, "expires_in", 1, MAX_TOKEN_LIFETIME_SECONDS)?,
    })
}

/// Classifies a device-token poll by status.
pub fn classify_poll(status: u16, body: &[u8]) -> Poll {
    match status {
        200 => parse_tokens(body).map_or(Poll::InvalidResponse, Poll::Approved),
        400 => Poll::Pending,
        401 | 403 => Poll::ClientRejected,
        404 => Poll::InvalidCode,
        409 => Poll::AlreadyUsed,
        410 => Poll::Expired,
        418 => Poll::Denied,
        429 => Poll::SlowDown,
        500..=599 => Poll::Unavailable("server_error"),
        _ => Poll::Unavailable("rejected"),
    }
}

/// Classifies a refresh exchange by status. Only a `200` with a valid pair rotates; any other
/// answer that the service may have processed is ambiguous.
pub fn classify_refresh(status: u16, body: &[u8]) -> Refresh {
    match status {
        200 => parse_tokens(body).map_or(Refresh::Ambiguous, Refresh::Rotated),
        429 => Refresh::NotConsumed(FetchError::RateLimited),
        400..=499 => Refresh::Rejected,
        _ => Refresh::Ambiguous,
    }
}

fn post(path: &str, body: Value) -> Outgoing {
    Outgoing::post_json(format!("{AUTH_ORIGIN}{path}"), body).header("accept", "application/json")
}

/// Starts a device authorization.
pub async fn device_code(transport: &Transport, app: &App<'_>) -> Result<DeviceCode, FetchError> {
    let request = post("/oauth/device/code", app.body(Map::new()));
    match transport.exchange(&request, MAX_RESPONSE_BYTES).await {
        Ok(r) if r.status == 200 => parse_device_code(&r.body),
        Ok(r) => Err(match r.status {
            401 | 403 => FetchError::Authentication,
            429 => FetchError::RateLimited,
            500..=599 => FetchError::Server,
            _ => FetchError::Rejected,
        }),
        Err((error, _)) => Err(FetchError::from(error)),
    }
}

/// Polls once for the device authorization's outcome.
pub async fn poll(transport: &Transport, app: &App<'_>, device_code: &str) -> Poll {
    let mut fields = Map::new();
    fields.insert("code".into(), json!(device_code));
    let request = post("/oauth/device/token", app.body(fields));
    match transport.exchange(&request, MAX_RESPONSE_BYTES).await {
        Ok(r) => classify_poll(r.status, &r.body),
        Err((error, _)) => Poll::Unavailable(FetchError::from(error).code()),
    }
}

/// Exchanges a refresh token once. Never retried here: the caller owns the single-use decision.
pub async fn refresh(
    transport: &Transport,
    app: &App<'_>,
    redirect_uri: &str,
    refresh_token: &str,
) -> Refresh {
    let mut fields = Map::new();
    fields.insert("refresh_token".into(), json!(refresh_token));
    fields.insert("redirect_uri".into(), json!(redirect_uri));
    fields.insert("grant_type".into(), json!("refresh_token"));
    let request = post("/oauth/token", app.body(fields));
    match transport.exchange(&request, MAX_RESPONSE_BYTES).await {
        Ok(r) => classify_refresh(r.status, &r.body),
        Err((error, Reach::NotSent)) => Refresh::NotConsumed(FetchError::from(error)),
        Err((_, Reach::Unknown)) => Refresh::Ambiguous,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_code_requires_every_field_and_bounds_them() {
        let ok = br#"{"device_code":"d-123","user_code":"AB12-CD34","verification_url":"https://trakt.tv/activate","expires_in":600,"interval":5}"#;
        let parsed = parse_device_code(ok).unwrap();
        assert_eq!(parsed.user_code, "AB12-CD34");
        assert_eq!((parsed.expires_in, parsed.interval), (600, 5));
        for bad in [
            r#"{"user_code":"A","verification_url":"https://t/a","expires_in":600,"interval":5}"#,
            r#"{"device_code":"d","user_code":"<b>","verification_url":"https://t/a","expires_in":600,"interval":5}"#,
            r#"{"device_code":"d","user_code":"A","verification_url":"javascript:alert(1)","expires_in":600,"interval":5}"#,
            r#"{"device_code":"d","user_code":"A","verification_url":"https://t/a","expires_in":0,"interval":5}"#,
            r#"{"device_code":"d","user_code":"A","verification_url":"https://t/a","expires_in":600,"interval":-1}"#,
            r#"{"device_code":"d","user_code":"A","verification_url":"https://t/a","expires_in":600,"interval":3601}"#,
            r#"[]"#,
        ] {
            assert!(parse_device_code(bad.as_bytes()).is_err(), "{bad}");
        }
        // Zero is honoured as one second, never as "poll continuously".
        let zero = br#"{"device_code":"d","user_code":"A","verification_url":"http://127.0.0.1:9/a","expires_in":60,"interval":0}"#;
        assert_eq!(parse_device_code(zero).unwrap().interval, 1);
    }

    #[test]
    fn tokens_require_a_bearer_pair_and_a_lifetime_from_the_response() {
        let ok = br#"{"access_token":"a1","token_type":"bearer","expires_in":604800,"refresh_token":"r1","scope":"public","created_at":1}"#;
        let t = parse_tokens(ok).unwrap();
        assert_eq!(
            (
                t.access_token.as_str(),
                t.refresh_token.as_str(),
                t.expires_in
            ),
            ("a1", "r1", 604800)
        );
        for bad in [
            r#"{"access_token":"a","expires_in":10}"#,
            r#"{"refresh_token":"r","expires_in":10}"#,
            r#"{"access_token":"a","refresh_token":"r"}"#,
            r#"{"access_token":"a b","refresh_token":"r","expires_in":10}"#,
            r#"{"access_token":"a","refresh_token":"r","expires_in":10,"token_type":"mac"}"#,
        ] {
            assert!(parse_tokens(bad.as_bytes()).is_none(), "{bad}");
        }
    }

    #[test]
    fn poll_statuses_follow_the_device_token_contract() {
        let name = |p: Poll| match p {
            Poll::Approved(_) => "approved",
            Poll::Pending => "pending",
            Poll::SlowDown => "slow_down",
            Poll::Denied => "denied",
            Poll::Expired => "expired",
            Poll::AlreadyUsed => "already_used",
            Poll::InvalidCode => "invalid_code",
            Poll::ClientRejected => "client_rejected",
            Poll::InvalidResponse => "invalid_response",
            Poll::Unavailable(code) => code,
        };
        let pair = br#"{"access_token":"a","refresh_token":"r","expires_in":5}"#;
        assert_eq!(name(classify_poll(200, pair)), "approved");
        assert_eq!(name(classify_poll(200, b"{}")), "invalid_response");
        for (status, want) in [
            (400, "pending"),
            (401, "client_rejected"),
            (404, "invalid_code"),
            (409, "already_used"),
            (410, "expired"),
            (418, "denied"),
            (429, "slow_down"),
            (503, "server_error"),
            (422, "rejected"),
        ] {
            assert_eq!(name(classify_poll(status, b"")), want, "{status}");
        }
    }

    #[test]
    fn only_a_valid_200_rotates_and_unknown_outcomes_are_ambiguous() {
        let kind = |r: Refresh| match r {
            Refresh::Rotated(_) => "rotated",
            Refresh::Rejected => "rejected",
            Refresh::NotConsumed(_) => "not_consumed",
            Refresh::Ambiguous => "ambiguous",
        };
        let pair = br#"{"access_token":"a","refresh_token":"r","expires_in":5}"#;
        assert_eq!(kind(classify_refresh(200, pair)), "rotated");
        // A 200 whose pair cannot be read still spent the old token.
        assert_eq!(kind(classify_refresh(200, b"not json")), "ambiguous");
        assert_eq!(
            kind(classify_refresh(400, br#"{"error":"invalid_grant"}"#)),
            "rejected"
        );
        assert_eq!(kind(classify_refresh(401, b"")), "rejected");
        assert_eq!(kind(classify_refresh(429, b"")), "not_consumed");
        assert_eq!(kind(classify_refresh(502, b"")), "ambiguous");
        assert_eq!(kind(classify_refresh(204, b"")), "ambiguous");
    }
}
