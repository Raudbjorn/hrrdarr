//! Movie-only collections. Resolve roots against the same writer snapshot used
//! for native changes, including any adoption and search-on-add intents.
use super::*;
use crate::collections::{self as native_collections, Patch};

async fn resource(c: &Connection, id: i64) -> Result<Value> {
    let collection = native_collections::read(c, id, true)
        .await
        .map_err(Failure::native)?;
    let mut rows = c
        .query(
            "SELECT d.tmdb_id FROM movie_collection_members m
      JOIN movie_metadata d ON d.id=m.metadata_id
      WHERE m.collection_id=? AND (EXISTS(SELECT 1 FROM import_list_exclusions e WHERE e.media_type='movies' AND e.external_id=d.tmdb_id)
      OR EXISTS(SELECT 1 FROM movie_import_exclusions e WHERE e.excluded=1 AND e.tmdb_id=d.tmdb_id))",
            [id],
        )
        .await?;
    let mut exclusions = BTreeSet::new();
    while let Some(row) = rows.next().await? {
        exclusions.insert(row.get::<i64>(0)?);
    }
    let mut count = 0;
    let mut movies = vec![];
    for member in collection.movies {
        let existing = member.movie_id.is_some();
        let excluded = member.tmdb_id.is_some_and(|key| exclusions.contains(&key));
        if !existing && !excluded {
            count += 1;
        }
        let mut row = json!({"title":member.title,"isExisting":existing,"isExcluded":excluded,
            "ratings":super::v3_ratings(&member.ratings)});
        if let Some(overview) = &member.overview {
            row["overview"] = json!(overview);
        }
        if let Some(value) = member.tmdb_id {
            row["tmdbId"] = json!(wire_id(value)?);
        }
        if let Some(value) = member.year {
            row["year"] = json!(wire_id(value)?);
        }
        movies.push(row);
    }
    let tags = collection
        .tag_ids
        .into_iter()
        .map(wire_id)
        .collect::<Result<Vec<_>>>()?;
    let availability = collection
        .minimum_availability
        .as_deref()
        .map(|s| if s == "in_cinemas" { "inCinemas" } else { s });
    let mut row = json!({"id":wire_id(id)?,"tmdbId":collection.tmdb_id.map(wire_id).transpose()?,
        "title":collection.title,"overview":collection.overview,"monitored":collection.monitored,
        "rootFolderPath":collection.root_folder_path,"qualityProfileId":collection.quality_profile_id.map(wire_id).transpose()?,
        "searchOnAdd":collection.search_on_add,"minimumAvailability":availability,"movies":movies,"missingMovies":(collection.graph_complete && !collection.refresh_failed).then_some(count),"tags":tags});
    row.as_object_mut()
        .ok_or_else(unavailable)?
        .retain(|_, value| !value.is_null());
    Ok(row)
}
pub(super) async fn read(
    State(app): State<Application>,
    path: Option<Path<String>>,
    raw: RawQuery,
) -> Result {
    let id = detail(path)?;
    let mut q = Selectors::new(raw)?;
    let tmdb = if id.is_none() {
        q.single("tmdbId")?.map(|v| positive(&v)).transpose()?
    } else {
        None
    };
    q.finish()?;
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let mut rows=tx.query("SELECT id FROM movie_collections WHERE (?1 IS NULL OR id=?1) AND (?2 IS NULL OR tmdb_id=?2) ORDER BY title COLLATE NOCASE,id LIMIT 201",libsql::params![id.map(i64::from),tmdb.map(i64::from)]).await?;
    let mut keys = vec![];
    while let Some(row) = rows.next().await? {
        keys.push(row.get::<i64>(0)?);
    }
    drop(rows);
    if keys.len() > MAX_SELECTORS {
        return Err(Failure::new(StatusCode::PAYLOAD_TOO_LARGE));
    }
    let mut output = Output::default();
    for key in keys {
        output.push(resource(&tx, key).await?)?;
    }
    tx.commit().await?;
    output.finish(id)
}

async fn patch(c: &Connection, mut fields: Fields, bulk: bool) -> Result<Patch> {
    let mut mapped = Fields::new();
    for (key, name) in [
        ("monitored", "monitored"),
        ("searchOnAdd", "search_on_add"),
        ("qualityProfileId", "quality_profile_id"),
        ("minimumAvailability", "minimum_availability"),
        ("tags", "tag_ids"),
        ("monitorMovies", "monitor_movies"),
    ] {
        if let Some(mut value) = fields.remove(key) {
            if value.is_null() || (bulk && key == "tags") || (!bulk && key == "monitorMovies") {
                return Err(invalid());
            }
            if key == "minimumAvailability" && value == "inCinemas" {
                value = json!("in_cinemas");
            }
            if key == "qualityProfileId" {
                value = json!(id_field(value)?);
            }
            if key == "tags" {
                value = json!(id_list(value)?);
            }
            mapped.insert(name.into(), value);
        }
    }
    if let Some(value) = fields.remove("rootFolderPath") {
        let path = value.as_str().ok_or_else(invalid)?;
        let root: i64 = c
            .query(
                "SELECT id FROM root_folders WHERE media_type='movies' AND path=?",
                [path],
            )
            .await?
            .next()
            .await?
            .ok_or_else(invalid)?
            .get(0)?;
        mapped.insert("root_folder_id".into(), json!(root));
    }
    if !fields.is_empty() {
        return Err(unsupported(&fields));
    }
    if mapped.is_empty() {
        return Err(invalid());
    }
    serde_json::from_value(Value::Object(mapped)).map_err(Failure::value)
}
pub(super) async fn edit(
    State(app): State<Application>,
    path: Option<Path<String>>,
    raw: RawQuery,
    input: Body,
) -> Result<(StatusCode, Json<Value>)> {
    Selectors::new(raw)?.finish()?;
    let id = detail(path)?;
    let mut fields = body(input)?;
    if fields.is_empty() {
        return Err(invalid());
    }
    let keys = if let Some(id) = id {
        vec![i64::from(id)]
    } else {
        let ids = id_list(fields.remove("collectionIds").ok_or_else(invalid)?)?;
        if ids.is_empty() || ids.iter().collect::<BTreeSet<_>>().len() != ids.len() {
            return Err(invalid());
        }
        ids
    };
    let c = app.db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        if let Some(key) = id {
            let current = resource(&tx, key.into()).await?;
            fields.retain(|k, v| current.get(k) != Some(v));
            if fields.is_empty() {
                return Ok(Json(current));
            }
        }
        let update = patch(&tx, fields, id.is_none()).await?;
        let mut out = Output::default();
        for key in keys {
            native_collections::apply_patch(&tx, key, &update)
                .await
                .map_err(Failure::native)?;
            out.push(resource(&tx, key).await?)?;
        }
        out.finish(id)
    }
    .await;
    match outcome {
        Ok(value) => {
            tx.commit().await?;
            Ok((StatusCode::ACCEPTED, value))
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}
