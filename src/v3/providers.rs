//! Provider settings projections. Both applications can use one native provider.
//! Only a positive allowlist of fields from the mounted scope crosses the wire.
use super::*;
mod actions;
mod checks;
mod edits;
mod list;
mod metadata;
mod notification;
pub(super) const WRITES: [(&str, &str); 20] = [
    ("POST", "/api/v3/importlist/action/{name}"),
    ("POST", "/api/v3/notification/action/{name}"),
    ("POST", "/api/v3/notification/test"),
    ("POST", "/api/v3/notification/testall"),
    ("POST", "/api/v3/importlist/test"),
    ("POST", "/api/v3/importlist/testall"),
    ("PUT", "/api/v3/importlist/bulk"),
    ("DELETE", "/api/v3/importlist/bulk"),
    ("POST", "/api/v3/importlist"),
    ("PUT", "/api/v3/importlist/{id}"),
    ("DELETE", "/api/v3/importlist/{id}"),
    ("POST", "/api/v3/notification"),
    ("PUT", "/api/v3/notification/{id}"),
    ("DELETE", "/api/v3/notification/{id}"),
    ("POST", "/api/v3/metadata"),
    ("PUT", "/api/v3/metadata/{id}"),
    ("DELETE", "/api/v3/metadata/{id}"),
    ("POST", "/api/v3/metadata/test"),
    ("POST", "/api/v3/metadata/testall"),
    ("POST", "/api/v3/metadata/action/{name}"),
];
// Each handler validates its own query, including operation flags and discovery selectors.
pub(super) fn accepts_query(path: &str) -> bool {
    [
        "/api/v3/notification",
        "/api/v3/importlist",
        "/api/v3/metadata",
        "/api/v3/indexer",
        "/api/v3/downloadclient",
    ]
    .iter()
    .any(|root| {
        path == *root
            || path
                .strip_prefix(root)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

pub(super) fn write_only(path: &str) -> bool {
    WRITES.iter().any(|(_, p)| {
        *p == path
            && (p.ends_with("/test")
                || p.ends_with("/testall")
                || p.ends_with("/action/{name}")
                || p.ends_with("/bulk"))
    })
}

use crate::providers::{
    self as native, IndexerOperation,
    administration::{self, ProviderFilter, ProviderKind as Kind},
};
use axum::{
    extract::{Path, Query, RawQuery, State},
    routing::MethodRouter,
};
use libsql::params;
use std::collections::BTreeMap;
use uuid::Uuid;

pub(super) fn routes(_: MediaDomain) -> Vec<(&'static str, MethodRouter<Application>)> {
    vec![
        (
            "/api/v3/metadata",
            get(metadata_consumers).post(metadata::save),
        ),
        ("/api/v3/metadata/test", axum::routing::post(metadata::test)),
        (
            "/api/v3/metadata/testall",
            axum::routing::post(metadata::test_all),
        ),
        (
            "/api/v3/metadata/action/{name}",
            axum::routing::post(metadata::action),
        ),
        (
            "/api/v3/metadata/{id}",
            get(metadata_consumers)
                .put(metadata::save)
                .delete(metadata::remove),
        ),
        ("/api/v3/metadata/schema", get(metadata_schema)),
        ("/api/v3/importlist", get(import_lists).post(list::save)),
        (
            "/api/v3/importlist/{id}",
            get(import_lists).put(list::save).delete(list::remove),
        ),
        (
            "/api/v3/importlist/action/{name}",
            axum::routing::post(actions::importlist),
        ),
        (
            "/api/v3/importlist/test",
            axum::routing::post(checks::test).layer(axum::Extension(checks::Kind::List)),
        ),
        (
            "/api/v3/importlist/testall",
            axum::routing::post(checks::all).layer(axum::Extension(checks::Kind::List)),
        ),
        ("/api/v3/importlist/schema", get(import_list_schema)),
        (
            "/api/v3/importlist/bulk",
            axum::routing::put(list::bulk).delete(list::bulk),
        ),
        (
            "/api/v3/notification",
            get(notifications).post(notification::save),
        ),
        (
            "/api/v3/notification/{id}",
            get(notifications)
                .put(notification::save)
                .delete(notification::remove),
        ),
        (
            "/api/v3/notification/action/{name}",
            axum::routing::post(actions::notification),
        ),
        (
            "/api/v3/notification/test",
            axum::routing::post(checks::test).layer(axum::Extension(checks::Kind::Notification)),
        ),
        (
            "/api/v3/notification/testall",
            axum::routing::post(checks::all).layer(axum::Extension(checks::Kind::Notification)),
        ),
        ("/api/v3/notification/schema", get(notification_schema)),
        (
            "/api/v3/indexer",
            get(indexers)
                .post(transport::save)
                .layer(axum::Extension(Kind::Indexer)),
        ),
        (
            "/api/v3/indexer/action/{name}",
            axum::routing::post(transport::action).layer(axum::Extension(Kind::Indexer)),
        ),
        (
            "/api/v3/indexer/test",
            axum::routing::post(transport::test).layer(axum::Extension(Kind::Indexer)),
        ),
        (
            "/api/v3/indexer/{id}",
            get(indexers)
                .put(transport::save)
                .delete(transport::remove)
                .layer(axum::Extension(Kind::Indexer)),
        ),
        (
            "/api/v3/indexer/bulk",
            axum::routing::put(transport::bulk)
                .delete(transport::bulk)
                .layer(axum::Extension(Kind::Indexer)),
        ),
        (
            "/api/v3/indexer/testall",
            axum::routing::post(transport::test_all).layer(axum::Extension(Kind::Indexer)),
        ),
        ("/api/v3/indexer/schema", get(indexer_schema)),
        (
            "/api/v3/downloadclient",
            get(clients)
                .post(transport::save)
                .layer(axum::Extension(Kind::DownloadClient)),
        ),
        (
            "/api/v3/downloadclient/action/{name}",
            axum::routing::post(transport::action).layer(axum::Extension(Kind::DownloadClient)),
        ),
        (
            "/api/v3/downloadclient/test",
            axum::routing::post(transport::test).layer(axum::Extension(Kind::DownloadClient)),
        ),
        (
            "/api/v3/downloadclient/{id}",
            get(clients)
                .put(transport::save)
                .delete(transport::remove)
                .layer(axum::Extension(Kind::DownloadClient)),
        ),
        (
            "/api/v3/downloadclient/bulk",
            axum::routing::put(transport::bulk)
                .delete(transport::bulk)
                .layer(axum::Extension(Kind::DownloadClient)),
        ),
        (
            "/api/v3/downloadclient/testall",
            axum::routing::post(transport::test_all).layer(axum::Extension(Kind::DownloadClient)),
        ),
        ("/api/v3/downloadclient/schema", get(client_schema)),
    ]
}

pub(super) const MAX_PROVIDERS: usize = 256;
const MAX_RESPONSE: usize = 8 * 1024 * 1024;

fn unavailable() -> Failure {
    Failure(StatusCode::SERVICE_UNAVAILABLE)
}
pub(super) fn no_parameters(RawQuery(query): RawQuery) -> Result<()> {
    if query.is_some_and(|v| !v.is_empty()) {
        return Err(Failure(StatusCode::BAD_REQUEST));
    }
    Ok(())
}

// Accept only the option belonging to this operation. Neither flag can
// bypass native validation or turn a settings save into outbound traffic.
pub(super) fn operation_flag(RawQuery(query): RawQuery, expected: &str) -> Result<()> {
    let Some(raw) = query.filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let mut pairs = url::form_urlencoded::parse(raw.as_bytes());
    match pairs.next() {
        Some((key, value))
            if key == expected
                && (value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("false"))
                && pairs.next().is_none() =>
        {
            Ok(())
        }
        _ => Err(Failure(StatusCode::BAD_REQUEST)),
    }
}
pub(super) fn saved(
    app: &Application,
    family: &str,
    updating: bool,
    row: Json<Value>,
) -> Result<Response> {
    let id = row.0["id"]
        .as_i64()
        .filter(|v| *v > 0)
        .ok_or_else(unavailable)?;
    let status = if updating {
        StatusCode::ACCEPTED
    } else {
        StatusCode::CREATED
    };
    let location = format!("{}/api/v3/{family}/{id}", app.prefix());
    Ok((status, [(axum::http::header::LOCATION, location)], row).into_response())
}
pub(super) fn tested(app: &Application) -> Response {
    if app.is_tv() {
        Json(json!({})).into_response()
    } else {
        StatusCode::NO_CONTENT.into_response()
    }
}
pub(super) fn bulk_status(app: &Application) -> StatusCode {
    if app.is_tv() {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    }
}

async fn indexers(
    State(app): State<Application>,
    path: Option<Path<String>>,
    query: RawQuery,
) -> Result {
    no_parameters(query)?;
    records(&app, Kind::Indexer, path).await
}
async fn clients(
    State(app): State<Application>,
    path: Option<Path<String>>,
    query: RawQuery,
) -> Result {
    no_parameters(query)?;
    records(&app, Kind::DownloadClient, path).await
}
async fn indexer_schema(State(app): State<Application>, query: RawQuery) -> Result {
    no_parameters(query)?;
    schema(&app, Kind::Indexer).await
}
async fn client_schema(State(app): State<Application>, query: RawQuery) -> Result {
    no_parameters(query)?;
    schema(&app, Kind::DownloadClient).await
}

// Pinned provider class, display and settings contract names. Transmission
// and Vuze share a settings contract; the two Download Station clients do too.
pub(super) fn descriptor(key: &str) -> Result<(&'static str, &'static str, String)> {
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

#[derive(Default)]
struct Fields(Vec<Value>);
impl Fields {
    fn push(&mut self, name: &str, label: &str, kind: &str, value: &Value) {
        let mut field =
            json!({"order":self.0.len(),"name":name,"label":label,"type":kind,"advanced":false});
        if !value.is_null() {
            field["value"] = value.clone()
        }
        self.0.push(field);
    }
}

pub(super) fn freebox_version(path: &str) -> bool {
    path.strip_suffix('/')
        .unwrap_or(path)
        .strip_prefix("/api/v")
        .is_some_and(|n| !n.is_empty() && n.len() <= 3 && n.bytes().all(|b| b.is_ascii_digit()))
}

pub(super) fn client_path(key: &str) -> Option<(&'static str, &'static str)> {
    match key {
        "transmission" | "vuze" => Some(("urlBase", "/transmission")),
        "rtorrent" => Some(("urlBase", "/RPC2")),
        "utorrent" => Some(("urlBase", "/gui")),
        // The native aria2 adapter speaks JSON-RPC.
        "aria2" => Some(("rpcPath", "/jsonrpc")),
        _ => None,
    }
}

pub(super) fn fields(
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
        // Do not pass through arbitrary URL paths, query parameters, credential
        // indicators, preset hints or user-configured additional parameters.
        let origin = location
            .as_ref()
            .map(|url| url.origin().ascii_serialization());
        f.push("baseUrl", "Base URL", "textbox", &json!(origin));
        if matches!(key, "torznab" | "newznab") {
            // These are the two static catalog paths. A private path is never projected.
            let path = match location.as_ref().map(url::Url::path) {
                None => Some("/api"),
                Some(p @ ("/api" | "/api/v1/api")) => Some(p),
                _ => None,
            };
            f.push("apiPath", "API path", "textbox", &json!(path));
        }
        if matches!(key, "torznab" | "newznab" | "filelist" | "hdbits") {
            f.push("categories", "Categories", "select", &scope["categories"]);
        }
        if matches!(key, "torznab" | "newznab") {
            if tv {
                f.push(
                    "animeCategories",
                    "Anime categories",
                    "select",
                    &scope["anime_categories"],
                );
                f.push(
                    "animeStandardFormatSearch",
                    "Anime standard format search",
                    "checkbox",
                    &scope["anime_standard_format_search"],
                );
            } else {
                f.push(
                    "removeYear",
                    "Remove year",
                    "checkbox",
                    &scope["remove_year"],
                );
            }
        } else if matches!(
            key,
            "filelist"
                | "hdbits"
                | "torrentrss"
                | "nyaa"
                | "broadcasthenet"
                | "iptorrents"
                | "torrentleech"
                | "passthepopcorn"
                | "torrentpotato"
        ) {
            f.push(
                "minimumSeeders",
                "Minimum seeders",
                "number",
                &scope["minimum_seeders"],
            );
        }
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
            // Native read_only describes the folder probe, not a configurable client option.
            f.push("readOnly", "Read only", "checkbox", &json!(false));
        }
    } else {
        f.push(
            "host",
            "Host",
            "textbox",
            &json!(location.as_ref().and_then(url::Url::host_str)),
        );
        f.push(
            "port",
            "Port",
            "number",
            &json!(location.as_ref().and_then(url::Url::port_or_known_default)),
        );
        if key != "nzbvortex" {
            f.push(
                "useSsl",
                "Use SSL",
                "checkbox",
                &json!(location.as_ref().map(|url| url.scheme() == "https")),
            );
        }
        if let Some((name, default)) = client_path(key) {
            // Project only public defaults. An omitted value preserves a private proxy path on edit.
            let public = location
                .as_ref()
                .is_none_or(|url| url.path().trim_end_matches('/') == default);
            f.push(
                name,
                if name == "rpcPath" {
                    "RPC path"
                } else {
                    "URL base"
                },
                "textbox",
                &json!(public.then_some(default)),
            );
        }
        if key == "freebox" {
            // Project version paths only. Never return arbitrary proxy paths or app credentials.
            let version = location
                .as_ref()
                .map(|u| u.path())
                .filter(|p| freebox_version(p));
            f.push("apiUrl", "API URL", "textbox", &json!(version));
            f.push(
                "destinationDirectory",
                "Destination directory",
                "path",
                &settings["directory"],
            );
            let category = if settings["directory"].is_string() {
                &Value::Null
            } else {
                &scope["category"]
            };
            f.push("category", "Category", "textbox", category);
            for (name, label, value) in [
                (
                    "recentPriority",
                    "Recent priority",
                    &scope["recent_priority"],
                ),
                ("olderPriority", "Older priority", &scope["older_priority"]),
            ] {
                let priority = match value.as_str() {
                    Some("first") => 1,
                    Some("last") => 0,
                    _ => return Err(unavailable()),
                };
                f.push(name, label, "select", &json!(priority));
            }
            f.push("addPaused", "Add paused", "checkbox", &scope["add_paused"]);
        } else if !matches!(key, "aria2" | "rqbit" | "flood") {
            let category = if key == "hadouken" {
                "category"
            } else if tv
                || matches!(
                    key,
                    "downloadstation" | "usenetdownloadstation" | "nzbvortex"
                )
            {
                "tvCategory"
            } else {
                "movieCategory"
            };
            f.push(
                category,
                "Category",
                "textbox",
                scope
                    .get("category")
                    .unwrap_or(&scope["placement"]["category"]),
            );
        }
        if matches!(key, "transmission" | "vuze") {
            f.push(
                if tv { "tvDirectory" } else { "movieDirectory" },
                "Directory",
                "path",
                &scope["placement"]["directory"],
            );
        }
        if matches!(key, "nzbget" | "transmission" | "vuze" | "deluge") {
            f.push("addPaused", "Add paused", "checkbox", &scope["add_paused"]);
        }
        if key == "qbittorrent" {
            f.push(
                if tv {
                    "tvImportedCategory"
                } else {
                    "movieImportedCategory"
                },
                "Imported category",
                "textbox",
                &scope["imported_category"],
            );
            f.push(
                if tv {
                    "recentTvPriority"
                } else {
                    "recentMoviePriority"
                },
                "Recent priority",
                "select",
                &scope["recent_priority"],
            );
            f.push(
                if tv {
                    "olderTvPriority"
                } else {
                    "olderMoviePriority"
                },
                "Older priority",
                "select",
                &scope["older_priority"],
            );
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
            f.push("contentLayout", "Content layout", "select", &json!(layout));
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
            if tv {
                f.push(
                    "addSeriesTags",
                    "Add series tags",
                    "checkbox",
                    &scope["add_tags"],
                );
            }
        }
    }
    Ok(f.0)
}

fn base(
    app: &Application,
    kind: Kind,
    key: &str,
    protocol: &str,
    settings: &Value,
    scope: &Value,
) -> Result<Value> {
    let (implementation, name, contract) = descriptor(key)?;
    let mut row = json!({"implementation":implementation,"implementationName":name,"configContract":contract,"protocol":protocol,"tags":[],"fields":fields(app.is_tv(),key,kind,settings,scope)?});
    if kind == Kind::Indexer {
        let search = key != "torrentrss"
            && native::TrackerKind::from_name(key).is_none_or(|tracker| tracker.searchable());
        row["supportsRss"] = json!(true);
        row["supportsSearch"] = json!(search);
        row["downloadClientId"] = json!(0);
    }
    Ok(row)
}

async fn schema(app: &Application, kind: Kind) -> Result {
    let Json(templates) = administration::schema(Ok(Query(ProviderFilter {
        media_type: app.domain,
        kind,
    })))
    .await
    .map_err(|_| unavailable())?;
    let c = app.db.connect().await?;
    let mut rows = c
        .query(
            "SELECT implementation,protocol FROM provider_implementations WHERE kind=? LIMIT 257",
            [kind.database()],
        )
        .await?;
    let mut protocols = BTreeMap::new();
    while let Some(row) = rows.next().await? {
        protocols.insert(row.get::<String>(0)?, row.get::<String>(1)?);
    }
    let mut result = vec![];
    for template in templates.templates {
        if !template.supported_media.contains(&app.domain) {
            continue;
        }
        let implementation =
            serde_json::to_value(template.implementation).map_err(|_| unavailable())?;
        let key = implementation.as_str().ok_or_else(unavailable)?;
        let protocol = protocols.get(key).ok_or_else(unavailable)?;
        let defaults = serde_json::to_value(template.defaults).map_err(|_| unavailable())?;
        let scope = if kind == Kind::Indexer {
            &defaults[app.media()]
        } else {
            &defaults
        };
        let mut row = base(app, kind, key, protocol, &defaults, scope)?;
        row["priority"] = json!(template.priority);
        if kind == Kind::Indexer {
            row["enableRss"] = json!(scope["enable_rss"].as_bool().unwrap_or(false));
            row["enableAutomaticSearch"] =
                json!(scope["enable_automatic_search"].as_bool().unwrap_or(false));
            row["enableInteractiveSearch"] = json!(
                scope["enable_interactive_search"]
                    .as_bool()
                    .unwrap_or(false)
            );
        } else {
            row["enable"] = json!(template.enabled);
        }
        let mut presets = Vec::with_capacity(template.presets.len());
        for preset in template.presets {
            // Native presets have their own scope defaults. Only the public catalog
            // contributes preset metadata, never connection records from the DB.
            let defaults = serde_json::to_value(preset.defaults).map_err(|_| unavailable())?;
            if defaults["media_type"] != app.media() {
                return Err(unavailable());
            }
            let mut item = base(
                app,
                kind,
                key,
                protocol,
                &json!({"endpoint":preset.endpoint}),
                &defaults["settings"],
            )?;
            item["name"] = json!(preset.name);
            item["priority"] = json!(template.priority);
            item["enableRss"] = json!(preset.enabled);
            item["enableAutomaticSearch"] = json!(preset.enabled);
            item["enableInteractiveSearch"] = json!(preset.enabled);
            presets.push(item);
        }
        row["presets"] = Value::Array(presets);
        result.push(row);
    }
    Ok(Json(Value::Array(result)))
}

pub(super) async fn indexer_tags(
    c: &libsql::Connection,
    id: &str,
    media: &str,
) -> Result<Vec<i64>> {
    let mut rows = c.query("SELECT tag_id FROM provider_scope_tags WHERE provider_id=? AND media_type=? ORDER BY tag_id LIMIT 65",params![id,media]).await?;
    let mut tags = vec![];
    while let Some(row) = rows.next().await? {
        tags.push(row.get::<i64>(0)?);
    }
    Ok(tags)
}

pub(super) async fn records(app: &Application, kind: Kind, path: Option<Path<String>>) -> Result {
    let selected = path.map(|Path(raw)| parse_id(&raw)).transpose()?;
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    // Detail reads must not issue IDs for other providers or fail because
    // another provider in the same scope cannot be projected.
    let wanted = if let Some(id) = selected {
        Some(tx.query("SELECT identity_hash FROM v3_wire_ids WHERE id=? AND media_type=? AND resource='provider'",params![i64::from(id),app.media()]).await?.next().await?.ok_or_else(missing)?.get::<String>(0)?)
    } else {
        None
    };
    let mut rows = tx
        .query(
            "SELECT p.id,i.protocol FROM providers p
        JOIN provider_implementations i ON i.implementation=p.implementation
        JOIN provider_scopes s ON s.provider_id=p.id
        WHERE s.media_type=? AND i.kind=? ORDER BY p.priority,p.name,p.id LIMIT ?",
            params![app.media(), kind.database(), (MAX_PROVIDERS + 1) as i64],
        )
        .await?;
    let mut entries = vec![];
    while let Some(row) = rows.next().await? {
        if entries.len() >= MAX_PROVIDERS {
            return Err(unavailable());
        }
        entries.push((row.get::<String>(0)?, row.get::<String>(1)?));
    }
    drop(rows);
    let mut keys = vec![];
    let mut result = vec![];
    let mut bytes = 2;
    for (native_id, protocol) in entries {
        if let Some(hash) = wanted.as_ref()
            && ids::digest(&Uuid::parse_str(&native_id).map_err(|_| unavailable())?)? != *hash
        {
            continue;
        }
        let p = native::read_public(&tx, &native_id)
            .await
            .map_err(|_| unavailable())?;
        let settings = serde_json::to_value(&p.settings).map_err(|_| unavailable())?;
        let key = settings["implementation"]
            .as_str()
            .ok_or_else(unavailable)?;
        let scope = &settings[app.media()];
        if !scope.is_object() {
            return Err(unavailable());
        }
        let mut row = base(app, kind, key, &protocol, &settings, scope)?;
        row["name"] = json!(p.name);
        row["priority"] = json!(p.priority);
        let position = keys.len();
        keys.push(ids::digest(&p.id)?);
        let mut binding = None;
        let tags = if kind == Kind::Indexer {
            for (field, op) in [
                ("enableRss", IndexerOperation::Rss),
                ("enableAutomaticSearch", IndexerOperation::Automatic),
                ("enableInteractiveSearch", IndexerOperation::Interactive),
            ] {
                row[field] = json!(native::indexer_operation_enabled(&p, app.domain, op));
            }
            if let Some(raw) = scope["download_client_id"].as_str() {
                let client = Uuid::parse_str(raw).map_err(|_| unavailable())?;
                // A retired or incompatible client remains a configuration
                // preference for health reporting. Resolution is media scoped.
                // The downloadclient endpoint returns 404 without membership.
                binding = Some(keys.len());
                keys.push(ids::digest(&client)?);
            }
            indexer_tags(&tx, &native_id, app.media()).await?
        } else {
            row["enable"] = json!(p.enabled);
            serde_json::from_value::<Vec<i64>>(scope["tags"].clone()).map_err(|_| unavailable())?
        };
        row["tags"] = json!(tags.into_iter().map(wire_id).collect::<Result<Vec<_>>>()?);
        bytes += serde_json::to_vec(&row).map_err(|_| unavailable())?.len() + 64;
        if bytes > MAX_RESPONSE {
            return Err(unavailable());
        }
        result.push((row, position, binding));
    }
    tx.commit().await?;
    let ids = ids::resolve(app, ids::Resource::Provider, &keys).await?;
    let mut items = vec![];
    for (mut row, position, binding) in result {
        let id = *ids.get(position).ok_or_else(unavailable)?;
        row["id"] = json!(id);
        if let Some(index) = binding {
            row["downloadClientId"] = json!(ids.get(index).ok_or_else(unavailable)?);
        }
        if selected == Some(id) {
            return Ok(Json(row));
        }
        items.push(row);
    }
    if selected.is_some() {
        return Err(missing());
    }
    Ok(Json(Value::Array(items)))
}

// Native keys may be UUIDs or durable implementation names. Include the family in the
// identity, even if a snapshot contains equal UUIDs across stores.
async fn scoped_resources<K: serde::Serialize>(
    app: &Application,
    family: &str,
    selected: Option<i32>,
    records: Vec<(K, Value)>,
) -> Result {
    let hashes = records
        .iter()
        .map(|(key, _)| ids::digest(&(family, key)))
        .collect::<Result<Vec<_>>>()?;
    let mapped = ids::resolve(app, ids::Resource::Provider, &hashes).await?;
    let mut items = Vec::new();
    let mut bytes = 2;
    for ((_, mut item), id) in records.into_iter().zip(mapped) {
        item["id"] = json!(id);
        if selected == Some(id) {
            return Ok(Json(item));
        }
        bytes += serde_json::to_vec(&item).map_err(|_| unavailable())?.len() + 1;
        if bytes > MAX_RESPONSE {
            return Err(unavailable());
        }
        items.push(item);
    }
    if selected.is_some() {
        return Err(missing());
    }
    Ok(Json(Value::Array(items)))
}

use crate::notifications::{
    self as notify,
    model::{Flags, ImplementationKind, ImplementationSchema, Notification, SettingValue},
};

fn notification_contract(key: &str) -> Result<(&'static str, String)> {
    let name = match key {
        "apprise" => "Apprise",
        "custom_script" => "CustomScript",
        "discord" => "Discord",
        "email" => "Email",
        "gotify" => "Gotify",
        "join" => "Join",
        "kodi" => "Xbmc",
        "mailgun" => "MailGun",
        "media_browser" => "MediaBrowser",
        "notifiarr" => "Notifiarr",
        "ntfy" => "Ntfy",
        "plex" => "PlexServer",
        "prowl" => "Prowl",
        "pushbullet" => "PushBullet",
        "pushcut" => "Pushcut",
        "pushover" => "Pushover",
        "pushsafer" => "Pushsafer",
        "sendgrid" => "SendGrid",
        "signal" => "Signal",
        "simplepush" => "Simplepush",
        "slack" => "Slack",
        "synology_indexer" => "SynologyIndexer",
        "telegram" => "Telegram",
        "trakt" => "Trakt",
        "twitter" => "Twitter",
        "webhook" => "Webhook",
        _ => return Err(unavailable()),
    };
    Ok((
        name,
        format!(
            "{}Settings",
            if key == "mailgun" { "Mailgun" } else { name }
        ),
    ))
}

fn notification_fields(
    schema: &ImplementationSchema,
    notification: Option<&Notification>,
) -> Result<Vec<Value>> {
    let mut fields = Fields::default();
    for field in &schema.fields {
        if field.secret {
            continue;
        }
        let value = notification
            .and_then(|n| n.settings.get(field.name))
            .or(field.default.as_ref());
        // Even ordinary text fields can contain private destinations, user
        // names or script arguments. Return only known numeric/boolean options.
        let (key, kind, v) = match (field.name, value) {
            ("method", Some(SettingValue::Text(method))) if schema.implementation == "webhook" => {
                let number = match method.as_str() {
                    "POST" => 1,
                    "PUT" => 2,
                    _ => return Err(unavailable()),
                };
                ("method", "select", json!(number))
            }
            ("priority", Some(SettingValue::Text(raw))) => (
                "priority",
                "select",
                json!(raw.parse::<i32>().map_err(|_| unavailable())?),
            ),
            (
                "priority" | "port" | "retry" | "expire" | "display_time",
                Some(SettingValue::Int(number)),
            ) => (
                if field.name == "display_time" {
                    "displayTime"
                } else {
                    field.name
                },
                "number",
                json!(number),
            ),
            (
                "notify" | "send_silently" | "update_library" | "clean_library" | "use_eu_endpoint",
                Some(SettingValue::Bool(flag)),
            ) => {
                let key = match field.name {
                    "send_silently" => "sendSilently",
                    "update_library" => "updateLibrary",
                    "clean_library" => "cleanLibrary",
                    "use_eu_endpoint" => "useEuEndpoint",
                    _ => "notify",
                };
                (key, "checkbox", json!(flag))
            }
            _ => continue,
        };
        fields.push(key, field.label, kind, &v);
    }
    Ok(fields.0)
}

fn notification_item(
    app: &Application,
    schema: &ImplementationSchema,
    n: Option<&Notification>,
) -> Result<Value> {
    let (implementation, contract) = notification_contract(schema.implementation)?;
    let (flags, tags) = match n {
        None => (Flags::default(), Vec::new()),
        Some(n) if app.is_tv() => {
            let scope = n.tv.as_ref().ok_or_else(unavailable)?;
            (Flags::from(&scope.triggers), scope.tag_ids.clone())
        }
        Some(n) => {
            let scope = n.movies.as_ref().ok_or_else(unavailable)?;
            (Flags::from(&scope.triggers), scope.tag_ids.clone())
        }
    };
    let tags = tags.into_iter().map(wire_id).collect::<Result<Vec<_>>>()?;
    let mut row = json!({"implementation":implementation,"implementationName":schema.label,"configContract":contract,"tags":tags,"fields":notification_fields(schema,n)?});
    if let Some(n) = n {
        row["name"] = json!(n.name);
    }
    let enabled = n.is_some_and(|n| n.enabled);
    let all = schema.kind != ImplementationKind::LibraryUpdate;
    let mut triggers = vec![
        ("Grab", flags.on_grab, all),
        ("Download", flags.on_import, true),
        ("Upgrade", flags.on_upgrade, true),
        ("Rename", flags.on_rename, true),
        ("HealthIssue", flags.on_health_issue, all),
        ("HealthRestored", flags.on_health_restored, all),
        ("ApplicationUpdate", flags.on_application_update, all),
        (
            "ManualInteractionRequired",
            flags.on_manual_interaction,
            all,
        ),
    ];
    if app.is_tv() {
        triggers.extend([
            ("ImportComplete", flags.on_import_complete, true),
            ("SeriesAdd", flags.on_add, true),
            ("SeriesDelete", flags.on_delete, true),
            ("EpisodeFileDelete", flags.on_file_delete, true),
            (
                "EpisodeFileDeleteForUpgrade",
                flags.on_file_delete_for_upgrade,
                true,
            ),
        ]);
    } else {
        triggers.extend([
            ("MovieAdded", flags.on_add, true),
            ("MovieDelete", flags.on_delete, true),
            ("MovieFileDelete", flags.on_file_delete, true),
            (
                "MovieFileDeleteForUpgrade",
                flags.on_file_delete_for_upgrade,
                true,
            ),
        ]);
    }
    for (suffix, flag, supported) in triggers {
        row[format!("on{suffix}")] = json!(enabled && supported && flag);
        row[format!("supportsOn{suffix}")] = json!(supported);
    }
    row["includeHealthWarnings"] = json!(enabled && all && flags.include_health_warnings);
    Ok(row)
}
async fn notification_schema(State(app): State<Application>, query: RawQuery) -> Result {
    no_parameters(query)?;
    let templates = notify::catalog::schemas();
    let rows = templates
        .iter()
        .filter(|s| s.domains.contains(&app.domain))
        .map(|s| notification_item(&app, s, None))
        .collect::<Result<Vec<_>>>()?;
    Ok(Json(Value::Array(rows)))
}

async fn notifications(
    State(app): State<Application>,
    path: Option<Path<String>>,
    query: RawQuery,
) -> Result {
    no_parameters(query)?;
    let selected = path.map(|Path(raw)| parse_id(&raw)).transpose()?;
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let templates = notify::catalog::schemas();
    let mut rows=tx.query("SELECT n.id FROM notifications n JOIN notification_scopes s ON s.notification_id=n.id WHERE s.media_type=? ORDER BY lower(n.name),n.id LIMIT ?",params![app.media(),notify::model::MAX_NOTIFICATIONS as i64+1]).await?;
    let mut records = vec![];
    while let Some(row) = rows.next().await? {
        if records.len() >= notify::model::MAX_NOTIFICATIONS {
            return Err(unavailable());
        }
        let n = notify::store::read(&tx, &row.get::<String>(0)?)
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(unavailable)?;
        let schema = templates
            .iter()
            .find(|s| s.implementation == n.implementation && s.domains.contains(&app.domain))
            .ok_or_else(unavailable)?;
        records.push((n.id, notification_item(&app, schema, Some(&n))?));
    }
    drop(rows);
    tx.commit().await?;
    scoped_resources(&app, "notification", selected, records).await
}

use crate::import_lists::{
    self as lists,
    model::{ImportList, Monitor},
};

// The native Trakt and TMDb providers combine several wire implementations.
// Only the selector participates in projection. URLs and account fields may
// contain credentials, including those stored as ordinary provider settings.
fn list_kind(
    tv: bool,
    implementation: &str,
    stored: bool,
    selector: &str,
) -> Option<(&'static str, &'static str)> {
    Some(match implementation {
        "custom" if tv => ("Custom", "advanced"),
        "radarr_custom" if !tv => ("RadarrList", "advanced"),
        "rss" if !tv => ("RSS", "advanced"),
        "plex_rss" => ("PlexRss", "plex"),
        "anilist" => ("AniList", "other"),
        "mal" => ("MyAnimeList", "other"),
        "sonarr" => ("Sonarr", "program"),
        "radarr" => ("Radarr", "program"),
        "plex" => ("Plex", "plex"),
        "simkl" => ("SimklUser", "simkl"),
        "stevenlu" => ("StevenLu", "advanced"),
        "imdb_hosted" | "imdb" if stored || implementation == "imdb_hosted" => {
            ("IMDbList", "other")
        }
        "stevenlu_hosted" => ("StevenLu2", "other"),
        "couchpotato" => ("CouchPotato", "program"),
        "trakt" => (
            match selector {
                "user_watchlist" => "TraktUser",
                "user_list" => "TraktList",
                "smart_list" => "TraktSmartList",
                _ => "TraktPopular",
            },
            "trakt",
        ),
        "tmdb" => (
            match selector {
                "list" => "TMDbList",
                "person" => "TMDbPerson",
                "company" => "TMDbCompany",
                "keyword" => "TMDbKeyword",
                _ => "TMDbPopular",
            },
            "tmdb",
        ),
        "tmdb_tv_account" => ("TmdbAccount", "tmdb"),
        "tmdb_movie_user" => ("TMDbUser", "tmdb"),
        "tmdb_tv_list" => ("TmdbList", "tmdb"),
        "tmdb_tv_person" => ("TmdbPerson", "tmdb"),
        "tmdb_tv_discover" => ("TmdbDiscover", "tmdb"),
        "tmdb_movie_person" => ("TMDbPerson", "tmdb"),
        // Generic TV RSS and native movie JSON do not implement the
        // application-specific Plex feed or bare-ID movie list contracts.
        _ => return None,
    })
}

pub(super) fn mounted_list(tv: bool, implementation: &str) -> bool {
    list_kind(tv, implementation, true, "").is_some()
}

fn list_item(
    tv: bool,
    schema: &lists::model::ImplementationSchema,
    list: Option<&ImportList>,
    selector: &str,
) -> Result<Option<Value>> {
    let Some((stem, kind)) = list_kind(tv, schema.implementation, list.is_some(), selector) else {
        return Ok(None);
    };
    let minutes = schema.min_interval_minutes;
    let interval = format!("{:02}:{:02}:00", minutes / 60, minutes % 60);
    let mut fields = Fields::default();
    if matches!(stem, "Custom" | "RadarrList") {
        fields.push(
            if tv { "baseUrl" } else { "url" },
            "List URL",
            "textbox",
            &Value::Null,
        );
    }
    if matches!(
        schema.implementation,
        "imdb_hosted" | "stevenlu_hosted" | "couchpotato" | "tmdb_movie_user" | "tmdb_tv_account"
    ) {
        use lists::model::FieldKind;
        for f in &schema.fields {
            let kind = match f.kind {
                _ if f.secret => "password",
                FieldKind::Number => "number",
                FieldKind::Boolean => "checkbox",
                _ => "textbox",
            };
            // Do not echo configured locations or credentials.
            let value = if f.secret
                || matches!(f.name, "link" | "url_base" | "account_id") && list.is_some()
            {
                Value::Null
            } else {
                json!(
                    list.and_then(|v| v.settings.get(f.name))
                        .or(f.default.as_ref())
                )
            };
            let name = if f.name == "access_token" && stem == "TmdbAccount" {
                "authToken".to_owned()
            } else {
                edits::camel(f.name)
            };
            fields.push(&name, f.label, kind, &value);
        }
    }
    if stem == "PlexRss" {
        fields.push("url", "Watchlist RSS URL", "password", &Value::Null);
    }
    let contract = match stem {
        "Plex" => "PlexList",
        "PlexRss" => "PlexRssImport",
        _ => stem,
    };
    let mut item = json!({"implementation":format!("{stem}Import"),"implementationName":schema.label,
        "configContract":format!("{contract}Settings"),"fields":fields.0,"tags":[],"listType":kind,"minRefreshInterval":interval});
    if tv {
        // Native list additions always monitor new items. Existing library
        // assignments never change just because they appear in a feed.
        item["monitorNewItems"] = json!("all");
        item["tagExisting"] = json!("none");
    }
    if let Some(list) = list {
        item["name"] = json!(list.name);
        item["qualityProfileId"] = json!(
            list.quality_profile_id
                .map(wire_id)
                .transpose()?
                .unwrap_or_default()
        );
        item["tags"] = json!(
            list.tag_ids
                .iter()
                .copied()
                .map(wire_id)
                .collect::<Result<Vec<_>>>()?
        );
        if tv {
            item["enableAutomaticAdd"] = json!(list.enabled && list.enable_automatic_add);
            item["searchForMissingEpisodes"] = json!(list.search_on_add);
            item["shouldMonitor"] = json!(match list.monitor {
                Monitor::All => "all",
                Monitor::None => "none",
                Monitor::FirstSeason => "firstSeason",
                Monitor::LastSeason => "lastSeason",
            });
            item["seriesType"] = json!(list.series_type);
            item["seasonFolder"] = json!(list.season_folder);
        } else {
            item["enabled"] = json!(list.enabled);
            item["enableAuto"] = json!(list.enable_automatic_add);
            item["searchOnAdd"] = json!(list.search_on_add);
            item["monitor"] = json!(match list.monitor {
                Monitor::All => "movieOnly",
                Monitor::None => "none",
                _ => return Err(unavailable()),
            });
            let minimum = json!(list.minimum_availability);
            item["minimumAvailability"] = if minimum == "in_cinemas" {
                json!("inCinemas")
            } else {
                minimum
            };
        }
    }
    Ok(Some(item))
}

async fn import_list_schema(State(app): State<Application>, query: RawQuery) -> Result {
    no_parameters(query)?;
    let mut items = vec![];
    for schema in lists::catalog::schemas()
        .iter()
        .filter(|s| s.domains.contains(&app.domain))
    {
        for selector in list::selectors(schema.implementation) {
            if let Some(item) = list_item(app.is_tv(), schema, None, selector)? {
                items.push(item);
            }
        }
    }
    Ok(Json(Value::Array(items)))
}

async fn import_lists(
    State(app): State<Application>,
    path: Option<Path<String>>,
    query: RawQuery,
) -> Result {
    no_parameters(query)?;
    let selected = path.map(|Path(raw)| parse_id(&raw)).transpose()?;
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let templates = lists::catalog::schemas();
    let mut rows=tx.query("SELECT l.id,r.path FROM import_lists l LEFT JOIN root_folders r ON r.id=l.root_folder_id AND r.media_type=l.media_type WHERE l.media_type=? ORDER BY lower(l.name),l.id LIMIT ?",params![app.media(),lists::model::MAX_LISTS+1]).await?;
    let mut records = vec![];
    let mut count = 0;
    while let Some(row) = rows.next().await? {
        count += 1;
        if count > lists::model::MAX_LISTS {
            return Err(unavailable());
        }
        let list = lists::store::read(&tx, &row.get::<String>(0)?)
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(unavailable)?;
        let schema = templates
            .iter()
            .find(|s| s.implementation == list.implementation && s.domains.contains(&app.domain))
            .ok_or_else(unavailable)?;
        let selector = list::stored_selector(&list);
        if let Some(mut item) = list_item(app.is_tv(), schema, Some(&list), selector)? {
            item["rootFolderPath"] = json!(row.get::<Option<String>>(1)?);
            records.push((list.id, item));
        }
    }
    drop(rows);
    tx.commit().await?;
    scoped_resources(&app, "importlist", selected, records).await
}

fn metadata_item(tv: bool, key: &str, enabled: bool, mappings: bool) -> Result<Value> {
    let mut fields = Fields::default();
    let (implementation, name) = match key {
        "plex" => {
            fields.push(
                "seriesPlexMatchFile",
                "Series match file",
                "checkbox",
                &json!(true),
            );
            fields.push(
                "episodeMappings",
                "Episode mappings",
                "checkbox",
                &json!(mappings),
            );
            ("PlexMetadata", "Plex")
        }
        "mediabrowser" => {
            fields.push("movieMetadata", "Movie metadata", "checkbox", &json!(true));
            ("MediaBrowserMetadata", "Emby (Legacy)")
        }
        "kodi" | "wdtv" | "roksbox" => {
            if tv {
                fields.push(
                    "episodeMetadata",
                    "Episode metadata",
                    "checkbox",
                    &json!(true),
                );
                if key == "kodi" {
                    fields.push(
                        "seriesMetadata",
                        "Series metadata",
                        "checkbox",
                        &json!(true),
                    );
                    fields.push(
                        "seriesMetadataEpisodeGuide",
                        "Episode guide",
                        "checkbox",
                        &json!(true),
                    );
                }
            } else {
                fields.push("movieMetadata", "Movie metadata", "checkbox", &json!(true));
                if key == "kodi" {
                    fields.push("useMovieNfo", "Use movie.nfo", "checkbox", &json!(true));
                    fields.push(
                        "addCollectionName",
                        "Add collection name",
                        "checkbox",
                        &json!(true),
                    );
                }
            }
            match key {
                "kodi" => ("XbmcMetadata", "Kodi"),
                "wdtv" => ("WdtvMetadata", "WDTV"),
                _ => ("RoksboxMetadata", "Roksbox"),
            }
        }
        _ => return Err(unavailable()),
    };
    Ok(
        json!({"implementation":implementation,"implementationName":name,"configContract":format!("{implementation}Settings"),"fields":fields.0,"tags":[],"enable":enabled}),
    )
}

async fn metadata_schema(State(app): State<Application>, query: RawQuery) -> Result {
    no_parameters(query)?;
    let key = if app.is_tv() { "plex" } else { "mediabrowser" };
    Ok(Json(Value::Array(
        [key, "kodi", "wdtv", "roksbox"]
            .into_iter()
            .map(|key| metadata_item(app.is_tv(), key, false, false))
            .collect::<Result<Vec<_>>>()?,
    )))
}
async fn metadata_consumers(
    State(app): State<Application>,
    path: Option<Path<String>>,
    query: RawQuery,
) -> Result {
    no_parameters(query)?;
    let selected = path.map(|Path(raw)| parse_id(&raw)).transpose()?;
    let c = app.db.connect().await?;
    let mut rows=c.query("SELECT implementation,enabled,episode_mappings FROM metadata_consumers WHERE media_type=? ORDER BY implementation LIMIT 5",[app.media()]).await?;
    let mut records = vec![];
    while let Some(row) = rows.next().await? {
        let key: String = row.get(0)?;
        let mut item = metadata_item(
            app.is_tv(),
            &key,
            row.get::<i64>(1)? == 1,
            row.get::<i64>(2)? == 1,
        )?;
        item["name"] = item["implementationName"].clone();
        records.push((key, item));
    }
    drop(rows);
    scoped_resources(&app, "metadata", selected, records).await
}
