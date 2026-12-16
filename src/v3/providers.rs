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

use crate::providers as native;
use axum::{
    extract::{Path, RawQuery, State},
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
    ]
}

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
fn list_item(
    tv: bool,
    schema: &lists::model::ImplementationSchema,
    list: Option<&ImportList>,
    selector: &str,
) -> Result<Option<Value>> {
    let (stem, kind) = match schema.implementation {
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
        "imdb_hosted" | "imdb" if list.is_some() || schema.implementation == "imdb_hosted" => {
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
        _ => return Ok(None),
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
        let selector = match list.settings.get("list_type") {
            Some(lists::model::SettingValue::Text(v)) => v.as_str(),
            _ => "",
        };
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
