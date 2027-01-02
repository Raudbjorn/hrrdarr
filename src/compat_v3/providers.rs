//! Provider settings projections. Both applications can use one native provider.
//! Only a positive allowlist of fields from the mounted scope crosses the wire.
use super::*;
mod actions;
mod checks;
mod edits;
mod list;
mod metadata;
mod notification;
pub(super) mod seed;
mod transport_fields;

pub(super) fn needs_domain_category(key: &str) -> bool {
    matches!(
        key,
        "aria2" | "rqbit" | "torrentblackhole" | "usenetblackhole" | "pneumatic"
    )
}

pub(super) use transport_fields::{
    client_path, client_priorities, default_path, descriptor, fields, freebox_version,
    indexer_defaults,
};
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

use crate::metadata_consumers::{Consumer, ConsumerOptions, Opt};
use crate::providers::{
    self as native, IndexerOperation,
    administration::{self, ProviderFilter, ProviderKind as Kind},
};
use axum::{
    extract::{Path, Query, RawQuery, State},
    http::{HeaderMap, header::ETAG},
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
    Failure::new(StatusCode::SERVICE_UNAVAILABLE)
}
pub(super) fn no_parameters(RawQuery(query): RawQuery) -> Result<()> {
    if query.is_some_and(|v| !v.is_empty()) {
        return Err(Failure::new(StatusCode::BAD_REQUEST));
    }
    Ok(())
}

// Accept a single boolean option belonging to this operation.
pub(super) fn operation_flag(RawQuery(query): RawQuery, expected: &str) -> Result<bool> {
    let Some(raw) = query.filter(|s| !s.is_empty()) else {
        return Ok(false);
    };
    let mut pairs = url::form_urlencoded::parse(raw.as_bytes());
    match pairs.next() {
        Some((key, value))
            if key == expected
                && (value.eq_ignore_ascii_case("true") || value.eq_ignore_ascii_case("false"))
                && pairs.next().is_none() =>
        {
            Ok(value.eq_ignore_ascii_case("true"))
        }
        _ => Err(Failure::new(StatusCode::BAD_REQUEST)),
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
) -> Result<(HeaderMap, Json<Value>)> {
    no_parameters(query)?;
    records(&app, Kind::Indexer, path).await
}
async fn clients(
    State(app): State<Application>,
    path: Option<Path<String>>,
    query: RawQuery,
) -> Result<(HeaderMap, Json<Value>)> {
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
    row["infoLink"] = json!(format!(
        "https://wiki.servarr.com{}/supported#{}",
        app.application_path(),
        implementation.to_ascii_lowercase()
    ));
    if kind == Kind::Indexer {
        if !app.is_tv() && key == "filelist" {
            row["implementationName"] = json!("FileList.io");
        }
        let search = key != "torrentrss"
            && native::TrackerKind::from_name(key).is_none_or(|tracker| tracker.searchable());
        row["supportsRss"] = json!(true);
        row["supportsSearch"] = json!(search);
        row["downloadClientId"] = json!(0);
        if app.is_tv() {
            row["seasonSearchMaximumSingleEpisodeAge"] = json!(0);
        }
    } else {
        row["removeCompletedDownloads"] = json!(true);
        row["removeFailedDownloads"] = json!(true);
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
        let mut defaults = serde_json::to_value(template.defaults).map_err(|_| unavailable())?;
        let scope = if kind == Kind::Indexer {
            indexer_defaults(app.is_tv(), key, &mut defaults[app.media()]);
            &defaults[app.media()]
        } else {
            &defaults
        };
        let mut row = base(app, kind, key, protocol, &defaults, scope)?;
        row["priority"] = json!(template.priority);
        if kind == Kind::Indexer {
            row["priority"] = json!(25);
            if key == "newznab" || (!app.is_tv() && key == "torznab") {
                row["name"] = json!("");
            } else if app.is_tv() {
                row["name"] = row["implementation"].clone();
            }
            // Only these two indexers have usable settings before any input.
            let enabled = matches!(key, "fanzub" | "torrentpotato");
            row["enableRss"] = json!(enabled);
            row["enableAutomaticSearch"] = json!(enabled);
            row["enableInteractiveSearch"] = json!(enabled);
        } else {
            row["name"] = json!("");
            row["enable"] = json!(template.enabled);
        }
        let mut presets = Vec::with_capacity(template.presets.len());
        for preset in template.presets {
            // Native presets have their own scope defaults. Only the public catalog
            // contributes preset metadata, never connection records from the DB.
            let mut defaults = serde_json::to_value(preset.defaults).map_err(|_| unavailable())?;
            if defaults["media_type"] != app.media() {
                return Err(unavailable());
            }
            indexer_defaults(app.is_tv(), key, &mut defaults["settings"]);
            let mut item = base(
                app,
                kind,
                key,
                protocol,
                &json!({"endpoint":preset.endpoint}),
                &defaults["settings"],
            )?;
            item["name"] = json!(preset.name);
            item["priority"] = row["priority"].clone();
            if preset.key == "torznab-jackett" {
                item["fields"][0]["value"] =
                    json!("http://localhost:9117/api/v2.0/indexers/YOURINDEXER/results/torznab/");
            }
            item["enableRss"] = json!(preset.enabled);
            item["enableAutomaticSearch"] = json!(preset.enabled);
            item["enableInteractiveSearch"] = json!(preset.enabled);
            presets.push(item);
        }
        row["presets"] = Value::Array(presets);
        result.push(row);
    }
    result.sort_by_cached_key(|row| {
        row["implementationName"]
            .as_str()
            .unwrap_or_default()
            .to_lowercase()
    });
    Ok(Json(Value::Array(result)))
}

async fn indexer_tags(c: &libsql::Connection, id: &str, media: &str) -> Result<Vec<i64>> {
    let mut rows = c.query("SELECT tag_id FROM provider_scope_tags WHERE provider_id=? AND media_type=? ORDER BY tag_id LIMIT 65",params![id,media]).await?;
    let mut tags = vec![];
    while let Some(row) = rows.next().await? {
        tags.push(row.get::<i64>(0)?);
    }
    Ok(tags)
}

async fn wanted_provider_hash(
    c: &libsql::Connection,
    app: &Application,
    selected: Option<i32>,
) -> Result<Option<String>> {
    let Some(id) = selected else {
        return Ok(None);
    };
    Ok(Some(
        c.query(
            "SELECT identity_hash FROM v3_wire_ids WHERE id=? AND media_type=? AND resource='provider'",
            params![i64::from(id), app.media()],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get::<String>(0)?,
    ))
}

pub(super) async fn records(
    app: &Application,
    kind: Kind,
    path: Option<Path<String>>,
) -> Result<(HeaderMap, Json<Value>)> {
    let selected = path.map(|Path(raw)| parse_id(&raw)).transpose()?;
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    // Detail reads must not issue IDs for other providers or fail because
    // another provider in the same scope cannot be projected.
    let wanted = wanted_provider_hash(&tx, app, selected).await?;
    let mut rows = tx
        .query(
            "SELECT p.id,i.protocol FROM providers p
        JOIN provider_implementations i ON i.implementation=p.implementation
        JOIN provider_scopes s ON s.provider_id=p.id
        WHERE s.media_type=? AND i.kind=? ORDER BY p.name COLLATE NOCASE,p.id LIMIT ?",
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
        if p.has_credentials {
            super::transport::mask(&mut row)?;
        }
        let preferences = native::TransportPreferences::read(&tx, &native_id, app.media())
            .await
            .map_err(|_| unavailable())?;
        seed::show(&mut row, &preferences.seed.unwrap_or_default())?;
        if let Some(age) = preferences.season_search_maximum_single_episode_age {
            row["seasonSearchMaximumSingleEpisodeAge"] = json!(age);
        }
        if let Some(remove) = preferences.remove_completed_downloads {
            row["removeCompletedDownloads"] = json!(remove);
            row["removeFailedDownloads"] = json!(preferences.remove_failed_downloads);
        }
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
        result.push((row, position, binding, p.id, p.revision));
    }
    tx.commit().await?;
    let ids = ids::resolve(app, ids::Resource::Provider, &keys).await?;
    let mut items = vec![];
    for (mut row, position, binding, owner, revision) in result {
        let id = *ids.get(position).ok_or_else(unavailable)?;
        row["id"] = json!(id);
        if let Some(index) = binding {
            row["downloadClientId"] = json!(ids.get(index).ok_or_else(unavailable)?);
        }
        if selected == Some(id) {
            let mut headers = HeaderMap::new();
            headers.insert(ETAG, transport::etag(id, owner, revision)?);
            return Ok((headers, Json(row)));
        }
        items.push(row);
    }
    if selected.is_some() {
        return Err(missing());
    }
    Ok((HeaderMap::new(), Json(Value::Array(items))))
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

// Expose input controls, never saved destinations, identities or credentials.
// A blank control in a returned resource means “keep” on PUT and test.
fn notification_control(provider: &str, name: &str) -> Option<&'static str> {
    Some(match (provider, name) {
        ("discord" | "slack", "webhook_url")
        | ("telegram", "bot_token")
        | ("email", "password")
        | ("pushbullet", "api_key") => "password",
        ("discord", "username" | "avatar_url")
        | ("join", "device_ids" | "device_names")
        | ("sendgrid", "base_url")
        | ("slack", "username" | "icon" | "channel")
        | ("telegram", "chat_id")
        | ("email", "server" | "username" | "from")
        | ("custom_script", "arguments") => "textbox",
        ("custom_script", "path") => "path",
        ("telegram", "topic_id") => "number",
        ("email", "to" | "cc" | "bcc") => "tag",
        _ => return None,
    })
}

fn notification_fields(
    schema: &ImplementationSchema,
    notification: Option<&Notification>,
) -> Result<Vec<Value>> {
    let mut fields = Fields::default();
    for field in &schema.fields {
        if let Some(kind) = notification_control(schema.implementation, field.name) {
            let key = match field.name {
                "webhook_url" => "webHookUrl".to_owned(),
                "avatar_url" => "avatar".to_owned(),
                _ => edits::camel(field.name),
            };
            fields.push(&key, field.label, kind, &Value::Null);
            continue;
        }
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
    // Support comes from the same event table that gates saving and delivery.
    let ok = |kind| notify::catalog::supports(schema.implementation, app.domain, kind);
    use crate::notifications::events::EventKind as K;
    let mut triggers = vec![
        ("Grab", flags.on_grab, ok(K::Grab)),
        ("Download", flags.on_import, ok(K::Import)),
        ("Upgrade", flags.on_upgrade, ok(K::Import)),
        ("Rename", flags.on_rename, ok(K::Rename)),
        ("HealthIssue", flags.on_health_issue, ok(K::HealthIssue)),
        (
            "HealthRestored",
            flags.on_health_restored,
            ok(K::HealthRestored),
        ),
        (
            "ApplicationUpdate",
            flags.on_application_update,
            ok(K::ApplicationUpdate),
        ),
        (
            "ManualInteractionRequired",
            flags.on_manual_interaction,
            ok(K::ManualInteraction),
        ),
    ];
    if app.is_tv() {
        triggers.extend([
            (
                "ImportComplete",
                flags.on_import_complete,
                ok(K::ImportComplete),
            ),
            ("SeriesAdd", flags.on_add, ok(K::Add)),
            ("SeriesDelete", flags.on_delete, ok(K::Delete)),
            ("EpisodeFileDelete", flags.on_file_delete, ok(K::FileDelete)),
            (
                "EpisodeFileDeleteForUpgrade",
                flags.on_file_delete_for_upgrade,
                ok(K::FileDelete),
            ),
        ]);
    } else {
        triggers.extend([
            ("MovieAdded", flags.on_add, ok(K::Add)),
            ("MovieDelete", flags.on_delete, ok(K::Delete)),
            ("MovieFileDelete", flags.on_file_delete, ok(K::FileDelete)),
            (
                "MovieFileDeleteForUpgrade",
                flags.on_file_delete_for_upgrade,
                ok(K::FileDelete),
            ),
        ]);
    }
    for (suffix, flag, supported) in triggers {
        row[format!("on{suffix}")] = json!(enabled && supported && flag);
        row[format!("supportsOn{suffix}")] = json!(supported);
    }
    row["includeHealthWarnings"] =
        json!(enabled && ok(K::HealthIssue) && flags.include_health_warnings);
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

pub(super) async fn notifications(
    State(app): State<Application>,
    path: Option<Path<String>>,
    query: RawQuery,
) -> Result {
    no_parameters(query)?;
    let selected = path.map(|Path(raw)| parse_id(&raw)).transpose()?;
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let wanted = wanted_provider_hash(&tx, &app, selected).await?;
    let templates = notify::catalog::schemas();
    let mut rows=tx.query("SELECT n.id FROM notifications n JOIN notification_scopes s ON s.notification_id=n.id WHERE s.media_type=? ORDER BY lower(n.name),n.id LIMIT ?",params![app.media(),notify::model::MAX_NOTIFICATIONS as i64+1]).await?;
    let mut entries = vec![];
    while let Some(row) = rows.next().await? {
        if entries.len() >= notify::model::MAX_NOTIFICATIONS {
            return Err(unavailable());
        }
        entries.push(row.get::<String>(0)?);
    }
    drop(rows);
    let mut records = vec![];
    for native_id in entries {
        if let Some(hash) = wanted.as_ref()
            && ids::digest(&("notification", &native_id))? != *hash
        {
            continue;
        }
        let n = notify::store::read(&tx, &native_id)
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(unavailable)?;
        let schema = templates
            .iter()
            .find(|s| s.implementation == n.implementation && s.domains.contains(&app.domain))
            .ok_or_else(unavailable)?;
        records.push((n.id, notification_item(&app, schema, Some(&n))?));
    }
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
    if matches!(stem, "Sonarr" | "Radarr") {
        fields.push("baseUrl", "Base URL", "textbox", &Value::Null);
        fields.push("apiKey", "API Key", "password", &Value::Null);
        if tv {
            fields.push(
                "syncSeasonMonitoring",
                "Sync Season Monitoring",
                "checkbox",
                &json!(
                    list.and_then(|l| l.settings.get("sync_season_monitoring"))
                        .unwrap_or(&lists::model::SettingValue::Bool(false))
                ),
            );
            let mut language_profiles = Vec::new();
            if let Some(lists::model::SettingValue::Text(raw)) =
                list.and_then(|l| l.settings.get("language_profile_ids"))
            {
                for part in raw.split(|c: char| c == ',' || c.is_ascii_whitespace()) {
                    if !part.is_empty()
                        && let Ok(id) = part.parse::<i64>()
                    {
                        language_profiles.push(id);
                    }
                }
            }
            fields.0.push(json!({
                "order": fields.0.len(),
                "name": "languageProfileIds",
                "label": "Language Profiles",
                "type": "select",
                "advanced": false,
                "value": language_profiles,
                "selectOptionsProviderAction": "getLanguageProfiles",
            }));
        }
    }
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
            item["monitorNewItems"] = json!(list.monitor_new_items);
            item["tagExisting"] = json!(list.tag_existing.unwrap_or_default());
            item["shouldMonitor"] = json!(match list.monitor {
                Monitor::All => "all",
                Monitor::None => "none",
                Monitor::FirstSeason => "firstSeason",
                Monitor::LastSeason => "lastSeason",
                Monitor::Future => "future",
                Monitor::Recent => "recent",
                Monitor::Missing => "missing",
                Monitor::Existing => "existing",
                Monitor::Pilot => "pilot",
                Monitor::MonitorSpecials => "monitorSpecials",
                Monitor::UnmonitorSpecials => "unmonitorSpecials",
                Monitor::MovieAndCollection => return Err(unavailable()),
            });
            item["seriesType"] = json!(list.series_type);
            item["seasonFolder"] = json!(list.season_folder);
        } else {
            item["enabled"] = json!(list.enabled);
            item["enableAuto"] = json!(list.enable_automatic_add);
            item["searchOnAdd"] = json!(list.search_on_add);
            item["monitor"] = json!(match list.monitor {
                Monitor::All => "movieOnly",
                Monitor::MovieAndCollection => "movieAndCollection",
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

pub(super) async fn import_lists(
    State(app): State<Application>,
    path: Option<Path<String>>,
    query: RawQuery,
) -> Result {
    no_parameters(query)?;
    let selected = path.map(|Path(raw)| parse_id(&raw)).transpose()?;
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let wanted = wanted_provider_hash(&tx, &app, selected).await?;
    let templates = lists::catalog::schemas();
    let mut rows=tx.query("SELECT l.id,r.path FROM import_lists l LEFT JOIN root_folders r ON r.id=l.root_folder_id AND r.media_type=l.media_type WHERE l.media_type=? ORDER BY lower(l.name),l.id LIMIT ?",params![app.media(),lists::model::MAX_LISTS+1]).await?;
    let mut entries = vec![];
    while let Some(row) = rows.next().await? {
        if entries.len() >= lists::model::MAX_LISTS as usize {
            return Err(unavailable());
        }
        entries.push((row.get::<String>(0)?, row.get::<Option<String>>(1)?));
    }
    drop(rows);
    let mut records = vec![];
    for (native_id, root_path) in entries {
        if let Some(hash) = wanted.as_ref()
            && ids::digest(&("importlist", &native_id))? != *hash
        {
            continue;
        }
        let list = lists::store::read(&tx, &native_id)
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(unavailable)?;
        let schema = templates
            .iter()
            .find(|s| s.implementation == list.implementation && s.domains.contains(&app.domain))
            .ok_or_else(unavailable)?;
        let selector = list::stored_selector(&list);
        if let Some(mut item) = list_item(app.is_tv(), schema, Some(&list), selector)? {
            item["rootFolderPath"] = json!(root_path);
            records.push((list.id, item));
        }
    }
    tx.commit().await?;
    scoped_resources(&app, "importlist", selected, records).await
}

/// Sonarr's and Radarr's field name and label for each writer option.
pub(super) fn metadata_field(option: Opt) -> (&'static str, &'static str) {
    match option {
        Opt::PlexMatchFile => ("seriesPlexMatchFile", "Series match file"),
        Opt::SeriesMetadata => ("seriesMetadata", "Series metadata"),
        Opt::SeriesEpisodeGuide => ("seriesMetadataEpisodeGuide", "Episode guide"),
        Opt::SeriesUrl => ("seriesMetadataUrl", "Series metadata URL"),
        Opt::EpisodeMetadata => ("episodeMetadata", "Episode metadata"),
        Opt::SeriesImages => ("seriesImages", "Series images"),
        Opt::SeasonImages => ("seasonImages", "Season images"),
        Opt::EpisodeImages => ("episodeImages", "Episode images"),
        Opt::EpisodeImageThumb => ("episodeImageThumb", "Episode image URL in NFO"),
        Opt::MovieMetadata => ("movieMetadata", "Movie metadata"),
        Opt::MovieNfo => ("useMovieNfo", "Use movie.nfo"),
        Opt::MovieUrl => ("movieMetadataURL", "Movie metadata URL"),
        Opt::CollectionName => ("addCollectionName", "Add collection name"),
        Opt::MovieImages => ("movieImages", "Movie images"),
    }
}
/// A writer's v3 resource. `options` are the stored options (`None`: the schema's defaults); every
/// option the writer offers is a field, after Plex's `episodeMappings`.
fn metadata_item(
    tv: bool,
    key: &str,
    enabled: bool,
    mappings: bool,
    options: Option<ConsumerOptions>,
) -> Result<Value> {
    let consumer = Consumer::for_key(tv, key).ok_or_else(unavailable)?;
    let options = consumer.resolve(options.unwrap_or_default());
    let mut fields = Fields::default();
    for (option, _) in consumer.offered() {
        let (name, label) = metadata_field(*option);
        fields.push(name, label, "checkbox", &json!(options.on(*option)));
        if *option == Opt::MovieNfo
            && let Some(language) = options.movie_metadata_language
        {
            let choices = crate::languages::language_choices(MediaDomain::Movies)
                .into_iter()
                .filter(|(id, _)| ConsumerOptions::valid_language(*id))
                .enumerate()
                .map(|(order, (value, name))| {
                    json!({"order":order,"name":name,"value":value,"dividerAfter":value == -2})
                })
                .collect::<Vec<_>>();
            fields.0.push(json!({
                "order":fields.0.len(), "name":"movieMetadataLanguage",
                "label":"Movie metadata language", "type":"select",
                "advanced":false, "value":language, "selectOptions":choices,
            }));
        }
        if *option == Opt::PlexMatchFile {
            fields.push(
                "episodeMappings",
                "Episode mappings",
                "checkbox",
                &json!(mappings),
            );
        }
    }
    let (implementation, name) = match key {
        "plex" => ("PlexMetadata", "Plex"),
        "mediabrowser" => ("MediaBrowserMetadata", "Emby (Legacy)"),
        "kodi" => ("XbmcMetadata", "Kodi"),
        "wdtv" => ("WdtvMetadata", "WDTV"),
        "roksbox" => ("RoksboxMetadata", "Roksbox"),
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
            .map(|key| metadata_item(app.is_tv(), key, false, false, None))
            .collect::<Result<Vec<_>>>()?,
    )))
}
pub(super) async fn metadata_consumers(
    State(app): State<Application>,
    path: Option<Path<String>>,
    query: RawQuery,
) -> Result {
    no_parameters(query)?;
    let selected = path.map(|Path(raw)| parse_id(&raw)).transpose()?;
    let c = app.db.connect().await?;
    let wanted = wanted_provider_hash(&c, &app, selected).await?;
    let mut rows=c.query("SELECT implementation,enabled,episode_mappings,options_json FROM metadata_consumers WHERE media_type=? ORDER BY implementation LIMIT 5",[app.media()]).await?;
    let mut records = vec![];
    while let Some(row) = rows.next().await? {
        let key: String = row.get(0)?;
        if let Some(hash) = wanted.as_ref()
            && ids::digest(&("metadata", &key))? != *hash
        {
            continue;
        }
        let options = serde_json::from_str(&row.get::<String>(3)?).map_err(|_| unavailable())?;
        let mut item = metadata_item(
            app.is_tv(),
            &key,
            row.get::<i64>(1)? == 1,
            row.get::<i64>(2)? == 1,
            Some(options),
        )?;
        item["name"] = item["implementationName"].clone();
        records.push((key, item));
    }
    drop(rows);
    scoped_resources(&app, "metadata", selected, records).await
}
