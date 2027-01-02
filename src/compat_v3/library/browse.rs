//! Same authorized, read-only host browser as the native filesystem API.
//! The application mount selects the extensions for recursive media lookup.
use super::*;
use crate::filesystem as fs;
use axum::extract::Query;

fn entry(e: fs::FilesystemEntry) -> Value {
    json!({"type":e.r#type,"name":e.name,"path":e.path,"extension":e.extension,
        "size":e.size,"lastModified":e.last_modified})
}

pub(super) async fn contents(raw: RawQuery) -> Result {
    let mut q = Selectors::new(raw)?;
    let input = fs::FilesystemLookup {
        path: q.single("path")?,
        include_files: q.boolean("includeFiles")?,
        allow_folders_without_trailing_slashes: q.boolean("allowFoldersWithoutTrailingSlashes")?,
    };
    q.finish()?;
    let Json(tree) = fs::contents(Ok(Query(input)))
        .await
        .map_err(Failure::native)?;
    Ok(Json(json!({"path":tree.path,"parent":tree.parent,
        "directories":tree.directories.into_iter().map(entry).collect::<Vec<_>>(),
        "files":tree.files.into_iter().map(entry).collect::<Vec<_>>()})))
}

fn required_path(raw: RawQuery) -> Result<String> {
    let mut q = Selectors::new(raw)?;
    let path = q.single("path")?.ok_or_else(invalid)?;
    q.finish()?;
    Ok(path)
}

pub(super) async fn kind(raw: RawQuery) -> Result {
    let Json(kind) = fs::entity_type(Ok(Query(fs::FilesystemPath {
        require_directory: false,
        path: required_path(raw)?,
    })))
    .await
    .map_err(Failure::native)?;
    Ok(Json(json!(kind)))
}

pub(super) async fn media(State(app): State<Application>, raw: RawQuery) -> Result {
    let Json(tree) = fs::media_files(Ok(Query(fs::FilesystemMediaQuery {
        path: required_path(raw)?,
        media_type: app.domain,
    })))
    .await
    .map_err(Failure::native)?;
    let files = tree
        .files
        .into_iter()
        .map(|f| json!({"path":f.path,"relativePath":f.relative_path,"name":f.name}))
        .collect();
    Ok(Json(Value::Array(files)))
}

// These IDs belong to a read-only directory snapshot. No write route accepts
// them as a file identity. Fail closed on a collision inside one response.
pub(super) fn snapshot_id(path: &str, seen: &mut BTreeSet<i32>) -> Result<i32> {
    let digest = ring::digest::digest(&ring::digest::SHA256, path.as_bytes());
    let id = (i32::from_be_bytes(digest.as_ref()[..4].try_into().map_err(|_| unavailable())?)
        & i32::MAX)
        .max(1);
    if !seen.insert(id) {
        return Err(Failure::conflict(
            "Two files in this folder share an ID; narrow the folder and try again",
        ));
    }
    Ok(id)
}

pub(super) async fn extras(State(app): State<Application>, raw: RawQuery) -> Result {
    let mut q = Selectors::new(raw)?;
    let movie = positive(&q.single("movieId")?.ok_or_else(invalid)?)?;
    q.finish()?;
    use crate::media_files::extras::{recorded_movie_file, scan};
    let c = app.db.connect().await?;
    let mut rows = c.query("SELECT m.path,f.id,f.path FROM movies m LEFT JOIN movie_files f ON f.movie_id=m.id WHERE m.id=?",[movie]).await?;
    let row = rows.next().await?.ok_or_else(missing)?;
    // movie_files.movie_id is unique. Read the joined columns before
    // advancing the libSQL cursor, which invalidates its current row.
    let file = row.get::<Option<i64>>(1)?.map(wire_id).transpose()?;
    let root = row.get::<String>(0)?;
    let media = row.get::<Option<String>>(2)?;
    drop(rows);
    let mut rows = c.query(
        "SELECT path FROM metadata_files WHERE media_type='movies' AND owner_id=?1 AND retired=0 AND sha256 IS NOT NULL
         UNION SELECT json_extract(j.value,'$.new') FROM rename_items r,json_each(r.sidecars_json) j
         WHERE r.movie_id=?1 AND r.kind='file' AND r.file_id=?2 AND r.new_path=?3 AND r.state='committed'
         LIMIT ?4",
        libsql::params![movie, file, media.as_deref(), MAX_ITEMS as i64 + 1],
    ).await?;
    let mut extras = BTreeMap::new();
    while let Some(row) = rows.next().await? {
        let path = row.get::<String>(0)?;
        if let Some(item) = recorded_movie_file(&root, &path) {
            extras.insert(path, item);
        }
        if extras.len() > MAX_ITEMS {
            return Err(too_large());
        }
    }
    drop(rows);
    if let Some(id) = file {
        for item in crate::media_files::extras::inventory::read(&c, app.domain, i64::from(id))
            .await
            .map_err(|_| unavailable())?
        {
            let path = std::path::Path::new(&root).join(&item.relative_path);
            extras.insert(path.to_str().ok_or_else(unavailable)?.to_owned(), item);
        }
    }
    drop(c);
    // Disk discovery supplements the persisted inventory; it cannot invalidate it.
    if app.db.permits_local_imports()
        && let Some(media) = media
        && let Ok(discovered) = scan(&app.db, app.domain, &root, &media, true).await
    {
        for item in discovered {
            let path = std::path::Path::new(&root).join(&item.relative_path);
            extras.insert(path.to_str().ok_or_else(unavailable)?.to_owned(), item);
        }
    }
    let mut seen = BTreeSet::new();
    let mut out = Output::default();
    for (path, item) in extras {
        let id = snapshot_id(&path, &mut seen)?;
        out.push(json!({"id":id,"movieId":movie,"movieFileId":file,"relativePath":item.relative_path,"type":item.kind,"extension":item.extension,"languageTags":item.language_tags,"title":null}))?;
    }
    out.finish(None)
}
