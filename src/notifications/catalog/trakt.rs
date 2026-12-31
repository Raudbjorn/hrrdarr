//! Trakt collection writes: imports collect, movie file deletions and owner deletions remove, and a
//! series add collects the whole show, as Sonarr and Radarr do. Episode lists must be complete and
//! exact: an empty seasons list would address an entire show, so incomplete payloads fail before
//! any request (only the deliberate whole-show add and delete omit seasons). TV file deletions are
//! not handled yet (no episode identities in the event). Every write's receipt is checked.
use super::{
    BOTH, Build, Config, EventKind, Field, Implementation, ImplementationKind, MediaDomain,
    Message, Outgoing,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAX_EPISODES: usize = 1000;

pub(super) fn implementation() -> Implementation {
    Implementation {
        name: "trakt",
        label: "Trakt",
        description: "Collect imported episodes and movies and added series; remove deleted series and movies, and the episodes and movies of deleted files, from the collection. Save the Trakt client id, then connect the account (renewed automatically) or paste a user token. Test reads account settings only.",
        kind: ImplementationKind::LibraryUpdate,
        domains: BOTH,
        fields: || {
            vec![
                Field::secret("client_id", "Trakt client ID").required(),
                Field::secret("client_secret", "Trakt client secret")
                    .help("Optional. Sent only when authorizing and renewing the account connection."),
                Field::secret("access_token", "Trakt OAuth user access token").help(
                    "Optional static token, used only while the notification has no account connection.",
                ),
            ]
        },
        build: Build::CheckedHttp(build, |c, m, _, body| {
            accepted(c, m, body).then_some(()).ok_or("invalid_receipt")
        }),
    }
}

fn positive(value: &Value) -> Result<u64, &'static str> {
    value
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or("trakt_missing_identity")
}

/// How Trakt's answer to one request is checked before the delivery counts.
enum Receipt {
    /// Test: the account settings name a user.
    Account,
    /// `sync/collection`: nothing unknown, and the added, updated and existing counts of `kind`
    /// sum to `count` (any sum for a whole show, whose episode count is Trakt's).
    Collected {
        kind: &'static str,
        count: Option<u64>,
    },
    /// `sync/collection/remove`: nothing unknown and at most `count` of `kind` removed (any number
    /// for a whole show). Removing what is not collected removes nothing and still succeeds.
    Removed {
        kind: &'static str,
        count: Option<u64>,
    },
}

/// Trakt's media_type is the source medium, not the movies/shows envelope.
fn collected(mut item: Value, file: &Value) -> Value {
    let info = &file["mediaInfo"];
    let quality = file["quality"].as_str().unwrap_or_default();
    let medium = match quality.split('-').next() {
        Some("WEBDL" | "WEBRip") => Some("digital"),
        Some("Bluray" | "Remux" | "BR") => Some("bluray"),
        Some("DVD") => Some("dvd"),
        _ => None,
    };
    let height = info["resolution"]
        .as_str()
        .and_then(|s| s.split_once('x'))
        .map(|(_, h)| h)
        .or_else(|| quality.split_once('-')?.1.split_once('p').map(|(h, _)| h));
    let interlaced = info["scanType"] == "Interlaced";
    let resolution = match height {
        Some("2160") => Some("uhd_4k"),
        Some("1080") => Some(if interlaced { "hd_1080i" } else { "hd_1080p" }),
        Some("720") => Some("hd_720p"),
        Some("576") => Some(if interlaced { "sd_576i" } else { "sd_576p" }),
        Some("480") => Some(if interlaced { "sd_480i" } else { "sd_480p" }),
        _ => None,
    };
    let hdr = match info["videoDynamicRangeType"].as_str() {
        Some("DV" | "DV SDR") => Some("dolby_vision"),
        Some("HDR10" | "DV HDR10") => Some("hdr10"),
        Some("HDR10Plus" | "DV HDR10Plus") => Some("hdr10_plus"),
        Some("HLG" | "DV HLG") => Some("hlg"),
        _ => None,
    };
    let codec = info["audioCodec"]
        .as_str()
        .or_else(|| info["audioFormat"].as_str());
    let audio = match codec.map(str::to_ascii_lowercase).as_deref() {
        Some("ac3" | "ac-3") => Some("dolby_digital"),
        Some("eac3" | "e-ac-3") => Some("dolby_digital_plus"),
        Some("truehd") => Some("dolby_truehd"),
        Some("eac3 atmos") => Some("dolby_digital_plus_atmos"),
        Some("truehd atmos") => Some("dolby_atmos"),
        Some("dts" | "dts-es") => Some("dts"),
        Some("dts-hd ma") => Some("dts_ma"),
        Some("dts-hd hra") => Some("dts_hr"),
        Some("dts-x") => Some("dts_x"),
        Some("mp3") => Some("mp3"),
        Some("mp2") => Some("mp2"),
        Some("vorbis") => Some("ogg"),
        Some("wma") => Some("wma"),
        Some("aac") => Some("aac"),
        Some("pcm") => Some("lpcm"),
        Some("flac") => Some("flac"),
        Some("opus") => Some("ogg_opus"),
        _ => None,
    };
    for (key, value) in [
        ("media_type", medium),
        ("resolution", resolution),
        ("hdr", hdr),
        ("audio", audio),
        ("collected_at", file["dateAdded"].as_str()),
    ] {
        if let Some(value) = value {
            item[key] = json!(value);
        }
    }
    if let Some(channels) = info["audioChannels"].as_f64().filter(|n| *n > 0.0) {
        item["audio_channels"] = json!(format!("{channels:.1}"));
    }
    item
}

/// Seasons of exactly the listed episodes, and how many there are. An empty or ambiguous list is
/// refused: a show without seasons would address the whole show.
fn seasons(episodes: &Value, files: &Value) -> Result<(Vec<Value>, u64), &'static str> {
    let episodes = episodes
        .as_array()
        .filter(|v| (1..=MAX_EPISODES).contains(&v.len()))
        .ok_or("trakt_missing_episodes")?;
    let by_id: BTreeMap<_, _> = files["episodeFiles"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|file| Some((file["id"].as_u64()?, file)))
        .collect();
    let mut groups = BTreeMap::<u64, BTreeMap<u64, Value>>::new();
    for episode in episodes {
        let season = episode["seasonNumber"]
            .as_u64()
            .ok_or("trakt_missing_identity")?;
        let number = positive(&episode["episodeNumber"])?;
        let file = episode["episodeFileId"]
            .as_u64()
            .and_then(|id| by_id.get(&id).copied())
            .unwrap_or(&files["episodeFile"]);
        let mut entry = json!({"number":number});
        if file.is_object() {
            entry = collected(entry, file);
        }
        if groups
            .entry(season)
            .or_default()
            .insert(number, entry)
            .is_some()
        {
            return Err("trakt_duplicate_episode");
        }
    }
    let seasons = groups
        .into_iter()
        .map(|(season, numbers)| {
            let entries = numbers.into_values().collect::<Vec<_>>();
            json!({"number":season,"episodes":entries})
        })
        .collect();
    Ok((seasons, episodes.len() as u64))
}

/// The request an event asks for, if any. Sonarr and Radarr collect on import (and Sonarr on
/// series add, for the whole show) and remove on file and owner deletion. A file deleted for an
/// upgrade is not removed: the replacement's import collects the same items again, and the outbox
/// does not order deliveries, so a removal delivered after that import would uncollect them.
/// A TV file deletion removes only the episodes left without a file (`hasFile` false, read when
/// the delivery is built from the event's snapshot, 0171): an episode served by another file,
/// including one a rescan rebound in the same transaction, stays collected. A deletion that left
/// none sends nothing; an event without a snapshot (recorded before 0171, or a file with more
/// episodes than it keeps) fails visibly rather than address the whole show, which a show
/// without seasons would.
fn plan(m: &Message) -> Result<Option<(Outgoing, Receipt)>, &'static str> {
    const COLLECT: &str = "https://api.trakt.tv/sync/collection";
    const REMOVE: &str = "https://api.trakt.tv/sync/collection/remove";
    let upgrade = matches!(m.json["deleteReason"].as_str(), Some("Upgrade" | "upgrade"));
    let request = match (m.domain, m.kind) {
        (_, EventKind::Test) => (
            Outgoing::get("https://api.trakt.tv/users/settings"),
            Receipt::Account,
        ),
        (_, EventKind::FileDelete) if upgrade => return Ok(None),
        (MediaDomain::Movies, EventKind::Import) => {
            let movie = collected(
                json!({"ids":{"tmdb":positive(&m.json["movie"]["tmdbId"])?}}),
                &m.json["movieFile"],
            );
            (
                Outgoing::post_json(COLLECT, json!({"movies":[movie]})),
                Receipt::Collected {
                    kind: "movies",
                    count: Some(1),
                },
            )
        }
        (MediaDomain::Movies, EventKind::FileDelete | EventKind::Delete) => {
            let movie = json!({"movies":[{"ids":{"tmdb":positive(&m.json["movie"]["tmdbId"])?}}]});
            (
                Outgoing::post_json(REMOVE, movie),
                Receipt::Removed {
                    kind: "movies",
                    count: Some(1),
                },
            )
        }
        (MediaDomain::Tv, EventKind::Import | EventKind::ImportComplete) => {
            let ids = json!({"tvdb":positive(&m.json["series"]["tvdbId"])?});
            let (seasons, count) = seasons(&m.json["episodes"], &m.json)?;
            (
                Outgoing::post_json(COLLECT, json!({"shows":[{"ids":ids,"seasons":seasons}]})),
                Receipt::Collected {
                    kind: "episodes",
                    count: Some(count),
                },
            )
        }
        (MediaDomain::Tv, EventKind::FileDelete) => {
            let lost: Vec<Value> = m.json["episodes"]
                .as_array()
                .ok_or("trakt_missing_episodes")?
                .iter()
                .filter(|e| e["hasFile"] != true)
                .cloned()
                .collect();
            if lost.is_empty() {
                return Ok(None);
            }
            let ids = json!({"tvdb":positive(&m.json["series"]["tvdbId"])?});
            let (seasons, count) = seasons(&Value::Array(lost), &Value::Null)?;
            (
                Outgoing::post_json(REMOVE, json!({"shows":[{"ids":ids,"seasons":seasons}]})),
                Receipt::Removed {
                    kind: "episodes",
                    count: Some(count),
                },
            )
        }
        (MediaDomain::Tv, EventKind::Add) => {
            let ids = json!({"tvdb":positive(&m.json["series"]["tvdbId"])?});
            (
                Outgoing::post_json(COLLECT, json!({"shows":[{"ids":ids}]})),
                Receipt::Collected {
                    kind: "episodes",
                    count: None,
                },
            )
        }
        (MediaDomain::Tv, EventKind::Delete) => {
            let ids = json!({"tvdb":positive(&m.json["series"]["tvdbId"])?});
            (
                Outgoing::post_json(REMOVE, json!({"shows":[{"ids":ids}]})),
                Receipt::Removed {
                    kind: "episodes",
                    count: None,
                },
            )
        }
        _ => return Ok(None),
    };
    Ok(Some(request))
}

/// The event is one Trakt deliberately ignores, such as a file retired by an upgrade.
pub(super) fn sends_nothing(m: &Message) -> bool {
    matches!(plan(m), Ok(None))
}

fn build(config: &Config<'_>, m: &Message) -> Result<Vec<Outgoing>, &'static str> {
    let Some((request, _)) = plan(m)? else {
        return Ok(vec![]);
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

fn nothing_unknown(body: &Value) -> bool {
    body["not_found"].as_object().is_some_and(|missing| {
        missing
            .values()
            .all(|v| v.as_array().is_some_and(Vec::is_empty))
    })
}

fn accepted(_config: &Config<'_>, m: &Message, body: &Value) -> bool {
    let Ok(Some((_, receipt))) = plan(m) else {
        return false;
    };
    match receipt {
        Receipt::Account => body["user"]["username"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty()),
        Receipt::Collected { kind, count } => {
            let total = ["added", "updated", "existing"]
                .into_iter()
                .try_fold(0u64, |sum, key| sum.checked_add(body[key][kind].as_u64()?));
            nothing_unknown(body)
                && match (count, total) {
                    (Some(count), Some(total)) => count > 0 && total == count,
                    (None, total) => total.is_some(),
                    (Some(_), None) => false,
                }
        }
        Receipt::Removed { kind, count } => {
            nothing_unknown(body)
                && body["deleted"][kind]
                    .as_u64()
                    .is_some_and(|deleted| count.is_none_or(|count| deleted <= count))
        }
    }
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
        m.kind = EventKind::Rename;
        assert!(build(&config, &m).unwrap().is_empty());
    }

    fn request(m: &Message) -> (String, Value) {
        let settings = BTreeMap::new();
        let secrets = BTreeMap::from([
            ("client_id".into(), "client".into()),
            ("access_token".into(), "token".into()),
        ]);
        let config = Config {
            settings: &settings,
            secrets: &secrets,
        };
        let mut requests = build(&config, m).unwrap();
        assert_eq!(requests.len(), 1);
        let request = requests.remove(0);
        let Body::Json(body) = request.body else {
            panic!("expected JSON")
        };
        (request.url, body)
    }
    #[test]
    fn trakt_collects_4k_hdr_movie_and_1080p_episode_with_file_facts() {
        let mut m = test_message(MediaDomain::Movies);
        m.kind = EventKind::Import;
        m.json = json!({"movie":{"tmdbId":201},"movieFile":{
            "quality":"Bluray-2160p","dateAdded":"2026-01-02T03:04:05Z",
            "mediaInfo":{"resolution":"3840x2160","videoDynamicRangeType":"HDR10",
                         "audioFormat":"truehd","audioChannels":7.1}
        }});
        assert_eq!(
            request(&m).1,
            json!({"movies":[{"ids":{"tmdb":201},
                "media_type":"bluray","resolution":"uhd_4k","hdr":"hdr10",
                "audio":"dolby_truehd","audio_channels":"7.1","collected_at":"2026-01-02T03:04:05Z"
            }]})
        );

        let mut tv = test_message(MediaDomain::Tv);
        tv.kind = EventKind::Import;
        tv.json = json!({"series":{"tvdbId":7},"episodes":[{"seasonNumber":1,"episodeNumber":2}],
            "episodeFile":{"quality":"WEBDL-1080p","mediaInfo":{"resolution":"1920x1080",
                "audioFormat":"aac","audioChannels":2.0,"videoDynamicRangeType":"SDR"}}});
        let episode = json!({"number":2,"media_type":"digital","resolution":"hd_1080p",
                             "audio":"aac","audio_channels":"2.0"});
        assert_eq!(
            request(&tv).1["shows"][0]["seasons"][0]["episodes"][0],
            episode
        );

        tv.kind = EventKind::ImportComplete;
        tv.json["episodes"] = json!([
            {"seasonNumber":1,"episodeNumber":2,"episodeFileId":4},
            {"seasonNumber":1,"episodeNumber":1,"episodeFileId":5}
        ]);
        tv.json["episodeFiles"] = json!([tv.json["episodeFile"],{"id":5,"quality":"DVD"}]);
        tv.json["episodeFiles"][0]["id"] = json!(4);
        tv.json["episodeFile"] = Value::Null;
        assert_eq!(
            request(&tv).1["shows"][0]["seasons"][0]["episodes"],
            json!([{"number":1,"media_type":"dvd"},episode])
        );
    }

    fn receipt(m: &Message, body: Value) -> bool {
        let settings = BTreeMap::new();
        let secrets = BTreeMap::new();
        let config = Config {
            settings: &settings,
            secrets: &secrets,
        };
        accepted(&config, m, &body)
    }

    #[test]
    fn trakt_removes_exactly_what_a_deletion_addresses_and_collects_added_shows() {
        let mut m = test_message(MediaDomain::Tv);
        m.json = json!({"series":{"tvdbId":7},"episodes":[{"seasonNumber":2,"episodeNumber":5}],"deleteReason":"Manual"});
        let remove = "https://api.trakt.tv/sync/collection/remove";
        let none = json!({"movies":[],"shows":[],"seasons":[],"episodes":[],"people":[]});
        // A TV file deletion removes the episodes it left without a file, and only those.
        m.kind = EventKind::FileDelete;
        m.json["episodes"] = json!([
            {"seasonNumber":2,"episodeNumber":5,"hasFile":false},
            {"seasonNumber":2,"episodeNumber":6,"hasFile":true},
            {"seasonNumber":1,"episodeNumber":1,"hasFile":false}
        ]);
        assert_eq!(
            request(&m),
            (
                remove.into(),
                json!({"shows":[{"ids":{"tvdb":7},"seasons":[
                    {"number":1,"episodes":[{"number":1}]},
                    {"number":2,"episodes":[{"number":5}]}
                ]}]})
            )
        );
        assert!(receipt(
            &m,
            json!({"deleted":{"episodes":2},"not_found":none})
        ));
        assert!(receipt(
            &m,
            json!({"deleted":{"episodes":0},"not_found":none})
        ));
        assert!(!receipt(
            &m,
            json!({"deleted":{"episodes":3},"not_found":none})
        ));
        // Every episode still has a file, or the file served none: nothing is sent, before any
        // identity or credential is needed.
        for episodes in [
            json!([{"seasonNumber":2,"episodeNumber":6,"hasFile":true}]),
            json!([]),
        ] {
            m.json["episodes"] = episodes;
            m.json["series"] = Value::Null;
            assert!(plan(&m).unwrap().is_none());
            assert!(sends_nothing(&m));
        }
        m.json["series"] = json!({"tvdbId":7});
        // An event recorded before the snapshot existed does not address the whole show.
        m.json.as_object_mut().unwrap().remove("episodes");
        assert_eq!(plan(&m).err(), Some("trakt_missing_episodes"));
        // An upgrade's old file is still ignored.
        m.json["deleteReason"] = json!("Upgrade");
        assert!(plan(&m).unwrap().is_none());
        m.json["deleteReason"] = json!("Manual");

        m.kind = EventKind::Delete;
        assert_eq!(
            request(&m),
            (remove.into(), json!({"shows":[{"ids":{"tvdb":7}}]}))
        );
        assert!(receipt(
            &m,
            json!({"deleted":{"episodes":40},"not_found":none})
        ));
        assert!(!receipt(&m, json!({"deleted":{},"not_found":none})));
        m.kind = EventKind::Add;
        assert_eq!(
            request(&m),
            (
                "https://api.trakt.tv/sync/collection".into(),
                json!({"shows":[{"ids":{"tvdb":7}}]})
            )
        );
        assert!(receipt(
            &m,
            json!({"added":{"episodes":12},"updated":{"episodes":0},"existing":{"episodes":3},"not_found":none})
        ));
        assert!(!receipt(
            &m,
            json!({"added":{"episodes":12},"existing":{"episodes":3},"not_found":none})
        ));
        m.json["series"]["tvdbId"] = Value::Null;
        assert_eq!(plan(&m).err(), Some("trakt_missing_identity"));

        let mut m = test_message(MediaDomain::Movies);
        m.json = json!({"movie":{"tmdbId":201},"deleteReason":"Manual"});
        for kind in [EventKind::FileDelete, EventKind::Delete] {
            m.kind = kind;
            assert_eq!(
                request(&m),
                (remove.into(), json!({"movies":[{"ids":{"tmdb":201}}]}))
            );
            assert!(receipt(
                &m,
                json!({"deleted":{"movies":1},"not_found":none})
            ));
            assert!(!receipt(
                &m,
                json!({"deleted":{"movies":2},"not_found":none})
            ));
            assert!(!receipt(
                &m,
                json!({"deleted":{"movies":0},"not_found":{"movies":[{}]}})
            ));
        }
        m.kind = EventKind::FileDelete;
        m.json["deleteReason"] = json!("Upgrade");
        assert!(plan(&m).unwrap().is_none());
        // Radarr has no movie-add handler.
        m.kind = EventKind::Add;
        assert!(plan(&m).unwrap().is_none());
    }
}
