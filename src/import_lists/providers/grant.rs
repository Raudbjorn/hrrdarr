//! Shapes shared by the account-grant protocols (Trakt device codes, plex.tv and Simkl PINs,
//! MyAnimeList authorization codes). Each protocol module builds requests and classifies answers
//! into these; persistence and the state machine live in `import_lists::authorization`.
//! Nothing here is `Debug`: every value can carry a bearer secret.

/// A started authorization the user completes on the service's site.
pub struct Started {
    /// What the server keeps (sealed) to finish the session: a device code, a PIN id or a PKCE
    /// verifier with its state. Never shown.
    pub secret: String,
    /// The code the user enters or that identifies the session; at most 32 `[A-Za-z0-9-]`.
    pub user_code: String,
    pub verification_url: String,
    pub expires_in: i64,
    pub interval: i64,
}

/// An issued grant. Services without expiry or refresh leave those empty.
pub struct Issued {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: Option<i64>,
    /// The account the grant belongs to, when the service names it.
    pub account: Option<String>,
}

/// One poll of a pending authorization.
pub enum PollOutcome {
    Approved(Issued),
    Pending,
    SlowDown,
    Denied,
    Expired,
    /// Finished without a grant; the code is the session's error class.
    Failed(&'static str),
    /// No usable answer; polling again at the interval is safe.
    Unavailable(&'static str),
}

pub(crate) fn visible_ascii(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && value.bytes().all(|b| (0x21..=0x7e).contains(&b))
}

/// Characters a stored user code may contain (the session table enforces the same set).
pub(crate) fn user_code_ok(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
