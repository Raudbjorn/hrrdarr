//! Migration 0080 (import lists, array position 79): upgrade from the previous schema keeps rows,
//! the migration is atomic, and the table constraints and triggers hold.
use super::*;

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
const LIST: &str = "11111111-1111-4111-8111-111111111111";
const OTHER: &str = "22222222-2222-4222-8222-222222222222";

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
fn list_sql(id: &str, media: &str, name: &str, with_defaults: bool) -> String {
    let (columns, values) = if media == "tv" {
        ("series_type,season_folder", "'standard',1")
    } else {
        ("minimum_availability", "'released'")
    };
    let (extra_columns, extra_values) = if with_defaults {
        (",quality_profile_id,root_folder_id", ",1,1")
    } else {
        ("", "")
    };
    format!(
        "INSERT INTO import_lists(id,media_type,name,implementation,settings_json,created_at,updated_at,{columns}{extra_columns}) VALUES('{id}','{media}','{name}','custom','{{}}',1,1,{values}{extra_values})"
    )
}

#[tokio::test]
async fn import_lists_upgrade_from_previous_schema_is_atomic_and_preserves_rows()
-> Result<(), Error> {
    let s = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-lists-schema-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&s.0)?;
    let path = s.0.join("db");
    let raw = libsql::Builder::new_local(&path).build().await?;
    let c = raw.connect()?;
    // Mirror the runner: one transaction with foreign keys suspended, history rows alongside.
    c.execute("PRAGMA foreign_keys=OFF", ()).await?;
    let tx = c.transaction().await?;
    tx.execute(HISTORY_SQL, ()).await?;
    // Keep testing the original import-lists boundary after newer migrations append.
    let latest = MIGRATIONS
        .iter()
        .position(|(name, _)| *name == "import_lists")
        .unwrap();
    assert_eq!(MIGRATIONS[latest].0, "import_lists");
    for (i, (name, sql)) in MIGRATIONS.iter().take(latest).enumerate() {
        tx.execute_batch(sql).await?;
        tx.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql)VALUES(?,?,?,?)",
            params![i as i64 + 1, *name, checksum(sql), *sql],
        )
        .await?;
    }
    tx.commit().await?;
    c.execute("PRAGMA foreign_keys=ON", ()).await?;
    c.execute_batch("INSERT INTO series(id,title,path,tvdb_id)VALUES(1,'Kept','/kept',9);INSERT INTO tags(id,media_type,label)VALUES(5,'tv','kept-tag'),(6,'movies','kept-tag');").await?;
    // The migration applies atomically: applied twice inside one transaction it fails, and the
    // transaction rolls back to the previous schema.
    let tx = c.transaction().await?;
    tx.execute_batch(MIGRATIONS[latest].1).await?;
    assert!(tx.execute_batch(MIGRATIONS[latest].1).await.is_err());
    tx.rollback().await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM sqlite_schema WHERE name LIKE 'import_list%'"
        )
        .await,
        0
    );
    drop(c);
    drop(raw);
    let db = Database::open_local(&path).await?;
    let c = db.connect().await?;
    assert_eq!(version(&c).await?, 90); // Reasoning: preserved histories append download-client capacity (0092), import-list admission (0094), collection search-on-add (0093) Trakt authorization (0096) then recovery fairness (0097); fresh history is 90.
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM series WHERE tvdb_id=9").await,
        1
    );
    assert_eq!(scalar(&c, "SELECT count(*) FROM import_lists").await, 0);
    assert_eq!(scalar(&c, "SELECT count(*) FROM tags").await, 2);
    drop(c);
    drop(db);
    // Reopening is a no-op.
    let db = Database::open_local(&path).await?;
    assert_eq!(version(&db.connect().await?).await?, 90); // Reasoning: preserved histories append download-client capacity (0092), import-list admission (0094), collection search-on-add (0093) Trakt authorization (0096) then recovery fairness (0097); fresh history is 90.
    Ok(())
}

#[tokio::test]
async fn search_outbox_upgrades_both_published_histories_atomically() -> Result<(), Error> {
    use super::published_prefix_tests::{Scratch, seed_lineage};

    async fn witness(c: &Connection, prefix: usize) -> Result<Vec<Vec<libsql::Value>>, Error> {
        let mut values = Vec::new();
        for sql in [
            format!("SELECT * FROM schema_migrations WHERE version<={prefix} ORDER BY version"),
            "SELECT * FROM import_list_additions ORDER BY id".into(),
        ] {
            let mut rows = c.query(&sql, ()).await?;
            while let Some(row) = rows.next().await? {
                values.push(
                    (0..row.column_count())
                        .map(|i| row.get_value(i))
                        .collect::<Result<Vec<_>, _>>()?,
                );
            }
        }
        Ok(values)
    }

    // Both deployed tips are immutable; the same outbox migration appends at different ordinals.
    for (history, prefix) in [
        (MIGRATIONS, 79),
        (MAIN_MIGRATIONS, 82),
        (LEGACY_MIGRATIONS, 83),
    ] {
        let files = Scratch::new();
        let path = files.0.join("db");
        let (raw, c) = seed_lineage(&path, history, prefix).await?;
        c.execute_batch(
            "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'TV','/tv'),(2,102,'No search','/tv2');
             INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(1,101,'Movie');
             INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movie');
             INSERT INTO import_list_additions(id,media_type,series_id,movie_id,list_name,external_id,search_requested,added_at) VALUES
               (1,'tv',1,NULL,'Deleted TV list',101,1,100),
               (2,'movies',NULL,1,'Deleted movie list',101,1,200),
               (3,'tv',2,NULL,'No search list',102,0,300);",
        )
        .await?;
        let before = witness(&c, prefix).await?;
        c.execute(&format!("CREATE TRIGGER fail_outbox BEFORE INSERT ON schema_migrations WHEN NEW.version={} BEGIN SELECT RAISE(ABORT,'outbox fixture rollback'); END", prefix+1), ()).await?;
        drop(c);
        drop(raw);
        assert!(
            Database::open_local(&path)
                .await
                .err()
                .unwrap()
                .to_string()
                .contains("rolled back")
        );
        let raw = libsql::Builder::new_local(&path).build().await?;
        let c = raw.connect()?;
        assert_eq!(version(&c).await?, prefix);
        assert_eq!(witness(&c, prefix).await?, before);
        assert_eq!(
            scalar(
                &c,
                "SELECT count(*) FROM sqlite_schema WHERE name LIKE 'import_list_search_%'"
            )
            .await,
            0
        );
        c.execute("DROP TRIGGER fail_outbox", ()).await?;
        drop(c);
        drop(raw);

        for reopen in 0..2 {
            let db = Database::open_local(&path).await?;
            let c = db.connect().await?;
            assert_eq!(version(&c).await?, history.len()); // Upgrade also applies the other published tail.
            assert_eq!(db.migration_backup().is_some(), reopen == 0);
            assert_eq!(
                witness(&c, prefix).await?,
                before,
                "ledger and recorded user intent are unchanged"
            );
            assert_eq!(
                scalar(&c, "SELECT count(*) FROM import_list_search_requests").await,
                2
            );
            assert_eq!(scalar(&c, "SELECT count(*) FROM import_list_search_requests WHERE status='pending' AND next_attempt_at=0 AND error_code IS NULL AND admitted_at IS NULL AND ((addition_id=1 AND created_at=100) OR (addition_id=2 AND created_at=200))").await, 2);
            assert_eq!(
                scalar(&c, "SELECT count(*) FROM import_list_search_commands").await,
                0,
                "migration records pending intent without admitting work"
            );
            integrity(&c).await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn import_list_constraints_triggers_and_cascades() -> Result<(), Error> {
    let s =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-lists-rules-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&s.0)?;
    let db = Database::open_local(s.0.join("db")).await?;
    let c = db.connect().await?;
    c.execute_batch("INSERT INTO tags(id,media_type,label)VALUES(5,'tv','a'),(6,'movies','a');INSERT INTO quality_profiles(id,media_type,name)VALUES(1,'tv','P'),(2,'movies','P');INSERT INTO root_folders(id,media_type,path)VALUES(1,'tv','/tv'),(2,'movies','/movies');").await?;
    c.execute(&list_sql(LIST, "tv", "A", true), ()).await?;
    // Domain-specific columns are pinned to their own domain.
    for sql in [
        "UPDATE import_lists SET minimum_availability='released'",
        "UPDATE import_lists SET monitor='bogus'",
        "UPDATE import_lists SET interval_minutes=1",
        "UPDATE import_lists SET enabled=2",
        "UPDATE import_lists SET media_type='movies'",
        "UPDATE import_lists SET implementation='rss'",
        "UPDATE import_lists SET revision=revision+2",
        "UPDATE import_lists SET last_error='Has Spaces'",
        "UPDATE import_lists SET settings_json='[]'",
        "UPDATE import_lists SET credentials=x'00'",
    ] {
        assert!(c.execute(sql, ()).await.is_err(), "{sql}");
    }
    assert!(c.execute("INSERT INTO import_lists(id,media_type,name,implementation,settings_json,created_at,updated_at) VALUES('22222222-2222-4222-8222-222222222222','movies','M','custom','{}',1,1)", ()).await.is_err(), "a movie list needs a minimum availability");
    assert!(c.execute("INSERT INTO import_lists(id,media_type,name,implementation,settings_json,created_at,updated_at,series_type,season_folder) VALUES('22222222-2222-4222-8222-222222222222','tv','M','custom','{}',1,1,NULL,NULL)", ()).await.is_err(), "a tv list needs series type and season folder");
    c.execute("INSERT INTO import_lists(id,media_type,name,implementation,settings_json,created_at,updated_at,minimum_availability,monitor) VALUES(?,'movies','M','custom','{}',1,1,'released','none')", [OTHER]).await?;
    assert!(
        c.execute(
            "UPDATE import_lists SET monitor='first_season' WHERE media_type='movies'",
            ()
        )
        .await
        .is_err()
    );
    // Names are unique per domain, case-insensitively, not across domains.
    assert!(
        c.execute(
            &list_sql("33333333-3333-4333-8333-333333333333", "tv", "a", false),
            ()
        )
        .await
        .is_err()
    );
    // Sync bookkeeping does not advance the revision; configuration does, by exactly one.
    c.execute(
        "UPDATE import_lists SET last_sync_at=5,last_error='timeout' WHERE id=?",
        [LIST],
    )
    .await?;
    c.execute("UPDATE import_lists SET revision=2 WHERE id=?", [LIST])
        .await?;
    // Tags are domain-qualified on both sides.
    c.execute(
        "INSERT INTO import_list_tags(list_id,media_type,tag_id) VALUES(?,'tv',5)",
        [LIST],
    )
    .await?;
    assert!(
        c.execute(
            "INSERT INTO import_list_tags(list_id,media_type,tag_id) VALUES(?,'tv',6)",
            [LIST]
        )
        .await
        .is_err(),
        "movie tag on a tv list"
    );
    assert!(
        c.execute(
            "INSERT INTO import_list_tags(list_id,media_type,tag_id) VALUES(?,'movies',6)",
            [LIST]
        )
        .await
        .is_err(),
        "list/domain mismatch"
    );
    c.execute("DELETE FROM tags WHERE id=5", ()).await?;
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM import_list_tags").await,
        0,
        "a deleted tag leaves the default set"
    );
    // Profile and root deletion disable adding.
    c.execute("DELETE FROM quality_profiles WHERE id=1", ())
        .await?;
    assert_eq!(scalar(&c, "SELECT count(*) FROM import_lists WHERE id='11111111-1111-4111-8111-111111111111' AND quality_profile_id IS NULL AND enable_automatic_add=0").await, 1);
    // Exclusions: unique per (domain, id), the same number in the other domain is separate.
    c.execute("INSERT INTO import_list_exclusions(media_type,external_id,title,created_at) VALUES('tv',10,'T',1),('movies',10,'M',1)", ()).await?;
    assert!(c.execute("INSERT INTO import_list_exclusions(media_type,external_id,title,created_at) VALUES('tv',10,'T2',1)", ()).await.is_err());
    assert!(c.execute("INSERT INTO import_list_exclusions(media_type,external_id,title,created_at) VALUES('tv',0,'T',1)", ()).await.is_err());
    // One active run per list; terminal rows are pruned to 32 per list.
    let run = |id: &str, status: &str| {
        format!(
            "INSERT INTO import_list_runs(id,list_id,media_type,origin,status,next_attempt_at,created_at,completed_at) VALUES('{id}','{LIST}','tv','manual','{status}',0,{},{})",
            id.len(),
            if matches!(status, "succeeded" | "failed") {
                "1"
            } else {
                "NULL"
            }
        )
    };
    c.execute(&run("a0000000-0000-4000-8000-000000000000", "queued"), ())
        .await?;
    assert!(
        c.execute(&run("a0000000-0000-4000-8000-000000000001", "running"), ())
            .await
            .is_err()
    );
    assert!(
        c.execute(
            &run("a0000000-0000-4000-8000-000000000002", "succeeded"),
            ()
        )
        .await
        .is_ok()
    );
    assert!(
        c.execute(
            "UPDATE import_list_runs SET status='succeeded' WHERE status='queued'",
            ()
        )
        .await
        .is_err(),
        "terminal rows need completed_at"
    );
    for i in 0..40 {
        c.execute(&format!("INSERT INTO import_list_runs(id,list_id,media_type,origin,status,next_attempt_at,created_at,completed_at) VALUES('b{i:07}-0000-4000-8000-000000000000','{LIST}','tv','scheduled','queued',0,{i},NULL)"), ()).await.ok();
        c.execute(
            "UPDATE import_list_runs SET status='failed',completed_at=2 WHERE status='queued'",
            (),
        )
        .await?;
    }
    assert!(
        scalar(
            &c,
            "SELECT count(*) FROM import_list_runs WHERE status IN ('succeeded','failed')"
        )
        .await
            <= 32
    );
    // Item snapshot capacity.
    c.execute("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<5000) INSERT INTO import_list_items(list_id,key,seq,title,updated_at) SELECT ?,'title:'||i,i,'t',1 FROM n", [LIST]).await?;
    assert!(c.execute("INSERT INTO import_list_items(list_id,key,seq,title,updated_at) VALUES(?,'title:extra',1,'t',1)", [LIST]).await.is_err());
    // Provenance: needs exactly one target of the right domain; survives the list, goes with the item.
    c.execute(
        "INSERT INTO series(id,title,path,tvdb_id)VALUES(1,'S','/s',1)",
        (),
    )
    .await?;
    assert!(c.execute("INSERT INTO import_list_additions(media_type,movie_id,list_name,external_id,added_at) VALUES('tv',1,'x',1,1)", ()).await.is_err());
    c.execute("INSERT INTO import_list_additions(media_type,series_id,list_id,list_name,external_id,added_at) VALUES('tv',1,?,'A',1,1)", [LIST]).await?;
    c.execute("DELETE FROM import_lists WHERE id=?", [LIST])
        .await?;
    assert_eq!(
        scalar(
            &c,
            "SELECT count(*) FROM import_list_additions WHERE list_id IS NULL AND list_name='A'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar(&c, "SELECT count(*) FROM import_list_runs").await
            + scalar(&c, "SELECT count(*) FROM import_list_items").await,
        0,
        "runs and snapshot go with the list"
    );
    c.execute("DELETE FROM series_tags", ()).await?;
    c.execute("DELETE FROM library_settings", ()).await.ok();
    c.execute("DELETE FROM series WHERE id=1", ()).await.ok();
    Ok(())
}

/// Migration 0094 (`import_list_admission`) appends to every published history: an in-flight run
/// keeps its row and starts with a full interruption budget, existing search requests keep their
/// state with no capture, the upgrade is atomic, the interruption counter can only advance by one
/// or reset, and chunk progress only advances within a fixed capture.
#[tokio::test]
async fn admission_migration_upgrades_every_history_and_guards_progress() -> Result<(), Error> {
    use super::published_prefix_tests::{Scratch, seed_lineage};
    for history in HISTORIES {
        // Reasoning: 0093 (collection_search) is registered after 0094, so 0094 is located by name
        // instead of being the last entry; the upgrade still applies 0094 and everything after it.
        let prefix = history
            .iter()
            .position(|m| m.0 == "import_list_admission")
            .unwrap();
        let files = Scratch::new();
        let path = files.0.join("db");
        let (raw, c) = seed_lineage(&path, history, prefix).await?;
        c.execute(&list_sql(LIST, "tv", "A", false), ()).await?;
        c.execute(&format!("INSERT INTO import_list_runs(id,list_id,media_type,origin,status,next_attempt_at,lease_until,created_at,fetched_at,added) VALUES('c0000000-0000-4000-8000-000000000000','{LIST}','tv','manual','running',5,7,5,6,3)"), ()).await?;
        c.execute_batch(
            "INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Done','/tv/done'),(2,102,'Waiting','/tv/waiting');
             INSERT INTO import_list_additions(id,media_type,series_id,list_name,external_id,search_requested,added_at) VALUES(1,'tv',1,'L',101,1,100),(2,'tv',2,'L',102,1,100);
             INSERT INTO import_list_search_requests(addition_id,status,next_attempt_at,created_at,admitted_at) VALUES(1,'admitted',0,100,150),(2,'pending',0,100,NULL);",
        )
        .await?;
        c.execute(&format!("CREATE TRIGGER fail_admission BEFORE INSERT ON schema_migrations WHEN NEW.version={} BEGIN SELECT RAISE(ABORT,'admission fixture rollback'); END", prefix + 1), ()).await?;
        drop(c);
        drop(raw);
        assert!(
            Database::open_local(&path)
                .await
                .err()
                .unwrap()
                .to_string()
                .contains("rolled back")
        );
        let raw = libsql::Builder::new_local(&path).build().await?;
        let c = raw.connect()?;
        assert_eq!(version(&c).await?, prefix);
        assert!(
            c.query("SELECT interruptions FROM import_list_runs", ())
                .await
                .is_err(),
            "a failed upgrade leaves the previous schema"
        );
        c.execute("DROP TRIGGER fail_admission", ()).await?;
        drop(c);
        drop(raw);
        let db = Database::open_local(&path).await?;
        let c = db.connect().await?;
        assert_eq!(version(&c).await?, history.len());
        assert_eq!(scalar(&c, "SELECT count(*) FROM import_list_runs WHERE status='running' AND lease_until=7 AND fetched_at=6 AND added=3 AND interruptions=0").await, 1);
        for sql in [
            "UPDATE import_list_runs SET interruptions=2",
            "UPDATE import_list_runs SET interruptions=-1",
        ] {
            assert!(c.execute(sql, ()).await.is_err(), "{sql}");
        }
        for step in 1..=64 {
            c.execute("UPDATE import_list_runs SET interruptions=?", [step as i64])
                .await?;
        }
        assert!(
            c.execute("UPDATE import_list_runs SET interruptions=65", ())
                .await
                .is_err(),
            "bounded column"
        );
        c.execute("UPDATE import_list_runs SET interruptions=0", ())
            .await?;
        assert_eq!(scalar(&c, "SELECT count(*) FROM import_list_search_requests WHERE chunked_at IS NULL AND capture_max_target IS NULL AND targets_total IS NULL AND cursor_target=0 AND targets_admitted=0 AND commands_admitted=0 AND ((addition_id=1 AND status='admitted' AND admitted_at=150) OR (addition_id=2 AND status='pending'))").await, 2);
        let waiting = "UPDATE import_list_search_requests SET";
        for sql in [
            "UPDATE import_list_search_requests SET status='pending',admitted_at=NULL WHERE addition_id=1",
            "UPDATE import_list_search_requests SET commands_admitted=1 WHERE addition_id=1",
            "UPDATE import_list_search_requests SET cursor_target=3 WHERE addition_id=2",
            "UPDATE import_list_search_requests SET chunked_at=1 WHERE addition_id=2",
        ] {
            assert!(c.execute(sql, ()).await.is_err(), "{sql}");
        }
        c.execute(
            &format!(
                "{waiting} chunked_at=1,capture_max_target=50,targets_total=60 WHERE addition_id=2"
            ),
            (),
        )
        .await?;
        c.execute(&format!("{waiting} cursor_target=10,targets_admitted=10,commands_admitted=20 WHERE addition_id=2"), ()).await?;
        for change in [
            "cursor_target=5",
            "cursor_target=51",
            "targets_admitted=9",
            "commands_admitted=19",
            "capture_max_target=60",
            "targets_total=61",
            "chunked_at=2",
            "chunked_at=NULL,capture_max_target=NULL",
        ] {
            assert!(
                c.execute(&format!("{waiting} {change} WHERE addition_id=2"), ())
                    .await
                    .is_err(),
                "{change}"
            );
        }
        c.execute(&format!("{waiting} cursor_target=50,targets_admitted=40,commands_admitted=80,status='admitted',admitted_at=200 WHERE addition_id=2"), ()).await?;
        assert!(
            c.execute(&format!("{waiting} cursor_target=50,status='pending',admitted_at=NULL WHERE addition_id=2"), ())
                .await
                .is_err()
        );
        integrity(&c).await?;
    }
    Ok(())
}
