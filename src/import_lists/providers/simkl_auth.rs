//! Simkl PIN authorization with the user's own Simkl application (client id).
//!
//! Upstream Sonarr/Radarr sign in through a hosted redirect service with a bundled client id; this
//! server has neither, so it uses Simkl's PIN flow for devices, documented by Simkl as:
//! * `GET https://api.simkl.com/oauth/pin?client_id=…` returns `user_code`, `verification_url`,
//!   `expires_in` and `interval` (seconds).
//! * `GET https://api.simkl.com/oauth/pin/{user_code}?client_id=…` answers `{"result":"KO",…}`
//!   while pending and `{"result":"OK","access_token":…}` once the user approved.
//!
//! The client id identifies the application (Simkl's own documentation puts it in these URLs); the
//! user code is the poll key, so it is also kept sealed server-side. Simkl access tokens do not
//! expire and come without a refresh token. Bodies and tokens never enter errors or logs.
use super::{
    FetchError,
    grant::{Issued, PollOutcome, Started, user_code_ok, visible_ascii},
};
use crate::notifications::transport::{Outgoing, Transport, validate_url};
use serde_json::Value;

pub const ORIGIN: &str = "https://api.simkl.com";
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_TOKEN_BYTES: usize = 2048;
const MAX_VERIFICATION_URL_BYTES: usize = 512;
const MAX_LIFETIME_SECONDS: i64 = 86_400;
const MAX_INTERVAL_SECONDS: i64 = 3600;

fn request(url: String, client_id: &str) -> Outgoing {
    Outgoing::get(url)
        .header("accept", "application/json")
        .header("simkl-api-key", client_id)
}

/// Parses a PIN start answer.
pub fn parse_start(body: &[u8]) -> Option<Started> {
    let document: Value = serde_json::from_slice(body).ok()?;
    let object = document.as_object()?;
    if object.get("result").and_then(Value::as_str) != Some("OK") {
        return None;
    }
    let user_code = object
        .get("user_code")
        .and_then(Value::as_str)
        .filter(|c| user_code_ok(c))?;
    let verification_url = object
        .get("verification_url")
        .and_then(Value::as_str)
        .filter(|u| u.len() <= MAX_VERIFICATION_URL_BYTES && validate_url(u).is_ok())?;
    let expires_in = object
        .get("expires_in")
        .and_then(Value::as_i64)
        .filter(|s| (1..=MAX_LIFETIME_SECONDS).contains(s))?;
    let interval = object
        .get("interval")
        .and_then(Value::as_i64)
        .filter(|s| (0..=MAX_INTERVAL_SECONDS).contains(s))?
        .max(1);
    Some(Started {
        secret: user_code.to_owned(),
        user_code: user_code.to_owned(),
        verification_url: verification_url.to_owned(),
        expires_in,
        interval,
    })
}

/// Classifies one PIN check.
pub fn classify(status: u16, body: &[u8]) -> PollOutcome {
    match status {
        200 => {
            let Ok(document) = serde_json::from_slice::<Value>(body) else {
                return PollOutcome::Failed("invalid_response");
            };
            match document.get("result").and_then(Value::as_str) {
                Some("OK") => match document.get("access_token").and_then(Value::as_str) {
                    Some(t) if visible_ascii(t, MAX_TOKEN_BYTES) => PollOutcome::Approved(Issued {
                        access_token: t.to_owned(),
                        refresh_token: None,
                        expires_in: None,
                        account: None,
                    }),
                    _ => PollOutcome::Failed("invalid_response"),
                },
                Some("KO") => {
                    let message = document
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if message.contains("slow") {
                        PollOutcome::SlowDown
                    } else if message.contains("expired") {
                        PollOutcome::Expired
                    } else if message.contains("denied") || message.contains("reject") {
                        PollOutcome::Denied
                    } else {
                        PollOutcome::Pending
                    }
                }
                _ => PollOutcome::Failed("invalid_response"),
            }
        }
        401 | 403 => PollOutcome::Failed("client_rejected"),
        404 | 410 => PollOutcome::Expired,
        429 => PollOutcome::SlowDown,
        500..=599 => PollOutcome::Unavailable("server_error"),
        _ => PollOutcome::Unavailable("rejected"),
    }
}

/// Starts a PIN authorization for the user's Simkl application.
pub async fn start(transport: &Transport, client_id: &str) -> Result<Started, FetchError> {
    let url = format!("{ORIGIN}/oauth/pin?client_id={}", super::encode(client_id));
    let response = transport
        .exchange(&request(url, client_id), MAX_RESPONSE_BYTES)
        .await
        .map_err(|(error, _)| FetchError::from(error))?;
    match response.status {
        200 => parse_start(&response.body).ok_or(FetchError::InvalidResponse),
        401 | 403 => Err(FetchError::Authentication),
        429 => Err(FetchError::RateLimited),
        500..=599 => Err(FetchError::Server),
        _ => Err(FetchError::Rejected),
    }
}

/// Checks the PIN once.
pub async fn poll(transport: &Transport, client_id: &str, user_code: &str) -> PollOutcome {
    if !user_code_ok(user_code) {
        return PollOutcome::Failed("credentials_unreadable");
    }
    let url = format!(
        "{ORIGIN}/oauth/pin/{user_code}?client_id={}",
        super::encode(client_id)
    );
    match transport
        .exchange(&request(url, client_id), MAX_RESPONSE_BYTES)
        .await
    {
        Ok(r) => classify(r.status, &r.body),
        Err((error, _)) => PollOutcome::Unavailable(FetchError::from(error).code()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pin_start_needs_every_field() {
        let ok = br#"{"result":"OK","device_code":"d","user_code":"AB12C","verification_url":"https://simkl.com/pin/","expires_in":900,"interval":5}"#;
        let s = parse_start(ok).unwrap();
        assert_eq!(
            (s.user_code.as_str(), s.expires_in, s.interval),
            ("AB12C", 900, 5)
        );
        for bad in [
            r#"{"result":"KO","user_code":"A","verification_url":"https://simkl.com/pin/","expires_in":9,"interval":5}"#,
            r#"{"result":"OK","user_code":"<x>","verification_url":"https://simkl.com/pin/","expires_in":9,"interval":5}"#,
            r#"{"result":"OK","user_code":"A","verification_url":"javascript:x","expires_in":9,"interval":5}"#,
            r#"{"result":"OK","user_code":"A","verification_url":"https://simkl.com/pin/","expires_in":0,"interval":5}"#,
        ] {
            assert!(parse_start(bad.as_bytes()).is_none(), "{bad}");
        }
    }

    #[test]
    fn pin_checks_follow_the_result_field() {
        let kind = |o: PollOutcome| match o {
            PollOutcome::Approved(i) => format!("approved:{}", i.access_token),
            PollOutcome::Pending => "pending".into(),
            PollOutcome::SlowDown => "slow_down".into(),
            PollOutcome::Denied => "denied".into(),
            PollOutcome::Expired => "expired".into(),
            PollOutcome::Failed(c) | PollOutcome::Unavailable(c) => c.into(),
        };
        let pending = br#"{"result":"KO","message":"Authorization pending"}"#;
        assert_eq!(kind(classify(200, pending)), "pending");
        assert_eq!(
            kind(classify(200, br#"{"result":"KO","message":"Slow down"}"#)),
            "slow_down"
        );
        assert_eq!(
            kind(classify(200, br#"{"result":"OK","access_token":"t1"}"#)),
            "approved:t1"
        );
        assert_eq!(
            kind(classify(200, br#"{"result":"OK"}"#)),
            "invalid_response"
        );
        assert_eq!(kind(classify(404, b"")), "expired");
        assert_eq!(kind(classify(401, b"")), "client_rejected");
    }
}
