//! Fresh schema constraints and pre-0294 upgrade/backfill/rollback checks for #895 metadata parity.
use hrrdarr::db::{Database, Error};
use libsql::{Connection, params};
use std::path::{Path, PathBuf};

struct Scratch(PathBuf);
impl Scratch {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!("hrrdarr-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn db(&self) -> PathBuf {
        self.0.join("library.db")
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn scalar(c: &Connection, sql: &str) -> Result<i64, Error> {
    Ok(c.query(sql, ())
        .await?
        .next()
        .await?
        .ok_or("missing scalar")?
        .get(0)?)
}

async fn build_before(dir: &Path, path: &Path, migration: &str) -> Result<libsql::Database, Error> {
    let reference = Database::open_local(dir.join("reference.db")).await?;
    let rc = reference.connect().await?;
    let target: i64 = rc
        .query(
            "SELECT version FROM schema_migrations WHERE name=?1",
            [migration],
        )
        .await?
        .next()
        .await?
        .ok_or("target migration missing")?
        .get(0)?;
    let raw = libsql::Builder::new_local(path).build().await?;
    let c = raw.connect()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    c.execute_batch("PRAGMA foreign_keys=OFF;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    let mut rows = rc
        .query(
            "SELECT version,name,checksum,sql FROM schema_migrations WHERE version<? ORDER BY version",
            [target],
        )
        .await?;
    let tx = c.transaction().await?;
    while let Some(r) = rows.next().await? {
        let sql: String = r.get(3)?;
        tx.execute_batch(&sql).await?;
        tx.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![
                r.get::<i64>(0)?,
                r.get::<String>(1)?,
                r.get::<String>(2)?,
                sql
            ],
        )
        .await?;
    }
    tx.commit().await?;
    c.execute("PRAGMA foreign_keys=ON", ()).await?;
    drop(rows);
    drop(rc);
    drop(reference);
    Ok(raw)
}

#[tokio::test]
async fn fresh_metadata_parity_schema_enforces_constraints_and_cascades() -> Result<(), Error> {
    let scratch = Scratch::new("meta-parity-fresh");
    let db = Database::open_local(scratch.db()).await?;
    let c = db.connect().await?;
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path,season_type,tv_rage_id,mal_ids,anilist_ids,air_time,last_aired,original_title,ratings_votes,season_types_json)
         VALUES(1,101,'Signal','/tv/Signal','dvd',9001,'[10,20]','[30]','21:00','2024-05-01','Original Signal',4200,'[{\"name\":\"DVD\",\"type\":\"dvd\",\"seasonNumbers\":[1],\"episodeCount\":12}]');
         INSERT INTO series_translations(series_id,language,title,overview)
         VALUES(1,'deu','Signal DE','Beschreibung'),(1,'jpn','シグナル',NULL);
         INSERT INTO seasons(series_id,number,monitored,title) VALUES(1,0,0,'Specials'),(1,1,1,'Book One');
         INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'/tv/Signal/s01e01.mkv');
         INSERT INTO file_metadata(media_type,episode_file_id,release_hash) VALUES('tv',1,'ABCD1234');
         INSERT INTO episodes(id,series_id,season,number,title,aired_after_season_number,aired_before_season_number,aired_before_episode_number)
         VALUES(1,1,0,1,'OVA',1,2,1);
         INSERT INTO movie_metadata(id,tmdb_id,title,website,youtube_trailer_id,popularity)
         VALUES(1,603,'Matrix','https://example.com/matrix','FVI84Dfx2-I',47.1865);
         INSERT INTO movie_alternative_titles(metadata_id,title,source_type,source_id,year)
         VALUES(1,'Matrix Alt','tmdb',99,1999);
         INSERT INTO series_scene_coordinates(episode_id,series_id,tvdb_season,tvdb_episode,tvdb_absolute,scene_season,scene_episode,scene_absolute,slot,source)
         VALUES(1,1,1,1,1,2,1,10,'scene','xem'),(1,1,1,1,1,5,7,NULL,'scene_2','xem');
         INSERT INTO sonarr_scene_mappings(tvdb_id,title,normalized_title,search_term,season_number,scene_season_number,scene_origin,comment)
         VALUES(101,'Signal US','signalus','Signal US',1,1,'tvdb','verified');
         INSERT INTO daily_series_catalog(tvdb_id,updated_at) VALUES(101,1700000000);",
    )
    .await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM series_translations WHERE series_id=1"
        )
        .await?,
        2
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM series_scene_coordinates WHERE series_id=1 AND slot='scene_2'"
        )
        .await?,
        1
    );
    for invalid in [
        "INSERT INTO series(id,title,path,season_type) VALUES(2,'Bad','/tv/b','../escape')",
        "INSERT INTO series(id,title,path,last_aired) VALUES(2,'Bad','/tv/b','0000-01-01')",
        "INSERT INTO series(id,title,path,mal_ids) VALUES(2,'Bad','/tv/b','not-json')",
        "INSERT INTO series(id,title,path,ratings_votes) VALUES(2,'Bad','/tv/b',-1)",
        "INSERT INTO series_translations(series_id,language,title) VALUES(1,'BAD LANG','x')",
        "INSERT INTO series_translations(series_id,language,title) VALUES(999,'eng','orphan')",
        "INSERT INTO episodes(id,series_id,season,number,title,aired_before_episode_number) VALUES(2,1,1,1,'Neg',-1)",
        "INSERT INTO movie_metadata(id,tmdb_id,title,popularity) VALUES(2,604,'Neg',-0.5)",
        "INSERT INTO movie_alternative_titles(metadata_id,title,source_type) VALUES(1,'Bad','BAD!')",
        "INSERT INTO movie_alternative_titles(metadata_id,title,year) VALUES(1,'BadYear',0)",
        "INSERT INTO series_scene_coordinates(episode_id,series_id,tvdb_season,tvdb_episode,scene_season,scene_episode,slot,source) VALUES(1,1,1,1,1,1,'scene_3','xem')",
    ] {
        assert!(
            c.execute(invalid, ()).await.is_err(),
            "unexpectedly accepted: {invalid}"
        );
    }
    // Cascading delete removes child translations and scene coordinates cleanly.
    c.execute_batch("DELETE FROM episodes WHERE series_id=1; DELETE FROM file_metadata WHERE episode_file_id=1; DELETE FROM episode_files WHERE series_id=1; DELETE FROM seasons WHERE series_id=1; DELETE FROM series WHERE id=1;").await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series_translations").await?,
        0
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series_scene_coordinates").await?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn upgrade_from_pre_0294_backfills_dvd_season_type_rolls_back_and_reopens()
-> Result<(), Error> {
    let scratch = Scratch::new("meta-parity-upgrade");
    let path = scratch.db();
    let raw = build_before(&scratch.0, &path, "metadata_parity").await?;
    let c = raw.connect()?;
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path,episode_order) VALUES(1,101,'DVD Show','/tv/dvd','dvd'),(2,102,'Aired Show','/tv/aired','aired');
         INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1),(2,1,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Ep1'),(2,2,1,1,'Ep1');
         INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(1,603,'Matrix');
         INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(1,'Legacy Alt');
         DELETE FROM live_changes;
         DELETE FROM sqlite_sequence WHERE name='live_changes';",
    )
    .await?;
    // Force a late publication error on 0294 and confirm full rollback.
    let next_ver = scalar(&c, "SELECT max(version) + 1 FROM schema_migrations").await?;
    c.execute(
        &format!(
            "CREATE TRIGGER fail_0294 BEFORE INSERT ON schema_migrations WHEN NEW.version={next_ver}
             BEGIN SELECT RAISE(ABORT,'forced 0294 failure'); END;"
        ),
        (),
    )
    .await?;
    drop(c);
    drop(raw);
    assert!(Database::open_local(&path).await.is_err());

    let raw = libsql::Builder::new_local(&path).build().await?;
    let c = raw.connect()?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM pragma_table_info('series') WHERE name='season_type'"
        )
        .await?,
        0
    );
    c.execute("DROP TRIGGER fail_0294", ()).await?;
    drop(c);
    drop(raw);

    let db = Database::open_local(&path).await?;
    assert!(db.migration_backup().is_some());
    let c = db.connect().await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM series WHERE id=1 AND season_type='dvd'"
        )
        .await?,
        1
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM series WHERE id=2 AND season_type='official'"
        )
        .await?,
        1
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM movie_alternative_titles WHERE metadata_id=1 AND title='Legacy Alt' AND source_type='tmdb' AND source_id=0 AND year IS NULL"
        )
        .await?,
        1
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM live_changes").await?,
        0,
        "0294 backfill must not emit spurious SignalR live_changes rows"
    );
    drop(c);
    drop(db);

    // Reopen must be a no-op with no second backup.
    let reopened = Database::open_local(&path).await?;
    assert!(reopened.migration_backup().is_none());
    let c = reopened.connect().await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM series WHERE id=1 AND season_type='dvd'"
        )
        .await?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn upgrade_from_0294_preserves_catalog_translations_and_release_hashes() -> Result<(), Error>
{
    let scratch = Scratch::new("metadata-snapshot-upgrade");
    let path = scratch.db();
    let raw = build_before(&scratch.0, &path, "housekeeping_snapshots_parity").await?;
    let c = raw.connect()?;
    // The 0295 file table rebuild must accept the full 0294 hash width.
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path,tv_rage_id) VALUES(1,101,'Signal','/tv/Signal',42);
         INSERT INTO series_translations(series_id,language,title) VALUES(1,'deu','Signal DE');
         INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'/tv/Signal/s01e01.mkv');
         INSERT INTO file_metadata(media_type,episode_file_id,release_hash) VALUES('tv',1,hex(zeroblob(64)));",
    ).await?;
    drop(c);
    drop(raw);
    let db = Database::open_local(&path).await?;
    let c = db.connect().await?;
    c.execute("INSERT INTO snapshot_series_translations(series_id,language_id,title) VALUES(1,4,'Imported title')", ()).await?;
    assert_eq!(scalar(&c, "SELECT count(*) FROM series_translations WHERE series_id=1 AND language='deu' AND title='Signal DE'").await?, 1);
    assert_eq!(scalar(&c, "SELECT count(*) FROM file_metadata WHERE episode_file_id=1 AND release_hash=hex(zeroblob(64))").await?, 1);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM series WHERE id=1 AND tv_rage_id=42"
        )
        .await?,
        1
    );
    Ok(())
}
