//! V3 full-resource writes use the native validators and immediate transactions.
//! The captured revision protects against concurrent writes during preparation.
use super::*;
use crate::qualities;
use axum::extract::{
    Query,
    rejection::{JsonRejection, QueryRejection},
};
use serde::Deserialize;

type Body<T> = std::result::Result<Json<T>, JsonRejection>;
const MAX_WIRE_ID: i64 = i32::MAX as i64;
fn invalid() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST)
}
fn native(error: impl IntoResponse) -> Failure {
    Failure::native(error)
}
fn path_id(path: Option<Path<String>>, payload: Option<i32>) -> Result<Option<i64>> {
    let id = path.map(|Path(raw)| parse_id(&raw)).transpose()?;
    if id.is_some_and(|v| v <= 0) || payload.is_some_and(|v| v != id.unwrap_or(0)) {
        return Err(invalid());
    }
    Ok(id.map(i64::from))
}
fn status(created: bool) -> StatusCode {
    if created {
        StatusCode::CREATED
    } else {
        StatusCode::ACCEPTED
    }
}
fn tags(ids: Vec<i32>) -> Vec<i64> {
    ids.into_iter().map(i64::from).collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::v3) struct Delay {
    id: Option<i32>,
    order: Option<i32>,
    tags: Vec<i32>,
    enable_usenet: bool,
    enable_torrent: bool,
    preferred_protocol: delay::Protocol,
    usenet_delay: u32,
    torrent_delay: u32,
    bypass_if_highest_quality: bool,
    bypass_if_above_custom_format_score: bool,
    minimum_custom_format_score: i32,
}
pub(in crate::v3) async fn save_delay(
    State(app): State<Application>,
    path: Option<Path<String>>,
    body: Body<Delay>,
) -> Result<(StatusCode, Json<Value>)> {
    let Json(input) = body.map_err(Failure::json)?;
    let id = path_id(path, input.id)?;
    let before = delay::catalog(&*app.db.connect().await?, app.domain)
        .await
        .map_err(native)?;
    if let Some(id) = id {
        let current = before
            .profiles
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(missing)?;
        let order = if current.is_global {
            i32::MAX
        } else {
            wire_id(current.position)?
        };
        if input.order.is_some_and(|v| v != order) {
            return Err(Failure::conflict(
                "The delay profile order cannot be changed here; reorder profiles in hrrdarr",
            ));
        }
    }
    let profile = delay::Input {
        tag_ids: tags(input.tags),
        settings: delay::FullSettings {
            torrent_delay_minutes: input.torrent_delay,
            usenet_delay_minutes: input.usenet_delay,
            enable_torrent: input.enable_torrent,
            enable_usenet: input.enable_usenet,
            preferred_protocol: input.preferred_protocol,
            bypass_if_highest_quality: input.bypass_if_highest_quality,
            bypass_if_above_custom_format_score: input.bypass_if_above_custom_format_score,
            minimum_custom_format_score: input.minimum_custom_format_score,
        },
    };
    let Json(after) = delay::save_bounded(
        app.db,
        app.domain,
        id,
        delay::Write {
            revision: before.revision,
            profile,
        },
        MAX_WIRE_ID,
    )
    .await
    .map_err(native)?;
    let selected = id
        .or_else(|| {
            after
                .profiles
                .iter()
                .find(|p| before.profiles.iter().all(|old| old.id != p.id))
                .map(|p| p.id)
        })
        .ok_or_else(|| {
            Failure::conflict("The delay profiles changed while saving; reload and try again")
        })?;
    Ok((
        status(id.is_none()),
        delay_output(after, Some(wire_id(selected)?))?,
    ))
}
pub(in crate::v3) async fn delete_delay(
    State(app): State<Application>,
    Path(raw): Path<String>,
) -> Result<StatusCode> {
    let id = parse_id(&raw)?;
    let before = delay::catalog(&*app.db.connect().await?, app.domain)
        .await
        .map_err(native)?;
    let _ = delay::delete_revision(app.db, app.domain, id.into(), before.revision)
        .await
        .map_err(native)?;
    Ok(StatusCode::OK)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::v3) struct Placement {
    after: Option<i32>,
}
pub(in crate::v3) async fn reorder(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: std::result::Result<Query<Placement>, QueryRejection>,
) -> Result {
    let id = i64::from(parse_id(&raw)?);
    let after = query.map_err(Failure::query)?.0.after;
    let before = delay::catalog(&*app.db.connect().await?, app.domain)
        .await
        .map_err(native)?;
    let mut ids = Vec::new();
    for profile in before.profiles {
        wire_id(profile.id)?;
        tag_ids(profile.tag_ids)?;
        if !profile.is_global {
            ids.push(profile.id)
        }
    }
    let pos = ids.iter().position(|v| *v == id).ok_or_else(missing)?;
    ids.remove(pos);
    let index = match after {
        None => 0,
        Some(other) => {
            ids.iter()
                .position(|v| *v == i64::from(other))
                .ok_or_else(invalid)?
                + 1
        }
    };
    ids.insert(index, id);
    let Json(catalog) = delay::reorder_revision(
        app.db,
        app.domain,
        delay::Reorder {
            revision: before.revision,
            ids,
        },
    )
    .await
    .map_err(native)?;
    delay_output(catalog, None)
}

/// Older clients still send these terms as one comma-separated string.
#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "expected an array of terms or a comma-separated string"
)]
enum Terms {
    List(Vec<String>),
    Joined(String),
}
impl From<Terms> for Vec<String> {
    fn from(terms: Terms) -> Self {
        match terms {
            Terms::List(list) => list,
            Terms::Joined(text) => text
                .split(',')
                .map(str::trim)
                .filter(|term| !term.is_empty())
                .map(str::to_owned)
                .collect(),
        }
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::v3) struct Release {
    id: Option<i32>,
    name: Option<String>,
    enabled: bool,
    required: Terms,
    ignored: Terms,
    tags: Vec<i32>,
    indexer_id: Option<i32>,
    excluded_tags: Option<Vec<i32>>,
    air_date_restriction: Option<bool>,
    air_date_grace_period: Option<i32>,
    allow_season_pack_without_all_episodes_aired: Option<bool>,
}
impl Release {
    async fn convert(self, app: &Application) -> Result<release::Definition> {
        use crate::providers::administration::ProviderKind;
        let mut indexers = Vec::new();
        if let Some(id) = self.indexer_id.filter(|id| *id != 0) {
            let item = transport::reference(app, ProviderKind::Indexer, id)
                .await
                .map_err(|err| match err {
                    f if f.is(StatusCode::NOT_FOUND) => invalid(),
                    other => other,
                })?;
            indexers.push(release::IndexerReference::Provider { id: item.id });
        }
        let policy = if app.is_tv() {
            Some(release::TvPolicy {
                excluded_tag_ids: tags(self.excluded_tags.unwrap_or_default()),
                air_date_restriction: self.air_date_restriction.unwrap_or_default(),
                grace_days: self.air_date_grace_period.unwrap_or_default(),
                allow_unaired_pack: self
                    .allow_season_pack_without_all_episodes_aired
                    .unwrap_or_default(),
            })
        } else {
            if self.excluded_tags.is_some()
                || self.air_date_restriction.is_some()
                || self.air_date_grace_period.is_some()
                || self.allow_season_pack_without_all_episodes_aired.is_some()
            {
                return Err(invalid());
            }
            None
        };
        Ok(release::Definition {
            name: self.name,
            enabled: self.enabled,
            required: self.required.into(),
            ignored: self.ignored.into(),
            tag_ids: tags(self.tags),
            indexers,
            tv: policy,
        })
    }
}
pub(in crate::v3) async fn save_release(
    State(app): State<Application>,
    path: Option<Path<String>>,
    body: Body<Release>,
) -> Result<(StatusCode, Json<Value>)> {
    let Json(input) = body.map_err(Failure::json)?;
    let id = path_id(path, input.id)?;
    let value = input.convert(&app).await?;
    let before = release::catalog(&*app.db.connect().await?, app.domain)
        .await
        .map_err(native)?;
    if let Some(id) = id {
        let current = before
            .profiles
            .iter()
            .find(|p| p.id() == id)
            .ok_or_else(missing)?;
        // Never turn a restricted or unresolved source profile into an unrestricted rule.
        let bound = current.definition().indexers;
        if !bound.is_empty() && bound != value.indexers {
            return Err(Failure::conflict(
                "This release profile is limited to other indexers; change its indexers in hrrdarr",
            ));
        }
    }
    let Json(after) = release::save_bounded(
        app.db.clone(),
        app.domain,
        id,
        before.revision,
        Some(value),
        MAX_WIRE_ID,
    )
    .await
    .map_err(native)?;
    let selected = id
        .or_else(|| {
            after
                .profiles
                .iter()
                .find(|p| before.profiles.iter().all(|old| old.id() != p.id()))
                .map(release::Profile::id)
        })
        .ok_or_else(|| {
            Failure::conflict("The release profiles changed while saving; reload and try again")
        })?;
    Ok((
        status(id.is_none()),
        release_output(&app, after, Some(wire_id(selected)?)).await?,
    ))
}
pub(in crate::v3) async fn delete_release(
    State(app): State<Application>,
    Path(raw): Path<String>,
) -> Result<StatusCode> {
    let id = parse_id(&raw)?;
    let before = release::catalog(&*app.db.connect().await?, app.domain)
        .await
        .map_err(native)?;
    let _ = release::save_bounded(
        app.db,
        app.domain,
        Some(id.into()),
        before.revision,
        None,
        MAX_WIRE_ID,
    )
    .await
    .map_err(native)?;
    Ok(StatusCode::OK)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::v3) struct DefinitionEdit {
    id: i32,
    title: String,
    quality: Option<Value>,
    weight: Option<i64>,
    #[serde(deserialize_with = "nullable_size")]
    min_size: Option<f64>,
    #[serde(deserialize_with = "nullable_size")]
    max_size: Option<f64>,
    #[serde(deserialize_with = "nullable_size")]
    preferred_size: Option<f64>,
}
// Require explicit null for clearing a size. Missing fields must not wipe limits.
fn nullable_size<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<f64>, D::Error> {
    Option::<f64>::deserialize(d)
}
impl DefinitionEdit {
    fn convert(self, current: &[qualities::Definition]) -> Result<qualities::Update> {
        let id = i64::from(self.id);
        let original = current.iter().find(|d| d.id == id).ok_or_else(missing)?;
        if self
            .quality
            .as_ref()
            .is_some_and(|v| v != &json!(original.quality))
            || self.weight.is_some_and(|v| v != original.weight)
        {
            return Err(invalid());
        }
        Ok(qualities::Update {
            revision: original.revision.clone(),
            id,
            title: self.title,
            min_size: self.min_size,
            max_size: self.max_size,
            preferred_size: self.preferred_size,
        })
    }
}
async fn edit_sizes(
    app: &Application,
    edits: Vec<DefinitionEdit>,
) -> Result<Vec<qualities::Definition>> {
    let current = qualities::fetch(&*app.db.connect().await?, app.media(), false)
        .await
        .map_err(native)?;
    let updates = edits
        .into_iter()
        .map(|item| item.convert(&current))
        .collect::<Result<Vec<_>>>()?;
    qualities::edit(&app.db, app.media(), updates)
        .await
        .map_err(native)
}
pub(in crate::v3) async fn sizes(
    State(app): State<Application>,
    body: Body<Vec<DefinitionEdit>>,
) -> Result<(StatusCode, Json<Value>)> {
    let edits = body.map_err(Failure::json)?.0;
    let saved = edit_sizes(&app, edits).await?;
    let status = if app.is_tv() {
        StatusCode::ACCEPTED
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        Json(Value::Array(
            saved
                .into_iter()
                .map(catalog::definition)
                .collect::<Result<Vec<_>>>()?,
        )),
    ))
}
pub(in crate::v3) async fn size(
    State(app): State<Application>,
    Path(raw): Path<String>,
    body: Body<DefinitionEdit>,
) -> Result<(StatusCode, Json<Value>)> {
    let edit = body.map_err(Failure::json)?.0;
    let id = parse_id(&raw)?;
    if id != edit.id {
        return Err(invalid());
    }
    let saved = edit_sizes(&app, vec![edit])
        .await?
        .into_iter()
        .find(|d| d.id == i64::from(id))
        .ok_or_else(missing)?;
    Ok((StatusCode::ACCEPTED, Json(catalog::definition(saved)?)))
}
