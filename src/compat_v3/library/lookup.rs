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
    let term = selector(raw, "term")?;
    results(&app, client, &term, false).await
}

pub(super) async fn tmdb(State(app): State<Application>, client: Client, raw: RawQuery) -> Result {
    let id = positive(&selector(raw, "tmdbId")?)?;
    results(&app, client, &format!("tmdb:{id}"), true).await
}

pub(super) async fn imdb(State(app): State<Application>, client: Client, raw: RawQuery) -> Result {
    let id = selector(raw, "imdbId")?;
    results(&app, client, &format!("imdb:{id}"), true).await
}

fn selector(raw: RawQuery, key: &str) -> Result<String> {
    let mut query = Selectors::new(raw)?;
    let value = query.single(key)?.ok_or_else(invalid)?;
    query.finish()?;
    Ok(value)
}

async fn results(app: &Application, client: Client, term: &str, one: bool) -> Result {
    let axum::Extension(client) = client.ok_or_else(unavailable)?;
    let entries = if app.is_tv() {
        client.lookup_tv_configured(&app.db, term).await
    } else {
        client.lookup_movie(term).await
    }
    .map_err(|error| Failure(error.into_response().status()))?;
    let mut out = Output::default();
    for entry in entries {
        if entry.media_type != app.domain {
            return Err(unavailable());
        }
        let mut item = json!({"id":0,"title":entry.title,"year":entry.year,"imdbId":entry.imdb_id});
        item[if app.is_tv() { "tvdbId" } else { "tmdbId" }] = json!(wire_id(entry.external_id)?);
        out.push(item)?;
    }
    if one {
        return Ok(Json(out.items.pop().ok_or_else(missing)?));
    }
    out.finish(None)
}

pub(super) fn add_options(
    app: &Application,
    options: Value,
    patch: &mut native::Patch,
) -> Result<()> {
    let Value::Object(mut options) = options else {
        return Err(invalid());
    };
    let disabled: &[&str] = if app.is_tv() {
        &[
            "searchForMissingEpisodes",
            "searchForCutoffUnmetEpisodes",
            "ignoreEpisodesWithFiles",
            "ignoreEpisodesWithoutFiles",
        ]
    } else {
        &[
            "searchForMovie",
            "ignoreEpisodesWithFiles",
            "ignoreEpisodesWithoutFiles",
        ]
    };
    for key in disabled {
        if options.remove(*key).is_some_and(|flag| flag != false) {
            return Err(invalid());
        }
    }
    if let Some(monitor) = options.remove("monitor") {
        let mode = monitor.as_str().ok_or_else(invalid)?;
        if app.is_tv() {
            patch.episode_monitor = episode_preset(mode)?;
        } else if mode != "movieOnly" {
            return Err(invalid());
        }
    }
    if !options.is_empty() {
        return Err(invalid());
    }
    Ok(())
}
