use super::*;
use crate::{
    languages::language_choices,
    qualities::{self, Definition},
};
use axum::extract::{Path, State};

pub(super) fn language_item((id, name): (i32, &str)) -> Value {
    json!({"id":id,"name":name,"nameLower":name.to_lowercase()})
}
pub(super) async fn languages(State(app): State<Application>) -> Json<Value> {
    let mut choices = language_choices(app.domain);
    choices.sort_by_key(|&(id, name)| (id > 0, name));
    Json(Value::Array(
        choices.into_iter().map(language_item).collect(),
    ))
}
pub(super) async fn language(State(app): State<Application>, Path(raw): Path<String>) -> Result {
    let id = parse_id(&raw)?;
    let item = language_choices(app.domain)
        .into_iter()
        .find(|(key, _)| *key == id)
        .ok_or_else(missing)?;
    Ok(Json(language_item(item)))
}

async fn read_tags(app: &Application) -> Result<Vec<crate::tags::Tag>> {
    crate::tags::catalog(&*app.db.connect().await?, app.domain)
        .await
        .map_err(Failure::native)
}
fn tag_item(t: crate::tags::Tag) -> Result<Value> {
    Ok(json!({"id":wire_id(t.id)?,"label":t.label}))
}
pub(super) async fn tags(State(app): State<Application>) -> Result {
    let rows = read_tags(&app)
        .await?
        .into_iter()
        .map(tag_item)
        .collect::<Result<Vec<_>>>()?;
    Ok(Json(Value::Array(rows)))
}
pub(super) async fn tag(State(app): State<Application>, Path(raw): Path<String>) -> Result {
    let id = i64::from(parse_id(&raw)?);
    let tag = read_tags(&app)
        .await?
        .into_iter()
        .find(|tag| tag.id == id)
        .ok_or_else(missing)?;
    Ok(Json(tag_item(tag)?))
}

async fn definitions(app: &Application) -> Result<Vec<Definition>> {
    qualities::fetch(&*app.db.connect().await?, app.media(), false)
        .await
        .map_err(Failure::native)
}
pub(super) fn definition(d: Definition) -> Result<Value> {
    Ok(
        json!({"id":wire_id(d.id)?,"quality":d.quality,"title":d.title,"weight":d.weight,
        "minSize":d.min_size,"maxSize":d.max_size,"preferredSize":d.preferred_size}),
    )
}
pub(super) async fn qualities(State(app): State<Application>) -> Result {
    let rows = definitions(&app)
        .await?
        .into_iter()
        .map(definition)
        .collect::<Result<Vec<_>>>()?;
    Ok(Json(Value::Array(rows)))
}
pub(super) async fn quality(State(app): State<Application>, Path(raw): Path<String>) -> Result {
    let id = i64::from(parse_id(&raw)?);
    let item = definitions(&app)
        .await?
        .into_iter()
        .find(|d| d.id == id)
        .ok_or_else(missing)?;
    Ok(Json(definition(item)?))
}
pub(super) async fn limits(State(app): State<Application>) -> Result {
    let max = qualities::domain(app.media()).map_err(Failure::native)? as i64;
    Ok(Json(json!({"min":0,"max":max})))
}

fn invalid() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST)
}
fn positive(raw: &str) -> Result<i32> {
    let id = parse_id(raw)?;
    if id < 1 {
        return Err(invalid());
    }
    Ok(id)
}

type Input<T> = std::result::Result<Json<T>, axum::extract::rejection::JsonRejection>;
fn input<T>(value: Input<T>) -> Result<T> {
    value.map(|Json(body)| body).map_err(Failure::json)
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TagInput {
    id: Option<i32>,
    label: String,
}

pub(super) async fn create_tag(
    State(app): State<Application>,
    body: Input<TagInput>,
) -> Result<(StatusCode, Json<Value>)> {
    let body = input(body)?;
    if body.id.unwrap_or(0) != 0 {
        return Err(invalid());
    }
    let label = crate::tags::label(&body.label).map_err(|_| invalid())?;
    let c = app.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    // Check the public identifier before committing. Native IDs can exceed i32.
    let id = wire_id(
        crate::tags::insert(&tx, app.domain, &label)
            .await
            .map_err(Failure::native)?,
    )?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(json!({"id":id,"label":label}))))
}
pub(super) async fn update_tag(
    State(app): State<Application>,
    Path(raw): Path<String>,
    body: Input<TagInput>,
) -> Result<(StatusCode, Json<Value>)> {
    let id = positive(&raw)?;
    let body = input(body)?;
    if body.id.is_some_and(|key| key != id) {
        return Err(invalid());
    }
    let domain = axum::Extension(app.media().to_owned());
    let Json(tag) = crate::tags::rename(
        State(app.db),
        domain,
        Path(raw),
        Ok(Json(crate::tags::Input { label: body.label })),
    )
    .await
    .map_err(Failure::native)?;
    Ok((StatusCode::ACCEPTED, Json(tag_item(tag)?)))
}
pub(super) async fn delete_tag(
    State(app): State<Application>,
    Path(raw): Path<String>,
) -> Result<StatusCode> {
    positive(&raw)?;
    let domain = axum::Extension(app.media().to_owned());
    crate::tags::delete(State(app.db), domain, Path(raw))
        .await
        .map_err(Failure::native)?;
    Ok(StatusCode::OK)
}

use crate::quality_profiles as profiles;
use axum::extract::RawQuery;

pub(super) fn no_parameters(RawQuery(raw): RawQuery) -> Result<()> {
    if raw.is_some_and(|query| !query.is_empty()) {
        return Err(invalid());
    }
    Ok(())
}

pub(super) async fn profile_schema(State(app): State<Application>, raw: RawQuery) -> Result {
    no_parameters(raw)?;
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let projected = library::profile::project_profiles(&tx, &app, None, true).await?;
    tx.commit().await?;
    Ok(projected)
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ProfileInput {
    id: Option<i32>,
    name: String,
    items: Vec<Node>,
    upgrade_allowed: bool,
    cutoff: i32,
    min_format_score: i32,
    cutoff_format_score: i32,
    min_upgrade_format_score: i32,
    format_items: Vec<Score>,
    language: Option<Identity>,
}

// Quality and language descriptions are display data. The native catalog
// determines their meaning within the application selected by the mount.
#[derive(serde::Deserialize)]
struct Identity {
    id: i32,
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Node {
    id: Option<i32>,
    name: Option<String>,
    allowed: bool,
    quality: Option<Identity>,
    #[serde(default)]
    items: Vec<Node>,
    min_size: Option<f64>,
    max_size: Option<f64>,
    preferred_size: Option<f64>,
}
impl Node {
    fn leaf(self, tv: bool) -> Result<profiles::Leaf> {
        if !self.items.is_empty()
            || self.id.unwrap_or_default() != 0
            || self.name.is_some()
            || (!tv
                && (self.min_size.is_some()
                    || self.max_size.is_some()
                    || self.preferred_size.is_some()))
        {
            return Err(invalid());
        }
        Ok(profiles::Leaf {
            quality_id: i64::from(self.quality.ok_or_else(invalid)?.id),
            allowed: self.allowed,
            min_size: self.min_size,
            max_size: self.max_size,
            preferred_size: self.preferred_size,
        })
    }
}
#[derive(serde::Deserialize)]
struct Score {
    format: i32,
    score: i32,
}

impl ProfileInput {
    fn native(self, tv: bool) -> Result<profiles::ProfileInput> {
        let mut items = Vec::new();
        let mut groups = std::collections::BTreeMap::new();
        let mut qualities = std::collections::BTreeSet::new();
        for node in self.items {
            if node.quality.is_some() {
                let leaf = node.leaf(tv)?;
                qualities.insert(leaf.quality_id);
                items.push(profiles::Item::Quality(leaf));
            } else {
                let id = node.id.ok_or_else(invalid)?;
                if id <= 0
                    || groups.insert(id, items.len()).is_some()
                    || node.min_size.is_some()
                    || node.max_size.is_some()
                    || node.preferred_size.is_some()
                {
                    return Err(invalid());
                }
                let children = node
                    .items
                    .into_iter()
                    .map(|child| child.leaf(tv))
                    .collect::<Result<Vec<_>>>()?;
                qualities.extend(children.iter().map(|child| child.quality_id));
                items.push(profiles::Item::Group {
                    name: node.name.ok_or_else(invalid)?,
                    allowed: node.allowed,
                    items: children,
                });
            }
        }
        if groups.keys().any(|id| qualities.contains(&i64::from(*id))) {
            return Err(invalid());
        }
        let cutoff = match groups.get(&self.cutoff) {
            Some(&position) => profiles::Cutoff::Group { position },
            None => profiles::Cutoff::Quality {
                quality_id: self.cutoff.into(),
            },
        };
        let policy = profiles::Policy {
            cutoff,
            upgrade_allowed: self.upgrade_allowed,
            min_format_score: self.min_format_score,
            cutoff_format_score: self.cutoff_format_score,
            min_upgrade_format_score: self.min_upgrade_format_score,
            language_id: self.language.map(|language| language.id),
            format_items: self
                .format_items
                .into_iter()
                .map(|item| crate::db::custom_formats::FormatScore {
                    format_id: item.format.into(),
                    score: item.score,
                })
                .collect(),
        };
        Ok(profiles::ProfileInput {
            revision: None,
            name: self.name,
            items,
            policy: Some(policy),
        })
    }
}

pub(super) async fn save_profile(
    State(app): State<Application>,
    path: Option<Path<String>>,
    raw: RawQuery,
    body: Input<ProfileInput>,
) -> Result<(StatusCode, Json<Value>)> {
    no_parameters(raw)?;
    let id = path.map(|Path(raw)| positive(&raw)).transpose()?;
    let request = input(body)?;
    if request.id.is_some_and(|value| value != id.unwrap_or(0)) {
        return Err(invalid());
    }
    let c = app.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    // Resolve ownership before applying domain-specific size and language rules.
    let old = match id {
        Some(key) => Some(
            profiles::fetch(&tx, app.media(), key.into())
                .await
                .map_err(Failure::native)?,
        ),
        None => None,
    };
    let mut profile = request.native(app.is_tv())?;
    if let Some(old) = old {
        profile.revision = Some(old.revision);
        // The movie wire model cannot round-trip native per-profile size limits.
        // A V3 replacement must not silently erase such a profile's hidden data.
        if !app.is_tv() && tx.query("SELECT 1 FROM quality_profile_items WHERE profile_id=? AND (min_size IS NOT NULL OR max_size IS NOT NULL OR preferred_size IS NOT NULL) LIMIT 1",[old.id]).await?.next().await?.is_some(){
            return Err(Failure::conflict("This profile has per-quality size limits that V3 cannot show; edit it in hrrdarr"))
        }
        // Require the complete format list, so a stale client cannot silently
        // reset a score added since its read.
        if let Some(policy) = old.policy {
            let supplied = profile.policy.as_ref().ok_or_else(invalid)?;
            if policy.format_items.iter().any(|item| {
                !supplied
                    .format_items
                    .iter()
                    .any(|score| score.format_id == item.format_id)
            }) {
                return Err(Failure::conflict(
                    "The profile does not score every custom format; reload it and try again",
                ));
            }
        }
    }
    let stored = profiles::persist_on_connection(&tx, app.media(), id.map(i64::from), profile)
        .await
        .map_err(Failure::native)?;
    let response =
        library::profile::project_profiles(&tx, &app, Some(wire_id(stored.id)?), false).await?;
    tx.commit().await?;
    Ok((
        if id.is_some() {
            StatusCode::ACCEPTED
        } else {
            StatusCode::CREATED
        },
        response,
    ))
}

pub(super) async fn delete_profile(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: RawQuery,
) -> Result<StatusCode> {
    no_parameters(query)?;
    positive(&raw)?;
    profiles::delete_profile(&app.db, app.media(), &raw, None)
        .await
        .map_err(Failure::native)?;
    Ok(StatusCode::OK)
}
