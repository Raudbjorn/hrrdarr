//! plex.tv sign-in for the Plex watchlist: the PIN flow the Plex web sign-in page completes.
//!
//! Contract (as Sonarr/Radarr's pinned PlexTv service uses it; requirements only):
//! * `POST https://plex.tv/api/v2/pins?strong=true` with `X-Plex-Client-Identifier` and
//!   `X-Plex-Product` returns `{id, code, expiresIn?, authToken: null}`.
//! * The user signs in at `https://app.plex.tv/auth#?clientID=…&code=…&context[device][product]=…`.
//! * `GET https://plex.tv/api/v2/pins/{id}` with the same client identifier returns the PIN with
//!   `authToken` set once the user approved; an expired or unknown PIN answers `404`.
//!
//! The client identifier is stable per install (derived from the credential key) so plex.tv shows
//! one device for this server. The PIN id together with that identifier can collect the token, so
//! the id is kept sealed server-side; the PIN code is what the sign-in page shows. Plex account
//! tokens carry no expiry and no refresh token. Bodies and tokens never enter errors or logs.
use super::{
    FetchError,
    grant::{Issued, PollOutcome, Started, user_code_ok, visible_ascii},
};
use crate::notifications::transport::{Outgoing, Transport};
use serde_json::Value;

pub const AUTH_ORIGIN: &str = "https://plex.tv";
pub const SIGN_IN_PAGE: &str = "https://app.plex.tv/auth";
pub const PRODUCT: &str = "hrrdarr";
/// plex.tv publishes no polling interval for PINs; this keeps the check gentle.
pub const POLL_INTERVAL_SECONDS: i64 = 3;
/// Used when plex.tv omits `expiresIn` (assumed; strong PINs have lasted longer than this).
const DEFAULT_PIN_SECONDS: i64 = 900;
const MAX_PIN_SECONDS: i64 = 86_400;
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_TOKEN_BYTES: usize = 2048;

fn request(out: Outgoing, client_identifier: &str) -> Outgoing {
    out.header("accept", "application/json")
        .header("x-plex-client-identifier", client_identifier)
        .header("x-plex-product", PRODUCT)
}

/// The page where the user signs in and approves the PIN.
pub fn sign_in_url(client_identifier: &str, code: &str) -> String {
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("clientID", client_identifier)
        .append_pair("code", code)
        .append_pair("context[device][product]", PRODUCT)
        .finish();
    format!("{SIGN_IN_PAGE}#?{query}")
}

/// Parses a created PIN: its id (the poll secret), code and lifetime.
pub fn parse_pin(body: &[u8]) -> Option<(i64, String, i64)> {
    let document: Value = serde_json::from_slice(body).ok()?;
    let id = document
        .get("id")
        .and_then(Value::as_i64)
        .filter(|id| *id > 0)?;
    let code = document
        .get("code")
        .and_then(Value::as_str)
        .filter(|c| user_code_ok(c))?;
    let expires_in = match document.get("expiresIn") {
        None | Some(Value::Null) => DEFAULT_PIN_SECONDS,
        Some(v) => v.as_i64().filter(|s| (1..=MAX_PIN_SECONDS).contains(s))?,
    };
    Some((id, code.to_owned(), expires_in))
}

/// Classifies one PIN check.
pub fn classify(status: u16, body: &[u8]) -> PollOutcome {
    match status {
        200 => {
            let Ok(document) = serde_json::from_slice::<Value>(body) else {
                return PollOutcome::Failed("invalid_response");
            };
            match document.get("authToken") {
                None | Some(Value::Null) => PollOutcome::Pending,
                Some(Value::String(t)) if t.is_empty() => PollOutcome::Pending,
                Some(Value::String(t)) if visible_ascii(t, MAX_TOKEN_BYTES) => {
                    PollOutcome::Approved(Issued {
                        access_token: t.clone(),
                        refresh_token: None,
                        expires_in: None,
                        account: None,
                    })
                }
                Some(_) => PollOutcome::Failed("invalid_response"),
            }
        }
        401 | 403 => PollOutcome::Failed("client_rejected"),
        404 | 410 => PollOutcome::Expired,
        429 => PollOutcome::SlowDown,
        500..=599 => PollOutcome::Unavailable("server_error"),
        _ => PollOutcome::Unavailable("rejected"),
    }
}

/// Creates a strong PIN and the sign-in page for it.
pub async fn start(transport: &Transport, client_identifier: &str) -> Result<Started, FetchError> {
    let out = request(
        Outgoing::post_form(format!("{AUTH_ORIGIN}/api/v2/pins?strong=true"), Vec::new()),
        client_identifier,
    );
    let response = transport
        .exchange(&out, MAX_RESPONSE_BYTES)
        .await
        .map_err(|(error, _)| FetchError::from(error))?;
    match response.status {
        200 | 201 => {
            let (id, code, expires_in) =
                parse_pin(&response.body).ok_or(FetchError::InvalidResponse)?;
            Ok(Started {
                secret: id.to_string(),
                verification_url: sign_in_url(client_identifier, &code),
                user_code: code,
                expires_in,
                interval: POLL_INTERVAL_SECONDS,
            })
        }
        401 | 403 => Err(FetchError::Authentication),
        429 => Err(FetchError::RateLimited),
        500..=599 => Err(FetchError::Server),
        _ => Err(FetchError::Rejected),
    }
}

/// Checks the PIN once.
pub async fn poll(transport: &Transport, client_identifier: &str, pin_id: &str) -> PollOutcome {
    if pin_id.is_empty() || !pin_id.bytes().all(|b| b.is_ascii_digit()) {
        return PollOutcome::Failed("credentials_unreadable");
    }
    let out = request(
        Outgoing::get(format!("{AUTH_ORIGIN}/api/v2/pins/{pin_id}")),
        client_identifier,
    );
    match transport.exchange(&out, MAX_RESPONSE_BYTES).await {
        Ok(r) => classify(r.status, &r.body),
        Err((error, _)) => PollOutcome::Unavailable(FetchError::from(error).code()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins_need_an_id_and_a_displayable_code() {
        let (id, code, life) =
            parse_pin(br#"{"id":42,"code":"abcd1234","expiresIn":1800,"authToken":null}"#).unwrap();
        assert_eq!((id, code.as_str(), life), (42, "abcd1234", 1800));
        assert_eq!(parse_pin(br#"{"id":42,"code":"abcd"}"#).unwrap().2, 900);
        for bad in [
            r#"{"code":"abcd"}"#,
            r#"{"id":0,"code":"abcd"}"#,
            r#"{"id":1,"code":"<b>"}"#,
            r#"{"id":1,"code":"abcd","expiresIn":0}"#,
            r#"[]"#,
        ] {
            assert!(parse_pin(bad.as_bytes()).is_none(), "{bad}");
        }
    }

    #[test]
    fn pin_checks_wait_for_a_token_and_end_on_expiry() {
        let kind = |o: PollOutcome| match o {
            PollOutcome::Approved(i) => format!("approved:{}", i.access_token),
            PollOutcome::Pending => "pending".into(),
            PollOutcome::SlowDown => "slow_down".into(),
            PollOutcome::Denied => "denied".into(),
            PollOutcome::Expired => "expired".into(),
            PollOutcome::Failed(c) | PollOutcome::Unavailable(c) => c.into(),
        };
        assert_eq!(
            kind(classify(200, br#"{"id":1,"authToken":null}"#)),
            "pending"
        );
        assert_eq!(
            kind(classify(200, br#"{"id":1,"authToken":"tok"}"#)),
            "approved:tok"
        );
        assert_eq!(
            kind(classify(200, br#"{"authToken":"a b"}"#)),
            "invalid_response"
        );
        assert_eq!(kind(classify(404, b"")), "expired");
        assert_eq!(kind(classify(401, b"")), "client_rejected");
        assert_eq!(kind(classify(503, b"")), "server_error");
    }

    #[test]
    fn the_sign_in_page_carries_the_identifier_and_code_in_its_fragment() {
        assert_eq!(
            sign_in_url("hrrdarr-0011", "abc"),
            "https://app.plex.tv/auth#?clientID=hrrdarr-0011&code=abc&context%5Bdevice%5D%5Bproduct%5D=hrrdarr"
        );
    }
}
