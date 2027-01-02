//! Project native indexer and download client settings on each V3 mount.
use super::*;

// Pinned provider class, display and settings contract names. Transmission
// and Vuze share a settings contract; the two Download Station clients do too.
pub(in crate::v3) fn descriptor(key: &str) -> Result<(&'static str, &'static str, String)> {
    let (implementation, name) = match key {
        "newznab" => ("Newznab", "Newznab"),
        "torznab" => ("Torznab", "Torznab"),
        "torrentrss" => ("TorrentRssIndexer", "Torrent RSS Feed"),
        "nyaa" => ("Nyaa", "Nyaa"),
        "fanzub" => ("Fanzub", "Fanzub"),
        "iptorrents" => ("IPTorrents", "IP Torrents"),
        "torrentleech" => ("Torrentleech", "TorrentLeech"),
        "broadcasthenet" => ("BroadcastheNet", "BroadcasTheNet"),
        "filelist" => ("FileList", "FileList"),
        "hdbits" => ("HDBits", "HDBits"),
        "passthepopcorn" => ("PassThePopcorn", "PassThePopcorn"),
        "torrentpotato" => ("TorrentPotato", "TorrentPotato"),
        "qbittorrent" => ("QBittorrent", "qBittorrent"),
        "sabnzbd" => ("Sabnzbd", "SABnzbd"),
        "nzbget" => ("Nzbget", "NZBGet"),
        "nzbvortex" => ("NzbVortex", "NZBVortex"),
        "torrentblackhole" => ("TorrentBlackhole", "Torrent Blackhole"),
        "usenetblackhole" => ("UsenetBlackhole", "Usenet Blackhole"),
        "pneumatic" => ("Pneumatic", "Pneumatic"),
        "transmission" => ("Transmission", "Transmission"),
        "vuze" => ("Vuze", "Vuze"),
        "deluge" => ("Deluge", "Deluge"),
        "rtorrent" => ("RTorrent", "rTorrent"),
        "utorrent" => ("UTorrent", "uTorrent"),
        "aria2" => ("Aria2", "Aria2"),
        "downloadstation" => ("TorrentDownloadStation", "Download Station"),
        "usenetdownloadstation" => ("UsenetDownloadStation", "Download Station"),
        "tribler" => ("TriblerDownloadClient", "Tribler"),
        "freebox" => ("TorrentFreeboxDownload", "Freebox Download"),
        "hadouken" => ("Hadouken", "Hadouken"),
        "flood" => ("Flood", "Flood"),
        "rqbit" => ("RQBit", "RQBit"),
        _ => return Err(unavailable()),
    };
    let stem = match key {
        "vuze" => "Transmission",
        "downloadstation" | "usenetdownloadstation" => "DownloadStation",
        "freebox" => "FreeboxDownload",
        "tribler" => "TriblerDownload",
        "rqbit" => "RQbit",
        _ => implementation,
    };
    Ok((implementation, name, format!("{stem}Settings")))
}

pub(in crate::v3) fn freebox_version(path: &str) -> bool {
    path.strip_suffix('/')
        .unwrap_or(path)
        .strip_prefix("/api/v")
        .is_some_and(|n| !n.is_empty() && n.len() <= 3 && n.bytes().all(|b| b.is_ascii_digit()))
}

pub(in crate::v3) fn client_path(key: &str) -> Option<(&'static str, &'static str)> {
    match key {
        "transmission" | "vuze" => Some(("urlBase", "/transmission")),
        "rtorrent" => Some(("urlBase", "/RPC2")),
        "utorrent" => Some(("urlBase", "/gui")),
        "rqbit" => Some(("urlBase", "/")),
        "qbittorrent" | "sabnzbd" | "nzbget" | "nzbvortex" | "deluge" | "flood" | "hadouken"
        | "tribler" => Some(("urlBase", "")),
        // The native aria2 adapter speaks JSON-RPC.
        "aria2" => Some(("rpcPath", "/jsonrpc")),
        _ => None,
    }
}

// V3 priorities are implementation-specific. They are distinct from the compact
// codes in provider_scopes (notably NZBGet), and rTorrent sets the download priority.
pub(in crate::v3) fn client_priorities(key: &str) -> &'static [(i64, &'static str, &'static str)] {
    match key {
        "sabnzbd" => &[
            (-100, "Default", "default"),
            (-2, "Paused", "paused"),
            (-1, "Low", "low"),
            (0, "Normal", "normal"),
            (1, "High", "high"),
            (2, "Force", "force"),
        ],
        "nzbget" => &[
            (-100, "VeryLow", "very_low"),
            (-50, "Low", "low"),
            (0, "Normal", "normal"),
            (50, "High", "high"),
            (100, "VeryHigh", "very_high"),
            (900, "Force", "force"),
        ],
        "nzbvortex" => &[
            (-1, "Low", "low"),
            (0, "Normal", "normal"),
            (1, "High", "high"),
        ],
        "rtorrent" => &[
            (0, "VeryLow", "very_low"),
            (1, "Low", "low"),
            (2, "Normal", "last"),
            (3, "High", "first"),
        ],
        _ => &[(0, "Last", "last"), (1, "First", "first")],
    }
}

fn client_fields(
    f: &mut Fields,
    tv: bool,
    key: &str,
    location: Option<&url::Url>,
    settings: &Value,
    scope: &Value,
) -> Result<()> {
    let station = matches!(key, "downloadstation" | "usenetdownloadstation");
    let port = match key {
        "aria2" => 6800,
        "deluge" => 8112,
        "downloadstation" | "usenetdownloadstation" => 5000,
        "flood" => 3000,
        "freebox" => 443,
        "hadouken" => 7070,
        "nzbget" => 6789,
        "nzbvortex" => 4321,
        "qbittorrent" | "sabnzbd" | "rtorrent" | "utorrent" => 8080,
        "rqbit" => 3030,
        "transmission" | "vuze" => 9091,
        "tribler" => 20100,
        _ => return Err(unavailable()),
    };
    let host = location.and_then(url::Url::host_str).unwrap_or(if station {
        "127.0.0.1"
    } else {
        "localhost"
    });
    let port = location
        .and_then(url::Url::port_or_known_default)
        .unwrap_or(port);
    f.push("host", "Host", "textbox", &json!(host));
    f.push(
        "port",
        "Port",
        if key == "aria2" { "number" } else { "textbox" },
        &json!(port),
    );
    let secure = json!(location.is_some_and(|url| url.scheme() == "https"));
    if !matches!(key, "nzbvortex" | "aria2") {
        f.push("useSsl", "Use SSL", "checkbox", &secure);
    }
    if let Some((name, default)) = client_path(key) {
        // Omit private proxy paths. An edit with an absent value preserves the exact endpoint.
        let public = location
            .is_none_or(|url| url.path().trim_end_matches('/') == default.trim_end_matches('/'));
        let wire = match key {
            "transmission" | "vuze" => Some("/transmission/"),
            "rtorrent" => Some("RPC2"),
            "utorrent" => None,
            "tribler" => Some(""),
            _ => (!default.is_empty()).then_some(default),
        };
        let label = if name == "rpcPath" {
            "RPC path"
        } else {
            "URL base"
        };
        f.push(name, label, "textbox", &json!(wire.filter(|_| public)));
    }
    match key {
        "aria2" => {
            f.push("useSsl", "Use SSL", "checkbox", &secure);
            f.push("secretToken", "Secret token", "password", &Value::Null);
            f.push("directory", "Directory", "textbox", &scope["directory"]);
            return Ok(());
        }
        "rqbit" => {
            f.push(
                "downloadRoot",
                "Download root",
                "path",
                &settings["download_root"],
            );
            return Ok(());
        }
        "freebox" => {
            let version = location.map(url::Url::path).filter(|p| freebox_version(p));
            f.push("apiUrl", "API URL", "textbox", &json!(version));
            f.push("appId", "App ID", "textbox", &Value::Null);
            f.push("appToken", "App token", "password", &Value::Null);
            f.push(
                "destinationDirectory",
                "Destination directory",
                "textbox",
                &settings["directory"],
            );
        }
        _ => {
            if matches!(key, "qbittorrent" | "sabnzbd" | "nzbvortex" | "tribler") {
                f.push("apiKey", "API key", "textbox", &Value::Null);
            }
            if !matches!(key, "nzbvortex" | "tribler") {
                if key != "deluge" {
                    f.push("username", "Username", "textbox", &Value::Null);
                }
                f.push("password", "Password", "password", &Value::Null);
            }
        }
    }

    let default_category = match (key, tv) {
        ("nzbget" | "sabnzbd", true) => Some("tv"),
        ("nzbget" | "nzbvortex", false) => Some("Movies"),
        ("sabnzbd", false) => Some("movies"),
        ("nzbvortex", true) => Some("TV Shows"),
        ("hadouken", true) => Some("sonarr-tv"),
        ("flood", true) => Some("sonarr"),
        ("downloadstation" | "usenetdownloadstation" | "freebox" | "tribler", _) => None,
        (_, true) => Some("tv-sonarr"),
        (_, false) => Some("radarr"),
    };
    let category = if location.is_none() {
        json!(default_category)
    } else if settings["directory"].is_string() {
        Value::Null
    } else {
        scope
            .get("category")
            .unwrap_or(&scope["placement"]["category"])
            .clone()
    };
    if key == "flood" {
        f.push("destination", "Destination", "textbox", &scope["directory"]);
        let mut tags = vec![category];
        if let Some(extra) = scope["extra_tags"].as_array() {
            tags.extend(extra.iter().cloned());
        }
        f.push("tags", "Tags", "tag", &Value::Array(tags));
        let imported = scope["imported_category"].as_str().map(|first| {
            let mut list = vec![json!(first)];
            if let Some(extra) = scope["extra_imported_tags"].as_array() {
                list.extend(extra.iter().cloned());
            }
            Value::Array(list)
        });
        f.push(
            "postImportTags",
            "Post-import tags",
            "tag",
            &imported.unwrap_or(Value::Null),
        );
        let additional = if scope["additional_tags"].is_array() {
            scope["additional_tags"].clone()
        } else {
            json!([])
        };
        f.push("additionalTags", "Additional tags", "select", &additional);
        if tv {
            f.push(
                "startOnAdd",
                "Start on add",
                "checkbox",
                &json!(scope["add_paused"] == false),
            );
        } else {
            f.push("addPaused", "Add paused", "checkbox", &scope["add_paused"]);
        }
        return Ok(());
    }
    // Both Download Station transports and NZBVortex retain the TV spelling on Radarr.
    let category_name = if matches!(key, "freebox" | "hadouken") {
        "category"
    } else if tv || station || key == "nzbvortex" {
        "tvCategory"
    } else {
        "movieCategory"
    };
    f.push(category_name, "Category", "textbox", &category);
    if matches!(
        key,
        "qbittorrent" | "deluge" | "transmission" | "vuze" | "rtorrent" | "utorrent"
    ) {
        let imported = if tv {
            "tvImportedCategory"
        } else {
            "movieImportedCategory"
        };
        f.push(
            imported,
            "Imported category",
            "textbox",
            &scope["imported_category"],
        );
    }
    if station || matches!(key, "transmission" | "vuze" | "rtorrent" | "tribler") {
        let directory = match key {
            "tribler" => &settings["directory"],
            "rtorrent" | "usenetdownloadstation" | "downloadstation" => &scope["directory"],
            _ => &scope["placement"]["directory"],
        };
        let name = if tv || station {
            "tvDirectory"
        } else {
            "movieDirectory"
        };
        f.push(name, "Directory", "textbox", directory);
    }
    if key == "tribler" {
        f.push(
            "anonymityLevel",
            "Anonymity level",
            "number",
            &settings["anonymity_level"],
        );
        f.push(
            "safeSeeding",
            "Safe seeding",
            "checkbox",
            &settings["safe_seeding"],
        );
    }
    if station || matches!(key, "tribler" | "hadouken") {
        return Ok(());
    }

    let (recent, older) = match (key, tv) {
        ("freebox", _) => ("recentPriority", "olderPriority"),
        (_, true) => ("recentTvPriority", "olderTvPriority"),
        (_, false) => ("recentMoviePriority", "olderMoviePriority"),
    };
    for (name, label, value) in [
        (recent, "Recent priority", &scope["recent_priority"]),
        (older, "Older priority", &scope["older_priority"]),
    ] {
        let priority = match key {
            "qbittorrent" => value.as_i64().ok_or_else(unavailable)?,
            "nzbvortex" if value == "default" => 0,
            _ => client_priorities(key)
                .iter()
                .find(|(_, _, native)| value == *native)
                .map(|(wire, _, _)| *wire)
                .ok_or_else(unavailable)?,
        };
        f.push(name, label, "select", &json!(priority));
    }
    if matches!(
        key,
        "nzbget" | "transmission" | "vuze" | "deluge" | "freebox"
    ) {
        f.push("addPaused", "Add paused", "checkbox", &scope["add_paused"]);
    }
    match key {
        "deluge" => {
            f.push(
                "downloadDirectory",
                "Download directory",
                "textbox",
                &scope["directory"],
            );
            f.push(
                "completedDirectory",
                "Completed directory",
                "textbox",
                &scope["completed_directory"],
            );
        }
        "rtorrent" => f.push(
            "addStopped",
            "Add stopped",
            "checkbox",
            &scope["add_paused"],
        ),
        "utorrent" => {
            let state = match scope["utorrent_initial_state"].as_str() {
                Some("forced") => 1,
                Some("paused") => 2,
                None if scope["add_paused"] == true => 3,
                None => 0,
                _ => return Err(unavailable()),
            };
            // Both pinned uTorrent settings contracts spell this field "IntialState".
            f.push("intialState", "Initial state", "select", &json!(state));
        }
        "qbittorrent" => {
            let state = match scope["initial_state"].as_str() {
                Some("started") => 0,
                Some("forced") => 1,
                Some("stopped") => 2,
                _ => return Err(unavailable()),
            };
            let layout = match scope["content_layout"].as_str() {
                Some("default") => 0,
                Some("original") => 1,
                Some("subfolder") => 2,
                _ => return Err(unavailable()),
            };
            f.push("initialState", "Initial state", "select", &json!(state));
            f.push(
                "sequentialOrder",
                "Sequential order",
                "checkbox",
                &scope["sequential_order"],
            );
            f.push(
                "firstAndLast",
                "First and last pieces first",
                "checkbox",
                &scope["first_last_first"],
            );
            f.push("contentLayout", "Content layout", "select", &json!(layout));
            if tv {
                f.push(
                    "addSeriesTags",
                    "Add series tags",
                    "checkbox",
                    &scope["add_tags"],
                );
                let inactive = scope["use_inactive_seeding_time"] == true;
                f.push(
                    "seedTimeType",
                    "Seed time type",
                    "select",
                    &json!(i32::from(inactive)),
                );
            }
        }
        _ => {}
    }
    Ok(())
}

fn client_choices(tv: bool, key: &str, name: &str) -> Vec<Value> {
    let choices: &[&str] = match name {
        "initialState" => &["Started", "Force Started", "Stopped"],
        "intialState" => &["Start", "ForceStart", "Pause", "Stop"],
        "contentLayout" => &["Default", "Original", "Subfolder"],
        "seedTimeType" => &["Total", "Inactive"],
        "additionalTags" if tv => &[
            "TitleSlug",
            "Quality",
            "Languages",
            "ReleaseGroup",
            "Year",
            "Indexer",
            "Network",
        ],
        "additionalTags" => &[
            "Collection",
            "Quality",
            "Languages",
            "ReleaseGroup",
            "Year",
            "Indexer",
            "Studio",
        ],
        _ => {
            return client_priorities(key)
                .iter()
                .map(|(value, label, _)| {
                    let name = if key == "rtorrent" && *value == 0 && !tv {
                        "DoNotDownload"
                    } else {
                        *label
                    };
                    json!({"name": name, "value": value, "order": value})
                })
                .collect();
        }
    };
    choices
        .iter()
        .enumerate()
        .map(|(value, label)| json!({"name": label, "value": value, "order": value}))
        .collect()
}

// V3 defaults apply to new configurations only. Native records may deliberately
// have no seeder limit or use only anime categories.
pub(in crate::v3) fn indexer_defaults(tv: bool, key: &str, scope: &mut Value) {
    match key {
        "newznab" | "torznab" if scope["categories"].as_array().is_some_and(Vec::is_empty) => {
            scope["categories"] = if tv {
                json!([5030, 5040])
            } else {
                json!([2000, 2010, 2020, 2030, 2040, 2045, 2050, 2060])
            };
        }
        "filelist" => {
            scope["categories"] = if tv {
                json!([23, 21, 27])
            } else {
                json!([1, 4, 19, 6])
            };
        }
        _ => {}
    }
    if !matches!(key, "newznab" | "fanzub") {
        scope["minimum_seeders"] = json!(1);
    }
}

fn indexer_choices(tv: bool, key: &str, field: &str) -> &'static [(i32, &'static str)] {
    match (key, field) {
        (_, "seedCriteria.seasonPackSeedGoal") => &[
            (0, "Use the indexer's seed limits"),
            (1, "Use the season pack seed limits"),
        ],
        (_, "failDownloads") if tv => &[
            (0, "Executables"),
            (1, "Potentially Dangerous"),
            (2, "User Defined Extensions"),
        ],
        (_, "failDownloads") => &[(0, "Executables"), (1, "Potentially Dangerous")],
        (_, "requiredFlags") => crate::v3::decision::flag_names(false),
        ("filelist", _) if tv => &[
            (24, "Anime"),
            (15, "Animation"),
            (27, "TV 4K"),
            (21, "TV HD"),
            (23, "TV SD"),
            (13, "Sport"),
            (28, "RO Dubbed"),
        ],
        ("filelist", _) => &[
            (24, "Anime"),
            (15, "Animation"),
            (1, "Movies SD"),
            (2, "Movies DVD"),
            (3, "Movies DVD-RO"),
            (4, "Movies HD"),
            (19, "Movies HD-RO"),
            (6, "Movies 4K"),
            (20, "Movies Blu-Ray"),
            (26, "Movies 4K Blu-Ray"),
            (25, "Movies 3D"),
            (28, "RO Dubbed"),
            (7, "XXX"),
        ],
        ("hdbits", "categories") => &[
            (1, "Movie"),
            (2, "TV"),
            (3, "Documentary"),
            (4, "Music"),
            (5, "Sport"),
            (6, "Audio Track"),
            (7, "XXX"),
            (8, "Misc/Demo"),
        ],
        ("hdbits", "codecs") => &[
            (1, "H.264"),
            (2, "MPEG-2"),
            (3, "VC-1"),
            (4, "XviD"),
            (5, "HEVC"),
        ],
        ("hdbits", "mediums") => &[
            (1, "Blu-ray/HD DVD"),
            (3, "Encode"),
            (4, "Capture"),
            (5, "Remux"),
            (6, "WEB-DL"),
        ],
        _ => &[],
    }
}

/// Path of the endpoint an indexer without a configured path gets.
pub(in crate::v3) fn default_path(key: &str) -> &'static str {
    match key {
        "filelist" => "/api.php",
        "hdbits" => "/api/torrents",
        "passthepopcorn" => "/torrents.php",
        "newznab" | "torznab" => "/api",
        _ => "",
    }
}

// Unknown prefixes can be bearer tokens even when they look like ordinary words.
fn public_route(path: &str) -> bool {
    let base = path
        .strip_suffix("/api")
        .unwrap_or(path)
        .trim_end_matches('/');
    if matches!(base, "/nz" | "/tz" | "/proxy/api" | "/indexers/v2.0") {
        return true;
    }
    let id = base
        .strip_prefix("/prowlarr/")
        .or_else(|| base.strip_prefix('/'));
    id.is_some_and(|id| (1..=4).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit()))
}

/// `baseUrl` and `apiPath` of a stored endpoint. A path that may hold a private token is replaced
/// by the credential mask, so a client can tell it from the real address.
fn address(key: &str, url: &url::Url) -> (String, Option<String>) {
    let origin = url.origin().ascii_serialization();
    let path = url.path();
    if matches!(key, "newznab" | "torznab") {
        return match path {
            "/api" | "/api/v1/api" => (origin, Some(path.into())),
            "/" => (origin, None),
            _ if !public_route(path) => (origin, Some(transport::MASK.into())),
            // Prowlarr recognises its own indexers by the `/<id>/` that ends the base.
            _ => match path.strip_suffix("/api") {
                // A client that joins the two parts must not drop the second of two equal ends.
                Some(base) if !base.ends_with("/api") => {
                    (format!("{origin}{base}/"), Some("/api".into()))
                }
                _ => (format!("{origin}{path}"), None),
            },
        };
    }
    let trimmed = path.trim_end_matches('/');
    let base = if trimmed == default_path(key) {
        origin
    } else {
        format!("{origin}/{}", transport::MASK)
    };
    (base, None)
}

fn indexer_fields(
    tv: bool,
    key: &str,
    location: Option<&url::Url>,
    scope: &Value,
) -> Result<Vec<Value>> {
    let mut fields = Fields::default();
    let znab = matches!(key, "torznab" | "newznab");
    if key == "filelist" {
        fields.push("username", "Username", "textbox", &Value::Null);
        fields.push("passkey", "Passkey", "textbox", &Value::Null);
    }
    let address = location.map(|url| address(key, url));
    let base = match &address {
        Some((base, _)) => json!(base),
        None => match key {
            "broadcasthenet" => json!("https://api.broadcasthe.net/"),
            "fanzub" => json!("http://fanzub.com/rss/"),
            "filelist" => json!("https://filelist.io"),
            "hdbits" => json!("https://hdbits.org"),
            "torrentleech" => json!("http://rss.torrentleech.org"),
            "passthepopcorn" => json!("https://passthepopcorn.me"),
            "torrentpotato" => json!("http://127.0.0.1"),
            "nyaa" | "torrentrss" => json!(""),
            "iptorrents" if !tv => json!(""),
            _ => Value::Null,
        },
    };
    fields.push("baseUrl", "Base URL", "textbox", &base);
    if znab {
        let path = address.map_or(Some("/api".into()), |(_, path)| path);
        fields.push("apiPath", "API path", "textbox", &json!(path));
    }
    if key == "hdbits" {
        fields.push("username", "Username", "textbox", &Value::Null);
    }
    match key {
        "torznab" | "newznab" | "torrentleech" | "broadcasthenet" | "hdbits" => {
            fields.push("apiKey", "API Key", "textbox", &Value::Null);
        }
        "passthepopcorn" => {
            // The V3 schema lowercases only the first letter of these acronyms.
            fields.push("aPIUser", "API User", "textbox", &Value::Null);
            fields.push("aPIKey", "API Key", "password", &Value::Null);
        }
        "torrentpotato" => {
            fields.push("user", "Username", "textbox", &Value::Null);
            fields.push("passkey", "Passkey", "textbox", &Value::Null);
        }
        "torrentrss" => {
            fields.push("cookie", "Cookie", "textbox", &Value::Null);
            fields.push(
                "allowZeroSize",
                "Allow Zero Size",
                "checkbox",
                &scope["allow_zero_size"],
            );
            fields.push(
                "parseSeedersInDescription",
                "Parse Seeders In Description",
                "checkbox",
                &json!(scope["parse_seeders_in_description"] == true),
            );
            fields.push(
                "sizeElementName",
                "Size Element Name",
                "textbox",
                &scope["size_element_name"],
            );
        }
        _ => {}
    }
    let empty = json!([]);
    let list = |name: &str| scope.get(name).unwrap_or(&empty);
    if znab || matches!(key, "filelist" | "hdbits") {
        fields.push("categories", "Categories", "select", list("categories"));
        if tv && key != "hdbits" {
            fields.push(
                "animeCategories",
                "Anime Categories",
                "select",
                list("anime_categories"),
            );
        }
    }
    if key == "hdbits" {
        fields.push("codecs", "Codecs", "select", list("codecs"));
        fields.push("mediums", "Mediums", "select", list("mediums"));
    }
    if tv && (znab || matches!(key, "nyaa" | "fanzub")) {
        fields.push(
            "animeStandardFormatSearch",
            "Anime Standard Format Search",
            "checkbox",
            &json!(scope["anime_standard_format_search"] == true),
        );
    }
    if znab || key == "nyaa" {
        let defaults = (key == "nyaa" && location.is_none()).then_some("&cats=1_0&filter=1");
        fields.push(
            "additionalParameters",
            "Additional Parameters",
            "textbox",
            &json!(defaults),
        );
    }
    fields.push(
        "multiLanguages",
        "Multi Languages",
        "select",
        list("multi_languages"),
    );
    fields.push(
        "failDownloads",
        "Fail Downloads",
        "select",
        list("fail_downloads"),
    );
    if !tv && znab {
        fields.push(
            "removeYear",
            "Remove Year",
            "checkbox",
            &scope["remove_year"],
        );
    }
    if !matches!(key, "newznab" | "fanzub") {
        let kind = if key == "passthepopcorn" {
            "textbox"
        } else {
            "number"
        };
        fields.push(
            "minimumSeeders",
            "Minimum Seeders",
            kind,
            &scope["minimum_seeders"],
        );
        for (name, label) in [
            ("seedCriteria.seedRatio", "Seed Ratio"),
            ("seedCriteria.seedTime", "Seed Time"),
        ] {
            fields.push(name, label, "number", &Value::Null);
        }
        if tv {
            fields.push(
                "seedCriteria.seasonPackSeedGoal",
                "Season Pack Seed Limits",
                "select",
                &json!(0),
            );
            for (name, label) in [
                ("seedCriteria.seasonPackSeedRatio", "Season Pack Seed Ratio"),
                ("seedCriteria.seasonPackSeedTime", "Season Pack Seed Time"),
            ] {
                fields.push(name, label, "number", &Value::Null);
            }
        }
        fields.push(
            "rejectBlocklistedTorrentHashesWhileGrabbing",
            "Reject Blocklisted Torrent Hashes While Grabbing",
            "checkbox",
            &json!(scope["reject_blocklisted_hashes"] == true),
        );
        if tv {
            fields.push(
                "rejectTorrentFilesWithBlockedExtensionsWhileGrabbing",
                "Reject Torrent Files With Blocked Extensions While Grabbing",
                "checkbox",
                &json!(scope["reject_blocked_extensions"] == true),
            );
        }
        if !tv {
            fields.push(
                "requiredFlags",
                "Required Flags",
                "select",
                list("required_flags"),
            );
        }
    }
    for field in &mut fields.0 {
        let name = field["name"].as_str().ok_or_else(unavailable)?;
        let advanced = match name {
            "baseUrl" => matches!(
                key,
                "broadcasthenet" | "filelist" | "hdbits" | "passthepopcorn" | "torrentpotato"
            ),
            "apiPath" | "additionalParameters" => true,
            "multiLanguages" | "failDownloads" | "rejectBlocklistedTorrentHashesWhileGrabbing" => {
                !tv
            }
            "minimumSeeders" | "codecs" | "mediums" | "removeYear" | "requiredFlags" => !tv,
            _ => false,
        };
        let privacy = match name {
            "username" | "aPIUser" | "user" => "userName",
            "passkey" if key == "filelist" => "apiKey",
            "apiKey" => "apiKey",
            "passkey" | "aPIKey" | "cookie" | "additionalParameters" => "password",
            _ => "normal",
        };
        if field["type"] == "select" {
            if znab && matches!(name, "categories" | "animeCategories") {
                field["selectOptionsProviderAction"] = json!("newznabCategories");
            } else if name == "multiLanguages" {
                use crate::api::MediaDomain;
                let media = if tv {
                    MediaDomain::Tv
                } else {
                    MediaDomain::Movies
                };
                field["selectOptions"] = Value::Array(
                    crate::languages::language_choices(media)
                        .into_iter()
                        .filter(|(id, _)| *id > 0)
                        .map(|(id, label)| json!({"value":id,"name":label,"order":id}))
                        .collect(),
                );
            } else {
                field["selectOptions"] = Value::Array(indexer_choices(tv, key, name)
                    .iter()
                    .enumerate()
                    .map(|(order, (value, label))| if name == "requiredFlags" {
                        json!({"value":value,"name":label.replace('_', " "),"order":value})
                    } else {
                        json!({"value":value,"name":label,"order":order,"hint":format!("({value})")})
                    })
                    .collect());
            }
        }
        field["advanced"] = json!(advanced);
        field["privacy"] = json!(privacy);
    }
    Ok(fields.0)
}

pub(in crate::v3) fn fields(
    tv: bool,
    key: &str,
    kind: Kind,
    settings: &Value,
    scope: &Value,
) -> Result<Vec<Value>> {
    let mut f = Fields::default();
    let location = settings["endpoint"]
        .as_str()
        .or_else(|| (key == "freebox").then_some("https://mafreebox.freebox.fr:443/api/v1"))
        .map(url::Url::parse)
        .transpose()
        .map_err(|_| unavailable())?;
    if kind == Kind::Indexer {
        return indexer_fields(tv, key, location.as_ref(), scope);
    } else if matches!(key, "torrentblackhole" | "usenetblackhole" | "pneumatic") {
        let handoff = if key == "torrentblackhole" {
            "torrentFolder"
        } else {
            "nzbFolder"
        };
        f.push(
            handoff,
            "Handoff folder",
            "path",
            &settings["handoff_folder"],
        );
        let watch = if key == "pneumatic" {
            "strmFolder"
        } else {
            "watchFolder"
        };
        f.push(watch, "Watch folder", "path", &settings["watch_folder"]);
        if key == "torrentblackhole" {
            f.push(
                "saveMagnetFiles",
                "Save magnet files",
                "checkbox",
                &settings["save_magnet_files"],
            );
            let ext = settings["magnet_file_extension"]
                .as_str()
                .unwrap_or(".magnet");
            f.push(
                "magnetFileExtension",
                "Magnet extension",
                "textbox",
                &json!(ext),
            );
            let read_only = settings["read_only"].as_bool().unwrap_or(true);
            f.push("readOnly", "Read only", "checkbox", &json!(read_only));
        }
    } else {
        client_fields(&mut f, tv, key, location.as_ref(), settings, scope)?;
    }
    if needs_domain_category(key) {
        let category = scope["category"]
            .as_str()
            .unwrap_or(if tv { "tv" } else { "movies" });
        f.push("category", "Category", "textbox", &json!(category));
    }
    for field in &mut f.0 {
        let name = field["name"].as_str().ok_or_else(unavailable)?;
        let privacy = match name {
            "username" => "userName",
            "apiKey" => "apiKey",
            "password" | "secretToken" | "appToken" => "password",
            _ => "normal",
        };
        let advanced = match name {
            "apiUrl" => true,
            "urlBase" => !tv && !matches!(key, "rtorrent" | "flood"),
            "movieImportedCategory"
            | "movieDirectory"
            | "downloadDirectory"
            | "completedDirectory"
            | "destinationDirectory"
            | "postImportTags"
            | "additionalTags" => !tv,
            _ => false,
        };
        if field["type"] == "select" {
            field["selectOptions"] = Value::Array(client_choices(tv, key, name));
        }
        field["privacy"] = json!(privacy);
        field["advanced"] = json!(advanced);
    }
    Ok(f.0)
}
