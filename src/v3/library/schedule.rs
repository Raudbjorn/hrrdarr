//! Calendar and Wanted render only the selected native rows. No library
//! read or write routes are registered here.
use super::*;
use crate::{episodes, languages::language_choices, media_files as files, qualities};
use libsql::{Connection, Value as Sql};
use std::collections::BTreeSet;
fn select(column: &'static str, ids: Vec<i64>) -> (String, Vec<Sql>) {
    (
        format!("{column} IN ({})", vec!["?"; ids.len()].join(",")),
        ids.into_iter().map(Sql::Integer).collect(),
    )
}

pub(in crate::v3) async fn movies(app: &Application, ids: Vec<i64>) -> Result<Vec<Value>> {
    let filter = select("r.id", ids);
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let items = native::fetch(
        &tx,
        app.domain,
        &filter.0,
        filter.1,
        "r.id",
        MAX_SELECTORS as i64 + 1,
        0,
        false,
    )
    .await
    .map_err(|_| unavailable())?;
    let mut movies = BTreeMap::new();
    let mut dates = BTreeMap::new();
    if !items.is_empty() {
        let ids = items.iter().map(|item| item.id).collect::<Vec<_>>();
        let (filter, values) = select("m.id", ids.clone());
        let mut rows=tx.query(&format!("SELECT m.id,d.in_cinemas,d.digital_release,d.physical_release FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE {filter}"),values).await?;
        while let Some(row) = rows.next().await? {
            dates.insert(
                row.get::<i64>(0)?,
                [
                    row.get::<Option<String>>(1)?,
                    row.get::<Option<String>>(2)?,
                    row.get::<Option<String>>(3)?,
                ],
            );
        }
        drop(rows);
        let selected = select("f.movie_id", ids);
        for f in file_records(&tx, app, selected).await? {
            movies.insert(f["movieId"].as_i64().ok_or_else(unavailable)?, f);
        }
    }
    let mut output = Output::default();
    for item in items {
        let s = &item.settings;
        let tags = item
            .tag_ids
            .into_iter()
            .map(wire_id)
            .collect::<Result<Vec<_>>>()?;
        let mut row = json!({"id":wire_id(item.id)?,"title":item.title,"year":item.year,"path":item.path,"monitored":item.monitored,"tags":tags,"qualityProfileId":s.quality_profile_id.map(wire_id).transpose()?,"added":s.added,"runtime":item.runtime});
        let fields = {
            let file = movies.remove(&item.id);
            let [cinema, digital, physical] = dates.remove(&item.id).ok_or_else(unavailable)?;
            let minimum = s
                .minimum_availability
                .as_deref()
                .map(|m| if m == "in_cinemas" { "inCinemas" } else { m });
            json!({"inCinemas":cinema,"digitalRelease":digital,"physicalRelease":physical,"tmdbId":item.tmdb_id.map(wire_id).transpose()?,"imdbId":item.imdb_id,"minimumAvailability":minimum,"isAvailable":item.is_available,"hasFile":file.is_some(),"movieFileId":file.as_ref().map_or(json!(0),|f|f["id"].clone()),"movieFile":file,"sizeOnDisk":item.statistics.size_on_disk})
        };
        row.as_object_mut()
            .ok_or_else(unavailable)?
            .extend(fields.as_object().ok_or_else(unavailable)?.clone());
        output.push_bounded(row, MAX_SELECTORS)?;
    }
    tx.commit().await?;
    Ok(output.items)
}
pub(in crate::v3) async fn selected_episodes(
    app: &Application,
    ids: Vec<i64>,
    includes: episodes::Includes,
) -> Result<Vec<Value>> {
    let (filter, values) = select("e.id", ids);
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let episodes = episodes::fetch(&tx, &filter, values, MAX_SELECTORS as i64 + 1, 0, &includes)
        .await
        .map_err(|_| unavailable())?;
    let mut by_id = BTreeMap::new();
    if includes.include_episode_file {
        let ids = episodes
            .iter()
            .filter_map(|e| e.episode_file_id)
            .collect::<BTreeSet<_>>();
        if !ids.is_empty() {
            for f in file_records(&tx, app, select("f.id", ids.into_iter().collect())).await? {
                by_id.insert(f["id"].as_i64().ok_or_else(unavailable)?, f);
            }
        }
    }
    tx.commit().await?;
    let mut output = Output::default();
    for e in episodes {
        let series_id = wire_id(e.series_id)?;
        let file_id = wire_id(e.episode_file_id.unwrap_or(0))?;
        let mut row = json!({"id":wire_id(e.id)?,"seriesId":series_id,"seasonNumber":e.season,"episodeNumber":e.number,"title":e.title,
            "monitored":e.monitored,"hasFile":e.has_file,"episodeFileId":file_id,"episodeFile":by_id.get(&i64::from(file_id)),
            "tvdbId":e.tvdb_id.map(wire_id).transpose()?,"airDate":e.air_date,"airDateUtc":e.air_date_utc,"lastSearchTime":e.last_search_time,
            "runtime":e.runtime,"finaleType":e.finale_type,"overview":e.overview,"absoluteEpisodeNumber":e.absolute_episode_number,
            "sceneAbsoluteEpisodeNumber":e.scene_absolute_episode_number,"sceneEpisodeNumber":e.scene_episode_number,
            "sceneSeasonNumber":e.scene_season_number,"unverifiedSceneNumbering":e.unverified_scene_numbering,"images":e.images});
        if let Some(series) = e.series {
            row["series"] = json!({"id":series_id,"title":series.title,"path":series.path,"monitored":series.monitored,"tvdbId":series.tvdb_id.map(wire_id).transpose()?,"year":series.year});
        }
        output.push_bounded(row, MAX_SELECTORS)?;
    }
    Ok(output.items)
}
fn language(domain: MediaDomain, id: i32) -> Result<Value> {
    let (_, name) = language_choices(domain)
        .into_iter()
        .find(|(key, _)| *key == id)
        .ok_or_else(unavailable)?;
    Ok(json!({"id":id,"name":name,"nameLower":name.to_lowercase()}))
}
fn quality(catalog: &[qualities::Definition], id: i64) -> Result<&qualities::Quality> {
    catalog
        .iter()
        .find(|q| q.quality.id == id)
        .map(|d| &d.quality)
        .ok_or_else(unavailable)
}
async fn file_records(
    tx: &Connection,
    app: &Application,
    (filter, values): (String, Vec<Sql>),
) -> Result<Vec<Value>> {
    let domain = files::domain(app.media()).map_err(|_| unavailable())?;
    let records = files::fetch(tx, domain, &filter, values, MAX_SELECTORS as i64 + 1, 0)
        .await
        .map_err(|_| unavailable())?;
    let catalog = qualities::fetch(tx, app.media(), false)
        .await
        .map_err(|_| unavailable())?;
    let mut out = Output::default();
    for record in records {
        let (f, mut row) = match record {
            files::FileResource::Tv(tv) => (
                tv.core,
                json!({"seriesId":wire_id(tv.series_id)?,"seasonNumber":tv.season_number}),
            ),
            files::FileResource::Movies(movie) => (
                movie.core,
                json!({"movieId":wire_id(movie.movie_id)?,"edition":movie.edition,"originalFilePath":movie.original_file_path}),
            ),
        };
        row["id"] = json!(wire_id(f.id)?);
        row["path"] = json!(f.path);
        row["relativePath"] = json!(f.relative_path);
        row["size"] = json!(f.size);
        row["dateAdded"] = json!(f.date_added);
        row["releaseGroup"] = json!(f.release_group);
        row["qualityCutoffNotMet"] = json!(f.quality_cutoff_not_met);
        if let Some(languages) = f.languages {
            row["languages"] = Value::Array(
                languages
                    .into_iter()
                    .map(|id| language(app.domain, wire_id(id)?))
                    .collect::<Result<Vec<_>>>()?,
            );
        }
        if let Some(q) = f.quality {
            let mut model = json!({"quality":quality(&catalog,q.quality_id)?});
            if let Some(rev) = q.revision {
                model["revision"] =
                    json!({"version":rev.version,"real":rev.real,"isRepack":rev.is_repack});
            }
            row["quality"] = model;
        }
        out.push_bounded(row, MAX_SELECTORS)?;
    }
    Ok(out.items)
}
