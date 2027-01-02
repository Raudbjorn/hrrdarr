//! Invert the public projection onto native settings. Keep unexposed options
//! and exact connection paths on edit. Never move a stored secret to a new URL.
use super::*;
use crate::library::Change;
use axum::extract::Query;
use native::{
    ProviderInput,
    draft::{ProviderDraftInput, ProviderDraftSource},
};

#[derive(Deserialize)]
struct Field {
    name: String,
    #[serde(default)]
    value: Value,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::v3) struct Resource {
    #[serde(flatten)]
    preferences: native::TransportPreferences,
    id: Option<i32>,
    name: String,
    implementation: String,
    config_contract: Option<String>,
    #[serde(rename = "implementationName")]
    _implementation_name: Option<String>,
    #[serde(rename = "infoLink")]
    _info_link: Option<String>,
    #[serde(rename = "message")]
    _message: Option<serde::de::IgnoredAny>,
    #[serde(rename = "supportsSearch")]
    _supports_search: Option<bool>,
    #[serde(rename = "supportsRss")]
    _supports_rss: Option<bool>,
    protocol: Option<String>,
    fields: Vec<Field>,
    // A schema may be posted back with its catalog. Presets never override the draft.
    #[serde(rename = "presets")]
    _presets: Option<Vec<serde::de::IgnoredAny>>,
    priority: Option<u8>,
    tags: Option<Vec<i64>>,
    enable: Option<bool>,
    enable_rss: Option<bool>,
    enable_automatic_search: Option<bool>,
    enable_interactive_search: Option<bool>,
    download_client_id: Option<i32>,
}
type Input = std::result::Result<Json<Resource>, JsonRejection>;
type Fields = BTreeMap<String, Value>;

// V3 multi-selects also accept a single numeric ID or comma-separated IDs.
fn indexer_selection(value: Value) -> Result<Value> {
    match value {
        Value::Null => Ok(json!([])),
        Value::Array(mut ids) => {
            for id in &mut ids {
                if let Some(text) = id.as_str() {
                    *id = Value::from(text.trim().parse::<u32>().map_err(|_| invalid())?);
                }
            }
            Ok(Value::Array(ids))
        }
        Value::Number(_) => Ok(Value::Array(vec![value])),
        Value::String(text) => {
            let mut ids = Vec::new();
            for part in text.split(',').filter(|s| !s.is_empty()) {
                if ids.len() == 64 {
                    return Err(invalid());
                }
                ids.push(Value::from(
                    part.trim().parse::<u32>().map_err(|_| invalid())?,
                ));
            }
            Ok(Value::Array(ids))
        }
        _ => Err(invalid()),
    }
}

/// The provider draft, and the seed limits when the body has any.
async fn project(
    app: &Application,
    kind: Kind,
    body: Resource,
) -> Result<(ProviderDraftInput, Option<native::SeedCriteria>)> {
    body.preferences.validate(app.domain, kind).map_err(error)?;
    if body.fields.len() > 64 || body.priority.is_some_and(|p| !(1..=50).contains(&p)) {
        return Err(invalid());
    }
    let Json(schema) = admin::schema(Ok(Query(admin::ProviderFilter {
        media_type: app.domain,
        kind,
    })))
    .await
    .map_err(error)?;
    let mut selected = None;
    for template in schema.templates {
        if !template.supported_media.contains(&app.domain) {
            continue;
        }
        let value = serde_json::to_value(template.implementation).map_err(|_| unavailable())?;
        let key = value.as_str().ok_or_else(unavailable)?;
        let (implementation, _, contract) = providers::descriptor(key)?;
        if implementation == body.implementation {
            if body.config_contract.is_some_and(|v| v != contract) {
                return Err(invalid());
            }
            selected = Some((
                key.to_owned(),
                if kind == Kind::Indexer {
                    25
                } else {
                    template.priority
                },
                serde_json::to_value(template.defaults).map_err(|_| unavailable())?,
            ));
            break;
        }
    }
    let (key, mut priority, defaults) = selected.ok_or_else(invalid)?;
    let key = key.as_str();
    let c = app.db.connect().await?;
    let protocol = c
        .query(
            "SELECT protocol FROM provider_implementations WHERE implementation=? AND kind=?",
            params![key, kind.database()],
        )
        .await?
        .next()
        .await?
        .ok_or_else(invalid)?
        .get::<String>(0)?;
    if body.protocol.is_some_and(|p| p != protocol) {
        return Err(invalid());
    }
    let mut settings = json!({"implementation":key,"tv":null,"movies":null});
    settings[app.media()] = if kind == Kind::Indexer {
        let mut scope = defaults[app.media()].clone();
        providers::indexer_defaults(app.is_tv(), key, &mut scope);
        scope
    } else if providers::needs_domain_category(key) {
        json!({"category":app.media()})
    } else if key == "qbittorrent" {
        json!({"imported_category":null,"recent_priority":defaults["recent_priority"],"older_priority":defaults["older_priority"]})
    } else {
        json!({})
    };
    let mut source = None;
    let mut stored_seed = native::SeedCriteria::default();
    let mut has_credentials = false;
    let mut shared_enabled = None;
    if let Some(id) = body.id.filter(|id| *id != 0) {
        let item = select(app, kind, &[id])
            .await?
            .items
            .pop()
            .ok_or_else(missing)?;
        let p = native::read_public(&c, &item.id.to_string())
            .await
            .map_err(error)?;
        settings = serde_json::to_value(&p.settings).map_err(|_| unavailable())?;
        if p.revision != item.revision || settings["implementation"] != key {
            return Err(Failure::conflict(
                "The provider changed since it was read; reload and try again",
            ));
        }
        has_credentials = p.has_credentials;
        priority = p.priority;
        if settings[if app.is_tv() { "movies" } else { "tv" }].is_object() {
            shared_enabled = Some(p.enabled);
        }
        stored_seed = native::SeedCriteria::read(&c, &p.id.to_string(), app.media())
            .await
            .map_err(error)?;
        source = Some(ProviderDraftSource {
            id: p.id,
            revision: p.revision,
        });
    }
    let template_scope = if kind == Kind::Indexer {
        &defaults[app.media()]
    } else {
        &defaults
    };
    let allowed = providers::fields(app.is_tv(), key, kind, &defaults, template_scope)?;
    let mut fields = Fields::new();
    for field in body.fields {
        if fields.insert(field.name, field.value).is_some() {
            return Err(invalid());
        }
    }
    for name in fields.keys() {
        if !allowed.iter().any(|f| f["name"] == name.as_str())
            && !(name == "category" && key == "flood")
            && !(name == "movieDirectory" && !app.is_tv() && key == "downloadstation")
        {
            return Err(invalid());
        }
    }
    if !app.is_tv()
        && key == "downloadstation"
        && fields
            .get("tvDirectory")
            .is_some_and(|v| !v.is_null() && v != "")
        && fields
            .get("movieDirectory")
            .is_some_and(|v| !v.is_null() && v != "")
    {
        return Err(invalid());
    }
    let has_movie_dir = !app.is_tv()
        && key == "downloadstation"
        && fields
            .get("movieDirectory")
            .is_some_and(|v| !v.is_null() && v != "");
    let seed = providers::seed::read(&mut fields, stored_seed)?;
    let credentials = credentials::read(&mut fields, key, app.is_tv(), has_credentials)?;
    let inherits_secret = has_credentials && matches!(credentials, crate::library::Change::Missing);
    connection::apply(&mut settings, kind, key, &mut fields, inherits_secret)?;
    let scope = &mut settings[app.media()];
    let enabled = if kind == Kind::Indexer {
        if body.enable.is_some() {
            return Err(invalid());
        }
        let rss = body.enable_rss.ok_or_else(invalid)?;
        let auto = body.enable_automatic_search.unwrap_or(false);
        let manual = body.enable_interactive_search.unwrap_or(false);
        scope["enable_rss"] = json!(rss);
        if key == "torrentrss" {
            if auto || manual {
                return Err(invalid());
            }
        } else {
            scope["enable_automatic_search"] = json!(auto);
            scope["enable_interactive_search"] = json!(manual);
        }
        if let Some(id) = body.download_client_id {
            scope["download_client_id"] = if id == 0 {
                Value::Null
            } else {
                let client = select(app, Kind::DownloadClient, &[id])
                    .await?
                    .items
                    .pop()
                    .ok_or_else(missing)?;
                json!(client.id)
            };
        }
        let enabled = rss || auto || manual;
        if enabled && shared_enabled == Some(false) {
            return Err(Failure::conflict(
                "This provider is turned off for every library; enable it in hrrdarr first",
            ));
        }
        shared_enabled.unwrap_or(enabled)
    } else {
        if body.enable_rss.is_some()
            || body.enable_automatic_search.is_some()
            || body.enable_interactive_search.is_some()
            || body.download_client_id.is_some()
        {
            return Err(invalid());
        }
        if let Some(tags) = body.tags {
            scope["tags"] = json!(tags)
        }
        body.enable.ok_or_else(invalid)?
    };
    let mut placement = None;
    for (name, mut v) in fields {
        if (v.is_null() || v == "")
            && matches!(key, "transmission" | "vuze")
            && matches!(
                name.as_str(),
                "tvDirectory" | "movieDirectory" | "tvCategory" | "movieCategory"
            )
        {
            continue;
        }
        let field = match name.as_str() {
            "categories" | "animeCategories" | "requiredFlags" | "codecs" | "mediums" => {
                v = indexer_selection(v)?;
                match name.as_str() {
                    "animeCategories" => "anime_categories",
                    "requiredFlags" => "required_flags",
                    field => field,
                }
            }
            "multiLanguages" | "failDownloads" => {
                let languages = name == "multiLanguages";
                let property = if languages {
                    "multiLanguages"
                } else {
                    "failDownloads"
                };
                let error = || {
                    Failure::because(
                        StatusCode::BAD_REQUEST,
                        "invalid_field",
                        "Choose distinct values from the available options",
                        Some(property),
                    )
                };
                v = indexer_selection(v).map_err(|_| error())?;
                let ids = Vec::<u32>::deserialize(&v).map_err(|_| error())?;
                if !native::valid_selection(&ids, app.is_tv(), languages) {
                    return Err(error());
                }
                if languages {
                    "multi_languages"
                } else {
                    "fail_downloads"
                }
            }
            "rejectBlocklistedTorrentHashesWhileGrabbing" => "reject_blocklisted_hashes",
            "rejectTorrentFilesWithBlockedExtensionsWhileGrabbing" => "reject_blocked_extensions",
            "animeStandardFormatSearch" => "anime_standard_format_search",
            "removeYear" => "remove_year",
            "minimumSeeders" => {
                if let Some(text) = v.as_str() {
                    v = Value::from(text.trim().parse::<u32>().map_err(|_| invalid())?);
                }
                "minimum_seeders"
            }
            "allowZeroSize" => "allow_zero_size",
            "parseSeedersInDescription" => "parse_seeders_in_description",
            "sizeElementName" => {
                if v == "" {
                    v = Value::Null;
                }
                "size_element_name"
            }
            "tvImportedCategory" | "movieImportedCategory" => {
                if v == "" {
                    v = Value::Null;
                }
                "imported_category"
            }
            "recentPriority"
            | "olderPriority"
            | "recentTvPriority"
            | "recentMoviePriority"
            | "olderTvPriority"
            | "olderMoviePriority" => {
                let n = v
                    .as_i64()
                    .or_else(|| v.as_str()?.parse().ok())
                    .ok_or_else(invalid)?;
                let (_, _, native) = providers::client_priorities(key)
                    .iter()
                    .find(|(wire, _, _)| *wire == n)
                    .ok_or_else(invalid)?;
                let priority = if name.starts_with("recent") {
                    "recent_priority"
                } else {
                    "older_priority"
                };
                // NZBVortex sends both native Default and Normal as zero.
                if key == "nzbvortex" && n == 0 && scope[priority] == "default" {
                    continue;
                }
                v = if key == "qbittorrent" {
                    json!(n)
                } else {
                    json!(native)
                };
                priority
            }
            "sequentialOrder" => "sequential_order",
            "firstAndLast" => "first_last_first",
            "addSeriesTags" => "add_tags",
            "addPaused" | "addStopped" => "add_paused",
            "seedTimeType" => {
                v = match v.as_i64() {
                    Some(0) => json!(false),
                    Some(1) => json!(true),
                    _ => return Err(invalid()),
                };
                "use_inactive_seeding_time"
            }
            "intialState" => {
                let (state, paused) = match v.as_i64() {
                    Some(0) => (None, false),
                    Some(1) => (Some("forced"), false),
                    Some(2) => (Some("paused"), true),
                    Some(3) => (None, true),
                    _ => return Err(invalid()),
                };
                scope["utorrent_initial_state"] = json!(state);
                scope["add_paused"] = json!(paused);
                continue;
            }
            "startOnAdd" => {
                v = json!(!v.as_bool().ok_or_else(invalid)?);
                "add_paused"
            }
            "tags" | "postImportTags" if key == "flood" => {
                let active = name == "tags";
                let parsed: Option<Vec<Value>> = match v {
                    Value::Array(tags) => {
                        if tags.iter().any(|t| !t.is_string()) {
                            return Err(invalid());
                        }
                        Some(tags)
                    }
                    Value::Null if !active => None,
                    _ => return Err(invalid()),
                };
                match (active, parsed) {
                    (true, Some(mut tags)) if !tags.is_empty() => {
                        let first = tags.remove(0);
                        scope["category"] = first;
                        scope["extra_tags"] = Value::Array(tags);
                    }
                    (false, None) => {
                        scope["imported_category"] = Value::Null;
                        scope["extra_imported_tags"] = json!([]);
                    }
                    (false, Some(mut tags)) => {
                        if tags.is_empty() {
                            scope["imported_category"] = Value::Null;
                            scope["extra_imported_tags"] = json!([]);
                        } else {
                            let first = tags.remove(0);
                            scope["imported_category"] = first;
                            scope["extra_imported_tags"] = Value::Array(tags);
                        }
                    }
                    _ => return Err(invalid()),
                }
                continue;
            }
            "additionalTags" if key == "flood" => {
                v = indexer_selection(v)?;
                "additional_tags"
            }
            "destination" if key == "flood" => {
                if v == "" {
                    v = Value::Null;
                }
                "directory"
            }
            "directory" if key == "aria2" => {
                if v == "" {
                    v = Value::Null;
                }
                "directory"
            }
            "tvDirectory" | "movieDirectory" if key == "downloadstation" => {
                if name == "tvDirectory" && has_movie_dir {
                    continue;
                }
                if v == "" {
                    v = Value::Null;
                }
                "directory"
            }
            "tvDirectory" if key == "usenetdownloadstation" => {
                if v == "" {
                    v = Value::Null;
                }
                "directory"
            }
            "downloadDirectory" | "completedDirectory" => {
                if v == "" {
                    v = Value::Null;
                }
                if name == "completedDirectory" {
                    "completed_directory"
                } else {
                    "directory"
                }
            }
            "tvDirectory" | "movieDirectory" if key == "rtorrent" => {
                if v == "" {
                    v = Value::Null;
                }
                "directory"
            }
            "initialState" | "contentLayout" => {
                let (field, options) = if name == "initialState" {
                    ("initial_state", ["started", "forced", "stopped"])
                } else {
                    ("content_layout", ["default", "original", "subfolder"])
                };
                let index = v
                    .as_u64()
                    .and_then(|i| usize::try_from(i).ok())
                    .ok_or_else(invalid)?;
                scope[field] = json!(options.get(index).ok_or_else(invalid)?);
                continue;
            }
            "tvCategory" | "movieCategory" | "tvDirectory" | "movieDirectory"
                if matches!(key, "transmission" | "vuze") =>
            {
                if placement.is_some() {
                    return Err(invalid());
                }
                placement = Some(if name.ends_with("Directory") {
                    json!({"strategy":"directory","directory":v})
                } else {
                    json!({"strategy":"category","category":v})
                });
                continue;
            }
            "tvCategory" | "movieCategory" | "category" => "category",
            _ => return Err(invalid()),
        };
        scope[field] = v;
    }
    if let Some(place) = placement {
        scope["placement"] = place
    }
    let config = ProviderInput {
        name: body.name,
        enabled,
        priority: body.priority.unwrap_or(priority),
        http_timeout_seconds: Change::Missing,
        remove_completed_downloads: None,
        remove_failed_downloads: None,
        season_search_maximum_single_episode_age: None,
        seed_criteria: Change::Missing,
        credentials,
        settings: serde_json::from_value(settings).map_err(Failure::value)?,
    };
    Ok((ProviderDraftInput { source, config }, seed))
}

fn validation(property: &str, message: &str, warning: bool) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!([{
            "propertyName":property, "errorMessage":message, "isWarning":warning,
            "severity":if warning {"warning"} else {"error"}
        }])),
    )
        .into_response()
}

fn category_warning(body: &Resource) -> Option<Response> {
    if !matches!(
        body.implementation.as_str(),
        "Nzbget" | "NzbVortex" | "Sabnzbd" | "RTorrent"
    ) {
        return None;
    }
    body.fields
        .iter()
        .find(|f| {
            matches!(f.name.as_str(), "tvCategory" | "movieCategory")
                && f.value.as_str().is_some_and(|s| s.trim().is_empty())
        })
        .map(|field| {
            validation(
                if field.name == "tvCategory" {
                    "TvCategory"
                } else {
                    "MovieCategory"
                },
                "A category is recommended",
                true,
            )
        })
}

async fn probe(
    context: native::Context,
    draft: ProviderDraftInput,
    warnings: bool,
) -> Result<Option<Response>> {
    let result = match native::draft::execute(context, draft).await {
        Ok(Json(test)) => test.result,
        Err(native::Error::Plain(
            StatusCode::BAD_REQUEST
            | StatusCode::BAD_GATEWAY
            | StatusCode::GATEWAY_TIMEOUT
            | StatusCode::UNPROCESSABLE_ENTITY,
            _,
            message,
        )) => {
            return Ok(Some(validation("", message, false)));
        }
        Err(e) => return Err(error(e)),
    };
    Ok((warnings && result.has_warnings()).then(|| validation("", TEST_WARNING, true)))
}

pub(in crate::v3) async fn save(
    State(app): State<Application>,
    Extension(kind): Extension<Kind>,
    client: Option<Extension<native::RefreshClient>>,
    path: Option<Path<String>>,
    query: RawQuery,
    headers: HeaderMap,
    input: Input,
) -> Result<Response> {
    let force = providers::operation_flag(query, "forceSave")?;
    let Json(mut body) = input.map_err(Failure::json)?;
    if let Some(Path(raw)) = path {
        let id = parse_id(&raw)?;
        if id <= 0 || body.id.is_some_and(|b| b != id) {
            return Err(invalid());
        }
        body.id = Some(id);
    } else if body.id.unwrap_or_default() != 0 {
        return Err(invalid());
    }
    let enabled = if kind == Kind::Indexer {
        [
            body.enable_rss,
            body.enable_automatic_search,
            body.enable_interactive_search,
        ]
        .contains(&Some(true))
    } else {
        body.enable == Some(true)
    };
    let mut preferences = body.preferences;
    let tags = if kind == Kind::Indexer {
        body.tags.take()
    } else {
        None
    };
    if !force
        && body.enable == Some(true)
        && let Some(warning) = category_warning(&body)
    {
        return Ok(warning);
    }
    let wire_id = body.id;
    let (draft, seed) = project(&app, kind, body).await?;
    preferences.seed = seed;
    if let (Some(id), Some(source)) = (wire_id, draft.source) {
        if_match(&headers, id, source.id, source.revision)?;
    } else if headers.contains_key(IF_MATCH) {
        return Err(Failure::new(StatusCode::PRECONDITION_FAILED));
    }
    let state = context(&app, client)?.0;
    let updating = draft.source.is_some();
    let changed = state
        .changed(&draft, tags.as_deref(), preferences)
        .await
        .map_err(error)?;
    // Both V3 controllers still probe a forced create. Force only suppresses
    // warnings there. A forced edit skips the probe, never the native guards.
    if enabled
        && changed
        && (!updating || !force)
        && let Some(failure) = probe(state.clone(), draft.clone(), !force).await?
    {
        return Ok(failure);
    }
    let ProviderDraftInput { source, config } = draft;
    let saved = match source {
        Some(source) if !changed => Ok(source.id),
        Some(source) => native::update_with_options(
            state,
            source.id.to_string(),
            native::ProviderUpdate {
                revision: source.revision,
                config,
            },
            tags,
            preferences,
        )
        .await
        .map(|Json(p)| p.id),
        None => native::create_with_options(state, config, tags, preferences)
            .await
            .map(|(_, Json(p))| p.id),
    };
    let id = match saved {
        Ok(id) => id,
        Err(native::Error::Plain(_, "provider_name_conflict", message)) => {
            return Ok(validation("Name", message, false));
        }
        Err(e) => return Err(error(e)),
    };
    let ids = ids::resolve(&app, ids::Resource::Provider, &[ids::digest(&id)?]).await?;
    let (headers, row) = providers::records(
        &app,
        kind,
        Some(Path(ids.first().ok_or_else(unavailable)?.to_string())),
    )
    .await?;
    let family = if kind == Kind::Indexer {
        "indexer"
    } else {
        "downloadclient"
    };
    Ok((headers, providers::saved(&app, family, updating, row)?).into_response())
}
pub(in crate::v3) async fn test(
    State(app): State<Application>,
    Extension(kind): Extension<Kind>,
    client: Option<Extension<native::RefreshClient>>,
    query: RawQuery,
    input: Input,
) -> Result<Response> {
    let force = providers::operation_flag(query, "forceTest")?;
    let Json(body) = input.map_err(Failure::json)?;
    if !force && let Some(warning) = category_warning(&body) {
        return Ok(warning);
    }
    let (draft, _) = project(&app, kind, body).await?;
    Ok(probe(context(&app, client)?.0, draft, true)
        .await?
        .unwrap_or_else(|| providers::tested(&app)))
}

// Both pinned download-client bases return JSON null for provider actions.
// Indexer options use only native numeric IDs and trusted standard names,
// since an external service can echo private connection data in labels.
pub(in crate::v3) async fn action(
    State(app): State<Application>,
    Extension(kind): Extension<Kind>,
    client: Option<Extension<native::RefreshClient>>,
    Path(name): Path<String>,
    query: RawQuery,
    input: Input,
) -> Result {
    use native::categories::{
        self, CategoryDiscoveryInput, IndexerConnection, IndexerImplementation,
    };
    providers::no_parameters(query)?;
    let Json(mut body) = input.map_err(Failure::json)?;
    let standard = native::indexer::standard_categories(app.domain);
    let categories = kind == Kind::Indexer
        && name == "newznabCategories"
        && matches!(body.implementation.as_str(), "Newznab" | "Torznab");
    if !categories {
        project(&app, kind, body).await?;
        return Ok(Json(Value::Null));
    }
    // Offline category lookup still enforces field bounds and contract identity.
    let mut names = std::collections::BTreeSet::new();
    if body.fields.len() > 64
        || body.fields.iter().any(|f| !names.insert(&f.name))
        || body
            .config_contract
            .as_ref()
            .is_some_and(|c| c != &format!("{}Settings", body.implementation))
    {
        return Err(invalid());
    }
    // A schema before configuration has no destination. Keep this path offline.
    let options = if body.id.unwrap_or_default() == 0
        && !body
            .fields
            .iter()
            .any(|f| f.name == "baseUrl" && f.value.as_str().is_some_and(|v| !v.is_empty()))
    {
        standard.clone()
    } else {
        body.enable_rss.get_or_insert(false);
        let (ProviderDraftInput { source, config }, _) = project(&app, kind, body).await?;
        let (implementation, endpoint) = match config.settings {
            native::ProviderSettings::Torznab { endpoint, .. } => {
                (IndexerImplementation::Torznab, endpoint)
            }
            native::ProviderSettings::Newznab { endpoint, .. } => {
                (IndexerImplementation::Newznab, endpoint)
            }
            _ => return Err(invalid()),
        };
        let connection = IndexerConnection {
            implementation,
            endpoint,
            credentials: config.credentials,
        };
        let request = CategoryDiscoveryInput {
            media_type: app.domain,
            source,
            connection,
        };
        let Json(result) = categories::execute(context(&app, client)?.0, request)
            .await
            .map_err(error)?;
        result.options
    };
    let options = options
        .into_iter()
        .enumerate()
        .map(|(order, option)| {
            let label = standard
                .iter()
                .find(|entry| entry.id == option.id)
                .map(|entry| entry.label.clone())
                .unwrap_or_else(|| option.id.to_string());
            json!({"name":label,"value":option.id,"order":order,"parentValue":option.parent_id})
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({"options":options})))
}
