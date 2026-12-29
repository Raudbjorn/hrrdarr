//! Use the same selected episode and movie resources as the library routes.
use super::*;
use crate::calendar;
use crate::wanted::{self, WantedKind};
use axum::extract::Path;

#[derive(Default)]
struct Includes {
    series: bool,
    file: bool,
    images: bool,
}
fn flag(args: &mut Args, key: &str, default: bool) -> Result<bool> {
    match args.take(key) {
        Some(v) if v.eq_ignore_ascii_case("true") => Ok(true),
        Some(v) if v.eq_ignore_ascii_case("false") => Ok(false),
        Some(_) => Err(bad()),
        None => Ok(default),
    }
}
async fn project(app: &Application, ids: Vec<i64>, includes: Includes) -> Result<Vec<Value>> {
    if ids.is_empty() {
        return Ok(vec![]);
    }
    let mut indexed = BTreeMap::new();
    for ids in ids.chunks(NATIVE_PAGE) {
        let records = if app.is_tv() {
            library::schedule::selected_episodes(
                app,
                ids.to_vec(),
                crate::episodes::Includes {
                    include_series: includes.series,
                    include_episode_file: includes.file,
                    include_images: includes.images,
                },
            )
            .await?
        } else {
            library::schedule::members(app, ids.to_vec()).await?
        };
        for record in records {
            indexed.insert(record["id"].as_i64().ok_or_else(unavailable)?, record);
        }
    }
    // A concurrent removal must not produce a deceptively shorter page.
    ids.into_iter()
        .map(|id| indexed.remove(&id).ok_or_else(unavailable))
        .collect()
}
pub(super) async fn episode(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: Filters,
) -> Result {
    Args::new(query)?.finish()?;
    let id = parse_id(&raw)?;
    if id <= 0 {
        return Err(bad());
    }
    let mut rows = library::schedule::selected_episodes(
        &app,
        vec![id.into()],
        crate::episodes::Includes {
            include_series: true,
            include_episode_file: true,
            include_images: true,
        },
    )
    .await?;
    Ok(Json(rows.pop().ok_or_else(missing)?))
}
pub(super) async fn calendar(State(app): State<Application>, query: Filters) -> Result {
    let mut args = Args::new(query)?;
    let includes = if app.is_tv() {
        Includes {
            series: flag(&mut args, "includeSeries", false)?,
            file: flag(&mut args, "includeEpisodeFile", false)?,
            images: flag(&mut args, "includeEpisodeImages", false)?,
        }
    } else {
        Includes::default()
    };
    let today = chrono::Utc::now().date_naive();
    let start = args.take("start").unwrap_or_else(|| today.to_string());
    let end = args
        .take("end")
        .unwrap_or_else(|| (today + chrono::Days::new(2)).to_string());
    let unmonitored = flag(&mut args, "unmonitored", false)?;
    let tags = args.take("tags");
    args.finish()?;
    let raw = {
        let mut params = url::form_urlencoded::Serializer::new(String::new());
        params
            .append_pair("start", &start)
            .append_pair("end", &end)
            .append_pair("unmonitored", if unmonitored { "true" } else { "false" });
        if let Some(tags) = tags.filter(|s| !s.is_empty()) {
            params.append_pair("tags", &tags);
        }
        params.finish()
    };
    let ids = calendar::ordered_targets(&app.db, app.domain, &raw)
        .await
        .map_err(Failure::native)?;
    Ok(Json(Value::Array(project(&app, ids, includes).await?)))
}
pub(super) async fn wanted(
    State(app): State<Application>,
    path: MatchedPath,
    query: Filters,
) -> Result {
    let mut args = Args::new(query)?;
    let cutoff = super::route(&path).ends_with("/cutoff");
    let kind = if cutoff {
        WantedKind::Cutoff
    } else {
        WantedKind::Missing
    };
    let includes = if app.is_tv() {
        Includes {
            series: flag(&mut args, "includeSeries", false)?,
            file: cutoff && flag(&mut args, "includeEpisodeFile", false)?,
            images: flag(&mut args, "includeImages", false)?,
        }
    } else {
        Includes::default()
    };
    let monitored = if flag(&mut args, "monitored", true)? {
        "monitored"
    } else {
        "unmonitored"
    };
    args.0
        .entry("sortDirection".into())
        .or_insert_with(|| "ascending".into());
    let mut page = Page::new(
        &mut args,
        false,
        if app.is_tv() {
            "episodes.airDateUtc"
        } else {
            "movieMetadata.sortTitle"
        },
    )?;
    args.finish()?;
    // Upstream accepts a key with or without its table and ignores keys it cannot sort by.
    let keys: &[(&str, &str)] = if app.is_tv() {
        &[
            ("episodes.airDateUtc", "air_date"),
            ("episodes.lastSearchTime", "last_search"),
            ("series.sortTitle", "series_title"),
        ]
    } else {
        &[
            ("movieMetadata.sortTitle", "title"),
            ("movieMetadata.digitalRelease", "digital_release"),
            ("movieMetadata.inCinemas", "in_cinemas"),
            ("movieMetadata.physicalRelease", "physical_release"),
            ("movieMetadata.year", "year"),
            ("movies.lastSearchTime", "last_search"),
        ]
    };
    let (key, sort) = keys
        .iter()
        .find(|(key, _)| {
            key.eq_ignore_ascii_case(&page.sort)
                || key
                    .rsplit('.')
                    .next()
                    .is_some_and(|bare| bare.eq_ignore_ascii_case(&page.sort))
        })
        .unwrap_or(&keys[0]);
    page.sort = (*key).into();
    let direction = if page.asc { "asc" } else { "desc" };
    let raw = format!(
        "monitored={monitored}&sort={sort}&direction={direction}&offset={}",
        page.offset
    );
    let (total, ids) = wanted::ordered_targets(&app.db, app.domain, kind, &raw, page.wanted())
        .await
        .map_err(Failure::native)?;
    let records = project(&app, ids, includes).await?;
    Ok(Json(
        json!({"page":page.number,"pageSize":page.limit,"sortKey":page.sort,
        "sortDirection":if page.asc{"ascending"}else{"descending"},"totalRecords":wire_id(total)?,"records":records}),
    ))
}
