//! Discovery feed over enabled import lists and the remote feed snapshot. As in the reference,
//! library and excluded titles are listed and marked rather than hidden, and the remote sources
//! only contribute when requested. A read never contacts the metadata service: a missing or stale
//! snapshot queues a refresh and the remote sources contribute what the snapshot already holds.
use super::*;
use std::collections::BTreeSet;

pub(in crate::v3) async fn feed(State(app): State<Application>, raw: RawQuery) -> Result {
    let mut selectors = Selectors::new(raw)?;
    let recommended = selectors.boolean("includeRecommendations")?;
    let trending = selectors.boolean("includeTrending")?;
    let popular = selectors.boolean("includePopular")?;
    selectors.finish()?;
    if recommended || trending || popular {
        crate::commands::discovery_refresh::request_if_stale(&app.db)
            .await
            .map_err(Failure::native)?;
    }
    let sources = native::discovery::Sources {
        lists: true,
        trending,
        popular,
        recommended,
    };
    let movies = native::discovery::all(&app.db, sources)
        .await
        .map_err(Failure::native)?;
    let keys = movies
        .iter()
        .flat_map(|movie| movie.lists.iter().cloned())
        .collect::<BTreeSet<_>>();
    let hashes = keys
        .iter()
        .map(|key| ids::digest(&("importlist", key)))
        .collect::<Result<Vec<_>>>()?;
    let mapped = ids::resolve(&app, ids::Resource::Provider, &hashes).await?;
    let ids = keys.into_iter().zip(mapped).collect::<BTreeMap<_, _>>();
    let mut items = Vec::new();
    for movie in movies {
        let lists = movie
            .lists
            .iter()
            .map(|key| ids.get(key).copied().ok_or_else(missing))
            .collect::<Result<BTreeSet<_>>>()?;
        items.push(json!({
        "tmdbId":wire_id(movie.tmdb_id)?, "imdbId":movie.imdb_id, "title":movie.title,
        "year":movie.year,"folder":movie.folder,"lists":lists,
        "isExcluded":movie.excluded,"isExisting":movie.existing,
        // A source flag is reported only for a source this request asked for.
        "isRecommendation":recommended && movie.recommended,"isPopular":popular && movie.popular,
        "isTrending":trending && movie.trending
        }));
    }
    Ok(Json(Value::Array(items)))
}
pub(in crate::v3) async fn add(
    State(app): State<Application>,
    raw: RawQuery,
    input: std::result::Result<Json<Vec<Fields>>, axum::extract::rejection::JsonRejection>,
) -> Result {
    Selectors::new(raw)?.finish()?;
    let Json(rows) = input.map_err(Failure::json)?;
    let requests = rows
        .into_iter()
        .map(movie_input)
        .collect::<Result<Vec<_>>>()?;
    let added = native::discovery::add_wire(&app.db, requests)
        .await
        .map_err(Failure::native)?;
    // Use the members observed inside this batch. A second read can race
    // an edit or removal and would lose the submitted order.
    let mut output = Output::default();
    for item in added {
        let minimum = item
            .settings
            .minimum_availability
            .as_deref()
            .map(|v| if v == "in_cinemas" { "inCinemas" } else { v });
        output.push(json!({
            "id":item.id, "title":item.title, "tmdbId":item.tmdb_id, "year":item.year,
            "imdbId":item.imdb_id, "path":item.path, "monitored":item.monitored,
            "qualityProfileId":item.settings.quality_profile_id, "tags":item.tag_ids,
            "minimumAvailability":minimum, "added":instant(item.settings.added),
            "runtime":item.runtime, "isAvailable":item.is_available,
            "hasFile":false, "movieFileId":0, "sizeOnDisk":0
        }))?;
    }
    output.finish(None)
}

// Accept only settings supported by native movie creation. Discovery has no
// authority to download metadata, create folders or start a search.
fn movie_input(mut fields: Fields) -> Result<native::Create> {
    if fields.remove("id").is_some_and(|v| v != 0) {
        return Err(invalid());
    }
    let mut patch = native::Patch {
        quality_profile_id: native::Change::Value(id_field(
            fields.remove("qualityProfileId").ok_or_else(invalid)?,
        )?),
        ..Default::default()
    };
    if let Some(value) = fields.remove("monitored") {
        patch.monitored = native::Change::Value(value.as_bool().ok_or_else(invalid)?);
    }
    if let Some(value) = fields.remove("minimumAvailability") {
        patch.minimum_availability = native::Change::Value(match value.as_str() {
            Some("tba") => native::Availability::Tba,
            Some("announced") => native::Availability::Announced,
            Some("inCinemas") => native::Availability::InCinemas,
            Some("released") => native::Availability::Released,
            _ => return Err(invalid()),
        });
    }
    if let Some(value) = fields.remove("tags") {
        patch.tags = native::Change::Value(crate::tags::Assignment {
            mode: crate::tags::Mode::Replace,
            ids: id_list(value)?,
        });
    }
    let string = |v: Value| v.as_str().map(str::to_owned).ok_or_else(invalid);
    let request = native::Create {
        path: string(fields.remove("path").ok_or_else(invalid)?)?,
        title: Some(string(fields.remove("title").ok_or_else(invalid)?)?),
        tmdb_id: Some(id_field(fields.remove("tmdbId").ok_or_else(invalid)?)?),
        year: fields
            .remove("year")
            .filter(|v| !v.is_null())
            .map(|v| v.as_i64().ok_or_else(invalid))
            .transpose()?,
        imdb_id: fields
            .remove("imdbId")
            .filter(|v| !v.is_null())
            .map(string)
            .transpose()?,
        tvdb_id: None,
        metadata_id: None,
        settings: patch,
    };
    if !fields.is_empty() {
        return Err(Failure::unknown("field", fields.keys()));
    }
    Ok(request)
}
