//! Project the native read-only companion scan onto the movie V3 mount.
use super::*;
use std::collections::BTreeSet;

// These IDs belong to a read-only directory snapshot. No write route accepts
// them as a file identity. Fail closed on a collision inside one response.
fn snapshot_id(path: &str, seen: &mut BTreeSet<i32>) -> Result<i32> {
    let digest = ring::digest::digest(&ring::digest::SHA256, path.as_bytes());
    let id = (i32::from_be_bytes(digest.as_ref()[..4].try_into().map_err(|_| unavailable())?)
        & i32::MAX)
        .max(1);
    if !seen.insert(id) {
        return Err(Failure(StatusCode::CONFLICT));
    }
    Ok(id)
}

pub(in crate::v3) async fn extras(State(app): State<Application>, raw: RawQuery) -> Result {
    let mut q = Selectors::new(raw)?;
    let movie = positive(&q.single("movieId")?.ok_or_else(invalid)?)?;
    q.finish()?;
    if !app.db.permits_local_imports() {
        return Err(unavailable());
    }
    let c = app.db.connect().await?;
    let mut rows = c.query("SELECT m.path,f.id,f.path FROM movies m LEFT JOIN movie_files f ON f.movie_id=m.id WHERE m.id=?",[movie]).await?;
    let row = rows.next().await?.ok_or_else(missing)?;
    // movie_files.movie_id is unique. Read the joined columns before
    // advancing the libSQL cursor, which invalidates its current row.
    let Some(file) = row.get::<Option<i64>>(1)? else {
        return Ok(Json(json!([])));
    };
    let root = row.get::<String>(0)?;
    let media = row.get::<String>(2)?;
    drop(rows);
    drop(c);
    let extras = crate::media_files::extras::scan(&app.db, app.domain, &root, &media)
        .await
        .map_err(|e| Failure(e.into_response().status()))?;
    let mut seen = BTreeSet::new();
    let mut out = Output::default();
    for item in extras {
        let path = std::path::Path::new(&root).join(&item.relative_path);
        let id = snapshot_id(path.to_str().ok_or_else(unavailable)?, &mut seen)?;
        out.push(json!({"id":id,"movieId":movie,"movieFileId":wire_id(file)?,"relativePath":item.relative_path,"type":item.kind,"extension":item.extension,"languageTags":item.language_tags,"title":null}))?;
    }
    out.finish(None)
}
