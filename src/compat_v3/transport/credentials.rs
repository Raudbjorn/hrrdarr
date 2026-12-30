//! Native credentials are sealed as a unit. A masked edit retains the entire
//! bundle and cannot silently replace one piece with a placeholder.
use super::*;
use crate::library::Change;
use native::{Credentials, IndexerParameter};
use std::collections::BTreeMap;

pub(in crate::v3) const MASK: &str = "********";
const PRIVATE: &[&str] = &[
    "username",
    "password",
    "apiKey",
    "cookie",
    "additionalParameters",
    "appId",
    "appToken",
    "secretToken",
    "passkey",
    "user",
    "aPIUser",
    "aPIKey",
];

pub(in crate::v3) fn mask(row: &mut Value) -> Result<()> {
    for field in row["fields"].as_array_mut().ok_or_else(unavailable)? {
        if field["name"].as_str().is_some_and(|n| PRIVATE.contains(&n)) {
            field["value"] = json!(MASK);
        }
    }
    Ok(())
}

pub(super) fn read(
    fields: &mut BTreeMap<String, Value>,
    key: &str,
    tv: bool,
    saved: bool,
) -> Result<Change<Credentials>> {
    let mut secrets = BTreeMap::new();
    let mut masked = false;
    for &name in PRIVATE {
        if let Some(value) = fields.remove(name).filter(|v| !v.is_null() && v != "") {
            let raw = value.as_str().ok_or_else(invalid)?;
            if raw == MASK {
                masked = true;
            } else {
                secrets.insert(name, raw.to_owned());
            }
        }
    }
    // A private feed query is never part of the publicly visible endpoint.
    if matches!(key, "iptorrents" | "torrentrss")
        && let Some(url) = fields.get_mut("baseUrl")
        && let Some((base, query)) = url.as_str().and_then(|s| s.split_once('?'))
    {
        if query.contains('#') || query == MASK {
            return Err(invalid());
        }
        secrets.insert("additionalParameters", query.into());
        *url = json!(base);
    }
    // Existing providers may return several masked fields alongside one new
    // secret. Keep the masks as the stored credentials and persist only the
    // new secret; a mask-only edit remains a no-op.
    if masked && !saved {
        return Err(invalid());
    }
    if secrets.is_empty() {
        return Ok(Change::Missing);
    }

    let credentials = if matches!(
        key,
        "torznab" | "newznab" | "torrentrss" | "nyaa" | "iptorrents"
    ) {
        let mut tv_parameters = Vec::new();
        let mut movie_parameters = Vec::new();
        if let Some(raw) = secrets.remove("additionalParameters") {
            let params = if tv {
                &mut tv_parameters
            } else {
                &mut movie_parameters
            };
            for (name, value) in
                url::form_urlencoded::parse(raw.trim_start_matches(['?', '&']).as_bytes())
            {
                if params.len() == 16 || value == MASK {
                    return Err(invalid());
                }
                params.push(IndexerParameter {
                    name: name.into_owned(),
                    value: value.into_owned(),
                });
            }
        }
        if matches!(key, "torznab" | "newznab") {
            Credentials::Indexer {
                api_key: secrets.remove("apiKey"),
                tv_parameters,
                movie_parameters,
            }
        } else {
            Credentials::Feed {
                cookie: secrets.remove("cookie"),
                tv_parameters,
                movie_parameters,
            }
        }
    } else if let Some(api_key) = secrets.remove(match key {
        "aria2" => "secretToken",
        "deluge" => "password",
        "hdbits" => "", // HDBits binds the API key to an account name.
        _ => "apiKey",
    }) {
        Credentials::ApiKey { api_key }
    } else {
        let (user, password) = match key {
            "freebox" => ("appId", "appToken"),
            "filelist" => ("username", "passkey"),
            "hdbits" => ("username", "apiKey"),
            "passthepopcorn" => ("aPIUser", "aPIKey"),
            "torrentpotato" => ("user", "passkey"),
            _ => ("username", "password"),
        };
        let username = match secrets.remove(user) {
            None if key == "torrentpotato" => String::new(),
            v => v.ok_or_else(invalid)?,
        };
        Credentials::UsernamePassword {
            username,
            password: secrets.remove(password).ok_or_else(invalid)?,
        }
    };
    if !secrets.is_empty() || !credentials.valid(key) {
        return Err(invalid());
    }
    Ok(Change::Value(credentials))
}
