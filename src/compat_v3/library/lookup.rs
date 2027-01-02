//! Only the application supplies a metadata client. Queries select a term or
//! external ID, never a provider URL or a local library record.
use super::*;
use crate::metadata::MetadataClient;

pub(super) type Client = Option<axum::Extension<Arc<MetadataClient>>>;

pub(super) async fn search(
    State(app): State<Application>,
    client: Client,
    raw: RawQuery,
) -> Result {
    let mut query = Selectors::new(raw)?;
    let term = query.single("term")?.ok_or_else(invalid)?;
    let order = if app.is_tv() {
        query.single("seasonType")?
    } else {
        None
    };
    query.finish()?;
    results(
        &app,
        client,
        &term,
        false,
        order.as_deref().unwrap_or("official"),
    )
    .await
}

pub(super) async fn tmdb(State(app): State<Application>, client: Client, raw: RawQuery) -> Result {
    let id = positive(&selector(raw, "tmdbId")?)?;
    results(&app, client, &format!("tmdb:{id}"), true, "official").await
}

pub(super) async fn imdb(State(app): State<Application>, client: Client, raw: RawQuery) -> Result {
    let id = selector(raw, "imdbId")?;
    results(&app, client, &format!("imdb:{id}"), true, "official").await
}

fn selector(raw: RawQuery, key: &str) -> Result<String> {
    let mut query = Selectors::new(raw)?;
    let value = query.single(key)?.ok_or_else(invalid)?;
    query.finish()?;
    Ok(value)
}

async fn results(app: &Application, client: Client, term: &str, one: bool, order: &str) -> Result {
    let axum::Extension(client) = client.ok_or_else(unavailable)?;
    let entries = if app.is_tv() {
        client.lookup_tv_order(&app.db, term, order).await
    } else {
        client.lookup_movie(term).await
    }
    .map_err(Failure::native)?;
    let ids = entries.iter().map(|entry| entry.external_id).collect();
    let mut owned = owned(app, ids).await?;
    let mut out = Output::default();
    for entry in entries {
        if entry.media_type != app.domain {
            return Err(unavailable());
        }
        let mut item = json!({"id":0,"title":entry.title,"year":entry.year,"imdbId":entry.imdb_id});
        item[if app.is_tv() { "tvdbId" } else { "tmdbId" }] = json!(wire_id(entry.external_id)?);
        // Catalog entries have no library ID yet. Use only admitted provider raster sources.
        let images: Vec<Value> = entry
            .images
            .iter()
            .flatten()
            .filter_map(|(kind, raw)| {
                let remote = crate::artwork::raster_source(raw)?;
                if *kind == crate::artwork::CoverType::Poster {
                    item["remotePoster"] = json!(remote);
                }
                Some(json!({"coverType":kind.as_str(),"url":remote,"remoteUrl":remote}))
            })
            .collect();
        item["images"] = json!(images);
        let facts = &entry.facts;
        item["runtime"] = json!(facts.runtime);
        item["overview"] = json!(facts.overview);
        titles::merge(
            &mut item,
            titles::forms(app.domain, &entry.title, Some(entry.external_id)),
        )?;
        titles::merge(&mut item, titles::facts(app.domain, facts)?)?;
        titles::merge(
            &mut item,
            if app.is_tv() {
                // Specials start unmonitored, as they do when a title is added upstream.
                let seasons = facts
                    .seasons
                    .iter()
                    .map(|number| json!({"seasonNumber":number,"monitored":*number > 0}))
                    .collect::<Vec<_>>();
                json!({"seasonCount":facts.seasons.iter().filter(|n|**n>0).count(),"firstAired":instant(facts.first_aired.clone()),"seasons":seasons,"seasonType":order,"seasonTypes":facts.season_types})
            } else {
                json!({"originalTitle":facts.original_title,"certification":facts.certification,
                    "inCinemas":instant(facts.in_cinemas.clone()),
                    "releaseDate":instant(facts.digital_release.clone().or_else(||facts.physical_release.clone())),
                    "digitalRelease":instant(facts.digital_release.clone()),
                    "physicalRelease":instant(facts.physical_release.clone()),
                    "ratings":v3_ratings(&facts.ratings)})
            },
        )?;
        // A title that is already in the library keeps its own id, path, files and choices, so
        // clients update it instead of adding it again. Unknown library facts stay the catalog's.
        if let Some(mut row) = owned.remove(&entry.external_id) {
            if let Some(row) = row.as_object_mut() {
                row.retain(|_, value| !value.is_null());
            }
            titles::merge(&mut item, row)?;
        }
        out.push(item)?;
    }
    if one {
        return Ok(Json(out.items.pop().ok_or_else(missing)?));
    }
    out.finish(None)
}

/// Library resources by catalog id.
async fn owned(app: &Application, ids: Vec<i64>) -> Result<BTreeMap<i64, Value>> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let (column, key) = if app.is_tv() {
        ("r.tvdb_id", "tvdbId")
    } else {
        ("m.tmdb_id", "tmdbId")
    };
    let Json(Value::Array(rows)) = membership_output(app, select(column, ids), None).await? else {
        return Err(unavailable());
    };
    rows.into_iter()
        .map(|row| Ok((row[key].as_i64().ok_or_else(unavailable)?, row)))
        .collect()
}

/// What a client asks for beyond the stored settings when it adds a title.
#[derive(Default)]
pub(super) struct AddOptions {
    pub search: bool,
    pub collection: bool,
}

pub(super) fn add_options(
    app: &Application,
    options: Value,
    patch: &mut native::Patch,
) -> Result<AddOptions> {
    let refuse = |message: &str| {
        Failure::because(
            StatusCode::BAD_REQUEST,
            "invalid_add_options",
            message,
            Some("addOptions"),
        )
    };
    let mut options = match options {
        Value::Object(options) => options,
        Value::Null => return Ok(AddOptions::default()),
        _ => return Err(refuse("addOptions must be an object")),
    };
    let mut flag = |key: &str| match options.remove(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(value),
        Some(_) => Err(refuse(&format!("{key} must be true or false"))),
    };
    // A title that was just added has no files. Leaving out episodes with files, or searching
    // for ones below the cutoff, therefore selects nothing.
    let _with_files = flag("ignoreEpisodesWithFiles")?;
    let without_files = flag("ignoreEpisodesWithoutFiles")?;
    let mut out = AddOptions::default();
    if app.is_tv() {
        out.search = flag("searchForMissingEpisodes")?;
        let _cutoff = flag("searchForCutoffUnmetEpisodes")?;
    } else {
        out.search = flag("searchForMovie")?;
    }
    // How the title was added; upstream records it for its own statistics.
    options.remove("addMethod");
    let monitor = match options.remove("monitor") {
        None | Some(Value::Null) => None,
        Some(Value::String(mode)) => Some(mode).filter(|mode| mode != "unknown"),
        Some(_) => return Err(refuse("monitor must be a string")),
    };
    match (app.is_tv(), monitor.as_deref()) {
        // Only clients that name no preset still rely on the file options.
        (true, None) if without_files => {
            patch.episode_monitor = Some(native::EpisodeMonitor::None);
        }
        (_, None) | (false, Some("movieOnly")) => {}
        (true, Some(mode)) => {
            patch.episode_monitor =
                episode_preset(mode).map_err(|_| refuse("monitor is not a known preset"))?;
        }
        (false, Some("movieAndCollection")) => out.collection = true,
        (false, Some("none")) => patch.monitored = native::Change::Value(false),
        (false, Some(_)) => return Err(refuse("monitor is not a known preset")),
    }
    // Clients send the looked-up seasons back. Like upstream, a named preset replaces their flags.
    if patch.episode_monitor.is_some() {
        patch.seasons = None;
    }
    if !options.is_empty() {
        return Err(Failure::unknown("field", options.keys()));
    }
    Ok(out)
}

/// Queue the search a client asked for with the new title. The title is already saved, so a
/// search that cannot start is logged instead of failing the addition.
pub(super) async fn search_added(
    app: &Application,
    client: &crate::providers::RefreshClient,
    id: i64,
) {
    use crate::commands::{self, search::groups};
    let queued = async {
        let c = commands::connection(&app.db).await?;
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await?;
        if app.is_tv() {
            groups::admit(&tx, client, None, id, None).await?;
        } else {
            groups::admit_title(&tx, client, &crate::db::MediaTarget::Movie(id), true).await?;
        }
        tx.commit().await?;
        Ok::<_, commands::Error>(())
    };
    if let Err(commands::Error(_, code)) = queued.await {
        eprintln!(
            "event=v3_search_on_add_skipped media={} id={id} code={code}",
            app.media()
        );
    }
}
