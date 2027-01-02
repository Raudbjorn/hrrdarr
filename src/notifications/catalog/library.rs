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

fn is_windows_drive(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\')
}

fn valid_map_path(value: &str) -> bool {
    let rest = if is_windows_drive(value) {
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

fn strip_map_prefix<'a>(path: &'a str, from: &str) -> Option<&'a str> {
    if is_windows_drive(from) {
        if !is_windows_drive(path) || !path.as_bytes()[0].eq_ignore_ascii_case(&from.as_bytes()[0])
        {
            return None;
        }
        let from_rest = from[3..].trim_end_matches(['/', '\\']);
        let path_rest = &path[3..];
        if from_rest.is_empty() {
            return Some(path_rest.trim_start_matches(['/', '\\']));
        }
        let norm_from: String = from_rest.replace('\\', "/");
        let norm_path: String = path_rest.replace('\\', "/");
        if norm_path.eq_ignore_ascii_case(&norm_from) {
            return Some("");
        }
        if norm_path.len() > norm_from.len()
            && norm_path.is_char_boundary(norm_from.len())
            && norm_path[..norm_from.len()].eq_ignore_ascii_case(&norm_from)
            && matches!(
                path_rest.as_bytes().get(norm_from.len()),
                Some(b'/' | b'\\')
            )
        {
            return Some(&path_rest[norm_from.len() + 1..]);
        }
        return None;
    }
    let from_base = from.trim_end_matches('/');
    if from_base.is_empty() {
        // `map_from = "/"` matches every POSIX path.
        return path.strip_prefix('/');
    }
    if path == from_base {
        return Some("");
    }
    path.strip_prefix(from_base)
        .and_then(|rest| rest.strip_prefix('/'))
}

fn join_mapped(to: &str, rest: &str) -> String {
    let rest = rest.trim_start_matches(['/', '\\']);
    if is_windows_drive(to) {
        let sep = if to.contains('\\') || !to.contains('/') {
            '\\'
        } else {
            '/'
        };
        let to_base = to.trim_end_matches(['/', '\\']);
        let tail = rest.replace(['/', '\\'], &sep.to_string());
        if to_base.len() == 2 {
            // Drive root (e.g. `D:\` or `D:/`).
            return format!("{to_base}{sep}{tail}");
        }
        if tail.is_empty() {
            return to_base.to_owned();
        }
        return format!("{to_base}{sep}{tail}");
    }
    let to_base = to.trim_end_matches('/');
    let tail = rest.replace('\\', "/");
    if to_base.is_empty() {
        return format!("/{tail}");
    }
    if tail.is_empty() {
        return to_base.to_owned();
    }
    format!("{to_base}/{tail}")
}

fn remap_path(c: &Config<'_>, path: &str) -> Result<String, SendError> {
    match (c.opt("map_from"), c.opt("map_to")) {
        (None, None) => Ok(path.to_owned()),
        (Some(from), Some(to)) => strip_map_prefix(path, from)
            .filter(|rest| !rest.split(['/', '\\']).any(|s| matches!(s, "." | "..")))
            .map(|rest| join_mapped(to, rest))
            .ok_or(SendError::UnmappedPath),
        _ => Err(SendError::InvalidRequest),
    }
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
async fn kodi_query(transport: &Transport, request: Outgoing) -> Result<Value, SendError> {
    let response = transport.send_limited(&request, 128 * 1024).await?;
    let mut body: Value =
        serde_json::from_slice(&response.body).map_err(|_| SendError::Rejected)?;
    let Body::Json(rpc) = request.body else {
        return Err(SendError::InvalidRequest);
    };
    if body["jsonrpc"] != "2.0" || body["id"] != rpc["id"] || body.get("error").is_some() {
        return Err(SendError::Rejected);
    }
    body.get_mut("result")
        .map(Value::take)
        .ok_or(SendError::Rejected)
}

pub(crate) fn kodi_receipt(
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
pub(crate) async fn kodi(
    transport: &Transport,
    c: &Config<'_>,
    m: &Message,
) -> Result<Vec<Outgoing>, SendError> {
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
    let clean = c.bool("clean_library")
        && (matches!(
            m.kind,
            EventKind::Delete | EventKind::FileDelete | EventKind::Add
        ) || (m.kind == EventKind::Import && m.json["isUpgrade"] == true));
    let scan = c.bool("update_library");
    if !changes_library(m.kind) || !(scan || clean) {
        return Ok(out);
    }
    if !c.bool("always_update") {
        let players = kodi_query(transport, rpc("Player.GetActivePlayers", json!({}), 5)).await?;
        for player in players.as_array().ok_or(SendError::Rejected)? {
            if player["type"].as_str().ok_or(SendError::Rejected)? == "video" {
                return Ok(out);
            }
        }
    }
    if scan {
        let (owner, method, key, provider, id, path) = match m.domain {
            MediaDomain::Tv => (
                &m.json["series"],
                "VideoLibrary.GetTVShows",
                "tvshows",
                "tvdb",
                "tvdbId",
                "path",
            ),
            MediaDomain::Movies => (
                &m.json["movie"],
                "VideoLibrary.GetMovies",
                "movies",
                "tmdb",
                "tmdbId",
                "folderPath",
            ),
        };
        // Kodi may mount the library elsewhere. Never select a namesake or scan the whole library.
        let mut directory = owner[path]
            .as_str()
            .or_else(|| {
                m.paths
                    .first()
                    .filter(|_| m.kind == EventKind::Add)
                    .map(String::as_str)
            })
            .unwrap_or_default()
            .to_owned();
        if let (Some(external), Some(title)) = (owner[id].as_i64(), owner["title"].as_str()) {
            let result=kodi_query(transport,rpc(method,json!({"properties":["file","uniqueid"],"filter":{"field":"title","operator":"is","value":title}}),6)).await?;
            let external = external.to_string();
            if let Some(file) = result[key]
                .as_array()
                .into_iter()
                .flatten()
                .find(|row| row["uniqueid"][provider] == external)
                .and_then(|row| row["file"].as_str())
            {
                directory = match m.domain {
                    MediaDomain::Tv => file,
                    MediaDomain::Movies => file
                        .rfind(['/', '\\'])
                        .map(|i| &file[..=i])
                        .unwrap_or_default(),
                }
                .to_owned();
            }
        }
        if !directory.trim_matches(['/', '\\', ' ']).is_empty()
            && !directory.chars().any(char::is_control)
        {
            out.push(rpc("VideoLibrary.Scan", json!({"directory":directory}), 2));
        }
    }
    if clean {
        let content = match m.domain {
            MediaDomain::Tv => "tvshows",
            MediaDomain::Movies => "movies",
        };
        out.push(rpc("VideoLibrary.Clean", json!({"content": content}), 3));
    }
    Ok(out)
}

fn media_browser(c: &Config, m: &Message) -> Result<Vec<Outgoing>, &'static str> {
    if !supported(m) || m.kind == EventKind::ManualInteraction {
        return Ok(vec![]);
    }
    let token = c.text("api_key").to_owned();
    // Emby reads its own header. Jellyfin 12 removed that one and accepts only this Authorization
    // form, which earlier Jellyfin releases also understand.
    let authorization = format!("MediaBrowser Token=\"{token}\"");
    let authed = |request: Outgoing| {
        request
            .header("X-Emby-Token", token.clone())
            .header("Authorization", authorization.clone())
    };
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
                .map(|p| {
                    let path = remap_path(c, p).map_err(SendError::code)?;
                    Ok(json!({"Path":path,"UpdateType":update}))
                })
                .collect::<Result<_, &'static str>>()?;
            out.push(authed(Outgoing::post_json(
                join_path(c.text("url"), "Library/Media/Updated"),
                json!({"Updates":updates}),
            )));
        }
    }
    Ok(out)
}

fn parent(path: &str) -> &str {
    if is_windows_drive(path) {
        let trimmed = path.trim_end_matches(['/', '\\']);
        if trimmed.len() <= 2 {
            return &path[..3];
        }
        return match trimmed.rfind(['/', '\\']) {
            Some(idx) if idx <= 2 => &path[..3],
            Some(idx) => &trimmed[..idx],
            None => &path[..3],
        };
    }
    path.rsplit_once('/')
        .map_or(path, |(dir, _)| if dir.is_empty() { "/" } else { dir })
}

fn plex_location_contains(root: &str, dir: &str, full_path: &str) -> bool {
    if full_path
        .split(['/', '\\'])
        .any(|part| matches!(part, "." | ".."))
        || root
            .split(['/', '\\'])
            .any(|part| matches!(part, "." | ".."))
    {
        return false;
    }
    if is_windows_drive(root) && is_windows_drive(dir) {
        if !root.as_bytes()[0].eq_ignore_ascii_case(&dir.as_bytes()[0]) {
            return false;
        }
        let root_segs: Vec<&str> = root[3..]
            .split(['/', '\\'])
            .filter(|s| !s.is_empty())
            .collect();
        let dir_segs: Vec<&str> = dir[3..]
            .split(['/', '\\'])
            .filter(|s| !s.is_empty())
            .collect();
        return dir_segs.len() >= root_segs.len()
            && root_segs
                .iter()
                .zip(&dir_segs)
                .all(|(a, b)| a.eq_ignore_ascii_case(b));
    }
    if !root.starts_with('/') || !dir.starts_with('/') {
        return false;
    }
    let root = root.trim_end_matches('/');
    root.is_empty()
        || dir == root
        || dir
            .strip_prefix(root)
            .is_some_and(|rest| rest.starts_with('/'))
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
    let paths = m
        .paths
        .iter()
        .map(|path| remap_path(c, path))
        .collect::<Result<Vec<_>, _>>()?;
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
        for path in &paths {
            let dir = if matches!(
                m.kind,
                EventKind::Import
                    | EventKind::ImportComplete
                    | EventKind::FileDelete
                    | EventKind::Rename
            ) {
                parent(path)
            } else {
                path.as_str()
            };
            let inside = locations
                .iter()
                .any(|root| plex_location_contains(root, dir, path));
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
                    Field::boolean(
                        "always_update",
                        "Always update during video playback",
                        false,
                    ),
                    Field::boolean("notify", "Show GUI notification", true),
                    Field::boolean("update_library", "Update library", true),
                    Field::boolean("clean_library", "Clean library on delete", false),
                ]
            },
            build: Build::Kodi,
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
                        "Optional local library prefix. Emby/Jellyfin updates outside it are refused.",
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
                        .help("Optional local library prefix. Plex updates outside it are refused."),
                    Field::text("map_to", "Map paths to")
                        .help("Optional remote prefix as seen by Plex."),
                ]
            },
            build: Build::Plex,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map_config(from: &str, to: &str) -> BTreeMap<String, SettingValue> {
        BTreeMap::from([
            ("map_from".into(), SettingValue::Text(from.into())),
            ("map_to".into(), SettingValue::Text(to.into())),
        ])
    }

    #[test]
    fn remap_path_handles_posix_roots_and_windows_separators() {
        let secrets = BTreeMap::new();
        for (from, to, input, expected) in [
            (
                "/media",
                "/mnt/nas",
                "/media/movies/Film.mkv",
                "/mnt/nas/movies/Film.mkv",
            ),
            ("/media/", "/mnt/nas/", "/media", "/mnt/nas"),
            ("/", "/remote", "/", "/remote"),
            (
                "/",
                "/remote",
                "/movies/Film.mkv",
                "/remote/movies/Film.mkv",
            ),
            ("/media", "/", "/media", "/"),
            ("/media", "/", "/media/movies/Film.mkv", "/movies/Film.mkv"),
            (
                "/media",
                "D:\\Media\\",
                "/media/movies/Film.mkv",
                "D:\\Media\\movies\\Film.mkv",
            ),
            ("/media/", "D:\\Media\\", "/media", "D:\\Media"),
            (
                "/media",
                "D:\\",
                "/media/movies/Film.mkv",
                "D:\\movies\\Film.mkv",
            ),
            ("/media", "D:\\", "/media", "D:\\"),
            (
                "/media",
                "D:/Media/",
                "/media/movies/Film.mkv",
                "D:/Media/movies/Film.mkv",
            ),
            (
                "D:\\Media\\",
                "/srv/media",
                "d:\\media\\Movies\\Film.mkv",
                "/srv/media/Movies/Film.mkv",
            ),
        ] {
            let settings = map_config(from, to);
            assert!(validate_path_map(&settings).is_ok(), "{from} -> {to}");
            let cfg = Config {
                settings: &settings,
                secrets: &secrets,
            };
            assert_eq!(
                remap_path(&cfg, input).unwrap(),
                expected,
                "{from} -> {to} on {input}"
            );
        }
    }

    #[test]
    fn media_browser_requires_all_paths_to_match_only_when_configured() {
        let secrets = BTreeMap::new();
        let mut msg = crate::notifications::events::test_message(MediaDomain::Tv);
        msg.kind = EventKind::Import;
        msg.paths = vec!["/media/Show/episode.mkv".into()];
        for (mut settings, expected) in [
            (BTreeMap::new(), "/media/Show/episode.mkv"),
            (map_config("/media", "/remote"), "/remote/Show/episode.mkv"),
        ] {
            settings.insert("update_library".into(), SettingValue::Bool(true));
            let cfg = Config {
                settings: &settings,
                secrets: &secrets,
            };
            let requests = media_browser(&cfg, &msg).unwrap();
            let Body::Json(body) = &requests[0].body else {
                panic!("expected a JSON update");
            };
            assert_eq!(body["Updates"][0]["Path"], expected);
            if cfg.opt("map_from").is_some() {
                msg.paths.push("/media_other/episode.mkv".into());
                assert_eq!(media_browser(&cfg, &msg).err(), Some("unmapped_path"));
            }
        }
    }

    #[test]
    fn parent_and_plex_location_matching_handle_posix_and_windows_paths() {
        assert_eq!(parent("/tv/Show/S01E01.mkv"), "/tv/Show");
        assert_eq!(parent("/single.mkv"), "/");
        assert_eq!(
            parent("D:\\Media\\Movies\\Film\\Film.mkv"),
            "D:\\Media\\Movies\\Film"
        );
        assert_eq!(parent("D:\\Film.mkv"), "D:\\");
        assert_eq!(parent("D:/Media/Film/f.mkv"), "D:/Media/Film");

        assert!(plex_location_contains(
            "D:\\Media\\Movies",
            "D:\\Media\\Movies\\Film",
            "D:\\Media\\Movies\\Film\\Film.mkv"
        ));
        assert!(plex_location_contains(
            "D:\\",
            "D:\\Film",
            "D:\\Film\\Film.mkv"
        ));
        assert!(!plex_location_contains(
            "D:\\Media\\Movies",
            "D:\\Media\\Movies2",
            "D:\\Media\\Movies2\\Film.mkv"
        ));
        assert!(!plex_location_contains(
            "C:\\Media\\Movies",
            "D:\\Media\\Movies\\Film",
            "D:\\Media\\Movies\\Film\\Film.mkv"
        ));
        assert!(!plex_location_contains(
            "/movies",
            "D:\\Media\\Movies\\Film",
            "D:\\Media\\Movies\\Film\\Film.mkv"
        ));
        assert!(!plex_location_contains(
            "D:\\Media\\Movies",
            "D:\\Media\\Movies\\..\\Other",
            "D:\\Media\\Movies\\..\\Other\\Film.mkv"
        ));
    }

    #[tokio::test]
    async fn plex_requests_refreshes_windows_mapped_sections_over_loopback() {
        use axum::{Router, routing::get};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().route(
            "/library/sections",
            get(|| async {
                json!({"MediaContainer":{"Directory":[
                    {"key":"7","type":"movie","Location":[{"path":"D:\\Media\\Movies"}]},
                    {"key":"8","type":"movie","Location":[{"path":"C:\\Other\\Movies"}]}
                ]}})
                .to_string()
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let settings = BTreeMap::from([
            ("url".into(), SettingValue::Text(origin)),
            ("update_library".into(), SettingValue::Bool(true)),
            (
                "map_from".into(),
                SettingValue::Text("/media/movies".into()),
            ),
            (
                "map_to".into(),
                SettingValue::Text("D:\\Media\\Movies\\".into()),
            ),
        ]);
        let secrets = BTreeMap::from([("auth_token".into(), "win-tok".into())]);
        let cfg = Config {
            settings: &settings,
            secrets: &secrets,
        };
        let mut msg = crate::notifications::events::test_message(MediaDomain::Movies);
        msg.kind = EventKind::Import;
        msg.paths = vec!["/media/movies/Harbor/Harbor.mkv".into()];
        let transport = Transport::new().unwrap();
        let requests = plex_requests(&transport, &cfg, &msg).await.unwrap();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0]
                .url
                .ends_with("/library/sections/7/refresh?path=D%3A%5CMedia%5CMovies%5CHarbor"),
            "{}",
            requests[0].url
        );
        msg.paths.push("C:\\Other\\Movies\\Film\\Film.mkv".into());
        assert_eq!(
            plex_requests(&transport, &cfg, &msg)
                .await
                .err()
                .unwrap()
                .code(),
            "unmapped_path"
        );
        server.abort();
    }

    #[tokio::test]
    async fn kodi_clean_scopes_content_by_domain() {
        let settings = BTreeMap::from([
            (
                "url".into(),
                SettingValue::Text("http://127.0.0.1:8080".into()),
            ),
            ("notify".into(), SettingValue::Bool(false)),
            ("update_library".into(), SettingValue::Bool(false)),
            ("clean_library".into(), SettingValue::Bool(true)),
            ("always_update".into(), SettingValue::Bool(true)),
        ]);
        let secrets = BTreeMap::new();
        let cfg = Config {
            settings: &settings,
            secrets: &secrets,
        };
        let transport = Transport::new().unwrap();
        for (domain, expected) in [
            (MediaDomain::Tv, "tvshows"),
            (MediaDomain::Movies, "movies"),
        ] {
            let mut msg = crate::notifications::events::test_message(domain);
            msg.kind = EventKind::Delete;
            let reqs = kodi(&transport, &cfg, &msg).await.unwrap();
            assert_eq!(reqs.len(), 1);
            let crate::notifications::transport::Body::Json(body) = &reqs[0].body else {
                panic!("expected JSON-RPC body");
            };
            assert_eq!(body["method"], "VideoLibrary.Clean");
            assert_eq!(body["params"]["content"], expected);
        }
    }
}
