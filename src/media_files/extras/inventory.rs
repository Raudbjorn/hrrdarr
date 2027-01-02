//! Durable, title-relative inventory. Scans and imports collect disk evidence before opening
//! the writer. A whole-folder move keeps these paths, a file move follows its journal.
use super::*;
use std::collections::BTreeMap;

const TABLES: [&str; 2] = ["subtitle_files", "other_extra_files"];

fn table(item: &ExtraFileKind) -> &'static str {
    if *item == ExtraFileKind::Subtitle {
        TABLES[0]
    } else {
        TABLES[1]
    }
}

enum Association {
    File(i64),
    Movie(i64),
}

fn movie_level(path: &str, kind: &ExtraFileKind) -> bool {
    MOVIE_UNASSOCIATED_EXTRAS.contains(&path.to_ascii_lowercase().as_str())
        || *kind == ExtraFileKind::Subtitle
            && path.split_once('/').is_some_and(|(dir, _)| {
                MOVIE_SUBTITLE_SUBDIRS.contains(&dir.to_ascii_lowercase().as_str())
            })
}

async fn store(
    c: &Connection,
    d: &Domain,
    association: Association,
    path: &str,
    size: Option<i64>,
    kind: &ExtraFileKind,
) -> libsql::Result<()> {
    let extension = format!(".{}", path.rsplit('.').next().unwrap_or_default());
    let (source, id) = match association {
        Association::File(id) => (
            format!(
                "{},id,?1,?2,?3,1,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP FROM {} WHERE id=?4",
                d.owner, d.table
            ),
            id,
        ),
        Association::Movie(owner) => (
            "?4,NULL,?1,?2,?3,1,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP".to_owned(),
            owner,
        ),
    };
    let sql = format!(
        "INSERT INTO {table}(media_type,{owner},{file},relative_path,extension,size,locally_discovered,added,last_updated)
         SELECT '{media}',{source}
         ON CONFLICT({owner},relative_path) WHERE media_type='{media}' DO UPDATE
         SET {file}=excluded.{file},size=coalesce(excluded.size,{table}.size),last_updated=CURRENT_TIMESTAMP",
         table=table(kind), owner=d.owner, file=d.target, media=d.name
    );
    c.execute(&sql, params![path, extension, size, id]).await?;
    Ok(())
}

pub(crate) async fn read(c: &Connection, media: MediaDomain, id: i64) -> Result<Vec<ExtraFile>> {
    let d = domain(crate::import_policy::domain(media))?;
    let Some(file) = c
        .query(
            &format!("SELECT {},path FROM {} WHERE id=?", d.owner, d.table),
            [id],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(vec![]);
    };
    let owner: i64 = file.get(0)?;
    let path: String = file.get(1)?;
    let video_stem = DiskPath::new(&path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let mut items = vec![];
    for table in TABLES {
        let mut rows = c
            .query(
                &format!(
                    "SELECT relative_path,size,{file} IS NULL FROM {table}
        WHERE media_type='{media}' AND {owner}=?1 AND ({file}=?2 OR ({file} IS NULL AND ?3))
        ORDER BY relative_path LIMIT 20001",
                    file = d.target,
                    owner = d.owner,
                    media = d.name
                ),
                params![owner, id, media == MediaDomain::Movies],
            )
            .await?;
        while let Some(row) = rows.next().await? {
            if items.len() >= 20_000 {
                return Err(unavailable());
            }
            let rel: String = row.get(0)?;
            if !DiskPath::new(&rel)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                continue;
            }
            let Some((stem, ext)) = rel.rsplit_once('.') else {
                continue;
            };
            let kind = kind(&ext.to_ascii_lowercase()).unwrap_or(ExtraFileKind::Other);
            let shared = row.get::<i64>(2)? != 0;
            if shared && !movie_level(&rel, &kind) {
                continue;
            }
            let name = stem.rsplit('/').next().unwrap_or_default();
            let suffix = name
                .strip_prefix(video_stem)
                .and_then(|s| s.strip_prefix('.'))
                .unwrap_or_default();
            let mut item = describe(
                media,
                rel.clone(),
                kind,
                suffix,
                ext,
                row.get::<Option<i64>>(1)?.map(|n| n as u64),
            );
            if shared && item.kind == ExtraFileKind::Subtitle {
                item.language_tags = subtitle_languages_from_stem(media, name);
            }
            items.push(item);
        }
    }
    Ok(items)
}

// Mark/sweep within the caller's transaction preserves stable row IDs and
// snapshot metadata, including subtitles whose media file has not yet arrived.
async fn mark_pending(
    tx: &Connection,
    d: &Domain,
    id: i64,
    whole_title: bool,
) -> libsql::Result<()> {
    let key = if whole_title { d.owner } else { d.target };
    for table in TABLES {
        tx.execute(
            &format!("UPDATE {table} SET last_updated=NULL WHERE locally_discovered=1 AND media_type='{}' AND {key}=?",d.name),
            [id],
        )
        .await?;
    }
    Ok(())
}
async fn retire_missing(
    tx: &Connection,
    d: &Domain,
    id: i64,
    whole_title: bool,
) -> libsql::Result<()> {
    let key = if whole_title { d.owner } else { d.target };
    for table in TABLES {
        tx.execute(&format!("DELETE FROM {table} WHERE last_updated IS NULL AND locally_discovered=1 AND media_type='{}' AND {key}=?",d.name),[id]).await?;
    }
    Ok(())
}
pub(crate) async fn imported(
    db: &Database,
    c: &Connection,
    media: MediaDomain,
    root: &str,
    path: &str,
) -> Result<()> {
    let items = match scan(db, media, root, path, false).await {
        Ok(items) => items,
        // An ambiguous stem has no safe owner. A directory unavailable for a
        // supplementary listing must not strand a committed media transfer.
        Err(Error(_, reason @ ("extras_ambiguous" | "extras_scan_failed"), _)) => {
            tracing::warn!(
                reason,
                "unable to associate import companions; rescan required"
            );
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    let d = domain(crate::import_policy::domain(media))?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let row = tx
        .query(
            &format!(
                "SELECT f.id,o.id FROM {} f JOIN {} o ON f.{}=o.id WHERE f.path=? AND o.path=?",
                d.table, d.root, d.owner
            ),
            params![path, root],
        )
        .await?
        .next()
        .await?
        .ok_or_else(missing)?;
    let id = row.get(0)?;
    let owner = row.get(1)?;
    mark_pending(&tx, &d, id, false).await?;
    for item in items {
        store(
            &tx,
            &d,
            if media == MediaDomain::Movies && movie_level(&item.relative_path, &item.kind) {
                Association::Movie(owner)
            } else {
                Association::File(id)
            },
            &item.relative_path,
            item.size.map(|n| n as i64),
            &item.kind,
        )
        .await?;
    }
    retire_missing(&tx, &d, id, false).await?;
    tx.commit().await?;
    Ok(())
}

pub(crate) async fn renamed(
    tx: &Connection,
    media: MediaDomain,
    id: i64,
    root: &str,
    sidecars: &[crate::rename::fsops::Sidecar],
) -> libsql::Result<()> {
    let invalid = || libsql::Error::Misuse("invalid companion journal".into());
    let d = domain(crate::import_policy::domain(media)).map_err(|_| invalid())?;
    for side in sidecars {
        let relative = |s: &String| {
            DiskPath::new(s)
                .strip_prefix(root)
                .ok()
                .and_then(DiskPath::to_str)
                .map(str::to_owned)
                .ok_or_else(invalid)
        };
        let old = relative(&side.old)?;
        let new = relative(&side.new)?;
        let ext = new
            .rsplit_once('.')
            .ok_or_else(invalid)?
            .1
            .to_ascii_lowercase();
        let kind = kind(&ext).unwrap_or(ExtraFileKind::Other);
        let n = tx
            .execute(
                &format!(
                    "UPDATE {} SET relative_path=? WHERE {}=? AND relative_path=?",
                    table(&kind),
                    d.target
                ),
                params![new.clone(), id, old],
            )
            .await?;
        if n == 0 {
            store(tx, &d, Association::File(id), &new, None, &kind).await?
        }
    }
    Ok(())
}

pub(crate) async fn rescanned(
    c: &Connection,
    media: MediaDomain,
    owner: i64,
    root: &str,
    entries: Vec<(String, i64)>,
) -> Result<()> {
    let d = domain(crate::import_policy::domain(media))?;
    let policy = crate::import_policy::read(c, media)
        .await
        .map_err(|_| unavailable())?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    if tx
        .query(
            &format!("SELECT 1 FROM {} WHERE id=? AND path=?", d.root),
            params![owner, root],
        )
        .await?
        .next()
        .await?
        .is_none()
    {
        return Err(missing());
    }
    let mut stems = BTreeMap::new();
    let mut rows = tx
        .query(
            &format!(
                "SELECT f.id,f.path FROM {} f WHERE f.{}=? AND {} LIMIT 20001",
                d.table,
                d.owner,
                active_file_sql(d.name)
            ),
            [owner],
        )
        .await?;

    let mut count = 0;
    while let Some(r) = rows.next().await? {
        count += 1;
        if count > 20_000 {
            return Err(unavailable());
        }
        let id: i64 = r.get(0)?;
        let path: String = r.get(1)?;
        let Some((stem, _)) = path
            .strip_prefix(root)
            .and_then(|s| s.strip_prefix('/'))
            .and_then(|s| s.rsplit_once('.'))
        else {
            continue;
        };

        stems
            .entry(stem.to_string())
            .and_modify(|v| *v = None)
            .or_insert(Some(id));
    }
    drop(rows);
    mark_pending(&tx, &d, owner, true).await?;
    for (path, size) in entries {
        let Some((stem, ext)) = path.rsplit_once('.') else {
            continue;
        };
        let ext = ext.to_ascii_lowercase();
        let kind = match kind(&ext) {
            Some(k) => k,
            None if policy.extra_extensions().any(|s| s == ext) => ExtraFileKind::Other,
            None => continue,
        };
        // Import and rescan must agree even if movie.mkv shares a stem with movie.nfo.
        if media == MediaDomain::Movies && movie_level(&path, &kind) {
            store(&tx, &d, Association::Movie(owner), &path, Some(size), &kind).await?;
            continue;
        }
        // Match the longest stem in this directory. An ambiguous stem has no owner.
        let mut prefix = stem;
        let association = loop {
            if let Some(id) = stems.get(prefix) {
                break id.map(Association::File);
            }
            if prefix == stem
                && ext == "jpg"
                && let Some(base) = stem.strip_suffix("-thumb")
                && let Some(id) = stems.get(base)
            {
                break id.map(Association::File);
            }
            let Some((next, _)) = prefix.rsplit_once('.').filter(|(_, s)| !s.contains('/')) else {
                break None;
            };
            prefix = next;
        };
        if let Some(association) = association {
            store(&tx, &d, association, &path, Some(size), &kind).await?
        }
    }
    retire_missing(&tx, &d, owner, true).await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn companion_rescan_rolls_back_and_deletion_cascades_only_within_domain() {
        let tmp = std::env::temp_dir().join(format!("hrr-companions-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&tmp).unwrap();
        let db = Database::open_local(tmp.join("db")).await.unwrap();
        let c = db.connect().await.unwrap();
        c.execute_batch("INSERT INTO series(id,title,path) VALUES(1,'Series','/tv');
        INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'/tv/One.mkv'),(2,1,'/tv/One.Part.mkv');
        INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,10,'Film',2020);
        INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/film');
        INSERT INTO movie_files(id,movie_id,path) VALUES(1,1,'/film/One.mkv');").await.unwrap();
        for (media, root) in [(MediaDomain::Tv, "/tv"), (MediaDomain::Movies, "/film")] {
            rescanned(
                &c,
                media,
                1,
                root,
                vec![
                    ("One.en.srt".into(), 13),
                    ("One.nfo".into(), 20),
                    ("One.Part.is.srt".into(), 7),
                    ("Two.srt".into(), 1),
                ],
            )
            .await
            .unwrap();
            // A missing longer sibling on disk must never capture a different root's video.
            let items = read(&c, media, 1).await.unwrap();
            assert!(
                items
                    .iter()
                    .any(|i| i.relative_path == "One.en.srt" && i.size == Some(13))
            );
            assert!(items.iter().any(|i| i.relative_path == "One.nfo"));
        }
        assert_eq!(read(&c, MediaDomain::Tv, 1).await.unwrap().len(), 2);
        assert_eq!(
            read(&c, MediaDomain::Tv, 2).await.unwrap()[0].relative_path,
            "One.Part.is.srt"
        );
        assert!(
            rescanned(&c, MediaDomain::Tv, 1, "/tv", vec![("One.srt".into(), -1)])
                .await
                .is_err()
        );
        assert_eq!(read(&c, MediaDomain::Tv, 1).await.unwrap().len(), 2);
        c.execute("DELETE FROM episode_files WHERE id=1", ())
            .await
            .unwrap();
        assert!(read(&c, MediaDomain::Tv, 1).await.unwrap().is_empty());
        assert_eq!(read(&c, MediaDomain::Movies, 1).await.unwrap().len(), 3);
        rescanned(&c, MediaDomain::Movies, 1, "/film", vec![])
            .await
            .unwrap();
        assert!(read(&c, MediaDomain::Movies, 1).await.unwrap().is_empty());
        // The exact video wins even when the basename looks like a Kodi thumbnail.
        c.execute_batch("INSERT INTO episode_files(id,series_id,path) VALUES(3,1,'/tv/It.mkv'),(4,1,'/tv/It-thumb.mkv');").await.unwrap();
        rescanned(
            &c,
            MediaDomain::Tv,
            1,
            "/tv",
            vec![
                ("It.en.srt".into(), 1),
                ("It-thumb.srt".into(), 2),
                ("It-thumb.jpg".into(), 3),
            ],
        )
        .await
        .unwrap();
        let items = read(&c, MediaDomain::Tv, 3).await.unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].language_tags, ["en"]);
        let items = read(&c, MediaDomain::Tv, 4).await.unwrap();
        assert_eq!(items.len(), 2);
        assert!(items.iter().all(|item| item.language_tags.is_empty()));
        // The schema accepts one file per movie. Shared extras must survive its replacement.
        // Seed the title-owned NFO as import does, then rescan a video of the same name.
        c.execute(
            "UPDATE movie_files SET path='/film/movie.mkv' WHERE id=1",
            (),
        )
        .await
        .unwrap();
        store(
            &c,
            &domain("movies").unwrap(),
            Association::Movie(1),
            "movie.nfo",
            Some(4),
            &ExtraFileKind::Metadata,
        )
        .await
        .unwrap();
        rescanned(
            &c,
            MediaDomain::Movies,
            1,
            "/film",
            vec![
                ("poster.jpg".into(), 1),
                ("Subs/en.srt".into(), 2),
                ("movie.is.srt".into(), 3),
                ("movie.nfo".into(), 4),
            ],
        )
        .await
        .unwrap();
        assert_eq!(read(&c, MediaDomain::Movies, 1).await.unwrap().len(), 4);
        c.execute_batch("DELETE FROM movie_files WHERE id=1; INSERT INTO movie_files(id,movie_id,path) VALUES(2,1,'/film/Replacement.mkv');").await.unwrap();
        let items = read(&c, MediaDomain::Movies, 2).await.unwrap();
        assert_eq!(items.len(), 3);
        assert!(items.iter().any(|item| item.relative_path == "movie.nfo"));
        assert!(items.iter().any(|item| item.relative_path == "poster.jpg"));
        assert!(
            items
                .iter()
                .any(|item| item.relative_path == "Subs/en.srt" && item.language_tags == ["en"])
        );
        drop(c);
        drop(db);
        std::fs::remove_dir_all(tmp).unwrap();
    }
}
