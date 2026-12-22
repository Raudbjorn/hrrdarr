//! X (Twitter) OAuth 2.0 Authorization Code with PKCE for the `twitter` notification. Persistence,
//! serialisation and the reconnect state machine live in `notifications::authorization`; this
//! module only builds requests and classifies answers.
//!
//! Contract (X developer documentation, "OAuth 2.0 Authorization Code Flow with PKCE" and "How to
//! connect to endpoints using OAuth 2.0 Authorization Code Flow with PKCE", read 2026-12-22):
//! * `GET https://x.com/i/oauth2/authorize?response_type=code&client_id&redirect_uri&scope&state
//!   &code_challenge&code_challenge_method=S256`. `redirect_uri` must exactly match a callback URL
//!   registered for the app; `state` may be up to 500 characters.
//! * The authorization code is valid for 30 seconds after approval.
//! * `POST https://api.x.com/2/oauth2/token` (form) with `grant_type=authorization_code`, `code`,
//!   `redirect_uri` and `code_verifier`; and with `grant_type=refresh_token`, `refresh_token` to
//!   renew. A public client sends `client_id` in the body; a confidential client authenticates
//!   with HTTP Basic (`client_id:client_secret`, base64) and omits it.
//! * A refresh token is issued only when `offline.access` is granted. Access tokens last two hours.
//! * Scopes: `GET /2/users/me` needs `tweet.read users.read`; `POST /2/tweets` needs
//!   `tweet.read tweet.write users.read`; `POST /2/dm_conversations/with/{id}/messages` needs
//!   `dm.write tweet.read users.read` (X's published OpenAPI document).
//!
//! X does not document whether a refresh rotates the refresh token. Each refresh answer carries a
//! refresh token, so the one sent is treated as spent: it is never replayed after an unknown
//! outcome, as for Trakt. Response bodies and token values never enter errors or logs.
use crate::import_lists::providers::{
    FetchError, grant, mal_auth,
    trakt_auth::{Refresh, Tokens, classify_refresh, parse_tokens},
};
use crate::notifications::transport::{Outgoing, Reach, Transport};
use base64::Engine;
use uuid::Uuid;

pub const AUTHORIZE_URL: &str = "https://x.com/i/oauth2/authorize";
pub const API_ORIGIN: &str = "https://api.x.com";
/// Seconds a started authorization accepts its redirect.
pub const LIFETIME_SECONDS: i64 = 600;
/// The panel only re-reads status while waiting for the redirect; nothing is polled remotely.
pub const STATUS_INTERVAL_SECONDS: i64 = 2;
/// Displayed in place of a user code: this flow has none.
pub const USER_CODE: &str = "browser";
/// The stored bound on an authorization URL (`notification_oauth_sessions.authorize_url`).
pub const MAX_AUTHORIZE_URL_BYTES: usize = 2048;
/// Longest callback URL accepted, so the authorization URL stays within the stored bound.
pub const MAX_REDIRECT_URI_BYTES: usize = mal_auth::MAX_REDIRECT_URI_BYTES;
/// Length of a state: the notification's simple UUID and a 64-hex nonce. MyAnimeList states are 64
/// characters, so the settings UI can tell the two answers apart.
pub const STATE_LEN: usize = 96;
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
const MAX_CODE_BYTES: usize = 2048;

/// The scopes a grant needs for the saved delivery mode: the write it performs, the reads X
/// requires with it (and that the read-only test uses), and `offline.access` for renewal.
pub fn scopes(delivery: &str) -> Option<&'static str> {
    match delivery {
        "direct" => Some("dm.write tweet.read users.read offline.access"),
        "public" => Some("tweet.write tweet.read users.read offline.access"),
        _ => None,
    }
}

/// Client credentials (decrypted notification secrets). Never `Debug`.
pub struct App<'a> {
    pub client_id: &'a str,
    pub client_secret: Option<&'a str>,
}
impl App<'_> {
    /// A token request: Basic authentication for a confidential client, otherwise `client_id` in
    /// the form.
    fn token_request(&self, mut form: Vec<(String, String)>) -> Outgoing {
        let basic = self.client_secret.map(|secret| {
            base64::engine::general_purpose::STANDARD.encode(format!("{}:{secret}", self.client_id))
        });
        if basic.is_none() {
            form.push(("client_id".into(), self.client_id.to_owned()));
        }
        let out = Outgoing::post_form(format!("{API_ORIGIN}/2/oauth2/token"), form)
            .header("accept", "application/json");
        match basic {
            Some(basic) => out.header("authorization", format!("Basic {basic}")),
            None => out,
        }
    }
}

/// A fresh `(verifier, state)` for notification `id`. The verifier is 64 lowercase hex characters
/// (PKCE allows 43 to 128 unreserved characters); the state begins with the notification's simple
/// UUID, followed by a 64-hex nonce.
pub fn new_session(id: Uuid) -> (String, String) {
    let verifier = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let state = format!(
        "{}{}{}",
        id.simple(),
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    );
    (verifier, state)
}

/// The notification a well-formed state names, without trusting anything else in it.
pub fn state_notification(state: &str) -> Option<Uuid> {
    if state.len() != STATE_LEN || !state.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Uuid::parse_str(&state[..32]).ok()
}

/// RFC 7636 S256: BASE64URL(SHA-256(verifier)) without padding.
pub fn challenge(verifier: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, verifier.as_bytes());
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest.as_ref())
}

/// An authorization code as X returns it in the redirect.
pub fn code_ok(code: &str) -> bool {
    grant::visible_ascii(code, MAX_CODE_BYTES)
}

/// A callback URL the user registered with X: the same rule as MyAnimeList's (absolute http(s)
/// without user information or fragment, at most 200 bytes). Never fetched by this server.
pub fn redirect_ok(uri: &str) -> bool {
    mal_auth::redirect_ok(uri)
}

/// The page where the user approves the grant.
pub fn authorize_url(
    client_id: &str,
    redirect_uri: &str,
    scope: &str,
    state: &str,
    verifier: &str,
) -> String {
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", scope)
        .append_pair("state", state)
        .append_pair("code_challenge", &challenge(verifier))
        .append_pair("code_challenge_method", "S256")
        .finish();
    format!("{AUTHORIZE_URL}?{query}")
}

/// Exchanges an authorization code once. The error is a stable session error class.
pub async fn exchange(
    transport: &Transport,
    app: &App<'_>,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<Tokens, &'static str> {
    let request = app.token_request(vec![
        ("grant_type".into(), "authorization_code".into()),
        ("code".into(), code.to_owned()),
        ("redirect_uri".into(), redirect_uri.to_owned()),
        ("code_verifier".into(), verifier.to_owned()),
    ]);
    match transport.exchange(&request, MAX_RESPONSE_BYTES).await {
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
    let request = app.token_request(vec![
        ("grant_type".into(), "refresh_token".into()),
        ("refresh_token".into(), refresh_token.to_owned()),
    ]);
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
    fn a_state_names_its_notification_and_is_told_apart_from_a_list_state() {
        let id = Uuid::new_v4();
        let (verifier, state) = new_session(id);
        assert_eq!((verifier.len(), state.len()), (64, STATE_LEN));
        assert_eq!(state_notification(&state), Some(id));
        assert_ne!(new_session(id).1, state, "every session has its own nonce");
        // A MyAnimeList state (64 hex) never names a notification, and this one never names a list.
        assert!(state_notification(&state[..64]).is_none());
        assert!(mal_auth::state_list(&state).is_none());
        for bad in [
            "",
            &state[..95],
            &format!("{state}0"),
            &format!("-{}", &state[1..]),
            &"g".repeat(STATE_LEN),
        ] {
            assert!(state_notification(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_challenge_is_rfc_7636_s256() {
        // RFC 7636 appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let (verifier, state) = new_session(Uuid::new_v4());
        let url = authorize_url(
            "client",
            "https://hrrdarr.example/",
            scopes("direct").unwrap(),
            &state,
            &verifier,
        );
        let parsed = url::Url::parse(&url).unwrap();
        let query: std::collections::HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(parsed.origin().ascii_serialization(), "https://x.com");
        assert_eq!(parsed.path(), "/i/oauth2/authorize");
        assert_eq!(query["code_challenge_method"], "S256");
        assert_eq!(query["code_challenge"], challenge(&verifier));
        assert!(!url.contains(&verifier), "the verifier stays server-side");
        assert_eq!(query["state"], state);
        assert_eq!(query["redirect_uri"], "https://hrrdarr.example/");
        assert_eq!(
            query["scope"],
            "dm.write tweet.read users.read offline.access"
        );
    }

    #[test]
    fn scopes_are_the_minimum_for_each_delivery_mode() {
        let direct: Vec<_> = scopes("direct").unwrap().split(' ').collect();
        let public: Vec<_> = scopes("public").unwrap().split(' ').collect();
        for read in ["tweet.read", "users.read", "offline.access"] {
            assert!(direct.contains(&read) && public.contains(&read), "{read}");
        }
        assert!(direct.contains(&"dm.write") && !direct.contains(&"tweet.write"));
        assert!(public.contains(&"tweet.write") && !public.contains(&"dm.write"));
        assert!(!direct.contains(&"dm.read"));
        assert!(scopes("").is_none());
    }

    #[test]
    fn the_longest_redirect_and_a_long_client_id_fit_the_stored_bound() {
        let (verifier, state) = new_session(Uuid::new_v4());
        let redirect = format!(
            "https://{}/",
            "h".repeat(mal_auth::MAX_REDIRECT_URI_BYTES - 9)
        );
        assert!(redirect_ok(&redirect));
        let url = authorize_url(
            &"c".repeat(64),
            &redirect,
            scopes("public").unwrap(),
            &state,
            &verifier,
        );
        assert!(url.len() <= MAX_AUTHORIZE_URL_BYTES, "{}", url.len());
    }
}
