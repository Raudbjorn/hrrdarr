//! Atomic catalog reconciliation, without network or transaction ownership.
//! Callers must roll back their transaction on every error, including storage failures.
use crate::metadata::{EpisodeDetails, MovieDetails, SeriesDetails};
use libsql::{Connection, Value, params};
use std::collections::{BTreeMap, BTreeSet};
const MAX_ID: i64 = 9007199254740991;
const MAX_EPISODES: usize = 10000;
const MAX_SEASONS: usize = 1000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Tv { series_id: i64 },
    Movies { movie_id: i64 },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapturedTarget {
    pub target: Target,
    pub external_id: i64,
    pub metadata_id: Option<i64>,
}
pub enum Details {
    Series(SeriesDetails),
    Movie(MovieDetails),
    MovieWithCollection(crate::metadata::MovieWithCollection),
}
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    TargetChanged,
    Conflict,
    Storage,
}
impl From<libsql::Error> for Error {
    fn from(_: libsql::Error) -> Self {
        Self::Storage
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::TargetChanged => "metadata target changed",
            Self::Conflict => "metadata reconciliation conflict",
            Self::Storage => "metadata storage failed",
        })
    }
}
impl std::error::Error for Error {}
type Result<T> = std::result::Result<T, Error>;
pub async fn capture(c: &Connection, target: Target) -> Result<CapturedTarget> {
    let (sql, id) = match target {
        Target::Tv { series_id } => ("SELECT tvdb_id,NULL FROM series WHERE id=?", series_id),
        Target::Movies { movie_id } => (
            "SELECT d.tmdb_id,m.metadata_id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=?",
            movie_id,
        ),
    };
    if !(1..=MAX_ID).contains(&id) {
        return Err(Error::Conflict);
    }
    let row = c
        .query(sql, [id])
        .await?
        .next()
        .await?
        .ok_or(Error::TargetChanged)?;
    let external_id = row
        .get::<Option<i64>>(0)?
        .filter(|id| (1..=MAX_ID).contains(id))
        .ok_or(Error::Conflict)?;
    Ok(CapturedTarget {
        target,
        external_id,
        metadata_id: row.get(1)?,
    })
}
/// Details must come from MetadataClient validation. Identity and graph bounds are
/// checked again here because the destination may have changed during the fetch.
pub async fn apply(c: &Connection, captured: &CapturedTarget, details: Details) -> Result<u16> {
    if capture(c, captured.target).await.map_err(|error| {
        if error == Error::Storage {
            error
        } else {
            Error::TargetChanged
        }
    })? != *captured
    {
        return Err(Error::TargetChanged);
    }
    let changed = match (captured.target, details) {
        (Target::Tv { series_id }, Details::Series(details))
            if details.tvdb_id == captured.external_id =>
        {
            series(c, series_id, details).await?
        }
        (Target::Movies { movie_id }, Details::Movie(details))
            if details.tmdb_id == captured.external_id =>
        {
            let metadata_id = captured.metadata_id.ok_or(Error::TargetChanged)?;
            let association = details.collection.clone();
            let changed = movie(c, metadata_id, details).await?;
            let associated =
                crate::collections::repository::adopt(c, movie_id, metadata_id, association, None)
                    .await?;
            changed.max(u16::from(associated))
        }
        (Target::Movies { movie_id }, Details::MovieWithCollection(details))
            if details.movie.tmdb_id == captured.external_id =>
        {
            let metadata_id = captured.metadata_id.ok_or(Error::TargetChanged)?;
            let changed = movie(c, metadata_id, details.movie).await?;
            let associated = crate::collections::repository::adopt(
                c,
                movie_id,
                metadata_id,
                details.collection,
                None,
            )
            .await?;
            changed.max(u16::from(associated))
        }
        _ => return Err(Error::TargetChanged),
    };
    // Refreshed facts may newly satisfy (or stop satisfying) AutoTagging rules; same transaction.
    let (domain, id) = match captured.target {
        Target::Tv { series_id } => (crate::api::MediaDomain::Tv, series_id),
        Target::Movies { movie_id } => {
            c.execute(
                "DELETE FROM collection_movie_refreshes WHERE movie_id=?",
                [movie_id],
            )
            .await?;
            (crate::api::MediaDomain::Movies, movie_id)
        }
    };
    crate::autotagging::apply_item(c, domain, id)
        .await
        .map_err(|e| {
            if e.0 == axum::http::StatusCode::INTERNAL_SERVER_ERROR {
                Error::Storage
            } else {
                Error::Conflict
            }
        })?;
    Ok(changed)
}
async fn movie(c: &Connection, id: i64, detail: MovieDetails) -> Result<u16> {
    let detail = detail.validated().map_err(|_| Error::Conflict)?;
    if let Some(imdb) = &detail.imdb_id
        && c.query(
            "SELECT 1 FROM movie_metadata WHERE imdb_id=? AND id!=? LIMIT 1",
            params![imdb.clone(), id],
        )
        .await?
        .next()
        .await?
        .is_some()
    {
        return Err(Error::Conflict);
    }
    let facts_changed = movie_facts(c, id, &detail, true).await?;
    let changed=c.execute("UPDATE movie_metadata SET title=?1,year=COALESCE(?2,year),imdb_id=COALESCE(?3,imdb_id) WHERE id=?4 AND (title IS NOT ?1 OR year IS NOT COALESCE(?2,year) OR imdb_id IS NOT COALESCE(?3,imdb_id))",params![detail.title,detail.year,detail.imdb_id,id]).await?;
    Ok(u16::from(facts_changed || changed > 0))
}

/// Caller owns the transaction. Sparse facts preserve prior values; an explicit
/// alias set replaces the complete set. Catalog adoption rejects existing conflicts.
pub(crate) async fn movie_facts(
    c: &Connection,
    id: i64,
    detail: &MovieDetails,
    replace: bool,
) -> Result<bool> {
    let detail = detail.clone().validated().map_err(|_| Error::Conflict)?;
    const FIELDS: &str = "runtime,status,in_cinemas,digital_release,physical_release,secondary_year,original_language,studio,certification,website,youtube_trailer_id,popularity,genres_json,keywords_json";
    let supplied: Vec<Value> = vec![
        detail.runtime.into(),
        detail.status.clone().into(),
        detail.in_cinemas.clone().into(),
        detail.digital_release.clone().into(),
        detail.physical_release.clone().into(),
        detail.secondary_year.into(),
        detail.original_language.into(),
        detail.studio.clone().into(),
        detail.certification.clone().into(),
        detail.website.clone().into(),
        detail.youtube_trailer_id.clone().into(),
        detail.popularity.into(),
        set_json(&detail.genres)?,
        set_json(&detail.keywords)?,
    ];
    let row = c
        .query(
            &format!("SELECT {FIELDS} FROM movie_metadata WHERE id=?"),
            [id],
        )
        .await?
        .next()
        .await?
        .ok_or(Error::TargetChanged)?;
    let mut changed = false;
    let mut values = Vec::with_capacity(supplied.len() + 1);
    let first_set = supplied.len() - 2; // Only genres and keywords are JSON sets.
    for (i, incoming) in supplied.into_iter().enumerate() {
        let prior = row.get_value(i as i32)?;
        let value = if incoming == Value::Null || (i >= first_set && same_set(&incoming, &prior)?) {
            prior.clone()
        } else {
            incoming
        };
        if !replace && prior != Value::Null && value != prior {
            return Err(Error::Conflict);
        }
        changed |= value != prior;
        values.push(value);
    }
    drop(row);
    let mut aliases_changed = false;
    let alias_records = detail.alternative_title_records.clone().or_else(|| {
        detail.alternative_titles.as_ref().map(|titles| {
            titles
                .iter()
                .map(|title| crate::metadata::MovieAlternativeTitle {
                    title: title.clone(),
                    source_type: "tmdb".into(),
                    source_id: 0,
                    year: None,
                })
                .collect()
        })
    });
    let aliases = if let Some(records) = alias_records {
        if records.len() > 64 {
            return Err(Error::Conflict);
        }
        let mut desired: BTreeMap<String, (String, i64, Option<i64>)> = BTreeMap::new();
        for item in records {
            desired
                .entry(item.title)
                .or_insert((item.source_type, item.source_id, item.year));
        }
        let mut rows = c
            .query(
                "SELECT title,source_type,source_id,year FROM movie_alternative_titles WHERE metadata_id=? ORDER BY title LIMIT 65",
                [id],
            )
            .await?;
        let mut prior = BTreeMap::new();
        while let Some(row) = rows.next().await? {
            prior.insert(
                row.get::<String>(0)?,
                (
                    row.get::<String>(1)?,
                    row.get::<i64>(2)?,
                    row.get::<Option<i64>>(3)?,
                ),
            );
        }
        if prior.len() > 64 {
            return Err(Error::Conflict);
        }
        aliases_changed = prior != desired;
        if !replace && !prior.is_empty() && aliases_changed {
            return Err(Error::Conflict);
        }
        Some(desired)
    } else {
        None
    };
    let credits_changed = match &detail.credits {
        Some(credits) => credits_replace(c, id, credits, replace).await?,
        None => false,
    };
    // Artwork is provider-owned: a supplied image list replaces recorded sources even on adoption,
    // and does not count as a changed catalog fact.
    if let (Some(images), Some(owner)) = (
        &detail.images,
        crate::artwork::ArtworkOwner::movie(detail.tmdb_id),
    ) {
        crate::artwork::record_sources(c, owner, images).await?;
    }
    let description_changed = description_replace(c, id, &detail.description).await?;
    // The service owns recommendations: a supplied list replaces the stored one in both modes.
    let recommendations_changed = match &detail.recommendations {
        Some(ids) => recommendations_replace(c, id, ids).await?,
        None => false,
    };
    if changed {
        values.push(id.into());
        c.execute("UPDATE movie_metadata SET runtime=?,status=?,in_cinemas=?,digital_release=?,physical_release=?,secondary_year=?,original_language=?,studio=?,certification=?,website=?,youtube_trailer_id=?,popularity=?,genres_json=?,keywords_json=? WHERE id=?",values).await?;
    }
    if aliases_changed {
        c.execute(
            "DELETE FROM movie_alternative_titles WHERE metadata_id=?",
            [id],
        )
        .await?;
        for (title, (source_type, source_id, year)) in aliases.unwrap_or_default() {
            c.execute(
                "INSERT INTO movie_alternative_titles(metadata_id,title,source_type,source_id,year) VALUES(?,?,?,?,?)",
                params![id, title, source_type, source_id, year],
            )
            .await?;
        }
    }
    Ok(changed
        || aliases_changed
        || credits_changed
        || description_changed
        || recommendations_changed)
}

/// Caller owns the transaction. Each supplied group replaces its stored value and an absent group
/// preserves it. Ratings and translations drift upstream, so unlike identity facts a differing
/// stored value is never an adoption conflict: the newest provider response wins.
async fn description_replace(
    c: &Connection,
    id: i64,
    description: &crate::metadata::MovieDescription,
) -> Result<bool> {
    use crate::metadata::description::{ratings_json, translations_json};
    let row = c
        .query(
            "SELECT original_title,overview,ratings_json,translations_json,regional_certifications_json,localized_plots_json,kodi_json FROM movie_metadata WHERE id=?",
            [id],
        )
        .await?
        .next()
        .await?
        .ok_or(Error::TargetChanged)?;
    let prior: [Option<String>; 7] = [
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
    ];
    drop(row);
    // None is an absent group; the stored value stays.
    let supplied: [Option<String>; 7] = [
        description.original_title.clone(),
        description.overview.clone(),
        description
            .ratings
            .as_deref()
            .map(|v| ratings_json(v).ok_or(Error::Conflict))
            .transpose()?,
        description
            .translations
            .as_deref()
            .map(|v| translations_json(v).ok_or(Error::Conflict))
            .transpose()?,
        description.regional_certifications_json.clone(),
        description.localized_plots_json.clone(),
        if let Some(patch) = &description.kodi_json {
            Some(
                c.query(
                    "SELECT json_patch(coalesce(?1,'{}'),?2)",
                    params![prior[6].clone(), patch.as_str()],
                )
                .await?
                .next()
                .await?
                .ok_or(Error::Conflict)?
                .get(0)?,
            )
        } else {
            None
        },
    ];
    let mut next = prior.clone();
    for (slot, value) in next.iter_mut().zip(supplied) {
        if value.is_some() {
            *slot = value;
        }
    }
    if next == prior {
        return Ok(false);
    }
    let [
        original_title,
        overview,
        ratings,
        translations,
        certifications,
        plots,
        kodi,
    ] = next;
    c.execute(
        "UPDATE movie_metadata SET original_title=?,overview=?,ratings_json=?,translations_json=?,regional_certifications_json=?,localized_plots_json=?,kodi_json=? WHERE id=?",
        params![original_title, overview, ratings, translations,certifications,plots,kodi, id],
    )
    .await?;
    Ok(true)
}

/// Replaces the ordered recommendation list of one catalog movie when it differs.
async fn recommendations_replace(c: &Connection, id: i64, ids: &[i64]) -> Result<bool> {
    const MAX: usize = crate::metadata::discovery::MAX_RECOMMENDATIONS;
    if ids.len() > MAX {
        return Err(Error::Conflict);
    }
    let mut rows = c
        .query(
            "SELECT tmdb_id FROM movie_recommendations WHERE metadata_id=? ORDER BY position LIMIT ?",
            params![id, MAX as i64 + 1],
        )
        .await?;
    let mut prior = Vec::new();
    while let Some(row) = rows.next().await? {
        prior.push(row.get::<i64>(0)?);
    }
    drop(rows);
    if prior == ids {
        return Ok(false);
    }
    let list = serde_json::to_string(ids).map_err(|_| Error::Conflict)?;
    c.execute(
        "DELETE FROM movie_recommendations WHERE metadata_id=?",
        [id],
    )
    .await?;
    // json_each numbers array members from zero, which is the stored position.
    c.execute(
        "INSERT INTO movie_recommendations(metadata_id,tmdb_id,position) SELECT ?1,value,key FROM json_each(?2)",
        params![id, list],
    )
    .await?;
    Ok(true)
}

type CreditRow = (
    i64,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    String,
    String,
);
fn credit_row(credit: &crate::metadata::CreditDetails) -> Result<CreditRow> {
    let images = credit
        .images
        .iter()
        .map(|image| serde_json::json!({"cover_type":image.cover_type,"url":image.url}))
        .collect::<Vec<_>>();
    Ok((
        credit.person_tmdb_id,
        credit.person_name.clone(),
        credit.department.clone(),
        credit.job.clone(),
        credit.character.clone(),
        credit.order,
        credit.kind.as_str().into(),
        serde_json::to_string(&images).map_err(|_| Error::Conflict)?,
    ))
}
/// Caller owns the transaction. The desired set replaces the stored set; credit row ids stay
/// stable per provider credit id. Adoption (`replace=false`) never overwrites differing credits.
async fn credits_replace(
    c: &Connection,
    metadata: i64,
    credits: &[crate::metadata::CreditDetails],
    replace: bool,
) -> Result<bool> {
    if credits.len() > crate::metadata::MAX_CREDITS {
        return Err(Error::Conflict);
    }
    let mut desired = BTreeMap::new();
    for credit in credits {
        if desired
            .insert(credit.credit_tmdb_id.clone(), credit_row(credit)?)
            .is_some()
        {
            return Err(Error::Conflict);
        }
    }
    let mut rows = c
        .query(
            "SELECT credit_tmdb_id,person_tmdb_id,person_name,department,job,character,credit_order,credit_type,images_json FROM movie_credits WHERE metadata_id=? LIMIT 501",
            [metadata],
        )
        .await?;
    let mut prior: BTreeMap<String, CreditRow> = BTreeMap::new();
    while let Some(row) = rows.next().await? {
        prior.insert(
            row.get(0)?,
            (
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
                row.get(8)?,
            ),
        );
    }
    drop(rows);
    if prior.len() > crate::metadata::MAX_CREDITS {
        return Err(Error::Conflict);
    }
    if prior == desired {
        // Unchanged credits still re-observe their headshots, so the refresh marks cached copies
        // for conditional revalidation: a provider may change the bytes behind a stable URL.
        record_headshots(c, credits).await?;
        return Ok(false);
    }
    if !replace && !prior.is_empty() {
        return Err(Error::Conflict);
    }
    record_headshots(c, credits).await?;
    for key in prior.keys().filter(|key| !desired.contains_key(*key)) {
        c.execute(
            "DELETE FROM movie_credits WHERE metadata_id=? AND credit_tmdb_id=?",
            params![metadata, key.clone()],
        )
        .await?;
    }
    for (key, row) in desired {
        if prior.get(&key) == Some(&row) {
            continue;
        }
        let (person, name, department, job, character, order, kind, images) = row;
        if prior.contains_key(&key) {
            c.execute(
                "UPDATE movie_credits SET person_tmdb_id=?,person_name=?,department=?,job=?,character=?,credit_order=?,credit_type=?,images_json=? WHERE metadata_id=? AND credit_tmdb_id=?",
                params![person, name, department, job, character, order, kind, images, metadata, key],
            )
            .await?;
        } else {
            c.execute(
                &crate::db::resource_ids::insert_sql("movie_credits", "person_tmdb_id,person_name,department,job,character,credit_order,credit_type,images_json,metadata_id,credit_tmdb_id", "?,?,?,?,?,?,?,?,?,?"),
                params![person, name, department, job, character, order, kind, images, metadata, key],
            )
            .await?;
        }
    }
    Ok(true)
}

/// One headshot per person, first credit wins. A credit without a headshot leaves the person's
/// recorded source alone, since another movie may still supply it.
async fn record_headshots(
    c: &Connection,
    credits: &[crate::metadata::CreditDetails],
) -> Result<()> {
    use crate::artwork::{ArtworkOwner, CoverType};
    let mut people = BTreeMap::new();
    for credit in credits {
        if let Some(image) = credit
            .images
            .iter()
            .find(|image| CoverType::parse(&image.cover_type) == Some(CoverType::Headshot))
        {
            people
                .entry(credit.person_tmdb_id)
                .or_insert_with(|| image.url.clone());
        }
    }
    for (person, url) in people {
        if let Some(owner) = ArtworkOwner::person(person) {
            crate::artwork::record_sources(c, owner, &[(CoverType::Headshot, url)]).await?;
        }
    }
    Ok(())
}

fn set_json(values: &Option<Vec<String>>) -> Result<Value> {
    values
        .as_ref()
        .map(|values| {
            serde_json::to_string(values)
                .map(Value::Text)
                .map_err(|_| Error::Conflict)
        })
        .unwrap_or(Ok(Value::Null))
}
fn same_set(left: &Value, right: &Value) -> Result<bool> {
    let (Value::Text(left), Value::Text(right)) = (left, right) else {
        return Ok(false);
    };
    let keys = |raw: &str| -> Result<BTreeSet<String>> {
        let values: Vec<String> = serde_json::from_str(raw).map_err(|_| Error::Conflict)?;
        let values = crate::metadata::canonical_set(Some(values))
            .map_err(|_| Error::Conflict)?
            .ok_or(Error::Conflict)?;
        Ok(values
            .into_iter()
            .map(|value| value.to_lowercase())
            .collect())
    };
    Ok(keys(left)? == keys(right)?)
}
async fn series_translations_replace(
    c: &Connection,
    series_id: i64,
    translations: &[crate::metadata::SeriesTranslation],
) -> Result<bool> {
    if translations.len() > 64 {
        return Err(Error::Conflict);
    }
    let mut desired = BTreeMap::new();
    for item in translations {
        desired.insert(
            item.language.clone(),
            (item.title.clone(), item.overview.clone()),
        );
    }
    let mut rows = c
        .query(
            "SELECT language,title,overview FROM series_translations WHERE series_id=? ORDER BY language LIMIT 65",
            [series_id],
        )
        .await?;
    let mut prior = BTreeMap::new();
    while let Some(row) = rows.next().await? {
        prior.insert(
            row.get::<String>(0)?,
            (row.get::<String>(1)?, row.get::<Option<String>>(2)?),
        );
    }
    drop(rows);
    if prior == desired {
        return Ok(false);
    }
    c.execute(
        "DELETE FROM series_translations WHERE series_id=?",
        [series_id],
    )
    .await?;
    for (language, (title, overview)) in desired {
        c.execute(
            "INSERT INTO series_translations(series_id,language,title,overview) VALUES(?,?,?,?)",
            params![series_id, language, title, overview],
        )
        .await?;
    }
    Ok(true)
}

/// Facts only: shared by catalog add and refresh, without touching the episode graph.
/// All validation and adoption conflicts precede the single write.
pub(crate) async fn series_facts(
    c: &Connection,
    id: i64,
    detail: &SeriesDetails,
    replace: bool,
) -> Result<bool> {
    // Callers validate the whole document before graph/create work; only clone
    // scalar/set facts here, not the potentially 10,000-episode graph.
    use crate::metadata::{canonical_country, canonical_scalar, canonical_set};
    if detail
        .runtime
        .is_some_and(|value| !(0..=crate::metadata::MAX_SERIES_RUNTIME_MINUTES).contains(&value))
        || detail
            .original_language
            .is_some_and(|v| !(0..=crate::languages::MAX_TV_LANGUAGE).contains(&v))
        || detail
            .status
            .as_deref()
            .is_some_and(|v| !matches!(v, "deleted" | "continuing" | "ended" | "upcoming"))
    {
        return Err(Error::Conflict);
    }
    let json_opt = |value: Result<Option<String>>| value.map(Value::from);
    let supplied: Vec<Value> = vec![
        detail.original_language.into(),
        canonical_scalar(detail.network.clone())
            .map_err(|_| Error::Conflict)?
            .into(),
        canonical_country(detail.original_country.clone())
            .map_err(|_| Error::Conflict)?
            .into(),
        detail.status.clone().into(),
        set_json(&canonical_set(detail.genres.clone()).map_err(|_| Error::Conflict)?)?,
        detail.runtime.into(),
        detail.imdb_id.clone().into(),
        detail.overview.clone().into(),
        detail.first_aired.clone().into(),
        detail.certification.clone().into(),
        detail.rating.into(),
        detail.tmdb_id.into(),
        detail
            .actors
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|_| Error::Conflict)?
            .into(),
        detail.tv_rage_id.into(),
        detail.tvmaze_id.into(),
        json_opt(
            detail
                .mal_ids
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|_| Error::Conflict),
        )?,
        json_opt(
            detail
                .anilist_ids
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|_| Error::Conflict),
        )?,
        detail.air_time.clone().into(),
        detail.last_aired.clone().into(),
        detail.original_title.clone().into(),
        detail.ratings_votes.into(),
        json_opt(
            detail
                .season_types
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|_| Error::Conflict),
        )?,
    ];
    let row = c.query("SELECT original_language,network,original_country,status,genres_json,runtime,imdb_id,overview,first_aired,certification,rating,tmdb_id,actors_json,tv_rage_id,tvmaze_id,mal_ids,anilist_ids,air_time,last_aired,original_title,ratings_votes,season_types_json FROM series WHERE id=?", [id]).await?.next().await?.ok_or(Error::TargetChanged)?;
    let mut changed = false;
    let mut values = Vec::with_capacity(supplied.len() + 1);
    for (i, incoming) in supplied.into_iter().enumerate() {
        let prior = row.get_value(i as i32)?;
        let value = if incoming == Value::Null || (i == 4 && same_set(&incoming, &prior)?) {
            prior.clone()
        } else {
            incoming
        };
        if !replace && prior != Value::Null && value != prior {
            return Err(Error::Conflict);
        }
        changed |= value != prior;
        values.push(value);
    }
    if changed {
        values.push(id.into());
        c.execute("UPDATE series SET original_language=?,network=?,original_country=?,status=?,genres_json=?,runtime=?,imdb_id=?,overview=?,first_aired=?,certification=?,rating=?,tmdb_id=?,actors_json=?,tv_rage_id=?,tvmaze_id=?,mal_ids=?,anilist_ids=?,air_time=?,last_aired=?,original_title=?,ratings_votes=?,season_types_json=? WHERE id=?",values).await?;
    }
    let translations_changed = match &detail.translations {
        Some(items) => series_translations_replace(c, id, items).await?,
        None => false,
    };
    if let (Some(images), Some(owner)) = (
        &detail.images,
        crate::artwork::ArtworkOwner::series(detail.tvdb_id),
    ) {
        crate::artwork::record_sources(c, owner, images).await?;
    }
    Ok(changed || translations_changed)
}

struct StoredEpisode {
    id: i64,
    season: i64,
    number: i64,
}
fn episode_facts(episode: &EpisodeDetails) -> Vec<Value> {
    vec![
        episode.title.clone().into(),
        episode.air_date.clone().into(),
        episode.air_date_utc.clone().into(),
        episode.absolute_episode_number.into(),
        episode.runtime.into(),
        episode.overview.clone().into(),
        episode.finale_type.clone().into(),
        episode.aired_after_season_number.into(),
        episode.aired_before_season_number.into(),
        episode.aired_before_episode_number.into(),
    ]
}
async fn series(c: &Connection, id: i64, detail: SeriesDetails) -> Result<u16> {
    let mut detail = detail.validated().map_err(|_| Error::Conflict)?;
    let row=c.query("SELECT l.monitor_new_items,s.episode_order,s.season_type FROM series s LEFT JOIN library_settings l ON l.series_id=s.id AND l.media_type='tv' WHERE s.id=?",[id]).await?.next().await?.ok_or(Error::TargetChanged)?;
    let new_policy = row.get::<Option<String>>(0)?;
    let stored_order = row.get::<String>(1)?;
    let stored_season_type = row.get::<String>(2)?;
    drop(row);
    let effective_season_type = if stored_season_type == "official" && stored_order == "dvd" {
        "dvd".to_owned()
    } else {
        stored_season_type
    };
    let dvd = effective_season_type == "dvd";
    if dvd && !detail.order_from_provider {
        detail.use_dvd().map_err(|_| Error::Conflict)?;
    }
    let incoming_seasons = detail.seasons.iter().copied().collect::<BTreeSet<_>>();
    let incoming_ids = detail
        .episodes
        .iter()
        .map(|episode| episode.tvdb_id)
        .collect::<BTreeSet<_>>();
    let mut seasons = BTreeMap::new();
    let mut rows = c
        .query(
            "SELECT number,monitored FROM seasons WHERE series_id=? ORDER BY number LIMIT 1001",
            [id],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        seasons.insert(row.get::<i64>(0)?, row.get::<i64>(1)?);
    }
    drop(rows);
    if seasons.len() > MAX_SEASONS {
        return Err(Error::Conflict);
    }
    let mut old = BTreeMap::new();
    let mut rows=c.query("SELECT id,tvdb_id,season,number FROM episodes WHERE series_id=? ORDER BY id LIMIT 10001",[id]).await?;
    while let Some(row) = rows.next().await? {
        let external = row.get::<Option<i64>>(1)?.ok_or(Error::Conflict)?;
        let value = StoredEpisode {
            id: row.get(0)?,
            season: row.get(2)?,
            number: row.get(3)?,
        };
        if old.insert(external, value).is_some() || old.len() > MAX_EPISODES {
            return Err(Error::Conflict);
        }
    }
    drop(rows);
    let removed = old
        .iter()
        .filter_map(|(external, stored)| (!incoming_ids.contains(external)).then_some(stored.id))
        .collect::<Vec<_>>();
    let mut moves = Vec::new();
    for episode in &detail.episodes {
        if let Some(stored) = old.get(&episode.tvdb_id)
            && (stored.season != episode.season || stored.number != episode.number)
        {
            moves.push(stored.id);
        }
    }
    // Completed receipts outlive episodes. Active transfers and immutable blocklist
    // targets still need the live row; never cascade away a pending import member.
    if !removed.is_empty() || !moves.is_empty() {
        let row = c.query(
            "WITH removed AS (SELECT value AS id FROM json_each(?1)),
                  affected AS (SELECT id FROM removed UNION SELECT value FROM json_each(?2))
             SELECT 1 FROM blocklist_episodes WHERE episode_id IN removed
             UNION ALL SELECT 1 FROM downloaded_scan_child_episodes m
                 JOIN downloaded_scan_reserved_children c ON c.id=m.child_id WHERE m.episode_id IN affected
             UNION ALL SELECT 1 FROM operations o JOIN import_journal j ON j.operation_id=o.id
                 WHERE j.phase NOT IN ('preview','complete') AND (o.episode_id IN affected OR
                    o.id IN (SELECT operation_id FROM operation_episodes WHERE episode_id IN affected))
             LIMIT 1",
            params![serde_json::to_string(&removed).unwrap(),serde_json::to_string(&moves).unwrap()]
        ).await?.next().await?;
        if row.is_some() {
            return Err(Error::Conflict);
        }
    }
    // Enforce global catalog ownership even where a legacy database has a nonunique index.
    let ids = incoming_ids.iter().copied().collect::<Vec<_>>();
    for chunk in ids.chunks(200) {
        let mut rows = c
            .query(
                &format!(
                    "SELECT tvdb_id,series_id FROM episodes WHERE tvdb_id IN ({}) LIMIT 201",
                    vec!["?"; chunk.len()].join(",")
                ),
                chunk
                    .iter()
                    .copied()
                    .map(Value::Integer)
                    .collect::<Vec<_>>(),
            )
            .await?;
        let mut seen = BTreeSet::new();
        while let Some(row) = rows.next().await? {
            if row.get::<i64>(1)? != id || !seen.insert(row.get::<i64>(0)?) {
                return Err(Error::Conflict);
            }
        }
    }
    let mut additions = Vec::new();
    for &number in &incoming_seasons {
        if let std::collections::btree_map::Entry::Vacant(e) = seasons.entry(number) {
            let monitored = if number == 0 {
                0
            } else {
                match new_policy.as_deref() {
                    Some("all") => 1,
                    Some("none") => 0,
                    _ => return Err(Error::Conflict),
                }
            };
            additions.push((number, monitored));
            e.insert(monitored);
        }
    }
    // All ambiguous identities and monitoring policy are checked before modifying any row.
    super::episode_order::record(c, id, &detail, &effective_season_type, dvd).await?;
    let facts_changed = series_facts(c, id, &detail, true).await?;
    let title_changed=c.execute("UPDATE series SET title=?1,year=COALESCE(?2,year) WHERE id=?3 AND (title IS NOT ?1 OR year IS NOT COALESCE(?2,year))",params![detail.title.as_str(),detail.year,id]).await?;
    let mut changed = u16::from(facts_changed || title_changed > 0);
    for (number, monitored) in additions {
        let title = detail.season_titles.get(&number).and_then(Option::as_deref);
        c.execute(
            "INSERT INTO seasons(series_id,number,monitored,title) VALUES(?,?,?,?)",
            params![id, number, monitored, title],
        )
        .await?;
        changed += 1;
    }
    for (&number, title) in &detail.season_titles {
        if let Some(title) = title.as_deref() {
            changed += c
                .execute(
                    "UPDATE seasons SET title=?1 WHERE series_id=?2 AND number=?3 AND title IS NOT ?1",
                    params![title, id, number],
                )
                .await? as u16;
        }
    }
    // Delete only catalog rows. Shared and detached files stay with their owner.
    for episode_id in removed {
        c.execute(
            "UPDATE snapshot_history_failures SET allowed_at=unixepoch() WHERE allowed_at IS NULL AND episode_id=?",
            [episode_id],
        )
        .await?;
        changed += c
            .execute("DELETE FROM episodes WHERE id=?", [episode_id])
            .await? as u16;
    }
    // Free every moving slot before assigning any of them, including swaps.
    // As in episode_order::select, provider numbers fit in a signed 32-bit integer.
    for episode_id in moves {
        c.execute(
            "UPDATE episodes SET number=number+2147483648 WHERE id=?",
            [episode_id],
        )
        .await?;
    }
    for episode in &detail.episodes {
        let mut facts = episode_facts(episode);
        if let Some(stored) = old.get(&episode.tvdb_id) {
            facts.extend([stored.id, episode.season, episode.number].map(Value::Integer));
            changed+=c.execute("UPDATE episodes SET season=?12,number=?13,title=?1,air_date=COALESCE(?2,air_date),air_date_utc=COALESCE(?3,air_date_utc),absolute_episode_number=COALESCE(?4,absolute_episode_number),runtime=COALESCE(?5,runtime),overview=COALESCE(?6,overview),finale_type=COALESCE(?7,finale_type),aired_after_season_number=COALESCE(?8,aired_after_season_number),aired_before_season_number=COALESCE(?9,aired_before_season_number),aired_before_episode_number=COALESCE(?10,aired_before_episode_number) WHERE id=?11 AND (season IS NOT ?12 OR number IS NOT ?13 OR title IS NOT ?1 OR air_date IS NOT COALESCE(?2,air_date) OR air_date_utc IS NOT COALESCE(?3,air_date_utc) OR absolute_episode_number IS NOT COALESCE(?4,absolute_episode_number) OR runtime IS NOT COALESCE(?5,runtime) OR overview IS NOT COALESCE(?6,overview) OR finale_type IS NOT COALESCE(?7,finale_type) OR aired_after_season_number IS NOT COALESCE(?8,aired_after_season_number) OR aired_before_season_number IS NOT COALESCE(?9,aired_before_season_number) OR aired_before_episode_number IS NOT COALESCE(?10,aired_before_episode_number))",facts).await? as u16;
        } else {
            let monitored = if episode.number == 0 && episode.season != 1 {
                0
            } else {
                *seasons.get(&episode.season).ok_or(Error::Conflict)?
            };
            let mut values = vec![
                id.into(),
                episode.tvdb_id.into(),
                episode.season.into(),
                episode.number.into(),
                monitored.into(),
            ];
            values.extend(facts);
            c.execute(&crate::db::resource_ids::insert_sql("episodes", "series_id,tvdb_id,season,number,monitored,title,air_date,air_date_utc,absolute_episode_number,runtime,overview,finale_type,aired_after_season_number,aired_before_season_number,aired_before_episode_number", "?,?,?,?,?,?,?,?,?,?,?,?,?,?,?"),values).await?;
            changed += 1;
        }
    }
    for number in seasons.keys().filter(|n| !incoming_seasons.contains(n)) {
        changed += c
            .execute(
                "DELETE FROM seasons WHERE series_id=? AND number=?",
                params![id, *number],
            )
            .await? as u16;
    }
    crate::artwork::record_tv_sources(c, id, &detail).await?;
    // A complete replacement can touch both old and new catalogs. The command
    // receipt is bounded to one catalog (migration 0021).
    Ok(changed.min((MAX_SEASONS + MAX_EPISODES + 1) as u16))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn autotag_adoption_checks_all_facts_before_writes() {
        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                std::fs::remove_dir_all(&self.0).unwrap();
            }
        }
        let scratch =
            Scratch(std::env::temp_dir().join(format!("autotag-facts-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir(&scratch.0).unwrap();
        let db = crate::db::Database::open_local(scratch.0.join("db"))
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        c.execute_batch("INSERT INTO series(id,tvdb_id,title,path) VALUES(1,1,'TV','/tv'); INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(1,1,'Movie');").await.unwrap();
        let tv: SeriesDetails = serde_json::from_value(json!({"tvdb_id":1,"title":"TV","runtime":0,"seasons":[],"episodes":[],"network":"Network","original_country":"isl","status":"continuing","genres":["Drama","drama"]})).unwrap();
        let film: MovieDetails = serde_json::from_value(json!({"tmdb_id":1,"title":"Movie","runtime":0,"studio":"Studio","genres":["Drama","drama"],"keywords":[]})).unwrap();
        let tx = c.transaction().await.unwrap();
        assert!(series_facts(&tx, 1, &tv, false).await.unwrap());
        assert!(movie_facts(&tx, 1, &film, false).await.unwrap());
        tx.commit().await.unwrap();
        let mut tv = tv;
        let mut film = film;
        tv.genres = Some(vec!["DRAMA".into()]);
        film.genres = tv.genres.clone();
        assert!(!series_facts(&c, 1, &tv, false).await.unwrap());
        assert!(!movie_facts(&c, 1, &film, false).await.unwrap());
        // Sparse facts retain everything; zero is concrete, not absent.
        let sparse: MovieDetails =
            serde_json::from_value(json!({"tmdb_id":1,"title":"Movie"})).unwrap();
        assert!(!movie_facts(&c, 1, &sparse, false).await.unwrap());
        let mut extras = sparse.description.clone();
        extras.kodi_json = Some(json!({"tagline":"Hello","top250":123}).to_string());
        assert!(description_replace(&c, 1, &extras).await.unwrap());
        extras.kodi_json = Some(json!({"countries":["Iceland"]}).to_string());
        assert!(description_replace(&c, 1, &extras).await.unwrap());
        assert!(!description_replace(&c, 1, &extras).await.unwrap());
        let stored: String = c
            .query("SELECT kodi_json FROM movie_metadata WHERE id=1", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&stored).unwrap(),
            json!({"tagline":"Hello","top250":123,"countries":["Iceland"]})
        );
        for empty_prior in [false, true] {
            c.execute(
                "UPDATE series SET genres_json=?",
                [if empty_prior { "[]" } else { "[\"Drama\"]" }],
            )
            .await
            .unwrap();
            c.execute(
                "UPDATE movie_metadata SET genres_json=?",
                [if empty_prior { "[]" } else { "[\"Drama\"]" }],
            )
            .await
            .unwrap();
            let incoming = if empty_prior {
                vec!["Drama".into()]
            } else {
                vec![]
            };
            tv.genres = Some(incoming.clone());
            film.genres = Some(incoming);
            // Earlier NULL language could fill, but a later set conflict must prevent it.
            tv.original_language = Some(0);
            film.original_language = Some(0);
            let tx = c.transaction().await.unwrap();
            assert_eq!(series_facts(&tx, 1, &tv, false).await, Err(Error::Conflict));
            assert_eq!(
                movie_facts(&tx, 1, &film, false).await,
                Err(Error::Conflict)
            );
            for table in ["series", "movie_metadata"] {
                let row = tx
                    .query(
                        &format!("SELECT original_language FROM {table} WHERE id=1"),
                        (),
                    )
                    .await
                    .unwrap()
                    .next()
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    row.get_value(0).unwrap(),
                    Value::Null,
                    "preflight, before rollback"
                );
            }
            tx.rollback().await.unwrap();
        }
        // Runtime is a concrete adoption fact, including zero. Detect a late conflict
        // before filling any earlier NULL scalar; sparse updates retain the known runtime.
        let mut runtime_only: SeriesDetails = serde_json::from_value(json!({"tvdb_id":1,"title":"TV","seasons":[],"episodes":[],"runtime":45,"original_language":0})).unwrap();
        assert_eq!(
            series_facts(&c, 1, &runtime_only, false).await,
            Err(Error::Conflict)
        );
        let unchanged = c
            .query(
                "SELECT runtime,original_language FROM series WHERE id=1",
                (),
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(unchanged.get::<i64>(0).unwrap(), 0);
        assert_eq!(unchanged.get_value(1).unwrap(), Value::Null);
        runtime_only.runtime = None;
        runtime_only.original_language = None;
        assert!(!series_facts(&c, 1, &runtime_only, true).await.unwrap());
        runtime_only.runtime = Some(crate::metadata::MAX_SERIES_RUNTIME_MINUTES + 1);
        assert_eq!(
            series_facts(&c, 1, &runtime_only, true).await,
            Err(Error::Conflict)
        );
        // Keywords [] is equally concrete; a late conflict blocks an earlier NULL fill.
        film.genres = None;
        film.keywords = Some(vec!["New".into()]);
        film.runtime = None;
        assert_eq!(movie_facts(&c, 1, &film, false).await, Err(Error::Conflict));
        assert_eq!(
            c.query("SELECT original_language FROM movie_metadata", ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get_value(0)
                .unwrap(),
            Value::Null
        );
        // A late malformed keyword cannot update runtime or aliases first.
        film.genres = None;
        film.keywords = Some(vec!["bad\0".into()]);
        film.runtime = Some(10080);
        film.alternative_titles = Some(vec!["Never inserted".into()]);
        let tx = c.transaction().await.unwrap();
        assert_eq!(movie_facts(&tx, 1, &film, true).await, Err(Error::Conflict));
        assert_eq!(
            tx.query("SELECT runtime FROM movie_metadata", ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            0
        );
        tx.rollback().await.unwrap();
        film.keywords = Some(vec![]);
        assert!(movie_facts(&c, 1, &film, true).await.unwrap());
        assert_eq!(
            c.query("SELECT runtime FROM movie_metadata", ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            10080
        );
        // Scalar adoption conflicts do not replace existing facts either.
        tv.genres = None;
        tv.network = Some("Other".into());
        film.studio = Some("Other".into());
        assert_eq!(series_facts(&c, 1, &tv, false).await, Err(Error::Conflict));
        assert_eq!(movie_facts(&c, 1, &film, false).await, Err(Error::Conflict));
    }
}
