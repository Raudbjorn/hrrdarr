use hrrdarr::db::{Database, Error, MediaTarget};
use libsql::{Connection, params};
use std::path::{Path, PathBuf};

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("hrrdarr-schema-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn db(&self) -> PathBuf {
        self.0.join("library.db")
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

async fn scalar(conn: &Connection, sql: &str) -> i64 {
    conn.query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}

async fn prototype(path: &Path) -> libsql::Database {
    let db = libsql::Builder::new_local(path).build().await.unwrap();
    let conn = db.connect().unwrap();
    conn.execute_batch(include_str!("../../migrations/0001_prototype.sql"))
        .await
        .unwrap();
    conn.execute_batch("INSERT INTO series VALUES (7, 'Series', 2024, '/tv/Series', 'poster');
        INSERT INTO episodes VALUES (11, 7, 0, 1, 'Special', '/tv/Series/special.mkv');
        INSERT INTO episodes VALUES (12, 7, 0, 2, 'Special two', '/tv/Series/special.mkv');
        INSERT INTO episodes VALUES (13, 7, 1, 1, 'Missing', NULL);
        INSERT INTO operations VALUES ('kept', 11, '/download/file', 'copy', '/tv/new', 'preview', 'message');").await.unwrap();
    db
}

#[tokio::test]
async fn fresh_relations_enforce_domain_ownership_and_catalog_membership() -> Result<(), Error> {
    let files = Sandbox::new();
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_none());
    let conn = db.connect().await?;
    conn.execute_batch("INSERT INTO series (id,title,path) VALUES (1,'A','/a'), (2,'B','/b');
        INSERT INTO seasons (series_id,number) VALUES (1,0),(2,1);
        INSERT INTO episode_files VALUES (8,1,'/a/pack.mkv');
        INSERT INTO episodes (id,series_id,season,number,title,episode_file_id) VALUES (1,1,0,1,'One',8),(2,1,0,2,'Two',8);
        INSERT INTO movie_metadata (id,tmdb_id,title,year) VALUES (1,10,'Film',2024),(2,20,'Catalog only',2025);
        INSERT INTO movies (id,metadata_id,path) VALUES (1,1,'/movies/Film');
        INSERT INTO movie_files (id,movie_id,path,edition) VALUES (8,1,'/movies/Film/film.mkv','Extended');
        INSERT INTO movie_collections(id,tmdb_id,title) VALUES (1,30,'Collection');
        INSERT INTO movie_collection_members(collection_id,metadata_id) VALUES (1,1),(1,2);
        INSERT INTO operations VALUES ('tv','episode',1,NULL,'source','copy','dest','preview','');
        INSERT INTO operations VALUES ('film','movie',NULL,1,'source','copy','dest','preview','');").await?;
    assert_eq!(
        scalar(
            &conn,
            "SELECT count(*) FROM episodes WHERE episode_file_id=8"
        )
        .await,
        2
    );
    assert_eq!(scalar(&conn,"SELECT count(*) FROM movie_collection_members c LEFT JOIN movies m ON m.metadata_id=c.metadata_id WHERE m.id IS NULL").await, 1);
    assert_eq!(scalar(&conn, "SELECT count(*) FROM operations").await, 2);
    // Same numbers identify distinct entities, and the payload preserves the discriminator.
    assert_ne!(
        serde_json::to_value(MediaTarget::Episode(1))?,
        serde_json::to_value(MediaTarget::Movie(1))?
    );
    for sql in [
        "INSERT INTO seasons(series_id,number,monitored) VALUES (999,1,1)",
        "INSERT INTO episodes (id,series_id,season,number,title) VALUES (3,1,1,3,'Wrong season')",
        "INSERT INTO episodes (id,series_id,season,number,title,episode_file_id) VALUES (3,2,1,3,'Wrong series file',8)",
        "INSERT INTO episodes (id,series_id,season,number,title) VALUES (3,1,0,1,'Duplicate number')",
        "INSERT INTO movies (id,metadata_id,path) VALUES (2,1,'/duplicate')",
        "INSERT INTO movies (id,metadata_id,path) VALUES (2,999,'/missing')",
        "INSERT INTO movie_files (movie_id,path) VALUES (999,'/orphan')",
        "INSERT INTO movie_files (movie_id,path) VALUES (1,'/second-edition')",
        "INSERT INTO movie_collection_members(collection_id,metadata_id) VALUES (1,999)",
        "INSERT INTO operations VALUES ('bad','movie',1,NULL,'s','copy','d','preview','')",
        "INSERT INTO operations VALUES ('bad','episode',1,1,'s','copy','d','preview','')",
        "INSERT INTO operations VALUES ('bad','movie',NULL,2,'s','copy','d','preview','')",
        "INSERT INTO operations VALUES ('bad','episode',999,NULL,'s','copy','d','preview','')",
        "DELETE FROM episode_files WHERE id=8",
        "DELETE FROM movie_metadata WHERE id=1",
    ] {
        assert!(
            conn.execute(sql, ()).await.is_err(),
            "unexpectedly accepted {sql}"
        );
    }
    let second = db.connect().await?;
    assert_eq!(scalar(&second, "PRAGMA foreign_keys").await, 1);
    assert!(
        second
            .execute("DELETE FROM series WHERE id=1", ())
            .await
            .is_err()
    );
    assert!(
        Database::open_local(files.db()).await.is_err(),
        "second worker must not own the same local DB"
    );
    drop(second);
    drop(conn);
    drop(db);
    let reopened = Database::open_local(files.db()).await?;
    let conn = reopened.connect().await?;
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM movie_metadata").await,
        2
    );
    assert_eq!(scalar(&conn, "SELECT count(*) FROM movies").await, 1);
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM movie_files WHERE movie_id=1").await,
        1
    );
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM movie_collection_members").await,
        2
    );
    assert_eq!(
        scalar(
            &conn,
            "SELECT count(*) FROM operations WHERE media_type='movie' AND movie_id=1"
        )
        .await,
        1
    );
    Ok(())
}

#[tokio::test]
async fn prototype_upgrade_preserves_data_backups_restore_and_rerun_is_noop() -> Result<(), Error> {
    let files = Sandbox::new();
    drop(prototype(&files.db()).await);
    let db = Database::open_local(files.db()).await?;
    let backup = db.migration_backup().unwrap().to_path_buf();
    let conn = db.connect().await?;
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    assert_eq!(scalar(&conn, "SELECT count(*) FROM episodes").await, 3);
    assert_eq!(scalar(&conn, "SELECT count(*) FROM episode_files").await, 1);
    assert_eq!(scalar(&conn, "SELECT count(*) FROM seasons").await, 2);
    assert_eq!(
        scalar(
            &conn,
            "SELECT count(*) FROM episodes WHERE episode_file_id IS NULL"
        )
        .await,
        1
    );
    let row = conn.query("SELECT s.title,s.year,s.path,s.poster,e.title,f.path,o.source,o.mode,o.destination,o.status,o.message,o.media_type FROM series s JOIN episodes e ON e.series_id=s.id JOIN episode_files f ON f.id=e.episode_file_id JOIN operations o ON o.episode_id=e.id WHERE e.id=11",()).await?.next().await?.unwrap();
    assert_eq!(row.get::<String>(0)?, "Series");
    assert_eq!(row.get::<i64>(1)?, 2024);
    for (column, expected) in [
        (2, "/tv/Series"),
        (3, "poster"),
        (4, "Special"),
        (5, "/tv/Series/special.mkv"),
        (6, "/download/file"),
        (7, "copy"),
        (8, "/tv/new"),
        (9, "preview"),
        (10, "message"),
        (11, "episode"),
    ] {
        assert_eq!(row.get::<String>(column)?, expected);
    }
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(backup.join("manifest.json"))?)?;
    assert_eq!(manifest["schema_version"], 0);
    assert_eq!(manifest["backend"], "local-libsql");
    let bytes = std::fs::read(backup.join("database.db"))?;
    let digest: String = ring::digest::digest(&ring::digest::SHA256, &bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(manifest["sha256"], digest);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&backup)?.permissions().mode() & 0o777,
            0o700
        );
    }
    let restored = files.0.join("restored.db");
    std::fs::copy(backup.join("database.db"), &restored)?;
    let raw = libsql::Builder::new_local(&restored).build().await?;
    assert_eq!(
        scalar(
            &raw.connect()?,
            "SELECT count(*) FROM episodes WHERE file_path='/tv/Series/special.mkv'"
        )
        .await,
        2
    );
    drop(raw);
    let recovered = Database::open_local(&restored).await?;
    assert_eq!(
        scalar(
            &*recovered.connect().await?,
            "SELECT count(*) FROM episodes"
        )
        .await,
        3
    );
    drop(conn);
    drop(db);
    let reopened = Database::open_local(files.db()).await?;
    assert!(reopened.migration_backup().is_none());
    assert_eq!(
        scalar(
            &*reopened.connect().await?,
            "SELECT count(*) FROM operations WHERE id='kept'"
        )
        .await,
        1
    );
    Ok(())
}

#[tokio::test]
async fn invalid_legacy_data_fails_atomically_and_can_be_reconciled() -> Result<(), Error> {
    for invalid in [
        "UPDATE episodes SET series_id=999 WHERE id=11",
        "UPDATE episodes SET number=1 WHERE id=12",
        "UPDATE operations SET episode_id=999",
        "UPDATE episodes SET file_path='1234' WHERE id=11",
        "UPDATE episodes SET file_path='0' WHERE id=11",
        "UPDATE episodes SET file_path='' WHERE id=11",
    ] {
        let files = Sandbox::new();
        let raw = prototype(&files.db()).await;
        let conn = raw.connect()?;
        conn.execute(invalid, ()).await?;
        let before = dump(&conn).await?;
        drop(conn);
        drop(raw);
        let result = Database::open_local(files.db()).await;
        assert!(result.is_err(), "accepted invalid legacy state: {invalid}");
        let raw = libsql::Builder::new_local(files.db()).build().await?;
        let conn = raw.connect()?;
        assert_eq!(
            dump(&conn).await?,
            before,
            "rollback changed prototype: {invalid}"
        );
        assert_eq!(
            scalar(
                &conn,
                "SELECT count(*) FROM sqlite_schema WHERE name='schema_migrations'"
            )
            .await,
            0
        );
        // Explicit operator reconciliation, then the same migration can be retried safely.
        conn.execute_batch(
            "UPDATE episodes SET series_id=7, file_path='/tv/Series/special.mkv' WHERE id=11;
            UPDATE episodes SET number=2 WHERE id=12; UPDATE operations SET episode_id=11;",
        )
        .await?;
        drop(conn);
        drop(raw);
        let repaired = Database::open_local(files.db()).await?;
        assert_eq!(
            scalar(&*repaired.connect().await?, "SELECT count(*) FROM episodes").await,
            3
        );
    }
    Ok(())
}

async fn dump(conn: &Connection) -> Result<Vec<Vec<libsql::Value>>, Error> {
    let mut result = Vec::new();
    for table in ["series", "episodes", "operations"] {
        let mut rows = conn
            .query(&format!("SELECT * FROM {table} ORDER BY id"), ())
            .await?;
        while let Some(row) = rows.next().await? {
            result.push(
                (0..row.column_count())
                    .map(|i| row.get_value(i))
                    .collect::<Result<Vec<_>, _>>()?,
            );
        }
    }
    Ok(result)
}

#[tokio::test]
async fn unknown_or_modified_history_is_rejected_without_new_backup() -> Result<(), Error> {
    // A future version must exceed even the longer legacy lineage as migrations are appended.
    let future = format!(
        "INSERT INTO schema_migrations (version,name,checksum,sql) VALUES ({},'future','unknown','unknown')",
        hrrdarr::db::max_schema_version() + 1
    );
    for sql in [
        "UPDATE schema_migrations SET checksum='tampered' WHERE version=1",
        "UPDATE schema_migrations SET sql=sql || '-- changed' WHERE version=1",
        "UPDATE schema_migrations SET name='different' WHERE version=1",
        "DELETE FROM schema_migrations WHERE version=1",
        "DELETE FROM schema_migrations",
        future.as_str(),
    ] {
        let files = Sandbox::new();
        let db = Database::open_local(files.db()).await?;
        db.connect().await?.execute(sql, ()).await?;
        drop(db);
        assert!(
            Database::open_local(files.db()).await.is_err(),
            "accepted {sql}"
        );
        assert_eq!(
            std::fs::read_dir(&files.0)?
                .filter_map(Result::ok)
                .filter(|f| f
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".hrrdarr-migration-"))
                .count(),
            0
        );
    }
    Ok(())
}

#[tokio::test]
async fn cleanup_upgrade_preserves_manual_controls_and_rolls_back() -> Result<(), Error> {
    let db = libsql::Builder::new_local(":memory:").build().await?;
    let c = db.connect()?;
    c.execute_batch(
        "CREATE TABLE client_controls(automatic INTEGER, action TEXT);
        INSERT INTO client_controls VALUES(0,'remove_delete'),(1,'mark_imported');",
    )
    .await?;
    let migration = include_str!("../../migrations/0282_client_cleanup.sql");
    let tx = c.transaction().await?;
    tx.execute_batch(migration).await?;
    assert!(
        tx.execute("UPDATE client_controls SET cleanup=1 WHERE automatic=1", ())
            .await
            .is_err()
    );
    tx.rollback().await?;
    c.execute_batch(migration).await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM client_controls WHERE cleanup=0").await,
        2
    );
    Ok(())
}

#[tokio::test]
async fn each_migration_ddl_and_writes_rollback_on_failure() -> Result<(), Error> {
    let db = libsql::Builder::new_local(":memory:").build().await?;
    let conn = db.connect()?;
    conn.execute("PRAGMA foreign_keys=ON", ()).await?;
    let tx = conn.transaction().await?;
    tx.execute_batch(include_str!("../../migrations/0001_prototype.sql"))
        .await?;
    tx.execute("INSERT INTO series (id,title,path) VALUES (1,'A','/a')", ())
        .await?;
    assert!(
        tx.execute(
            "INSERT INTO series (id,title,path) VALUES (1,'Duplicate','/b')",
            ()
        )
        .await
        .is_err()
    );
    tx.rollback().await?;
    assert_eq!(scalar(&conn, "SELECT count(*) FROM sqlite_schema").await, 0);
    conn.execute_batch(include_str!("../../migrations/0001_prototype.sql"))
        .await?;
    conn.execute("INSERT INTO series (id,title,path) VALUES (1,'A','/a')", ())
        .await?;
    let tx = conn.transaction().await?;
    tx.execute_batch(include_str!("../../migrations/0002_media_relations.sql"))
        .await?;
    assert!(
        tx.execute(
            "INSERT INTO seasons(series_id,number,monitored) VALUES (999,1,1)",
            ()
        )
        .await
        .is_err()
    );
    tx.rollback().await?;
    assert_eq!(
        scalar(&conn, "SELECT count(*) FROM series WHERE id=1").await,
        1
    );
    assert_eq!(
        scalar(
            &conn,
            "SELECT count(*) FROM sqlite_schema WHERE name='movie_metadata'"
        )
        .await,
        0
    );
    conn.execute(
        "INSERT INTO episodes VALUES (1,1,0,1,'Recovered',?1)",
        params!["/a/file.mkv"],
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn import_journal_upgrade_rollback_domain_history_and_reopen() -> Result<(), Error> {
    let files = Sandbox::new();
    let raw = libsql::Builder::new_local(files.db()).build().await?;
    let c = raw.connect()?;
    c.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    // Build the actual previous schema from its immutable migrations, not an approximation.
    for (index, (name, sql)) in [
        (
            "prototype",
            include_str!("../../migrations/0001_prototype.sql"),
        ),
        (
            "media_relations",
            include_str!("../../migrations/0002_media_relations.sql"),
        ),
        (
            "snapshot_imports",
            include_str!("../../migrations/0003_snapshot_imports.sql"),
        ),
        (
            "quality_definitions",
            include_str!("../../migrations/0004_quality_definitions.sql"),
        ),
        (
            "episode_metadata",
            include_str!("../../migrations/0005_episode_metadata.sql"),
        ),
        (
            "file_metadata",
            include_str!("../../migrations/0006_file_metadata.sql"),
        ),
        (
            "library_settings",
            include_str!("../../migrations/0007_library_settings.sql"),
        ),
    ]
    .iter()
    .enumerate()
    {
        c.execute_batch(sql).await?;
        let checksum: String = ring::digest::digest(&ring::digest::SHA256, sql.as_bytes())
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        c.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![index as i64 + 1, *name, checksum, *sql],
        )
        .await?;
    }
    c.execute_batch("INSERT INTO series(id,title,path) VALUES(1,'TV','/tv'),(2,'Other','/other');
        INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1),(2,1,1);
        INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Pilot'),(2,2,1,1,'Other');
        INSERT INTO episode_files VALUES(9,2,'/other/file');
        INSERT INTO movie_metadata(id,title) VALUES(1,'Movie');
        INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movie');
        INSERT INTO operations VALUES('tv','episode',1,NULL,'/source/tv','copy','/tv/new','preview','');
        INSERT INTO operations VALUES('movie','movie',NULL,1,'/source/movie','move','/movie/new','preview','');
        INSERT INTO snapshot_imports(application,fingerprint,schema_version) VALUES('sonarr','saved',233);
        INSERT INTO snapshot_mappings VALUES('sonarr','saved','episode_files',7,9);").await?;
    let tx = c.transaction().await?;
    tx.execute_batch(include_str!(
        "../../migrations/0008_manual_import_journal.sql"
    ))
    .await?;
    assert!(tx.execute("INSERT INTO import_journal(operation_id,plan_json,phase) VALUES('absent','{}','preview')",()).await.is_err());
    tx.rollback().await?;
    assert_eq!(scalar(&c,"SELECT count(*) FROM sqlite_schema WHERE name IN ('import_journal','import_history','import_operation_immutable')").await,0);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM operations WHERE status='preview'").await,
        2
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        7
    );
    drop(c);
    drop(raw);

    let db = Database::open_local(files.db()).await?;
    assert!(db.permits_local_imports());
    assert!(db.migration_backup().is_some());
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM operations WHERE status='preview'").await,
        2
    );
    // Initial Stage JSON may be persisted in the same write that completes staging.
    c.execute_batch("INSERT INTO import_journal(operation_id,plan_json,phase) VALUES('tv','{}','preview'),('movie','{}','staging');
        UPDATE import_journal SET stage_json=json_object('directory',json_object('dev',1,'ino',2),'file',json_object('dev',1,'ino',3),'sha256',printf('%064d',0)),phase='staged' WHERE operation_id='tv';").await?;
    // The delivered predicates compare JSON scalar facts, independent of whitespace/key order.
    let reordered = format!(
        r#"{{
        "sha256": "{}", "file": {{ "ino": 3, "dev": 1 }},
        "directory": {{ "ino": 2, "dev": 1 }}
    }}"#,
        "0".repeat(64)
    );
    c.execute(
        "UPDATE import_journal SET stage_json=? WHERE operation_id='tv'",
        params![reordered],
    )
    .await?;
    assert!(c.execute("UPDATE import_journal SET stage_json=json_set(stage_json,'$.file.ino',4) WHERE operation_id='tv'",()).await.is_err());
    for sql in [
        "UPDATE import_journal SET plan_json='{\"changed\":true}' WHERE operation_id='tv'",
        "UPDATE import_journal SET version=2 WHERE operation_id='tv'",
        "UPDATE import_journal SET phase='staging' WHERE operation_id='tv'",
        "UPDATE import_journal SET stage_json='{\"file\":{\"ino\":123}}' WHERE operation_id='tv'",
        "UPDATE import_journal SET stage_json='{\"source_retired\":true}' WHERE operation_id='tv'",
        "UPDATE import_journal SET phase='complete' WHERE operation_id='tv'",
        "UPDATE import_journal SET phase='published' WHERE operation_id='movie'",
        "UPDATE import_journal SET plan_json='[]' WHERE operation_id='tv'",
        "UPDATE import_journal SET stage_json='[]' WHERE operation_id='tv'",
        "UPDATE import_journal SET stage_json=json_object('large',printf('%05000d',1)) WHERE operation_id='tv'",
        "UPDATE operations SET source='/changed' WHERE id='tv'",
        "UPDATE operations SET episode_id=2 WHERE id='tv'",
        "UPDATE operations SET media_type='movie',episode_id=NULL,movie_id=1 WHERE id='tv'",
        "DELETE FROM operations WHERE id='tv'",
    ] {
        assert!(c.execute(sql, ()).await.is_err(), "accepted {sql}");
    }

    // Late failure must roll back file creation, associations, history and phase together.
    let tx = c.transaction().await?;
    tx.execute_batch("INSERT INTO episode_files VALUES(7,1,'/tv/new'); UPDATE episodes SET episode_file_id=7 WHERE id=1;
        INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256)
        VALUES('tv','episode',1,7,'/source/tv','/tv/new',12,printf('%064d',0));
        UPDATE import_journal SET phase='committed' WHERE operation_id='tv';").await?;
    assert!(
        tx.execute("INSERT INTO episode_files VALUES(10,999,'/invalid')", ())
            .await
            .is_err()
    );
    tx.rollback().await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM episode_files WHERE id=7").await,
        0
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM episodes WHERE id=1 AND episode_file_id IS NULL"
        )
        .await,
        1
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM import_history").await, 0);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM import_journal WHERE operation_id='tv' AND phase='staged'"
        )
        .await,
        1
    );

    c.execute_batch("INSERT INTO episode_files VALUES(7,1,'/tv/new'); UPDATE episodes SET episode_file_id=7 WHERE id=1;
        INSERT INTO movie_files(id,movie_id,path) VALUES(7,1,'/movie/new');
        UPDATE import_journal SET stage_json='{}',phase='staged' WHERE operation_id='movie';").await?;
    for sql in [
        "INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256) VALUES('tv','episode',1,9,'/source/tv','/tv/new',12,printf('%064d',0))",
        "INSERT INTO import_history(operation_id,media_type,movie_id,movie_file_id,source,destination,size,sha256) VALUES('tv','movie',1,7,'/source/tv','/movie/new',12,printf('%064d',0))",
        "INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256) VALUES('tv','episode',1,7,'/wrong','/tv/new',12,printf('%064d',0))",
        "INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256) VALUES('tv','episode',1,7,'/source/tv','/tv/new',-1,printf('%064d',0))",
    ] {
        assert!(c.execute(sql, ()).await.is_err(), "accepted {sql}");
    }
    // A committed import queues an automatic metadata write only in a domain with an enabled
    // consumer (migration 0172): TV here, not movies.
    c.execute(
        "UPDATE metadata_consumers SET enabled=1 WHERE media_type='tv' AND implementation='kodi'",
        (),
    )
    .await?;
    let tx = c.transaction().await?;
    tx.execute_batch("INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256) VALUES('tv','episode',1,7,'/source/tv','/tv/new',12,printf('%064d',0));
        INSERT INTO import_history(operation_id,media_type,movie_id,movie_file_id,source,destination,size,sha256) VALUES('movie','movie',1,7,'/source/movie','/movie/new',34,printf('%064d',1));
        UPDATE import_journal SET phase='committed';
        UPDATE import_journal SET stage_json='{\"quarantine\":{\"dev\":1,\"ino\":2},\"quarantine_generation\":{\"created\":{\"secs_since_epoch\":1,\"nanos_since_epoch\":2},\"inode_version\":3},\"source_retired\":false}' WHERE operation_id='movie';
        UPDATE import_journal SET stage_json='{\"source_retired\": false, \"quarantine_generation\": {\"inode_version\":3,\"created\":{\"nanos_since_epoch\":2,\"secs_since_epoch\":1}},\"quarantine\":{\"ino\":2,\"dev\":1}}' WHERE operation_id='movie';
        UPDATE import_journal SET stage_json=json_set(stage_json,'$.source_retired',json('true')) WHERE operation_id='movie';
        UPDATE import_journal SET phase='complete'; UPDATE operations SET status='complete';").await?;
    tx.commit().await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM metadata_write_jobs j JOIN episodes e ON e.series_id=j.owner_id
            WHERE e.id=1 AND j.media_type='tv' AND j.reason='import' AND j.state='pending'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM metadata_write_jobs WHERE media_type='movies'"
        )
        .await,
        0
    );
    for field in [
        "created.secs_since_epoch",
        "created.nanos_since_epoch",
        "inode_version",
    ] {
        assert!(c.execute("UPDATE import_journal SET stage_json=json_set(stage_json,?,99) WHERE operation_id='movie'",
            [format!("$.quarantine_generation.{field}")]).await.is_err(), "rewrote quarantine {field}");
    }
    assert!(
        c.execute(
            "UPDATE import_history SET size=99 WHERE operation_id='tv'",
            ()
        )
        .await
        .is_err()
    );
    assert!(
        c.execute("DELETE FROM import_journal WHERE operation_id='tv'", ())
            .await
            .is_err()
    );
    assert!(
        c.execute("DELETE FROM import_history WHERE operation_id='tv'", ())
            .await
            .is_err()
    );
    // Retiring a live file later does not erase/reinterpret historical IDs or snapshot identities.
    c.execute_batch(
        "UPDATE episodes SET episode_file_id=NULL WHERE id=1; DELETE FROM episode_files WHERE id=7;
        DELETE FROM movie_files WHERE id=7;",
    )
    .await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM import_history WHERE episode_file_id=7 OR movie_file_id=7"
        )
        .await,
        2
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT destination_id FROM snapshot_mappings WHERE fingerprint='saved'"
        )
        .await,
        9
    );
    drop(c);
    drop(db);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_none());
    assert_eq!(
        scalar(&*db.connect().await?, "SELECT count(*) FROM import_history").await,
        2
    );
    Ok(())
}

#[tokio::test]
async fn provider_configuration_upgrade_constraints_and_atomic_replacement() -> Result<(), Error> {
    let files = Sandbox::new();
    let raw = libsql::Builder::new_local(files.db()).build().await?;
    let c = raw.connect()?;
    c.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    for (index, (name, sql)) in [
        (
            "prototype",
            include_str!("../../migrations/0001_prototype.sql"),
        ),
        (
            "media_relations",
            include_str!("../../migrations/0002_media_relations.sql"),
        ),
        (
            "snapshot_imports",
            include_str!("../../migrations/0003_snapshot_imports.sql"),
        ),
        (
            "quality_definitions",
            include_str!("../../migrations/0004_quality_definitions.sql"),
        ),
        (
            "episode_metadata",
            include_str!("../../migrations/0005_episode_metadata.sql"),
        ),
        (
            "file_metadata",
            include_str!("../../migrations/0006_file_metadata.sql"),
        ),
        (
            "library_settings",
            include_str!("../../migrations/0007_library_settings.sql"),
        ),
        (
            "manual_import_journal",
            include_str!("../../migrations/0008_manual_import_journal.sql"),
        ),
    ]
    .iter()
    .enumerate()
    {
        c.execute_batch(sql).await?;
        let checksum: String = ring::digest::digest(&ring::digest::SHA256, sql.as_bytes())
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        c.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![index as i64 + 1, *name, checksum, *sql],
        )
        .await?;
    }
    c.execute_batch("INSERT INTO series(id,title,path) VALUES(1,'TV','/tv');
        INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1); INSERT INTO episode_files VALUES(7,1,'/tv/file');
        INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(1,1,1,1,'Episode',7);
        INSERT INTO operations VALUES('kept','episode',1,NULL,'/source','copy','/tv/file','complete','');
        INSERT INTO import_journal(operation_id,plan_json,stage_json,phase) VALUES('kept','{}','{}','staging');
        INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256) VALUES('kept','episode',1,7,'/source','/tv/file',10,printf('%064d',0));
        UPDATE import_journal SET phase='complete' WHERE operation_id='kept';").await?;
    let tx = c.transaction().await?;
    tx.execute_batch(include_str!(
        "../../migrations/0009_provider_configuration.sql"
    ))
    .await?;
    assert!(tx.execute("INSERT INTO providers VALUES('bad','unused-family','Bad',1,1,1,1,'https://example.test',NULL)",()).await.is_err());
    tx.rollback().await?;
    assert_eq!(scalar(&c,"SELECT count(*) FROM sqlite_schema WHERE name IN ('providers','provider_scopes','provider_revision_step')").await,0);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM import_history WHERE operation_id='kept'"
        )
        .await,
        1
    );
    drop(c);
    drop(raw);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_some());
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM import_journal WHERE operation_id='kept' AND phase='complete'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar(&c, "SELECT episode_file_id FROM episodes WHERE id=1").await,
        7
    );
    // Latest-schema writes supply applicable false options; old-schema upgrade fixtures retain their old shape.
    // These envelopes test SQL byte/type bounds only; authenticated encryption belongs to the service tests.
    c.execute_batch("INSERT INTO providers VALUES('00000000-0000-0000-0000-000000000001','torznab','Indexer',1,1,1,1,'https://indexer.test',zeroblob(29));
        INSERT INTO providers VALUES('00000000-0000-0000-0000-000000000002','qbittorrent','Client',1,50,1,1,'https://client.test',NULL);
        INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES
        ('00000000-0000-0000-0000-000000000001','torznab','tv','[5000,5030]','[5070]',0,NULL),
        ('00000000-0000-0000-0000-000000000001','torznab','movies','[2000]','[]',NULL,0);
        INSERT INTO provider_scopes(provider_id,implementation,media_type,category,imported_category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES
        ('00000000-0000-0000-0000-000000000002','qbittorrent','tv','tv','tv-imported',1,0,'started','default',0,0,0),
        ('00000000-0000-0000-0000-000000000002','qbittorrent','movies','movies',NULL,0,0,'started','default',0,0,0);").await?;
    for sql in [
        "UPDATE providers SET name='Unversioned' WHERE implementation='torznab'",
        "UPDATE providers SET revision=revision+2 WHERE implementation='torznab'",
        "UPDATE providers SET revision=revision+1,implementation='newznab' WHERE implementation='torznab'",
        "UPDATE providers SET revision=revision+1,credentials='plaintext' WHERE implementation='torznab'",
        "UPDATE providers SET revision=revision+1,credentials=zeroblob(28) WHERE implementation='torznab'",
        "UPDATE providers SET revision=revision+1,credentials=zeroblob(16385) WHERE implementation='torznab'",
        "UPDATE providers SET revision=revision+1,priority=101 WHERE implementation='torznab'",
        "UPDATE providers SET revision=revision+1,settings_version=2 WHERE implementation='torznab'",
        "UPDATE provider_scopes SET implementation='newznab' WHERE implementation='torznab'",
        "UPDATE provider_scopes SET categories='[1,1]' WHERE implementation='torznab'",
        "UPDATE provider_scopes SET categories='[1.5]' WHERE implementation='torznab'",
        "UPDATE provider_scopes SET categories='[\"1\"]' WHERE implementation='torznab'",
        "UPDATE provider_scopes SET categories='[0]' WHERE implementation='torznab'",
        // Pinned Newznab Category.Id is a signed 32-bit integer, not a JS-sized integer.
        "UPDATE provider_scopes SET categories='[2147483648]' WHERE implementation='torznab'",
        "UPDATE provider_scopes SET categories='[null]' WHERE implementation='torznab'",
        "UPDATE provider_scopes SET categories='{}' WHERE implementation='torznab'",
        "UPDATE provider_scopes SET anime_categories='[5070]' WHERE media_type='movies' AND implementation='torznab'",
        "UPDATE provider_scopes SET category='tv' WHERE media_type='movies' AND implementation='qbittorrent'",
        // Pinned qBittorrent priority is the closed enum Last=0 / First=1.
        "UPDATE provider_scopes SET recent_priority=2 WHERE implementation='qbittorrent'",
        "UPDATE provider_scopes SET older_priority=-1 WHERE implementation='qbittorrent'",
        "UPDATE provider_scopes SET categories='[5000]' WHERE implementation='qbittorrent'",
    ] {
        assert!(c.execute(sql, ()).await.is_err(), "accepted {sql}");
    }
    // The positive signed-32-bit boundary is accepted, then restored for the rollback fixture.
    c.execute("UPDATE provider_scopes SET categories='[2147483647]' WHERE implementation='torznab' AND media_type='tv'",()).await?;
    // Structural category validation accepts formatting changes while preserving real values.
    c.execute("UPDATE provider_scopes SET categories='[ 5000 , 5030 ]' WHERE implementation='torznab' AND media_type='tv'",()).await?;
    let tx = c.transaction().await?;
    tx.execute("UPDATE providers SET revision=2,name='Changed',credentials=zeroblob(64) WHERE implementation='torznab' AND revision=1",()).await?;
    tx.execute(
        "DELETE FROM provider_scopes WHERE implementation='torznab'",
        (),
    )
    .await?;
    tx.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES('00000000-0000-0000-0000-000000000001','torznab','tv','[5000]','[]',0,NULL)",()).await?;
    assert!(tx.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES('00000000-0000-0000-0000-000000000001','torznab','movies','[]','[]',NULL,0)",()).await.is_err());
    tx.rollback().await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT revision FROM providers WHERE implementation='torznab'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT length(credentials) FROM providers WHERE implementation='torznab'"
        )
        .await,
        29
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM providers WHERE name='Indexer'").await,
        1
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM provider_scopes WHERE implementation='torznab'"
        )
        .await,
        2
    );
    assert_eq!(scalar(&c,"SELECT json_array_length(categories) FROM provider_scopes WHERE implementation='torznab' AND media_type='tv'").await,2);
    c.execute("UPDATE providers SET revision=2,credentials=NULL WHERE implementation='torznab' AND revision=1",()).await?;
    assert_eq!(c.execute("UPDATE providers SET revision=2,name='Stale' WHERE implementation='torznab' AND revision=1",()).await?,0);
    c.execute(
        "DELETE FROM providers WHERE implementation='qbittorrent'",
        (),
    )
    .await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM provider_scopes WHERE implementation='qbittorrent'"
        )
        .await,
        0
    );
    drop(c);
    drop(db);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_none());
    let c = db.connect().await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT revision FROM providers WHERE implementation='torznab' AND credentials IS NULL"
        )
        .await,
        2
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM import_history WHERE operation_id='kept'"
        )
        .await,
        1
    );
    Ok(())
}

#[tokio::test]
async fn provider_test_results_upgrade_revision_invalidation_and_reopen() -> Result<(), Error> {
    let files = Sandbox::new();
    let raw = libsql::Builder::new_local(files.db()).build().await?;
    let c = raw.connect()?;
    c.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    for (index, (name, sql)) in [
        (
            "prototype",
            include_str!("../../migrations/0001_prototype.sql"),
        ),
        (
            "media_relations",
            include_str!("../../migrations/0002_media_relations.sql"),
        ),
        (
            "snapshot_imports",
            include_str!("../../migrations/0003_snapshot_imports.sql"),
        ),
        (
            "quality_definitions",
            include_str!("../../migrations/0004_quality_definitions.sql"),
        ),
        (
            "episode_metadata",
            include_str!("../../migrations/0005_episode_metadata.sql"),
        ),
        (
            "file_metadata",
            include_str!("../../migrations/0006_file_metadata.sql"),
        ),
        (
            "library_settings",
            include_str!("../../migrations/0007_library_settings.sql"),
        ),
        (
            "manual_import_journal",
            include_str!("../../migrations/0008_manual_import_journal.sql"),
        ),
        (
            "provider_configuration",
            include_str!("../../migrations/0009_provider_configuration.sql"),
        ),
    ]
    .iter()
    .enumerate()
    {
        c.execute_batch(sql).await?;
        let checksum: String = ring::digest::digest(&ring::digest::SHA256, sql.as_bytes())
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        c.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![index as i64 + 1, *name, checksum, *sql],
        )
        .await?;
    }
    c.execute_batch("INSERT INTO providers VALUES('00000000-0000-0000-0000-000000000001','torznab','Kept',1,1,1,1,'https://example.test/api',zeroblob(29));
        INSERT INTO providers VALUES('00000000-0000-0000-0000-000000000002','qbittorrent','Untested client',1,1,1,1,'https://example.test/client',NULL);
        INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories) VALUES('00000000-0000-0000-0000-000000000001','torznab','tv','[5000]','[]');
        INSERT INTO series(id,title,path) VALUES(1,'Kept TV','/tv');").await?;
    let tx = c.transaction().await?;
    tx.execute_batch(include_str!(
        "../../migrations/0010_provider_test_results.sql"
    ))
    .await?;
    assert!(
        tx.execute(
            "INSERT INTO provider_tests VALUES('absent',1,1,'success',NULL)",
            ()
        )
        .await
        .is_err()
    );
    tx.rollback().await?;
    assert_eq!(scalar(&c,"SELECT count(*) FROM sqlite_schema WHERE name IN ('provider_tests','provider_test_insert_owner','provider_configuration_invalidates_test')").await,0);
    assert_eq!(scalar(&c,"SELECT count(*) FROM providers WHERE name='Kept' AND revision=1 AND length(credentials)=29").await,1);
    drop(c);
    drop(raw);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_some());
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM provider_scopes").await, 1);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE title='Kept TV'").await,
        1
    );
    for sql in [
        "INSERT INTO provider_tests VALUES('00000000-0000-0000-0000-000000000001',2,1,'success',NULL)",
        "INSERT INTO provider_tests VALUES('00000000-0000-0000-0000-000000000099',1,1,'success',NULL)", // qBittorrent is now supported; nonexistent ownership remains invalid.
        "INSERT INTO provider_tests VALUES('00000000-0000-0000-0000-000000000001',1,-1,'success',NULL)",
        "INSERT INTO provider_tests VALUES('00000000-0000-0000-0000-000000000001',1,1.5,'success',NULL)",
        "INSERT INTO provider_tests VALUES('00000000-0000-0000-0000-000000000001',1,1,'success','timeout')",
        "INSERT INTO provider_tests VALUES('00000000-0000-0000-0000-000000000001',1,1,'failure',NULL)",
        "INSERT INTO provider_tests VALUES('00000000-0000-0000-0000-000000000001',1,1,'failure','SENTINEL_UPSTREAM_SECRET')",
    ] {
        assert!(c.execute(sql, ()).await.is_err(), "accepted {sql}");
    }
    c.execute("INSERT INTO provider_tests VALUES('00000000-0000-0000-0000-000000000001',1,1720000000,'success',NULL)",()).await?;
    drop(c);
    drop(db);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_none());
    let c = db.connect().await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT tested_at FROM provider_tests WHERE status='success'"
        )
        .await,
        1720000000
    );
    assert!(
        c.execute("UPDATE provider_tests SET config_revision=2", ())
            .await
            .is_err()
    );
    assert!(
        c.execute(
            "UPDATE provider_tests SET provider_id='00000000-0000-0000-0000-000000000002'",
            ()
        )
        .await
        .is_err()
    );
    // An aborted config transaction restores both the old revision and its valid observation.
    let tx = c.transaction().await?;
    tx.execute(
        "UPDATE providers SET revision=2,name='Uncommitted' WHERE implementation='torznab'",
        (),
    )
    .await?;
    assert_eq!(scalar(&tx, "SELECT count(*) FROM provider_tests").await, 0);
    assert!(
        tx.execute(
            "UPDATE providers SET revision=3,priority=101 WHERE implementation='torznab'",
            ()
        )
        .await
        .is_err()
    );
    tx.rollback().await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM provider_tests WHERE config_revision=1 AND status='success'"
        )
        .await,
        1
    );
    c.execute(
        "UPDATE providers SET revision=2,name='Changed' WHERE implementation='torznab'",
        (),
    )
    .await?;
    assert_eq!(scalar(&c, "SELECT count(*) FROM provider_tests").await, 0);
    // This is the service's post-network CAS pattern: a stale completion writes zero rows.
    let cas = "INSERT INTO provider_tests(provider_id,config_revision,tested_at,status,error_code) SELECT id,revision,1720000001,'failure','timeout' FROM providers WHERE id=? AND revision=? ON CONFLICT(provider_id) DO UPDATE SET config_revision=excluded.config_revision,tested_at=excluded.tested_at,status=excluded.status,error_code=excluded.error_code";
    assert_eq!(
        c.execute(cas, params!["00000000-0000-0000-0000-000000000001", 1])
            .await?,
        0
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM provider_tests").await, 0);
    assert_eq!(
        c.execute(cas, params!["00000000-0000-0000-0000-000000000001", 2])
            .await?,
        1
    );
    assert_eq!(
        c.execute(cas, params!["00000000-0000-0000-0000-000000000001", 2])
            .await?,
        1
    );
    assert_eq!(scalar(&c,"SELECT count(*) FROM provider_tests WHERE config_revision=2 AND status='failure' AND error_code='timeout'").await,1);
    assert!(
        c.execute("UPDATE provider_tests SET config_revision=1", ())
            .await
            .is_err()
    );
    // Scope maintenance invalidates existing observations too; runtime replacements also bump revision.
    c.execute(
        "UPDATE provider_scopes SET categories='[5030]' WHERE implementation='torznab'",
        (),
    )
    .await?;
    assert_eq!(scalar(&c, "SELECT count(*) FROM provider_tests").await, 0);
    c.execute(cas, params!["00000000-0000-0000-0000-000000000001", 2])
        .await?;
    c.execute("DELETE FROM providers WHERE implementation='torznab'", ())
        .await?;
    assert_eq!(scalar(&c, "SELECT count(*) FROM provider_tests").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM provider_scopes").await, 0);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM providers WHERE implementation='qbittorrent'"
        )
        .await,
        1
    );
    Ok(())
}

#[tokio::test]
async fn indexer_scope_options_upgrade_rollback_constraints_and_reopen() -> Result<(), Error> {
    let files = Sandbox::new();
    let raw = libsql::Builder::new_local(files.db()).build().await?;
    let c = raw.connect()?;
    c.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    for (index, (name, sql)) in [
        (
            "prototype",
            include_str!("../../migrations/0001_prototype.sql"),
        ),
        (
            "media_relations",
            include_str!("../../migrations/0002_media_relations.sql"),
        ),
        (
            "snapshot_imports",
            include_str!("../../migrations/0003_snapshot_imports.sql"),
        ),
        (
            "quality_definitions",
            include_str!("../../migrations/0004_quality_definitions.sql"),
        ),
        (
            "episode_metadata",
            include_str!("../../migrations/0005_episode_metadata.sql"),
        ),
        (
            "file_metadata",
            include_str!("../../migrations/0006_file_metadata.sql"),
        ),
        (
            "library_settings",
            include_str!("../../migrations/0007_library_settings.sql"),
        ),
        (
            "manual_import_journal",
            include_str!("../../migrations/0008_manual_import_journal.sql"),
        ),
        (
            "provider_configuration",
            include_str!("../../migrations/0009_provider_configuration.sql"),
        ),
        (
            "provider_test_results",
            include_str!("../../migrations/0010_provider_test_results.sql"),
        ),
    ]
    .iter()
    .enumerate()
    {
        c.execute_batch(sql).await?;
        let checksum: String = ring::digest::digest(&ring::digest::SHA256, sql.as_bytes())
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        c.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![index as i64 + 1, *name, checksum, *sql],
        )
        .await?;
    }

    // Actual schema 10 has no option columns. Preserve both protocols/domains and client scopes.
    for (id, implementation) in [(1, "torznab"), (2, "newznab"), (3, "qbittorrent")] {
        let id = format!("00000000-0000-0000-0000-{id:012}");
        c.execute(
            "INSERT INTO providers VALUES(?,?,?,1,1,1,1,'https://example.test/api',zeroblob(29))",
            params![id.clone(), implementation, implementation],
        )
        .await?;
        for domain in ["tv", "movies"] {
            if implementation == "qbittorrent" {
                c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority) VALUES(?,?,?,?,0,0)",params![id.clone(),implementation,domain,domain]).await?;
            } else {
                c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories) VALUES(?,?,?,'[2000]','[]')",params![id.clone(),implementation,domain]).await?;
            }
        }
        if implementation != "qbittorrent" {
            c.execute(
                "INSERT INTO provider_tests VALUES(?,1,1720000000,'success',NULL)",
                [id],
            )
            .await?;
        }
    }
    let tx = c.transaction().await?;
    tx.execute_batch(include_str!(
        "../../migrations/0011_indexer_scope_options.sql"
    ))
    .await?;
    assert!(
        tx.execute(
            "UPDATE provider_scopes SET remove_year=2 WHERE media_type='movies'",
            ()
        )
        .await
        .is_err()
    );
    tx.rollback().await?;
    assert_eq!(scalar(&c,"SELECT count(*) FROM pragma_table_info('provider_scopes') WHERE name IN ('remove_year','anime_standard_format_search')").await,0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM provider_tests").await, 2);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        10
    );
    assert_eq!(scalar(&c,"SELECT count(*) FROM sqlite_schema WHERE type='trigger' AND name='provider_scope_update_invalidates_test'").await,1);
    // Rollback restores the old trigger's behavior, not merely its name.
    let tx = c.transaction().await?;
    tx.execute(
        "UPDATE provider_scopes SET categories='[2001]' WHERE implementation='torznab'",
        (),
    )
    .await?;
    assert_eq!(scalar(&tx, "SELECT count(*) FROM provider_tests").await, 1);
    tx.rollback().await?;
    drop(c);
    drop(raw);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_some());
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    assert_eq!(scalar(&c,"SELECT count(*) FROM providers WHERE revision=1 AND credentials=zeroblob(29) AND endpoint='https://example.test/api' AND name=implementation").await,3);
    assert_eq!(scalar(&c, "SELECT count(*) FROM provider_scopes").await, 6);
    assert_eq!(scalar(&c,"SELECT count(*) FROM provider_scopes WHERE implementation IN ('torznab','newznab') AND categories='[2000]' AND anime_categories='[]' AND ((media_type='tv' AND anime_standard_format_search=0 AND remove_year IS NULL) OR (media_type='movies' AND remove_year=0 AND anime_standard_format_search IS NULL))").await,4);
    assert_eq!(scalar(&c,"SELECT count(*) FROM provider_scopes WHERE implementation='qbittorrent' AND category=media_type AND anime_standard_format_search IS NULL AND remove_year IS NULL").await,2);
    assert_eq!(scalar(&c,"SELECT count(*) FROM provider_tests WHERE config_revision=1 AND tested_at=1720000000 AND status='success' AND error_code IS NULL").await,2);
    for (column, domain) in [
        ("anime_standard_format_search", "tv"),
        ("remove_year", "movies"),
    ] {
        for value in ["NULL", "2", "-1", "0.5", "'true'", "x'00'"] {
            let sql = format!(
                "UPDATE provider_scopes SET {column}={value} WHERE implementation='torznab' AND media_type='{domain}'"
            );
            assert!(c.execute(&sql, ()).await.is_err(), "accepted {sql}");
            let (anime, year) = if domain == "tv" {
                (value, "NULL")
            } else {
                ("NULL", value)
            };
            let sql = format!(
                "INSERT OR REPLACE INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES('00000000-0000-0000-0000-000000000001','torznab','{domain}','[2000]','[]',{anime},{year})"
            );
            assert!(c.execute(&sql, ()).await.is_err(), "accepted {sql}");
        }
        let opposite = if domain == "tv" { "movies" } else { "tv" };
        assert!(
            c.execute(
                &format!("UPDATE provider_scopes SET {column}=0 WHERE media_type='{opposite}'"),
                ()
            )
            .await
            .is_err()
        );
        assert!(
            c.execute(
                &format!(
                    "UPDATE provider_scopes SET {column}=0 WHERE implementation='qbittorrent'"
                ),
                ()
            )
            .await
            .is_err()
        );
    }
    for sql in [
        "INSERT OR REPLACE INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES('00000000-0000-0000-0000-000000000001','torznab','tv','[2000]','[]',0,0)",
        "INSERT OR REPLACE INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES('00000000-0000-0000-0000-000000000001','torznab','movies','[2000]','[]',0,0)",
        "INSERT OR REPLACE INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,anime_standard_format_search) VALUES('00000000-0000-0000-0000-000000000003','qbittorrent','tv','tv',0,0,0)",
        "INSERT OR REPLACE INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,remove_year) VALUES('00000000-0000-0000-0000-000000000003','qbittorrent','movies','movies',0,0,0)",
    ] {
        assert!(c.execute(sql, ()).await.is_err(), "accepted {sql}");
    }
    assert_eq!(scalar(&c, "SELECT count(*) FROM provider_tests").await, 2);
    c.execute("UPDATE provider_scopes SET anime_standard_format_search=1 WHERE implementation='torznab' AND media_type='tv'",()).await?;
    c.execute("UPDATE provider_scopes SET remove_year=1 WHERE implementation='newznab' AND media_type='movies'",()).await?;
    assert_eq!(scalar(&c, "SELECT count(*) FROM provider_tests").await, 0);
    drop(c);
    drop(db);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_none());
    let c = db.connect().await?;
    assert_eq!(scalar(&c,"SELECT count(*) FROM provider_scopes WHERE anime_standard_format_search=1 OR remove_year=1").await,2);
    assert_eq!(scalar(&c, "SELECT count(*) FROM provider_tests").await, 0);
    Ok(())
}

#[tokio::test]
async fn qbittorrent_options_upgrade_ownership_rollback_and_reopen() -> Result<(), Error> {
    let files = Sandbox::new();
    let raw = libsql::Builder::new_local(files.db()).build().await?;
    let c = raw.connect()?;
    c.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    for (index, (name, sql)) in [
        (
            "prototype",
            include_str!("../../migrations/0001_prototype.sql"),
        ),
        (
            "media_relations",
            include_str!("../../migrations/0002_media_relations.sql"),
        ),
        (
            "snapshot_imports",
            include_str!("../../migrations/0003_snapshot_imports.sql"),
        ),
        (
            "quality_definitions",
            include_str!("../../migrations/0004_quality_definitions.sql"),
        ),
        (
            "episode_metadata",
            include_str!("../../migrations/0005_episode_metadata.sql"),
        ),
        (
            "file_metadata",
            include_str!("../../migrations/0006_file_metadata.sql"),
        ),
        (
            "library_settings",
            include_str!("../../migrations/0007_library_settings.sql"),
        ),
        (
            "manual_import_journal",
            include_str!("../../migrations/0008_manual_import_journal.sql"),
        ),
        (
            "provider_configuration",
            include_str!("../../migrations/0009_provider_configuration.sql"),
        ),
        (
            "provider_test_results",
            include_str!("../../migrations/0010_provider_test_results.sql"),
        ),
    ]
    .iter()
    .enumerate()
    {
        c.execute_batch(sql).await?;
        let checksum: String = ring::digest::digest(&ring::digest::SHA256, sql.as_bytes())
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        c.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![index as i64 + 1, *name, checksum, *sql],
        )
        .await?;
    }

    // Actual schema 10 has no option columns. Preserve both protocols/domains and client scopes.
    for (id, implementation) in [(1, "torznab"), (2, "newznab"), (3, "qbittorrent")] {
        let id = format!("00000000-0000-0000-0000-{id:012}");
        c.execute(
            "INSERT INTO providers VALUES(?,?,?,1,1,1,1,'https://example.test/api',zeroblob(29))",
            params![id.clone(), implementation, implementation],
        )
        .await?;
        for domain in ["tv", "movies"] {
            if implementation == "qbittorrent" {
                c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority) VALUES(?,?,?,?,0,0)",params![id.clone(),implementation,domain,domain]).await?;
            } else {
                c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories) VALUES(?,?,?,'[2000]','[]')",params![id.clone(),implementation,domain]).await?;
            }
        }
        if implementation != "qbittorrent" {
            c.execute(
                "INSERT INTO provider_tests VALUES(?,1,1720000000,'success',NULL)",
                [id],
            )
            .await?;
        }
    }

    let sql = include_str!("../../migrations/0011_indexer_scope_options.sql");
    c.execute_batch(sql).await?;
    let checksum: String = ring::digest::digest(&ring::digest::SHA256, sql.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    c.execute("INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(11,'indexer_scope_options',?,?)",params![checksum,sql]).await?;
    // Schema 11 permits cross-domain imported-category collisions; upgrade must reject intact.
    c.execute("UPDATE provider_scopes SET imported_category='tv/child' WHERE implementation='qbittorrent' AND media_type='movies'",()).await?;
    let tx = c.transaction().await?;
    assert!(
        tx.execute_batch(include_str!(
            "../../migrations/0012_qbittorrent_options.sql"
        ))
        .await
        .is_err()
    );
    tx.rollback().await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM pragma_table_info('provider_scopes') WHERE name='initial_state'"
        )
        .await,
        0
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM provider_tests").await, 2);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM provider_scopes WHERE imported_category='tv/child'"
        )
        .await,
        1
    );
    assert!(c.execute("INSERT INTO provider_tests VALUES('00000000-0000-0000-0000-000000000003',1,1,'success',NULL)",()).await.is_err());
    let tx = c.transaction().await?;
    tx.execute(
        "UPDATE provider_scopes SET categories='[2001]' WHERE implementation='torznab'",
        (),
    )
    .await?;
    assert_eq!(scalar(&tx, "SELECT count(*) FROM provider_tests").await, 1);
    tx.rollback().await?;
    c.execute("UPDATE provider_scopes SET imported_category='movies/imported' WHERE implementation='qbittorrent' AND media_type='movies'",()).await?;
    drop(c);
    drop(raw);
    let db = Database::open_local(files.db()).await?;
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM providers WHERE revision=1 AND credentials=zeroblob(29)"
        )
        .await,
        3
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM provider_tests WHERE tested_at=1720000000"
        )
        .await,
        2
    );
    assert_eq!(scalar(&c,"SELECT count(*) FROM provider_scopes WHERE implementation='qbittorrent' AND initial_state='started' AND content_layout='default' AND sequential_order=0 AND first_last_first=0 AND add_tags=0").await,2);
    assert_eq!(scalar(&c,"SELECT count(*) FROM provider_scopes WHERE implementation!='qbittorrent' AND initial_state IS NULL AND content_layout IS NULL AND sequential_order IS NULL AND first_last_first IS NULL AND add_tags IS NULL").await,4);
    for assignment in [
        "initial_state=NULL",
        "initial_state='paused'",
        "initial_state=1",
        "content_layout=NULL",
        "content_layout='invalid'",
        "sequential_order=NULL",
        "sequential_order=0.5",
        "first_last_first=2",
        "add_tags='yes'",
        "add_tags=1",
    ] {
        assert!(c.execute(&format!("UPDATE provider_scopes SET {assignment} WHERE implementation='qbittorrent' AND media_type='movies'"),()).await.is_err(),"accepted {assignment}");
    }
    for assignment in [
        "initial_state='started'",
        "content_layout='default'",
        "sequential_order=0",
        "first_last_first=0",
        "add_tags=0",
    ] {
        assert!(
            c.execute(
                &format!("UPDATE provider_scopes SET {assignment} WHERE implementation='torznab'"),
                ()
            )
            .await
            .is_err()
        );
    }
    for value in ["tv", "tv/child", "movies/imported/child"] {
        let domain = if value.starts_with("tv") {
            "movies"
        } else {
            "tv"
        };
        assert!(c.execute("UPDATE provider_scopes SET imported_category=? WHERE implementation='qbittorrent' AND media_type=?",params![value,domain]).await.is_err());
    }
    // Slash boundary is literal: sibling prefixes and SQL wildcard characters remain valid.
    c.execute("UPDATE provider_scopes SET category='tv2',imported_category='tv%_done' WHERE implementation='qbittorrent' AND media_type='movies'",()).await?;
    c.execute("UPDATE provider_scopes SET initial_state='forced',content_layout='subfolder',sequential_order=1,first_last_first=1,add_tags=1 WHERE implementation='qbittorrent' AND media_type='tv'",()).await?;
    c.execute("INSERT INTO provider_tests VALUES('00000000-0000-0000-0000-000000000003',1,1720000001,'success',NULL)",()).await?;
    assert!(c.execute("UPDATE provider_tests SET config_revision=2 WHERE provider_id='00000000-0000-0000-0000-000000000003'",()).await.is_err());
    assert!(c.execute("UPDATE provider_tests SET provider_id='00000000-0000-0000-0000-000000000003' WHERE provider_id='00000000-0000-0000-0000-000000000001'",()).await.is_err());
    drop(c);
    drop(db);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_none());
    let c = db.connect().await?;
    assert_eq!(scalar(&c, "SELECT count(*) FROM provider_tests").await, 3);
    c.execute("UPDATE provider_scopes SET initial_state='stopped' WHERE implementation='qbittorrent' AND media_type='tv'",()).await?;
    assert_eq!(scalar(&c, "SELECT count(*) FROM provider_tests").await, 2);
    // Invalid INSERT follows the same constraints; rollback restores the removed scope.
    let tx = c.transaction().await?;
    tx.execute(
        "DELETE FROM provider_scopes WHERE implementation='qbittorrent' AND media_type='movies'",
        (),
    )
    .await?;
    for (state, cat) in [("NULL", "'movies'"), ("'started'", "'tv/child'")] {
        assert!(tx.execute(&format!("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES('00000000-0000-0000-0000-000000000003','qbittorrent','movies',{cat},0,0,{state},'default',0,0,0)"),()).await.is_err());
    }
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
async fn provider_snapshot_mapping_upgrade_rollback_and_reopen() -> Result<(), Error> {
    let files = Sandbox::new();
    let raw = libsql::Builder::new_local(files.db()).build().await?;
    let c = raw.connect()?;
    c.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    for (index, (name, sql)) in [
        (
            "prototype",
            include_str!("../../migrations/0001_prototype.sql"),
        ),
        (
            "media_relations",
            include_str!("../../migrations/0002_media_relations.sql"),
        ),
        (
            "snapshot_imports",
            include_str!("../../migrations/0003_snapshot_imports.sql"),
        ),
        (
            "quality_definitions",
            include_str!("../../migrations/0004_quality_definitions.sql"),
        ),
        (
            "episode_metadata",
            include_str!("../../migrations/0005_episode_metadata.sql"),
        ),
        (
            "file_metadata",
            include_str!("../../migrations/0006_file_metadata.sql"),
        ),
        (
            "library_settings",
            include_str!("../../migrations/0007_library_settings.sql"),
        ),
        (
            "manual_import_journal",
            include_str!("../../migrations/0008_manual_import_journal.sql"),
        ),
        (
            "provider_configuration",
            include_str!("../../migrations/0009_provider_configuration.sql"),
        ),
        (
            "provider_test_results",
            include_str!("../../migrations/0010_provider_test_results.sql"),
        ),
        (
            "indexer_scope_options",
            include_str!("../../migrations/0011_indexer_scope_options.sql"),
        ),
        (
            "qbittorrent_options",
            include_str!("../../migrations/0012_qbittorrent_options.sql"),
        ),
    ]
    .iter()
    .enumerate()
    {
        c.execute_batch(sql).await?;
        let checksum: String = ring::digest::digest(&ring::digest::SHA256, sql.as_bytes())
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        c.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![index as i64 + 1, *name, checksum, *sql],
        )
        .await?;
    }
    c.execute_batch("INSERT INTO snapshot_imports(application,fingerprint,schema_version) VALUES('sonarr','abc',233);INSERT INTO providers VALUES('00000000-0000-0000-0000-000000000001','torznab','Kept',0,1,1,1,'https://example.test/api',zeroblob(29));INSERT INTO provider_tests VALUES('00000000-0000-0000-0000-000000000001',1,1,'success',NULL);").await?;
    let tx = c.transaction().await?;
    tx.execute_batch(include_str!(
        "../../migrations/0013_snapshot_provider_mappings.sql"
    ))
    .await?;
    assert!(
        tx.execute(
            "INSERT INTO snapshot_provider_mappings VALUES('sonarr','abc','Indexers',1,'bad-id',1)",
            ()
        )
        .await
        .is_err()
    );
    tx.rollback().await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM sqlite_schema WHERE name='snapshot_provider_mappings'"
        )
        .await,
        0
    );
    drop(c);
    drop(raw);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_some());
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM providers WHERE name='Kept' AND credentials=zeroblob(29)"
        )
        .await,
        1
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM provider_tests").await, 1);
    for sql in [
        "INSERT INTO snapshot_provider_mappings VALUES('radarr','abc','Indexers',1,'00000000-0000-0000-0000-000000000001',1)",
        "INSERT INTO snapshot_provider_mappings VALUES('sonarr','abc','Other',1,'00000000-0000-0000-0000-000000000001',1)",
        "INSERT INTO snapshot_provider_mappings VALUES('sonarr','abc','Indexers',0,'00000000-0000-0000-0000-000000000001',1)",
        "INSERT INTO snapshot_provider_mappings VALUES('sonarr','abc','Indexers',1,'00000000-0000-0000-0000-000000000001',0)",
    ] {
        assert!(c.execute(sql, ()).await.is_err());
    }
    c.execute_batch("INSERT INTO snapshot_provider_mappings VALUES('sonarr','abc','Indexers',1,'00000000-0000-0000-0000-000000000001',1);INSERT INTO snapshot_provider_mappings VALUES('sonarr','abc','DownloadClients',1,'00000000-0000-0000-0000-000000000001',1);DELETE FROM providers;").await?;
    // Intentional absent provider FK preserves deletion and lets replay detect dangling mappings.
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM snapshot_provider_mappings").await,
        2
    );
    drop(c);
    drop(db);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_none());
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM snapshot_provider_mappings").await,
        2
    );
    Ok(())
}

#[tokio::test]
async fn configured_roots_upgrade_rollback_domains_and_reopen() -> Result<(), Error> {
    let files = Sandbox::new();
    let raw = libsql::Builder::new_local(files.db()).build().await?;
    let c = raw.connect()?;
    c.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    for (index, (name, sql)) in [
        (
            "prototype",
            include_str!("../../migrations/0001_prototype.sql"),
        ),
        (
            "media_relations",
            include_str!("../../migrations/0002_media_relations.sql"),
        ),
        (
            "snapshot_imports",
            include_str!("../../migrations/0003_snapshot_imports.sql"),
        ),
        (
            "quality_definitions",
            include_str!("../../migrations/0004_quality_definitions.sql"),
        ),
        (
            "episode_metadata",
            include_str!("../../migrations/0005_episode_metadata.sql"),
        ),
        (
            "file_metadata",
            include_str!("../../migrations/0006_file_metadata.sql"),
        ),
        (
            "library_settings",
            include_str!("../../migrations/0007_library_settings.sql"),
        ),
        (
            "manual_import_journal",
            include_str!("../../migrations/0008_manual_import_journal.sql"),
        ),
        (
            "provider_configuration",
            include_str!("../../migrations/0009_provider_configuration.sql"),
        ),
        (
            "provider_test_results",
            include_str!("../../migrations/0010_provider_test_results.sql"),
        ),
        (
            "indexer_scope_options",
            include_str!("../../migrations/0011_indexer_scope_options.sql"),
        ),
        (
            "qbittorrent_options",
            include_str!("../../migrations/0012_qbittorrent_options.sql"),
        ),
        (
            "snapshot_provider_mappings",
            include_str!("../../migrations/0013_snapshot_provider_mappings.sql"),
        ),
    ]
    .iter()
    .enumerate()
    {
        c.execute_batch(sql).await?;
        let checksum: String = ring::digest::digest(&ring::digest::SHA256, sql.as_bytes())
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        c.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![index as i64 + 1, *name, checksum, *sql],
        )
        .await?;
    }
    c.execute_batch("INSERT INTO series(id,title,path) VALUES(1,'Kept','/tv/Kept');INSERT INTO movie_metadata(id,title) VALUES(1,'Movie');INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/Movie');").await?;
    let tx = c.transaction().await?;
    tx.execute_batch(include_str!("../../migrations/0014_root_folders.sql"))
        .await?;
    assert!(
        tx.execute(
            "INSERT INTO root_folders(media_type,path) VALUES('other','/media')",
            ()
        )
        .await
        .is_err()
    );
    tx.rollback().await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM sqlite_schema WHERE name='root_folders'"
        )
        .await,
        0
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        13
    );
    drop(c);
    drop(raw);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_some());
    let c = db.connect().await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM series WHERE id=1 AND path='/tv/Kept'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM movies WHERE id=1 AND path='/movies/Movie'"
        )
        .await,
        1
    );
    for path in [
        "/",
        "relative",
        "/media/",
        "/media//tv",
        "/media/../tv",
        "/media/./tv",
        "/media\\tv",
        "/media\ntv",
    ] {
        assert!(
            c.execute(
                "INSERT INTO root_folders(media_type,path) VALUES('tv',?)",
                [path]
            )
            .await
            .is_err(),
            "accepted {path}"
        );
    }
    c.execute_batch(
        "INSERT INTO root_folders(media_type,path) VALUES('tv','/media'),('movies','/media');",
    )
    .await?;
    assert!(
        c.execute(
            "INSERT INTO root_folders(media_type,path) VALUES('tv','/media')",
            ()
        )
        .await
        .is_err()
    );
    let old = scalar(&c, "SELECT id FROM root_folders WHERE media_type='tv'").await;
    c.execute("DELETE FROM root_folders WHERE media_type='tv'", ())
        .await?;
    c.execute(
        "INSERT INTO root_folders(media_type,path) VALUES('tv','/media')",
        (),
    )
    .await?;
    assert!(scalar(&c, "SELECT id FROM root_folders WHERE media_type='tv'").await > old);
    drop(c);
    drop(db);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_none());
    let c = db.connect().await?;
    assert_eq!(scalar(&c, "SELECT count(*) FROM root_folders").await, 2);
    Ok(())
}

#[tokio::test]
async fn remote_mappings_upgrade_rollback_constraints_and_reopen() -> Result<(), Error> {
    let files = Sandbox::new();
    let raw = libsql::Builder::new_local(files.db()).build().await?;
    let c = raw.connect()?;
    c.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    for (index, (name, sql)) in [
        (
            "prototype",
            include_str!("../../migrations/0001_prototype.sql"),
        ),
        (
            "media_relations",
            include_str!("../../migrations/0002_media_relations.sql"),
        ),
        (
            "snapshot_imports",
            include_str!("../../migrations/0003_snapshot_imports.sql"),
        ),
        (
            "quality_definitions",
            include_str!("../../migrations/0004_quality_definitions.sql"),
        ),
        (
            "episode_metadata",
            include_str!("../../migrations/0005_episode_metadata.sql"),
        ),
        (
            "file_metadata",
            include_str!("../../migrations/0006_file_metadata.sql"),
        ),
        (
            "library_settings",
            include_str!("../../migrations/0007_library_settings.sql"),
        ),
        (
            "manual_import_journal",
            include_str!("../../migrations/0008_manual_import_journal.sql"),
        ),
        (
            "provider_configuration",
            include_str!("../../migrations/0009_provider_configuration.sql"),
        ),
        (
            "provider_test_results",
            include_str!("../../migrations/0010_provider_test_results.sql"),
        ),
        (
            "indexer_scope_options",
            include_str!("../../migrations/0011_indexer_scope_options.sql"),
        ),
        (
            "qbittorrent_options",
            include_str!("../../migrations/0012_qbittorrent_options.sql"),
        ),
        (
            "snapshot_provider_mappings",
            include_str!("../../migrations/0013_snapshot_provider_mappings.sql"),
        ),
        (
            "root_folders",
            include_str!("../../migrations/0014_root_folders.sql"),
        ),
    ]
    .iter()
    .enumerate()
    {
        c.execute_batch(sql).await?;
        let checksum: String = ring::digest::digest(&ring::digest::SHA256, sql.as_bytes())
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        c.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![index as i64 + 1, *name, checksum, *sql],
        )
        .await?;
    }
    c.execute_batch("INSERT INTO series(id,title,path) VALUES(1,'Kept','/tv/Kept');INSERT INTO root_folders(media_type,path) VALUES('tv','/media');").await?;
    let tx = c.transaction().await?;
    tx.execute_batch(include_str!(
        "../../migrations/0015_remote_path_mappings.sql"
    ))
    .await?;
    tx.rollback().await?;
    assert_eq!(scalar(&c,"SELECT count(*) FROM sqlite_schema WHERE name IN ('remote_path_mappings','remote_mapping_revision')").await,0);
    assert_eq!(
        scalar(&c, "SELECT max(version) FROM schema_migrations").await,
        14
    );
    drop(c);
    drop(raw);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_some());
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE path='/tv/Kept'").await,
        1
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM root_folders").await, 1);
    for media in ["tv", "movies"] {
        c.execute("INSERT INTO remote_path_mappings(media_type,host,remote_path,remote_kind,remote_key,local_path) VALUES(?,'client','/remote','posix','/remote','/local')",[media]).await?;
    }
    for change in [
        "media_type='other'",
        "host='Client'",
        "remote_kind='other'",
        "remote_key='/wrong'",
        "local_path='/'",
        "local_path='/local/../other'",
        "revision=0",
        "revision=1",
        "id=30",
    ] {
        assert!(
            c.execute(
                &format!(
                    "UPDATE remote_path_mappings SET {change}{} WHERE media_type='tv'",
                    if change.starts_with("revision=") {
                        ""
                    } else {
                        ",revision=revision+1"
                    }
                ),
                ()
            )
            .await
            .is_err(),
            "{change}"
        );
    }
    assert!(c.execute("INSERT INTO remote_path_mappings(media_type,host,remote_path,remote_kind,remote_key,local_path) VALUES('tv','client','/remote','posix','/remote','/other')",()).await.is_err());
    c.execute(
        "UPDATE remote_path_mappings SET revision=2,local_path='/updated' WHERE media_type='tv'",
        (),
    )
    .await?;
    let old = scalar(
        &c,
        "SELECT id FROM remote_path_mappings WHERE media_type='tv'",
    )
    .await;
    c.execute("DELETE FROM remote_path_mappings WHERE media_type='tv'", ())
        .await?;
    c.execute("INSERT INTO remote_path_mappings(media_type,host,remote_path,remote_kind,remote_key,local_path) VALUES('tv','client','/remote','posix','/remote','/local')",()).await?;
    assert!(
        scalar(
            &c,
            "SELECT id FROM remote_path_mappings WHERE media_type='tv'"
        )
        .await
            > old
    );
    drop(c);
    drop(db);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_none());
    assert_eq!(
        scalar(
            &*db.connect().await?,
            "SELECT count(*) FROM remote_path_mappings"
        )
        .await,
        2
    );
    Ok(())
}

#[tokio::test]
async fn naming_settings_upgrade_rollback_domain_checks_and_reopen() -> Result<(), Error> {
    let files = Sandbox::new();
    let raw = libsql::Builder::new_local(files.db()).build().await?;
    let c = raw.connect()?;
    c.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    for (index, (name, sql)) in [
        (
            "prototype",
            include_str!("../../migrations/0001_prototype.sql"),
        ),
        (
            "media_relations",
            include_str!("../../migrations/0002_media_relations.sql"),
        ),
        (
            "snapshot_imports",
            include_str!("../../migrations/0003_snapshot_imports.sql"),
        ),
        (
            "quality_definitions",
            include_str!("../../migrations/0004_quality_definitions.sql"),
        ),
        (
            "episode_metadata",
            include_str!("../../migrations/0005_episode_metadata.sql"),
        ),
        (
            "file_metadata",
            include_str!("../../migrations/0006_file_metadata.sql"),
        ),
        (
            "library_settings",
            include_str!("../../migrations/0007_library_settings.sql"),
        ),
        (
            "manual_import_journal",
            include_str!("../../migrations/0008_manual_import_journal.sql"),
        ),
        (
            "provider_configuration",
            include_str!("../../migrations/0009_provider_configuration.sql"),
        ),
        (
            "provider_test_results",
            include_str!("../../migrations/0010_provider_test_results.sql"),
        ),
        (
            "indexer_scope_options",
            include_str!("../../migrations/0011_indexer_scope_options.sql"),
        ),
        (
            "qbittorrent_options",
            include_str!("../../migrations/0012_qbittorrent_options.sql"),
        ),
        (
            "snapshot_provider_mappings",
            include_str!("../../migrations/0013_snapshot_provider_mappings.sql"),
        ),
        (
            "root_folders",
            include_str!("../../migrations/0014_root_folders.sql"),
        ),
        (
            "remote_path_mappings",
            include_str!("../../migrations/0015_remote_path_mappings.sql"),
        ),
        (
            "download_refresh",
            include_str!("../../migrations/0016_download_refresh.sql"),
        ),
        (
            "import_history_order",
            include_str!("../../migrations/0017_import_history_order.sql"),
        ),
        (
            "snapshot_history",
            include_str!("../../migrations/0018_snapshot_history.sql"),
        ),
        (
            "profile_policy",
            include_str!("../../migrations/0019_profile_policy.sql"),
        ),
        (
            "snapshot_profiles",
            include_str!("../../migrations/0020_snapshot_profiles.sql"),
        ),
        (
            "metadata_refresh_commands",
            include_str!("../../migrations/0021_metadata_refresh_commands.sql"),
        ),
        (
            "snapshot_blocklist",
            include_str!("../../migrations/0022_snapshot_blocklist.sql"),
        ),
        (
            "blocklist_clear_commands",
            include_str!("../../migrations/0023_blocklist_clear_commands.sql"),
        ),
        (
            "release_catalog_policy",
            include_str!("../../migrations/0024_release_catalog_policy.sql"),
        ),
        (
            "rss_grab_journal",
            include_str!("../../migrations/0025_rss_grab_journal.sql"),
        ),
        (
            "download_processing",
            include_str!("../../migrations/0026_download_processing.sql"),
        ),
        (
            "targeted_search",
            include_str!("../../migrations/0027_targeted_search.sql"),
        ),
        (
            "same_path_replacements",
            include_str!("../../migrations/0028_same_path_replacements.sql"),
        ),
    ]
    .iter()
    .enumerate()
    {
        c.execute_batch(sql).await?;
        let checksum: String = ring::digest::digest(&ring::digest::SHA256, sql.as_bytes())
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        c.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![index as i64 + 1, *name, checksum, *sql],
        )
        .await?;
    }
    c.execute_batch("INSERT INTO series(id,title,path) VALUES(1,'Kept','/tv/Kept');")
        .await?;
    let tx = c.transaction().await?;
    tx.execute_batch(include_str!("../../migrations/0029_naming_settings.sql"))
        .await?;
    assert!(
        tx.execute(
            "INSERT INTO naming_settings(domain,rename_enabled,replace_illegal_characters,colon_replacement,revision) VALUES('bad',0,1,'smart',1)",
            ()
        )
        .await
        .is_err()
    );
    tx.rollback().await?;
    assert_eq!(
        scalar(&c,"SELECT count(*) FROM sqlite_schema WHERE name IN ('naming_settings','naming_settings_revision_step')").await,
        0
    );
    drop(c);
    drop(raw);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_some());
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE path='/tv/Kept'").await,
        1
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM naming_settings").await, 2);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM naming_settings WHERE domain='tv'").await,
        1
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM naming_settings WHERE domain='movies'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar(&c,"SELECT count(*) FROM naming_settings WHERE rename_enabled=0 AND replace_illegal_characters=1 AND colon_replacement='smart' AND custom_colon_replacement IS NULL AND revision=CASE domain WHEN 'tv' THEN 3 ELSE 1 END AND (standard_episode_format IS NULL)=(domain='movies') AND (daily_episode_format IS NULL)=(domain='movies') AND (anime_episode_format IS NULL)=(domain='movies') AND series_folder_format IS NULL AND (season_folder_format IS NULL)=(domain='movies') AND (specials_folder_format IS NULL)=(domain='movies') AND (domain='movies' OR (season_folder_format='Season {season}' AND specials_folder_format='Specials')) AND (multi_episode_style IS NULL)=(domain='movies') AND standard_movie_format IS NULL AND movie_folder_format IS NULL").await,
        2
    );
    for sql in [
        "UPDATE naming_settings SET revision=3,standard_movie_format='{Movie Title}' WHERE domain='tv'",
        "UPDATE naming_settings SET revision=3,movie_folder_format='{Movie Title}' WHERE domain='tv'",
        "UPDATE naming_settings SET revision=2,standard_episode_format='{Episode Title}' WHERE domain='movies'",
        "UPDATE naming_settings SET revision=2,series_folder_format='{Series Title}' WHERE domain='movies'",
        "UPDATE naming_settings SET revision=2,multi_episode_style=0 WHERE domain='movies'",
        "UPDATE naming_settings SET revision=3,colon_replacement='custom' WHERE domain='tv'",
        "UPDATE naming_settings SET revision=3,custom_colon_replacement=':' WHERE domain='tv'",
        "UPDATE naming_settings SET revision=3,colon_replacement='unsupported' WHERE domain='tv'",
        "UPDATE naming_settings SET revision=3,multi_episode_style=6 WHERE domain='tv'",
        "UPDATE naming_settings SET revision=5 WHERE domain='movies'",
        "UPDATE naming_settings SET revision=1 WHERE domain='movies'",
        "INSERT INTO naming_settings(domain,rename_enabled,replace_illegal_characters,colon_replacement,revision) VALUES('anime',0,1,'smart',1)",
    ] {
        assert!(c.execute(sql, ()).await.is_err(), "accepted {sql}");
    }
    assert_eq!(
        scalar(&c, "SELECT revision FROM naming_settings WHERE domain='tv'").await,
        3
    );
    c.execute("UPDATE naming_settings SET revision=4,colon_replacement='custom',custom_colon_replacement=':' WHERE domain='tv'",()).await?;
    c.execute(
        "UPDATE naming_settings SET revision=2 WHERE domain='movies'",
        (),
    )
    .await?;
    assert_eq!(
        scalar(&c, "SELECT revision FROM naming_settings WHERE domain='tv'").await,
        4
    );
    assert_eq!(
        scalar(&c,"SELECT count(*) FROM naming_settings WHERE domain='tv' AND colon_replacement='custom' AND custom_colon_replacement=':'").await,
        1
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT revision FROM naming_settings WHERE domain='movies'"
        )
        .await,
        2
    );
    drop(c);
    drop(db);
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_none());
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c,"SELECT count(*) FROM naming_settings WHERE colon_replacement='custom' AND custom_colon_replacement=':'").await,
        1
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM naming_settings").await, 2);
    Ok(())
}

/// #648 review: season_folder_defaults fills only rows naming_defaults left untouched.
/// A user who saved renaming-disabled settings with a null season format keeps that choice.
#[tokio::test]
async fn season_folder_defaults_skip_saved_naming_settings() -> Result<(), Error> {
    let files = Sandbox::new();
    let db = Database::open_local(files.0.join("db")).await?;
    let c = db.connect().await?;
    let reset = "DELETE FROM naming_settings;
        INSERT INTO naming_settings(domain,rename_enabled,replace_illegal_characters,colon_replacement,revision) VALUES('tv',0,1,'smart',1),('movies',0,1,'smart',1);";
    let defaults = include_str!("../../migrations/0238_naming_defaults.sql");
    let season = include_str!("../../migrations/0257_season_folder_defaults.sql");
    let text = |sql: &'static str| {
        let c = &c;
        async move {
            c.query(sql, ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<Option<String>>(0)
                .unwrap()
        }
    };
    // An untouched row gets both defaults.
    c.execute_batch(reset).await?;
    c.execute_batch(defaults).await?;
    c.execute_batch(season).await?;
    assert_eq!(
        text("SELECT season_folder_format FROM naming_settings WHERE domain='tv'").await,
        Some("Season {season}".to_owned())
    );
    assert_eq!(
        text("SELECT specials_folder_format FROM naming_settings WHERE domain='tv'").await,
        Some("Specials".to_owned())
    );
    assert_eq!(
        scalar(&c, "SELECT revision FROM naming_settings WHERE domain='tv'").await,
        3
    );
    // A saved row (renaming disabled, custom format, null season format) is preserved.
    c.execute_batch(reset).await?;
    c.execute_batch(defaults).await?;
    c.execute_batch(
        "UPDATE naming_settings SET standard_episode_format='Custom {Series Title}',revision=revision+1 WHERE domain='tv';",
    )
    .await?;
    c.execute_batch(season).await?;
    assert_eq!(
        text("SELECT season_folder_format FROM naming_settings WHERE domain='tv'").await,
        None
    );
    assert_eq!(
        text("SELECT specials_folder_format FROM naming_settings WHERE domain='tv'").await,
        None
    );
    assert_eq!(
        text("SELECT standard_episode_format FROM naming_settings WHERE domain='tv'").await,
        Some("Custom {Series Title}".to_owned())
    );
    assert_eq!(
        scalar(&c, "SELECT revision FROM naming_settings WHERE domain='tv'").await,
        3
    );
    Ok(())
}

/// 0260 resets the season_folder_naming health check dirtied by 0257 on fresh databases,
/// while preserving health state on populated or already-evaluated databases.
#[tokio::test]
async fn clear_season_folder_default_dirty_resets_only_untouched_fresh_state() -> Result<(), Error>
{
    let files = Sandbox::new();
    let db = Database::open_local(files.0.join("db")).await?;
    let c = db.connect().await?;
    let clear = include_str!("../../migrations/0260_clear_season_folder_default_dirty.sql");
    // Fresh DB starts clean after 0260 despite 0257 updating naming_settings.season_folder_format.
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM health_checks WHERE scope='tv' AND check_key='season_folder_naming' AND generation=0 AND pending_reasons=0 AND due_at IS NULL AND checked_at IS NULL"
        )
        .await,
        1
    );
    assert_eq!(
        scalar(&c, "SELECT sum(generation) FROM health_checks").await,
        0
    );
    // On a populated DB (a series exists), re-running 0260 must NOT reset dirty health state.
    c.execute_batch(
        "INSERT INTO series(id,title,path) VALUES(1,'Pilot','/tv/Pilot');
         INSERT INTO library_settings(media_type,series_id,season_folder) VALUES('tv',1,1);",
    )
    .await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT generation FROM health_checks WHERE scope='tv' AND check_key='season_folder_naming' AND pending_reasons=8 AND due_at=0"
        )
        .await,
        1
    );
    c.execute_batch(clear).await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT generation FROM health_checks WHERE scope='tv' AND check_key='season_folder_naming' AND pending_reasons=8 AND due_at=0"
        )
        .await,
        1
    );
    Ok(())
}

async fn schema_fingerprint(conn: &Connection) -> String {
    conn.query(
        "SELECT group_concat(type || ':' || name || ':' || coalesce(sql,''), char(10)) FROM (SELECT type,name,sql FROM sqlite_schema ORDER BY type,name)",
        (),
    )
    .await
    .unwrap()
    .next()
    .await
    .unwrap()
    .unwrap()
    .get::<Option<String>>(0)
    .unwrap()
    .unwrap_or_default()
}

#[tokio::test]
async fn manual_import_commands_upgrade_rollback_ownership_and_reopen() -> Result<(), Error> {
    let files = Sandbox::new();
    let raw = libsql::Builder::new_local(files.db()).build().await?;
    let c = raw.connect()?;
    c.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    for (index, (name, sql)) in [
        (
            "prototype",
            include_str!("../../migrations/0001_prototype.sql"),
        ),
        (
            "media_relations",
            include_str!("../../migrations/0002_media_relations.sql"),
        ),
        (
            "snapshot_imports",
            include_str!("../../migrations/0003_snapshot_imports.sql"),
        ),
        (
            "quality_definitions",
            include_str!("../../migrations/0004_quality_definitions.sql"),
        ),
        (
            "episode_metadata",
            include_str!("../../migrations/0005_episode_metadata.sql"),
        ),
        (
            "file_metadata",
            include_str!("../../migrations/0006_file_metadata.sql"),
        ),
        (
            "library_settings",
            include_str!("../../migrations/0007_library_settings.sql"),
        ),
        (
            "manual_import_journal",
            include_str!("../../migrations/0008_manual_import_journal.sql"),
        ),
        (
            "provider_configuration",
            include_str!("../../migrations/0009_provider_configuration.sql"),
        ),
        (
            "provider_test_results",
            include_str!("../../migrations/0010_provider_test_results.sql"),
        ),
        (
            "indexer_scope_options",
            include_str!("../../migrations/0011_indexer_scope_options.sql"),
        ),
        (
            "qbittorrent_options",
            include_str!("../../migrations/0012_qbittorrent_options.sql"),
        ),
        (
            "snapshot_provider_mappings",
            include_str!("../../migrations/0013_snapshot_provider_mappings.sql"),
        ),
        (
            "root_folders",
            include_str!("../../migrations/0014_root_folders.sql"),
        ),
        (
            "remote_path_mappings",
            include_str!("../../migrations/0015_remote_path_mappings.sql"),
        ),
        (
            "download_refresh",
            include_str!("../../migrations/0016_download_refresh.sql"),
        ),
        (
            "import_history_order",
            include_str!("../../migrations/0017_import_history_order.sql"),
        ),
        (
            "snapshot_history",
            include_str!("../../migrations/0018_snapshot_history.sql"),
        ),
        (
            "profile_policy",
            include_str!("../../migrations/0019_profile_policy.sql"),
        ),
        (
            "snapshot_profiles",
            include_str!("../../migrations/0020_snapshot_profiles.sql"),
        ),
        (
            "metadata_refresh_commands",
            include_str!("../../migrations/0021_metadata_refresh_commands.sql"),
        ),
        (
            "snapshot_blocklist",
            include_str!("../../migrations/0022_snapshot_blocklist.sql"),
        ),
        (
            "blocklist_clear_commands",
            include_str!("../../migrations/0023_blocklist_clear_commands.sql"),
        ),
        (
            "release_catalog_policy",
            include_str!("../../migrations/0024_release_catalog_policy.sql"),
        ),
        (
            "rss_grab_journal",
            include_str!("../../migrations/0025_rss_grab_journal.sql"),
        ),
        (
            "download_processing",
            include_str!("../../migrations/0026_download_processing.sql"),
        ),
        (
            "targeted_search",
            include_str!("../../migrations/0027_targeted_search.sql"),
        ),
        (
            "same_path_replacements",
            include_str!("../../migrations/0028_same_path_replacements.sql"),
        ),
        (
            "naming_settings",
            include_str!("../../migrations/0029_naming_settings.sql"),
        ),
    ]
    .iter()
    .enumerate()
    {
        c.execute_batch(sql).await?;
        let checksum: String = ring::digest::digest(&ring::digest::SHA256, sql.as_bytes())
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        c.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![index as i64 + 1, *name, checksum, *sql],
        )
        .await?;
    }
    c.execute_batch("INSERT INTO series(id,title,path) VALUES(1,'Kept','/tv/Kept');INSERT INTO seasons(series_id,number) VALUES(1,1);INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'One'),(2,1,1,2,'Two');").await?;

    // Seed one real, fully observed RSS-owned import so the disjointness guard has live data to reject.
    let indexer = uuid::Uuid::new_v4().to_string();
    let client = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'torznab','Indexer',1,1,1,1,'http://127.0.0.1:1/')",[indexer.clone()]).await?;
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES(?,'torznab','tv','[5000]','[]',0,NULL)",[indexer.clone()]).await?;
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'qbittorrent','Client',1,1,1,1,'http://fixture.invalid')",[client.clone()]).await?;
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES(?,'qbittorrent','tv','tv',0,0,'started','default',0,0,0)",[client.clone()]).await?;
    let rss_command = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO rss_commands(id,name,media_type,indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at) VALUES(?,'rss_sync','tv',?,1,?,1,100,100)",params![rss_command.clone(),indexer.clone(),client.clone()]).await?;
    let candidate = uuid::Uuid::new_v4().to_string();
    let hash = "a".repeat(40);
    c.execute("INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,movie_id,status,decision_reasons_json,created_at,updated_at) SELECT ?,id,media_type,indexer_id,indexer_revision,client_id,client_revision,?,'Release',?,1,NULL,'pending','[]',100,100 FROM rss_commands WHERE id=?",params![candidate.clone(),"c".repeat(64),vec![1u8;29],rss_command.clone()]).await?;
    c.execute(
        "INSERT INTO rss_candidate_episodes VALUES(?,1,1)",
        [candidate.clone()],
    )
    .await?;
    let identity = serde_json::json!({"version":1,"target":{"media_type":"episode","id":1},"hashes":[hash],"settings_fingerprint":"a".repeat(64),"payload_sha256":"b".repeat(64)}).to_string();
    c.execute(
        "UPDATE rss_candidates SET status='prepared',submission_identity_json=? WHERE id=?",
        params![identity, candidate.clone()],
    )
    .await?;
    c.execute(
        "INSERT INTO rss_hash_claims VALUES(?,?,?)",
        params![client.clone(), hash.clone(), candidate.clone()],
    )
    .await?;
    c.execute(
        "UPDATE rss_candidates SET status='submitting',private_payload=NULL WHERE id=?",
        [candidate.clone()],
    )
    .await?;
    c.execute(
        "UPDATE rss_candidates SET status='observed',observed_hash=? WHERE id=?",
        params![hash, candidate.clone()],
    )
    .await?;
    let owned_op = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO operations(id,media_type,episode_id,source,mode,destination,status,message) VALUES(?,'episode',1,'/download/tv','copy','/tv/Kept/one.mkv','preview','fixture')",[owned_op.clone()]).await?;
    c.execute(
        "INSERT INTO import_journal(operation_id,plan_json,phase) VALUES(?,'{}','preview')",
        [owned_op.clone()],
    )
    .await?;
    c.execute("INSERT INTO rss_candidate_imports(candidate_id,operation_id,quality_id,revision_json,provenance_json) VALUES(?,?,1,'{\"version\":1,\"real\":0,\"is_repack\":false}','{}')",params![candidate.clone(),owned_op.clone()]).await?;

    // A second, fully observed candidate on episode 2, kept unlinked so it can later prove the
    // reverse direction: it must still be rejected once episode 2's operation is manually claimed.
    let candidate2 = uuid::Uuid::new_v4().to_string();
    let hash2 = "e".repeat(40);
    c.execute("INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,movie_id,status,decision_reasons_json,created_at,updated_at) SELECT ?,id,media_type,indexer_id,indexer_revision,client_id,client_revision,?,'Release',?,1,NULL,'pending','[]',100,100 FROM rss_commands WHERE id=?",params![candidate2.clone(),"d".repeat(64),vec![1u8;29],rss_command.clone()]).await?;
    c.execute(
        "INSERT INTO rss_candidate_episodes VALUES(?,1,2)",
        [candidate2.clone()],
    )
    .await?;
    let identity2 = serde_json::json!({"version":1,"target":{"media_type":"episode","id":2},"hashes":[hash2],"settings_fingerprint":"a".repeat(64),"payload_sha256":"b".repeat(64)}).to_string();
    c.execute(
        "UPDATE rss_candidates SET status='prepared',submission_identity_json=? WHERE id=?",
        params![identity2, candidate2.clone()],
    )
    .await?;
    c.execute(
        "INSERT INTO rss_hash_claims VALUES(?,?,?)",
        params![client.clone(), hash2.clone(), candidate2.clone()],
    )
    .await?;
    c.execute(
        "UPDATE rss_candidates SET status='submitting',private_payload=NULL WHERE id=?",
        [candidate2.clone()],
    )
    .await?;
    c.execute(
        "UPDATE rss_candidates SET status='observed',observed_hash=? WHERE id=?",
        params![hash2, candidate2.clone()],
    )
    .await?;

    // A second, independent manually-previewed operation with no RSS ownership at all.
    let manual_op = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO operations(id,media_type,episode_id,source,mode,destination,status,message) VALUES(?,'episode',2,'/download/manual','copy','/tv/Kept/two.mkv','preview','fixture')",[manual_op.clone()]).await?;
    c.execute(
        "INSERT INTO import_journal(operation_id,plan_json,phase) VALUES(?,'{}','preview')",
        [manual_op.clone()],
    )
    .await?;
    let other_manual_op = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO operations(id,media_type,episode_id,source,mode,destination,status,message) VALUES(?,'episode',2,'/download/manual-2','copy','/tv/Kept/two-again.mkv','preview','fixture')",[other_manual_op.clone()]).await?;
    c.execute(
        "INSERT INTO import_journal(operation_id,plan_json,phase) VALUES(?,'{}','preview')",
        [other_manual_op.clone()],
    )
    .await?;
    let dangling_op = uuid::Uuid::new_v4().to_string();

    let before = schema_fingerprint(&c).await;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    tx.execute_batch(include_str!(
        "../../migrations/0030_manual_import_commands.sql"
    ))
    .await?;
    // Even before rollback, the fresh DDL already rejects an operation the RSS pipeline owns.
    assert!(
        tx.execute(
            "INSERT INTO manual_import_commands(id,batch_id,operation_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
            params![uuid::Uuid::new_v4().to_string(), uuid::Uuid::new_v4().to_string(), owned_op.clone()]
        )
        .await
        .is_err()
    );
    tx.rollback().await?;
    assert_eq!(
        schema_fingerprint(&c).await,
        before,
        "rollback of migration 30 must leave the prior schema (including the five DROP/CREATE-recreated sibling admit triggers) byte-identical"
    );
    drop(c);
    drop(raw);

    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_some());
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE path='/tv/Kept'").await,
        1
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM rss_candidate_imports").await,
        1
    );

    // The FK to operations(id) is structurally declared with ON DELETE RESTRICT...
    let mut fk = c
        .query("PRAGMA foreign_key_list(manual_import_commands)", ())
        .await?;
    let fk = fk.next().await?.unwrap();
    assert_eq!(fk.get::<String>(2)?, "operations"); // table
    assert_eq!(fk.get::<String>(3)?, "operation_id"); // from
    assert_eq!(fk.get::<String>(4)?, "id"); // to
    assert_eq!(fk.get::<String>(6)?, "RESTRICT"); // on_delete
    // ...but a dangling operation_id is actually rejected by the journal-existence admission
    // check first (an operation without a journal can never have been previewed); the FK itself
    // is unreachable on INSERT because that check subsumes it, which is why it is asserted above
    // structurally rather than behaviorally here.
    let message = c
        .execute(
            "INSERT INTO manual_import_commands(id,batch_id,operation_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
            params![uuid::Uuid::new_v4().to_string(), uuid::Uuid::new_v4().to_string(), dangling_op.clone()]
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("operation has no import journal"),
        "{message}"
    );

    // An operation already claimed by the automated RSS/search-grab pipeline cannot be submitted here.
    let message = c
        .execute(
            "INSERT INTO manual_import_commands(id,batch_id,operation_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
            params![uuid::Uuid::new_v4().to_string(), uuid::Uuid::new_v4().to_string(), owned_op.clone()]
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("operation is owned by automated download import"),
        "{message}"
    );

    // A batch groups independently claimable rows: two operations submitted together share one batch_id.
    let batch = uuid::Uuid::new_v4().to_string();
    let first = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO manual_import_commands(id,batch_id,operation_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
        params![first.clone(), batch.clone(), manual_op.clone()],
    )
    .await?;
    // Nor can the reverse: once manual_op is claimed above, a fresh RSS receipt for the same
    // operation (candidate2, fully observed on episode 2, otherwise eligible on its own) is
    // still rejected because manual_import_commands already owns it.
    let message = c
        .execute(
            "INSERT INTO rss_candidate_imports(candidate_id,operation_id,quality_id,revision_json,provenance_json) VALUES(?,?,1,'{\"version\":1,\"real\":0,\"is_repack\":false}','{}')",
            params![candidate2.clone(), manual_op.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("operation is owned by manual import command"),
        "{message}"
    );
    let second = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO manual_import_commands(id,batch_id,operation_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
        params![second.clone(), batch.clone(), other_manual_op.clone()],
    )
    .await?;
    assert_eq!(
        scalar(
            &c,
            &format!("SELECT count(*) FROM manual_import_commands WHERE batch_id='{batch}'")
        )
        .await,
        2
    );

    // One active command per operation: a second non-terminal row for the same operation is rejected...
    let message = c
        .execute(
            "INSERT INTO manual_import_commands(id,batch_id,operation_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
            params![uuid::Uuid::new_v4().to_string(), batch.clone(), manual_op.clone()]
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(message.contains("UNIQUE constraint failed"), "{message}");
    // Identity is immutable once queued.
    let message = c
        .execute(
            "UPDATE manual_import_commands SET operation_id=? WHERE id=?",
            params![other_manual_op.clone(), first.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("command identity is immutable"),
        "{message}"
    );
    // ...queued -> running -> failed retains the row as terminal (attempts/started_at/completed_at/error_code rules enforced).
    c.execute(
        "UPDATE manual_import_commands SET status='running',attempts=1,started_at=100 WHERE id=?",
        [first.clone()],
    )
    .await?;
    c.execute(
        "UPDATE manual_import_commands SET status='failed',completed_at=101,error_code='storage_error' WHERE id=?",
        [first.clone()],
    )
    .await?;
    // A queued -> running -> succeeded row is terminal too.
    c.execute(
        "UPDATE manual_import_commands SET status='running',attempts=1,started_at=100 WHERE id=?",
        [second.clone()],
    )
    .await?;
    c.execute(
        "UPDATE manual_import_commands SET status='succeeded',completed_at=101 WHERE id=?",
        [second.clone()],
    )
    .await?;
    // A queued -> cancelled row (direct, no attempt) is terminal as well.
    let third = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO manual_import_commands(id,batch_id,operation_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
        params![third.clone(), batch.clone(), other_manual_op.clone()],
    )
    .await?;
    let message = c
        .execute(
            "UPDATE manual_import_commands SET status='cancelled' WHERE id=?",
            [third.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("CHECK constraint failed"),
        "cancelling must still record completed_at: {message}"
    );
    c.execute(
        "UPDATE manual_import_commands SET status='cancelled',completed_at=101 WHERE id=?",
        [third.clone()],
    )
    .await?;
    // ...now that every prior row for manual_op is terminal, a fresh submission is admitted again.
    let fourth = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO manual_import_commands(id,batch_id,operation_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
        params![fourth.clone(), batch.clone(), manual_op.clone()],
    )
    .await?;

    // Active rows cannot be deleted; terminal rows can.
    let message = c
        .execute(
            "DELETE FROM manual_import_commands WHERE id=?",
            [fourth.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("active commands cannot be deleted"),
        "{message}"
    );
    c.execute(
        "DELETE FROM manual_import_commands WHERE id=?",
        [first.clone()],
    )
    .await?;
    assert_eq!(
        scalar(
            &c,
            &format!("SELECT count(*) FROM manual_import_commands WHERE id='{first}'")
        )
        .await,
        0
    );
    Ok(())
}

#[tokio::test]
async fn quality_reset_commands_upgrade_rollback_capacity_and_reopen() -> Result<(), Error> {
    let files = Sandbox::new();
    let raw = libsql::Builder::new_local(files.db()).build().await?;
    let c = raw.connect()?;
    c.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    for (index, (name, sql)) in [
        (
            "prototype",
            include_str!("../../migrations/0001_prototype.sql"),
        ),
        (
            "media_relations",
            include_str!("../../migrations/0002_media_relations.sql"),
        ),
        (
            "snapshot_imports",
            include_str!("../../migrations/0003_snapshot_imports.sql"),
        ),
        (
            "quality_definitions",
            include_str!("../../migrations/0004_quality_definitions.sql"),
        ),
        (
            "episode_metadata",
            include_str!("../../migrations/0005_episode_metadata.sql"),
        ),
        (
            "file_metadata",
            include_str!("../../migrations/0006_file_metadata.sql"),
        ),
        (
            "library_settings",
            include_str!("../../migrations/0007_library_settings.sql"),
        ),
        (
            "manual_import_journal",
            include_str!("../../migrations/0008_manual_import_journal.sql"),
        ),
        (
            "provider_configuration",
            include_str!("../../migrations/0009_provider_configuration.sql"),
        ),
        (
            "provider_test_results",
            include_str!("../../migrations/0010_provider_test_results.sql"),
        ),
        (
            "indexer_scope_options",
            include_str!("../../migrations/0011_indexer_scope_options.sql"),
        ),
        (
            "qbittorrent_options",
            include_str!("../../migrations/0012_qbittorrent_options.sql"),
        ),
        (
            "snapshot_provider_mappings",
            include_str!("../../migrations/0013_snapshot_provider_mappings.sql"),
        ),
        (
            "root_folders",
            include_str!("../../migrations/0014_root_folders.sql"),
        ),
        (
            "remote_path_mappings",
            include_str!("../../migrations/0015_remote_path_mappings.sql"),
        ),
        (
            "download_refresh",
            include_str!("../../migrations/0016_download_refresh.sql"),
        ),
        (
            "import_history_order",
            include_str!("../../migrations/0017_import_history_order.sql"),
        ),
        (
            "snapshot_history",
            include_str!("../../migrations/0018_snapshot_history.sql"),
        ),
        (
            "profile_policy",
            include_str!("../../migrations/0019_profile_policy.sql"),
        ),
        (
            "snapshot_profiles",
            include_str!("../../migrations/0020_snapshot_profiles.sql"),
        ),
        (
            "metadata_refresh_commands",
            include_str!("../../migrations/0021_metadata_refresh_commands.sql"),
        ),
        (
            "snapshot_blocklist",
            include_str!("../../migrations/0022_snapshot_blocklist.sql"),
        ),
        (
            "blocklist_clear_commands",
            include_str!("../../migrations/0023_blocklist_clear_commands.sql"),
        ),
        (
            "release_catalog_policy",
            include_str!("../../migrations/0024_release_catalog_policy.sql"),
        ),
        (
            "rss_grab_journal",
            include_str!("../../migrations/0025_rss_grab_journal.sql"),
        ),
        (
            "download_processing",
            include_str!("../../migrations/0026_download_processing.sql"),
        ),
        (
            "targeted_search",
            include_str!("../../migrations/0027_targeted_search.sql"),
        ),
        (
            "same_path_replacements",
            include_str!("../../migrations/0028_same_path_replacements.sql"),
        ),
        (
            "naming_settings",
            include_str!("../../migrations/0029_naming_settings.sql"),
        ),
        (
            "manual_import_commands",
            include_str!("../../migrations/0030_manual_import_commands.sql"),
        ),
    ]
    .iter()
    .enumerate()
    {
        c.execute_batch(sql).await?;
        let checksum: String = ring::digest::digest(&ring::digest::SHA256, sql.as_bytes())
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        c.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![index as i64 + 1, *name, checksum, *sql],
        )
        .await?;
    }

    // Capture the six sibling admit triggers exactly as migration 0030 left them, so the DROP/CREATE
    // bodies added by 0031 can be checked for byte-for-byte fidelity, not just presence of the new term.
    let sibling_admit_triggers = [
        "commands_admit",
        "metadata_refresh_admit",
        "blocklist_clear_admit",
        "rss_commands_admit",
        "search_commands_admit",
        "manual_import_commands_admit",
    ];
    let mut sibling_sql_before = std::collections::BTreeMap::new();
    for name in sibling_admit_triggers {
        let sql: String = c
            .query(
                "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name=?",
                [name],
            )
            .await?
            .next()
            .await?
            .unwrap()
            .get(0)?;
        sibling_sql_before.insert(name, sql);
    }

    // Move one movie quality definition away from its defaults so reset has something real to prove.
    c.execute("UPDATE quality_definitions SET min_size=999,max_size=999,preferred_size=999,title='Custom' WHERE media_type='movies' AND quality_id=(SELECT quality_id FROM quality_definitions WHERE media_type='movies' LIMIT 1)",()).await?;

    let before = schema_fingerprint(&c).await;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    tx.execute_batch(include_str!(
        "../../migrations/0031_quality_reset_commands.sql"
    ))
    .await?;
    // Even before rollback, the fresh DDL already rejects a command that isn't freshly enqueued.
    assert!(
        tx.execute(
            "INSERT INTO quality_reset_commands(id,media_type,reset_titles,next_attempt_at,created_at,status) VALUES(?,?,0,100,100,'running')",
            params![uuid::Uuid::new_v4().to_string(), "movies"]
        )
        .await
        .is_err()
    );
    tx.rollback().await?;
    assert_eq!(
        schema_fingerprint(&c).await,
        before,
        "rollback of migration 31 must leave the prior schema (including the six DROP/CREATE-recreated sibling admit triggers) byte-identical"
    );
    drop(c);
    drop(raw);

    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_some());
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM quality_definitions WHERE media_type='movies' AND title='Custom'"
        )
        .await,
        1
    );

    // A real upgrade DROP/CREATEs exactly the six known sibling admit triggers, and each recreated
    // body is byte-for-byte the migration-30 body with only the new capacity term inserted before
    // the limit; a `contains` check alone would miss drift elsewhere in the copied body. This test
    // opens the database through the real, current migration runner, so later migrations that also
    // DROP/CREATE these same six triggers (each appending one more chained capacity term, then
    // migration 33 making every term active-only) must be reflected here too, in the order they
    // were applied.
    let all_pool_tables = [
        "commands",
        "metadata_refresh_commands",
        "blocklist_clear_commands",
        "rss_commands",
        "search_commands",
        "manual_import_commands",
        "quality_reset_commands",
        "rescan_commands",
    ];
    for name in sibling_admit_triggers {
        let sql: String = c
            .query(
                "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name=?",
                [name],
            )
            .await?
            .next()
            .await?
            .unwrap()
            .get(0)?;
        let mut expected = sibling_sql_before[name]
            .replacen(
                ">=1024",
                "+(SELECT count(*) FROM quality_reset_commands)>=1024",
                1,
            )
            .replacen(">=1024", "+(SELECT count(*) FROM rescan_commands)>=1024", 1);
        for table in all_pool_tables {
            expected = expected.replacen(
                &format!("(SELECT count(*) FROM {table})"),
                &format!(
                    "(SELECT count(*) FROM {table} WHERE status IN ('queued','running','retry_wait'))"
                ),
                1,
            );
        }
        // Reopening also applies migration42: append only its exact health capacity term;
        // byte equality still detects changes to every historical admission predicate.
        assert_eq!(expected.matches(">=1024").count(), 1);
        expected = expected.replacen(
            ">=1024",
            "+(SELECT count(*) FROM health_commands WHERE status IN ('queued','running','retry_wait'))>=1024",
            1,
        );
        // 0054 adds only the exact scan capacity term; preserve every earlier predicate/comment.
        expected = expected.replacen(
            ">=1024",
            "+(SELECT count(*) FROM downloaded_scan_commands WHERE status IN ('queued','running','retry_wait'))>=1024",
            1,
        );
        // 0060 appends only the exact recycle bin cleanup capacity term.
        expected = expected.replacen(
            ">=1024",
            "+(SELECT count(*) FROM recycle_bin_cleanup_commands WHERE status IN ('queued','running','retry_wait'))>=1024",
            1,
        );
        // 0067 appends only the exact rename command capacity term (reasoning: pool membership grew by one).
        expected = expected.replacen(
            ">=1024",
            "+(SELECT count(*) FROM rename_commands WHERE status IN ('queued','running','retry_wait'))>=1024",
            1,
        );
        // 0052 permits unresolved defaults only; explicit and legacy admission keep the old scope/revision predicate.
        if matches!(name, "rss_commands_admit" | "search_commands_admit") {
            expected = expected.replace(
                "AND EXISTS(SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=NEW.client_id",
                "AND (NEW.selection_kind='default' OR EXISTS(SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=NEW.client_id",
            ).replace(
                "p.enabled=1)) THEN RAISE(ABORT,'invalid RSS provider",
                "p.enabled=1))) THEN RAISE(ABORT,'invalid RSS provider",
            );
        }
        // 0058 resolves client kind/protocol through the provider_implementations registry;
        // only the qBittorrent literal changes, every other predicate byte is still compared.
        expected = expected.replace(
            "p.implementation='qbittorrent'",
            if matches!(name, "rss_commands_admit" | "search_commands_admit") {
                "p.implementation IN (SELECT c.implementation FROM provider_implementations c JOIN provider_implementations i ON i.protocol=c.protocol JOIN providers x ON x.implementation=i.implementation WHERE c.kind='download_client' AND x.id=NEW.indexer_id)"
            } else {
                "p.implementation IN (SELECT implementation FROM provider_implementations WHERE kind='download_client')"
            },
        );
        // Reasoning: reopening also applies migration 0068, which widens the RSS admission trigger's indexer
        // implementation list to include torrentrss, and migration 0090 (indexer breadth), which widens it to
        // the nine trackers and widens search_commands_admit to the seven searchable trackers (the RSS-only
        // iptorrents and torrentleech cannot search). Every other byte must still match exactly.
        if name == "rss_commands_admit" {
            expected = expected.replace(
                "p.implementation IN ('torznab','newznab')",
                "p.implementation IN ('torznab','newznab','torrentrss','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato')",
            );
        }
        if name == "search_commands_admit" {
            expected = expected.replace(
                "p.implementation IN ('torznab','newznab')",
                "p.implementation IN ('torznab','newznab','nyaa','fanzub','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato')",
            );
        }
        assert_eq!(sql, expected, "{name} drifted from a faithful DROP/CREATE");
    }

    // One active reset per media domain: a second 'movies' submission is rejected while the first is queued...
    let id = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO quality_reset_commands(id,media_type,reset_titles,next_attempt_at,created_at) VALUES(?,?,1,100,100)",
        params![id.clone(), "movies"],
    )
    .await?;
    let message = c
        .execute(
            "INSERT INTO quality_reset_commands(id,media_type,reset_titles,next_attempt_at,created_at) VALUES(?,?,0,100,100)",
            params![uuid::Uuid::new_v4().to_string(), "movies"],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(message.contains("UNIQUE constraint failed"), "{message}");
    // ...but a different media domain is independently admitted.
    let other_domain = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO quality_reset_commands(id,media_type,reset_titles,next_attempt_at,created_at) VALUES(?,?,0,100,100)",
        params![other_domain.clone(), "tv"],
    )
    .await?;

    // queued -> running -> succeeded requires the outcome-projection column to be populated...
    c.execute(
        "UPDATE quality_reset_commands SET status='running',attempts=1,started_at=100 WHERE id=?",
        [id.clone()],
    )
    .await?;
    let message = c
        .execute(
            "UPDATE quality_reset_commands SET status='succeeded',completed_at=101 WHERE id=?",
            [id.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("CHECK constraint failed"),
        "succeeding without a recorded outcome must fail: {message}"
    );
    c.execute(
        "UPDATE quality_reset_commands SET status='succeeded',completed_at=101,definitions_reset=1 WHERE id=?",
        [id.clone()],
    )
    .await?;

    // Identity, including reset_titles, is immutable once queued.
    let message = c
        .execute(
            "UPDATE quality_reset_commands SET reset_titles=1 WHERE id=?",
            [other_domain.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("command identity is immutable"),
        "{message}"
    );

    // ...queued -> running -> failed is terminal too, and requires an error_code but no outcome count.
    c.execute(
        "UPDATE quality_reset_commands SET status='running',attempts=1,started_at=100 WHERE id=?",
        [other_domain.clone()],
    )
    .await?;
    c.execute(
        "UPDATE quality_reset_commands SET status='failed',completed_at=101,error_code='storage_error' WHERE id=?",
        [other_domain.clone()],
    )
    .await?;

    // Now that every prior row is terminal, a fresh submission for either domain is admitted again.
    let fresh = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO quality_reset_commands(id,media_type,reset_titles,next_attempt_at,created_at) VALUES(?,?,0,100,100)",
        params![fresh.clone(), "movies"],
    )
    .await?;

    // Active rows cannot be deleted; terminal rows can.
    let message = c
        .execute(
            "DELETE FROM quality_reset_commands WHERE id=?",
            [fresh.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("active commands cannot be deleted"),
        "{message}"
    );
    c.execute(
        "DELETE FROM quality_reset_commands WHERE id=?",
        [id.clone()],
    )
    .await?;
    assert_eq!(
        scalar(
            &c,
            &format!("SELECT count(*) FROM quality_reset_commands WHERE id='{id}'")
        )
        .await,
        0
    );
    Ok(())
}

#[tokio::test]
async fn rescan_commands_upgrade_rollback_mutual_exclusion_and_reopen() -> Result<(), Error> {
    let files = Sandbox::new();
    let raw = libsql::Builder::new_local(files.db()).build().await?;
    let c = raw.connect()?;
    c.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    for (index, (name, sql)) in [
        (
            "prototype",
            include_str!("../../migrations/0001_prototype.sql"),
        ),
        (
            "media_relations",
            include_str!("../../migrations/0002_media_relations.sql"),
        ),
        (
            "snapshot_imports",
            include_str!("../../migrations/0003_snapshot_imports.sql"),
        ),
        (
            "quality_definitions",
            include_str!("../../migrations/0004_quality_definitions.sql"),
        ),
        (
            "episode_metadata",
            include_str!("../../migrations/0005_episode_metadata.sql"),
        ),
        (
            "file_metadata",
            include_str!("../../migrations/0006_file_metadata.sql"),
        ),
        (
            "library_settings",
            include_str!("../../migrations/0007_library_settings.sql"),
        ),
        (
            "manual_import_journal",
            include_str!("../../migrations/0008_manual_import_journal.sql"),
        ),
        (
            "provider_configuration",
            include_str!("../../migrations/0009_provider_configuration.sql"),
        ),
        (
            "provider_test_results",
            include_str!("../../migrations/0010_provider_test_results.sql"),
        ),
        (
            "indexer_scope_options",
            include_str!("../../migrations/0011_indexer_scope_options.sql"),
        ),
        (
            "qbittorrent_options",
            include_str!("../../migrations/0012_qbittorrent_options.sql"),
        ),
        (
            "snapshot_provider_mappings",
            include_str!("../../migrations/0013_snapshot_provider_mappings.sql"),
        ),
        (
            "root_folders",
            include_str!("../../migrations/0014_root_folders.sql"),
        ),
        (
            "remote_path_mappings",
            include_str!("../../migrations/0015_remote_path_mappings.sql"),
        ),
        (
            "download_refresh",
            include_str!("../../migrations/0016_download_refresh.sql"),
        ),
        (
            "import_history_order",
            include_str!("../../migrations/0017_import_history_order.sql"),
        ),
        (
            "snapshot_history",
            include_str!("../../migrations/0018_snapshot_history.sql"),
        ),
        (
            "profile_policy",
            include_str!("../../migrations/0019_profile_policy.sql"),
        ),
        (
            "snapshot_profiles",
            include_str!("../../migrations/0020_snapshot_profiles.sql"),
        ),
        (
            "metadata_refresh_commands",
            include_str!("../../migrations/0021_metadata_refresh_commands.sql"),
        ),
        (
            "snapshot_blocklist",
            include_str!("../../migrations/0022_snapshot_blocklist.sql"),
        ),
        (
            "blocklist_clear_commands",
            include_str!("../../migrations/0023_blocklist_clear_commands.sql"),
        ),
        (
            "release_catalog_policy",
            include_str!("../../migrations/0024_release_catalog_policy.sql"),
        ),
        (
            "rss_grab_journal",
            include_str!("../../migrations/0025_rss_grab_journal.sql"),
        ),
        (
            "download_processing",
            include_str!("../../migrations/0026_download_processing.sql"),
        ),
        (
            "targeted_search",
            include_str!("../../migrations/0027_targeted_search.sql"),
        ),
        (
            "same_path_replacements",
            include_str!("../../migrations/0028_same_path_replacements.sql"),
        ),
        (
            "naming_settings",
            include_str!("../../migrations/0029_naming_settings.sql"),
        ),
        (
            "manual_import_commands",
            include_str!("../../migrations/0030_manual_import_commands.sql"),
        ),
        (
            "quality_reset_commands",
            include_str!("../../migrations/0031_quality_reset_commands.sql"),
        ),
    ]
    .iter()
    .enumerate()
    {
        c.execute_batch(sql).await?;
        let checksum: String = ring::digest::digest(&ring::digest::SHA256, sql.as_bytes())
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        c.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![index as i64 + 1, *name, checksum, *sql],
        )
        .await?;
    }

    // Seed data that must survive the upgrade untouched, and that the mutual-exclusion checks
    // target. Series 2 (with its own episode, for the TV branch of the download_processing
    // guards) and series 3 (bare, for the 'skipped' status check) give those checks a target that
    // isn't already occupied by series 1's own narrative. Movie 2 plays the same role for the
    // movie branch of the import_journal guards.
    c.execute_batch(
        "INSERT INTO series(id,title,path) VALUES(1,'Kept','/tv/Kept');
        INSERT INTO seasons(series_id,number) VALUES(1,1);
        INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Pilot');
        INSERT INTO series(id,title,path) VALUES(2,'Other','/tv/Other');
        INSERT INTO seasons(series_id,number) VALUES(2,1);
        INSERT INTO episodes(id,series_id,season,number,title) VALUES(2,2,1,1,'Other Pilot');
        INSERT INTO series(id,title,path) VALUES(3,'Unmounted','/tv/Unmounted');
        INSERT INTO movie_metadata(id,title) VALUES(1,'Movie');
        INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/Movie');
        INSERT INTO movie_metadata(id,title) VALUES(2,'Movie Two');
        INSERT INTO movies(id,metadata_id,path) VALUES(2,2,'/movies/MovieTwo');",
    )
    .await?;

    // Capture the seven sibling admit triggers exactly as migration 0031 left them, so the
    // DROP/CREATE bodies added by 0032 can be checked for byte-for-byte fidelity.
    let sibling_admit_triggers = [
        "commands_admit",
        "metadata_refresh_admit",
        "blocklist_clear_admit",
        "rss_commands_admit",
        "search_commands_admit",
        "manual_import_commands_admit",
        "quality_reset_admit",
    ];
    let mut sibling_sql_before = std::collections::BTreeMap::new();
    for name in sibling_admit_triggers {
        let sql: String = c
            .query(
                "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name=?",
                [name],
            )
            .await?
            .next()
            .await?
            .unwrap()
            .get(0)?;
        sibling_sql_before.insert(name, sql);
    }

    let before = schema_fingerprint(&c).await;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    tx.execute_batch(include_str!("../../migrations/0032_rescan_commands.sql"))
        .await?;
    // Even before rollback, the fresh DDL already rejects a command that isn't freshly enqueued.
    assert!(
        tx.execute(
            "INSERT INTO rescan_commands(id,media_type,series_id,next_attempt_at,created_at,status) VALUES(?,?,?,100,100,'running')",
            params![uuid::Uuid::new_v4().to_string(), "tv", 1]
        )
        .await
        .is_err()
    );
    tx.rollback().await?;
    assert_eq!(
        schema_fingerprint(&c).await,
        before,
        "rollback of migration 32 must leave the prior schema (including the seven DROP/CREATE-recreated sibling admit triggers) byte-identical"
    );
    drop(c);
    drop(raw);

    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_some());
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE path='/tv/Kept'").await,
        1
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM movies WHERE path='/movies/Movie'").await,
        1
    );

    // A real upgrade DROP/CREATEs exactly the seven known sibling admit triggers, and each
    // recreated body is byte-for-byte the migration-31 body with the new capacity term inserted
    // before the limit (migration 32), then every unconditional `count(*)` term made active-only
    // (migration 33, applied by this same reopen); a `contains` check alone would miss drift
    // elsewhere in the body.
    let all_pool_tables = [
        "commands",
        "metadata_refresh_commands",
        "blocklist_clear_commands",
        "rss_commands",
        "search_commands",
        "manual_import_commands",
        "quality_reset_commands",
        "rescan_commands",
    ];
    for name in sibling_admit_triggers {
        let sql: String = c
            .query(
                "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name=?",
                [name],
            )
            .await?
            .next()
            .await?
            .unwrap()
            .get(0)?;
        let mut expected = sibling_sql_before[name].replacen(
            ">=1024",
            "+(SELECT count(*) FROM rescan_commands)>=1024",
            1,
        );
        for table in all_pool_tables {
            expected = expected.replacen(
                &format!("(SELECT count(*) FROM {table})"),
                &format!(
                    "(SELECT count(*) FROM {table} WHERE status IN ('queued','running','retry_wait'))"
                ),
                1,
            );
        }
        // Reopening also applies migration42: append only its exact health capacity term;
        // byte equality still detects changes to every historical admission predicate.
        assert_eq!(expected.matches(">=1024").count(), 1);
        expected = expected.replacen(
            ">=1024",
            "+(SELECT count(*) FROM health_commands WHERE status IN ('queued','running','retry_wait'))>=1024",
            1,
        );
        // 0054 adds only the exact scan capacity term; preserve every earlier predicate/comment.
        expected = expected.replacen(
            ">=1024",
            "+(SELECT count(*) FROM downloaded_scan_commands WHERE status IN ('queued','running','retry_wait'))>=1024",
            1,
        );
        // 0060 appends only the exact recycle bin cleanup capacity term.
        expected = expected.replacen(
            ">=1024",
            "+(SELECT count(*) FROM recycle_bin_cleanup_commands WHERE status IN ('queued','running','retry_wait'))>=1024",
            1,
        );
        // 0067 appends only the exact rename command capacity term (reasoning: pool membership grew by one).
        expected = expected.replacen(
            ">=1024",
            "+(SELECT count(*) FROM rename_commands WHERE status IN ('queued','running','retry_wait'))>=1024",
            1,
        );
        // 0052 permits unresolved defaults only; explicit and legacy admission keep the old scope/revision predicate.
        if matches!(name, "rss_commands_admit" | "search_commands_admit") {
            expected = expected.replace(
                "AND EXISTS(SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=NEW.client_id",
                "AND (NEW.selection_kind='default' OR EXISTS(SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=NEW.client_id",
            ).replace(
                "p.enabled=1)) THEN RAISE(ABORT,'invalid RSS provider",
                "p.enabled=1))) THEN RAISE(ABORT,'invalid RSS provider",
            );
        }
        // 0058 resolves client kind/protocol through the provider_implementations registry;
        // only the qBittorrent literal changes, every other predicate byte is still compared.
        expected = expected.replace(
            "p.implementation='qbittorrent'",
            if matches!(name, "rss_commands_admit" | "search_commands_admit") {
                "p.implementation IN (SELECT c.implementation FROM provider_implementations c JOIN provider_implementations i ON i.protocol=c.protocol JOIN providers x ON x.implementation=i.implementation WHERE c.kind='download_client' AND x.id=NEW.indexer_id)"
            } else {
                "p.implementation IN (SELECT implementation FROM provider_implementations WHERE kind='download_client')"
            },
        );
        // Reasoning: reopening also applies migration 0068, which widens the RSS admission trigger's indexer
        // implementation list to include torrentrss, and migration 0090 (indexer breadth), which widens it to
        // the nine trackers and widens search_commands_admit to the seven searchable trackers (the RSS-only
        // iptorrents and torrentleech cannot search). Every other byte must still match exactly.
        if name == "rss_commands_admit" {
            expected = expected.replace(
                "p.implementation IN ('torznab','newznab')",
                "p.implementation IN ('torznab','newznab','torrentrss','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato')",
            );
        }
        if name == "search_commands_admit" {
            expected = expected.replace(
                "p.implementation IN ('torznab','newznab')",
                "p.implementation IN ('torznab','newznab','nyaa','fanzub','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato')",
            );
        }
        assert_eq!(sql, expected, "{name} drifted from a faithful DROP/CREATE");
    }
    // The new eighth pool member carries the same full eight-way capacity sum from the start
    // (migration 32), then the same active-only rewrite as every sibling (migration 33).
    // The current reopen also appends health in migration42, so verify both final terms.
    let rescan_admit_sql: String = c
        .query(
            "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name='rescan_admit'",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert!(
        rescan_admit_sql.contains(
            "+(SELECT count(*) FROM rescan_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM health_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM downloaded_scan_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM recycle_bin_cleanup_commands WHERE status IN ('queued','running','retry_wait'))+(SELECT count(*) FROM rename_commands WHERE status IN ('queued','running','retry_wait'))>=1024"
        ),
        // Reasoning: 0060 appends the recycle bin cleanup term after the 0054 scan term.
        "{rescan_admit_sql}"
    );

    // An unknown series/movie id is rejected outright.
    let message = c
        .execute(
            "INSERT INTO rescan_commands(id,media_type,series_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
            params![uuid::Uuid::new_v4().to_string(), "tv", 999],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(message.contains("invalid rescan target"), "{message}");

    // A 'preview' import (no filesystem work yet, and may never be executed) does not block a TV
    // rescan of series 1 by itself...
    let owned_op = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO operations(id,media_type,episode_id,source,mode,destination,status,message) VALUES(?,'episode',1,'/download/tv','copy','/tv/Kept/pilot.mkv','preview','fixture')",
        [owned_op.clone()],
    )
    .await?;
    c.execute(
        "INSERT INTO import_journal(operation_id,plan_json,phase) VALUES(?,'{}','preview')",
        [owned_op.clone()],
    )
    .await?;
    let rescan_tv = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO rescan_commands(id,media_type,series_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
        params![rescan_tv.clone(), "tv", 1],
    )
    .await?;

    // ...and the reverse guard's INSERT path (not just its UPDATE-out-of-preview path) catches a
    // second episode-1 operation whose journal is created directly at 'staging', the same way
    // manual imports are sometimes seeded (skipping 'preview' entirely).
    let second_tv_op = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO operations(id,media_type,episode_id,source,mode,destination,status,message) VALUES(?,'episode',1,'/download/tv2','copy','/tv/Kept/pilot2.mkv','preview','fixture')",
        [second_tv_op.clone()],
    )
    .await?;
    let message = c
        .execute(
            "INSERT INTO import_journal(operation_id,plan_json,phase) VALUES(?,'{}','staging')",
            [second_tv_op.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("import target has an active rescan"),
        "{message}"
    );

    // ...cross-domain isolation: an active TV rescan of series 1 never blocks an unrelated movie.
    let cross_movie = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO rescan_commands(id,media_type,movie_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
        params![cross_movie.clone(), "movies", 1],
    )
    .await?;
    c.execute(
        "UPDATE rescan_commands SET status='cancelled',completed_at=100 WHERE id=?",
        [cross_movie.clone()],
    )
    .await?;

    // ...but the reverse guard now blocks that same preview from starting real transfer work,
    // because a rescan is queued against its target.
    let message = c
        .execute(
            "UPDATE import_journal SET stage_json='{}',phase='staging' WHERE operation_id=?",
            [owned_op.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("import target has an active rescan"),
        "{message}"
    );

    // Completing the rescan (succeeded requires both outcome-projection columns) releases the target...
    c.execute(
        "UPDATE rescan_commands SET status='running',attempts=1,started_at=100 WHERE id=?",
        [rescan_tv.clone()],
    )
    .await?;
    let message = c
        .execute(
            "UPDATE rescan_commands SET status='succeeded',completed_at=101 WHERE id=?",
            [rescan_tv.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("CHECK constraint failed"),
        "succeeding without a recorded outcome must fail: {message}"
    );
    c.execute(
        "UPDATE rescan_commands SET status='succeeded',completed_at=101,files_adopted=2,files_removed=1 WHERE id=?",
        [rescan_tv.clone()],
    )
    .await?;

    // ...so the same preview can now start real transfer work...
    c.execute(
        "UPDATE import_journal SET stage_json='{}',phase='staging' WHERE operation_id=?",
        [owned_op.clone()],
    )
    .await?;

    // ...and, symmetrically, a fresh TV rescan of series 1 is now rejected by the forward check
    // while that transfer is in flight (not yet 'complete', no longer merely 'preview').
    let message = c
        .execute(
            "INSERT INTO rescan_commands(id,media_type,series_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
            params![uuid::Uuid::new_v4().to_string(), "tv", 1],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("rescan target has an in-flight import"),
        "{message}"
    );

    // ...but once that import reaches 'complete', the same series is admitted again.
    c.execute(
        "INSERT INTO episode_files VALUES(1,1,'/tv/Kept/pilot.mkv')",
        (),
    )
    .await?;
    c.execute("UPDATE episodes SET episode_file_id=1 WHERE id=1", ())
        .await?;
    c.execute(
        "UPDATE import_journal SET phase='staged' WHERE operation_id=?",
        [owned_op.clone()],
    )
    .await?;
    c.execute(
        "UPDATE import_journal SET phase='published' WHERE operation_id=?",
        [owned_op.clone()],
    )
    .await?;
    c.execute(
        "INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256) VALUES(?,'episode',1,1,'/download/tv','/tv/Kept/pilot.mkv',10,printf('%064d',0))",
        [owned_op.clone()],
    )
    .await?;
    c.execute(
        "UPDATE import_journal SET phase='committed' WHERE operation_id=?",
        [owned_op.clone()],
    )
    .await?;
    c.execute(
        "UPDATE import_journal SET phase='complete' WHERE operation_id=?",
        [owned_op.clone()],
    )
    .await?;
    let rescan_tv2 = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO rescan_commands(id,media_type,series_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
        params![rescan_tv2.clone(), "tv", 1],
    )
    .await?;

    // One active rescan per target: a second queued row for the same series is rejected while
    // the first is still active.
    let message = c
        .execute(
            "INSERT INTO rescan_commands(id,media_type,series_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
            params![uuid::Uuid::new_v4().to_string(), "tv", 1],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(message.contains("UNIQUE constraint failed"), "{message}");

    // A failsafe skip (e.g. an unmounted root folder, per upstream DiskScanService) is a distinct
    // terminal outcome from 'succeeded': it requires a skip_reason instead of file-outcome counts,
    // and it must never silently look like a real scan happened.
    let rescan_skip = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO rescan_commands(id,media_type,series_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
        params![rescan_skip.clone(), "tv", 3],
    )
    .await?;
    c.execute(
        "UPDATE rescan_commands SET status='running',attempts=1,started_at=100 WHERE id=?",
        [rescan_skip.clone()],
    )
    .await?;
    let message = c
        .execute(
            "UPDATE rescan_commands SET status='skipped',completed_at=101 WHERE id=?",
            [rescan_skip.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("CHECK constraint failed"),
        "skipping without a recorded reason must fail: {message}"
    );
    c.execute(
        "UPDATE rescan_commands SET status='skipped',completed_at=101,skip_reason='root_missing' WHERE id=?",
        [rescan_skip.clone()],
    )
    .await?;

    // A live, non-terminal download_processing row for a movie candidate blocks a movie rescan
    // of that movie...
    let indexer = uuid::Uuid::new_v4().to_string();
    let client = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'torznab','Indexer',1,1,1,1,'http://127.0.0.1:1/')",[indexer.clone()]).await?;
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES(?,'torznab','movies','[2000]','[]',NULL,0)",[indexer.clone()]).await?;
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'qbittorrent','Client',1,1,1,1,'http://fixture.invalid')",[client.clone()]).await?;
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES(?,'qbittorrent','movies','movies',0,0,'started','default',0,0,0)",[client.clone()]).await?;
    c.execute(
        "INSERT INTO download_processing_policies(provider_id,media_type,provider_revision,revision,enabled,mode) VALUES(?,'movies',1,1,1,'copy')",
        [client.clone()],
    )
    .await?;
    let rss_command = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO rss_commands(id,name,media_type,indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at) VALUES(?,'rss_sync','movies',?,1,?,1,100,100)",params![rss_command.clone(),indexer.clone(),client.clone()]).await?;
    let candidate = uuid::Uuid::new_v4().to_string();
    let hash = "a".repeat(40);
    c.execute("INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,movie_id,status,decision_reasons_json,created_at,updated_at) SELECT ?,id,media_type,indexer_id,indexer_revision,client_id,client_revision,?,'Release',?,NULL,NULL,'pending','[]',100,100 FROM rss_commands WHERE id=?",params![candidate.clone(),"c".repeat(64),vec![1u8;29],rss_command.clone()]).await?;
    let identity = serde_json::json!({"version":1,"target":{"media_type":"movie","id":1},"hashes":[hash],"settings_fingerprint":"a".repeat(64),"payload_sha256":"b".repeat(64)}).to_string();
    c.execute(
        "UPDATE rss_candidates SET status='prepared',submission_identity_json=?,movie_id=1 WHERE id=?",
        params![identity, candidate.clone()],
    )
    .await?;
    c.execute(
        "INSERT INTO rss_hash_claims VALUES(?,?,?)",
        params![client.clone(), hash.clone(), candidate.clone()],
    )
    .await?;
    c.execute(
        "UPDATE rss_candidates SET status='submitting',private_payload=NULL WHERE id=?",
        [candidate.clone()],
    )
    .await?;
    c.execute(
        "UPDATE rss_candidates SET status='observed',observed_hash=? WHERE id=?",
        params![hash, candidate.clone()],
    )
    .await?;
    c.execute(
        "INSERT INTO download_processing(candidate_id,policy_revision,status,next_attempt_at,created_at,updated_at) VALUES(?,1,'queued',100,100,100)",
        [candidate.clone()],
    )
    .await?;

    // 'queued' has not started preflight/transfer work, so it does not block a movie rescan by itself...
    let rescan_movie = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO rescan_commands(id,media_type,movie_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
        params![rescan_movie.clone(), "movies", 1],
    )
    .await?;

    // One active rescan per target: a second queued row for the same movie is rejected while the
    // first is still active.
    let message = c
        .execute(
            "INSERT INTO rescan_commands(id,media_type,movie_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
            params![uuid::Uuid::new_v4().to_string(), "movies", 1],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(message.contains("UNIQUE constraint failed"), "{message}");

    // Cross-domain isolation: an active movie rescan never blocks an unrelated TV series.
    let cross_tv = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO rescan_commands(id,media_type,series_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
        params![cross_tv.clone(), "tv", 2],
    )
    .await?;
    c.execute(
        "UPDATE rescan_commands SET status='cancelled',completed_at=100 WHERE id=?",
        [cross_tv.clone()],
    )
    .await?;

    // ...but the reverse guard now blocks that download from entering 'checking' (the gate to
    // real preflight/transfer work), because a rescan is active against its target.
    let message = c
        .execute(
            "UPDATE download_processing SET status='checking',preflight_attempts=1,total_preflight_attempts=1 WHERE candidate_id=?",
            [candidate.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("download processing target has an active rescan"),
        "{message}"
    );

    // Identity, including movie_id, is immutable once queued.
    let message = c
        .execute(
            "UPDATE rescan_commands SET movie_id=NULL,media_type='tv',series_id=1 WHERE id=?",
            [rescan_movie.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("command identity is immutable"),
        "{message}"
    );

    // queued -> running -> failed is terminal too, and requires an error_code but no outcome
    // counts; it also releases the target, both for the uniqueness index and for the reverse guard.
    c.execute(
        "UPDATE rescan_commands SET status='running',attempts=1,started_at=100 WHERE id=?",
        [rescan_movie.clone()],
    )
    .await?;
    c.execute(
        "UPDATE rescan_commands SET status='failed',completed_at=101,error_code='storage_error' WHERE id=?",
        [rescan_movie.clone()],
    )
    .await?;

    // ...so the download can now enter 'checking'...
    c.execute(
        "UPDATE download_processing SET status='checking',preflight_attempts=1,total_preflight_attempts=1 WHERE candidate_id=?",
        [candidate.clone()],
    )
    .await?;

    // ...and, symmetrically, the forward check on rescan_admit now rejects a fresh movie-1 rescan
    // while that download is actively checking/importing.
    let message = c
        .execute(
            "INSERT INTO rescan_commands(id,media_type,movie_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
            params![uuid::Uuid::new_v4().to_string(), "movies", 1],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("rescan target has in-flight download processing"),
        "{message}"
    );

    // Once that download reaches 'imported' (with its import complete), the same movie is
    // admitted again.
    let movie_op = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO operations(id,media_type,movie_id,source,mode,destination,status,message) VALUES(?,'movie',1,'/download/movie','copy','/movies/Movie/film.mkv','preview','fixture')",[movie_op.clone()]).await?;
    c.execute(
        "INSERT INTO import_journal(operation_id,plan_json,phase) VALUES(?,'{}','preview')",
        [movie_op.clone()],
    )
    .await?;
    c.execute("INSERT INTO rss_candidate_imports(candidate_id,operation_id,quality_id,revision_json,provenance_json) VALUES(?,?,1,'{\"version\":1,\"real\":0,\"is_repack\":false}','{}')",params![candidate.clone(),movie_op.clone()]).await?;
    c.execute(
        "UPDATE download_processing SET status='importing' WHERE candidate_id=?",
        [candidate.clone()],
    )
    .await?;
    c.execute(
        "UPDATE import_journal SET stage_json='{}',phase='staging' WHERE operation_id=?",
        [movie_op.clone()],
    )
    .await?;
    c.execute(
        "UPDATE import_journal SET phase='staged' WHERE operation_id=?",
        [movie_op.clone()],
    )
    .await?;
    c.execute(
        "UPDATE import_journal SET phase='published' WHERE operation_id=?",
        [movie_op.clone()],
    )
    .await?;
    c.execute(
        "INSERT INTO movie_files(id,movie_id,path) VALUES(1,1,'/movies/Movie/film.mkv')",
        (),
    )
    .await?;
    c.execute(
        "INSERT INTO import_history(operation_id,media_type,movie_id,movie_file_id,source,destination,size,sha256) VALUES(?,'movie',1,1,'/download/movie','/movies/Movie/film.mkv',10,printf('%064d',0))",
        [movie_op.clone()],
    )
    .await?;
    c.execute(
        "UPDATE import_journal SET phase='committed' WHERE operation_id=?",
        [movie_op.clone()],
    )
    .await?;
    c.execute(
        "UPDATE import_journal SET phase='complete' WHERE operation_id=?",
        [movie_op.clone()],
    )
    .await?;
    c.execute(
        "UPDATE download_processing SET status='imported' WHERE candidate_id=?",
        [candidate.clone()],
    )
    .await?;
    let rescan_movie2 = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO rescan_commands(id,media_type,movie_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
        params![rescan_movie2.clone(), "movies", 1],
    )
    .await?;

    // The movie branch of the import_journal guards, on movie 2 (independent of movie 1's own
    // narrative, and never routed through download_processing at all).
    let rescan_movie2_branch = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO rescan_commands(id,media_type,movie_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
        params![rescan_movie2_branch.clone(), "movies", 2],
    )
    .await?;
    let movie2_op = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO operations(id,media_type,movie_id,source,mode,destination,status,message) VALUES(?,'movie',2,'/download/movie2','copy','/movies/MovieTwo/film.mkv','preview','fixture')",[movie2_op.clone()]).await?;
    // A direct insert at 'staging' (the same shape used for movie 1 earlier in this test) is
    // rejected by rescan_blocks_import_insert's movie branch...
    let message = c
        .execute(
            "INSERT INTO import_journal(operation_id,plan_json,phase) VALUES(?,'{}','staging')",
            [movie2_op.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("import target has an active rescan"),
        "{message}"
    );
    // ...but once the rescan is terminal, the same insert succeeds...
    c.execute(
        "UPDATE rescan_commands SET status='cancelled',completed_at=100 WHERE id=?",
        [rescan_movie2_branch.clone()],
    )
    .await?;
    c.execute(
        "INSERT INTO import_journal(operation_id,plan_json,phase) VALUES(?,'{}','staging')",
        [movie2_op.clone()],
    )
    .await?;
    // ...and now rescan_admit's own forward check (movie branch of the import_journal predicate)
    // rejects a fresh movie-2 rescan while that import sits mid-transfer.
    let message = c
        .execute(
            "INSERT INTO rescan_commands(id,media_type,movie_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
            params![uuid::Uuid::new_v4().to_string(), "movies", 2],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("rescan target has an in-flight import"),
        "{message}"
    );

    // The TV branch of the download_processing guards, on series 2/episode 2 (independent of both
    // the TV import_journal scenario on series 1 and the movie download_processing scenario above).
    let tv_indexer = uuid::Uuid::new_v4().to_string();
    let tv_client = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'torznab','TV Indexer',1,1,1,1,'http://127.0.0.1:2/')",[tv_indexer.clone()]).await?;
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES(?,'torznab','tv','[5000]','[]',0,NULL)",[tv_indexer.clone()]).await?;
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'qbittorrent','TV Client',1,1,1,1,'http://fixture-tv.invalid')",[tv_client.clone()]).await?;
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES(?,'qbittorrent','tv','tv',0,0,'started','default',0,0,0)",[tv_client.clone()]).await?;
    c.execute(
        "INSERT INTO download_processing_policies(provider_id,media_type,provider_revision,revision,enabled,mode) VALUES(?,'tv',1,1,1,'copy')",
        [tv_client.clone()],
    )
    .await?;
    let tv_rss_command = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO rss_commands(id,name,media_type,indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at) VALUES(?,'rss_sync','tv',?,1,?,1,100,100)",params![tv_rss_command.clone(),tv_indexer.clone(),tv_client.clone()]).await?;
    let tv_candidate = uuid::Uuid::new_v4().to_string();
    let tv_hash = "f".repeat(40);
    c.execute("INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,movie_id,status,decision_reasons_json,created_at,updated_at) SELECT ?,id,media_type,indexer_id,indexer_revision,client_id,client_revision,?,'Release',?,2,NULL,'pending','[]',100,100 FROM rss_commands WHERE id=?",params![tv_candidate.clone(),"e".repeat(64),vec![1u8;29],tv_rss_command.clone()]).await?;
    c.execute(
        "INSERT INTO rss_candidate_episodes VALUES(?,2,2)",
        [tv_candidate.clone()],
    )
    .await?;
    let tv_identity = serde_json::json!({"version":1,"target":{"media_type":"episode","id":2},"hashes":[tv_hash],"settings_fingerprint":"a".repeat(64),"payload_sha256":"b".repeat(64)}).to_string();
    c.execute(
        "UPDATE rss_candidates SET status='prepared',submission_identity_json=? WHERE id=?",
        params![tv_identity, tv_candidate.clone()],
    )
    .await?;
    c.execute(
        "INSERT INTO rss_hash_claims VALUES(?,?,?)",
        params![tv_client.clone(), tv_hash.clone(), tv_candidate.clone()],
    )
    .await?;
    c.execute(
        "UPDATE rss_candidates SET status='submitting',private_payload=NULL WHERE id=?",
        [tv_candidate.clone()],
    )
    .await?;
    c.execute(
        "UPDATE rss_candidates SET status='observed',observed_hash=? WHERE id=?",
        params![tv_hash, tv_candidate.clone()],
    )
    .await?;
    c.execute(
        "INSERT INTO download_processing(candidate_id,policy_revision,status,next_attempt_at,created_at,updated_at) VALUES(?,1,'queued',100,100,100)",
        [tv_candidate.clone()],
    )
    .await?;
    let rescan_series2 = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO rescan_commands(id,media_type,series_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
        params![rescan_series2.clone(), "tv", 2],
    )
    .await?;
    // A queued TV rescan of series 2 blocks that download from entering 'checking' (reverse
    // guard, TV branch)...
    let message = c
        .execute(
            "UPDATE download_processing SET status='checking',preflight_attempts=1,total_preflight_attempts=1 WHERE candidate_id=?",
            [tv_candidate.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("download processing target has an active rescan"),
        "{message}"
    );
    // ...and, once the rescan is cancelled and the download reaches 'checking' on its own, the
    // forward check (TV branch) rejects a fresh series-2 rescan while it is active.
    c.execute(
        "UPDATE rescan_commands SET status='cancelled',completed_at=100 WHERE id=?",
        [rescan_series2.clone()],
    )
    .await?;
    c.execute(
        "UPDATE download_processing SET status='checking',preflight_attempts=1,total_preflight_attempts=1 WHERE candidate_id=?",
        [tv_candidate.clone()],
    )
    .await?;
    let message = c
        .execute(
            "INSERT INTO rescan_commands(id,media_type,series_id,next_attempt_at,created_at) VALUES(?,?,?,100,100)",
            params![uuid::Uuid::new_v4().to_string(), "tv", 2],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("rescan target has in-flight download processing"),
        "{message}"
    );

    // Active rows cannot be deleted, but terminal rows can (also proving the pool re-admits once
    // every prior row for series 1, respectively movie 1, is terminal).
    let message = c
        .execute(
            "DELETE FROM rescan_commands WHERE id=?",
            [rescan_tv2.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("active commands cannot be deleted"),
        "{message}"
    );
    c.execute(
        "UPDATE rescan_commands SET status='running',attempts=1,started_at=100 WHERE id=?",
        [rescan_tv2.clone()],
    )
    .await?;
    c.execute(
        "UPDATE rescan_commands SET status='succeeded',completed_at=101,files_adopted=0,files_removed=0 WHERE id=?",
        [rescan_tv2.clone()],
    )
    .await?;
    c.execute(
        "DELETE FROM rescan_commands WHERE id=?",
        [rescan_tv2.clone()],
    )
    .await?;
    assert_eq!(
        scalar(
            &c,
            &format!("SELECT count(*) FROM rescan_commands WHERE id='{rescan_tv2}'")
        )
        .await,
        0
    );
    Ok(())
}

fn normalize_whitespace(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}

// Standing guard: every shared-pool admit trigger must count every pool table. The pool
// membership is *derived* from the triggers actually found (by their shared
// 'command capacity reached' abort message), not hardcoded, so a future migration that adds another
// pool table but forgets to update every sibling body fails this test loudly instead of silently
// under-counting capacity in production. The fixed comparison against today's known ten tables
// additionally catches the opposite failure: a table silently and consistently dropped from every
// trigger body at once (which the cross-reference check alone would not detect, since a shrunken
// but internally consistent set would still pass it).
#[tokio::test]
async fn pool_admit_triggers_cross_reference_every_capacity_table() -> Result<(), Error> {
    let files = Sandbox::new();
    let db = Database::open_local(files.db()).await?;
    let c = db.connect().await?;
    let mut rows = c
        .query(
            "SELECT name,tbl_name,sql FROM sqlite_schema WHERE type='trigger' AND name LIKE '%_admit' AND sql LIKE '%command capacity reached%'",
            (),
        )
        .await?;
    let mut triggers = std::collections::BTreeMap::new();
    let mut pool_tables = std::collections::BTreeSet::new();
    while let Some(row) = rows.next().await? {
        let name: String = row.get(0)?;
        let table: String = row.get(1)?;
        let sql: String = row.get(2)?;
        pool_tables.insert(table.clone());
        triggers.insert(name, (table, sql));
    }
    let known_pool_tables: std::collections::BTreeSet<String> = [
        "commands",
        "metadata_refresh_commands",
        "blocklist_clear_commands",
        "rss_commands",
        "search_commands",
        "manual_import_commands",
        "quality_reset_commands",
        "rescan_commands",
        "health_commands", // Migration0042 joins the active pool; terminal history remains excluded.
        "downloaded_scan_commands", //0054 adds parents; children never consume extra job slots.
        "recycle_bin_cleanup_commands", // 0060 manual/scheduled CleanUpRecycleBin joins the active pool.
        "rename_commands", // 0067 file/folder rename commands join the active pool (reasoning: every admit trigger was re-created to count them).
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(
        pool_tables, known_pool_tables,
        "the shared command-capacity pool must have exactly these twelve member tables; update \
         both this list and every admit trigger body together if that ever changes"
    );
    assert_eq!(
        triggers.len(),
        pool_tables.len(),
        "expected exactly one capacity-admit trigger per pool table"
    );
    for (name, (table, sql)) in &triggers {
        let body = normalize_whitespace(sql);
        for other in &pool_tables {
            let clause = normalize_whitespace(&format!(
                "FROM {other} WHERE status IN ('queued','running','retry_wait')"
            ));
            assert!(
                body.contains(&clause),
                "{name} (on {table}) must count active rows in {other} toward the shared pool, \
                 found: {sql}"
            );
        }
    }
    Ok(())
}

// Direct migration test for 0033 (the active-only command-capacity pool). Follows the upgrade/
// rollback/reopen pattern of migration 0032's own test (rescan_commands_upgrade_rollback_mutual_
// exclusion_and_reopen above): a fresh application and rollback must leave the schema
// byte-identical, and a real upgrade must preserve prior data through migration 33 and later. It then
// proves the actual behavior change: terminal rows that would have exhausted the old unconditional
// pool no longer occupy it, while active rows still enforce the exact 1024-row boundary.
#[tokio::test]
async fn command_capacity_migration33_active_only_upgrade_rollback_and_boundary()
-> Result<(), Error> {
    let files = Sandbox::new();
    let raw = libsql::Builder::new_local(files.db()).build().await?;
    let c = raw.connect()?;
    c.execute_batch("PRAGMA foreign_keys=ON;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    for (index, (name, sql)) in [
        (
            "prototype",
            include_str!("../../migrations/0001_prototype.sql"),
        ),
        (
            "media_relations",
            include_str!("../../migrations/0002_media_relations.sql"),
        ),
        (
            "snapshot_imports",
            include_str!("../../migrations/0003_snapshot_imports.sql"),
        ),
        (
            "quality_definitions",
            include_str!("../../migrations/0004_quality_definitions.sql"),
        ),
        (
            "episode_metadata",
            include_str!("../../migrations/0005_episode_metadata.sql"),
        ),
        (
            "file_metadata",
            include_str!("../../migrations/0006_file_metadata.sql"),
        ),
        (
            "library_settings",
            include_str!("../../migrations/0007_library_settings.sql"),
        ),
        (
            "manual_import_journal",
            include_str!("../../migrations/0008_manual_import_journal.sql"),
        ),
        (
            "provider_configuration",
            include_str!("../../migrations/0009_provider_configuration.sql"),
        ),
        (
            "provider_test_results",
            include_str!("../../migrations/0010_provider_test_results.sql"),
        ),
        (
            "indexer_scope_options",
            include_str!("../../migrations/0011_indexer_scope_options.sql"),
        ),
        (
            "qbittorrent_options",
            include_str!("../../migrations/0012_qbittorrent_options.sql"),
        ),
        (
            "snapshot_provider_mappings",
            include_str!("../../migrations/0013_snapshot_provider_mappings.sql"),
        ),
        (
            "root_folders",
            include_str!("../../migrations/0014_root_folders.sql"),
        ),
        (
            "remote_path_mappings",
            include_str!("../../migrations/0015_remote_path_mappings.sql"),
        ),
        (
            "download_refresh",
            include_str!("../../migrations/0016_download_refresh.sql"),
        ),
        (
            "import_history_order",
            include_str!("../../migrations/0017_import_history_order.sql"),
        ),
        (
            "snapshot_history",
            include_str!("../../migrations/0018_snapshot_history.sql"),
        ),
        (
            "profile_policy",
            include_str!("../../migrations/0019_profile_policy.sql"),
        ),
        (
            "snapshot_profiles",
            include_str!("../../migrations/0020_snapshot_profiles.sql"),
        ),
        (
            "metadata_refresh_commands",
            include_str!("../../migrations/0021_metadata_refresh_commands.sql"),
        ),
        (
            "snapshot_blocklist",
            include_str!("../../migrations/0022_snapshot_blocklist.sql"),
        ),
        (
            "blocklist_clear_commands",
            include_str!("../../migrations/0023_blocklist_clear_commands.sql"),
        ),
        (
            "release_catalog_policy",
            include_str!("../../migrations/0024_release_catalog_policy.sql"),
        ),
        (
            "rss_grab_journal",
            include_str!("../../migrations/0025_rss_grab_journal.sql"),
        ),
        (
            "download_processing",
            include_str!("../../migrations/0026_download_processing.sql"),
        ),
        (
            "targeted_search",
            include_str!("../../migrations/0027_targeted_search.sql"),
        ),
        (
            "same_path_replacements",
            include_str!("../../migrations/0028_same_path_replacements.sql"),
        ),
        (
            "naming_settings",
            include_str!("../../migrations/0029_naming_settings.sql"),
        ),
        (
            "manual_import_commands",
            include_str!("../../migrations/0030_manual_import_commands.sql"),
        ),
        (
            "quality_reset_commands",
            include_str!("../../migrations/0031_quality_reset_commands.sql"),
        ),
        (
            "rescan_commands",
            include_str!("../../migrations/0032_rescan_commands.sql"),
        ),
    ]
    .iter()
    .enumerate()
    {
        c.execute_batch(sql).await?;
        let checksum: String = ring::digest::digest(&ring::digest::SHA256, sql.as_bytes())
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        c.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![index as i64 + 1, *name, checksum, *sql],
        )
        .await?;
    }

    // Reproduce the actual bug on the real, unmodified v32 schema: a provider and 1024 terminal
    // (cancelled) `commands` rows -- ordinary historical churn, nothing concurrently active -- are
    // already enough to exhaust the old unconditional pool outright.
    let provider_id = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'qbittorrent','Client',1,1,1,1,'http://fixture.invalid')",[provider_id.clone()]).await?;
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES(?,'qbittorrent','tv','tv',0,0,'started','default',0,0,0)",[provider_id.clone()]).await?;
    for _ in 0..1024 {
        let id = uuid::Uuid::new_v4().to_string();
        c.execute(
            "INSERT INTO commands(id,provider_id,media_type,provider_revision,next_attempt_at,created_at) VALUES(?,?,'tv',1,100,100)",
            params![id.clone(), provider_id.clone()],
        )
        .await?;
        c.execute(
            "UPDATE commands SET status='cancelled',completed_at=101 WHERE id=?",
            [id],
        )
        .await?;
    }
    assert_eq!(scalar(&c, "SELECT count(*) FROM commands").await, 1024);
    let message = c
        .execute(
            "INSERT INTO commands(id,provider_id,media_type,provider_revision,next_attempt_at,created_at) VALUES(?,?,'tv',1,100,100)",
            params![uuid::Uuid::new_v4().to_string(), provider_id.clone()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        message.contains("command capacity reached"),
        "the pre-migration bug (unconditional count(*)) must reproduce on real v32: {message}"
    );

    let pool_tables = [
        "commands",
        "metadata_refresh_commands",
        "blocklist_clear_commands",
        "rss_commands",
        "search_commands",
        "manual_import_commands",
        "quality_reset_commands",
        "rescan_commands",
    ];
    let admit_triggers = [
        "commands_admit",
        "metadata_refresh_admit",
        "blocklist_clear_admit",
        "rss_commands_admit",
        "search_commands_admit",
        "manual_import_commands_admit",
        "quality_reset_admit",
        "rescan_admit",
    ];
    let mut sibling_sql_before = std::collections::BTreeMap::new();
    for name in admit_triggers {
        let sql: String = c
            .query(
                "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name=?",
                [name],
            )
            .await?
            .next()
            .await?
            .unwrap()
            .get(0)?;
        sibling_sql_before.insert(name, sql);
    }
    // schema_fingerprint covers schema only (sqlite_schema type/name/sql), not row data, so the
    // 1024 seeded rows above do not affect it either way.
    let before = schema_fingerprint(&c).await;

    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    tx.execute_batch(include_str!(
        "../../migrations/0033_command_capacity_active_only.sql"
    ))
    .await?;
    tx.rollback().await?;
    assert_eq!(
        schema_fingerprint(&c).await,
        before,
        "rollback of migration 33 must leave the prior schema (including all eight DROP/CREATE-\
         recreated admit triggers) byte-identical"
    );
    drop(c);
    drop(raw);

    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_some());
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    // A real upgrade preserves prior data: all 1024 seeded rows (and the provider they reference)
    // survive untouched.
    assert_eq!(scalar(&c, "SELECT count(*) FROM commands").await, 1024);
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM commands WHERE status='cancelled'").await,
        1024
    );
    assert_eq!(
        scalar(
            &c,
            &format!("SELECT count(*) FROM providers WHERE id='{provider_id}'")
        )
        .await,
        1
    );

    // Every sibling trigger is DROP/CREATE-recreated with each unconditional `count(*)` term
    // replaced by an active-only (queued/running/retry_wait) term for every pool table, and
    // nothing else changes.
    for name in admit_triggers {
        let sql: String = c
            .query(
                "SELECT sql FROM sqlite_schema WHERE type='trigger' AND name=?",
                [name],
            )
            .await?
            .next()
            .await?
            .unwrap()
            .get(0)?;
        let mut expected = sibling_sql_before[name].clone();
        for table in pool_tables {
            expected = expected.replacen(
                &format!("(SELECT count(*) FROM {table})"),
                &format!(
                    "(SELECT count(*) FROM {table} WHERE status IN ('queued','running','retry_wait'))"
                ),
                1,
            );
        }
        // Reopening also applies migration42: append only its exact health capacity term;
        // byte equality still detects changes to every historical admission predicate.
        assert_eq!(expected.matches(">=1024").count(), 1);
        expected = expected.replacen(
            ">=1024",
            "+(SELECT count(*) FROM health_commands WHERE status IN ('queued','running','retry_wait'))>=1024",
            1,
        );
        // 0054 adds only the exact scan capacity term; preserve every earlier predicate/comment.
        expected = expected.replacen(
            ">=1024",
            "+(SELECT count(*) FROM downloaded_scan_commands WHERE status IN ('queued','running','retry_wait'))>=1024",
            1,
        );
        // 0060 appends only the exact recycle bin cleanup capacity term.
        expected = expected.replacen(
            ">=1024",
            "+(SELECT count(*) FROM recycle_bin_cleanup_commands WHERE status IN ('queued','running','retry_wait'))>=1024",
            1,
        );
        // 0067 appends only the exact rename command capacity term (reasoning: pool membership grew by one).
        expected = expected.replacen(
            ">=1024",
            "+(SELECT count(*) FROM rename_commands WHERE status IN ('queued','running','retry_wait'))>=1024",
            1,
        );
        // 0052 permits unresolved defaults only; explicit and legacy admission keep the old scope/revision predicate.
        if matches!(name, "rss_commands_admit" | "search_commands_admit") {
            expected = expected.replace(
                "AND EXISTS(SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=NEW.client_id",
                "AND (NEW.selection_kind='default' OR EXISTS(SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=NEW.client_id",
            ).replace(
                "p.enabled=1)) THEN RAISE(ABORT,'invalid RSS provider",
                "p.enabled=1))) THEN RAISE(ABORT,'invalid RSS provider",
            );
        }
        // 0058 resolves client kind/protocol through the provider_implementations registry;
        // only the qBittorrent literal changes, every other predicate byte is still compared.
        expected = expected.replace(
            "p.implementation='qbittorrent'",
            if matches!(name, "rss_commands_admit" | "search_commands_admit") {
                "p.implementation IN (SELECT c.implementation FROM provider_implementations c JOIN provider_implementations i ON i.protocol=c.protocol JOIN providers x ON x.implementation=i.implementation WHERE c.kind='download_client' AND x.id=NEW.indexer_id)"
            } else {
                "p.implementation IN (SELECT implementation FROM provider_implementations WHERE kind='download_client')"
            },
        );
        // Reasoning: reopening also applies migration 0068, which widens the RSS admission trigger's indexer
        // implementation list to include torrentrss, and migration 0090 (indexer breadth), which widens it to
        // the nine trackers and widens search_commands_admit to the seven searchable trackers (the RSS-only
        // iptorrents and torrentleech cannot search). Every other byte must still match exactly.
        if name == "rss_commands_admit" {
            expected = expected.replace(
                "p.implementation IN ('torznab','newznab')",
                "p.implementation IN ('torznab','newznab','torrentrss','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato')",
            );
        }
        if name == "search_commands_admit" {
            expected = expected.replace(
                "p.implementation IN ('torznab','newznab')",
                "p.implementation IN ('torznab','newznab','nyaa','fanzub','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato')",
            );
        }
        assert_eq!(sql, expected, "{name} drifted from a faithful DROP/CREATE");
    }

    // Direct proof of the bug fix, on the very data that reproduced the bug above: the exact same
    // insert that was rejected under the pre-upgrade (v32) trigger now succeeds after the real
    // upgrade, because none of those 1024 historical rows are active.
    let fresh = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO commands(id,provider_id,media_type,provider_revision,next_attempt_at,created_at) VALUES(?,?,'tv',1,100,100)",
        params![fresh.clone(), provider_id.clone()],
    )
    .await?;
    c.execute(
        "UPDATE commands SET status='cancelled',completed_at=101 WHERE id=?",
        [fresh],
    )
    .await?;

    // Separately, active rows still enforce the exact 1024-row boundary: seed 1023 active rows
    // (search_commands has no per-target uniqueness, so one indexer/episode pair is enough), admit
    // the 1024th in a different pool table, reject the 1025th outright, then free exactly one slot.
    c.execute_batch("INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'TV','/tv');INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'One');").await?;
    let search_indexer = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'torznab','Indexer',1,1,1,1,'http://127.0.0.1:1/')",[search_indexer.clone()]).await?;
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES(?,'torznab','tv','[5000]','[]',0,NULL)",[search_indexer.clone()]).await?;
    let captured = serde_json::json!({"media_type":"tv","series_id":1,"episode_id":1,"tvdb_id":101,"title":"Boundary","season":1,"number":1,"series_type":"standard","use_scene_numbering":false});
    for _ in 0..1023 {
        let id = uuid::Uuid::new_v4().to_string();
        c.execute(
            "INSERT INTO search_commands(id,mode,media_type,requested_episode_id,captured_target_json,indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at) VALUES(?,'automatic','tv',1,?,?,1,?,1,9007199254740000,100)",
            params![id, captured.to_string(), search_indexer.clone(), provider_id.clone()],
        )
        .await?;
    }
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM search_commands WHERE status='queued'"
        )
        .await,
        1023
    );
    let boundary = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO commands(id,provider_id,media_type,provider_revision,next_attempt_at,created_at) VALUES(?,?,'tv',1,100,100)",
        params![boundary.clone(), provider_id.clone()],
    )
    .await?;
    let message = c
        .execute(
            "INSERT INTO blocklist_clear_commands(id,name,media_type,next_attempt_at,created_at) VALUES(?,'clear_blocklist','tv',100,100)",
            [uuid::Uuid::new_v4().to_string()],
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(message.contains("command capacity reached"), "{message}");
    c.execute(
        "UPDATE commands SET status='cancelled',completed_at=101 WHERE id=?",
        [boundary],
    )
    .await?;
    c.execute(
        "INSERT INTO blocklist_clear_commands(id,name,media_type,next_attempt_at,created_at) VALUES(?,'clear_blocklist','tv',100,100)",
        [uuid::Uuid::new_v4().to_string()],
    )
    .await?;
    Ok(())
}

// Reasoning: version 79 adds native last-search facts after the unchanged main 78-migration prefix.
// Upgrading an actual version-78 database keeps every existing row and imported TV text, starts every
// native fact NULL and is a no-op on reopen.
#[tokio::test]
async fn wanted_last_search_upgrade_preserves_rows_and_imported_facts() -> Result<(), Error> {
    let files = Sandbox::new();
    let fresh = Database::open_local(files.0.join("fresh.db")).await?;
    let source = fresh.connect().await?;
    let raw = libsql::Builder::new_local(files.db()).build().await?;
    let c = raw.connect()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(files.db(), std::fs::Permissions::from_mode(0o600))?;
    }
    c.execute_batch("PRAGMA foreign_keys=OFF;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    let tx = c.transaction().await?;
    let mut rows = source
        .query(
            "SELECT version,name,checksum,sql FROM schema_migrations WHERE version<=78 ORDER BY version",
            (),
        )
        .await?;
    let mut applied = 0;
    while let Some(r) = rows.next().await? {
        let sql: String = r.get(3)?;
        tx.execute_batch(&sql).await?;
        tx.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql)VALUES(?,?,?,?)",
            params![
                r.get::<i64>(0)?,
                r.get::<String>(1)?,
                r.get::<String>(2)?,
                sql
            ],
        )
        .await?;
        applied += 1;
    }
    drop(rows);
    assert_eq!(applied, 78);
    tx.execute_batch(
        "INSERT INTO series(id,title,path) VALUES(1,'Harbor','/owned/tv');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episodes(id,series_id,season,number,title,last_search_time) VALUES
          (1,1,1,1,'Imported','2023-11-14 22:13:20Z'),(2,1,1,2,'Never',NULL);
         INSERT INTO movie_metadata(id,title,year) VALUES(1,'Harbor',2020);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/owned/movie');",
    )
    .await?;
    tx.commit().await?;
    c.execute("PRAGMA foreign_keys=ON", ()).await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM pragma_table_info('episodes') WHERE name='native_last_search_at'"
        )
        .await,
        0
    );
    drop(c);
    drop(raw);

    let db = Database::open_local(files.db()).await?;
    assert!(
        db.migration_backup().is_some(),
        "upgrade publishes a backup"
    );
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT max(version) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM episodes WHERE native_last_search_at IS NULL"
        )
        .await,
        2
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM movies WHERE native_last_search_at IS NULL"
        )
        .await,
        1
    );
    let imported: Option<String> = c
        .query("SELECT last_search_time FROM episodes WHERE id=1", ())
        .await?
        .next()
        .await?
        .ok_or("episode kept")?
        .get(0)?;
    assert_eq!(imported.as_deref(), Some("2023-11-14 22:13:20Z"));
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM sqlite_schema WHERE type='trigger' AND name IN ('search_commands_dispatch','search_commands_dispatch_admit')"
        )
        .await,
        2
    );
    for sql in [
        "UPDATE episodes SET native_last_search_at='2024-01-01' WHERE id=1",
        "UPDATE episodes SET native_last_search_at=-1 WHERE id=1",
        "UPDATE movies SET native_last_search_at=1.5 WHERE id=1",
    ] {
        assert!(c.execute(sql, ()).await.is_err(), "accepted {sql}");
    }
    c.execute(
        "UPDATE movies SET native_last_search_at=1700000000 WHERE id=1",
        (),
    )
    .await?;
    drop(c);
    drop(db);
    let reopened = Database::open_local(files.db()).await?;
    assert!(reopened.migration_backup().is_none(), "reopen is a no-op");
    let c = reopened.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT native_last_search_at FROM movies WHERE id=1").await,
        1700000000
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    Ok(())
}

#[tokio::test]
async fn download_client_capacity_triggers_enforce_writes_and_preserve_pre_upgrade_overflow()
-> Result<(), Error> {
    let files = Sandbox::new();
    let reference = Database::open_local(files.0.join("reference.db")).await?;
    let source = reference.connect().await?;
    let raw = libsql::Builder::new_local(files.db()).build().await?;
    let c = raw.connect()?;
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(files.db(), std::fs::Permissions::from_mode(0o600))?;
    }
    c.execute_batch("PRAGMA foreign_keys=OFF;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
    let tx = c.transaction().await?;
    let mut rows = source
        .query(
            "SELECT version,name,checksum,sql FROM schema_migrations WHERE version<=85 ORDER BY version",
            (),
        )
        .await?;
    let mut applied = 0;
    while let Some(r) = rows.next().await? {
        let sql: String = r.get(3)?;
        tx.execute_batch(&sql).await?;
        tx.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql)VALUES(?,?,?,?)",
            params![
                r.get::<i64>(0)?,
                r.get::<String>(1)?,
                r.get::<String>(2)?,
                sql
            ],
        )
        .await?;
        applied += 1;
    }
    drop(rows);
    assert_eq!(applied, 85);
    // Seed 129 TV download clients before migration 0092 so upgrade must preserve them.
    let mut tv_ids = Vec::new();
    for n in 0..129usize {
        let id = uuid::Uuid::new_v4().to_string();
        tv_ids.push(id.clone());
        let impl_name = if n % 2 == 0 { "qbittorrent" } else { "sabnzbd" };
        tx.execute(
            "INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,?,?,0,1,1,1,'http://127.0.0.1:1')",
            params![id.clone(), impl_name, format!("pre-{n}")],
        )
        .await?;
        if impl_name == "qbittorrent" {
            tx.execute(
                "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,imported_category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)VALUES(?,'qbittorrent','tv','tv',NULL,0,0,'started','default',0,0,0)",
                [id],
            )
            .await?;
        } else {
            tx.execute(
                "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority)VALUES(?,'sabnzbd','tv','tv',0,0)",
                [id],
            )
            .await?;
        }
    }
    tx.commit().await?;
    drop(c);
    drop(raw);

    // Upgrade succeeds non-destructively and installs both insert and update capacity triggers.
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_some());
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM sqlite_schema WHERE type='trigger' AND name IN ('download_client_scope_capacity_insert','download_client_scope_capacity_update')"
        )
        .await,
        2
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM provider_scopes WHERE media_type='tv'"
        )
        .await,
        129,
        "pre-upgrade over-limit rows stay intact"
    );

    // Direct SQL INSERT of a 130th TV download-client scope aborts with download_client_capacity.
    let extra = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,'deluge','extra',1,1,1,1,'http://127.0.0.1:1')",
        [extra.clone()],
    )
    .await?;
    let err = c
        .execute(
            "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state)VALUES(?,'deluge','tv','tv',0,0,'started')",
            [extra.clone()],
        )
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("download_client_capacity"),
        "{err}"
    );

    // Movie domain stays independent; inserting into movies succeeds, then UPDATE moving it into
    // full TV aborts with download_client_capacity.
    c.execute(
        "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state)VALUES(?,'deluge','movies','movies',0,0,'started')",
        [extra.clone()],
    )
    .await?;
    let update_err = c
        .execute(
            "UPDATE provider_scopes SET media_type='tv' WHERE provider_id=? AND media_type='movies'",
            [extra.clone()],
        )
        .await
        .unwrap_err();
    assert!(
        update_err.to_string().contains("download_client_capacity"),
        "{update_err}"
    );
    // Non-key UPDATE (category) still works when moving/reconciling.
    c.execute(
        "UPDATE provider_scopes SET category='movies-2' WHERE provider_id=? AND media_type='movies'",
        [extra.clone()],
    )
    .await?;
    let tv_scope = "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state)VALUES(?,'deluge','tv','tv',0,0,'started')";
    // Deleting one excess TV client reconciles back to 128, which is full: a new scope still aborts.
    c.execute("DELETE FROM providers WHERE id=?", [tv_ids[128].clone()])
        .await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM provider_scopes WHERE media_type='tv'"
        )
        .await,
        128
    );
    let full = c.execute(tv_scope, [extra.clone()]).await.unwrap_err();
    assert!(
        full.to_string().contains("download_client_capacity"),
        "{full}"
    );
    // At 127 the next scope is accepted (the 128th), so every accepted state stays <= 128.
    c.execute("DELETE FROM providers WHERE id=?", [tv_ids[127].clone()])
        .await?;
    c.execute(tv_scope, [extra]).await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM provider_scopes WHERE media_type='tv'"
        )
        .await,
        128
    );
    drop(c);
    drop(db);
    let reopened = Database::open_local(files.db()).await?;
    assert!(reopened.migration_backup().is_none());
    assert_eq!(
        scalar(
            &*reopened.connect().await?,
            "SELECT count(*) FROM schema_migrations"
        )
        .await,
        hrrdarr::db::latest_schema_version() as i64
    );
    Ok(())
}

/// SQLite header bytes 18 and 19 (file format write/read versions): 1 is rollback journal, 2 WAL.
fn journal_header(path: &Path) -> [u8; 2] {
    let bytes = std::fs::read(path).unwrap();
    [bytes[18], bytes[19]]
}

fn sibling_names(directory: &Path) -> Vec<String> {
    let mut names: Vec<_> = std::fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// Runs the real binary against a stopped file with remote storage unset; returns its exit status
/// and bounded combined output.
fn start_binary(database: &Path, output: &Path) -> (std::process::ExitStatus, String) {
    use std::io::Read;
    let log = std::fs::File::create(output).unwrap();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_hrrdarr"))
        .env_clear()
        .env("HRRDARR_DATABASE_PATH", database)
        .env("HRRDARR_BIND", "127.0.0.1:0")
        .current_dir(output.parent().unwrap())
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("startup did not exit; a rejected history must fail before serving");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    let mut text = String::new();
    std::fs::File::open(output)
        .unwrap()
        .take(64 * 1024)
        .read_to_string(&mut text)
        .unwrap();
    (status, text)
}

#[tokio::test]
async fn rejected_delete_mode_histories_keep_exact_bytes_journal_mode_and_no_backup()
-> Result<(), Error> {
    // Each fixture is a stopped rollback-journal (DELETE) file that startup must reject. The
    // full-ledger fixtures are created through `Database::open_local` (WAL) and converted back.
    async fn full_ledger(path: &Path, change: &str) -> Result<(), Error> {
        drop(Database::open_local(path).await?);
        let raw = libsql::Builder::new_local(path).build().await?;
        let c = raw.connect()?;
        let mode: String = c
            .query("PRAGMA journal_mode=DELETE", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get(0)?;
        assert_eq!(mode, "delete");
        c.execute_batch(change).await?;
        Ok(())
    }
    // Reasoning: one past the longest supported published history is, by construction, a ledger
    // from a newer build that this build cannot support. Derived rather than hard-coded so a new
    // migration cannot turn the fixture into a duplicate of a real ledger row.
    let future = format!(
        "INSERT INTO schema_migrations (version,name,checksum,sql) VALUES ({},'future','unknown','unknown')",
        hrrdarr::db::max_schema_version() + 1
    );
    let cases: [(&str, &str); 5] = [
        // Issue #75's reproduction: an unrecognized single-row ledger.
        (
            "unknown",
            "CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT,checksum TEXT,sql TEXT,applied_at TEXT); INSERT INTO schema_migrations VALUES(1,'invalid','invalid','invalid','kept');",
        ),
        (
            "tampered",
            "UPDATE schema_migrations SET checksum='tampered' WHERE version=1",
        ),
        ("future", &future),
        ("empty", "DELETE FROM schema_migrations"),
        (
            "unversioned",
            "CREATE TABLE unrelated(id INTEGER PRIMARY KEY); INSERT INTO unrelated VALUES(1);",
        ),
    ];
    for (label, change) in cases {
        let files = Sandbox::new();
        let path = files.db();
        if matches!(label, "unknown" | "unversioned") {
            let raw = libsql::Builder::new_local(&path).build().await?;
            raw.connect()?.execute_batch(change).await?;
        } else {
            full_ledger(&path, change).await?;
        }
        let before = std::fs::read(&path)?;
        assert_eq!(
            journal_header(&path),
            [1, 1],
            "{label}: DELETE-mode fixture"
        );
        let siblings = sibling_names(&files.0);
        assert_eq!(siblings, ["library.db"], "{label}: stopped file only");

        // Library open (used by startup) rejects without changing the file.
        assert!(
            Database::open_local(&path).await.is_err(),
            "{label}: accepted"
        );
        assert_eq!(
            journal_header(&path),
            [1, 1],
            "{label}: library open journal mode"
        );
        assert!(
            std::fs::read(&path)? == before,
            "{label}: library open changed database bytes"
        );
        assert_eq!(sibling_names(&files.0), siblings, "{label}: library open");

        // Real startup against the same stopped file.
        let log_dir = Sandbox::new();
        let (status, output) = start_binary(&path, &log_dir.0.join("output"));
        assert!(!status.success(), "{label}: startup succeeded: {output}");
        assert!(output.contains("database_open"), "{label}: {output}");
        assert_eq!(
            journal_header(&path),
            [1, 1],
            "{label}: startup journal mode"
        );
        assert!(
            std::fs::read(&path)? == before,
            "{label}: startup changed database bytes"
        );
        // No `.hrrdarr-migration-*` backup, WAL, shared-memory or rollback journal file remains.
        // Startup's pending-restore check owns a lock file beside the database before opening it;
        // that is restore coordination, not a database or migration artifact.
        let mut startup = sibling_names(&files.0);
        startup.retain(|name| name != ".library.db.restore-lock");
        assert_eq!(startup, siblings, "{label}: startup");
    }
    Ok(())
}

/// Operations reuse open connections. Closing the last one after each would delete the
/// write-ahead log, and the next one would create it again (#431).
#[tokio::test]
async fn operations_keep_the_write_ahead_log_and_connection_settings() -> Result<(), Error> {
    use std::os::unix::fs::MetadataExt;
    async fn count(db: &Database, sql: &str) -> Result<i64, Error> {
        let c = db.connect().await?;
        Ok(c.query(sql, ()).await?.next().await?.unwrap().get(0)?)
    }
    let files = Sandbox::new();
    let path = files.db();
    let log = path.with_file_name(format!(
        "{}-wal",
        path.file_name().unwrap().to_str().unwrap()
    ));
    let db = Database::open_local(&path).await?;
    db.connect()
        .await?
        .execute("INSERT INTO series(title,path) VALUES('One','/one')", ())
        .await?;
    let kept = std::fs::metadata(&log)?.ino();
    for _ in 0..20 {
        assert_eq!(count(&db, "SELECT count(*) FROM series").await?, 1);
        assert_eq!(std::fs::metadata(&log)?.ino(), kept);
    }

    // Whatever one user changes on a connection, the next one starts from the normal settings.
    let c = db.connect().await?;
    c.execute("PRAGMA foreign_keys=OFF", ()).await?;
    drop(c);
    assert_eq!(count(&db, "PRAGMA foreign_keys").await?, 1);

    // An abandoned transaction never reaches the next user, and does not block writers.
    let c = db.connect().await?;
    c.execute("BEGIN IMMEDIATE", ()).await?;
    c.execute("DELETE FROM series", ()).await?;
    drop(c);
    assert_eq!(count(&db, "SELECT count(*) FROM series").await?, 1);
    db.connect()
        .await?
        .execute("UPDATE series SET title='Two'", ())
        .await?;

    // A row that outlives its loan keeps its old view of the database. The next user must not
    // share that: it would miss newer changes, and its writes would be refused.
    let c = db.connect().await?;
    let row = c
        .query("SELECT id FROM series UNION ALL SELECT 0", ())
        .await?
        .next()
        .await?
        .unwrap();
    let writer = db.connect().await?;
    drop(c);
    writer
        .execute("INSERT INTO series(title,path) VALUES('New','/new')", ())
        .await?;
    let next = db.connect().await?;
    let seen: i64 = next
        .query("SELECT count(*) FROM series", ())
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(seen, 2);
    next.execute("DELETE FROM series WHERE title='New'", ())
        .await?;
    assert!(row.get::<i64>(0)? > 0);
    drop((next, writer, row));

    // More loans than are kept idle work at the same time.
    let mut loans = Vec::new();
    for _ in 0..20 {
        loans.push(db.connect().await?);
    }
    drop(loans);
    assert_eq!(count(&db, "SELECT count(*) FROM series").await?, 1);

    // A loan that outlives its database is closed, and the log is merged on a clean close.
    let c = db.connect().await?;
    drop(db);
    drop(c);
    assert!(!log.exists());
    let db = Database::open_local(&path).await?;
    let title = "SELECT count(*) FROM series WHERE title='Two'";
    assert_eq!(count(&db, title).await?, 1);
    Ok(())
}

#[tokio::test]
async fn accepted_fresh_and_delete_mode_upgrade_paths_enable_write_ahead_logging()
-> Result<(), Error> {
    async fn journal_mode(db: &Database) -> Result<String, Error> {
        Ok(db
            .connect()
            .await?
            .query("PRAGMA journal_mode", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get(0)?)
    }
    // Fresh file.
    let files = Sandbox::new();
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_none());
    assert_eq!(journal_mode(&db).await?, "wal");
    drop(db);
    assert_eq!(journal_header(&files.db()), [2, 2]);

    // Supported DELETE-mode prototype upgrade: backup first, WAL after the committed migration.
    let files = Sandbox::new();
    drop(prototype(&files.db()).await);
    assert_eq!(journal_header(&files.db()), [1, 1]);
    let db = Database::open_local(files.db()).await?;
    let backup = db.migration_backup().expect("upgrade backup").to_path_buf();
    assert_eq!(journal_mode(&db).await?, "wal");
    assert_eq!(
        scalar(
            &*db.connect().await?,
            "SELECT count(*) FROM episodes WHERE id IN (11,12,13)"
        )
        .await,
        3
    );
    drop(db);
    assert_eq!(journal_header(&files.db()), [2, 2]);
    // The pre-upgrade snapshot is the untouched rollback-journal prototype.
    assert_eq!(journal_header(&backup.join("database.db")), [1, 1]);
    // Reopen is a no-op migration and stays in WAL.
    let db = Database::open_local(files.db()).await?;
    assert!(db.migration_backup().is_none());
    assert_eq!(journal_mode(&db).await?, "wal");
    Ok(())
}

/// Migration 0173 adds writer options with the upstream defaults, except that a Kodi TV writer
/// already enabled keeps writing the episode guide it wrote before. Replayed on the 0172 schema.
#[tokio::test]
async fn writer_options_keep_an_enabled_kodi_series_writers_episode_guide() -> Result<(), Error> {
    let sandbox = Sandbox::new();
    let db = Database::open_local(sandbox.db()).await?;
    let c = db.connect().await?;
    c.execute_batch(
        "ALTER TABLE metadata_consumers DROP COLUMN options_json;
         UPDATE metadata_consumers SET enabled=1 WHERE implementation IN ('kodi','plex');",
    )
    .await?;
    c.execute_batch(include_str!(
        "../../migrations/0173_metadata_consumer_options.sql"
    ))
    .await?;
    let mut rows = c
        .query(
            "SELECT media_type||'/'||implementation,options_json FROM metadata_consumers ORDER BY 1",
            (),
        )
        .await?;
    let mut kept = vec![];
    while let Some(row) = rows.next().await? {
        let options: String = row.get(1)?;
        if options != "{}" {
            kept.push((row.get::<String>(0)?, options));
        }
    }
    assert_eq!(
        kept,
        [(
            "tv/kodi".to_owned(),
            r#"{"series_episode_guide":true}"#.to_owned()
        )]
    );
    for bad in ["'[]'", "'not json'", "printf('{\"a\":\"%01024d\"}',0)"] {
        assert!(
            c.execute(
                &format!("UPDATE metadata_consumers SET options_json={bad}"),
                ()
            )
            .await
            .is_err(),
            "accepted {bad}"
        );
    }
    Ok(())
}

/// Migration 0255 adds foundation tables, columns, and expanded V3 command batch families.
#[tokio::test]
async fn readiness_schema_0255_constraints_and_expanded_families() -> Result<(), Error> {
    let sandbox = Sandbox::new();
    let db = Database::open_local(sandbox.db()).await?;
    let c = db.connect().await?;
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,tvmaze_id,title,path) VALUES(1,101,42,'Harbor','/tv/Harbor'),(2,102,NULL,'Other','/tv/Other');
         INSERT INTO seasons(series_id,number) VALUES(1,1),(2,1);
         INSERT INTO episode_files(id,series_id,path) VALUES(10,1,'/tv/Harbor/S01E01E02.mkv');
         INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(1,1,1,1,'One',10),(2,1,1,2,'Two',10),(3,2,1,1,'Other',NULL);
         INSERT INTO file_metadata(media_type,episode_file_id,scene_name) VALUES('tv',10,'Harbor.S01E01E02.1080p');
         INSERT INTO series_scene_aliases(series_id,alias,normalized_alias,scene_season,source) VALUES(1,'The Harbor','the harbor',1,'xem');
         INSERT INTO operations VALUES('op-multi','episode',1,NULL,'/dl/pack.mkv','copy','/tv/Harbor/S01E01E02.mkv','preview','');
         INSERT INTO operation_episodes(operation_id,episode_id) VALUES('op-multi',1),('op-multi',2);
         INSERT INTO import_journal(operation_id,plan_json,stage_json,phase) VALUES('op-multi','{}','{}','staging');
         INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256) VALUES('op-multi','episode',1,10,'/dl/pack.mkv','/tv/Harbor/S01E01E02.mkv',10,printf('%064d',0));
         INSERT INTO import_history_episodes(operation_id,episode_id,episode_file_id) VALUES('op-multi',1,10),('op-multi',2,10);
         INSERT INTO series_file_delete_commands(id,series_id,priority,status,attempts,next_attempt_at,created_at,files_deleted) VALUES('11111111-1111-4111-8111-111111111111',1,0,'queued',0,100,100,0);",
    )
    .await?;
    // Cross-series episode membership is rejected by operation_episodes_admit.
    assert!(
        c.execute(
            "INSERT INTO operation_episodes(operation_id,episode_id) VALUES('op-multi',3)",
            ()
        )
        .await
        .is_err()
    );
    // Second active series_file_delete_command for the same series is rejected; unknown series is rejected.
    for bad in [
        "INSERT INTO series_file_delete_commands(id,series_id,priority,status,attempts,next_attempt_at,created_at,files_deleted) VALUES('22222222-2222-4222-8222-222222222222',1,0,'queued',0,100,100,0)",
        "INSERT INTO series_file_delete_commands(id,series_id,priority,status,attempts,next_attempt_at,created_at,files_deleted) VALUES('33333333-3333-4333-8333-333333333333',999,0,'queued',0,100,100,0)",
        "UPDATE import_policies SET set_permissions_linux=2 WHERE media_type='tv'",
        "UPDATE import_policies SET file_date='invalid' WHERE media_type='tv'",
        "UPDATE series SET tvmaze_id=0 WHERE id=1",
        "UPDATE file_metadata SET scene_name='' WHERE episode_file_id=10",
    ] {
        assert!(c.execute(bad, ()).await.is_err(), "accepted {bad}");
    }
    // Expanded V3 command batch member families are accepted.
    c.execute_batch(
        "INSERT INTO v3_wire_ids(id,media_type,resource,identity_hash) VALUES(1,'tv','command',printf('%064d',1));
         INSERT INTO v3_command_batches(wire_id,media_type,body_json,created_at) VALUES(1,'tv','{}',100);",
    )
    .await?;
    for (pos, family) in [
        "blocklist",
        "recycle",
        "housekeeping",
        "scene",
        "quality_reset",
        "move",
        "manual_import",
        "series_file_delete",
        "log_clear",
        "update_install",
    ]
    .into_iter()
    .enumerate()
    {
        c.execute(
            "INSERT INTO v3_command_batch_members(wire_id,position,family,command_id,owned) VALUES(1,?,?,?,1)",
            params![pos as i64, family, "11111111-1111-4111-8111-111111111111"],
        )
        .await?;
    }
    assert!(
        c.execute(
            "INSERT INTO v3_command_batch_members(wire_id,position,family,command_id,owned) VALUES(1,99,'unknown_family','11111111-1111-4111-8111-111111111111',1)",
            (),
        )
        .await
        .is_err()
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM import_policies WHERE set_permissions_linux=0 AND chmod_folder='755' AND chown_group IS NULL AND file_date='none'"
        )
        .await,
        2
    );
    Ok(())
}

/// Migration 0284 preserves multi-episode operation history across series deletion, adds the
/// durable `library_removals` journal, admits v2 multi-episode submission identities while
/// keeping v1 intact, and persists search fan-out cursor columns and staging tables.
#[tokio::test]
async fn durability_closure_0284_preserves_operation_episodes_and_enforces_contracts()
-> Result<(), Error> {
    let sandbox = Sandbox::new();
    let db = Database::open_local(sandbox.db()).await?;
    let c = db.connect().await?;
    assert_eq!(
        scalar(&c, "SELECT max(version) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );

    // 1. operation_episodes: live-target & same-series enforced on insert, preserved after series delete.
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Harbor','/tv/Harbor'),(2,102,'Other','/tv/Other');
         INSERT INTO seasons(series_id,number) VALUES(1,1),(2,1);
         INSERT INTO episode_files(id,series_id,path) VALUES(10,1,'/tv/Harbor/S01E01E02.mkv');
         INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(1,1,1,1,'One',10),(2,1,1,2,'Two',10),(3,2,1,1,'Other',NULL);
         INSERT INTO operations VALUES('op-pack','episode',1,NULL,'/dl/pack.mkv','copy','/tv/Harbor/S01E01E02.mkv','completed','');
         INSERT INTO operation_episodes(operation_id,episode_id) VALUES('op-pack',1),('op-pack',2);",
    )
    .await?;
    for bad in [
        "INSERT INTO operation_episodes(operation_id,episode_id) VALUES('op-pack',3)",
        "INSERT INTO operation_episodes(operation_id,episode_id) VALUES('op-pack',999)",
    ] {
        assert!(c.execute(bad, ()).await.is_err(), "accepted {bad}");
    }
    // Remove series 1 (matching removal order): operation_episodes rows MUST survive!
    c.execute_batch(
        "DELETE FROM episodes WHERE series_id=1;
         DELETE FROM seasons WHERE series_id=1;
         DELETE FROM episode_files WHERE series_id=1;
         DELETE FROM series WHERE id=1;",
    )
    .await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM operation_episodes WHERE operation_id='op-pack'"
        )
        .await,
        2,
        "deleting a series must NOT cascade-delete operation_episodes"
    );
    assert!(
        c.query("PRAGMA foreign_key_check", ())
            .await?
            .next()
            .await?
            .is_none(),
        "PRAGMA foreign_key_check must stay clean after deleting series with retained operation_episodes"
    );

    // 2. library_removals: immutable intent, strict state transitions, active-owner uniqueness, retained rows.
    let removal_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    let batch_id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    c.execute(
        "INSERT INTO library_removals(id,batch_id,media_type,owner_id,external_id,owner_incarnation,owner_title,owner_year,owner_path,owner_dir_identity_json,recycle_bin_revision,recycle_bin_path,requested_mode,file_deletion_mode,add_import_exclusion,snapshot_json,state,created_at,updated_at)
         VALUES(?1,?2,'tv',2,102,1,'Other',2024,'/tv/Other',NULL,1,NULL,'delete_files','permanent',0,'{\"file_ids\":[],\"tag_ids\":[]}','admitted',10,10)",
        params![removal_id, batch_id],
    )
    .await?;
    // Second active removal for the same owner is rejected.
    assert!(
        c.execute(
            "INSERT INTO library_removals(id,batch_id,media_type,owner_id,external_id,owner_incarnation,owner_title,owner_year,owner_path,owner_dir_identity_json,recycle_bin_revision,recycle_bin_path,requested_mode,file_deletion_mode,add_import_exclusion,snapshot_json,state,created_at,updated_at)
             VALUES('cccccccc-cccc-4ccc-8ccc-cccccccccccc',?1,'tv',2,102,1,'Other',2024,'/tv/Other',NULL,1,NULL,'keep_files',NULL,0,'{\"file_ids\":[],\"tag_ids\":[]}','admitted',10,10)",
            params![batch_id],
        )
        .await
        .is_err()
    );
    // Intent is immutable and deletion is refused.
    for bad in [
        format!("UPDATE library_removals SET owner_path='/tv/Tampered' WHERE id='{removal_id}'"),
        format!(
            "UPDATE library_removals SET state='deleting_files',completed_at=11,updated_at=11 WHERE id='{removal_id}'"
        ),
        format!("DELETE FROM library_removals WHERE id='{removal_id}'"),
    ] {
        assert!(c.execute(&bad, ()).await.is_err(), "accepted {bad}");
    }
    // Valid lifecycle: admitted -> deleting_files -> committing -> completed (cannot revert to cancelled after deleting_files).
    c.execute(
        "UPDATE library_removals SET state='deleting_files',updated_at=11 WHERE id=?",
        params![removal_id],
    )
    .await?;
    assert!(
        c.execute(
            "UPDATE library_removals SET state='cancelled',completed_at=12,updated_at=12 WHERE id=?",
            params![removal_id],
        )
        .await
        .is_err(),
        "cannot cancel once file deletion began"
    );
    c.execute(
        "UPDATE library_removals SET state='committing',updated_at=12 WHERE id=?",
        params![removal_id],
    )
    .await?;
    c.execute(
        "UPDATE library_removals SET state='completed',updated_at=13,completed_at=13 WHERE id=?",
        params![removal_id],
    )
    .await?;
    assert!(
        c.execute(
            "UPDATE library_removals SET state='failed',error_code='late',updated_at=14 WHERE id=?",
            params![removal_id],
        )
        .await
        .is_err(),
        "terminal library_removals row must be immutable"
    );

    // 3. rss_candidates triggers: accept v2 multi-episode & v1 single/movie, reject invalid v2.
    let fp = "a".repeat(64);
    let hash = "1".repeat(40);
    let idx = "11111111-1111-4111-8111-111111111111";
    let cli = "22222222-2222-4222-8222-222222222222";
    let rss_cmd = "33333333-3333-4333-8333-333333333333";
    c.execute_batch(&format!(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(5,505,'PackShow','/tv/PackShow');
         INSERT INTO seasons(series_id,number) VALUES(5,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(51,5,1,1,'E1'),(52,5,1,2,'E2');
         INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES
           ('{idx}','torznab','Idx',1,1,1,1,'http://127.0.0.1:1'),
           ('{cli}','qbittorrent','Qbit',1,1,1,1,'http://127.0.0.1:2');
         INSERT OR IGNORE INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES
           ('{idx}','torznab','tv','[5000]','[]',0,NULL),('{idx}','torznab','movies','[2000]','[]',NULL,0);
         INSERT OR IGNORE INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES
           ('{cli}','qbittorrent','tv','tv',0,0,'started','default',0,0,0),('{cli}','qbittorrent','movies','movies',0,0,'started','default',0,0,0);
         INSERT INTO rss_commands(id,name,media_type,indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at)
           VALUES('{rss_cmd}','rss_sync','tv','{idx}',1,'{cli}',1,1,1);
         INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,status,decision_reasons_json,created_at,updated_at)
           VALUES('dddddddd-dddd-4ddd-8ddd-dddddddddddd','{rss_cmd}','tv','{idx}',1,'{cli}',1,'{fp}','PackShow.S01E01E02',zeroblob(32),5,'pending','[]',1,1);
         INSERT INTO rss_candidate_episodes(candidate_id,series_id,episode_id) VALUES
           ('dddddddd-dddd-4ddd-8ddd-dddddddddddd',5,51),
           ('dddddddd-dddd-4ddd-8ddd-dddddddddddd',5,52);"
    ))
    .await?;
    for bad_identity in [
        // Unsorted episode_ids
        format!(
            r#"{{"version":2,"target":{{"media_type":"episode","id":52}},"series_id":5,"episode_ids":[52,51],"hashes":["{hash}"],"settings_fingerprint":"{fp}","payload_sha256":"{fp}"}}"#
        ),
        // Duplicate episode_ids
        format!(
            r#"{{"version":2,"target":{{"media_type":"episode","id":51}},"series_id":5,"episode_ids":[51,51],"hashes":["{hash}"],"settings_fingerprint":"{fp}","payload_sha256":"{fp}"}}"#
        ),
        // < 2 episode_ids
        format!(
            r#"{{"version":2,"target":{{"media_type":"episode","id":51}},"series_id":5,"episode_ids":[51],"hashes":["{hash}"],"settings_fingerprint":"{fp}","payload_sha256":"{fp}"}}"#
        ),
        // Wrong series_id
        format!(
            r#"{{"version":2,"target":{{"media_type":"episode","id":51}},"series_id":2,"episode_ids":[51,52],"hashes":["{hash}"],"settings_fingerprint":"{fp}","payload_sha256":"{fp}"}}"#
        ),
        // Anchor does not match episode_ids[0]
        format!(
            r#"{{"version":2,"target":{{"media_type":"episode","id":52}},"series_id":5,"episode_ids":[51,52],"hashes":["{hash}"],"settings_fingerprint":"{fp}","payload_sha256":"{fp}"}}"#
        ),
        // v1 with unexpected series_id key
        format!(
            r#"{{"version":1,"target":{{"media_type":"episode","id":51}},"series_id":5,"hashes":["{hash}"],"settings_fingerprint":"{fp}","payload_sha256":"{fp}"}}"#
        ),
    ] {
        assert!(
            c.execute(
                "UPDATE rss_candidates SET status='prepared',submission_identity_json=?1,updated_at=2 WHERE id='dddddddd-dddd-4ddd-8ddd-dddddddddddd'",
                params![bad_identity],
            )
            .await
            .is_err(),
            "accepted invalid submission identity"
        );
    }
    let valid_v2 = format!(
        r#"{{"version":2,"target":{{"media_type":"episode","id":51}},"series_id":5,"episode_ids":[51,52],"hashes":["{hash}"],"settings_fingerprint":"{fp}","payload_sha256":"{fp}"}}"#
    );
    c.execute(
        "UPDATE rss_candidates SET status='prepared',submission_identity_json=?1,updated_at=2 WHERE id='dddddddd-dddd-4ddd-8ddd-dddddddddddd'",
        params![valid_v2],
    )
    .await?;

    // 4. Search cursor columns default to 0 and staging cascades when search command is deleted.
    let cmd_id = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
    c.execute_batch(&format!(
        "INSERT INTO search_commands(id,client_id,client_revision,media_type,mode,indexer_id,indexer_revision,requested_episode_id,captured_target_json,next_attempt_at,created_at)
         VALUES('{cmd_id}','{cli}',1,'tv','interactive','{idx}',1,51,'{{\"series_id\":5,\"episode_id\":51,\"media_type\":\"tv\"}}',1,1);
         INSERT INTO search_command_indexers(command_id,position,indexer_id,indexer_revision)
         VALUES('{cmd_id}',0,'{idx}',1);
         INSERT INTO search_fetch_cursors(command_id,indexer_id,query_phase,cursor_query_index,cursor_offset,pages_fetched,cursor_done)
         VALUES('{cmd_id}','{idx}',0,1,100,2,0);
         INSERT INTO search_fetch_pages(command_id,indexer_id,indexer_revision,query_phase,page_ordinal,item_ordinal,sealed_payload)
         VALUES('{cmd_id}','{idx}',1,0,0,0,zeroblob(32));"
    ))
    .await?;
    assert_eq!(
        scalar(
            &c,
            &format!(
                "SELECT count(*) FROM search_command_indexers WHERE command_id='{cmd_id}' AND cursor_query_index=0 AND cursor_offset=0 AND cursor_done=0"
            )
        )
        .await,
        1
    );
    // Active commands retain their pages until the command reaches a terminal state.
    c.execute(
        "UPDATE search_commands SET status='cancelled',completed_at=2 WHERE id=?",
        params![cmd_id],
    )
    .await?;
    c.execute("DELETE FROM search_commands WHERE id=?", params![cmd_id])
        .await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM search_fetch_cursors").await,
        0
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM search_fetch_pages").await,
        0
    );

    // 5. Rollback safety: applying 0284 inside a rolled-back transaction leaves pre-0284 schema intact.
    let migrations = include_str!("../../migrations/0284_durability_closure.sql");
    // Replay the recorded prefix so later migrations cannot change the rollback fixture.
    let pre_sandbox = Sandbox::new();
    {
        let pre = libsql::Builder::new_local(pre_sandbox.db()).build().await?;
        let pc = pre.connect()?;
        // Match the migration runner's isolated table rebuilds.
        pc.execute_batch("PRAGMA foreign_keys=OFF;CREATE TABLE schema_migrations(version INTEGER PRIMARY KEY,name TEXT NOT NULL,checksum TEXT NOT NULL,sql TEXT NOT NULL,applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP);").await?;
        let mut prefix = c.query("SELECT version,name,checksum,sql FROM schema_migrations WHERE version < (SELECT version FROM schema_migrations WHERE name='durability_closure') ORDER BY version", ()).await?;
        let setup = pc.transaction().await?;
        while let Some(row) = prefix.next().await? {
            let sql = row.get::<String>(3)?;
            setup.execute_batch(&sql).await?;
            setup
                .execute(
                    "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
                    params![
                        row.get::<i64>(0)?,
                        row.get::<String>(1)?,
                        row.get::<String>(2)?,
                        sql
                    ],
                )
                .await?;
        }
        assert!(
            setup
                .query("PRAGMA foreign_key_check", ())
                .await?
                .next()
                .await?
                .is_none()
        );
        setup.commit().await?;
        pc.execute("PRAGMA foreign_keys=ON", ()).await?;
        pc.execute_batch(
            "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Harbor','/tv/Harbor');
             INSERT INTO seasons(series_id,number) VALUES(1,1);
             INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'E1');
             INSERT INTO operations VALUES('op-pre','episode',1,NULL,'/dl/x.mkv','copy','/tv/Harbor/x.mkv','completed','');
             INSERT INTO operation_episodes(operation_id,episode_id) VALUES('op-pre',1);",
        )
        .await?;
        let tx = pc.transaction().await?;
        tx.execute_batch(migrations).await?;
        tx.rollback().await?;
        assert_eq!(
            scalar(
                &pc,
                "SELECT count(*) FROM sqlite_schema WHERE type='table' AND name='library_removals'"
            )
            .await,
            0,
            "rolled-back 0284 must not leave library_removals behind"
        );
        assert_eq!(
            scalar(&pc, "SELECT count(*) FROM operation_episodes").await,
            1
        );
    }
    let upgraded = Database::open_local(pre_sandbox.db()).await?;
    let uc = upgraded.connect().await?;
    assert_eq!(
        scalar(&uc, "SELECT max(version) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    assert_eq!(
        scalar(&uc, "SELECT count(*) FROM operation_episodes").await,
        1
    );
    Ok(())
}
