//! Native, domain-scoped custom formats and bounded evaluation.
mod matching;
use crate::{
    api::MediaDomain,
    db::{
        Database,
        custom_formats::{Specification, decode_specifications},
    },
    qualities::{Error, Result, invalid},
};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, State, rejection::JsonRejection},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, put},
};
use libsql::{Connection, params};
pub use matching::Score;
pub(crate) use matching::*;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
pub const MAX_FORMATS: usize = 1024;
const MAX_CATALOG_BYTES: usize = 16_777_216;
#[derive(Clone, Debug, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "CustomFormatInput")]
pub struct Input {
    pub name: String,
    pub include_when_renaming: bool,
    pub specifications: Vec<Specification>,
}
#[derive(Deserialize, ts_rs::TS)]
#[ts(rename = "CustomFormatUpdate")]
pub(crate) struct Update {
    revision: String,
    #[serde(flatten)]
    input: Input,
}
#[derive(Clone, Debug, Serialize, ts_rs::TS)]
#[ts(rename = "CustomFormat")]
pub struct Format {
    pub revision: String,
    pub id: i64,
    pub media_type: MediaDomain,
    #[serde(flatten)]
    pub definition: Input,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(rename = "CustomFormatBulkInput")]
pub struct Bulk {
    pub ids: Vec<i64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub include_when_renaming: Option<bool>,
}
/// A refused pattern names its condition, so its message is built per request.
#[derive(Debug)]
pub(crate) enum SaveError {
    Other(Error),
    Pattern { code: &'static str, message: String },
}
impl SaveError {
    pub(crate) fn status(&self) -> StatusCode {
        match self {
            Self::Other(error) => error.0,
            Self::Pattern { .. } => StatusCode::BAD_REQUEST,
        }
    }
}
impl From<Error> for SaveError {
    fn from(error: Error) -> Self {
        Self::Other(error)
    }
}
impl From<libsql::Error> for SaveError {
    fn from(error: libsql::Error) -> Self {
        Self::Other(error.into())
    }
}
impl IntoResponse for SaveError {
    fn into_response(self) -> Response {
        let status = self.status();
        match self {
            Self::Other(error) => error.into_response(),
            Self::Pattern { code, message } => (
                status,
                Json(serde_json::json!({"error": {"code": code, "message": message}})),
            )
                .into_response(),
        }
    }
}
type SaveResult<T> = std::result::Result<T, SaveError>;
fn missing() -> Error {
    Error(
        StatusCode::NOT_FOUND,
        "custom_format_not_found",
        "Custom format does not exist in this media domain",
    )
}
fn domain(media: &str) -> Result<MediaDomain> {
    MediaDomain::parse(media).map_err(invalid)
}
fn id(raw: &str) -> Result<i64> {
    raw.parse()
        .ok()
        .filter(|v| (1..=9_007_199_254_740_991i64).contains(v))
        .ok_or_else(|| invalid("Invalid custom format id"))
}
pub fn router(db: Arc<Database>) -> Router {
    let mut router = Router::new();
    for media in ["tv", "movies"] {
        let prefix = format!("/api/v1/{media}/custom-formats");
        router = router.merge(
            Router::new()
                .route(&format!("/api/v1/{media}/languages"), get(languages))
                .route(
                    &format!("/api/v1/{media}/indexer-flags"),
                    get(indexer_flags),
                )
                .route(&prefix, get(list).post(create))
                .route(&format!("{prefix}/schema"), get(schema))
                .route(
                    &format!("{prefix}/bulk"),
                    put(bulk_update).delete(bulk_delete),
                )
                .route(
                    &format!("{prefix}/{{id}}"),
                    get(read).put(replace).delete(delete),
                )
                .layer(Extension(media.to_owned()))
                .layer(DefaultBodyLimit::max(2_097_152))
                .with_state(db.clone()),
        );
    }
    router
}
pub(crate) async fn catalog(c: &Connection, media: MediaDomain) -> Result<Vec<Format>> {
    let mut rows=c.query("SELECT id,name,include_when_renaming,specification_version,specifications_json FROM custom_formats WHERE media_type=? ORDER BY id LIMIT 129",[crate::search::domain(media)]).await?;
    let mut result = Vec::new();
    let mut bytes = 0;
    while let Some(row) = rows.next().await? {
        let json: String = row.get(4)?;
        bytes += json.len();
        if result.len() == MAX_FORMATS || bytes > MAX_CATALOG_BYTES {
            return Err(invalid("Custom format catalog exceeds evaluation limits"));
        }
        let specs = decode_specifications(media, row.get(3)?, &json).map_err(invalid)?;
        let mut format = Format {
            revision: String::new(),
            id: row.get(0)?,
            media_type: media,
            definition: Input {
                name: row.get(1)?,
                include_when_renaming: row.get::<i64>(2)? == 1,
                specifications: specs,
            },
        };
        format.revision = crate::qualities::settings_revision(&format)?;
        result.push(format);
    }
    Ok(result)
}
async fn list(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<String>,
) -> Result<Json<Vec<Format>>> {
    let c = db.connect().await?;
    Ok(Json(catalog(&c, domain(&media)?).await?))
}
async fn read(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<String>,
    Path(raw): Path<String>,
) -> Result<Json<Format>> {
    let id = id(&raw)?;
    let c = db.connect().await?;
    Ok(Json(
        catalog(&c, domain(&media)?)
            .await?
            .into_iter()
            .find(|f| f.id == id)
            .ok_or_else(missing)?,
    ))
}
pub(crate) async fn validate(media: MediaDomain, input: &Input) -> SaveResult<String> {
    if input.name.trim().is_empty()
        || input.name.chars().count() > 100
        || input.name.chars().any(char::is_control)
    {
        return Err(invalid("Invalid custom format name").into());
    }
    let json = serde_json::to_string(&input.specifications)
        .map_err(|_| invalid("Invalid custom format specifications"))?;
    let specs = decode_specifications(media, 1, &json).map_err(invalid)?;
    let refused = compile_specs(specs).await.map_err(|code| {
        Error(
            StatusCode::SERVICE_UNAVAILABLE,
            code,
            "Custom format validation is temporarily unavailable",
        )
    })?;
    if let Some((index, code)) = refused {
        let reason = if code == "custom_format_regex_unsupported_dialect" {
            "uses unsupported .NET regular expression syntax"
        } else if code == "custom_format_regex_complexity" {
            "is too complex or uses recursion, which is not supported"
        } else {
            "is not a valid regular expression"
        };
        return Err(SaveError::Pattern {
            code,
            message: format!(
                "Condition {} \"{}\": the pattern {reason}",
                index + 1,
                input.specifications[index].name
            ),
        });
    }
    Ok(json)
}
pub(crate) async fn save_bounded(
    db: &Database,
    media: MediaDomain,
    id: Option<i64>,
    input: Input,
    maximum_id: i64,
    expected: Option<&str>,
) -> SaveResult<Format> {
    let json = validate(media, &input).await?;
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = persist_validated(&tx, media, id, input, json, expected).await;
    match outcome {
        Ok(v) if v.id > maximum_id => {
            tx.rollback().await?;
            Err(Error(
                StatusCode::CONFLICT,
                "custom_format_id_exhausted",
                "Custom format identity exceeds the client range",
            )
            .into())
        }
        Ok(v) => {
            tx.commit().await?;
            Ok(v)
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e.into())
        }
    }
}
/// Caller validates/compiles before acquiring its write transaction.
pub(crate) async fn persist_validated(
    conn: &Connection,
    media: MediaDomain,
    id: Option<i64>,
    input: Input,
    json: String,
    expected: Option<&str>,
) -> Result<Format> {
    let existing = catalog(conn, media).await?;
    if let Some(id) = id {
        let current = existing.iter().find(|f| f.id == id).ok_or_else(missing)?;
        if let Some(expected) = expected {
            crate::qualities::check_settings_revision(&current.revision, expected)?;
        }
    }
    if existing
        .iter()
        .any(|f| Some(f.id) != id && f.definition.name == input.name)
    {
        return Err(Error(
            StatusCode::BAD_REQUEST,
            "custom_format_name_conflict",
            "Name already exists",
        ));
    }
    let bytes: usize = existing
        .iter()
        .filter(|f| Some(f.id) != id)
        .map(|f| {
            serde_json::to_string(&f.definition.specifications)
                .map(|s| s.len())
                .unwrap_or(MAX_CATALOG_BYTES)
        })
        .sum();
    if (id.is_none() && existing.len() >= MAX_FORMATS) || bytes + json.len() > MAX_CATALOG_BYTES {
        return Err(invalid("Custom format catalog exceeds evaluation limits"));
    }
    let id = if let Some(id) = id {
        conn.execute("UPDATE custom_formats SET name=?,include_when_renaming=?,specifications_json=? WHERE id=? AND media_type=?",params![input.name.clone(),i64::from(input.include_when_renaming),json,id,crate::search::domain(media)]).await?;
        id
    } else {
        let previous = crate::db::resource_ids::high_water(conn, "custom_formats").await?;
        let id = previous
            .checked_add(1)
            .filter(|id| *id <= 9_007_199_254_740_991)
            .ok_or(Error(
                StatusCode::CONFLICT,
                "custom_format_id_exhausted",
                "No safe custom format identity remains",
            ))?;
        conn.execute("INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specifications_json)VALUES(?,?,?,?,?)",params![id,crate::search::domain(media),input.name.clone(),i64::from(input.include_when_renaming),json]).await?;
        id
    };
    let mut format = Format {
        revision: String::new(),
        id,
        media_type: media,
        definition: input,
    };
    format.revision = crate::qualities::settings_revision(&format)?;
    Ok(format)
}

async fn create(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<String>,
    input: std::result::Result<Json<Input>, JsonRejection>,
) -> SaveResult<(StatusCode, Json<Format>)> {
    let Json(input) = input.map_err(|_| invalid("Invalid custom format input"))?;
    Ok((
        StatusCode::CREATED,
        Json(save_bounded(&db, domain(&media)?, None, input, i64::MAX, None).await?),
    ))
}
async fn replace(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<String>,
    Path(raw): Path<String>,
    input: std::result::Result<Json<Update>, JsonRejection>,
) -> SaveResult<Json<Format>> {
    let Json(input) = input.map_err(|_| invalid("Invalid custom format input"))?;
    Ok(Json(
        save_bounded(
            &db,
            domain(&media)?,
            Some(id(&raw)?),
            input.input,
            i64::MAX,
            Some(&input.revision),
        )
        .await?,
    ))
}
pub(crate) async fn mutate(
    db: &Database,
    media: MediaDomain,
    input: Bulk,
    delete: bool,
) -> Result<Vec<Format>> {
    if input.ids.is_empty()
        || input.ids.len() > MAX_FORMATS
        || input
            .ids
            .iter()
            .any(|v| !(1..=9_007_199_254_740_991i64).contains(v))
        || input
            .ids
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != input.ids.len()
    {
        return Err(invalid(
            "Provide distinct positive format ids within the catalog limit",
        ));
    }
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let mut all = catalog(&tx, media).await?;
        if input.ids.iter().any(|id| !all.iter().any(|f| f.id == *id)) {
            return Err(missing());
        }
        for id in &input.ids {
            if delete {
                tx.execute("DELETE FROM custom_formats WHERE id=?", [*id])
                    .await?;
            } else if let Some(value) = input.include_when_renaming {
                tx.execute(
                    "UPDATE custom_formats SET include_when_renaming=? WHERE id=?",
                    params![i64::from(value), *id],
                )
                .await?;
            }
        }
        // Every catalog definition is an implicit profile item, including omitted zero scores.
        // Reset only when this domain's entire catalog was deleted, in the same transaction.
        if delete && all.len() == input.ids.len() {
            tx.execute(
                "UPDATE quality_profile_policies SET min_format_score=0,cutoff_format_score=0,min_upgrade_format_score=1 WHERE profile_id IN (SELECT id FROM quality_profiles WHERE media_type=?)",
                [crate::search::domain(media)],
            )
            .await?;
        }
        all.retain(|f| input.ids.contains(&f.id));
        if let Some(value) = input.include_when_renaming {
            for f in &mut all {
                f.definition.include_when_renaming = value;
                f.revision.clear();
                f.revision=crate::qualities::settings_revision(f)?;
            }
        }
        Ok(all)
    }
    .await;
    match outcome {
        Ok(v) => {
            tx.commit().await?;
            Ok(v)
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}
async fn bulk_update(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<String>,
    input: std::result::Result<Json<Bulk>, JsonRejection>,
) -> Result<Json<Vec<Format>>> {
    let Json(input) = input.map_err(|_| invalid("Invalid bulk input"))?;
    Ok(Json(mutate(&db, domain(&media)?, input, false).await?))
}
async fn bulk_delete(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<String>,
    input: std::result::Result<Json<Bulk>, JsonRejection>,
) -> Result<StatusCode> {
    let Json(input) = input.map_err(|_| invalid("Invalid bulk input"))?;
    mutate(&db, domain(&media)?, input, true).await?;
    Ok(StatusCode::NO_CONTENT)
}
async fn delete(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<String>,
    Path(raw): Path<String>,
) -> Result<StatusCode> {
    mutate(
        &db,
        domain(&media)?,
        Bulk {
            ids: vec![id(&raw)?],
            include_when_renaming: None,
        },
        true,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
#[derive(Serialize, ts_rs::TS)]
#[ts(rename = "CustomFormatChoice")]
pub struct Choice {
    pub value: i32,
    pub label: String,
}
#[derive(Serialize, ts_rs::TS)]
#[ts(rename = "CustomFormatPreset")]
pub struct Preset {
    pub label: String,
    pub specification: Specification,
}
#[derive(Serialize, ts_rs::TS)]
#[ts(rename = "CustomFormatSchema")]
pub struct Schema {
    pub version: i32,
    pub media_type: MediaDomain,
    pub conditions: Vec<crate::db::custom_formats::Condition>,
    pub presets: std::collections::BTreeMap<String, Vec<Preset>>,
    pub choices: std::collections::BTreeMap<String, Vec<Choice>>,
    pub max_formats: usize,
    pub max_specifications: usize,
    pub regex: String,
}
async fn languages(Extension(media): Extension<String>) -> Result<Json<Vec<Choice>>> {
    Ok(Json(choices_from_pairs(
        crate::languages::language_choices(domain(&media)?),
    )))
}

async fn indexer_flags(Extension(media): Extension<String>) -> Json<Vec<Choice>> {
    Json(flag_choices(media == "movies"))
}

fn choices_from_pairs(pairs: Vec<(i32, &str)>) -> Vec<Choice> {
    pairs
        .into_iter()
        .map(|(value, label)| Choice {
            value,
            label: label.into(),
        })
        .collect()
}

fn flag_choices(movies: bool) -> Vec<Choice> {
    let mut flags = vec![(1, "Freeleech"), (2, "Halfleech"), (4, "Double upload")];
    if movies {
        flags.extend([
            (8, "PTP Golden"),
            (16, "PTP Approved"),
            (32, "Internal"),
            (64, "AHD Internal (legacy)"),
            (128, "Scene"),
            (256, "75% download counted"),
            (512, "25% download counted"),
            (1024, "AHD user release (legacy)"),
            (2048, "Nuked"),
        ]);
    } else {
        flags.extend([
            (8, "Internal"),
            (16, "Scene"),
            (32, "75% download counted"),
            (64, "25% download counted"),
            (128, "Nuked"),
            (256, "Subtitles"),
        ]);
    }
    choices_from_pairs(flags)
}

pub(crate) async fn schema(
    State(db): State<Arc<Database>>,
    Extension(media): Extension<String>,
) -> Result<Json<Schema>> {
    use crate::db::custom_formats::Condition as C;
    let movies = media == "movies";
    let domain = if movies {
        MediaDomain::Movies
    } else {
        MediaDomain::Tv
    };
    let mut conditions = vec![
        C::ReleaseTitle {
            pattern: ".+".into(),
        },
        C::ReleaseGroup {
            pattern: ".+".into(),
        },
        C::Language {
            value: 1,
            except_language: false,
        },
        C::Size {
            min_gib: 0.0,
            max_gib: 1.0,
        },
        C::Source { value: 0 },
        C::Resolution { value: 0 },
        C::IndexerFlag { value: 1 },
    ];
    if movies {
        conditions.extend([
            C::Edition {
                pattern: ".+".into(),
            },
            C::Year {
                min: 1900,
                max: 2100,
            },
            C::QualityModifier { value: 0 },
        ]);
    } else {
        conditions.push(C::ReleaseType { value: 0 });
    }
    let mut choices = std::collections::BTreeMap::new();
    choices.insert(
        "language".into(),
        choices_from_pairs(crate::languages::language_choices(domain)),
    );
    let source = if movies {
        vec![
            "Unknown",
            "CAM",
            "Telesync",
            "Telecine",
            "Workprint",
            "DVD",
            "TV",
            "WEB-DL",
            "WEBRip",
            "Bluray",
        ]
    } else {
        vec![
            "Unknown",
            "Television",
            "Television raw",
            "WEB-DL",
            "WEBRip",
            "DVD",
            "Bluray",
            "Bluray raw",
        ]
    };
    choices.insert(
        "source".into(),
        choices_from_pairs(
            source
                .into_iter()
                .enumerate()
                .map(|(i, n)| (i as i32, n))
                .collect(),
        ),
    );
    choices.insert(
        "resolution".into(),
        choices_from_pairs(vec![
            (0, "Unknown"),
            (360, "360p"),
            (480, "480p"),
            (540, "540p"),
            (576, "576p"),
            (720, "720p"),
            (1080, "1080p"),
            (2160, "2160p"),
        ]),
    );
    if movies {
        choices.insert(
            "quality_modifier".into(),
            choices_from_pairs(vec![
                (0, "None"),
                (1, "Regional"),
                (2, "Screener"),
                (3, "Raw HD"),
                (4, "Bluray disk"),
                (5, "Remux"),
            ]),
        );
    } else {
        choices.insert(
            "release_type".into(),
            choices_from_pairs(vec![
                (0, "Unknown"),
                (1, "Single episode"),
                (2, "Multiple episodes"),
                (3, "Season pack"),
            ]),
        );
    }
    choices.insert("indexer_flag".into(), flag_choices(movies));
    let mut presets = built_in_presets();
    for format in catalog(&*db.connect().await?, domain).await? {
        for specification in format.definition.specifications {
            presets
                .entry(condition_kind(&specification.condition).into())
                .or_default()
                .push(Preset {
                    label: format!("{}: {}", format.definition.name, specification.name),
                    specification,
                });
        }
    }
    Ok(Json(Schema{version:1,media_type:domain,conditions,presets,choices,max_formats:MAX_FORMATS,max_specifications:crate::db::custom_formats::MAX_SPECIFICATIONS,regex:"fancy-regex 0.19.2; case insensitive; bounded AST/backtracking; unsupported syntax rejected".into()}))
}

pub(crate) fn condition_kind(condition: &crate::db::custom_formats::Condition) -> &'static str {
    use crate::db::custom_formats::Condition as C;
    match condition {
        C::ReleaseTitle { .. } => "release_title",
        C::ReleaseGroup { .. } => "release_group",
        C::Edition { .. } => "edition",
        C::Language { .. } => "language",
        C::Size { .. } => "size",
        C::Source { .. } => "source",
        C::Resolution { .. } => "resolution",
        C::QualityModifier { .. } => "quality_modifier",
        C::IndexerFlag { .. } => "indexer_flag",
        C::ReleaseType { .. } => "release_type",
        C::Year { .. } => "year",
    }
}

// Independently authored token patterns. Presets are editable starting points, not parser rules.
fn built_in_presets() -> std::collections::BTreeMap<String, Vec<Preset>> {
    // Codec and subtitle presets intentionally search substrings; the word preset does not.
    let definitions = [
        ("x264", r"h264|x264|h[.]264|x[.]264"),
        ("x265", r"hevc|h265|x265|h[.]265|x[.]265"),
        ("Simple Hardcoded Subs", r"sub"),
        ("Hardcoded Subs", r"(?:\w+sub(?:s)?|hc|subbed)(?!\w)"),
        (
            "Surround Sound",
            r"atmos|truehd|dts.?hd|dts.?es|dts.?x(?=$|\d)|(?:ddp|dd[+]|eac3).?[56789]",
        ),
        ("Preferred Words", r"(?<!\w)(?:framestor|sparks)(?!\w)"),
    ];
    [(
        "release_title".into(),
        definitions
            .into_iter()
            .map(|(name, pattern)| Preset {
                label: name.into(),
                specification: Specification {
                    name: name.into(),
                    negate: false,
                    required: false,
                    condition: crate::db::custom_formats::Condition::ReleaseTitle {
                        pattern: pattern.into(),
                    },
                },
            })
            .collect(),
    )]
    .into()
}
