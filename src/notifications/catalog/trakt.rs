//! Import receipts only. An empty seasons list could collect an entire show,
//! so reject incomplete payloads before constructing the request.
use super::{
    BOTH, Build, Config, EventKind, Field, Implementation, ImplementationKind, MediaDomain,
    Message, Outgoing,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const MAX_EPISODES: usize = 1000;

pub(super) fn implementation() -> Implementation {
    Implementation {
        name: "trakt",
        label: "Trakt",
        description: "Collect imported episodes and movies. Save the Trakt client id, then connect the account (renewed automatically) or paste a user token. Test reads account settings only. No collection removals.",
        kind: ImplementationKind::LibraryUpdate,
        domains: BOTH,
        fields: || {
            vec![
                Field::secret("client_id", "Trakt client ID").required(),
                Field::secret("client_secret", "Trakt client secret").help(
                    "Optional. Sent only when authorizing and renewing the account connection.",
                ),
                Field::secret("access_token", "Trakt OAuth user access token").help(
                    "Optional static token, used only while the notification has no account connection.",
                ),
            ]
        },
        build: Build::CheckedHttp(build, |c, m, _, body| accepted(c, m, body)),
    }
}

fn positive(value: &Value) -> Result<u64, &'static str> {
    value
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or("trakt_missing_identity")
}

fn build(config: &Config<'_>, m: &Message) -> Result<Vec<Outgoing>, &'static str> {
    let request = match m.kind {
        EventKind::Test => Outgoing::get("https://api.trakt.tv/users/settings"),
        EventKind::Import | EventKind::ImportComplete => {
            let payload = match m.domain {
                MediaDomain::Movies => {
                    json!({"movies":[{"ids":{"tmdb":positive(&m.json["movie"]["tmdbId"])?}}]})
                }
                MediaDomain::Tv => {
                    let id = positive(&m.json["series"]["tvdbId"])?;
                    let episodes = m.json["episodes"]
                        .as_array()
                        .filter(|v| (1..=MAX_EPISODES).contains(&v.len()))
                        .ok_or("trakt_missing_episodes")?;
                    let mut groups = BTreeMap::<u64, BTreeSet<u64>>::new();
                    for episode in episodes {
                        let season = episode["seasonNumber"]
                            .as_u64()
                            .ok_or("trakt_missing_identity")?;
                        if !groups
                            .entry(season)
                            .or_default()
                            .insert(positive(&episode["episodeNumber"])?)
                        {
                            return Err("trakt_duplicate_episode");
                        }
                    }
                    let seasons = groups
                        .into_iter()
                        .map(|(season, numbers)| {
                            let entries = numbers
                                .into_iter()
                                .map(|n| json!({"number":n}))
                                .collect::<Vec<_>>();
                            json!({"number":season,"episodes":entries})
                        })
                        .collect::<Vec<_>>();
                    json!({"shows":[{"ids":{"tvdb":id},"seasons":seasons}]})
                }
            };
            Outgoing::post_json("https://api.trakt.tv/sync/collection", payload)
        }
        _ => return Ok(vec![]),
    };
    Ok(vec![
        request
            .header("trakt-api-version", "2")
            .header(
                "trakt-api-key",
                config.opt("client_id").ok_or("missing_credentials")?,
            )
            .header(
                "Authorization",
                format!(
                    "Bearer {}",
                    config.opt("access_token").ok_or("missing_credentials")?
                ),
            ),
    ])
}

fn accepted(_config: &Config<'_>, m: &Message, body: &Value) -> bool {
    if m.kind == EventKind::Test {
        return body["user"]["username"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty());
    }
    let (kind, expected) = match m.domain {
        MediaDomain::Movies => ("movies", 1),
        MediaDomain::Tv => (
            "episodes",
            m.json["episodes"].as_array().map_or(0, Vec::len) as u64,
        ),
    };
    expected > 0
        && body["not_found"].as_object().is_some_and(|missing| {
            missing
                .values()
                .all(|v| v.as_array().is_some_and(Vec::is_empty))
        })
        && ["added", "updated", "existing"]
            .into_iter()
            .try_fold(0u64, |sum, key| sum.checked_add(body[key][kind].as_u64()?))
            == Some(expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::{events::test_message, transport::Body};
    #[test]
    fn trakt_groups_exact_episodes_and_refuses_partial_acknowledgement() {
        let settings = BTreeMap::new();
        let secrets = BTreeMap::from([
            ("client_id".into(), "client".into()),
            ("access_token".into(), "token".into()),
        ]);
        let config = Config {
            settings: &settings,
            secrets: &secrets,
        };
        let mut m = test_message(MediaDomain::Tv);
        m.kind = EventKind::Import;
        m.json = json!({"series":{"tvdbId":7},"episodes":[{"seasonNumber":1,"episodeNumber":2},{"seasonNumber":0,"episodeNumber":3},{"seasonNumber":1,"episodeNumber":1}]});
        let requests = build(&config, &m).unwrap();
        let Body::Json(body) = &requests[0].body else {
            panic!("expected JSON")
        };
        assert_eq!(
            body,
            &json!({"shows":[{"ids":{"tvdb":7},"seasons":[{"number":0,"episodes":[{"number":3}]},{"number":1,"episodes":[{"number":1},{"number":2}]}]}]})
        );
        let mut ack = json!({"added":{"episodes":1},"updated":{"episodes":1},"existing":{"episodes":1},"not_found":{"shows":[]}});
        assert!(accepted(&config, &m, &ack));
        ack["not_found"]["shows"] = json!([{}]);
        assert!(!accepted(&config, &m, &ack));
        ack["not_found"]["shows"] = json!([]);
        ack["updated"]["episodes"] = json!(0);
        assert!(!accepted(&config, &m, &ack));
        for episodes in [
            json!([]),
            json!([{"seasonNumber":0}]),
            json!([{"seasonNumber":1,"episodeNumber":1},{"seasonNumber":1,"episodeNumber":1}]),
        ] {
            m.json["episodes"] = episodes;
            assert!(build(&config, &m).is_err());
        }
        m.kind = EventKind::FileDelete;
        assert!(build(&config, &m).unwrap().is_empty());
    }
}
