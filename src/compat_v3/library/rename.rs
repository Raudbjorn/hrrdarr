//! Read-only naming plans. A rendered name grants no permission to move files.
use super::*;
use crate::naming::{movie_preview, plan};

pub(super) async fn folder(
    State(app): State<Application>,
    Path(raw): Path<String>,
    query: RawQuery,
) -> Result {
    Selectors::new(query)?.finish()?;
    let id = i64::from(positive(&raw)?);
    let plan = plan::compute_folders(&app.db, app.domain, vec![id], false)
        .await
        .map_err(Failure::native)?;
    let item = plan.folders.first().ok_or_else(missing)?;
    let path = if item.unchanged {
        &item.old_abs
    } else {
        item.new_abs
            .as_ref()
            .ok_or(Failure::new(StatusCode::UNPROCESSABLE_ENTITY))?
    };
    let folder = std::path::Path::new(path)
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(unavailable)?;
    Ok(Json(json!({"folder":folder})))
}

pub(super) async fn bulk(State(app): State<Application>, query: RawQuery) -> Result {
    let mut q = Selectors::new(query)?;
    let ids = q.ids("seriesIds")?.ok_or_else(invalid)?;
    q.finish()?;
    if ids.is_empty() || ids.len() > plan::MAX_OWNERS {
        return Err(invalid());
    }
    tv(&app, ids, None).await
}

pub(super) async fn one(State(app): State<Application>, query: RawQuery) -> Result {
    let mut q = Selectors::new(query)?;
    let key = if app.is_tv() { "seriesId" } else { "movieId" };
    let id = i64::from(positive(&q.single(key)?.ok_or_else(invalid)?)?);
    if app.is_tv() {
        let season = q
            .single("seasonNumber")?
            .map(|v| parse_id(&v))
            .transpose()?;
        if season.is_some_and(|n| n < 0) {
            return Err(invalid());
        }
        q.finish()?;
        return tv(&app, vec![id], season.map(i64::from)).await;
    }
    q.finish()?;
    let plan = movie_preview::compute(&app.db, vec![id])
        .await
        .map_err(Failure::native)?;
    let mut output = Output::default();
    for item in plan.items {
        // A file without a name to rename it to is not a rename; the others still are.
        let (Some(existing), Some(new)) = (item.existing_path, item.new_path) else {
            continue;
        };
        output.push(
            json!({"id":wire_id(item.movie_file_id)?,"movieId":wire_id(item.movie_id)?,
            "movieFileId":wire_id(item.movie_file_id)?,"existingPath":existing,"newPath":new}),
        )?;
    }
    output.finish(None)
}
async fn tv(app: &Application, series: Vec<i64>, season: Option<i64>) -> Result {
    let mut plan = plan::compute_tv(&app.db, series, season, None, false)
        .await
        .map_err(Failure::native)?;
    plan.files.sort_by(|a, b| {
        (
            a.series_id,
            std::cmp::Reverse(a.season),
            &a.episode_numbers,
            a.file_id,
        )
            .cmp(&(
                b.series_id,
                std::cmp::Reverse(b.season),
                &b.episode_numbers,
                b.file_id,
            ))
    });
    let mut output = Output::default();
    for f in plan.files {
        // Only renames that can run are listed. One file that cannot be named, or whose name is
        // taken, must not hide the rest of the series.
        if f.status != Some(plan::RenameStatus::Change) {
            continue;
        }
        let existing = plan::relative(&f.root, &f.old_abs);
        let new = f
            .new_abs
            .as_deref()
            .and_then(|p| plan::relative(&f.root, p));
        let (Some(existing), Some(new), Some(season)) = (existing, new, f.season) else {
            continue;
        };
        let episodes = f
            .episode_numbers
            .into_iter()
            .map(wire_id)
            .collect::<Result<Vec<_>>>()?;
        output.push(json!({"id":wire_id(f.file_id)?,"seriesId":wire_id(f.series_id)?,"episodeFileId":wire_id(f.file_id)?,
            "seasonNumber":wire_id(season)?,"episodeNumbers":episodes,"existingPath":existing,"newPath":new}))?;
    }
    output.finish(None)
}
