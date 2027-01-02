//! Translate mounted list settings. A list edit never starts a sync or
//! selects a cleanup mode. Preserve opaque destinations and sync intervals.
use super::{edits::*, *};
use crate::library::{Availability, SeriesType};
use lists::{
    model::{ImportListInput, SettingValue as Setting, TagExisting},
    store::Store,
};
use serde::Deserialize;

pub(super) fn selectors(key: &str) -> &'static [&'static str] {
    match key {
        "trakt" => &["popular", "user_watchlist", "user_list", "smart_list"],
        "tmdb" => &["popular", "list", "company", "keyword"],
        _ => &[""],
    }
}

pub(super) fn stored_selector(list: &ImportList) -> &str {
    match list.settings.get("list_type") {
        Some(Setting::Text(v)) => v,
        _ => "",
    }
}

pub(super) async fn owned(app: &Application, store: &Store, id: i32) -> Result<ImportList> {
    let expected = hash(app, id).await?;
    for list in store.list().await.map_err(Failure::native)? {
        if list.media_type == app.domain
            && mounted_list(app.is_tv(), &list.implementation)
            && ids::digest(&("importlist", list.id))? == expected
        {
            return Ok(list);
        }
    }
    Err(missing())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Options {
    list_type: Option<String>,
    list_order: Option<i32>,
    min_refresh_interval: Option<String>,
    enable_automatic_add: Option<bool>,
    search_for_missing_episodes: Option<bool>,
    should_monitor: Option<String>,
    monitor_new_items: Option<crate::library::NewItems>,
    tag_existing: Option<String>,
    language: Option<Value>,
    series_type: Option<SeriesType>,
    season_folder: Option<bool>,
    enabled: Option<bool>,
    enable_auto: Option<bool>,
    search_on_add: Option<bool>,
    monitor: Option<String>,
    minimum_availability: Option<String>,
    quality_profile_id: Option<i32>,
    root_folder_path: Option<String>,
    clean_library_level: Option<String>,
    list_sync_level: Option<String>,
}

fn check_per_list_cleanup_level(property: &str, level: Option<&str>) -> Result<()> {
    match level {
        None | Some("disabled") => Ok(()),
        Some(
            "logOnly" | "keepAndUnmonitor" | "keepAndTag" | "removeAndKeep" | "removeAndDelete",
        ) => Err(Failure::because(
            StatusCode::BAD_REQUEST,
            "consent_required",
            "Per-list import list cleanup requires native preview and explicit consent in hrrdarr",
            Some(property),
        )),
        Some(_) => Err(invalid()),
    }
}

fn parse_language_profile_ids(value: Value) -> Result<Option<String>> {
    let mut ids = Vec::new();
    let mut push_id = |id: i64| -> Result<()> {
        if !(1..=i64::from(i32::MAX)).contains(&id) || ids.len() >= 100 {
            return Err(invalid());
        }
        if !ids.contains(&id) {
            ids.push(id);
        }
        Ok(())
    };
    match value {
        Value::Null => {}
        Value::Number(n) => push_id(n.as_i64().ok_or_else(invalid)?)?,
        Value::Array(items) => {
            for item in items {
                let id = match item {
                    Value::Number(n) => n.as_i64().ok_or_else(invalid)?,
                    Value::String(s) => s.trim().parse::<i64>().map_err(|_| invalid())?,
                    _ => return Err(invalid()),
                };
                push_id(id)?;
            }
        }
        Value::String(raw) => {
            for part in raw.split(|c: char| c == ',' || c.is_ascii_whitespace()) {
                if !part.is_empty() {
                    push_id(part.parse::<i64>().map_err(|_| invalid())?)?;
                }
            }
        }
        _ => return Err(invalid()),
    }
    if ids.is_empty() {
        Ok(None)
    } else {
        Ok(Some(
            ids.into_iter()
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
                .join(","),
        ))
    }
}

fn bound_fields(implementation: &str) -> &'static [&'static str] {
    match implementation {
        "tmdb_tv_account" | "tmdb_movie_user" => &["account_id"],
        "couchpotato" => &["link", "port", "url_base"],
        "sonarr" | "radarr" | "custom" | "radarr_custom" | "rss" | "stevenlu" => &["url"],
        _ => &[],
    }
}

fn parse_tag_existing(raw: &str) -> Result<TagExisting> {
    TagExisting::parse(raw).ok_or_else(invalid)
}
async fn root(app: &Application, path: &str) -> Result<i64> {
    Ok(app
        .db
        .connect()
        .await?
        .query(
            "SELECT id FROM root_folders WHERE media_type=? AND path=?",
            params![app.media(), path],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get(0)?)
}
fn availability(v: &str) -> Result<Availability> {
    match v {
        "inCinemas" => Ok(Availability::InCinemas),
        "released" => Ok(Availability::Released),
        "announced" => Ok(Availability::Announced),
        "tba" => Ok(Availability::Tba),
        _ => Err(invalid()),
    }
}
pub(super) async fn draft(
    app: &Application,
    input: Resource,
    old: Option<&ImportList>,
) -> Result<ImportListInput> {
    let options: Options =
        serde_json::from_value(Value::Object(input.options.into_iter().collect()))
            .map_err(|_| invalid())?;
    check_per_list_cleanup_level("cleanLibraryLevel", options.clean_library_level.as_deref())?;
    check_per_list_cleanup_level("listSyncLevel", options.list_sync_level.as_deref())?;
    let schemas = lists::catalog::schemas();
    let mut selected = None;
    for schema in schemas.iter().filter(|s| s.domains.contains(&app.domain)) {
        if old.is_some_and(|list| list.implementation != schema.implementation) {
            continue;
        }
        // Several native lists share one V3 implementation. Only new lists use the template default.
        let stored = old.map(stored_selector);
        let choices = if stored.is_some() {
            stored.as_slice()
        } else {
            selectors(schema.implementation)
        };
        for &selector in choices {
            if let Some(template) = list_item(
                app.is_tv(),
                schema,
                old.filter(|_| schema.implementation == "imdb"),
                selector,
            )? && template["implementation"] == input.implementation
            {
                selected = Some((schema, selector, template));
            }
        }
    }
    let (schema, selector, template) = selected.ok_or_else(invalid)?;
    if input
        .config_contract
        .is_some_and(|s| template["configContract"] != s)
        || options.list_type.is_some_and(|s| template["listType"] != s)
        || options
            .min_refresh_interval
            .is_some_and(|s| template["minRefreshInterval"] != s)
        || old.is_some_and(|l| l.implementation != schema.implementation)
    {
        return Err(invalid());
    }
    let mut settings = old.map(|v| v.settings.clone()).unwrap_or_default();
    if old.is_none() && !selector.is_empty() {
        settings.insert("list_type".into(), Setting::Text(selector.into()));
    }
    let mut secrets = BTreeMap::new();
    let mut submitted = std::collections::BTreeSet::new();
    for field in input.fields {
        let name = if matches!(schema.implementation, "custom" | "sonarr" | "radarr")
            && field.name == "baseUrl"
        {
            "url"
        } else if schema.implementation == "tmdb_tv_account" && field.name == "authToken" {
            "accessToken"
        } else {
            field.name.as_str()
        };
        let definition = schema
            .fields
            .iter()
            .find(|f| camel(f.name) == name)
            .ok_or_else(invalid)?;
        // V3 aliases must not silently overwrite the same native setting.
        if !submitted.insert(definition.name) {
            return Err(invalid());
        }
        if definition.name == "list_type" && schema.implementation != "tmdb_movie_user" {
            return Err(invalid());
        }
        if definition.secret {
            if old.is_some() && (field.value.is_null() || is_masked(&field.value)) {
                continue;
            }
            secrets.insert(definition.name.to_string(), secret(field.value)?);
            continue;
        }
        if schema.implementation == "sonarr" && definition.name == "language_profile_ids" {
            match parse_language_profile_ids(field.value)? {
                Some(joined) => {
                    settings.insert(definition.name.into(), Setting::Text(joined));
                }
                None => {
                    settings.remove(definition.name);
                }
            }
            continue;
        }
        if field.value.is_null()
            && ((!definition.required && old.is_none())
                || (old.is_some()
                    && matches!(definition.name, "url" | "link" | "url_base" | "account_id")))
        {
            continue;
        }
        let v: Setting = serde_json::from_value(field.value).map_err(Failure::value)?;
        settings.insert(definition.name.into(), v);
    }
    if let Some(old) = old {
        let reused_secret = old
            .secrets_configured
            .iter()
            .any(|name| !secrets.contains_key(name));
        if reused_secret
            && bound_fields(schema.implementation)
                .iter()
                .any(|name| old.settings.get(*name) != settings.get(*name))
        {
            return Err(Failure::conflict(
                "This setting is tied to the stored credentials and cannot be changed here; edit the list in hrrdarr",
            ));
        }
    }
    let _ = options.list_order;
    let (enabled, automatic, search, monitor, tag_existing) = if app.is_tv() {
        let _ = options.language;
        if options.enabled.is_some()
            || options.enable_auto.is_some()
            || options.search_on_add.is_some()
            || options.monitor.is_some()
            || options.minimum_availability.is_some()
        {
            return Err(invalid());
        }
        let tag_existing = match options.tag_existing.as_deref() {
            Some(raw) => Some(parse_tag_existing(raw)?),
            None => old.and_then(|l| l.tag_existing).or(Some(TagExisting::None)),
        };
        let monitor = match options.should_monitor.as_deref().unwrap_or("all") {
            "all" => Monitor::All,
            "none" => Monitor::None,
            "firstSeason" => Monitor::FirstSeason,
            "lastSeason" => Monitor::LastSeason,
            "future" => Monitor::Future,
            "recent" => Monitor::Recent,
            "missing" => Monitor::Missing,
            "existing" => Monitor::Existing,
            "pilot" => Monitor::Pilot,
            "monitorSpecials" => Monitor::MonitorSpecials,
            "unmonitorSpecials" => Monitor::UnmonitorSpecials,
            _ => return Err(invalid()),
        };
        let automatic = options.enable_automatic_add.unwrap_or(false);
        (
            automatic || old.is_none_or(|l| l.enabled),
            automatic,
            options.search_for_missing_episodes.unwrap_or(false),
            monitor,
            tag_existing,
        )
    } else {
        if options.monitor_new_items.is_some()
            || options.tag_existing.is_some()
            || options.language.is_some()
            || options.enable_automatic_add.is_some()
            || options.search_for_missing_episodes.is_some()
            || options.should_monitor.is_some()
            || options.series_type.is_some()
            || options.season_folder.is_some()
        {
            return Err(invalid());
        }
        let monitor = match options.monitor.as_deref().unwrap_or("movieOnly") {
            "movieOnly" => Monitor::All,
            "movieAndCollection" => Monitor::MovieAndCollection,
            "none" => Monitor::None,
            _ => return Err(invalid()),
        };
        (
            options.enabled.unwrap_or(false),
            options.enable_auto.unwrap_or(false),
            options.search_on_add.unwrap_or(false),
            monitor,
            None,
        )
    };
    let root_folder_id = if let Some(path) = options.root_folder_path {
        Some(root(app, &path).await?)
    } else {
        None
    };
    Ok(ImportListInput {
        name: input.name.ok_or_else(invalid)?,
        implementation: schema.implementation.into(),
        media_type: app.domain,
        enabled,
        enable_automatic_add: automatic,
        search_on_add: search,
        monitor,
        monitor_new_items: options.monitor_new_items,
        tag_existing,
        quality_profile_id: options
            .quality_profile_id
            .filter(|n| *n != 0)
            .map(i64::from),
        root_folder_id,
        minimum_availability: options
            .minimum_availability
            .as_deref()
            .map(availability)
            .transpose()?,
        series_type: options.series_type,
        season_folder: options.season_folder,
        interval_minutes: old.map(|v| v.interval_minutes),
        tag_ids: input.tags,
        settings,
        secrets,
        revision: old.map(|l| l.revision),
    })
}

// Migration 0126 invalidates grants domain-wide on a revision, deletion or
// tag change. These clients cannot review that consequence. Keep both the
// grant check and list mutation in one writer transaction.
async fn protect_cleanup(tx: &libsql::Connection, app: &Application) -> Result<()> {
    let granted = tx
        .query(
            "SELECT 1 FROM list_cleanup_policies WHERE media_type=? LIMIT 1",
            [app.media()],
        )
        .await?
        .next()
        .await?
        .is_some();
    if granted {
        return Err(Failure::conflict(
            "List cleanup is approved for this library and this change would withdraw it; edit the list in hrrdarr",
        ));
    }
    Ok(())
}

pub(super) async fn save(
    State(app): State<Application>,
    client: Client,
    path: Option<Path<String>>,
    query: RawQuery,
    input: Input,
) -> Result<Response> {
    operation_flag(query, "forceSave")?;
    let input = body(input)?;
    let id = selected(path, &input)?;
    let store = Store {
        db: app.db.clone(),
        key: key(&app, client)?,
    };
    let old = if let Some(id) = id {
        Some(owned(&app, &store, id).await?)
    } else {
        None
    };
    let input = draft(&app, input, old.as_ref()).await?;
    let c = app.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    if old.is_some() || !input.tag_ids.is_empty() {
        protect_cleanup(&tx, &app).await?;
    }
    let saved = if let Some(previous) = old {
        store
            .update_in(&tx, previous.id.to_string(), &input)
            .await
            .map_err(Failure::native)?;
        previous.id
    } else {
        store
            .create_in(&tx, &input)
            .await
            .map_err(Failure::native)?
    };
    tx.commit().await?;
    let wire = item_id(&app, "importlist", saved).await?;
    let row = import_lists(
        State(app.clone()),
        Some(Path(wire.to_string())),
        RawQuery(None),
    )
    .await?;
    super::saved(&app, "importlist", id.is_some(), row)
}
pub(super) async fn remove(
    State(app): State<Application>,
    client: Client,
    Path(raw): Path<String>,
    query: RawQuery,
) -> Result {
    no_parameters(query)?;
    let store = Store {
        db: app.db.clone(),
        key: key(&app, client)?,
    };
    let n = owned(&app, &store, parse_id(&raw)?).await?;
    let c = app.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    protect_cleanup(&tx, &app).await?;
    store
        .delete_in(&tx, &n.id.to_string(), Some(n.revision))
        .await
        .map_err(Failure::native)?;
    tx.commit().await?;
    Ok(Json(json!({})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Bulk {
    ids: Vec<i32>,
    tags: Option<Vec<i64>>,
    apply_tags: Option<String>,
    tag_existing: Option<String>,
    enabled: Option<bool>,
    enable_auto: Option<bool>,
    enable_automatic_add: Option<bool>,
    quality_profile_id: Option<i32>,
    root_folder_path: Option<String>,
    minimum_availability: Option<String>,
    clean_library_level: Option<String>,
    list_sync_level: Option<String>,
}
impl Bulk {
    fn patch(&self, old: ImportList, folder: Option<i64>) -> Result<ImportListInput> {
        let mut tags = old.tag_ids;
        if let Some(changes) = &self.tags {
            if changes.len() > lists::model::MAX_TAGS || changes.iter().any(|id| *id <= 0) {
                return Err(invalid());
            }
            match self.apply_tags.as_deref().unwrap_or("add") {
                "replace" => tags = changes.clone(),
                "add" => {
                    tags.extend(changes);
                    tags.sort_unstable();
                    tags.dedup()
                }
                "remove" => tags.retain(|id| !changes.contains(id)),
                _ => return Err(invalid()),
            }
        }
        let enabled =
            self.enabled.unwrap_or(old.enabled) || self.enable_automatic_add == Some(true);
        let automatic = self
            .enable_auto
            .or(self.enable_automatic_add)
            .unwrap_or(old.enable_automatic_add);
        Ok(ImportListInput {
            name: old.name,
            implementation: old.implementation,
            media_type: old.media_type,
            enabled,
            enable_automatic_add: automatic,
            search_on_add: old.search_on_add,
            monitor: old.monitor,
            monitor_new_items: old.monitor_new_items,
            tag_existing: self
                .tag_existing
                .as_deref()
                .map(parse_tag_existing)
                .transpose()?
                .or(old.tag_existing),
            quality_profile_id: self
                .quality_profile_id
                .map(i64::from)
                .or(old.quality_profile_id),
            root_folder_id: folder.or(old.root_folder_id),
            minimum_availability: self
                .minimum_availability
                .as_deref()
                .map(availability)
                .transpose()?
                .or(old.minimum_availability),
            series_type: old.series_type,
            season_folder: old.season_folder,
            interval_minutes: Some(old.interval_minutes),
            tag_ids: tags,
            settings: old.settings,
            secrets: BTreeMap::new(),
            revision: Some(old.revision),
        })
    }
}

pub(super) async fn bulk(
    State(app): State<Application>,
    client: Client,
    method: axum::http::Method,
    query: RawQuery,
    input: std::result::Result<Json<Bulk>, axum::extract::rejection::JsonRejection>,
) -> Result<Response> {
    no_parameters(query)?;
    let Json(body) = input.map_err(Failure::json)?;
    let deleting = method == axum::http::Method::DELETE;
    if deleting && (body.clean_library_level.is_some() || body.list_sync_level.is_some()) {
        return Err(invalid());
    }
    check_per_list_cleanup_level("cleanLibraryLevel", body.clean_library_level.as_deref())?;
    check_per_list_cleanup_level("listSyncLevel", body.list_sync_level.as_deref())?;
    let changes = body.tags.is_some()
        || body.enabled.is_some()
        || body.enable_auto.is_some()
        || body.enable_automatic_add.is_some()
        || body.quality_profile_id.is_some()
        || body.root_folder_path.is_some()
        || body.minimum_availability.is_some()
        || body.tag_existing.is_some();
    if body.ids.is_empty()
        || body.ids.len() > lists::model::MAX_LISTS as usize
        || body
            .tag_existing
            .as_deref()
            .is_some_and(|v| !app.is_tv() || deleting || TagExisting::parse(v).is_none())
        || deleting == changes
        || body.tags.is_none() && body.apply_tags.is_some()
        || app.is_tv()
            && (body.enabled.is_some()
                || body.enable_auto.is_some()
                || body.minimum_availability.is_some())
        || !app.is_tv() && body.enable_automatic_add.is_some()
    {
        return Err(invalid());
    }
    let folder = if let Some(path) = &body.root_folder_path {
        Some(root(&app, path).await?)
    } else {
        None
    };
    let store = Store {
        db: app.db.clone(),
        key: key(&app, client)?,
    };
    let mut records = BTreeMap::new();
    for list in store.list().await.map_err(Failure::native)? {
        if list.media_type == app.domain && mounted_list(app.is_tv(), &list.implementation) {
            records.insert(ids::digest(&("importlist", list.id))?, list);
        }
    }
    let mut selected = Vec::new();
    for &id in &body.ids {
        selected.push(records.remove(&hash(&app, id).await?).ok_or_else(missing)?);
    }
    let c = app.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        protect_cleanup(&tx, &app).await?;
        for list in selected {
            let id = list.id.to_string();
            if deleting {
                store
                    .delete_in(&tx, &id, Some(list.revision))
                    .await
                    .map_err(Failure::native)?;
            } else {
                let input = body.patch(list, folder)?;
                store
                    .update_in(&tx, id, &input)
                    .await
                    .map_err(Failure::native)?;
            }
        }
        Ok::<_, Failure>(())
    }
    .await;
    if let Err(e) = outcome {
        tx.rollback().await?;
        return Err(e);
    }
    tx.commit().await?;
    if deleting {
        return Ok(Json(json!({})).into_response());
    }
    let Json(Value::Array(mut rows)) =
        import_lists(State(app.clone()), None, RawQuery(None)).await?
    else {
        return Err(unavailable());
    };
    rows.retain(|row| body.ids.iter().any(|id| row["id"] == *id));
    Ok((bulk_status(&app), Json(rows)).into_response())
}
