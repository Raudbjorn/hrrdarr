//! Migration 0093 (collection search-on-add): upgrade preservation and storage invariants.
use hrrdarr::db::{Database, Error};
use libsql::{Connection, params};
use std::path::PathBuf;

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "hrrdarr-collection-search-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn db(&self) -> PathBuf {
        self.0.join("library.db")
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
async fn scalar(c: &Connection, sql: &str) -> i64 {
    c.query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}
const COMMAND: &str = "INSERT INTO search_commands(id,mode,media_type,requested_movie_id,captured_target_json,indexer_id,indexer_revision,status,next_attempt_at,created_at,selection_kind) VALUES(?1,?2,'movies',?3,json_object('media_type','movies','movie_id',?3,'metadata_id',(SELECT metadata_id FROM movies WHERE id=?3)),'00000000-0000-4000-8000-0000000000aa',1,'queued',0,0,'default')";

#[tokio::test]
async fn upgrade_keeps_refresh_history_without_backfilling_searches() -> Result<(), Error> {
    let files = Sandbox::new();
    // Version 85 of the fresh history, copied from a migrated reference database.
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
    tx.execute("INSERT INTO recycle_bin_cleanup_commands(id,name,media_type,origin,priority,status,attempts,next_attempt_at,created_at)
                VALUES('22222222-2222-4222-8222-222222222222','clean_up_recycle_bin','movies','manual',0,'queued',0,42,1)", ()).await?;
    tx.execute_batch("INSERT INTO collection_refresh_commands(id,name,origin,status,next_attempt_at,created_at,completed_at,started_at,attempts,movies_added,searches_pending) VALUES('11111111-1111-4111-8111-111111111111','refresh_collections','manual','succeeded',1,1,2,1,1,3,3);").await?;
    tx.commit().await?;
    drop(c);
    drop(raw);

    let db = Database::open_local(files.db()).await?;
    assert!(
        db.migration_backup().is_some(),
        "a validated backup precedes the upgrade"
    );
    let c = db.connect().await?;
    // Upgrade the 85-entry prefix through the current tail, not just to collection search.
    assert_eq!(
        scalar(&c, "SELECT max(version) FROM schema_migrations").await,
        hrrdarr::db::latest_schema_version() as i64
    );
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM recycle_bin_cleanup_commands
        WHERE id='22222222-2222-4222-8222-222222222222' AND status='queued' AND attempts=0
          AND next_attempt_at=42 AND busy_deferrals=0 AND waiting_since IS NULL"
        )
        .await,
        1
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM collection_refresh_commands WHERE movies_added=3 AND searches_pending=3 AND unavailable=0").await, 1);
    // 0098 appends a zero outage count without reinterpreting the historical search requests.
    // Preserve the common column order used by the offline converter across all lineages.
    let mut columns = Vec::new();
    let mut rows = c
        .query(
            "SELECT name FROM pragma_table_info('collection_refresh_commands') ORDER BY cid",
            (),
        )
        .await?;
    while let Some(r) = rows.next().await? {
        columns.push(r.get::<String>(0)?);
    }
    drop(rows);
    // 0183 appends an optional scope. Historical refreshes remain library-wide.
    assert_eq!(columns.len(), 17);
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM collection_refresh_commands WHERE collection_id IS NOT NULL"
        )
        .await,
        0
    );
    assert_eq!(
        &columns[14..],
        ["searches_pending", "unavailable", "collection_id"]
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM collection_search_requests").await,
        0,
        "historical counts are not backfilled into searches"
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM pragma_foreign_key_check").await,
        0
    );
    let mut check = c.query("PRAGMA integrity_check", ()).await?;
    assert_eq!(check.next().await?.unwrap().get::<String>(0)?, "ok");
    drop(check);
    drop(c);
    drop(db);
    let reopened = Database::open_local(files.db()).await?;
    assert!(reopened.migration_backup().is_none(), "reopen is a no-op");
    Ok(())
}

#[tokio::test]
async fn intents_and_authority_markers_enforce_their_lifecycle() -> Result<(), Error> {
    let files = Sandbox::new();
    let db = Database::open_local(files.db()).await?;
    let c = db.connect().await?;
    c.execute_batch(
        "INSERT INTO root_folders(id,media_type,path) VALUES(1,'movies','/movies');
         INSERT INTO quality_profiles VALUES(2,'movies','HD');
         INSERT INTO movie_collections(id,tmdb_id,title) VALUES(1,10,'Saga'),(2,20,'Other');
         INSERT INTO movie_collection_settings(collection_id,monitored,search_on_add,quality_profile_id,root_folder_id,minimum_availability) VALUES(1,1,1,2,1,'released'),(2,1,0,2,1,'released');
         INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,101,'One',2001),(2,102,'Two',2002),(3,103,'Three',2003);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/One'),(2,2,'/movies/Two'),(3,3,'/movies/Three');
         INSERT INTO movie_collection_members(collection_id,metadata_id) VALUES(1,1),(1,2),(2,3);
         INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES('00000000-0000-4000-8000-0000000000aa','torznab','Indexer',1,1,1,1,'http://127.0.0.1:1/');
         INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES('00000000-0000-4000-8000-0000000000aa','torznab','movies','[2000]','[]',NULL,0);",
    )
    .await?;
    let intent = "INSERT INTO collection_search_requests(movie_id,collection_id,next_attempt_at,created_at) VALUES(?,?,0,0)";
    // Automatic intents still require a monitored collection with search_on_add.
    for (movie, collection) in [(3, 2), (1, 2), (3, 1)] {
        assert!(
            c.execute(intent, params![movie, collection]).await.is_err(),
            "intent accepted for movie {movie} in collection {collection}"
        );
    }
    c.execute(intent, params![1, 1]).await?;
    c.execute(intent, params![2, 1]).await?;
    assert!(
        c.execute(intent, params![1, 1]).await.is_err(),
        "one intent per movie"
    );
    assert!(c.execute("INSERT INTO collection_search_requests(movie_id,collection_id,status,settled_at,next_attempt_at,created_at) VALUES(3,1,'admitted',1,0,0)", ()).await.is_err());

    // Markers require an automatic queued command for the movie and a pending intent.
    let automatic = "00000000-0000-4000-8000-000000000001";
    let interactive = "00000000-0000-4000-8000-000000000002";
    c.execute(COMMAND, params![automatic, "automatic", 1])
        .await?;
    c.execute(COMMAND, params![interactive, "interactive", 1])
        .await?;
    let marker = "INSERT INTO collection_search_commands(command_id,movie_id) VALUES(?,?)";
    assert!(c.execute(marker, params![interactive, 1]).await.is_err());
    assert!(
        c.execute(marker, params![automatic, 2]).await.is_err(),
        "target mismatch"
    );
    c.execute(marker, params![automatic, 1]).await?;
    c.execute(
        "UPDATE collection_search_requests SET status='admitted',settled_at=5 WHERE movie_id=1",
        (),
    )
    .await?;
    let late = "00000000-0000-4000-8000-000000000003";
    c.execute(COMMAND, params![late, "automatic", 1]).await?;
    assert!(
        c.execute(marker, params![late, 1]).await.is_err(),
        "a settled intent admits nothing more"
    );
    for sql in [
        "UPDATE collection_search_requests SET status='pending',settled_at=NULL WHERE movie_id=1",
        "UPDATE collection_search_requests SET error_code='late' WHERE movie_id=1",
        "UPDATE collection_search_requests SET movie_id=3 WHERE movie_id=1",
        "UPDATE collection_search_requests SET collection_id=2 WHERE movie_id=2",
        "UPDATE collection_search_requests SET status='skipped',settled_at=1 WHERE movie_id=2",
        "UPDATE collection_search_commands SET movie_id=2",
        "DELETE FROM collection_search_commands",
    ] {
        assert!(c.execute(sql, ()).await.is_err(), "accepted {sql}");
    }
    c.execute("UPDATE collection_search_requests SET status='skipped',skip_reason='excluded',settled_at=6 WHERE movie_id=2", ()).await?;

    // Removing the movie removes its intent; the marker keeps background authority until its
    // command is deleted.
    c.execute(
        "DELETE FROM movie_collection_members WHERE metadata_id=1",
        (),
    )
    .await?;
    c.execute("DELETE FROM movies WHERE id=1", ()).await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM collection_search_requests WHERE movie_id=1"
        )
        .await,
        0
    );
    assert_eq!(scalar(&c, &format!("SELECT count(*) FROM collection_search_commands WHERE command_id='{automatic}' AND movie_id IS NULL")).await, 1);
    c.execute(
        "UPDATE search_commands SET status='cancelled',completed_at=1 WHERE status='queued'",
        (),
    )
    .await?;
    c.execute("DELETE FROM search_commands", ()).await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM collection_search_commands").await,
        0
    );
    // Removing a collection keeps the movie's intent history without provenance.
    c.execute(
        "DELETE FROM movie_collection_members WHERE collection_id=1",
        (),
    )
    .await?;
    c.execute(
        "DELETE FROM movie_collection_settings WHERE collection_id=1",
        (),
    )
    .await?;
    c.execute("DELETE FROM movie_collections WHERE id=1", ())
        .await?;
    assert_eq!(scalar(&c, "SELECT count(*) FROM collection_search_requests WHERE movie_id=2 AND collection_id IS NULL AND status='skipped'").await, 1);
    Ok(())
}

/// Migration 0164 recreates the insert guard. A discovery intent (no collection) needs a monitored
/// movie whose discovery addition asked for a search; the collection rule is unchanged, and a
/// discovery addition never authorizes a collection intent.
#[tokio::test]
async fn discovery_intents_need_their_own_search_on_add_addition() -> Result<(), Error> {
    let files = Sandbox::new();
    let db = Database::open_local(files.db()).await?;
    let c = db.connect().await?;
    c.execute_batch(
        "INSERT INTO root_folders(id,media_type,path) VALUES(1,'movies','/m');
         INSERT INTO quality_profiles VALUES(2,'movies','HD');
         INSERT INTO movie_collections(id,tmdb_id,title) VALUES(1,10,'Saga'),(2,20,'Other');
         INSERT INTO movie_collection_settings(collection_id,monitored,search_on_add,quality_profile_id,root_folder_id,minimum_availability) VALUES(1,1,1,2,1,'released'),(2,1,0,2,1,'released');
         INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,101,'One',2001),(2,102,'Two',2002),(3,103,'Three',2003),(4,104,'Four',2004),(5,105,'Five',2005);
         INSERT INTO movies(id,metadata_id,path,monitored) VALUES(1,1,'/m/One',1),(2,2,'/m/Two',1),(3,3,'/m/Three',0),(4,4,'/m/Four',1),(5,5,'/m/Five',1);
         INSERT INTO movie_collection_members(collection_id,metadata_id) VALUES(1,1),(2,5);
         INSERT INTO movie_discovery_additions(movie_id,search_on_add,feed_revision,created_at) VALUES(2,0,1,0),(3,1,1,0),(4,1,1,0),(5,1,1,0);
         INSERT INTO collection_refresh_commands(id,name,origin,next_attempt_at,created_at) VALUES('00000000-0000-4000-8000-0000000000cc','refresh_collections','manual',0,0);",
    )
    .await?;
    let intent = "INSERT INTO collection_search_requests(movie_id,collection_id,refresh_command_id,next_attempt_at,created_at) VALUES(?,?,?,0,0)";
    let refresh = "00000000-0000-4000-8000-0000000000cc";
    // Movie 1 has no discovery addition, 2 asked for no search, 3 is unmonitored, and a refresh
    // command can only attribute a collection intent.
    for (movie, command) in [(1, None), (2, None), (3, None), (4, Some(refresh))] {
        assert!(
            c.execute(intent, params![movie, libsql::Value::Null, command])
                .await
                .is_err(),
            "discovery intent accepted for movie {movie}"
        );
    }
    // A discovery addition does not stand in for collection policy (collection 2 has no search).
    assert!(
        c.execute(intent, params![5, 2, libsql::Value::Null])
            .await
            .is_err()
    );
    c.execute(intent, params![4, libsql::Value::Null, libsql::Value::Null])
        .await?;
    // The collection path is unchanged: a search-on-add member, optionally attributed to a refresh.
    c.execute(intent, params![1, 1, refresh]).await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM collection_search_requests WHERE status='pending'"
        )
        .await,
        2
    );
    assert!(
        c.execute(
            "UPDATE movie_discovery_additions SET search_on_add=1 WHERE movie_id=2",
            ()
        )
        .await
        .is_err(),
        "discovery provenance is immutable"
    );
    // Deleting the movie removes its provenance with it.
    c.execute("DELETE FROM movies WHERE id=2", ()).await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM movie_discovery_additions WHERE movie_id=2"
        )
        .await,
        0
    );
    Ok(())
}
