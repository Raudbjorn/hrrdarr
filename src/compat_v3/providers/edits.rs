use super::*;
use axum::extract::rejection::JsonRejection;
use serde::Deserialize;

pub(super) fn invalid() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST)
}
#[derive(Deserialize)]
pub(super) struct Field {
    pub name: String,
    #[serde(default)]
    pub value: Value,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Resource {
    pub id: Option<i32>,
    pub name: Option<String>,
    pub implementation: String,
    pub config_contract: Option<String>,
    #[serde(rename = "implementationName")]
    _display: Option<String>,
    #[serde(default, rename = "infoLink")]
    _info_link: Option<serde::de::IgnoredAny>,
    #[serde(default, rename = "link")]
    _link: Option<serde::de::IgnoredAny>,
    #[serde(default, rename = "message")]
    _message: Option<serde::de::IgnoredAny>,
    #[serde(default, rename = "presets")]
    _presets: Option<serde::de::IgnoredAny>,
    #[serde(default, rename = "testCommand")]
    _test_command: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    pub tags: Vec<i64>,
    #[serde(default)]
    pub fields: Vec<Field>,
    #[serde(flatten)]
    pub options: BTreeMap<String, Value>,
}
pub(super) type Input = std::result::Result<Json<Resource>, JsonRejection>;
pub(super) fn body(input: Input) -> Result<Resource> {
    let Json(item) = input.map_err(Failure::json)?;
    let mut seen = std::collections::BTreeSet::new();
    if item.fields.len() > 128 || item.fields.iter().any(|f| !seen.insert(&f.name)) {
        return Err(invalid());
    }
    Ok(item)
}
pub(super) fn selected(path: Option<Path<String>>, body: &Resource) -> Result<Option<i32>> {
    if let Some(Path(raw)) = path {
        let id = parse_id(&raw)?;
        if id <= 0 || body.id.is_some_and(|n| n != id) {
            return Err(invalid());
        }
        Ok(Some(id))
    } else if body.id.unwrap_or_default() != 0 {
        Err(invalid())
    } else {
        Ok(None)
    }
}
pub(super) async fn hash(app: &Application, id: i32) -> Result<String> {
    Ok(app.db.connect().await?.query("SELECT identity_hash FROM v3_wire_ids WHERE id=? AND media_type=? AND resource='provider'",params![id,app.media()]).await?.next().await?.ok_or_else(missing)?.get(0)?)
}

pub(super) type Client = Option<axum::Extension<native::RefreshClient>>;
pub(super) fn key(app: &Application, client: Client) -> Result<Option<Arc<native::CredentialKey>>> {
    let axum::Extension(client) = client.ok_or_else(unavailable)?;
    if !client.matches_database(&app.db) {
        return Err(unavailable());
    }
    Ok(client.credential_key())
}

pub(super) fn camel(name: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for c in name.chars() {
        if c == '_' {
            upper = true;
            continue;
        }
        out.push(if upper { c.to_ascii_uppercase() } else { c });
        upper = false;
    }
    out
}
pub(super) fn secret(v: Value) -> Result<Option<String>> {
    if v.is_null() {
        return Ok(None);
    }
    let s = v
        .as_str()
        .filter(|s| !s.is_empty() && *s != "********")
        .ok_or_else(invalid)?;
    Ok(Some(s.to_owned()))
}
pub(super) fn is_masked(v: &Value) -> bool {
    v.as_str() == Some("********")
}
pub(super) async fn item_id(app: &Application, family: &str, id: Uuid) -> Result<i32> {
    let ids = ids::resolve(app, ids::Resource::Provider, &[ids::digest(&(family, id))?]).await?;
    ids.first().copied().ok_or_else(unavailable)
}
