//! Independent adapters for archived provider configuration; never invoke a provider.
use super::*;
use crate::{
    library::Change,
    providers::{
        Credentials, DownloadContentLayout, DownloadInitialState, DownloadScope, FeedScope,
        ImportOutcome, ImportSource, IndexerParameter, MovieIndexerScope, ProviderInput,
        ProviderSettings, TrackerKind, TrackerScope, TvIndexerScope, UsenetPriority, UsenetScope,
        administration::MAX_SCOPE_TAGS,
    },
};
use serde_json::{Map, Value as Json};

pub(super) struct ProviderRecord {
    table: &'static str,
    id: i64,
    input: ProviderInput,
    download_client_source_id: Option<i64>,
    tags: Vec<i64>,
}
const INVALID: ImportError = ImportError("invalid source provider settings");
fn string<'a>(settings: &'a Map<String, Json>, key: &str) -> Result<Option<&'a str>> {
    match settings.get(key) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(s)) => Ok(Some(s)),
        _ => Err(INVALID),
    }
}
fn flag(settings: &Map<String, Json>, key: &str) -> Result<bool> {
    match settings.get(key) {
        None => Ok(false),
        Some(Json::Bool(v)) => Ok(*v),
        _ => Err(INVALID),
    }
}
// Older/partial snapshots carry no evidence that an absent operation was enabled.
// Preserve reconstruction, but keep each absent policy disabled and report the gap.
fn operation_flags(row: &Record, unsupported: &mut Vec<Unsupported>) -> Result<[bool; 3]> {
    let mut flags = [false; 3];
    for (index, key) in [
        "EnableRss",
        "EnableAutomaticSearch",
        "EnableInteractiveSearch",
    ]
    .into_iter()
    .enumerate()
    {
        flags[index] = match row.get(key) {
            Some(Value::Integer(0)) => false,
            Some(Value::Integer(1)) => true,
            None => {
                unsupported.push(Unsupported {
                    table: "Indexers".into(),
                    rows: 1,
                    columns: vec![format!("{key} (absent; imported disabled)")],
                });
                false
            }
            _ => return Err(INVALID),
        };
    }
    Ok(flags)
}
fn number(settings: &Map<String, Json>, key: &str, default: i64) -> Result<i64> {
    match settings.get(key) {
        None => Ok(default),
        Some(v) => v.as_i64().ok_or(INVALID),
    }
}
fn categories(settings: &Map<String, Json>, key: &str, required: bool) -> Result<Vec<u32>> {
    match settings.get(key) {
        None if !required => Ok(Vec::new()),
        Some(Json::Array(v)) if v.len() <= 64 => v
            .iter()
            .map(|v| {
                v.as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or(INVALID)
            })
            .collect(),
        _ => Err(INVALID),
    }
}
fn nonempty(value: Option<&str>) -> Option<String> {
    value.filter(|s| !s.is_empty()).map(str::to_owned)
}
fn endpoint(base: &str, path: &str) -> Result<String> {
    // Concatenate path components only. URL joins could replace the intended origin or base path.
    if !path.is_empty() && (!path.starts_with('/') || path.starts_with("//")) {
        return Err(INVALID);
    }
    if path.contains(['?', '#', '\\']) || path.split('/').any(|p| p == ".." || p == ".") {
        return Err(INVALID);
    }
    Ok(format!("{}{}", base.trim_end_matches('/'), path))
}
// form_urlencoded is deliberately forgiving; reject malformed bytes before using it.
fn validate_encoding(raw: &str) -> Result<()> {
    let bytes = raw.as_bytes();
    if !bytes.contains(&b'%') {
        return Ok(());
    }
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = bytes.get(i + 1..i + 3).ok_or(INVALID)?;
            let nibble = |b: u8| match b {
                b'0'..=b'9' => Some(b - b'0'),
                b'a'..=b'f' => Some(b - b'a' + 10),
                b'A'..=b'F' => Some(b - b'A' + 10),
                _ => None,
            };
            decoded.push(nibble(hex[0]).ok_or(INVALID)? * 16 + nibble(hex[1]).ok_or(INVALID)?);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    std::str::from_utf8(&decoded).map_err(|_| INVALID)?;
    Ok(())
}
fn parameters(raw: &str, iptorrents: bool) -> Result<Vec<IndexerParameter>> {
    if raw.len() > 8192 {
        return Err(INVALID);
    }
    validate_encoding(raw)?;
    // Split before decoding: an escaped semicolon in an IPTorrents passkey is data.
    Ok(raw
        .split(|c| iptorrents && c == ';')
        .flat_map(|segment| url::form_urlencoded::parse(segment.as_bytes()))
        .map(|(name, value)| IndexerParameter {
            name: name.into_owned(),
            value: value.into_owned(),
        })
        .collect())
}

fn additional_parameters(settings: &Map<String, Json>) -> Result<Vec<IndexerParameter>> {
    let raw = string(settings, "additionalParameters")?.unwrap_or("");
    if !raw.is_empty() && !raw.starts_with('&') {
        return Err(INVALID);
    }
    parameters(raw, false)
}

fn scoped_parameters(
    tv: bool,
    parameters: Vec<IndexerParameter>,
) -> (Vec<IndexerParameter>, Vec<IndexerParameter>) {
    if tv {
        (parameters, Vec::new())
    } else {
        (Vec::new(), parameters)
    }
}

fn feed_access(
    tv: bool,
    parameters: Vec<IndexerParameter>,
    cookie: Option<String>,
) -> Option<Credentials> {
    if parameters.is_empty() && cookie.is_none() {
        return None;
    }
    let (tv_parameters, movie_parameters) = scoped_parameters(tv, parameters);
    Some(Credentials::Feed {
        cookie,
        tv_parameters,
        movie_parameters,
    })
}

fn tracker_kind(implementation: &str) -> Option<TrackerKind> {
    Some(match implementation {
        "Nyaa" => TrackerKind::Nyaa,
        "Fanzub" => TrackerKind::Fanzub,
        "IPTorrents" => TrackerKind::Iptorrents,
        "Torrentleech" => TrackerKind::Torrentleech,
        "BroadcastheNet" => TrackerKind::Broadcasthenet,
        "FileList" => TrackerKind::Filelist,
        "HDBits" => TrackerKind::Hdbits,
        "PassThePopcorn" => TrackerKind::Passthepopcorn,
        "TorrentPotato" => TrackerKind::Torrentpotato,
        _ => return None,
    })
}

// Only malformed data fails the import. A well-formed but unrepresentable source
// stays archived instead of becoming a different (e.g. unauthenticated) provider.
fn indexer(
    implementation: &str,
    tracker: Option<TrackerKind>,
    settings: &Map<String, Json>,
    tv: bool,
    [
        enable_rss,
        enable_automatic_search,
        enable_interactive_search,
    ]: [bool; 3],
    used: &mut Vec<&'static str>,
) -> Result<Option<(ProviderSettings, Option<Credentials>)>> {
    use TrackerKind::*;
    used.push("baseUrl");
    let base = match string(settings, "baseUrl")? {
        Some(base) => base,
        None if settings.contains_key("baseUrl") => return Err(INVALID),
        None => match tracker {
            Some(Broadcasthenet) => "https://api.broadcasthe.net/",
            Some(Fanzub) => "http://fanzub.com/rss/",
            Some(Filelist) => "https://filelist.io",
            Some(Hdbits) => "https://hdbits.org",
            Some(Torrentleech) => "http://rss.torrentleech.org",
            Some(Passthepopcorn) => "https://passthepopcorn.me",
            Some(Torrentpotato) => "http://127.0.0.1",
            _ => return Err(INVALID),
        },
    };
    if base.trim() != base || base.contains('\\') || base.chars().any(char::is_control) {
        return Err(INVALID);
    }
    let url = url::Url::parse(base).map_err(|_| INVALID)?;
    let feed = implementation == "TorrentRssIndexer";
    if !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || (url.query().is_some() && !feed && tracker != Some(Iptorrents))
    {
        return Ok(None);
    }
    // The native endpoint is public. Arbitrary RSS path components can be account
    // keys, and unlike the query have no private representation in a feed scope.
    let (base, query) = if feed || matches!(tracker, Some(Iptorrents | Torrentleech)) {
        if !matches!(
            url.path().trim_end_matches('/'),
            "" | "/feed"
                | "/rss"
                | "/t.rss"
                | "/rss.php"
                | "/feed.php"
                | "/feed.xml"
                | "/rss.xml"
                | "/index.php"
                | "/api/rss"
                | "/api/feed"
        ) {
            return Ok(None);
        }
        let query = url.query().unwrap_or("");
        if feed && query.split('&').any(|p| !p.is_empty() && !p.contains('=')) {
            return Ok(None);
        }
        if !feed && query.contains(';') && !query.split(';').any(|p| p == "download") {
            return Ok(None);
        }
        let public = &url[..url::Position::AfterPath];
        let public = if tracker == Some(Torrentleech) {
            public.trim_end_matches('/')
        } else {
            public
        };
        (public, query)
    } else {
        (base, "")
    };
    let torrent = !matches!(implementation, "Newznab" | "Fanzub");
    let minimum_seeders = if torrent {
        used.push("minimumSeeders");
        let minimum = number(settings, "minimumSeeders", 1)?;
        if minimum > i64::from(crate::providers::MAX_MINIMUM_SEEDERS) {
            return Ok(None);
        }
        Some(u32::try_from(minimum).map_err(|_| INVALID)?)
    } else {
        None
    };
    let required_flags = if torrent && !tv {
        used.push("requiredFlags");
        let flags = categories(settings, "requiredFlags", false)?;
        if !crate::providers::indexer_options::valid_movie_flags(&flags) {
            return Ok(None);
        }
        flags
    } else {
        Vec::new()
    };
    if feed {
        used.extend(["cookie", "allowZeroSize"]);
        let credentials = feed_access(
            tv,
            parameters(query, false)?,
            nonempty(string(settings, "cookie")?),
        );
        if credentials.as_ref().is_some_and(|c| !c.valid("torrentrss")) {
            return Ok(None);
        }
        let scope = FeedScope {
            enable_rss,
            minimum_seeders,
            allow_zero_size: flag(settings, "allowZeroSize")?,
            required_flags,
        };
        let (tv, movies) = if tv {
            (Some(scope), None)
        } else {
            (None, Some(scope))
        };
        return Ok(Some((
            ProviderSettings::Torrentrss {
                endpoint: base.into(),
                tv,
                movies,
            },
            credentials,
        )));
    }

    if let Some(kind) = tracker {
        let mut scope = TrackerScope {
            enable_rss,
            enable_automatic_search: Some(enable_automatic_search),
            enable_interactive_search: Some(enable_interactive_search),
            minimum_seeders,
            required_flags,
            categories: Vec::new(),
            anime_categories: Vec::new(),
            anime_standard_format_search: false,
            codecs: Vec::new(),
            mediums: Vec::new(),
        };
        if tv && matches!(kind, Nyaa | Fanzub) {
            used.push("animeStandardFormatSearch");
            scope.anime_standard_format_search = flag(settings, "animeStandardFormatSearch")?;
        }
        if kind.categorised() {
            used.push("categories");
            scope.categories = if settings.contains_key("categories") {
                categories(settings, "categories", true)?
            } else {
                match (kind, tv) {
                    (Filelist, true) => vec![23, 21, 27],
                    (Filelist, false) => vec![1, 4, 19, 6],
                    (_, true) => vec![2, 3],
                    (_, false) => vec![1],
                }
            };
            if kind == Filelist && tv {
                used.push("animeCategories");
                scope.anime_categories = categories(settings, "animeCategories", false)?;
            }
            // An empty native selection means defaults, not an unrestricted source request.
            if scope.categories.is_empty() && scope.anime_categories.is_empty() {
                return Ok(None);
            }
            if kind == Hdbits {
                used.extend(["codecs", "mediums"]);
                scope.codecs = categories(settings, "codecs", false)?;
                scope.mediums = categories(settings, "mediums", false)?;
            }
        }
        let (location, credentials) = match kind {
            Nyaa => {
                used.push("additionalParameters");
                let mut params = additional_parameters(settings)?;
                // Explicit page=rss means the selectors are complete. An absent setting
                // instead uses the native pinned defaults without creating a credential.
                if settings.contains_key("additionalParameters")
                    && !params.iter().any(|p| p.name == "page" && p.value == "rss")
                    && (!params
                        .iter()
                        .any(|p| matches!(p.name.as_str(), "cats" | "c"))
                        || !params
                            .iter()
                            .any(|p| matches!(p.name.as_str(), "filter" | "f")))
                {
                    params.insert(
                        0,
                        IndexerParameter {
                            name: "page".into(),
                            value: "rss".into(),
                        },
                    );
                }
                (endpoint(base, "/")?, feed_access(tv, params, None))
            }
            Fanzub => (base.into(), None),
            Iptorrents => {
                let Some(access) = feed_access(tv, parameters(query, true)?, None) else {
                    return Ok(None);
                };
                (base.into(), Some(access))
            }
            Torrentleech | Broadcasthenet => {
                used.push("apiKey");
                let Some(api_key) = nonempty(string(settings, "apiKey")?) else {
                    return Ok(None);
                };
                (base.into(), Some(Credentials::ApiKey { api_key }))
            }
            Filelist | Hdbits | Passthepopcorn | Torrentpotato => {
                let (user, key, path) = match kind {
                    Filelist => ("username", "passkey", "/api.php"),
                    Hdbits => ("username", "apiKey", "/api/torrents"),
                    Passthepopcorn => ("apiUser", "apiKey", "/torrents.php"),
                    _ => ("user", "passkey", ""),
                };
                used.extend([user, key]);
                let username = string(settings, user)?.unwrap_or("");
                let Some(password) = nonempty(string(settings, key)?) else {
                    return Ok(None);
                };
                if username.is_empty() && kind != Torrentpotato {
                    return Ok(None);
                }
                let location = if path.is_empty() {
                    base.into()
                } else {
                    endpoint(base, path)?
                };
                (
                    location,
                    Some(Credentials::UsernamePassword {
                        username: username.into(),
                        password,
                    }),
                )
            }
        };
        if credentials.as_ref().is_some_and(|c| !c.valid(kind.name())) {
            return Ok(None);
        }
        let (tv, movies) = if tv {
            (Some(scope), None)
        } else {
            (None, Some(scope))
        };
        return Ok(Some((
            ProviderSettings::from_tracker_parts(kind, location, tv, movies),
            credentials,
        )));
    }

    used.extend(["apiKey", "apiPath", "categories", "additionalParameters"]);
    let path = match string(settings, "apiPath")? {
        Some(path) => path,
        None if settings.contains_key("apiPath") => return Err(INVALID),
        None => "/api",
    };
    let endpoint = endpoint(base, path)?;
    let cats = if settings.contains_key("categories") {
        categories(settings, "categories", true)?
    } else if tv {
        vec![5030, 5040]
    } else {
        vec![2000, 2010, 2020, 2030, 2040, 2045, 2050, 2060]
    };
    let (tv_scope, movies) = if tv {
        used.extend(["animeCategories", "animeStandardFormatSearch"]);
        (
            Some(TvIndexerScope {
                download_client_id: None,
                enable_rss,
                enable_automatic_search,
                enable_interactive_search,
                minimum_seeders,
                categories: cats,
                anime_categories: categories(settings, "animeCategories", false)?,
                anime_standard_format_search: flag(settings, "animeStandardFormatSearch")?,
            }),
            None,
        )
    } else {
        used.push("removeYear");
        (
            None,
            Some(MovieIndexerScope {
                download_client_id: None,
                enable_rss,
                enable_automatic_search,
                enable_interactive_search,
                minimum_seeders,
                required_flags,
                categories: cats,
                remove_year: flag(settings, "removeYear")?,
            }),
        )
    };
    let config = if implementation == "Torznab" {
        ProviderSettings::Torznab {
            endpoint,
            tv: tv_scope,
            movies,
        }
    } else {
        ProviderSettings::Newznab {
            endpoint,
            tv: tv_scope,
            movies,
        }
    };
    let parameters = additional_parameters(settings)?;
    let api_key = nonempty(string(settings, "apiKey")?);
    let credentials = if parameters.is_empty() {
        api_key.map(|api_key| Credentials::ApiKey { api_key })
    } else {
        let (tv_parameters, movie_parameters) = scoped_parameters(tv, parameters);
        Some(Credentials::Indexer {
            api_key,
            tv_parameters,
            movie_parameters,
        })
    };
    let kind = if torrent { "torznab" } else { "newznab" };
    if credentials.as_ref().is_some_and(|c| !c.valid(kind)) {
        return Ok(None);
    }
    Ok(Some((config, credentials)))
}

fn source_tags(row: &Record) -> Result<Vec<i64>> {
    // Both applications added nullable tag columns without backfilling old providers.
    let raw = match row.get("Tags") {
        None | Some(Value::Null) => return Ok(vec![]),
        Some(Value::Text(raw)) => raw,
        _ => return Err(INVALID),
    };
    let assignment = crate::tags::Assignment {
        mode: crate::tags::Mode::Replace,
        ids: serde_json::from_str(raw).map_err(|_| INVALID)?,
    };
    crate::tags::validate(&assignment).map_err(|_| INVALID)?;
    Ok(assignment.ids)
}
pub(super) fn read(
    source: &Source,
    app: Application,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<ProviderRecord>> {
    if ["Indexers", "DownloadClients"]
        .iter()
        .filter_map(|name| source.tables.get(*name))
        .map(|t| t.rows.len())
        .sum::<usize>()
        > 256
    {
        return Err(ImportError("snapshot exceeds provider limit"));
    }
    let mut output = Vec::new();
    let tv = matches!(app, Application::Sonarr);
    for table_name in ["Indexers", "DownloadClients"] {
        let Some(table) = source.tables.get(table_name) else {
            continue;
        };
        unsupported.retain(|u| u.table != table_name);
        let mut ids = std::collections::BTreeSet::new();
        for row in &table.rows {
            let id = positive(row, "Id")?;
            if !ids.insert(id) {
                return Err(ImportError("duplicate source provider identity"));
            }
            let implementation = text(row, "Implementation")?;
            let tracker = tracker_kind(implementation);
            let supported = if table_name == "Indexers" {
                matches!(implementation, "Torznab" | "Newznab" | "TorrentRssIndexer")
                    || tracker.is_some_and(|kind| {
                        let (series, movies) = kind.domains();
                        if tv { series } else { movies }
                    })
            } else {
                matches!(
                    implementation,
                    "QBittorrent"
                        | "NzbVortex"
                        | "Hadouken"
                        | "TorrentBlackhole"
                        | "UsenetBlackhole"
                        | "Pneumatic"
                ) || (tv && implementation == "TriblerDownloadClient")
            };
            if !supported {
                unsupported.push(Unsupported {
                    table: table_name.into(),
                    rows: 1,
                    columns: table.columns.clone(),
                });
                continue;
            }
            // Supported rows can appear in provider_conflicts as a TypeScript number, which cannot
            // round-trip larger IDs. Unsupported rows above stay archive-only and are not bounded.
            if id > 9_007_199_254_740_991 {
                return Err(INVALID);
            }
            if output.len() >= 256 {
                return Err(ImportError("snapshot exceeds supported provider limit"));
            }
            let contract = if implementation == "TriblerDownloadClient" {
                "TriblerDownload"
            } else {
                implementation
            };
            if row.get("ConfigContract").is_some_and(|v| {
                !matches!(v, Value::Text(name) if name.strip_suffix("Settings") == Some(contract))
            }) {
                return Err(INVALID);
            }
            let settings: Json =
                serde_json::from_str(text(row, "Settings")?).map_err(|_| INVALID)?;
            let settings = settings.as_object().ok_or(INVALID)?;
            let download_client_source_id = if table_name == "Indexers" {
                match row.get("DownloadClientId") {
                    // Source sentinel zero means no preference; it is absence, not an identity.
                    Some(Value::Integer(0)) => None,
                    Some(Value::Integer(id)) if *id > 0 => Some(*id),
                    None => {
                        unsupported.push(Unsupported {
                            table: table_name.into(),
                            rows: 1,
                            columns: vec![
                                "DownloadClientId (absent; source association unknown)".into(),
                            ],
                        });
                        None
                    }
                    _ => return Err(INVALID),
                }
            } else {
                None
            };
            let mut used = Vec::new();
            let (config, credentials) = if table_name == "Indexers" {
                let mut flags = operation_flags(row, unsupported)?;
                if download_client_source_id.is_some()
                    && !matches!(implementation, "Torznab" | "Newznab")
                {
                    unsupported.push(Unsupported {
                        table: table_name.into(),
                        rows: 1,
                        columns: vec![
                            "DownloadClientId (unsupported binding; indexer not reconstructed)"
                                .into(),
                        ],
                    });
                    continue;
                }
                if implementation == "TorrentRssIndexer"
                    || tracker.is_some_and(|kind| !kind.searchable())
                {
                    for (flag, name) in flags[1..]
                        .iter_mut()
                        .zip(["EnableAutomaticSearch", "EnableInteractiveSearch"])
                    {
                        if *flag {
                            unsupported.push(Unsupported {
                                table: table_name.into(),
                                rows: 1,
                                columns: vec![format!("{name} (RSS only)")],
                            });
                            *flag = false;
                        }
                    }
                }
                let Some(configuration) =
                    indexer(implementation, tracker, settings, tv, flags, &mut used)?
                else {
                    unsupported.push(Unsupported {
                        table: table_name.into(),
                        rows: 1,
                        columns: vec!["Settings (unsupported indexer configuration; indexer not reconstructed)".into()],
                    });
                    continue;
                };
                configuration
            } else if matches!(
                implementation,
                "TorrentBlackhole" | "UsenetBlackhole" | "Pneumatic"
            ) {
                let torrent = implementation == "TorrentBlackhole";
                let key = if torrent {
                    "torrentFolder"
                } else {
                    "nzbFolder"
                };
                let handoff = string(settings, key)?.ok_or(INVALID)?;
                let watch_key = if implementation == "Pneumatic" {
                    "strmFolder"
                } else {
                    "watchFolder"
                };
                let watch = string(settings, watch_key)?.ok_or(INVALID)?;
                let split = |path: &str| {
                    path.rsplit_once('/')
                        .map(|(parent, leaf)| (parent.to_owned(), leaf.to_owned()))
                };
                let pair = split(handoff).zip(split(watch));
                // Never invent a category or silently change the archived folders.
                // Unsupported layouts remain in the snapshot reconciliation report.
                let Some(((handoff_folder, category), (watch_folder, _))) =
                    pair.filter(|((a, x), (b, y))| {
                        x == y
                            && !a.is_empty()
                            && !b.is_empty()
                            && !x.is_empty()
                            && x.len() <= 64
                            && !matches!(x.as_str(), "." | "..")
                            && x.bytes().all(|c| {
                                c.is_ascii_lowercase()
                                    || c.is_ascii_digit()
                                    || matches!(c, b'.' | b'_' | b'-')
                            })
                            && crate::import::validate_path(handoff).is_ok()
                            && crate::import::validate_path(watch).is_ok()
                            && !crate::providers::blackhole::overlap(a, b)
                    })
                else {
                    unsupported.push(Unsupported {
                        table: table_name.into(),
                        rows: 1,
                        columns: vec!["Settings (incompatible watch folders)".into()],
                    });
                    continue;
                };
                used = vec![key, watch_key];
                let scope = UsenetScope {
                    category,
                    ..Default::default()
                };
                let (tv, movies) = (tv.then(|| scope.clone()), (!tv).then_some(scope));
                let config = if torrent {
                    if string(settings, "magnetFileExtension")?
                        .is_some_and(|v| !matches!(v, ".magnet" | "magnet"))
                    {
                        unsupported.push(Unsupported {
                            table: table_name.into(),
                            rows: 1,
                            columns: vec!["Settings (unsupported magnet extension)".into()],
                        });
                        continue;
                    }
                    used.extend(["saveMagnetFiles", "magnetFileExtension"]);
                    if flag(settings, "readOnly")? {
                        used.push("readOnly");
                    }
                    ProviderSettings::TorrentBlackhole {
                        handoff_folder,
                        watch_folder,
                        tv,
                        movies,
                        save_magnet_files: flag(settings, "saveMagnetFiles")?,
                    }
                } else if implementation == "Pneumatic" {
                    ProviderSettings::Pneumatic {
                        handoff_folder,
                        watch_folder,
                        tv,
                        movies,
                    }
                } else {
                    ProviderSettings::UsenetBlackhole {
                        handoff_folder,
                        watch_folder,
                        tv,
                        movies,
                    }
                };
                (config, None)
            } else {
                used.push("apiKey");
                let vortex = implementation == "NzbVortex";
                let hadouken = implementation == "Hadouken";
                let tribler = implementation == "TriblerDownloadClient";
                if tribler {
                    used.extend([
                        "host",
                        "port",
                        "urlBase",
                        "useSsl",
                        "tvCategory",
                        "tvDirectory",
                        "safeSeeding",
                        "anonymityLevel",
                    ]);
                } else if hadouken {
                    used = vec![
                        "host", "port", "urlBase", "useSsl", "category", "username", "password",
                    ];
                } else if vortex {
                    used.extend(["host", "port", "urlBase", "tvCategory"]);
                } else {
                    used.extend([
                        "host",
                        "port",
                        "useSsl",
                        "urlBase",
                        "username",
                        "password",
                        "initialState",
                        "contentLayout",
                        "sequentialOrder",
                        "firstAndLast",
                    ]);
                }
                let host = if settings.contains_key("host") {
                    string(settings, "host")?.ok_or(INVALID)?
                } else {
                    "localhost"
                };
                if host.is_empty() || host.contains(['/', '?', '#', '@', '\\']) {
                    return Err(INVALID);
                }
                let port = u16::try_from(number(
                    settings,
                    "port",
                    if vortex {
                        4321
                    } else if tribler {
                        20100
                    } else if hadouken {
                        7070
                    } else {
                        8080
                    },
                )?)
                .ok()
                .filter(|p| *p > 0)
                .ok_or(INVALID)?;
                let host = if let Ok(ip) = host.parse::<std::net::Ipv6Addr>() {
                    format!("[{ip}]")
                } else if host.starts_with('[') && host.ends_with(']') {
                    format!(
                        "[{}]",
                        host[1..host.len() - 1]
                            .parse::<std::net::Ipv6Addr>()
                            .map_err(|_| INVALID)?
                    )
                } else if host.contains(':') {
                    return Err(INVALID);
                } else {
                    host.into()
                };
                let base = format!(
                    "{}://{host}:{port}",
                    if vortex || flag(settings, "useSsl")? {
                        "https"
                    } else {
                        "http"
                    }
                );
                let url = endpoint(&base, string(settings, "urlBase")?.unwrap_or(""))?;
                if tribler {
                    let directory = nonempty(string(settings, "tvDirectory")?);
                    let category = nonempty(string(settings, "tvCategory")?);
                    if category.is_none() && directory.is_none() {
                        // A daemon-wide watch cannot establish ownership of TV downloads.
                        unsupported.push(Unsupported {
                            table: table_name.into(),
                            rows: 1,
                            columns: vec!["Settings (unscoped Tribler)".into()],
                        });
                        continue;
                    }
                    if category.is_some() && directory.is_some() {
                        return Err(INVALID);
                    }
                    let anonymity_level = i32::try_from(number(settings, "anonymityLevel", 1)?)
                        .ok()
                        .filter(|h| *h >= 0)
                        .ok_or(INVALID)?;
                    let safe_seeding =
                        !settings.contains_key("safeSeeding") || flag(settings, "safeSeeding")?;
                    let scope = crate::providers::TorrentLabelScope {
                        category: category.unwrap_or_else(|| "tribler".into()),
                        recent_priority: Default::default(),
                        older_priority: Default::default(),
                        add_paused: false,
                        tags: None,
                    };
                    let api_key = nonempty(string(settings, "apiKey")?).ok_or(INVALID)?;
                    (
                        ProviderSettings::Tribler {
                            endpoint: url,
                            tv: Some(scope),
                            movies: None,
                            anonymity_level,
                            safe_seeding,
                            directory,
                        },
                        Some(Credentials::ApiKey { api_key }),
                    )
                } else if hadouken {
                    let scope = crate::providers::TorrentLabelScope {
                        category: string(settings, "category")?
                            .unwrap_or(if tv { "sonarr-tv" } else { "radarr" })
                            .into(),
                        recent_priority: Default::default(),
                        older_priority: Default::default(),
                        add_paused: false,
                        tags: None,
                    };
                    let credentials = match (
                        nonempty(string(settings, "username")?),
                        nonempty(string(settings, "password")?),
                    ) {
                        (Some(username), Some(password)) => {
                            Some(Credentials::UsernamePassword { username, password })
                        }
                        (None, None) => None,
                        _ => return Err(INVALID),
                    };
                    (
                        ProviderSettings::Hadouken {
                            endpoint: url,
                            tv: tv.then(|| scope.clone()),
                            movies: (!tv).then_some(scope),
                        },
                        credentials,
                    )
                } else if vortex {
                    // Both pinned contracts store the group as tvCategory, including Radarr.
                    let (recent, older, default_group) = if tv {
                        ("recentTvPriority", "olderTvPriority", "TV Shows")
                    } else {
                        ("recentMoviePriority", "olderMoviePriority", "Movies")
                    };
                    used.extend([recent, older]);
                    let priority = |key: &str| match number(settings, key, 0)? {
                        -1 => Ok(UsenetPriority::Low),
                        0 => Ok(UsenetPriority::Normal),
                        1 => Ok(UsenetPriority::High),
                        _ => Err(INVALID),
                    };
                    let scope = UsenetScope {
                        category: string(settings, "tvCategory")?
                            .unwrap_or(default_group)
                            .to_owned(),
                        recent_priority: priority(recent)?,
                        older_priority: priority(older)?,
                        tags: None,
                    };
                    let config = ProviderSettings::NzbVortex {
                        endpoint: url,
                        tv: tv.then(|| scope.clone()),
                        movies: (!tv).then_some(scope),
                    };
                    (
                        config,
                        nonempty(string(settings, "apiKey")?)
                            .map(|api_key| Credentials::ApiKey { api_key }),
                    )
                } else {
                    let (category, imported, recent, older) = if tv {
                        (
                            "tvCategory",
                            "tvImportedCategory",
                            "recentTvPriority",
                            "olderTvPriority",
                        )
                    } else {
                        (
                            "movieCategory",
                            "movieImportedCategory",
                            "recentMoviePriority",
                            "olderMoviePriority",
                        )
                    };
                    used.extend([category, imported, recent, older]);
                    if tv {
                        used.push("addSeriesTags")
                    }
                    let scope = DownloadScope {
                        category: if settings.contains_key(category) {
                            string(settings, category)?.ok_or(INVALID)?
                        } else if tv {
                            "tv-sonarr"
                        } else {
                            "radarr"
                        }
                        .into(),
                        imported_category: nonempty(string(settings, imported)?),
                        recent_priority: i8::try_from(number(settings, recent, 0)?)
                            .map_err(|_| INVALID)?,
                        older_priority: i8::try_from(number(settings, older, 0)?)
                            .map_err(|_| INVALID)?,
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
                        tags: None,
                    };
                    let config = ProviderSettings::Qbittorrent {
                        endpoint: url,
                        tv: tv.then(|| scope.clone()),
                        movies: (!tv).then_some(scope),
                    };
                    let api_key = nonempty(string(settings, "apiKey")?);
                    let username = nonempty(string(settings, "username")?);
                    let password = nonempty(string(settings, "password")?);
                    let secret = match (api_key, username, password) {
                        (Some(api_key), None, None) => Some(Credentials::ApiKey { api_key }),
                        (None, Some(username), Some(password)) => {
                            Some(Credentials::UsernamePassword { username, password })
                        }
                        (None, None, None) => None,
                        // Do not silently choose one of multiple supplied auth methods.
                        _ => return Err(INVALID),
                    };
                    (config, secret)
                }
            };
            let tags = source_tags(row)?;
            if table_name == "Indexers" && tags.len() > MAX_SCOPE_TAGS {
                unsupported.push(Unsupported {
                    table: table_name.into(),
                    rows: 1,
                    columns: vec!["Tags (scope limit exceeded; indexer not reconstructed)".into()],
                });
                continue;
            }
            let mut columns: Vec<String> = table
                .columns
                .iter()
                .filter(|c| {
                    c.as_str() != "Tags"
                        && !(table_name == "Indexers"
                            && matches!(
                                c.as_str(),
                                "EnableRss"
                                    | "EnableAutomaticSearch"
                                    | "EnableInteractiveSearch"
                                    | "DownloadClientId"
                            ))
                        && !matches!(
                            c.as_str(),
                            "Id" | "Name"
                                | "Implementation"
                                | "ConfigContract"
                                | "Settings"
                                | "Priority"
                        )
                })
                .cloned()
                .collect();
            if settings.keys().any(|k| !used.contains(&k.as_str())) {
                columns.push("Settings (unsupported fields)".into());
            }
            if !columns.is_empty() {
                unsupported.push(Unsupported {
                    table: table_name.into(),
                    rows: 1,
                    columns,
                })
            }
            output.push(ProviderRecord {
                table: table_name,
                id,
                download_client_source_id,
                tags,
                input: ProviderInput {
                    name: text(row, "Name")?.into(),
                    enabled: false,
                    priority: u8::try_from(integer(row, "Priority")?).map_err(|_| INVALID)?,
                    settings: config,
                    credentials: credentials.map_or(Change::Null, Change::Value),
                },
            });
        }
    }
    Ok(output)
}
// An unresolved row wrote nothing. Its dependents already treat it as absent: a bound indexer is
// not reconstructed and release profiles apply their unavailable-indexer rule. Only the caller's
// explicit opt-in lets the rest of the import commit around it.
pub(super) async fn write(
    conn: &Connection,
    records: &[ProviderRecord],
    options: ProviderOptions<'_>,
    report: &mut Report,
) -> Result<()> {
    let mut changes = crate::providers::HealthConfigurationChanges::default();
    let mut reconciled_clients = std::collections::BTreeSet::new();
    let media = if matches!(report.application, Application::Sonarr) {
        "tv"
    } else {
        "movies"
    };
    let mut tags = BTreeMap::new();
    if records.iter().any(|r| !r.tags.is_empty()) {
        let mut rows = conn
            .query(
                "SELECT m.source_id, t.id FROM snapshot_mappings m
             JOIN tags t ON t.id=m.destination_id AND t.media_type=?
             WHERE m.application=? AND m.fingerprint=? AND m.destination_table='tags'",
                params![
                    media,
                    report.application.name(),
                    report.fingerprint.as_str()
                ],
            )
            .await?;
        while let Some(row) = rows.next().await? {
            tags.insert(row.get::<i64>(0)?, row.get::<i64>(1)?);
        }
    }
    // The source iterator places indexers first; resolve client mappings before executable indexers.
    for record in records
        .iter()
        .filter(|r| r.table == "DownloadClients")
        .chain(records.iter().filter(|r| r.table == "Indexers"))
    {
        let download_client_id = if let Some(source_id) = record.download_client_source_id {
            let mapped = if reconciled_clients.contains(&source_id) {
                conn.query("SELECT m.provider_id FROM snapshot_provider_mappings m JOIN providers p ON p.id=m.provider_id JOIN provider_scopes s ON s.provider_id=p.id JOIN provider_implementations i ON i.implementation=p.implementation WHERE m.application=? AND m.fingerprint=? AND m.source_table='DownloadClients' AND m.source_id=? AND i.kind='download_client' AND s.media_type=?", params![report.application.name(),report.fingerprint.as_str(),source_id,media]).await?.next().await?
            } else {
                None
            };
            let Some(mapped) = mapped else {
                // Never turn an explicit but unresolved source preference into an unbound executable indexer.
                report.unsupported.push(Unsupported {
                    table: "Indexers".into(),
                    rows: 1,
                    columns: vec!["DownloadClientId (unmapped; indexer not reconstructed)".into()],
                });
                report.provider_conflicts.push(ProviderConflict {
                    table: record.table,
                    source_id: record.id,
                    reason: ProviderConflictReason::ClientUnmapped,
                    candidates: 0,
                    blocking: false,
                });
                continue;
            };
            let id = mapped.get::<String>(0)?;
            // The mapped row must be fully released before another statement uses the connection.
            drop(mapped);
            Some(uuid::Uuid::parse_str(&id).map_err(|_| INVALID)?)
        } else {
            None
        };
        let Some(mut ids) = record
            .tags
            .iter()
            .map(|id| tags.get(id).copied())
            .collect::<Option<Vec<_>>>()
        else {
            let reason = if record.table == "Indexers" {
                "Tags (unmapped; indexer not reconstructed)"
            } else {
                "Tags (unmapped; client not reconstructed)"
            };
            report.unsupported.push(Unsupported {
                table: record.table.into(),
                rows: 1,
                columns: vec![reason.into()],
            });
            continue;
        };
        ids.sort_unstable();
        let (indexer_tags, download_client_tags) = if record.table == "Indexers" {
            (ids, None)
        } else {
            (Vec::new(), Some(ids))
        };
        let mapped=conn.query("SELECT provider_id FROM snapshot_provider_mappings WHERE application=? AND fingerprint=? AND source_table=? AND source_id=?",params![report.application.name(),report.fingerprint.clone(),record.table,record.id]).await?.next().await?.map(|r|r.get::<String>(0)).transpose()?;
        let outcome = crate::providers::import_configuration(
            conn,
            options.key,
            &record.input,
            download_client_id,
            download_client_tags,
            &mut changes,
            &ImportSource {
                application: report.application.name(),
                fingerprint: &report.fingerprint,
                table: record.table,
                id: record.id,
                indexer_tags: &indexer_tags,
            },
            mapped.as_deref(),
        )
        .await
        .map_err(ImportError)?;
        match outcome {
            ImportOutcome::Mapped {
                id,
                revision,
                created,
            } => {
                if created {
                    for tag in &indexer_tags {
                        conn.execute(
                            "INSERT INTO provider_scope_tags(provider_id,media_type,tag_id) VALUES(?,?,?)",
                            params![id.as_str(), media, *tag],
                        ).await?;
                    }
                    report.mapped += 1
                } else {
                    report.duplicates += 1
                }
                conn.execute("INSERT INTO snapshot_provider_mappings(application,fingerprint,source_table,source_id,provider_id,provider_revision) VALUES(?,?,?,?,?,?) ON CONFLICT DO NOTHING",params![report.application.name(),report.fingerprint.clone(),record.table,record.id,id,revision]).await?;
                if record.table == "DownloadClients" {
                    reconciled_clients.insert(record.id);
                }
            }
            ImportOutcome::Conflict { reason, candidates } => {
                let blocking = !options.allow_unmapped;
                if blocking {
                    report.conflicts += 1
                }
                report.provider_conflicts.push(ProviderConflict {
                    table: record.table,
                    source_id: record.id,
                    reason,
                    candidates,
                    blocking,
                });
            }
        }
    }
    changes.finish(conn).await.map_err(ImportError)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source(table: &str, implementation: &str, settings: &str) -> Source {
        let row = Record::from([
            ("Id".into(), Value::Integer(1)),
            ("Name".into(), Value::Text("Defaulted".into())),
            ("Implementation".into(), Value::Text(implementation.into())),
            ("Priority".into(), Value::Integer(1)),
            ("Settings".into(), Value::Text(settings.into())),
        ]);
        let columns = row.keys().cloned().collect();
        Source {
            version: 233,
            tables: BTreeMap::from([(
                table.into(),
                Table {
                    columns,
                    rows: vec![row],
                },
            )]),
        }
    }
    #[test]
    fn feed_queries_and_cookies_are_only_in_the_source_domains_private_bundle() {
        for (app, domain, other) in [
            (Application::Sonarr, "tv", "movies"),
            (Application::Radarr, "movies", "tv"),
        ] {
            for (implementation, settings, path, expected_cookie, pairs) in [
                (
                    "TorrentRssIndexer",
                    r#"{"baseUrl":"https://tracker.example/rss?passkey=PRIVATE%2B%26%3D&kind=two+words","cookie":"uid=7; pass=PRIVATE"}"#,
                    "rss",
                    Some("uid=7; pass=PRIVATE"),
                    vec![("passkey", "PRIVATE+&="), ("kind", "two words")],
                ),
                (
                    "IPTorrents",
                    r#"{"baseUrl":"https://tracker.example/t.rss?u=17;tp=PRIVATE%3B;35;download"}"#,
                    "t.rss",
                    None,
                    vec![
                        ("u", "17"),
                        ("tp", "PRIVATE;"),
                        ("35", ""),
                        ("download", ""),
                    ],
                ),
            ] {
                let snapshot = source("Indexers", implementation, settings);
                let mut unsupported = vec![];
                let records = read(&snapshot, app, &mut unsupported).unwrap();
                let input = &records[0].input;
                let public = serde_json::to_value(&input.settings).unwrap();
                assert_eq!(
                    public["endpoint"],
                    format!("https://tracker.example/{path}")
                );
                assert!(public[other].is_null());
                assert_eq!(public[domain]["minimum_seeders"], 1);
                assert_eq!(public[domain]["enable_rss"], false);
                if implementation == "TorrentRssIndexer" {
                    assert_eq!(public[domain]["allow_zero_size"], false);
                }
                assert!(!public.to_string().contains("PRIVATE"));
                assert!(
                    !serde_json::to_string(&unsupported)
                        .unwrap()
                        .contains("PRIVATE")
                );
                let Change::Value(Credentials::Feed {
                    cookie,
                    tv_parameters,
                    movie_parameters,
                }) = &input.credentials
                else {
                    panic!("missing private feed access");
                };
                assert_eq!(cookie.as_deref(), expected_cookie);
                let (active, inactive) = if domain == "tv" {
                    (tv_parameters, movie_parameters)
                } else {
                    (movie_parameters, tv_parameters)
                };
                assert!(inactive.is_empty());
                assert_eq!(
                    active
                        .iter()
                        .map(|p| (p.name.as_str(), p.value.as_str()))
                        .collect::<Vec<_>>(),
                    pairs
                );
            }
        }
    }
    #[test]
    fn unrepresentable_feed_credentials_do_not_create_an_anonymous_provider() {
        for settings in [
            r#"{"baseUrl":"https://example.test/feed?a=PRIVATE&A=2"}"#,
            r#"{"baseUrl":"https://example.test/feed","cookie":"PRIVATE\r\nX-Test: header"}"#,
            r#"{"baseUrl":"https://PRIVATE@example.test/feed"}"#,
            r#"{"baseUrl":"https://example.test/rss/PRIVATE"}"#,
            r#"{"baseUrl":"https://example.test/feed?PRIVATE"}"#,
            r#"{"baseUrl":"https://example.test/feed?key=PRIVATE#fragment"}"#,
        ] {
            let mut unsupported = vec![];
            let snapshot = source("Indexers", "TorrentRssIndexer", settings);
            let records = read(&snapshot, Application::Sonarr, &mut unsupported).unwrap();
            assert!(records.is_empty());
            assert!(
                unsupported
                    .iter()
                    .any(|u| u.columns.iter().any(|c| c.contains("not reconstructed")))
            );
            assert!(
                !serde_json::to_string(&unsupported)
                    .unwrap()
                    .contains("PRIVATE")
            );
        }
        let malformed = source(
            "Indexers",
            "TorrentRssIndexer",
            r#"{"baseUrl":"https://example.test/feed?key=PRIVATE%FF"}"#,
        );
        assert!(read(&malformed, Application::Radarr, &mut vec![]).is_err());
    }
    #[test]
    fn public_feeds_need_no_key_and_unrestricted_categories_are_not_replaced_by_defaults() {
        for implementation in ["TorrentRssIndexer", "Nyaa"] {
            let snapshot = source(
                "Indexers",
                implementation,
                r#"{"baseUrl":"https://example.test/"}"#,
            );
            let records = read(&snapshot, Application::Sonarr, &mut vec![]).unwrap();
            assert!(matches!(records[0].input.credentials, Change::Null));
        }
        let snapshot = source(
            "Indexers",
            "HDBits",
            r#"{"username":"fixture","apiKey":"PRIVATE","categories":[]}"#,
        );
        let mut unsupported = vec![];
        assert!(
            read(&snapshot, Application::Radarr, &mut unsupported)
                .unwrap()
                .is_empty()
        );
        assert!(
            unsupported
                .iter()
                .any(|u| u.columns.iter().any(|c| c.contains("not reconstructed")))
        );
    }
    #[test]
    fn nyaa_explicit_selector_omissions_do_not_restore_the_default_filter() {
        for (raw, names) in [
            ("", vec!["page"]),
            ("&cats=2_0", vec!["page", "cats"]),
            ("&page=rss&cats=2_0", vec!["page", "cats"]),
        ] {
            let snapshot = source(
                "Indexers",
                "Nyaa",
                &serde_json::json!({"baseUrl":"https://nyaa.example","additionalParameters":raw})
                    .to_string(),
            );
            let records = read(&snapshot, Application::Radarr, &mut vec![]).unwrap();
            let Change::Value(Credentials::Feed {
                movie_parameters, ..
            }) = &records[0].input.credentials
            else {
                panic!("explicit Nyaa selection missing");
            };
            assert_eq!(movie_parameters[0].value, "rss");
            assert_eq!(
                movie_parameters
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>(),
                names
            );
        }
    }
    #[test]
    fn seed_thresholds_are_preserved_or_archived_without_clamping() {
        for implementation in ["Torznab", "TorrentRssIndexer", "Nyaa"] {
            for n in [1_000_000, 1_000_001] {
                let snapshot = source(
                    "Indexers",
                    implementation,
                    &serde_json::json!({"baseUrl":"https://example.test/rss","minimumSeeders":n})
                        .to_string(),
                );
                let mut unsupported = vec![];
                let records = read(&snapshot, Application::Sonarr, &mut unsupported).unwrap();
                if n == 1_000_000 {
                    let public = serde_json::to_value(&records[0].input.settings).unwrap();
                    assert_eq!(public["tv"]["minimum_seeders"], n);
                } else {
                    assert!(records.is_empty());
                    assert!(
                        unsupported
                            .iter()
                            .any(|u| u.columns.iter().any(|c| c.contains("not reconstructed")))
                    );
                }
            }
        }
    }
    #[test]
    fn oversized_indexer_tag_restrictions_are_archived_whole() {
        let mut snapshot = source(
            "Indexers",
            "Newznab",
            r#"{"baseUrl":"https://example.test"}"#,
        );
        let row = &mut snapshot.tables.get_mut("Indexers").unwrap().rows[0];
        row.insert(
            "Tags".into(),
            Value::Text(serde_json::to_string(&(1..=65).collect::<Vec<_>>()).unwrap()),
        );
        let mut unsupported = vec![];
        let records = read(&snapshot, Application::Sonarr, &mut unsupported).unwrap();
        assert!(records.is_empty());
        assert!(
            unsupported
                .iter()
                .any(|u| u.columns.iter().any(|c| c.contains("scope limit exceeded")))
        );
    }
    #[test]
    fn unsupported_movie_flags_cannot_turn_into_an_unfiltered_scope() {
        for implementation in ["Torznab", "TorrentRssIndexer", "Nyaa"] {
            let snapshot = source(
                "Indexers",
                implementation,
                r#"{"baseUrl":"https://example.test/rss","requiredFlags":[1,64]}"#,
            );
            let mut unsupported = vec![];
            let records = read(&snapshot, Application::Radarr, &mut unsupported).unwrap();
            assert!(records.is_empty());
            assert!(
                unsupported
                    .iter()
                    .any(|u| u.columns.iter().any(|c| c.contains("not reconstructed")))
            );
        }
    }
    #[test]
    fn source_operation_flags_are_top_level_strict_and_missing_is_disabled() {
        for app in [Application::Sonarr, Application::Radarr] {
            let mut snapshot = source(
                "Indexers",
                "Torznab",
                r#"{"baseUrl":"https://example.test","enableRss":true}"#,
            );
            let mut unsupported = vec![];
            let records = read(&snapshot, app, &mut unsupported).unwrap();
            let domain = if matches!(app, Application::Sonarr) {
                "tv"
            } else {
                "movies"
            };
            let settings = serde_json::to_value(&records[0].input.settings).unwrap();
            for key in [
                "enable_rss",
                "enable_automatic_search",
                "enable_interactive_search",
            ] {
                assert_eq!(settings[domain][key], false);
            }
            assert!(!records[0].input.enabled);
            assert_eq!(
                unsupported
                    .iter()
                    .filter(|u| u.columns.iter().any(|c| c.contains("absent")))
                    .count(),
                // Reasoning: three absent operation flags plus the absent DownloadClientId association column
                // (0049) are each reported once per source indexer row; the fixture omits all four columns.
                4
            );
            let table = snapshot.tables.get_mut("Indexers").unwrap();
            for (key, value) in [
                ("EnableRss", 0),
                ("EnableAutomaticSearch", 1),
                ("EnableInteractiveSearch", 0),
            ] {
                table.columns.push(key.into());
                table.rows[0].insert(key.into(), Value::Integer(value));
            }
            let records = read(&snapshot, app, &mut vec![]).unwrap();
            let settings = serde_json::to_value(&records[0].input.settings).unwrap();
            assert_eq!(settings[domain]["enable_rss"], false);
            assert_eq!(settings[domain]["enable_automatic_search"], true);
            assert_eq!(settings[domain]["enable_interactive_search"], false);
            for invalid in [Value::Integer(2), Value::Text("1".into()), Value::Null] {
                snapshot.tables.get_mut("Indexers").unwrap().rows[0]
                    .insert("EnableRss".into(), invalid);
                assert!(read(&snapshot, app, &mut vec![]).is_err());
            }
        }
    }
    #[test]
    fn provider_defaults_and_external_encoding_are_explicit() {
        for (app, domain, category) in [
            (Application::Sonarr, "tv", "tv-sonarr"),
            (Application::Radarr, "movies", "radarr"),
        ] {
            for implementation in ["Torznab", "Newznab"] {
                let records = read(
                    &source(
                        "Indexers",
                        implementation,
                        r#"{"baseUrl":"https://example.test"}"#,
                    ),
                    app,
                    &mut vec![],
                )
                .unwrap();
                let config = serde_json::to_value(&records[0].input.settings).unwrap();
                assert_eq!(config["endpoint"], "https://example.test/api");
                assert_eq!(
                    config[domain]["categories"],
                    if domain == "tv" {
                        serde_json::json!([5030, 5040])
                    } else {
                        serde_json::json!([2000, 2010, 2020, 2030, 2040, 2045, 2050, 2060])
                    }
                );
                assert!(matches!(records[0].input.credentials, Change::Null));
            }
            let records = read(
                &source("DownloadClients", "QBittorrent", "{}"),
                app,
                &mut vec![],
            )
            .unwrap();
            let config = serde_json::to_value(&records[0].input.settings).unwrap();
            assert_eq!(config["endpoint"], "http://localhost:8080");
            assert_eq!(config[domain]["category"], category);
            let records = read(
                &source(
                    "DownloadClients",
                    "QBittorrent",
                    r#"{"host":"::1","port":8081}"#,
                ),
                app,
                &mut vec![],
            )
            .unwrap();
            assert_eq!(
                serde_json::to_value(&records[0].input.settings).unwrap()["endpoint"],
                "http://[::1]:8081"
            );
        }
        for settings in [
            r#"{"baseUrl":"https://example.test","categories":null}"#,
            r#"{"baseUrl":"https://example.test","apiPath":null}"#,
            r#"{"baseUrl":"https://example.test","additionalParameters":"&key=%FF"}"#,
            r#"{"baseUrl":"https://example.test","additionalParameters":"&key=%z1"}"#,
        ] {
            assert!(
                read(
                    &source("Indexers", "Torznab", settings),
                    Application::Sonarr,
                    &mut vec![]
                )
                .is_err()
            );
        }
        for settings in [
            r#"{"host":null}"#,
            r#"{"host":"example.test:8080"}"#,
            r#"{"apiKey":"secret","username":"u","password":"p"}"#,
        ] {
            assert!(
                read(
                    &source("DownloadClients", "QBittorrent", settings),
                    Application::Sonarr,
                    &mut vec![]
                )
                .is_err()
            );
        }
        assert!(validate_encoding("&key=hello+world%26%E2%98%83").is_ok());
        for (implementation, id, accepted) in [
            ("QBittorrent", 9_007_199_254_740_991, true),
            ("QBittorrent", 9_007_199_254_740_992, false),
            // Unsupported rows never reach provider_conflicts, so they stay archived, not rejected.
            ("Unknown", 9_007_199_254_740_992, true),
        ] {
            let mut snapshot = source("DownloadClients", implementation, "{}");
            snapshot.tables.get_mut("DownloadClients").unwrap().rows[0]
                .insert("Id".into(), Value::Integer(id));
            let mut unsupported = vec![];
            assert_eq!(
                read(&snapshot, Application::Sonarr, &mut unsupported).is_ok(),
                accepted,
                "{implementation} {id}"
            );
            assert_eq!(
                unsupported.len(),
                usize::from(implementation == "Unknown"),
                "{implementation} {id}"
            );
        }
        let mut oversized = source("Indexers", "Unknown", "{}");
        let table = oversized.tables.get_mut("Indexers").unwrap();
        let row = table.rows[0].clone();
        table.rows = vec![row; 257];
        assert!(read(&oversized, Application::Sonarr, &mut vec![]).is_err());
    }
}
