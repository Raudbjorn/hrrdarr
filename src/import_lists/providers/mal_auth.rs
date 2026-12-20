//! MyAnimeList OAuth 2 authorization code grant with PKCE, for the user's own MAL API client.
//!
//! Upstream Sonarr signs in through its hosted services; this server has none, so the user
//! registers a MAL client whose redirect URL is one they open hrrdarr from, and hrrdarr completes
//! the grant itself. Contract (MAL's OAuth 2 guide):
//! * `GET https://myanimelist.net/v1/oauth2/authorize?response_type=code&client_id&state
//!   &redirect_uri&code_challenge&code_challenge_method=plain` (MAL only accepts `plain`).
//! * `POST https://myanimelist.net/v1/oauth2/token` (form) with `grant_type=authorization_code`,
//!   `code`, `code_verifier`, `redirect_uri`, `client_id` and, for confidential clients,
//!   `client_secret`; and with `grant_type=refresh_token` to renew. Both return a bearer pair with
//!   `expires_in`; a refresh returns a replacement refresh token, so the old one is treated as
//!   spent (never replayed after an unknown outcome).
//! * `GET https://api.myanimelist.net/v2/users/@me` names the granted account.
//!
//! The `state` names the list (its UUID without hyphens) followed by a random nonce; the verifier
//! and state are sealed server-side, and a state is accepted once, for one list, before it expires.
use super::{
    FetchError,
    trakt_auth::{Refresh, Tokens, classify_refresh, parse_tokens},
};
use crate::notifications::transport::{Outgoing, Reach, Transport};
use serde_json::Value;
use uuid::Uuid;

pub const AUTH_ORIGIN: &str = "https://myanimelist.net";
pub const API_ORIGIN: &str = "https://api.myanimelist.net";
/// Seconds a started authorization accepts its redirect.
pub const LIFETIME_SECONDS: i64 = 600;
/// The panel only re-reads status while waiting for the redirect; nothing is polled remotely.
pub const STATUS_INTERVAL_SECONDS: i64 = 2;
/// Longest redirect URL accepted, so the authorization URL stays within the stored bound.
pub const MAX_REDIRECT_URI_BYTES: usize = 200;
/// Displayed in place of a user code: this flow has none.
pub const USER_CODE: &str = "browser";
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_CODE_BYTES: usize = 2048;
const MAX_ACCOUNT_BYTES: usize = 64;

/// Client credentials (decrypted list secrets). Never `Debug`.
pub struct App<'a> {
    pub client_id: &'a str,
    pub client_secret: Option<&'a str>,
}
impl App<'_> {
    fn form(&self, mut fields: Vec<(String, String)>) -> Vec<(String, String)> {
        fields.push(("client_id".into(), self.client_id.to_owned()));
        if let Some(secret) = self.client_secret {
            fields.push(("client_secret".into(), secret.to_owned()));
        }
        fields
    }
}

/// A fresh `(verifier, state)` for `list`. Both are 64 lowercase hex characters: a PKCE verifier
/// may be 43 to 128 unreserved characters, and the state begins with the list's simple UUID.
pub fn new_session(list: Uuid) -> (String, String) {
    let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let state = format!("{}{}", list.simple(), Uuid::new_v4().simple());
    (verifier, state)
}

/// The list a well-formed state names, without trusting anything else in it.
pub fn state_list(state: &str) -> Option<Uuid> {
    if state.len() != 64 || !state.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Uuid::parse_str(&state[..32]).ok()
}

/// An authorization code as MAL returns it in the redirect.
pub fn code_ok(code: &str) -> bool {
    super::grant::visible_ascii(code, MAX_CODE_BYTES)
}

/// A redirect URL the user registered with MAL: an absolute http(s) URL without fragment.
pub fn redirect_ok(uri: &str) -> bool {
    uri.len() <= MAX_REDIRECT_URI_BYTES
        && url::Url::parse(uri).is_ok_and(|u| {
            matches!(u.scheme(), "http" | "https")
                && u.host().is_some()
                && u.fragment().is_none()
                && u.username().is_empty()
                && u.password().is_none()
        })
        && !uri.contains('#')
        && uri.trim() == uri
}

/// The page where the user approves the grant (plain PKCE: the challenge is the verifier).
pub fn authorize_url(client_id: &str, redirect_uri: &str, state: &str, verifier: &str) -> String {
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("state", state)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("code_challenge", verifier)
        .append_pair("code_challenge_method", "plain")
        .finish();
    format!("{AUTH_ORIGIN}/v1/oauth2/authorize?{query}")
}

fn token_request(form: Vec<(String, String)>) -> Outgoing {
    Outgoing::post_form(format!("{AUTH_ORIGIN}/v1/oauth2/token"), form)
        .header("accept", "application/json")
}

/// Exchanges an authorization code once. The error is a stable session error class.
pub async fn exchange(
    transport: &Transport,
    app: &App<'_>,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<Tokens, &'static str> {
    let form = app.form(vec![
        ("grant_type".into(), "authorization_code".into()),
        ("code".into(), code.to_owned()),
        ("code_verifier".into(), verifier.to_owned()),
        ("redirect_uri".into(), redirect_uri.to_owned()),
    ]);
    match transport
        .exchange(&token_request(form), MAX_RESPONSE_BYTES)
        .await
    {
        Ok(r) if r.status == 200 => parse_tokens(&r.body).ok_or("invalid_response"),
        Ok(r) => Err(match r.status {
            400 => "code_rejected",
            401 | 403 => "client_rejected",
            429 => "rate_limited",
            500..=599 => "server_error",
            _ => "rejected",
        }),
        Err((error, _)) => Err(FetchError::from(error).code()),
    }
}

/// Exchanges a refresh token once; the caller owns the single-use decision.
pub async fn refresh(transport: &Transport, app: &App<'_>, refresh_token: &str) -> Refresh {
    let form = app.form(vec![
        ("grant_type".into(), "refresh_token".into()),
        ("refresh_token".into(), refresh_token.to_owned()),
    ]);
    match transport
        .exchange(&token_request(form), MAX_RESPONSE_BYTES)
        .await
    {
        Ok(r) => classify_refresh(r.status, &r.body),
        Err((error, Reach::NotSent)) => Refresh::NotConsumed(FetchError::from(error)),
        Err((_, Reach::Unknown)) => Refresh::Ambiguous,
    }
}

/// The name of the account a token belongs to.
pub fn parse_account(body: &[u8]) -> Option<String> {
    let document: Value = serde_json::from_slice(body).ok()?;
    document
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| super::grant::visible_ascii(n, MAX_ACCOUNT_BYTES))
        .map(str::to_owned)
}
pub async fn account(transport: &Transport, access_token: &str) -> Result<String, FetchError> {
    let out = Outgoing::get(format!("{API_ORIGIN}/v2/users/@me"))
        .header("accept", "application/json")
        .header("authorization", format!("Bearer {access_token}"));
    let body = transport.send_limited(&out, MAX_RESPONSE_BYTES).await?.body;
    parse_account(&body).ok_or(FetchError::InvalidResponse)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_names_its_list_and_nothing_else_is_trusted() {
        let list = Uuid::new_v4();
        let (verifier, state) = new_session(list);
        assert_eq!((verifier.len(), state.len()), (64, 64));
        assert_eq!(state_list(&state), Some(list));
        assert_ne!(
            new_session(list).1,
            state,
            "every session has its own nonce"
        );
        let dashed = format!("-{}", &state[1..]);
        for bad in [
            "",
            "zz",
            &state[..63],
            &format!("{state}0"),
            &dashed,
            &"g".repeat(64),
        ] {
            assert!(state_list(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn redirect_urls_are_absolute_without_fragments_and_bounded() {
        assert!(redirect_ok("https://hrrdarr.example/"));
        assert!(redirect_ok("http://127.0.0.1:8989/"));
        for bad in [
            "/relative",
            "ftp://x/",
            "https://x/#frag",
            "https://user:pw@x/",
            " https://x/",
            &format!("https://x/{}", "a".repeat(200)),
        ] {
            assert!(!redirect_ok(bad), "{bad}");
        }
    }

    #[test]
    fn the_longest_plain_redirect_fits_the_stored_bound_with_a_mal_client_id() {
        // MAL client ids are 32 hex characters. Longer ids, or redirect URLs whose characters
        // need escaping, can exceed the bound; starting then fails with a clear error instead.
        let (verifier, state) = new_session(Uuid::new_v4());
        let redirect = format!("https://{}/", "h".repeat(MAX_REDIRECT_URI_BYTES - 9));
        assert!(redirect_ok(&redirect));
        let url = authorize_url(&"c".repeat(32), &redirect, &state, &verifier);
        assert!(url.len() <= 512, "{}", url.len());
        assert!(url.contains("code_challenge_method=plain"));
        assert!(authorize_url(&"c".repeat(64), &redirect, &state, &verifier).len() > 512);
    }

    #[test]
    fn accounts_are_named_by_the_me_endpoint() {
        assert_eq!(
            parse_account(br#"{"id":1,"name":"alice"}"#).as_deref(),
            Some("alice")
        );
        assert!(parse_account(br#"{"id":1}"#).is_none());
        assert!(parse_account(br#"{"name":"a b"}"#).is_none());
    }
}
