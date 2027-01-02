//! Reconstruct one application's download-client settings without contacting the client.
use super::{
    Credentials, INVALID, Json, Map, ProviderSettings, Result, endpoint, flag, nonempty, number,
    string,
};
use crate::providers::{
    DownloadContentLayout, DownloadInitialState, DownloadScope, NzbgetPriority, NzbgetScope,
    TorrentLabelScope, TorrentPlacement, TorrentQueuePriority, TransmissionScope, UsenetPriority,
    UsenetScope,
};

pub(super) fn native_kind(implementation: &str) -> Option<&'static str> {
    Some(match implementation {
        "Aria2" => "aria2",
        "Deluge" => "deluge",
        "TorrentDownloadStation" => "downloadstation",
        "Flood" => "flood",
        "TorrentFreeboxDownload" => "freebox",
        "Hadouken" => "hadouken",
        "Nzbget" => "nzbget",
        "QBittorrent" => "qbittorrent",
        "RQBit" => "rqbit",
        "RTorrent" => "rtorrent",
        "Sabnzbd" => "sabnzbd",
        "Transmission" => "transmission",
        "TriblerDownloadClient" => "tribler",
        "UsenetDownloadStation" => "usenetdownloadstation",
        "UTorrent" => "utorrent",
        "Vuze" => "vuze",
        _ => return None,
    })
}

pub(super) fn base_url(
    settings: &Map<String, Json>,
    default_host: &str,
    default_port: i64,
    https_only: bool,
) -> Result<String> {
    let host = if settings.contains_key("host") {
        string(settings, "host")?.ok_or(INVALID)?
    } else {
        default_host
    };
    if host.is_empty() || host.contains(['/', '?', '#', '@', '\\']) {
        return Err(INVALID);
    }
    let port = u16::try_from(number(settings, "port", default_port)?)
        .ok()
        .filter(|p| *p > 0)
        .ok_or(INVALID)?;
    let scheme = if https_only || flag(settings, "useSsl")? {
        "https"
    } else {
        "http"
    };
    if host.contains([':', '[', ']']) {
        let address = host
            .strip_prefix('[')
            .and_then(|v| v.strip_suffix(']'))
            .unwrap_or(host);
        let ip = address.parse::<std::net::Ipv6Addr>().map_err(|_| INVALID)?;
        return Ok(format!("{scheme}://[{ip}]:{port}"));
    }
    Ok(format!("{scheme}://{host}:{port}"))
}

fn client_url(
    kind: &str,
    settings: &Map<String, Json>,
    used: &mut Vec<&'static str>,
) -> Result<Option<String>> {
    let port = match kind {
        "aria2" => 6800,
        "deluge" => 8112,
        "downloadstation" | "usenetdownloadstation" => 5000,
        "flood" => 3000,
        "freebox" => 443,
        "hadouken" => 7070,
        "nzbget" => 6789,
        "transmission" | "vuze" => 9091,
        "tribler" => 20100,
        _ => 8080,
    };
    let host = match kind {
        "downloadstation" | "usenetdownloadstation" => "127.0.0.1",
        "freebox" => "mafreebox.freebox.fr",
        _ => "localhost",
    };
    used.extend(["host", "port", "useSsl"]);
    // Freebox defaults to TLS. Do not redirect an explicitly insecure source to a guessed origin.
    if kind == "freebox" && settings.contains_key("useSsl") && !flag(settings, "useSsl")? {
        return Ok(None);
    }
    let base = base_url(settings, host, port, kind == "freebox")?;
    let path = match kind {
        "aria2" => {
            // The pinned XML-RPC mount (/rpc by default) is not a JSON-RPC endpoint. In
            // particular, never send an archived RPC secret to a guessed sibling URL.
            used.push("rpcPath");
            let Some(path) = string(settings, "rpcPath")?.filter(|p| p.ends_with("/jsonrpc"))
            else {
                return Ok(None);
            };
            path
        }
        "downloadstation" | "usenetdownloadstation" => "",
        "freebox" => {
            used.push("apiUrl");
            if settings.contains_key("apiUrl") {
                let Some(path) = string(settings, "apiUrl")?.filter(|v| !v.trim().is_empty())
                else {
                    return Ok(None);
                };
                path
            } else {
                "/api/v1/"
            }
        }
        _ => {
            used.push("urlBase");
            let default = match kind {
                "rtorrent" => "/RPC2",
                "transmission" | "vuze" => "/transmission",
                _ => "",
            };
            if settings.contains_key("urlBase") {
                string(settings, "urlBase")?.unwrap_or("")
            } else {
                default
            }
        }
    };
    if path.contains(['@', '%']) || path.contains("://") || (kind == "rtorrent" && path.is_empty())
    {
        return Ok(None);
    }
    // rTorrent stores the default mount as "RPC2". Treat a relative base as path text, never
    // as a URL reference; the native uTorrent adapter expects the GUI mount itself.
    let mut url = if !path.is_empty() && !path.starts_with('/') {
        endpoint(&base, &format!("/{path}"))?
    } else {
        endpoint(&base, path)?
    };
    if matches!(kind, "transmission" | "utorrent" | "vuze" | "freebox") {
        url.truncate(url.trim_end_matches('/').len());
    }
    if kind == "utorrent" {
        url.push_str("/gui");
    }
    Ok(Some(url))
}

fn scopes<T>(tv: bool, scope: T) -> (Option<T>, Option<T>) {
    if tv {
        (Some(scope), None)
    } else {
        (None, Some(scope))
    }
}

fn credentials(
    kind: &str,
    settings: &Map<String, Json>,
    used: &mut Vec<&'static str>,
) -> Result<Option<Credentials>> {
    let key = match kind {
        "deluge" => Some("password"),
        "aria2" => Some("secretToken"),
        "qbittorrent" | "sabnzbd" | "tribler" => Some("apiKey"),
        _ => None,
    };
    let api_key = if let Some(key) = key {
        used.push(key);
        nonempty(string(settings, key)?)
    } else {
        None
    };
    if matches!(kind, "aria2" | "deluge" | "tribler") {
        return Ok(api_key.map(|api_key| Credentials::ApiKey { api_key }));
    }
    let (user_key, password_key) = if kind == "freebox" {
        ("appId", "appToken")
    } else {
        ("username", "password")
    };
    let username = nonempty(string(settings, user_key)?);
    let password = nonempty(string(settings, password_key)?);
    if let Some(api_key) = api_key {
        if username.is_none() && password.is_none() {
            used.extend(["username", "password"]);
        } else if kind != "sabnzbd" {
            return Err(INVALID);
        }
        // SAB uses the key instead of the account pair; leave inactive fields in the report.
        return Ok(Some(Credentials::ApiKey { api_key }));
    }
    if matches!(kind, "freebox" | "hadouken" | "vuze") && username.is_some() != password.is_some() {
        // Leave the unmatched field unconsumed so an optional login cannot become anonymous.
        return Ok(None);
    }
    used.extend([user_key, password_key]);
    match (username, password) {
        (Some(username), Some(password)) => {
            Ok(Some(Credentials::UsernamePassword { username, password }))
        }
        (None, None) => Ok(None),
        _ => Err(INVALID),
    }
}

fn flood_scope(
    settings: &Map<String, Json>,
    tv: bool,
    used: &mut Vec<&'static str>,
) -> Result<Option<TorrentLabelScope>> {
    used.extend(["tags", "postImportTags", "additionalTags", "destination"]);
    let (category, extra_tags) = match settings.get("tags") {
        None => (if tv { "sonarr" } else { "radarr" }.to_owned(), Vec::new()),
        Some(Json::Array(tags)) if !tags.is_empty() => {
            let mut names = Vec::with_capacity(tags.len());
            for tag in tags {
                names.push(tag.as_str().ok_or(INVALID)?.to_owned());
            }
            let first = names.remove(0);
            (first, names)
        }
        Some(Json::Array(_) | Json::Null) => return Ok(None),
        _ => return Err(INVALID),
    };
    let (imported_category, extra_imported_tags) = match settings.get("postImportTags") {
        None | Some(Json::Null) => (None, Vec::new()),
        Some(Json::Array(tags)) if tags.is_empty() => (None, Vec::new()),
        Some(Json::Array(tags)) => {
            let mut names = Vec::with_capacity(tags.len());
            for tag in tags {
                names.push(tag.as_str().ok_or(INVALID)?.to_owned());
            }
            let first = names.remove(0);
            (Some(first), names)
        }
        _ => return Err(INVALID),
    };
    let directory = nonempty(string(settings, "destination")?);
    let additional_tags = match settings.get("additionalTags") {
        None | Some(Json::Null) => Vec::new(),
        Some(Json::Array(items)) => {
            let mut codes = Vec::with_capacity(items.len());
            for item in items {
                let code = item
                    .as_u64()
                    .and_then(|n| u8::try_from(n).ok())
                    .ok_or(INVALID)?;
                codes.push(code);
            }
            codes
        }
        _ => return Err(INVALID),
    };
    let add_paused = if tv {
        used.push("startOnAdd");
        settings.contains_key("startOnAdd") && !flag(settings, "startOnAdd")?
    } else {
        used.push("addPaused");
        flag(settings, "addPaused")?
    };
    Ok(Some(TorrentLabelScope {
        category,
        imported_category,
        directory,
        extra_tags,
        extra_imported_tags,
        additional_tags,
        add_paused,
        ..Default::default()
    }))
}

/// Malformed typed settings fail the import. Unsupported combinations are archived whole; the
/// writer then also withholds any indexer explicitly bound to that unresolved client.
pub(super) fn read(
    kind: &str,
    settings: &Map<String, Json>,
    tv: bool,
    used: &mut Vec<&'static str>,
) -> Result<Option<(ProviderSettings, Option<Credentials>)>> {
    // Neither pinned RQbitSettings contract names a root or category. A URL alone cannot
    // authorize a native <root>/<category>/<hash> tree. Leave any bound indexer unresolved.
    if kind == "rqbit" || (kind == "tribler" && !tv) {
        return Ok(None);
    }
    let Some(endpoint) = client_url(kind, settings, used)? else {
        return Ok(None);
    };
    let credentials = credentials(kind, settings, used)?;
    if (credentials.is_none()
        && matches!(
            kind,
            "deluge"
                | "downloadstation"
                | "usenetdownloadstation"
                | "utorrent"
                | "sabnzbd"
                | "hadouken"
                | "freebox"
                | "tribler"
        ))
        || credentials.as_ref().is_some_and(|value| !value.valid(kind))
        || (matches!(kind, "hadouken" | "vuze")
            && matches!(&credentials, Some(Credentials::UsernamePassword { username, .. }) if username.contains(':')))
    {
        return Ok(None);
    }
    // A masked secret is not an authorization, and an unrecognized credential form may never
    // turn into unauthenticated access. No secret value or unknown key name enters the report.
    let secret_fields: &[&str] = if kind == "freebox" {
        &["appId", "appToken"]
    } else {
        &["apiKey", "secretToken", "username", "password"]
    };
    for &key in secret_fields {
        if let Some(value) = string(settings, key)?.filter(|v| !v.is_empty())
            && (value == "********" || (!used.contains(&key) && credentials.is_none()))
        {
            return Ok(None);
        }
    }
    let (category, imported, directory, recent, older) = if tv {
        (
            "tvCategory",
            "tvImportedCategory",
            "tvDirectory",
            "recentTvPriority",
            "olderTvPriority",
        )
    } else {
        (
            "movieCategory",
            "movieImportedCategory",
            "movieDirectory",
            "recentMoviePriority",
            "olderMoviePriority",
        )
    };
    let default_label = if tv { "tv-sonarr" } else { "radarr" };
    let category_or = |default: &str| -> Result<String> {
        if settings.contains_key(category) {
            Ok(string(settings, category)?.unwrap_or_default().to_owned())
        } else {
            Ok(default.to_owned())
        }
    };
    let queue = |key| match number(settings, key, 0)? {
        0 => Ok(TorrentQueuePriority::Last),
        1 => Ok(TorrentQueuePriority::First),
        _ => Err(INVALID),
    };
    let configuration = match kind {
        "qbittorrent" => {
            used.extend([
                category,
                imported,
                recent,
                older,
                "initialState",
                "contentLayout",
                "sequentialOrder",
                "firstAndLast",
            ]);
            if tv {
                used.extend(["addSeriesTags", "seedTimeType"]);
            }
            let scope = DownloadScope {
                category: category_or(default_label)?,
                imported_category: nonempty(string(settings, imported)?),
                recent_priority: queue(recent)?.wire() as i8,
                older_priority: queue(older)?.wire() as i8,
                initial_state: match number(settings, "initialState", 0)? {
                    0 => DownloadInitialState::Started,
                    1 => DownloadInitialState::Forced,
                    2 => DownloadInitialState::Stopped,
                    _ => return Err(INVALID),
                },
                content_layout: match number(settings, "contentLayout", 0)? {
                    0 => DownloadContentLayout::Default,
                    1 => DownloadContentLayout::Original,
                    2 => DownloadContentLayout::Subfolder,
                    _ => return Err(INVALID),
                },
                sequential_order: flag(settings, "sequentialOrder")?,
                first_last_first: flag(settings, "firstAndLast")?,
                add_tags: tv && flag(settings, "addSeriesTags")?,
                use_inactive_seeding_time: tv
                    && match number(settings, "seedTimeType", 0)? {
                        0 => false,
                        1 => true,
                        _ => return Err(INVALID),
                    },
                tags: None,
            };
            let (tv, movies) = scopes(tv, scope);
            ProviderSettings::Qbittorrent {
                endpoint,
                tv,
                movies,
            }
        }
        "sabnzbd" => {
            used.extend([category, recent, older]);
            let priority = |key| match number(settings, key, -100)? {
                -100 => Ok(UsenetPriority::Default),
                -2 => Ok(UsenetPriority::Paused),
                -1 => Ok(UsenetPriority::Low),
                0 => Ok(UsenetPriority::Normal),
                1 => Ok(UsenetPriority::High),
                2 => Ok(UsenetPriority::Force),
                _ => Err(INVALID),
            };
            let scope = UsenetScope {
                category: category_or(if tv { "tv" } else { "movies" })?,
                recent_priority: priority(recent)?,
                older_priority: priority(older)?,
                ..Default::default()
            };
            let (tv, movies) = scopes(tv, scope);
            ProviderSettings::Sabnzbd {
                endpoint,
                tv,
                movies,
            }
        }
        "usenetdownloadstation" => {
            // Sonarr uses tvCategory/tvDirectory; Radarr DownloadStationSettings uses
            // movieCategory/movieDirectory (and older exports may carry tvCategory/tvDirectory).
            let (cat_key, dir_key) = if !tv
                && (settings.contains_key("movieCategory")
                    || settings.contains_key("movieDirectory"))
            {
                ("movieCategory", "movieDirectory")
            } else {
                ("tvCategory", "tvDirectory")
            };
            used.extend([cat_key, dir_key]);
            let Some(category) = nonempty(string(settings, cat_key)?) else {
                return Ok(None);
            };
            if string(settings, dir_key)?.is_some_and(|d| !d.is_empty()) {
                return Ok(None);
            }
            let scope = UsenetScope {
                category,
                ..Default::default()
            };
            let (tv, movies) = scopes(tv, scope);
            ProviderSettings::UsenetDownloadStation {
                endpoint,
                tv,
                movies,
            }
        }
        "nzbget" => {
            used.extend([category, recent, older, "addPaused"]);
            let priority = |key| match number(settings, key, 0)? {
                -100 => Ok(NzbgetPriority::VeryLow),
                -50 => Ok(NzbgetPriority::Low),
                0 => Ok(NzbgetPriority::Normal),
                50 => Ok(NzbgetPriority::High),
                100 => Ok(NzbgetPriority::VeryHigh),
                900 => Ok(NzbgetPriority::Force),
                _ => Err(INVALID),
            };
            let scope = NzbgetScope {
                category: category_or(if tv { "tv" } else { "Movies" })?,
                recent_priority: priority(recent)?,
                older_priority: priority(older)?,
                add_paused: flag(settings, "addPaused")?,
                ..Default::default()
            };
            let (tv, movies) = scopes(tv, scope);
            ProviderSettings::Nzbget {
                endpoint,
                tv,
                movies,
            }
        }
        "freebox" | "tribler" => {
            let (label_key, directory_key) = if kind == "freebox" {
                ("category", "destinationDirectory")
            } else {
                ("tvCategory", "tvDirectory")
            };
            used.extend([label_key, directory_key]);
            let directory = nonempty(string(settings, directory_key)?);
            let category = match (nonempty(string(settings, label_key)?), &directory) {
                (Some(category), None) => category,
                // Native explicit-directory mode uses a fixed internal scope name, not a subfolder.
                (None, Some(_)) => kind.to_owned(),
                _ => return Ok(None),
            };
            let mut scope = TorrentLabelScope {
                category,
                ..Default::default()
            };
            if kind == "freebox" {
                used.extend(["recentPriority", "olderPriority", "addPaused"]);
                scope.recent_priority = queue("recentPriority")?;
                scope.older_priority = queue("olderPriority")?;
                scope.add_paused = flag(settings, "addPaused")?;
                let (tv, movies) = scopes(tv, scope);
                ProviderSettings::Freebox {
                    endpoint,
                    directory,
                    tv,
                    movies,
                }
            } else {
                used.extend(["anonymityLevel", "safeSeeding"]);
                let anonymity_level =
                    i32::try_from(number(settings, "anonymityLevel", 1)?).map_err(|_| INVALID)?;
                ProviderSettings::Tribler {
                    endpoint,
                    tv: Some(scope),
                    movies: None,
                    anonymity_level,
                    safe_seeding: !settings.contains_key("safeSeeding")
                        || flag(settings, "safeSeeding")?,
                    directory,
                }
            }
        }
        "transmission" | "vuze" => {
            used.extend([category, imported, directory, recent, older, "addPaused"]);
            let placement = if let Some(path) = nonempty(string(settings, directory)?) {
                if string(settings, category)?.is_some_and(|c| !c.is_empty()) {
                    return Ok(None);
                }
                TorrentPlacement::Directory { directory: path }
            } else {
                // Vuze's plugin has no labels; absent placement is daemon-wide, not a default.
                TorrentPlacement::Category {
                    category: category_or(if kind == "vuze" { "" } else { default_label })?,
                }
            };
            let scope = TransmissionScope {
                placement,
                imported_category: nonempty(string(settings, imported)?),
                recent_priority: queue(recent)?,
                older_priority: queue(older)?,
                add_paused: flag(settings, "addPaused")?,
                tags: None,
            };
            let (tv, movies) = scopes(tv, scope);
            if kind == "vuze" {
                ProviderSettings::Vuze {
                    endpoint,
                    tv,
                    movies,
                }
            } else {
                ProviderSettings::Transmission {
                    endpoint,
                    tv,
                    movies,
                }
            }
        }
        _ => {
            let scope = match kind {
                "hadouken" => {
                    used.push("category");
                    let category = if settings.contains_key("category") {
                        string(settings, "category")?.unwrap_or_default()
                    } else if tv {
                        "sonarr-tv"
                    } else {
                        "radarr"
                    };
                    TorrentLabelScope {
                        category: category.to_owned(),
                        ..Default::default()
                    }
                }
                "aria2" => {
                    used.push("directory");
                    // Only a single named subfolder is representable. Do not use the basename of
                    // an absolute directory: it might refer to another domain's download root.
                    let Some(category) = nonempty(string(settings, "directory")?) else {
                        return Ok(None);
                    };
                    TorrentLabelScope {
                        category,
                        ..Default::default()
                    }
                }
                "downloadstation" => {
                    let (cat_key, dir_key) = if !tv
                        && (settings.contains_key("movieCategory")
                            || settings.contains_key("movieDirectory"))
                    {
                        ("movieCategory", "movieDirectory")
                    } else {
                        ("tvCategory", "tvDirectory")
                    };
                    used.extend([cat_key, dir_key]);
                    let Some(category) = nonempty(string(settings, cat_key)?) else {
                        return Ok(None);
                    };
                    TorrentLabelScope {
                        category,
                        directory: nonempty(string(settings, dir_key)?),
                        ..Default::default()
                    }
                }
                "flood" => {
                    let Some(scope) = flood_scope(settings, tv, used)? else {
                        return Ok(None);
                    };
                    scope
                }
                "rtorrent" => {
                    used.extend([category, imported, directory, recent, older, "addStopped"]);
                    let priority = |key| match number(settings, key, 2)? {
                        0 => Ok(TorrentQueuePriority::VeryLow),
                        1 => Ok(TorrentQueuePriority::Low),
                        2 => Ok(TorrentQueuePriority::Last),
                        3 => Ok(TorrentQueuePriority::First),
                        _ => Err(INVALID),
                    };
                    let (recent_priority, older_priority) = (priority(recent)?, priority(older)?);
                    TorrentLabelScope {
                        category: category_or(default_label)?,
                        imported_category: nonempty(string(settings, imported)?),
                        directory: nonempty(string(settings, directory)?),
                        recent_priority,
                        older_priority,
                        add_paused: flag(settings, "addStopped")?,
                        ..Default::default()
                    }
                }
                "deluge" => {
                    used.extend([
                        category,
                        imported,
                        recent,
                        older,
                        "addPaused",
                        "downloadDirectory",
                        "completedDirectory",
                    ]);
                    TorrentLabelScope {
                        category: category_or(default_label)?,
                        imported_category: nonempty(string(settings, imported)?),
                        directory: nonempty(string(settings, "downloadDirectory")?),
                        completed_directory: nonempty(string(settings, "completedDirectory")?),
                        recent_priority: queue(recent)?,
                        older_priority: queue(older)?,
                        add_paused: flag(settings, "addPaused")?,
                        ..Default::default()
                    }
                }
                "utorrent" => {
                    // The persisted property is IntialState (sic) in both source contracts.
                    used.extend([category, imported, recent, older, "intialState"]);
                    let (add_paused, state) = match number(settings, "intialState", 0)? {
                        0 => (false, None),
                        1 => (false, Some("forced")),
                        2 => (true, Some("paused")),
                        3 => (true, None),
                        _ => return Err(INVALID),
                    };
                    TorrentLabelScope {
                        category: category_or(default_label)?,
                        imported_category: nonempty(string(settings, imported)?),
                        recent_priority: queue(recent)?,
                        older_priority: queue(older)?,
                        add_paused,
                        utorrent_initial_state: state.map(str::to_owned),
                        ..Default::default()
                    }
                }
                _ => return Err(INVALID),
            };
            let (tv, movies) = scopes(tv, scope);
            ProviderSettings::from_label_parts(kind, endpoint, tv, movies).ok_or(INVALID)?
        }
    };
    // An unrecognized login, destination or policy must not disappear from an executable client.
    if matches!(kind, "freebox" | "hadouken" | "tribler" | "vuze")
        && settings
            .iter()
            .any(|(key, value)| !used.contains(&key.as_str()) && !value.is_null() && value != "")
    {
        return Ok(None);
    }
    // An ordinary unknown option is reported separately. A recognized ownership or add-state
    // field belonging to another client or application must not be replaced with a default.
    for key in [
        "tvCategory",
        "movieCategory",
        "tvImportedCategory",
        "movieImportedCategory",
        "tvDirectory",
        "movieDirectory",
        "downloadDirectory",
        "directory",
        "tags",
        "initialState",
        "intialState",
        "startOnAdd",
        "addPaused",
        "addStopped",
    ] {
        if !used.contains(&key)
            && settings
                .get(key)
                .is_some_and(|value| !value.is_null() && value != "")
        {
            return Ok(None);
        }
    }
    Ok(configuration
        .validate()
        .is_ok()
        .then_some((configuration, credentials)))
}
