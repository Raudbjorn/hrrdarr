//! Movie-only collections. Resolve roots against the same writer snapshot used
//! for native changes, including any adoption and search-on-add intents.
use super::*;
use crate::collections::{self as native_collections, Patch};
use axum::http::HeaderMap;

use crate::metadata::LookupFacts;
use crate::naming::{plan::TitleFolders, render::ItemNamingFacts};

fn collection_revision(value: &Value) -> Result<String> {
    let bytes = serde_json::to_vec(value).map_err(|_| unavailable())?;
    Ok(crate::api::sha256_hex(&bytes))
}

async fn resource(
    app: &Application,
    c: &Connection,
    id: i64,
    folders: &TitleFolders,
) -> Result<Value> {
    let collection = native_collections::read(c, id, true)
        .await
        .map_err(Failure::native)?;
    let mut rows = c
        .query(
            "SELECT d.id,d.runtime,d.genres_json,d.status,d.imdb_id
             FROM movie_collection_members m JOIN movie_metadata d ON d.id=m.metadata_id
             WHERE m.collection_id=?",
            [id],
        )
        .await?;
    let mut facts = BTreeMap::new();
    while let Some(row) = rows.next().await? {
        let genres: Vec<String> = row
            .get::<Option<String>>(2)?
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        facts.insert(
            row.get::<i64>(0)?,
            LookupFacts {
                runtime: row.get::<Option<i64>>(1)?,
                status: row.get::<Option<String>>(3)?,
                genres,
                imdb_id: row.get::<Option<String>>(4)?,
                ..LookupFacts::default()
            },
        );
    }
    let mut covers = c
        .query(
            "SELECT NULL,domain,owner_id,cover_type,remote_url FROM artwork_sources
         WHERE domain='collection' AND owner_id=?1
         UNION ALL
         SELECT d.id,a.domain,a.owner_id,a.cover_type,a.remote_url
         FROM movie_collection_members m JOIN movie_metadata d ON d.id=m.metadata_id
         JOIN artwork_sources a ON a.domain='movie' AND a.owner_id=d.tmdb_id
         WHERE m.collection_id=?2 ORDER BY 1,4",
            libsql::params![collection.tmdb_id, id],
        )
        .await?;
    let mut images = BTreeMap::<Option<i64>, Vec<Value>>::new();
    while let Some(row) = covers.next().await? {
        let cover = row.get::<String>(3)?;
        let url = format!(
            "{}/MediaCover/{}/{}/{}",
            app.prefix(),
            row.get::<String>(1)?,
            row.get::<i64>(2)?,
            cover
        );
        let mut image = json!({"coverType":cover,"url":url});
        if let Some(remote) = crate::artwork::raster_source(&row.get::<String>(4)?) {
            image["remoteUrl"] = json!(remote);
        }
        images.entry(row.get(0)?).or_default().push(image);
    }
    let mut count = 0;
    let mut movies = vec![];
    for member in collection.movies {
        let existing = member.movie_id.is_some();
        let excluded = member.exclusion.is_some();
        let data = facts.remove(&member.metadata_id).ok_or_else(unavailable)?;
        let status = data.status.clone().or(member.release_status);
        let status = match status.as_deref() {
            Some("in_cinemas") => "inCinemas",
            Some(status) => status,
            None => "unknown",
        };
        let folder = folders
            .name(
                c,
                &member.title,
                ItemNamingFacts {
                    year: member.year,
                    tmdb_id: member.tmdb_id,
                    tvdb_id: None,
                    imdb_id: data.imdb_id.clone(),
                },
            )
            .await
            .unwrap_or_default();
        if !existing && !excluded {
            count += 1;
        }
        let forms = titles::forms(MediaDomain::Movies, &member.title, member.tmdb_id);
        let mut row = json!({"title":member.title,"isExisting":existing,"isExcluded":excluded,
            "images":images.remove(&Some(member.metadata_id)).unwrap_or_default(),
            "status":status,"runtime":data.runtime.unwrap_or_default(),
            "genres":data.genres,"folder":folder,"sortTitle":forms["sortTitle"],
            "cleanTitle":forms["cleanTitle"],"ratings":super::v3_ratings(&member.ratings)});
        if let Some(overview) = &member.overview {
            row["overview"] = json!(overview);
        }
        if let Some(value) = &data.imdb_id {
            row["imdbId"] = json!(value);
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
        "sortTitle":titles::sort(&collection.title),"images":images.remove(&None).unwrap_or_default(),
        "title":collection.title,"overview":collection.overview,"monitored":collection.monitored,
        "rootFolderPath":collection.root_folder_path,"qualityProfileId":collection.quality_profile_id.map(wire_id).transpose()?,
        "searchOnAdd":collection.search_on_add,"minimumAvailability":availability,"movies":movies,"missingMovies":(collection.graph_complete && !collection.refresh_failed).then_some(count),"tags":tags});
    row.as_object_mut()
        .ok_or_else(unavailable)?
        .retain(|_, value| !value.is_null());
    Ok(row)
}
pub(in crate::v3) async fn read(
    State(app): State<Application>,
    path: Option<Path<String>>,
    raw: RawQuery,
) -> Result<(HeaderMap, Json<Value>)> {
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
    let folders = TitleFolders::read(&tx, MediaDomain::Movies)
        .await
        .map_err(Failure::native)?;
    let mut rows=tx.query("SELECT id FROM movie_collections WHERE (?1 IS NULL OR id=?1) AND (?2 IS NULL OR tmdb_id=?2) ORDER BY title COLLATE NOCASE,id",libsql::params![id.map(i64::from),tmdb.map(i64::from)]).await?;
    let mut keys = vec![];
    while let Some(row) = rows.next().await? {
        keys.push(row.get::<i64>(0)?);
    }
    drop(rows);
    let mut output = Output::default();
    for key in keys {
        output.push(resource(&app, &tx, key, &folders).await?)?;
    }
    tx.commit().await?;
    let Json(value) = output.finish(id)?;
    let headers = if let Some(key) = id {
        catalog::etag_header(&app, "collection", key, &collection_revision(&value)?)?
    } else {
        HeaderMap::new()
    };
    Ok((headers, Json(value)))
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
    headers: HeaderMap,
    input: Body,
) -> Result<(StatusCode, HeaderMap, Json<Value>)> {
    Selectors::new(raw)?.finish()?;
    let id = detail(path)?;
    let mut fields = body(input)?;
    if fields.is_empty() {
        return Err(invalid());
    }
    let supplied_revision = match fields.remove("revision") {
        None | Some(Value::Null) => None,
        Some(Value::String(rev)) if !rev.is_empty() => Some(rev),
        Some(_) => return Err(invalid()),
    };
    if id.is_none() {
        catalog::reject_if_match_on_create(&headers)?;
        if supplied_revision.is_some() {
            return Err(invalid());
        }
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
        let folders = TitleFolders::read(&tx, MediaDomain::Movies)
            .await
            .map_err(Failure::native)?;
        if let Some(key) = id {
            let current = resource(&app, &tx, key.into(), &folders).await?;
            let current_rev = collection_revision(&current)?;
            let expected_etag = catalog::entity_etag(&app, "collection", key, &current_rev)?;
            catalog::check_if_match(&headers, &expected_etag)?;
            if supplied_revision
                .as_deref()
                .is_some_and(|rev| rev != current_rev)
            {
                return Err(Failure::conflict(
                    "The collection changed since it was read; reload it and try again",
                ));
            }
            fields.retain(|k, v| current.get(k) != Some(v));
            if fields.is_empty() {
                let out_headers = catalog::etag_header(&app, "collection", key, &current_rev)?;
                return Ok((out_headers, Json(current)));
            }
        }
        let update = patch(&tx, fields, id.is_none()).await?;
        let mut out = Output::default();
        for key in keys {
            native_collections::apply_patch(&tx, key, &update)
                .await
                .map_err(Failure::native)?;
            out.push(resource(&app, &tx, key, &folders).await?)?;
        }
        if id.is_none() {
            // A refresh of a single collection is already running: keep the change and let it pass.
            if let Err(e) = crate::commands::compat::collections(&tx).await {
                if e.0 != StatusCode::CONFLICT {
                    return Err(Failure::native(e));
                }
            }
        }
        let Json(value) = out.finish(id)?;
        let out_headers = if let Some(key) = id {
            catalog::etag_header(&app, "collection", key, &collection_revision(&value)?)?
        } else {
            HeaderMap::new()
        };
        Ok((out_headers, Json(value)))
    }
    .await;
    match outcome {
        Ok((out_headers, value)) => {
            tx.commit().await?;
            let status = if id.is_some() {
                StatusCode::ACCEPTED
            } else {
                StatusCode::OK
            };
            Ok((status, out_headers, value))
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}
