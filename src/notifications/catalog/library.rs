//! Media-server notifiers: ask Kodi, Emby/Jellyfin or Plex to rescan after files change.
use super::{BOTH, Build, Config, Implementation, changes_library, clip};
use crate::{
    api::MediaDomain,
    notifications::{
        events::{EventKind, Message},
        model::{Field, ImplementationKind, SettingValue},
        transport::{Body, Method, Outgoing, SendError, Transport, basic_auth},
    },
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn valid_map_path(value: &str) -> bool {
    let bytes = value.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\');
    let rest = if drive {
        &value[3..]
    } else if let Some(rest) = value.strip_prefix('/') {
        rest
    } else {
        return false;
    };
    !value.is_empty()
        && value.len() <= 512
        && !value.chars().any(char::is_control)
        && !rest
            .split(['/', '\\'])
            .any(|part| matches!(part, "." | ".."))
}

pub(crate) fn validate_path_map(
    settings: &BTreeMap<String, SettingValue>,
) -> Result<(), &'static str> {
    let secrets = BTreeMap::new();
    let c = Config {
        settings,
        secrets: &secrets,
    };
    match (c.opt("map_from"), c.opt("map_to")) {
        (None, None) => Ok(()),
        (Some(from), Some(to)) if valid_map_path(from) && valid_map_path(to) => Ok(()),
        (Some(_), None) | (None, Some(_)) => {
            Err("Set both map_from and map_to to remap media server paths")
        }
        _ => Err("Path mappings must be absolute paths without traversal segments"),
    }
}

fn remap_path(c: &Config<'_>, path: &str) -> String {
    let (Some(from), Some(to)) = (c.opt("map_from"), c.opt("map_to")) else {
        return path.to_owned();
    };
    let from = from.trim_end_matches('/');
    let to = to.trim_end_matches('/');
    if path == from {
        return if to.is_empty() {
            "/".to_owned()
        } else {
            to.to_owned()
        };
    }
    if let Some(rest) = path.strip_prefix(from).and_then(|r| r.strip_prefix('/')) {
        return format!("{to}/{rest}");
    }
    path.to_owned()
}

fn join_path(base: &str, tail: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        tail.trim_start_matches('/')
    )
}

fn supported(m: &Message) -> bool {
    !matches!(
        (m.domain, m.kind),
        (
            MediaDomain::Movies,
            EventKind::Add | EventKind::ImportComplete
        )
    )
}
fn kodi_receipt(
    _: &Config,
    _: &Message,
    request: &Outgoing,
    body: &Value,
) -> Result<(), &'static str> {
    let Body::Json(rpc) = &request.body else {
        return Err("invalid_receipt");
    };
    let expected = if rpc["method"] == "JSONRPC.Ping" {
        "pong"
    } else {
        "OK"
    };
    let accepted = body["jsonrpc"] == "2.0"
        && body["id"] == rpc["id"]
        && body.get("error").is_none()
        && body["result"] == expected;
    accepted.then_some(()).ok_or("invalid_receipt")
}
fn kodi(c: &Config, m: &Message) -> Result<Vec<Outgoing>, &'static str> {
    if !supported(m) {
        return Ok(vec![]);
    }
    let url = join_path(c.text("url"), "jsonrpc");
    let rpc = |method: &str, params: Value, id: u32| {
        let mut request = Outgoing::post_json(
            url.clone(),
            json!({"jsonrpc":"2.0","method":method,"params":params,"id":id}),
        );
        if let Some(user) = c.opt("username") {
            request = request.header("Authorization", basic_auth(user, c.text("password")));
        }
        request
    };
    let mut out = Vec::new();
    if c.bool("notify") && m.kind != EventKind::Rename {
        out.push(rpc(
            "GUI.ShowNotification",
            json!({"title":clip(&m.title,120),"message":clip(&m.text,500),
                   "displaytime":c.int("display_time").unwrap_or(5) * 1000}),
            1,
        ));
    }
    if m.kind == EventKind::Test && out.is_empty() {
        out.push(rpc("JSONRPC.Ping", json!({}), 4));
    }
    if changes_library(m.kind) {
        if c.bool("update_library") {
            out.push(rpc("VideoLibrary.Scan", json!({}), 2));
        }
        if c.bool("clean_library")
            && (matches!(
                m.kind,
                EventKind::Delete | EventKind::FileDelete | EventKind::Add
            ) || (m.kind == EventKind::Import && m.json["isUpgrade"] == true))
        {
            out.push(rpc("VideoLibrary.Clean", json!({}), 3));
        }
    }
    Ok(out)
}

fn media_browser(c: &Config, m: &Message) -> Result<Vec<Outgoing>, &'static str> {
    if !supported(m) || m.kind == EventKind::ManualInteraction {
        return Ok(vec![]);
    }
    let token = c.text("api_key").to_owned();
    let authed = |request: Outgoing| request.header("X-Emby-Token", token.clone());
    let mut out = Vec::new();
    if c.bool("notify") && m.kind != EventKind::Rename {
        out.push(authed(Outgoing::post_json(
            join_path(c.text("url"), "Notifications/Admin"),
            json!({"Name":clip(&m.title,120),"Description":clip(&m.text,500),"Level":"Normal"}),
        )));
    }
    if m.kind == EventKind::Test && out.is_empty() && c.bool("update_library") {
        out.push(authed(Outgoing::get(join_path(
            c.text("url"),
            "System/Info",
        ))));
    }
    if c.bool("update_library") && changes_library(m.kind) {
        if m.paths.is_empty() {
            out.push(authed(Outgoing {
                method: Method::Post,
                url: join_path(c.text("url"), "Library/Refresh"),
                headers: Vec::new(),
                body: crate::notifications::transport::Body::None,
            }));
        } else {
            let update = match m.kind {
                EventKind::Delete | EventKind::FileDelete => "Deleted",
                EventKind::Rename => "Modified",
                _ => "Created",
            };
            let updates: Vec<Value> = m
                .paths
                .iter()
                .map(|p| json!({"Path":remap_path(c, p),"UpdateType":update}))
                .collect();
            out.push(authed(Outgoing::post_json(
                join_path(c.text("url"), "Library/Media/Updated"),
                json!({"Updates":updates}),
            )));
        }
    }
    Ok(out)
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/')
        .map_or(path, |(dir, _)| if dir.is_empty() { "/" } else { dir })
}

/// Plex flow: list library sections, then refresh each section whose location contains an event
/// path. A test only discovers matching sections. The dispatcher sends real
/// refreshes through the durable per-request acknowledgement path.
pub async fn plex_requests(
    transport: &Transport,
    c: &Config<'_>,
    m: &Message,
) -> Result<Vec<Outgoing>, SendError> {
    if !c.bool("update_library")
        || !supported(m)
        || (m.kind != EventKind::Test && (!changes_library(m.kind) || m.paths.is_empty()))
    {
        return Ok(vec![]);
    }
    let base = c.text("url").to_owned();
    let Some(token) = c.opt("auth_token").map(str::to_owned) else {
        return Err(SendError::InvalidRequest);
    };
    let listing = transport
        .send_limited(
            &Outgoing::get(join_path(&base, "library/sections"))
                .header("X-Plex-Token", token.clone())
                .header("Accept", "application/json"),
            1024 * 1024,
        )
        .await?;
    let document: Value = serde_json::from_slice(&listing.body).map_err(|_| SendError::Rejected)?;
    let want = match m.domain {
        MediaDomain::Tv => "show",
        MediaDomain::Movies => "movie",
    };
    let sections = document["MediaContainer"]["Directory"]
        .as_array()
        .filter(|rows| rows.len() <= 64)
        .ok_or(SendError::Rejected)?;
    let mut requests = std::collections::BTreeSet::new();
    for section in sections {
        if section["type"].as_str() != Some(want) {
            continue;
        }
        let Some(key) = section["key"]
            .as_str()
            .filter(|k| k.bytes().all(|b| b.is_ascii_digit()) && !k.is_empty())
        else {
            return Err(SendError::Rejected);
        };
        let locations: Vec<&str> = section["Location"]
            .as_array()
            .map(|a| a.iter().filter_map(|l| l["path"].as_str()).collect())
            .unwrap_or_default();
        let refresh = join_path(&base, &format!("library/sections/{key}/refresh"));
        if m.paths.is_empty() {
            requests.insert(refresh);
            continue;
        }
        for raw_path in &m.paths {
            let path = remap_path(c, raw_path);
            let dir = if matches!(
                m.kind,
                EventKind::Import
                    | EventKind::ImportComplete
                    | EventKind::FileDelete
                    | EventKind::Rename
            ) {
                parent(&path)
            } else {
                path.as_str()
            };
            let inside = locations.iter().any(|root| {
                if !root.starts_with('/')
                    || !dir.starts_with('/')
                    || path.split('/').any(|p| matches!(p, "." | ".."))
                {
                    return false;
                }
                let root = root.trim_end_matches('/');
                dir == root
                    || dir
                        .strip_prefix(root)
                        .is_some_and(|rest| rest.starts_with('/'))
            });
            if inside {
                let mut url = url::Url::parse(&refresh).map_err(|_| SendError::InvalidRequest)?;
                url.query_pairs_mut().append_pair("path", dir);
                requests.insert(url.to_string());
                if requests.len() > 32 {
                    return Err(SendError::Rejected);
                }
            }
        }
    }
    Ok(requests
        .into_iter()
        .map(|url| Outgoing::get(url).header("X-Plex-Token", token.clone()))
        .collect())
}

pub fn implementations() -> Vec<Implementation> {
    let library = ImplementationKind::LibraryUpdate;
    vec![
        Implementation {
            name: "kodi",
            label: "Kodi (XBMC)",
            description: "Show a GUI notification and scan or clean the Kodi video library. Test sends a GUI message or pings Kodi without scanning or cleaning.",
            kind: library,
            domains: BOTH,
            fields: || {
                vec![
                    Field::url("url", "Kodi URL")
                        .required()
                        .help("For example http://kodi.local:8080"),
                    Field::text("username", "Username"),
                    Field::secret("password", "Password"),
                    Field::number("display_time", "Notification seconds", 1, 60).default_int(5),
                    Field::boolean("notify", "Show GUI notification", true),
                    Field::boolean("update_library", "Update library", true),
                    Field::boolean("clean_library", "Clean library on delete", false),
                ]
            },
            build: Build::CheckedHttp(kodi, kodi_receipt),
        },
        Implementation {
            name: "media_browser",
            label: "Emby / Jellyfin",
            description: "Report changed paths to Emby or Jellyfin. Test sends an enabled admin message or reads server info without refreshing the library.",
            kind: library,
            domains: BOTH,
            fields: || {
                vec![
                    Field::url("url", "Server URL").required(),
                    Field::secret("api_key", "API key").required(),
                    Field::boolean("update_library", "Update library", true),
                    Field::boolean("notify", "Send admin notification", false),
                    Field::text("map_from", "Map paths from").help(
                        "Optional local library prefix to rewrite before notifying Emby/Jellyfin.",
                    ),
                    Field::text("map_to", "Map paths to")
                        .help("Optional remote prefix as seen by Emby/Jellyfin."),
                ]
            },
            build: Build::Http(media_browser),
        },
        Implementation {
            name: "plex",
            label: "Plex Media Server",
            description: "Refresh matching Plex sections. Sign in with Plex.tv PIN authorization or paste a server token. Test reads the section list without refreshing any library.",
            kind: library,
            domains: BOTH,
            fields: || {
                vec![
                    Field::url("url", "Server URL").required(),
                    Field::secret("auth_token", "Auth token").help(
                        "Optional static Plex token, used only while no Plex.tv account is connected.",
                    ),
                    Field::boolean("update_library", "Update library", true),
                    Field::text("map_from", "Map paths from")
                        .help("Optional local library prefix to rewrite before matching Plex sections."),
                    Field::text("map_to", "Map paths to")
                        .help("Optional remote prefix as seen by Plex."),
                ]
            },
            build: Build::Plex,
        },
    ]
}
