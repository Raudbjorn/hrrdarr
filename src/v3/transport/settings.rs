//! Invert the public projection onto native settings. Keep unexposed options
//! and exact connection paths on edit. Never move a stored secret to a new URL.
use super::*;
use crate::library::Change;
use axum::extract::Query;
use native::{
    Credentials, ProviderInput,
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
    id: Option<i32>,
    name: String,
    implementation: String,
    config_contract: Option<String>,
    #[serde(rename = "implementationName")]
    _implementation_name: Option<String>,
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

const SECRET_MASK: &str = "********";

fn credentials(
    fields: &mut Fields,
    key: &str,
    has_credentials: bool,
) -> Result<Change<Credentials>> {
    // A password mask on a saved provider means "keep the sealed credential".
    // Never combine it with a changed username or another submitted secret.
    let hidden: &[&str] = match key {
        "freebox" => &["appToken"],
        "torrentrss" => &["cookie"],
        _ => &["apiKey", "password"],
    };
    for &name in hidden {
        if fields.get(name).and_then(Value::as_str) == Some(SECRET_MASK) {
            if !has_credentials {
                return Err(invalid());
            }
            fields.remove(name);
            // Any second credential field is rejected by the public-settings allowlist.
            return Ok(Change::Missing);
        }
    }
    let string = |value: Value| {
        value
            .as_str()
            .filter(|v| !v.is_empty() && *v != SECRET_MASK)
            .map(str::to_owned)
            .ok_or_else(invalid)
    };
    if key == "freebox" {
        return match (fields.remove("appId"), fields.remove("appToken")) {
            (None, None) => Ok(Change::Missing),
            (Some(id), Some(token)) => Ok(Change::Value(Credentials::UsernamePassword {
                username: string(id)?,
                password: string(token)?,
            })),
            _ => Err(invalid()),
        };
    }
    match (
        fields.remove("apiKey"),
        fields.remove("username"),
        fields.remove("password"),
        fields.remove("cookie"),
    ) {
        (None, None, None, None) => Ok(Change::Missing),
        (Some(v), None, None, None) => Ok(Change::Value(Credentials::ApiKey {
            api_key: string(v)?,
        })),
        (None, None, Some(v), None) if key == "deluge" => Ok(Change::Value(Credentials::ApiKey {
            api_key: string(v)?,
        })),
        (None, Some(u), Some(p), None) => Ok(Change::Value(Credentials::UsernamePassword {
            username: string(u)?,
            password: string(p)?,
        })),
        (None, None, None, Some(cookie)) if key == "torrentrss" => {
            Ok(Change::Value(Credentials::Feed {
                cookie: Some(string(cookie)?),
                tv_parameters: vec![],
                movie_parameters: vec![],
            }))
        }
        _ => Err(invalid()),
    }
}

fn connection(settings: &mut Value, kind: Kind, key: &str, fields: &mut Fields) -> Result<()> {
    if matches!(key, "torrentblackhole" | "usenetblackhole" | "pneumatic") {
        for (wire, name) in [
            ("torrentFolder", "handoff_folder"),
            ("nzbFolder", "handoff_folder"),
            ("watchFolder", "watch_folder"),
            ("strmFolder", "watch_folder"),
            ("saveMagnetFiles", "save_magnet_files"),
        ] {
            if let Some(v) = fields.remove(wire) {
                settings[name] = v
            }
        }
        if fields.remove("readOnly").is_some_and(|v| v != false) {
            return Err(invalid());
        }
        return Ok(());
    }
    if key == "freebox" {
        if let Some(directory) = fields.remove("destinationDirectory") {
            settings["directory"] = if directory == "" {
                Value::Null
            } else {
                directory
            };
        }
        if settings["directory"].is_string() {
            if fields
                .get("category")
                .is_some_and(|v| !v.is_null() && v != "")
            {
                return Err(invalid());
            }
            fields.insert("category".into(), json!("freebox"));
        }
    }
    let previous = settings["endpoint"]
        .as_str()
        .map(url::Url::parse)
        .transpose()
        .map_err(|_| unavailable())?;
    let url = if kind == Kind::Indexer {
        let api_path = fields.remove("apiPath").filter(|v| !v.is_null());
        let Some(value) = fields.remove("baseUrl") else {
            return previous
                .filter(|_| api_path.is_none())
                .map(|_| ())
                .ok_or_else(invalid);
        };
        let mut endpoint =
            url::Url::parse(value.as_str().ok_or_else(invalid)?).map_err(|_| invalid())?;
        if let Some(path) = api_path {
            let path = path
                .as_str()
                .filter(|p| matches!(*p, "/api" | "/api/v1/api"))
                .ok_or_else(invalid)?;
            if endpoint.path() != "/" && endpoint.path() != path {
                return Err(invalid());
            }
            endpoint.set_path(path);
        }
        endpoint
    } else {
        if key == "rqbit"
            && let Some(root) = fields.remove("downloadRoot")
        {
            settings["download_root"] = root
        }
        let mut client_path = None;
        if let Some((name, default)) = providers::client_path(key) {
            if let Some(value) = fields.remove(name).filter(|v| !v.is_null()) {
                let path = value.as_str().ok_or_else(invalid)?;
                let path = path.strip_prefix('/').unwrap_or(path);
                let path = path.strip_suffix('/').unwrap_or(path);
                if !path.is_empty()
                    && path.split('/').any(|part| {
                        matches!(part, "" | "." | "..")
                            || !part
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
                    })
                {
                    return Err(invalid());
                }
                let path = format!("/{path}");
                if previous.as_ref().is_some_and(|old| {
                    old.path().trim_end_matches('/') != path.trim_end_matches('/')
                }) {
                    return Err(conflict());
                }
                client_path = Some(path);
            } else {
                client_path = Some(default.to_owned());
            }
        }
        if key == "freebox" {
            client_path = Some("/api/v1".to_owned());
            if let Some(path) = fields.remove("apiUrl").filter(|v| !v.is_null()) {
                let path = path
                    .as_str()
                    .filter(|p| providers::freebox_version(p))
                    .ok_or_else(invalid)?;
                if previous.as_ref().is_some_and(|old| {
                    old.path().trim_end_matches('/') != path.trim_end_matches('/')
                }) {
                    return Err(conflict());
                }
                client_path = Some(path.trim_end_matches('/').to_owned());
            }
        }
        let host = fields.remove("host");
        let port = fields.remove("port");
        let ssl = fields.remove("useSsl");
        if host.is_none() && port.is_none() && ssl.is_none() && previous.is_some() {
            return Ok(());
        }
        let host = host.as_ref().and_then(Value::as_str).ok_or_else(invalid)?;
        let port = port
            .as_ref()
            .and_then(Value::as_u64)
            .and_then(|v| u16::try_from(v).ok())
            .filter(|v| *v > 0)
            .ok_or_else(invalid)?;
        let secure = match ssl {
            Some(v) => v.as_bool().ok_or_else(invalid)?,
            None => matches!(key, "nzbvortex" | "freebox"),
        };
        let mut url = url::Url::parse(if secure {
            "https://localhost"
        } else {
            "http://localhost"
        })
        .map_err(|_| invalid())?;
        if host.contains(['/', '@', '?', '#', '\\']) || host.chars().any(char::is_whitespace) {
            return Err(invalid());
        }
        url.set_host(Some(host)).map_err(|_| invalid())?;
        if !url
            .host_str()
            .is_some_and(|actual| actual.eq_ignore_ascii_case(host))
        {
            return Err(invalid());
        }
        url.set_port(Some(port)).map_err(|_| invalid())?;
        if previous.is_none()
            && let Some(path) = client_path
        {
            url.set_path(&path);
        }
        url
    };
    if let Some(old) = previous {
        if url != old && url.as_str() != format!("{}/", old.origin().ascii_serialization()) {
            return Err(conflict());
        }
    } else {
        settings["endpoint"] = json!(url.as_str().trim_end_matches('/'));
    }
    Ok(())
}

async fn project(app: &Application, kind: Kind, body: Resource) -> Result<ProviderDraftInput> {
    if body.fields.len() > 64 {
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
                template.priority,
                serde_json::to_value(template.defaults).map_err(|_| unavailable())?,
            ));
            break;
        }
    }
    let (key, priority, defaults) = selected.ok_or_else(invalid)?;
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
        defaults[app.media()].clone()
    } else if key == "qbittorrent" {
        json!({"imported_category":null,"recent_priority":defaults["recent_priority"],"older_priority":defaults["older_priority"]})
    } else {
        json!({})
    };
    let mut source = None;
    let mut has_credentials = false;
    if let Some(id) = body.id.filter(|id| *id != 0) {
        let item = select(app, kind, &[id], true)
            .await?
            .items
            .pop()
            .ok_or_else(missing)?;
        let p = native::read_public(&c, &item.id.to_string())
            .await
            .map_err(error)?;
        settings = serde_json::to_value(&p.settings).map_err(|_| unavailable())?;
        if p.revision != item.revision || settings["implementation"] != key {
            return Err(conflict());
        }
        has_credentials = p.has_credentials;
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
    let credentials = credentials(&mut fields, key, has_credentials)?;
    for name in fields.keys() {
        if !allowed.iter().any(|f| f["name"] == name.as_str())
            && !(name == "category"
                && matches!(
                    key,
                    "aria2"
                        | "rqbit"
                        | "flood"
                        | "torrentblackhole"
                        | "usenetblackhole"
                        | "pneumatic"
                ))
            && !(key == "rqbit" && name == "downloadRoot")
        {
            return Err(invalid());
        }
    }
    connection(&mut settings, kind, key, &mut fields)?;
    let scope = &mut settings[app.media()];
    let enabled = if kind == Kind::Indexer {
        if body.enable.is_some() {
            return Err(invalid());
        }
        if let Some(mut tags) = body.tags {
            if let Some(existing) = &source {
                tags.sort_unstable();
                if tags
                    != providers::indexer_tags(&c, &existing.id.to_string(), app.media()).await?
                {
                    return Err(conflict());
                }
            } else if !tags.is_empty() {
                return Err(invalid());
            }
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
            if matches!(key, "newznab" | "torznab") {
                scope["download_client_id"] = if id == 0 {
                    Value::Null
                } else {
                    let client = select(app, Kind::DownloadClient, &[id], false)
                        .await?
                        .items
                        .pop()
                        .ok_or_else(missing)?;
                    json!(client.id)
                };
            } else if id != 0 {
                return Err(invalid());
            }
        }
        rss || auto || manual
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
    for (name, v) in fields {
        if v.is_null()
            && matches!(
                name.as_str(),
                "tvDirectory" | "movieDirectory" | "tvCategory" | "movieCategory"
            )
        {
            continue;
        }
        let field = match name.as_str() {
            "categories" => "categories",
            "animeCategories" => "anime_categories",
            "animeStandardFormatSearch" => "anime_standard_format_search",
            "removeYear" => "remove_year",
            "minimumSeeders" => "minimum_seeders",
            "tvImportedCategory" | "movieImportedCategory" => "imported_category",
            "recentPriority" | "olderPriority" if key == "freebox" => {
                let priority = match v.as_i64() {
                    Some(0) => "last",
                    Some(1) => "first",
                    _ => return Err(invalid()),
                };
                scope[if name == "recentPriority" {
                    "recent_priority"
                } else {
                    "older_priority"
                }] = json!(priority);
                continue;
            }
            "recentTvPriority" | "recentMoviePriority" => "recent_priority",
            "olderTvPriority" | "olderMoviePriority" => "older_priority",
            "sequentialOrder" => "sequential_order",
            "firstAndLast" => "first_last_first",
            "addSeriesTags" => "add_tags",
            "addPaused" => "add_paused",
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
        credentials,
        settings: serde_json::from_value(settings).map_err(|_| invalid())?,
    };
    Ok(ProviderDraftInput { source, config })
}

pub(in crate::v3) async fn save(
    State(app): State<Application>,
    Extension(kind): Extension<Kind>,
    client: Option<Extension<native::RefreshClient>>,
    path: Option<Path<String>>,
    query: RawQuery,
    input: Input,
) -> Result<Response> {
    providers::operation_flag(query, "forceSave")?;
    let Json(mut body) = input.map_err(|_| invalid())?;
    if let Some(Path(raw)) = path {
        let id = parse_id(&raw)?;
        if id <= 0 || body.id.is_some_and(|b| b != id) {
            return Err(invalid());
        }
        body.id = Some(id);
    } else if body.id.unwrap_or_default() != 0 {
        return Err(invalid());
    }
    let ProviderDraftInput { source, config } = project(&app, kind, body).await?;
    let state = context(&app, client)?;
    let updating = source.is_some();
    let Json(p) = if let Some(s) = source {
        native::update(
            state,
            Path(s.id.to_string()),
            Ok(Json(native::ProviderUpdate {
                revision: s.revision,
                config,
            })),
        )
        .await
        .map_err(error)?
    } else {
        native::create(state, Ok(Json(config)))
            .await
            .map_err(error)?
            .1
    };
    let ids = ids::resolve(&app, ids::Resource::Provider, &[ids::digest(&p.id)?]).await?;
    let row = providers::records(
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
    providers::saved(&app, family, updating, row)
}
pub(in crate::v3) async fn test(
    State(app): State<Application>,
    Extension(kind): Extension<Kind>,
    client: Option<Extension<native::RefreshClient>>,
    query: RawQuery,
    input: Input,
) -> Result<Response> {
    providers::operation_flag(query, "forceTest")?;
    let Json(body) = input.map_err(|_| invalid())?;
    let draft = project(&app, kind, body).await?;
    let _ = native::draft::execute(context(&app, client)?.0, draft)
        .await
        .map_err(error)?;
    Ok(providers::tested(&app))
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
    let Json(mut body) = input.map_err(|_| invalid())?;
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
        let ProviderDraftInput { source, config } = project(&app, kind, body).await?;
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
