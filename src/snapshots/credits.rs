//! Import Radarr `Credits` rows into `movie_credits` without contacting external metadata services.
//! Preserves replay idempotency, conflict protection, remote headshot references, and unknown-column
//! reporting. Never applies to Sonarr snapshots.
use super::*;
use crate::metadata::{CreditDetails, CreditImage, CreditKind, MAX_CREDITS};
use std::collections::BTreeSet;

const INVALID: ImportError = ImportError("invalid source movie credits");
const MAX_ID: i64 = 9_007_199_254_740_991;
const MAX_CREDIT_ORDER: i64 = 100_000;
const MAX_CREDIT_IMAGES: usize = 8;
const MAX_IMAGES_JSON_BYTES: usize = 20_000;

const REQUIRED: &[&str] = &[
    "Id",
    "CreditTmdbId",
    "PersonTmdbId",
    "MovieMetadataId",
    "PersonName",
    "Order",
    "Type",
];
const RECOGNIZED: &[&str] = &[
    "Id",
    "CreditTmdbId",
    "PersonTmdbId",
    "MovieMetadataId",
    "PersonName",
    "Images",
    "Department",
    "Job",
    "Character",
    "Order",
    "Type",
];
const COVER_TYPES: [&str; 6] = [
    "poster",
    "banner",
    "fanart",
    "screenshot",
    "headshot",
    "clearlogo",
];

#[derive(Default)]
pub(super) struct CreditsPlan {
    rows: Vec<CreditRecord>,
}

struct CreditRecord {
    source_id: i64,
    movie_metadata_source_id: i64,
    credit_tmdb_id: String,
    person_tmdb_id: i64,
    person_name: String,
    department: Option<String>,
    job: Option<String>,
    character: Option<String>,
    credit_order: i64,
    credit_type: &'static str,
    images_json: String,
}

fn consume(u: &mut Vec<Unsupported>, table: &str, fields: &[&str]) {
    for item in u.iter_mut().filter(|v| v.table == table) {
        item.columns.retain(|c| !fields.contains(&c.as_str()));
    }
    u.retain(|v| !v.columns.is_empty());
}

fn opt_text(row: &Record, key: &str, max: usize) -> Result<Option<String>> {
    match row.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Text(s)) => {
            if s.contains('\0') || s.chars().any(char::is_control) {
                return Err(INVALID);
            }
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if trimmed.len() > max {
                return Err(INVALID);
            }
            Ok(Some(trimmed.to_owned()))
        }
        _ => Err(INVALID),
    }
}

fn credit_kind(row: &Record) -> Result<CreditKind> {
    match row.get("Type") {
        // Radarr CreditType enum: Cast = 0, Crew = 1.
        Some(Value::Integer(0)) => Ok(CreditKind::Cast),
        Some(Value::Integer(1)) => Ok(CreditKind::Crew),
        Some(Value::Text(s)) if s.eq_ignore_ascii_case("cast") => Ok(CreditKind::Cast),
        Some(Value::Text(s)) if s.eq_ignore_ascii_case("crew") => Ok(CreditKind::Crew),
        _ => Err(INVALID),
    }
}

fn parse_images(row: &Record, u: &mut Vec<Unsupported>) -> Result<Vec<CreditImage>> {
    let raw = match row.get("Images") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Text(s)) if s.trim().is_empty() => return Ok(Vec::new()),
        Some(Value::Text(s)) if s.len() <= 65536 && !s.contains('\0') => s,
        _ => return Err(INVALID),
    };
    let parsed: serde_json::Value = serde_json::from_str(raw).map_err(|_| INVALID)?;
    let array = parsed.as_array().ok_or(INVALID)?;
    if array.len() > 32 {
        return Err(INVALID);
    }
    let mut out = Vec::new();
    for entry in array {
        let obj = entry.as_object().ok_or(INVALID)?;
        if obj
            .keys()
            .any(|k| !matches!(k.as_str(), "coverType" | "remoteUrl" | "url"))
        {
            profiles::issue(u, "Credits", "Images: unknown fields retained privately");
        }
        let cover_type = match obj.get("coverType") {
            Some(serde_json::Value::String(s)) => {
                let lower = s.to_ascii_lowercase();
                if COVER_TYPES.contains(&lower.as_str()) {
                    lower
                } else {
                    profiles::issue(
                        u,
                        "Credits",
                        "Images: unsupported cover type retained privately",
                    );
                    continue;
                }
            }
            // Radarr MediaCoverTypes: 1=Poster, 2=Banner, 3=Fanart, 4=Screenshot, 5=Headshot, 6=Clearlogo.
            Some(serde_json::Value::Number(n)) => match n.as_u64() {
                Some(1) => "poster".to_owned(),
                Some(2) => "banner".to_owned(),
                Some(3) => "fanart".to_owned(),
                Some(4) => "screenshot".to_owned(),
                Some(5) => "headshot".to_owned(),
                Some(6) => "clearlogo".to_owned(),
                _ => {
                    profiles::issue(
                        u,
                        "Credits",
                        "Images: unsupported cover type retained privately",
                    );
                    continue;
                }
            },
            _ => return Err(INVALID),
        };
        let remote = obj
            .get("remoteUrl")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                obj.get("url")
                    .and_then(|v| v.as_str())
                    .filter(|s| s.starts_with("https://"))
            });
        let Some(url) = remote else {
            profiles::issue(
                u,
                "Credits",
                "Images: local-only cover reference retained privately",
            );
            continue;
        };
        if out.len() >= MAX_CREDIT_IMAGES {
            profiles::issue(
                u,
                "Credits",
                "Images: excess cover references retained privately",
            );
            break;
        }
        out.push(CreditImage {
            cover_type,
            url: url.to_owned(),
        });
    }
    Ok(out)
}

pub(super) fn read(
    source: &Source,
    app: Application,
    u: &mut Vec<Unsupported>,
) -> Result<CreditsPlan> {
    if !matches!(app, Application::Radarr) {
        return Ok(CreditsPlan::default());
    }
    let Some(table) = source.tables.get("Credits") else {
        return Ok(CreditsPlan::default());
    };
    if REQUIRED
        .iter()
        .any(|col| !table.columns.iter().any(|actual| actual == col))
    {
        return Err(INVALID);
    }
    let meta_table = if source.version == 242 {
        source.tables.get("MovieMetadata")
    } else {
        source.tables.get("Movies")
    }
    .ok_or(INVALID)?;
    let mut known_metadata = BTreeSet::new();
    for row in &meta_table.rows {
        known_metadata.insert(positive(row, "Id")?);
    }
    consume(u, "Credits", RECOGNIZED);
    let mut seen_ids = BTreeSet::new();
    let mut by_metadata: BTreeMap<i64, Vec<(i64, CreditDetails)>> = BTreeMap::new();
    for row in &table.rows {
        let source_id = positive(row, "Id")?;
        if source_id > MAX_ID || !seen_ids.insert(source_id) {
            return Err(INVALID);
        }
        let movie_metadata_source_id = positive(row, "MovieMetadataId")?;
        if movie_metadata_source_id > MAX_ID || !known_metadata.contains(&movie_metadata_source_id)
        {
            return Err(ImportError(
                "source credit references missing movie metadata",
            ));
        }
        let credit_tmdb_id = text(row, "CreditTmdbId")?.trim().to_owned();
        let person_tmdb_id = positive(row, "PersonTmdbId")?;
        if person_tmdb_id > i64::from(i32::MAX) {
            return Err(INVALID);
        }
        let person_name = text(row, "PersonName")?.trim().to_owned();
        let order = integer(row, "Order")?;
        if !(0..=MAX_CREDIT_ORDER).contains(&order) {
            return Err(INVALID);
        }
        let kind = credit_kind(row)?;
        let department = opt_text(row, "Department", 256)?;
        let job = opt_text(row, "Job", 256)?;
        let character = opt_text(row, "Character", 1024)?;
        let images = parse_images(row, u)?;
        by_metadata
            .entry(movie_metadata_source_id)
            .or_default()
            .push((
                source_id,
                CreditDetails {
                    credit_tmdb_id,
                    person_tmdb_id,
                    person_name,
                    department,
                    job,
                    character,
                    order,
                    kind,
                    images,
                },
            ));
    }
    let mut rows = Vec::new();
    for (movie_metadata_source_id, entries) in by_metadata {
        let (source_ids, details): (Vec<_>, Vec<_>) = entries.into_iter().unzip();
        let validated = crate::metadata::validate_credits(details).map_err(|_| INVALID)?;
        for (source_id, credit) in source_ids.into_iter().zip(validated) {
            let images_json = serde_json::to_string(&credit.images).map_err(|_| INVALID)?;
            if images_json.len() > MAX_IMAGES_JSON_BYTES {
                return Err(INVALID);
            }
            rows.push(CreditRecord {
                source_id,
                movie_metadata_source_id,
                credit_tmdb_id: credit.credit_tmdb_id,
                person_tmdb_id: credit.person_tmdb_id,
                person_name: credit.person_name,
                department: credit.department,
                job: credit.job,
                character: credit.character,
                credit_order: credit.order,
                credit_type: credit.kind.as_str(),
                images_json,
            });
        }
    }
    Ok(CreditsPlan { rows })
}

pub(super) async fn write(c: &Connection, plan: &CreditsPlan, report: &mut Report) -> Result<()> {
    if plan.rows.is_empty() {
        return Ok(());
    }
    let schema = c
        .query(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='movie_credits'),
                    EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='retired_resource_ids')",
            (),
        )
        .await?
        .next()
        .await?
        .ok_or(ImportError("snapshot destination schema unavailable"))?;
    if schema.get::<i64>(0)? == 0 {
        return Ok(());
    }
    let has_resource_ids = schema.get::<i64>(1)? != 0;
    let app = report.application.name();
    let mut metadata_map = BTreeMap::new();
    let mut rows = c
        .query(
            "SELECT source_id,destination_id FROM snapshot_mappings WHERE application=? AND fingerprint=? AND destination_table='movie_metadata'",
            params![app, report.fingerprint.as_str()],
        )
        .await?;
    while let Some(r) = rows.next().await? {
        metadata_map.insert(r.get::<i64>(0)?, r.get::<i64>(1)?);
    }
    drop(rows);
    for credit in &plan.rows {
        let Some(&metadata_id) = metadata_map.get(&credit.movie_metadata_source_id) else {
            report.conflicts += 1;
            continue;
        };
        let prior = c
            .query(
                "SELECT destination_id FROM snapshot_mappings WHERE application=? AND fingerprint=? AND destination_table='movie_credits' AND source_id=?",
                params![app, report.fingerprint.as_str(), credit.source_id],
            )
            .await?
            .next()
            .await?
            .map(|r| r.get::<i64>(0))
            .transpose()?;
        let existing = c
            .query(
                "SELECT id,person_tmdb_id,person_name,department,job,character,credit_order,credit_type,images_json FROM movie_credits WHERE metadata_id=? AND credit_tmdb_id=?",
                params![metadata_id, credit.credit_tmdb_id.clone()],
            )
            .await?
            .next()
            .await?;
        let id = match existing {
            Some(row) => {
                let existing_id: i64 = row.get(0)?;
                let same = row.get::<i64>(1)? == credit.person_tmdb_id
                    && row.get::<String>(2)? == credit.person_name
                    && row.get::<Option<String>>(3)? == credit.department
                    && row.get::<Option<String>>(4)? == credit.job
                    && row.get::<Option<String>>(5)? == credit.character
                    && row.get::<i64>(6)? == credit.credit_order
                    && row.get::<String>(7)? == credit.credit_type
                    && row.get::<String>(8)? == credit.images_json;
                if same && prior.is_none_or(|p| p == existing_id) {
                    report.duplicates += 1;
                    existing_id
                } else {
                    report.conflicts += 1;
                    continue;
                }
            }
            None if prior.is_none() => {
                let current_count: i64 = c
                    .query(
                        "SELECT count(*) FROM movie_credits WHERE metadata_id=?",
                        [metadata_id],
                    )
                    .await?
                    .next()
                    .await?
                    .ok_or(INVALID)?
                    .get(0)?;
                if current_count as usize >= MAX_CREDITS {
                    report.conflicts += 1;
                    continue;
                }
                let cols = "metadata_id,credit_tmdb_id,person_tmdb_id,person_name,department,job,character,credit_order,credit_type,images_json";
                let placeholders = "?,?,?,?,?,?,?,?,?,?";
                let sql = if has_resource_ids {
                    crate::db::resource_ids::insert_sql("movie_credits", cols, placeholders)
                } else {
                    format!("INSERT INTO movie_credits({cols}) VALUES({placeholders})")
                };
                c.execute(
                    &sql,
                    params![
                        metadata_id,
                        credit.credit_tmdb_id.clone(),
                        credit.person_tmdb_id,
                        credit.person_name.clone(),
                        credit.department.clone(),
                        credit.job.clone(),
                        credit.character.clone(),
                        credit.credit_order,
                        credit.credit_type,
                        credit.images_json.clone()
                    ],
                )
                .await?;
                report.mapped += 1;
                c.last_insert_rowid()
            }
            None => {
                report.conflicts += 1;
                continue;
            }
        };
        c.execute(
            "INSERT INTO snapshot_mappings(application,fingerprint,destination_table,source_id,destination_id) VALUES(?,?,'movie_credits',?,?) ON CONFLICT DO NOTHING",
            params![app, report.fingerprint.as_str(), credit.source_id, id],
        )
        .await?;
    }
    Ok(())
}
