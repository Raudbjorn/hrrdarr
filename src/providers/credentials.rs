use ring::{
    aead, hmac,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};

/// Intentionally neither Debug nor serializable: only the secret facility supplies this key.
pub struct CredentialKey(aead::LessSafeKey, hmac::Key);
impl CredentialKey {
    pub fn from_hex(value: &str) -> Result<Self, &'static str> {
        if value.len() != 64 {
            return Err("Provider key must contain 64 hexadecimal characters");
        }
        let mut bytes = [0u8; 32];
        for (i, pair) in value.as_bytes().as_chunks::<2>().0.iter().enumerate() {
            let digit = |c: u8| (c as char).to_digit(16).map(|n| n as u8);
            bytes[i] = digit(pair[0])
                .zip(digit(pair[1]))
                .map(|(a, b)| a * 16 + b)
                .ok_or("Provider key must contain 64 hexadecimal characters")?;
        }
        let key = aead::UnboundKey::new(&aead::AES_256_GCM, &bytes)
            .map_err(|_| "Invalid provider key")?;
        // A separate, labelled MAC key: the AEAD key is never used for another primitive.
        let parts = hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, &bytes),
            b"hrrdarr/notification-delivery-part/v1",
        );
        bytes.fill(0);
        Ok(Self(
            aead::LessSafeKey::new(key),
            hmac::Key::new(hmac::HMAC_SHA256, parts.as_ref()),
        ))
    }
    /// Separate AEAD purpose from provider credentials; payloads never have a plaintext fallback.
    pub(super) fn seal_release(
        &self,
        context: &str,
        plain: &[u8],
    ) -> Result<Vec<u8>, &'static str> {
        if plain.len() > 65536 || context.len() > 512 {
            return Err("invalid_release");
        }
        let mut nonce = [0u8; 12];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| "key_unavailable")?;
        let mut body = plain.to_vec();
        self.0
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(format!("hrrdarr/rss-private-release/v1/{context}")),
                &mut body,
            )
            .map_err(|_| "key_unavailable")?;
        let mut envelope = vec![1];
        envelope.extend_from_slice(&nonce);
        envelope.extend(body);
        Ok(envelope)
    }
    pub(super) fn open_release(
        &self,
        context: &str,
        envelope: &[u8],
    ) -> Result<Vec<u8>, &'static str> {
        if !(29..=65565).contains(&envelope.len()) || envelope[0] != 1 || context.len() > 512 {
            return Err("invalid_release");
        }
        let nonce: [u8; 12] = envelope[1..13].try_into().map_err(|_| "invalid_release")?;
        let mut body = envelope[13..].to_vec();
        let length = self
            .0
            .open_in_place(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(format!("hrrdarr/rss-private-release/v1/{context}")),
                &mut body,
            )
            .map_err(|_| "key_unavailable")?
            .len();
        body.truncate(length);
        Ok(body)
    }
    /// Keyed 64-bit identity of one notification request. Requests can carry secrets, so a plain
    /// digest stored beside them would let anyone reading the database test guessed secrets
    /// offline; without this key the identity is useless for that.
    pub(crate) fn delivery_part_id(&self, request: &[u8]) -> String {
        hmac::sign(&self.1, request).as_ref()[..8]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
    /// Notification secrets: a distinct AEAD purpose bound to the notification identity, so an
    /// envelope cannot be replayed onto another notification or into the provider registry.
    pub(crate) fn seal_notification(
        &self,
        id: &str,
        implementation: &str,
        plain: &[u8],
    ) -> Result<Vec<u8>, &'static str> {
        if plain.len() > 8192 {
            return Err("Notification credentials are too large");
        }
        let mut nonce = [0u8; 12];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| "Credential encryption failed")?;
        let mut body = plain.to_vec();
        self.0
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(notification_context(id, implementation)),
                &mut body,
            )
            .map_err(|_| "Credential encryption failed")?;
        let mut envelope = vec![1];
        envelope.extend_from_slice(&nonce);
        envelope.extend(body);
        Ok(envelope)
    }
    pub(crate) fn open_notification(
        &self,
        id: &str,
        implementation: &str,
        value: &[u8],
    ) -> Result<Vec<u8>, &'static str> {
        if !(29..=16384).contains(&value.len()) || value[0] != 1 {
            return Err("Notification credentials cannot be unlocked");
        }
        let nonce: [u8; 12] = value[1..13]
            .try_into()
            .map_err(|_| "Notification credentials cannot be unlocked")?;
        let mut body = value[13..].to_vec();
        let length = self
            .0
            .open_in_place(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(notification_context(id, implementation)),
                &mut body,
            )
            .map_err(|_| "Notification credentials cannot be unlocked")?
            .len();
        body.truncate(length);
        Ok(body)
    }
    /// Import-list secrets: their own AEAD purpose bound to the list identity, so an envelope
    /// cannot be replayed onto a notification, a provider or another list.
    pub(crate) fn seal_import_list(
        &self,
        id: &str,
        implementation: &str,
        plain: &[u8],
    ) -> Result<Vec<u8>, &'static str> {
        if plain.len() > 8192 {
            return Err("Import list credentials are too large");
        }
        let mut nonce = [0u8; 12];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| "Credential encryption failed")?;
        let mut body = plain.to_vec();
        self.0
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(import_list_context(id, implementation)),
                &mut body,
            )
            .map_err(|_| "Credential encryption failed")?;
        let mut envelope = vec![1];
        envelope.extend_from_slice(&nonce);
        envelope.extend(body);
        Ok(envelope)
    }
    pub(crate) fn open_import_list(
        &self,
        id: &str,
        implementation: &str,
        value: &[u8],
    ) -> Result<Vec<u8>, &'static str> {
        if !(29..=16384).contains(&value.len()) || value[0] != 1 {
            return Err("Import list credentials cannot be unlocked");
        }
        let nonce: [u8; 12] = value[1..13]
            .try_into()
            .map_err(|_| "Import list credentials cannot be unlocked")?;
        let mut body = value[13..].to_vec();
        let length = self
            .0
            .open_in_place(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(import_list_context(id, implementation)),
                &mut body,
            )
            .map_err(|_| "Import list credentials cannot be unlocked")?
            .len();
        body.truncate(length);
        Ok(body)
    }
    pub(super) fn seal(
        &self,
        id: &str,
        implementation: &str,
        value: &Credentials,
    ) -> Result<Vec<u8>, &'static str> {
        let mut nonce = [0u8; 12];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| "Credential encryption failed")?;
        let mut body = serde_json::to_vec(value).map_err(|_| "Credential encryption failed")?;
        self.0
            .seal_in_place_append_tag(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(context(id, implementation)),
                &mut body,
            )
            .map_err(|_| "Credential encryption failed")?;
        let mut envelope = vec![1];
        envelope.extend_from_slice(&nonce);
        envelope.extend(body);
        Ok(envelope)
    }
    /// Health gets only a yes/no result, never a saved user name or API key.
    pub(crate) fn ptp_user_missing(&self, id: &str, envelope: &[u8]) -> Result<bool, &'static str> {
        let credentials = Some(self.open(id, "passthepopcorn", envelope)?);
        Ok(IndexerAccess::from_credentials(&credentials)
            .username
            .is_none_or(|name| name.trim().is_empty()))
    }

    /// Recovery verification checks only whether a sealed envelope decrypts; secrets stay internal.
    pub(crate) fn can_open_provider(&self, id: &str, implementation: &str, value: &[u8]) -> bool {
        self.open(id, implementation, value).is_ok()
    }
    pub(crate) fn can_open_notification(
        &self,
        id: &str,
        implementation: &str,
        value: &[u8],
    ) -> bool {
        self.open_notification(id, implementation, value).is_ok()
    }
    pub(crate) fn can_open_import_list(
        &self,
        id: &str,
        implementation: &str,
        value: &[u8],
    ) -> bool {
        self.open_import_list(id, implementation, value).is_ok()
    }

    pub(super) fn open(
        &self,
        id: &str,
        implementation: &str,
        value: &[u8],
    ) -> Result<Credentials, &'static str> {
        if !(29..=16384).contains(&value.len()) || value[0] != 1 {
            return Err("Provider credentials cannot be unlocked");
        }
        let nonce: [u8; 12] = value[1..13]
            .try_into()
            .map_err(|_| "Provider credentials cannot be unlocked")?;
        let mut body = value[13..].to_vec();
        let plain = self
            .0
            .open_in_place(
                aead::Nonce::assume_unique_for_key(nonce),
                aead::Aad::from(context(id, implementation)),
                &mut body,
            )
            .map_err(|_| "Provider credentials cannot be unlocked")?;
        let result =
            serde_json::from_slice(plain).map_err(|_| "Provider credentials cannot be unlocked");
        body.fill(0);
        result
    }
}
fn import_list_context(id: &str, implementation: &str) -> String {
    format!("hrrdarr/import-list-credentials/v1/{implementation}/{id}")
}
fn notification_context(id: &str, implementation: &str) -> String {
    format!("hrrdarr/notification-credentials/v1/{implementation}/{id}")
}
fn context(id: &str, implementation: &str) -> String {
    format!("hrrdarr/provider-credentials/v1/{implementation}/{id}")
}

/// Write-only wire input. Serialize is used exclusively inside the AEAD envelope.
#[derive(Clone, Deserialize, Serialize, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[ts(rename = "ProviderCredentials")]
pub enum Credentials {
    ApiKey {
        api_key: String,
    },
    UsernamePassword {
        username: String,
        password: String,
    },
    Indexer {
        #[serde(default)]
        #[ts(optional=nullable)]
        api_key: Option<String>,
        #[serde(default)]
        #[ts(as = "Option<Vec<IndexerParameter>>", optional)]
        tv_parameters: Vec<IndexerParameter>,
        #[serde(default)]
        #[ts(as = "Option<Vec<IndexerParameter>>", optional)]
        movie_parameters: Vec<IndexerParameter>,
    },
    /// Generic feed access (`torrentrss` only): an optional Cookie header and per-domain query
    /// parameters such as a passkey. Everything is write-only and sealed with the envelope.
    Feed {
        #[serde(default)]
        #[ts(optional=nullable)]
        cookie: Option<String>,
        #[serde(default)]
        #[ts(as = "Option<Vec<IndexerParameter>>", optional)]
        tv_parameters: Vec<IndexerParameter>,
        #[serde(default)]
        #[ts(as = "Option<Vec<IndexerParameter>>", optional)]
        movie_parameters: Vec<IndexerParameter>,
    },
}
/// Write-only additional query parameters; names and values never enter public configuration.
#[derive(Clone, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct IndexerParameter {
    pub name: String,
    pub value: String,
}

#[derive(Default)]
pub struct IndexerAccess<'a> {
    pub api_key: Option<&'a str>,
    /// Feed-only secret sent as a Cookie header; never logged, echoed or stored in releases.
    pub cookie: Option<&'a str>,
    pub tv_parameters: &'a [IndexerParameter],
    pub movie_parameters: &'a [IndexerParameter],
    /// Tracker API account (`filelist`, `hdbits`, `passthepopcorn`, `torrentpotato`): the user name and
    /// the passkey / API key. Never logged, echoed or stored in releases.
    pub username: Option<&'a str>,
    pub password: Option<&'a str>,
}
impl<'a> IndexerAccess<'a> {
    pub(super) fn validate(&self) -> bool {
        self.api_key.is_none_or(|key| {
            !key.is_empty() && key.len() <= 4096 && !key.chars().any(char::is_control)
        }) && self.cookie.is_none_or(valid_cookie)
            && valid_parameters(self.tv_parameters)
            && valid_parameters(self.movie_parameters)
    }

    /// Tracker requests: an API key (BroadcastheNet, Torrentleech), an account pair, a cookie and
    /// feed-style parameters (numeric names allowed: IPTorrents selects categories with them).
    pub(super) fn validate_tracker(&self, kind: super::TrackerKind) -> bool {
        let text = |s: &str| !s.is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control);
        self.api_key.is_none_or(text)
            && self.username.is_none_or(|s| {
                text(s) || (kind == super::TrackerKind::Torrentpotato && s.is_empty())
            })
            && self.password.is_none_or(text)
            && self.cookie.is_none_or(valid_cookie)
            && valid_tracker_parameters(self.tv_parameters)
            && valid_tracker_parameters(self.movie_parameters)
    }

    /// Feed requests use the generic parameter rules and never an API key.
    pub(super) fn validate_feed(&self) -> bool {
        self.api_key.is_none()
            && self.cookie.is_none_or(valid_cookie)
            && valid_feed_parameters(self.tv_parameters)
            && valid_feed_parameters(self.movie_parameters)
    }

    pub(super) fn from_credentials(credentials: &'a Option<Credentials>) -> Self {
        match credentials {
            Some(Credentials::ApiKey { api_key }) => Self {
                api_key: Some(api_key),
                ..Self::default()
            },
            Some(Credentials::Indexer {
                api_key,
                tv_parameters,
                movie_parameters,
            }) => Self {
                api_key: api_key.as_deref(),
                tv_parameters,
                movie_parameters,
                ..Self::default()
            },
            Some(Credentials::Feed {
                cookie,
                tv_parameters,
                movie_parameters,
            }) => Self {
                cookie: cookie.as_deref(),
                tv_parameters,
                movie_parameters,
                ..Self::default()
            },
            Some(Credentials::UsernamePassword { username, password }) => Self {
                username: Some(username),
                password: Some(password),
                ..Self::default()
            },
            None => Self::default(),
        }
    }
}
/// Visible ASCII (and space) only: no control characters can reach a request header.
fn valid_cookie(value: &str) -> bool {
    !value.is_empty() && value.len() <= 4096 && value.bytes().all(|b| (0x20..=0x7e).contains(&b))
}
fn valid_parameters(parameters: &[IndexerParameter]) -> bool {
    valid_parameters_except(parameters, TORZNAB_RESERVED)
}
/// A feed has no Torznab vocabulary to protect, so only the generic name/value rules apply.
fn valid_feed_parameters(parameters: &[IndexerParameter]) -> bool {
    valid_parameters_except(parameters, &[])
}
const TORZNAB_RESERVED: &[&str] = &[
    "t",
    "apikey",
    "api_key",
    "api-key",
    "cat",
    "categories",
    "q",
    "title",
    "tvdbid",
    "tvmazeid",
    "rid",
    "rageid",
    "imdbid",
    "imdbtitle",
    "imdbyear",
    "tmdbid",
    "traktid",
    "doubanid",
    "year",
    "season",
    "ep",
    "episode",
    "offset",
    "limit",
    "extended",
    "o",
    "attrs",
    "id",
    "r",
];
/// Tracker feeds additionally accept names that start with a digit (category selectors).
fn valid_tracker_parameters(parameters: &[IndexerParameter]) -> bool {
    valid_named_parameters(parameters, &[], true)
}
fn valid_parameters_except(parameters: &[IndexerParameter], reserved: &[&str]) -> bool {
    valid_named_parameters(parameters, reserved, false)
}
fn valid_named_parameters(
    parameters: &[IndexerParameter],
    reserved: &[&str],
    digit_first: bool,
) -> bool {
    let mut names = std::collections::BTreeSet::new();
    parameters.len() <= 16
        && parameters.iter().all(|p| {
            let name = p.name.to_ascii_lowercase();
            !name.is_empty()
                && name.len() <= 64
                && (name.as_bytes()[0].is_ascii_alphabetic()
                    || (digit_first && name.as_bytes()[0].is_ascii_digit()))
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
                && !reserved.contains(&name.as_str())
                && names.insert(name)
                && p.value.len() <= 1024
                && !p.value.chars().any(char::is_control)
        })
}
impl Credentials {
    pub(crate) fn valid(&self, implementation: &str) -> bool {
        if matches!(
            implementation,
            "torrentblackhole" | "usenetblackhole" | "pneumatic"
        ) {
            return false;
        }
        let valid = |s: &str| !s.is_empty() && s.len() <= 4096 && !s.chars().any(char::is_control);
        if serde_json::to_vec(self).map_or(true, |v| v.len() > 16355) {
            return false;
        }
        match self {
            // Transmission, NZBGet, the cookie-based torrent feed and the basic-auth label clients do not
            // take an API key (Aria2's RPC secret and Deluge's Web UI password are API-key credentials).
            Self::ApiKey { api_key } => {
                !matches!(
                    implementation,
                    "transmission"
                        | "vuze"
                        | "nzbget"
                        | "torrentrss"
                        | "nyaa"
                        | "fanzub"
                        | "iptorrents"
                        | "filelist"
                        | "hdbits"
                        | "passthepopcorn"
                        | "torrentpotato"
                        | "rtorrent"
                        | "utorrent"
                        | "flood"
                        | "downloadstation"
                        | "rqbit"
                        | "freebox"
                        | "hadouken"
                        | "usenetdownloadstation"
                ) && valid(api_key)
            }
            Self::Feed {
                cookie,
                tv_parameters,
                movie_parameters,
            } => {
                matches!(
                    implementation,
                    "torrentrss" | "nyaa" | "fanzub" | "iptorrents"
                ) && cookie.as_deref().is_none_or(valid_cookie)
                    && (cookie.is_some()
                        || !tv_parameters.is_empty()
                        || !movie_parameters.is_empty())
                    && if implementation == "iptorrents" {
                        valid_tracker_parameters(tv_parameters)
                            && valid_tracker_parameters(movie_parameters)
                    } else {
                        valid_feed_parameters(tv_parameters)
                            && valid_feed_parameters(movie_parameters)
                    }
            }
            Self::Indexer {
                api_key,
                tv_parameters,
                movie_parameters,
            } => {
                matches!(implementation, "torznab" | "newznab")
                    && api_key.as_ref().is_none_or(|key| valid(key))
                    && (api_key.is_some()
                        || !tv_parameters.is_empty()
                        || !movie_parameters.is_empty())
                    && valid_parameters(tv_parameters)
                    && valid_parameters(movie_parameters)
            }
            Self::UsernamePassword { username, password } => {
                matches!(
                    implementation,
                    "qbittorrent"
                        | "sabnzbd"
                        | "transmission"
                        | "vuze"
                        | "nzbget"
                        | "filelist"
                        | "hdbits"
                        | "passthepopcorn"
                        | "torrentpotato"
                        | "rtorrent"
                        | "utorrent"
                        | "flood"
                        | "downloadstation"
                        | "rqbit"
                        | "freebox"
                        | "hadouken"
                        | "usenetdownloadstation"
                ) && (valid(username) || (implementation == "torrentpotato" && username.is_empty()))
                    && valid(password)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ptp_readiness_distinguishes_blank_user_and_locked_settings() {
        let key = CredentialKey::from_hex(&"ab".repeat(32)).unwrap();
        for (name, missing) in [("", true), ("  ", true), ("fixture", false)] {
            let account = Credentials::UsernamePassword {
                username: name.into(),
                password: "fixture".into(),
            };
            let envelope = key.seal("fixture", "passthepopcorn", &account).unwrap();
            assert_eq!(key.ptp_user_missing("fixture", &envelope).unwrap(), missing);
            assert!(key.ptp_user_missing("other", &envelope).is_err());
        }
    }

    #[test]
    fn private_indexer_parameters_validate_and_roundtrip_without_changing_old_credentials() {
        let key = CredentialKey::from_hex(&"ab".repeat(32)).unwrap();
        let input = r#"{"kind":"indexer","api_key":null,"tv_parameters":[{"name":"passkey","value":"PRIVATE_QUERY_SENTINEL"}]}"#;
        let credentials: Credentials = serde_json::from_str(input).unwrap();
        assert!(credentials.valid("torznab"));
        assert!(!credentials.valid("qbittorrent"));
        let bytes = key.seal("provider", "torznab", &credentials).unwrap();
        assert!(
            !bytes
                .windows(b"PRIVATE_QUERY_SENTINEL".len())
                .any(|w| w == b"PRIVATE_QUERY_SENTINEL")
        );
        let opened = Some(key.open("provider", "torznab", &bytes).unwrap());
        let access = IndexerAccess::from_credentials(&opened);
        assert!(access.validate());
        assert_eq!(access.tv_parameters[0].value, "PRIVATE_QUERY_SENTINEL");
        assert!(access.movie_parameters.is_empty());
        let old: Credentials =
            serde_json::from_str(r#"{"kind":"api_key","api_key":"old-key"}"#).unwrap();
        let old_bytes = key.seal("provider", "torznab", &old).unwrap();
        let old = Some(key.open("provider", "torznab", &old_bytes).unwrap());
        assert_eq!(
            IndexerAccess::from_credentials(&old).api_key,
            Some("old-key")
        );
        for reserved in [
            "T",
            "apiKey",
            "API_KEY",
            "q",
            "cat",
            "offset",
            "limit",
            "imdbtitle",
            "imdbyear",
            "tvdbid",
        ] {
            assert!(!valid_parameters(&[IndexerParameter {
                name: reserved.into(),
                value: "private".into()
            }]));
        }
        assert!(!valid_parameters(&[
            IndexerParameter {
                name: "passkey".into(),
                value: "first".into()
            },
            IndexerParameter {
                name: "PASSKEY".into(),
                value: "second".into()
            }
        ]));
        assert!(!valid_parameters(&[IndexerParameter {
            name: "filter".into(),
            value: "x".repeat(1025)
        }]));
        assert!(valid_parameters(&[IndexerParameter {
            name: "filter".into(),
            value: String::new()
        }]));
        let too_many = (0..17)
            .map(|n| IndexerParameter {
                name: format!("filter{n}"),
                value: String::new(),
            })
            .collect::<Vec<_>>();
        assert!(!valid_parameters(&too_many));
        let large = Credentials::Indexer {
            api_key: Some("x".repeat(4096)),
            tv_parameters: (0..16)
                .map(|n| IndexerParameter {
                    name: format!("filter{n}"),
                    value: "x".repeat(1024),
                })
                .collect(),
            movie_parameters: vec![],
        };
        assert!(
            !large.valid("newznab"),
            "Complete serialized payload must still fit the existing 16 KiB authenticated envelope"
        );
    }
    #[test]
    fn credentials_are_authenticated_randomized_and_identity_bound() {
        let key = CredentialKey::from_hex(&"ab".repeat(32)).unwrap();
        let wrong = CredentialKey::from_hex(&"cd".repeat(32)).unwrap();
        let secret = Credentials::ApiKey {
            api_key: "sentinel-provider-secret".into(),
        };
        let first = key.seal("id-one", "torznab", &secret).unwrap();
        let second = key.seal("id-one", "torznab", &secret).unwrap();
        assert_ne!(
            first, second,
            "Fresh nonces prevent repeated plaintext producing identical envelopes"
        );
        assert!(!first.windows(24).any(|w| w == b"sentinel-provider-secret"));
        assert!(matches!(
            key.open("id-one", "torznab", &first),
            Ok(Credentials::ApiKey { .. })
        ));
        assert!(wrong.open("id-one", "torznab", &first).is_err());
        assert!(key.open("id-two", "torznab", &first).is_err());
        assert!(key.open("id-one", "newznab", &first).is_err());
        let mut tampered = first.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(key.open("id-one", "torznab", &tampered).is_err());
        let mut unknown = first;
        unknown[0] = 2;
        assert!(key.open("id-one", "torznab", &unknown).is_err());
        assert!(CredentialKey::from_hex(&"z".repeat(64)).is_err());
        assert!(CredentialKey::from_hex("short").is_err());
    }
    #[test]
    fn release_envelopes_are_bounded_randomized_and_purpose_separated() {
        let key = CredentialKey::from_hex(&"ab".repeat(32)).unwrap();
        let wrong = CredentialKey::from_hex(&"cd".repeat(32)).unwrap();
        let context = "candidate/indexer/1/client/1/tv";
        let private = b"https://owned.invalid/torrent?passkey=private-release-key";
        let first = key.seal_release(context, private).unwrap();
        assert_ne!(
            first,
            key.seal_release(context, private).unwrap(),
            "fresh nonces protect repeated pending payloads"
        );
        assert_eq!(key.open_release(context, &first).unwrap(), private);
        assert!(!first.windows(private.len()).any(|w| w == private));
        assert!(
            key.open_release("candidate/indexer/1/client/1/movies", &first)
                .is_err()
        );
        assert!(wrong.open_release(context, &first).is_err());
        let mut tampered = first.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(key.open_release(context, &tampered).is_err());
        assert!(key.open("id", "torznab", &first).is_err());
        let credentials = key
            .seal(
                "id",
                "torznab",
                &Credentials::ApiKey {
                    api_key: "secret".into(),
                },
            )
            .unwrap();
        assert!(
            key.open_release(context, &credentials).is_err(),
            "credential envelopes cannot be repurposed as release payloads"
        );
        assert!(key.seal_release(context, &vec![0; 65537]).is_err());
    }
    #[test]
    fn feed_credentials_are_sealed_owner_bound_and_header_safe() {
        let key = CredentialKey::from_hex(&"ab".repeat(32)).unwrap();
        let input = r#"{"kind":"feed","cookie":"uid=1; pass=PRIVATE_COOKIE_SENTINEL","tv_parameters":[{"name":"cat","value":"PRIVATE_PARAMETER_SENTINEL"}]}"#;
        let credentials: Credentials = serde_json::from_str(input).unwrap();
        assert!(credentials.valid("torrentrss"));
        for other in ["torznab", "newznab", "qbittorrent"] {
            assert!(!credentials.valid(other), "{other}");
        }
        let sealed = key.seal("feed-id", "torrentrss", &credentials).unwrap();
        for secret in [
            b"PRIVATE_COOKIE_SENTINEL".as_slice(),
            b"PRIVATE_PARAMETER_SENTINEL".as_slice(),
        ] {
            assert!(!sealed.windows(secret.len()).any(|w| w == secret));
        }
        assert!(key.open("feed-id", "torznab", &sealed).is_err());
        let opened = Some(key.open("feed-id", "torrentrss", &sealed).unwrap());
        let access = IndexerAccess::from_credentials(&opened);
        assert_eq!(access.cookie, Some("uid=1; pass=PRIVATE_COOKIE_SENTINEL"));
        assert_eq!(access.api_key, None);
        assert!(access.validate_feed());
        // `cat` is a Torznab-reserved name, but plain feeds have no such vocabulary.
        assert!(!access.validate());
        // Native credential kinds never validate for a feed.
        for kind in [
            r#"{"kind":"api_key","api_key":"k"}"#,
            r#"{"kind":"indexer","api_key":"k"}"#,
            r#"{"kind":"username_password","username":"u","password":"p"}"#,
        ] {
            let credentials: Credentials = serde_json::from_str(kind).unwrap();
            assert!(!credentials.valid("torrentrss"), "{kind}");
        }
        for bad_cookie in ["", "a\r\nb", "tab\there", "caf\u{e9}", &"x".repeat(4097)] {
            let credentials = Credentials::Feed {
                cookie: Some(bad_cookie.to_string()),
                tv_parameters: vec![],
                movie_parameters: vec![],
            };
            assert!(!credentials.valid("torrentrss"), "{bad_cookie:?}");
        }
        let empty = Credentials::Feed {
            cookie: None,
            tv_parameters: vec![],
            movie_parameters: vec![],
        };
        assert!(
            !empty.valid("torrentrss"),
            "an empty credential is not a credential"
        );
    }
}
