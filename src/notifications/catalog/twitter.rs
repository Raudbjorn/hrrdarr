//! X v2 user-context notifications. Private messages and public posts have
//! distinct settings and endpoints. Never fall back from one to the other.
use super::{
    BOTH, Build, Config, EventKind, Field, Implementation, ImplementationKind, MediaDomain,
    Message, Outgoing, SettingValue,
};
use crate::notifications::x_auth;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn implementation() -> Implementation {
    Implementation {
        name: "twitter",
        label: "Twitter / X",
        description: "Save your X app's client ID and callback URL, then connect the account (renewed automatically), or paste an OAuth 2.0 user token. Test looks up the account only. Public mode posts event names and library titles publicly.",
        kind: ImplementationKind::Message,
        domains: BOTH,
        fields: || {
            vec![
                Field::secret("client_id", "X OAuth 2.0 client ID").help(
                    "Use an OAuth 2.0 client. Legacy OAuth 1.0a credentials cannot be reused. Reconnect the account.",
                ),
                Field::secret("client_secret", "X OAuth 2.0 client secret").help(
                    "Only for a confidential client (web app, automated app or bot); sent when connecting and renewing.",
                ),
                Field::text("redirect_uri", "Callback URL")
                    .max_length(x_auth::MAX_REDIRECT_URI_BYTES)
                    .help(
                        "A callback URL registered for the X app, for example this server's address ending in /. Needed to connect the account.",
                    ),
                Field::secret("access_token", "OAuth 2.0 user token").help(
                    "Optional static token, used only while the notification has no account connection. It is not renewed.",
                ),
                Field::select("delivery", "Delivery", "direct", &["direct", "public"]),
                Field::text("recipient_id", "Direct message recipient user ID")
                    .help("Numeric X user ID, direct mode only."),
                Field::text("mention", "Public mention")
                    .help("Optional handle without @, public mode only."),
            ]
        },
        build: Build::CheckedHttp(build, |c, m, _, body| {
            accepted(c, m, body).then_some(()).ok_or("invalid_receipt")
        }),
    }
}

fn id(value: &str) -> bool {
    (1..=19).contains(&value.len())
        && !value.starts_with('0')
        && value.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn validate(settings: &BTreeMap<String, SettingValue>) -> Result<(), &'static str> {
    let secrets = BTreeMap::new();
    let c = Config {
        settings,
        secrets: &secrets,
    };
    if c.opt("redirect_uri")
        .is_some_and(|u| !x_auth::redirect_ok(u))
    {
        return Err(
            "Callback URL must be an absolute http(s) URL without user name, password or fragment",
        );
    }
    match c.text("delivery") {
        "direct" if c.opt("mention").is_none() && id(c.text("recipient_id")) => Ok(()),
        "public"
            if c.opt("recipient_id").is_none()
                && c.text("mention").len() <= 15
                && c.text("mention")
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_') =>
        {
            Ok(())
        }
        _ => Err(
            "Direct delivery requires only a numeric recipient ID. Public delivery accepts only an optional handle without @.",
        ),
    }
}

fn build(c: &Config<'_>, m: &Message) -> Result<Vec<Outgoing>, &'static str> {
    validate(c.settings).map_err(|_| "invalid_recipient")?;
    let request = if m.kind == EventKind::Test {
        Outgoing::get("https://api.x.com/2/users/me")
    } else {
        if m.kind == EventKind::Rename {
            return Ok(vec![]);
        }
        let endpoint = match c.text("delivery") {
            "direct" => format!(
                "https://api.x.com/2/dm_conversations/with/{}/messages",
                c.text("recipient_id")
            ),
            "public" => "https://api.x.com/2/tweets".into(),
            _ => return Err("invalid_recipient"),
        };
        // Freeform event bodies can contain paths, diagnostic messages and
        // release names. Use only the event label and a sanitized title.
        let mut text = c
            .opt("mention")
            .map(|s| format!("@{s} "))
            .unwrap_or_default();
        text.push_str(&m.title);
        let key = match m.domain {
            MediaDomain::Tv => "series",
            MediaDomain::Movies => "movie",
        };
        if let Some(title) = m.json[key]["title"].as_str() {
            text.push_str(" - ");
            text.extend(title.chars().take(140).map(|ch| {
                if ch.is_alphanumeric() || " '-(),".contains(ch) {
                    ch
                } else {
                    ' '
                }
            }));
        }
        // Two weighted units per scalar is conservative for the 280-unit limit.
        let text = text.chars().take(140).collect::<String>();
        Outgoing::post_json(endpoint, json!({"text":text}))
    };
    Ok(vec![request.header(
        "Authorization",
        format!(
            "Bearer {}",
            c.opt("access_token").ok_or("missing_credentials")?
        ),
    )])
}

fn accepted(config: &Config<'_>, m: &Message, body: &Value) -> bool {
    let identifier = match (m.kind, config.text("delivery")) {
        (EventKind::Test, _) | (_, "public") => "id",
        (_, "direct") => "dm_event_id",
        _ => return false,
    };
    body.get("errors").is_none() && body["data"][identifier].as_str().is_some_and(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::events::test_message;

    #[test]
    fn twitter_requires_the_receipt_for_the_selected_operation() {
        let secrets = BTreeMap::new();
        let mut message = test_message(MediaDomain::Tv);
        let regular = json!({"data":{"id":"123"}});
        let dm = json!({"data":{"dm_event_id":"123"}});
        for delivery in ["public", "direct"] {
            let settings =
                BTreeMap::from([("delivery".into(), SettingValue::Text(delivery.into()))]);
            let config = Config {
                settings: &settings,
                secrets: &secrets,
            };
            message.kind = EventKind::Test;
            assert!(accepted(&config, &message, &regular));
            assert!(!accepted(&config, &message, &dm));
            message.kind = EventKind::Add;
            assert_eq!(accepted(&config, &message, &regular), delivery == "public");
            assert_eq!(accepted(&config, &message, &dm), delivery == "direct");
            assert!(!accepted(
                &config,
                &message,
                &json!({"data":{"id":"1","dm_event_id":"1"},"errors":[{}]})
            ));
        }
    }
}
