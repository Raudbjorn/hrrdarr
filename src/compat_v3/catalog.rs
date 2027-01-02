use super::*;
use crate::{
    languages::language_choices,
    qualities::{self, Definition},
};
use axum::{
    extract::{Path, State},
    http::{
        HeaderMap, HeaderValue,
        header::{ETAG, IF_MATCH},
    },
};

pub(super) fn entity_etag(
    app: &Application,
    kind: &str,
    id: i32,
    version: &str,
) -> Result<HeaderValue> {
    format!(r#""{}""#, ids::digest(&(app.media(), kind, id, version))?)
        .parse()
        .map_err(|_| Failure::new(StatusCode::SERVICE_UNAVAILABLE))
}

pub(super) fn etag_header(
    app: &Application,
    kind: &str,
    id: i32,
    version: &str,
) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    headers.insert(ETAG, entity_etag(app, kind, id, version)?);
    Ok(headers)
}

pub(super) fn reject_if_match_on_create(headers: &HeaderMap) -> Result<()> {
    if headers.contains_key(IF_MATCH) {
        return Err(Failure::new(StatusCode::PRECONDITION_FAILED));
    }
    Ok(())
}

pub(super) fn check_if_match(headers: &HeaderMap, expected: &HeaderValue) -> Result<()> {
    let mut values = headers.get_all(IF_MATCH).iter();
    if let Some(value) = values.next()
        && (values.next().is_some() || (value != "*" && value != expected))
    {
        return Err(Failure::new(StatusCode::PRECONDITION_FAILED));
    }
    Ok(())
}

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
pub(super) async fn tag(
    State(app): State<Application>,
    Path(raw): Path<String>,
) -> Result<(HeaderMap, Json<Value>)> {
    let id = parse_id(&raw)?;
    let tag = read_tags(&app)
        .await?
        .into_iter()
        .find(|tag| tag.id == i64::from(id))
        .ok_or_else(missing)?;
    let mut headers = HeaderMap::new();
    headers.insert(ETAG, entity_etag(&app, "tag", id, &tag.label)?);
    Ok((headers, Json(tag_item(tag)?)))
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
    headers: HeaderMap,
    body: Input<TagInput>,
) -> Result<(StatusCode, HeaderMap, Json<Value>)> {
    reject_if_match_on_create(&headers)?;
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
    let mut out_headers = HeaderMap::new();
    out_headers.insert(ETAG, entity_etag(&app, "tag", id, &label)?);
    Ok((
        StatusCode::CREATED,
        out_headers,
        Json(json!({"id":id,"label":label})),
    ))
}
pub(super) async fn update_tag(
    State(app): State<Application>,
    Path(raw): Path<String>,
    headers: HeaderMap,
    body: Input<TagInput>,
) -> Result<(StatusCode, HeaderMap, Json<Value>)> {
    let id = positive(&raw)?;
    let body = input(body)?;
    if body.id.is_some_and(|key| key != id) {
        return Err(invalid());
    }
    let new_label = crate::tags::label(&body.label).map_err(|_| invalid())?;
    let c = app.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let current_label: String = tx
        .query(
            "SELECT label FROM tags WHERE id=? AND media_type=?",
            libsql::params![i64::from(id), app.media()],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?
        .get(0)?;
    let expected = entity_etag(&app, "tag", id, &current_label)?;
    check_if_match(&headers, &expected)?;
    if new_label != current_label {
        if tx
            .query(
                "SELECT 1 FROM tags WHERE media_type=? AND label=? AND id<>?",
                libsql::params![app.media(), new_label.as_str(), i64::from(id)],
            )
            .await?
            .next()
            .await?
            .is_some()
        {
            return Err(Failure::because(
                StatusCode::CONFLICT,
                "tag_conflict",
                "Tag label already exists",
                Some("label"),
            ));
        }
        tx.execute(
            "UPDATE tags SET label=? WHERE id=? AND media_type=?",
            libsql::params![new_label.as_str(), i64::from(id), app.media()],
        )
        .await?;
    }
    tx.commit().await?;
    let mut out_headers = HeaderMap::new();
    out_headers.insert(ETAG, entity_etag(&app, "tag", id, &new_label)?);
    Ok((
        StatusCode::ACCEPTED,
        out_headers,
        Json(json!({"id":id,"label":new_label})),
    ))
}
pub(super) async fn delete_tag(
    State(app): State<Application>,
    Path(raw): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode> {
    let id = positive(&raw)?;
    if headers.contains_key(IF_MATCH) {
        let c = app.db.connect().await?;
        let current_label: String = c
            .query(
                "SELECT label FROM tags WHERE id=? AND media_type=?",
                libsql::params![i64::from(id), app.media()],
            )
            .await?
            .next()
            .await?
            .ok_or_else(missing)?
            .get(0)?;
        let expected = entity_etag(&app, "tag", id, &current_label)?;
        check_if_match(&headers, &expected)?;
    }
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
    #[serde(default)]
    revision: Option<String>,
    name: String,
    items: Vec<Node>,
    upgrade_allowed: bool,
    cutoff: i32,
    #[serde(default)]
    min_format_score: Option<i32>,
    #[serde(default)]
    cutoff_format_score: Option<i32>,
    #[serde(default)]
    min_upgrade_format_score: Option<i32>,
    #[serde(default)]
    format_items: Option<Vec<Score>>,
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
    items: Option<Vec<Node>>,
    min_size: Option<f64>,
    max_size: Option<f64>,
    preferred_size: Option<f64>,
}
impl Node {
    fn leaf(self, tv: bool) -> Result<profiles::Leaf> {
        if !self.items.unwrap_or_default().is_empty()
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
                    .unwrap_or_default()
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
            min_format_score: self.min_format_score.unwrap_or(0),
            cutoff_format_score: self.cutoff_format_score.unwrap_or(0),
            min_upgrade_format_score: self.min_upgrade_format_score.unwrap_or(1),
            language_id: self.language.map(|language| language.id),
            format_items: self
                .format_items
                .unwrap_or_default()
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

fn preserve_native_sizes(old_items: &[profiles::ProfileItem], new_items: &mut [profiles::Item]) {
    let mut saved = std::collections::BTreeMap::new();
    for item in old_items {
        match item {
            profiles::ProfileItem::Quality(leaf) => {
                saved.insert(
                    leaf.quality_id,
                    (leaf.min_size, leaf.max_size, leaf.preferred_size),
                );
            }
            profiles::ProfileItem::Group { items, .. } => {
                for leaf in items {
                    saved.insert(
                        leaf.quality_id,
                        (leaf.min_size, leaf.max_size, leaf.preferred_size),
                    );
                }
            }
        }
    }
    let apply = |leaf: &mut profiles::Leaf| {
        if let Some(&(min_size, max_size, preferred_size)) = saved.get(&leaf.quality_id) {
            leaf.min_size = min_size;
            leaf.max_size = max_size;
            leaf.preferred_size = preferred_size;
        }
    };
    for item in new_items {
        match item {
            profiles::Item::Quality(leaf) => apply(leaf),
            profiles::Item::Group { items, .. } => {
                for leaf in items {
                    apply(leaf);
                }
            }
        }
    }
}

pub(super) async fn save_profile(
    State(app): State<Application>,
    path: Option<Path<String>>,
    raw: RawQuery,
    headers: HeaderMap,
    body: Input<ProfileInput>,
) -> Result<(StatusCode, HeaderMap, Json<Value>)> {
    no_parameters(raw)?;
    let id = path.map(|Path(raw)| positive(&raw)).transpose()?;
    if id.is_none() {
        reject_if_match_on_create(&headers)?;
    }
    let request = input(body)?;
    if request.id.is_some_and(|value| value != id.unwrap_or(0)) {
        return Err(invalid());
    }
    let supplied_revision = request.revision.clone();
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
        let expected = entity_etag(&app, "qualityprofile", wire_id(old.id)?, &old.revision)?;
        check_if_match(&headers, &expected)?;
        if supplied_revision
            .as_deref()
            .is_some_and(|rev| rev != old.revision)
        {
            return Err(Failure::conflict(
                "The quality profile changed since it was read; reload it and try again",
            ));
        }
        profile.revision = Some(old.revision);
        // The movie wire model cannot carry per-quality size limits. Preserve
        // untouched native size limits by quality_id instead of rejecting PUT.
        if !app.is_tv() {
            preserve_native_sizes(&old.items, &mut profile.items);
        }
    }
    let stored = profiles::persist_on_connection(&tx, app.media(), id.map(i64::from), profile)
        .await
        .map_err(Failure::native)?;
    let stored_wire = wire_id(stored.id)?;
    let response = library::profile::project_profiles(&tx, &app, Some(stored_wire), false).await?;
    tx.commit().await?;
    let mut out_headers = HeaderMap::new();
    out_headers.insert(
        ETAG,
        entity_etag(&app, "qualityprofile", stored_wire, &stored.revision)?,
    );
    Ok((
        if id.is_some() {
            StatusCode::ACCEPTED
        } else {
            StatusCode::CREATED
        },
        out_headers,
        response,
    ))
}

pub(super) async fn delete_profile(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: RawQuery,
    headers: HeaderMap,
) -> Result<StatusCode> {
    no_parameters(query)?;
    let id = positive(&raw)?;
    let expected_revision = if headers.contains_key(IF_MATCH) {
        let c = app.db.connect().await?;
        let old = profiles::fetch(&c, app.media(), id.into())
            .await
            .map_err(Failure::native)?;
        let expected = entity_etag(&app, "qualityprofile", id, &old.revision)?;
        check_if_match(&headers, &expected)?;
        Some(old.revision)
    } else {
        None
    };
    profiles::delete_profile(&app.db, app.media(), &raw, expected_revision.as_deref())
        .await
        .map_err(Failure::native)?;
    Ok(StatusCode::OK)
}
