//! Provider option lookups. Only typed actions have authority to choose
//! a remote route. Values are projected from bounded native HTTP responses.
use super::{
    checks::{Service, service},
    edits::*,
    *,
};
use lists::providers::{
    arr::{PeerField, choices},
    get_json,
};
use notify::transport::basic_auth;

fn upstream() -> Failure {
    Failure::new(StatusCode::BAD_GATEWAY)
}
fn label<'a>(v: &'a Value, key: &str) -> Result<&'a str> {
    v.as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 512
                && !s.chars().any(char::is_control)
                && !s.contains(key)
                && !s.contains("://")
        })
        .ok_or_else(upstream)
}
fn options(mut rows: Vec<Value>) -> Json<Value> {
    rows.sort_by_cached_key(|r| r["name"].as_str().unwrap_or_default().to_lowercase());
    Json(json!({"options":rows}))
}
pub(super) async fn importlist(
    State(app): State<Application>,
    Path(action): Path<String>,
    dispatcher: Service,
    query: RawQuery,
    input: Input,
) -> Result {
    no_parameters(query)?;
    let mut input = body(input)?;
    let expected = if app.is_tv() {
        "SonarrImport"
    } else {
        "RadarrImport"
    };
    if input.implementation != expected {
        return Err(invalid());
    }
    let field = match action.as_str() {
        "getProfiles" => PeerField::Profiles,
        "getLanguageProfiles" if app.is_tv() => PeerField::LanguageProfiles,
        "getTags" => PeerField::Tags,
        "getRootFolders" => PeerField::Roots,
        _ => return Err(invalid()),
    };
    let d = service(&app, dispatcher)?;
    let store = lists::store::Store {
        db: app.db.clone(),
        key: d.store.key.clone(),
    };
    let old = if let Some(id) = input.id.filter(|id| *id > 0) {
        Some(list::owned(&app, &store, id).await?)
    } else {
        None
    };
    input
        .name
        .get_or_insert_with(|| "Option lookup".to_string());
    let draft = list::draft(&app, input, old.as_ref()).await?;
    let runtime = store
        .draft_runtime(&draft, old.map(|l| l.id))
        .await
        .map_err(Failure::native)?;
    let rows = choices(&d.transport, &runtime, field)
        .await
        .map_err(|_| upstream())?;
    Ok(Json(json!({"options":rows})))
}

pub(super) async fn notification(
    State(app): State<Application>,
    Path(action): Path<String>,
    dispatcher: Service,
    query: RawQuery,
    input: Input,
) -> Result {
    no_parameters(query)?;
    let mut input = body(input)?;
    if input.implementation != "PushBullet"
        || action != "getDevices"
        || input.id.unwrap_or_default() != 0
    {
        return Err(invalid());
    }
    if input
        .fields
        .iter()
        .all(|f| f.name != "apiKey" || f.value.is_null() || f.value.as_str() == Some(""))
    {
        return Ok(Json(json!({"devices":[]})));
    }
    let d = service(&app, dispatcher)?;
    input
        .name
        .get_or_insert_with(|| "Device lookup".to_string());
    input.options.entry("onGrab".into()).or_insert(json!(false));
    let draft = notification::draft(&app, input, None)?;
    let validated =
        notify::store::validate(&draft, &Default::default()).map_err(Failure::native)?;
    let key = validated
        .secret_changes
        .get("api_key")
        .and_then(Option::as_deref)
        .ok_or_else(invalid)?;
    let auth = basic_auth(key, "");
    let data = get_json(
        &d.transport,
        "https://api.pushbullet.com/v2/devices".into(),
        &[("authorization", &auth)],
    )
    .await
    .map_err(|_| upstream())?;
    let mut result = vec![];
    for item in data["devices"]
        .as_array()
        .filter(|v| v.len() <= 1000)
        .ok_or_else(upstream)?
    {
        if item["nickname"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty())
        {
            continue;
        }
        let name = label(&item["nickname"], key)?;
        let id = label(&item["iden"], key)?;
        if name.contains(&auth) || id.contains(&auth) {
            return Err(upstream());
        }
        result.push(json!({"id":id,"name":name}));
    }
    Ok(options(result))
}
