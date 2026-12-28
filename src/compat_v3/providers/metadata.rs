//! Each consumer has one immutable slot per domain. Removing a configured
//! consumer disables its slot and never removes an existing sidecar.
use super::{edits::*, *};
use crate::metadata_consumers::{Consumer, ConsumerOptions, ConsumerUpdate};

struct Setting {
    key: String,
    revision: i64,
    enabled: bool,
    mappings: bool,
    /// Option changes the request makes.
    options: ConsumerOptions,
}
async fn resolve(
    app: &Application,
    id: Option<i32>,
    implementation: Option<&str>,
) -> Result<Setting> {
    let expected = if let Some(id) = id {
        Some(hash(app, id).await?)
    } else {
        None
    };
    let c = app.db.connect().await?;
    let mut rows=c.query("SELECT implementation,revision,enabled,episode_mappings FROM metadata_consumers WHERE media_type=? LIMIT 5",[app.media()]).await?;
    while let Some(row) = rows.next().await? {
        let key = row.get::<String>(0)?;
        if let Some(expected) = &expected
            && *expected != ids::digest(&("metadata", &key))?
        {
            continue;
        }
        if let Some(v) = implementation
            && metadata_item(app.is_tv(), &key, false, false, None)?["implementation"] != v
        {
            continue;
        }
        return Ok(Setting {
            key,
            revision: row.get(1)?,
            enabled: row.get::<i64>(2)? == 1,
            mappings: row.get::<i64>(3)? == 1,
            options: ConsumerOptions::default(),
        });
    }
    Err(missing())
}
async fn validate(app: &Application, id: Option<i32>, mut input: Resource) -> Result<Setting> {
    let mut setting = resolve(app, id, Some(&input.implementation)).await?;
    let template = metadata_item(app.is_tv(), &setting.key, false, false, None)?;
    let consumer = Consumer::for_key(app.is_tv(), &setting.key).ok_or_else(invalid)?;
    if !input.tags.is_empty()
        || input
            .name
            .is_some_and(|name| template["implementationName"] != name)
        || input
            .config_contract
            .is_some_and(|name| template["configContract"] != name)
    {
        return Err(invalid());
    }
    setting.enabled = input
        .options
        .remove("enable")
        .and_then(|v| v.as_bool())
        .ok_or_else(invalid)?;
    if !input.options.is_empty() {
        return Err(invalid());
    }
    for field in input.fields {
        template["fields"]
            .as_array()
            .and_then(|items| items.iter().find(|v| v["name"] == field.name))
            .ok_or_else(invalid)?;
        if field.name == "movieMetadataLanguage" {
            let id = field
                .value
                .as_i64()
                .and_then(|v| i32::try_from(v).ok())
                .filter(|id| ConsumerOptions::valid_language(*id))
                .ok_or_else(invalid)?;
            setting.options.movie_metadata_language = Some(id);
            continue;
        }
        let value = field.value.as_bool().ok_or_else(invalid)?;
        if field.name == "episodeMappings" {
            setting.mappings = value;
            continue;
        }
        // Every other field is one of the writer's options (the template lists only those).
        let (option, _) = consumer
            .offered()
            .iter()
            .find(|(option, _)| super::metadata_field(*option).0 == field.name)
            .ok_or_else(invalid)?;
        *setting.options.slot(*option) = Some(value);
    }
    Ok(setting)
}
async fn persist(app: &Application, item: Setting) -> Result {
    let consumer = if app.is_tv() {
        Consumer::Plex
    } else {
        Consumer::MediaBrowser
    };
    let Json(saved) = crate::metadata_consumers::save(
        &app.db,
        consumer,
        item.key.clone(),
        ConsumerUpdate {
            enabled: item.enabled,
            episode_mappings: item.mappings,
            options: Some(item.options),
            revision: item.revision,
        },
    )
    .await
    .map_err(|e| Failure(e.0))?;
    let mut row = metadata_item(
        app.is_tv(),
        &item.key,
        saved.enabled,
        saved.episode_mappings,
        Some(saved.options),
    )?;
    row["name"] = row["implementationName"].clone();
    let Json(rows) = scoped_resources(app, "metadata", None, vec![(item.key, row)]).await?;
    Ok(Json(rows[0].clone()))
}
pub(super) async fn save(
    State(app): State<Application>,
    path: Option<Path<String>>,
    query: RawQuery,
    input: Input,
) -> Result<Response> {
    operation_flag(query, "forceSave")?;
    let input = body(input)?;
    let id = selected(path, &input)?;
    let setting = validate(&app, id, input).await?;
    saved(
        &app,
        "metadata",
        id.is_some(),
        persist(&app, setting).await?,
    )
}
pub(super) async fn remove(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: RawQuery,
) -> Result {
    no_parameters(query)?;
    let mut setting = resolve(&app, Some(parse_id(&raw)?), None).await?;
    setting.enabled = false;
    let _ = persist(&app, setting).await?;
    Ok(Json(json!({})))
}
pub(super) async fn test(
    State(app): State<Application>,
    query: RawQuery,
    input: Input,
) -> Result<Response> {
    operation_flag(query, "forceTest")?;
    let input = body(input)?;
    validate(&app, input.id.filter(|id| *id != 0), input).await?;
    Ok(tested(&app))
}
pub(super) async fn action(
    State(app): State<Application>,
    query: RawQuery,
    input: Input,
) -> Result {
    no_parameters(query)?;
    let _ = test(State(app), RawQuery(None), input).await?;
    Ok(Json(Value::Null))
}
pub(super) async fn test_all(State(app): State<Application>, query: RawQuery) -> Result {
    let Json(rows) = metadata_consumers(State(app.clone()), None, query).await?;
    let mut results = vec![];
    for row in rows
        .as_array()
        .ok_or_else(unavailable)?
        .iter()
        .filter(|row| row["enable"] == true)
    {
        let item: Resource = serde_json::from_value(row.clone()).map_err(|_| unavailable())?;
        validate(&app, item.id, item).await?;
        results.push(json!({"id":row["id"],"isValid":true,"validationFailures":[]}));
    }
    Ok(Json(Value::Array(results)))
}
