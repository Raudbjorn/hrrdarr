//! Conversion of databases created by pre-merge PR #32 (#47). The pre-merge ledger is rebuilt from the
//! pinned SQL (verified below against the checksums recorded from `eb08c2b`), populated, converted
//! and compared; refusals must leave the source byte-identical and no destination behind.
use super::convert::{convert_premerge_pr32, premerge_ledger};
use super::*;

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("hrrdarr-convert-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn count(c: &Connection, sql: &str) -> Result<i64, Error> {
    Ok(scalar(c, sql).await?)
}

async fn text(c: &Connection, sql: &str) -> Result<String, Error> {
    Ok(c.query(sql, ())
        .await?
        .next()
        .await?
        .ok_or("no row")?
        .get::<String>(0)?)
}

/// Checksums of the entries that differ from main, recorded with `git show eb08c2b:migrations/…`.
const RECORDED: [(usize, &str, &str); 10] = [
    (
        63,
        "notifications",
        "03e6f38daffbf608852ed300917a5b873b11e4183ad03609ad028bb3d648366f",
    ),
    (
        65,
        "rename_commands",
        "7c8106d4274becaa772aba0909151c5d03202608e6b8114de7865527f7d3ea87",
    ),
    (
        69,
        "collection_snapshot",
        "5a6141514f1211b247b285c3f102c37fe704a9bf8faa9b4095e7bfdaf7d8170a",
    ),
    (
        70,
        "deluge",
        "3394cda1821872fa1be679a918b6154c4cb60a97c5bc0abd0b13e52cb425b0ab",
    ),
    (
        71,
        "rtorrent",
        "f1da8c1c9f5744610d2f8939b797d79d5eb16ec854addff0a340974ec49c03df",
    ),
    (
        72,
        "utorrent",
        "1ddd53efa62f7e91f4e9261f56b6cad32984cd587b23b55d939c24f029f9b525",
    ),
    (
        73,
        "aria2",
        "b7d7078d5e42bffbd601ac8006d111431e6c3980c5cc1e357d48aececda6645f",
    ),
    (
        74,
        "flood",
        "ab3166b323a3d02c01d578d182603abd62f08f1582c302a1707811a24ad9c6ae",
    ),
    (
        75,
        "downloadstation",
        "ab4400d881f2a6f98023ca3f8e35b6182008fbb870700f5141cb934b5f8f2fce",
    ),
    (
        76,
        "indexer_breadth",
        "d3d9e59c0be9b7fcaa92591ad23c90efdea556d8401094c296a13e40b4247358",
    ),
];

/// Build what the pre-merge runner produced for its first `upto` entries (it applies each entry's
/// SQL, then records name/checksum/sql, with foreign keys suspended for table rebuilds).
async fn premerge(path: &Path, upto: usize) -> Result<libsql::Database, Error> {
    let raw = libsql::Builder::new_local(path).build().await?;
    let c = raw.connect()?;
    c.execute_batch(&format!("PRAGMA foreign_keys=OFF; {HISTORY_SQL};"))
        .await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    for (i, (name, sql)) in premerge_ledger().into_iter().take(upto).enumerate() {
        tx.execute_batch(sql).await?;
        tx.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![i as i64 + 1, name, checksum(sql), sql],
        )
        .await?;
    }
    tx.commit().await?;
    c.execute("PRAGMA foreign_keys=ON", ()).await?;
    Ok(raw)
}

const NOTIFY_A: &str = "00000000-0000-4000-8000-00000000000a";
const NOTIFY_B: &str = "00000000-0000-4000-8000-00000000000b";

/// Pending deliveries use recorded event domains; system events are terminal because their
/// historical fan-out domain is unavailable. Delivery states still cover every outcome.
async fn populate_notifications(c: &Connection) -> Result<(), Error> {
    c.execute_batch(&format!(
        "INSERT INTO notifications(id,name,implementation,settings_json,created_at,updated_at) VALUES('{NOTIFY_A}','A','webhook','{{}}',1,1),('{NOTIFY_B}','B','webhook','{{}}',1,1);
         INSERT INTO notification_scopes(notification_id,media_type,on_health_issue,on_add) VALUES('{NOTIFY_A}','tv',1,0),('{NOTIFY_A}','movies',1,1),('{NOTIFY_B}','movies',0,0);
         UPDATE notification_scopes SET on_application_update=1 WHERE notification_id='{NOTIFY_B}';
         INSERT INTO notification_events(sequence,kind,scope,subject_id,payload_json,created_at) VALUES
          (1,'add','movies',1,'{{}}',1),(2,'health_issue','tv',NULL,'{{}}',2),(3,'application_update','movies',NULL,'{{}}',3),(4,'add','movies',1,'{{}}',4),
          (5,'health_issue','system',NULL,'{{}}',2),(6,'application_update','system',NULL,'{{}}',3);
         INSERT INTO notification_deliveries(event_sequence,notification_id,state,attempts,next_attempt_at,lease_until,last_error,created_at,completed_at) VALUES
          (1,'{NOTIFY_A}','pending',2,10,20,NULL,1,NULL),
          (2,'{NOTIFY_A}','pending',0,11,0,NULL,2,NULL),
          (3,'{NOTIFY_B}','pending',1,12,99,'http_500',3,NULL),
          (5,'{NOTIFY_B}','delivered',1,13,0,NULL,2,5),
          (1,'{NOTIFY_B}','failed',16,14,0,'http_404',1,6),
          (6,'{NOTIFY_A}','delivered',1,15,0,NULL,3,7);
         INSERT INTO notification_deliveries(event_sequence,notification_id,next_attempt_at,created_at) VALUES(4,'{NOTIFY_B}',1,1);
         DELETE FROM notification_deliveries WHERE id=7;"
    ))
    .await?;
    Ok(())
}

/// Library rows and collections; policy columns and ownership markers only exist from entry 69.
async fn populate_library(c: &Connection, upto: usize) -> Result<(), Error> {
    c.execute_batch("INSERT INTO series(id,tvdb_id,title,path) VALUES(1,100,'TV','/tv/one');
         INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'/tv/one/file.mkv');
         INSERT INTO episodes(id,series_id,season,number,title,episode_file_id) VALUES(1,1,1,1,'Pilot',1);
         INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(1,101,'Movie'),(2,102,'Catalog'),(3,103,'Third');
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/one');
         INSERT INTO movie_files(id,movie_id,path) VALUES(1,1,'/movies/one/file.mkv');
         INSERT INTO quality_profiles(id,media_type,name) VALUES(50,'tv','TV profile'),(51,'movies','Movie profile');
         INSERT INTO root_folders(id,media_type,path) VALUES(50,'tv','/tv'),(51,'movies','/movies');
         INSERT INTO tags(id,media_type,label) VALUES(50,'tv','tv-tag'),(51,'movies','movie-tag');").await?;
    if upto < 67 {
        return Ok(());
    }
    struct Seed {
        id: i64,
        tmdb: Option<i64>,
        title: &'static str,
        monitored: u8,
        search: u8,
        profile: Option<i64>,
        root: Option<i64>,
        availability: Option<&'static str>,
        local: u8,
        snapshot: u8,
    }
    let seed =
        |id, tmdb, title, (monitored, search), (profile, root, availability), (local, snapshot)| {
            Seed {
                id,
                tmdb,
                title,
                monitored,
                search,
                profile,
                root,
                availability,
                local,
                snapshot,
            }
        };
    let rows = [
        seed(
            1,
            Some(201),
            "Owned",
            (1, 1),
            (Some(51), Some(51), Some("released")),
            (1, 0),
        ),
        seed(
            2,
            Some(202),
            "Snapshot",
            (0, 0),
            (Some(51), Some(51), Some("announced")),
            (0, 1),
        ),
        seed(3, Some(203), "Tag only", (0, 0), (None, None, None), (0, 0)),
        seed(
            4,
            Some(204),
            "Incomplete",
            (1, 0),
            (Some(51), None, Some("released")),
            (1, 0),
        ),
        seed(5, None, "Untouched", (0, 0), (None, None, None), (0, 0)),
    ];
    for row in rows {
        let ownership = if upto >= 69 {
            ",local_edit,snapshot_owned"
        } else {
            ""
        };
        let ownership_values = if upto >= 69 {
            format!(",{},{}", row.local, row.snapshot)
        } else {
            String::new()
        };
        c.execute(
            &format!("INSERT INTO movie_collections(id,tmdb_id,title,monitored,search_on_add,quality_profile_id,root_folder_id,minimum_availability{ownership}) VALUES(?,?,?,?,?,?,?,?{ownership_values})"),
            params![row.id, row.tmdb, row.title, row.monitored, row.search, row.profile, row.root, row.availability],
        )
        .await?;
    }
    c.execute_batch("INSERT INTO movie_collection_tags(collection_id,tag_id) VALUES(3,51);")
        .await?;
    c.execute_batch(
        "INSERT INTO movie_collection_members(collection_id,metadata_id) VALUES(1,1),(1,2),(5,3);",
    )
    .await?;
    if upto >= 69 {
        c.execute_batch(
            "UPDATE movie_collections SET images_json='[{\"cover_type\":\"poster\",\"source_url\":\"https://img.invalid/p.jpg\"}]',sort_title='owned',added='2024-01-02T03:04:05Z',last_info_sync='2024-02-03T04:05:06Z',metadata_revision=3 WHERE id=1;
             UPDATE movie_collection_members SET origin='snapshot' WHERE collection_id=1 AND metadata_id=2;
             INSERT INTO movie_import_exclusions(tmdb_id,title,year,excluded,local_edit,revision) VALUES(102,'Excluded',2001,1,1,4);
             UPDATE snapshot_imports SET collection_version=collection_version;
             INSERT INTO snapshot_imports(application,fingerprint,schema_version,collection_version) VALUES('radarr','abc',1,1);",
        )
        .await?;
    }
    Ok(())
}

async fn populate_providers(c: &Connection, upto: usize) -> Result<(), Error> {
    for (id, implementation) in [
        ("00000000-0000-4000-8000-0000000000c1", "torrentrss"),
        ("00000000-0000-4000-8000-0000000000c2", "downloadstation"),
    ] {
        if implementation == "downloadstation" && upto < 75 {
            continue;
        }
        c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,?,?,1,1,1,1,'http://127.0.0.1:1/')", params![id, implementation, implementation]).await?;
    }
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,minimum_seeders,enable_automatic_search,enable_interactive_search) VALUES('00000000-0000-4000-8000-0000000000c1','torrentrss','tv',3,0,0)", ()).await?;
    if upto >= 75 {
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state) VALUES('00000000-0000-4000-8000-0000000000c2','downloadstation','tv','tv',0,0,'started')", ()).await?;
        c.execute("INSERT INTO download_processing_policies(provider_id,media_type,provider_revision,revision,enabled,mode,enabled_override) VALUES('00000000-0000-4000-8000-0000000000c2','tv',1,1,0,'hardlink',NULL)", ()).await?;
    }
    Ok(())
}

async fn file_digest(path: &Path) -> Result<String, Error> {
    Ok(hex(ring::digest::digest(
        &ring::digest::SHA256,
        &std::fs::read(path)?,
    )
    .as_ref()))
}

fn assert_clean(scratch: &Scratch, keep: &[&str]) {
    let mut names: Vec<_> = std::fs::read_dir(&scratch.0)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let mut expected: Vec<_> = keep.iter().map(|s| (*s).to_owned()).collect();
    expected.sort();
    assert_eq!(
        names, expected,
        "no work directory or partial destination may remain"
    );
}

#[test]
fn pinned_ledger_matches_the_recorded_pre_merge_checksums() {
    let ledger = premerge_ledger();
    assert_eq!(ledger.len(), 76);
    let divergent: Vec<usize> = ledger
        .iter()
        .enumerate()
        .filter(|(i, entry)| MIGRATIONS[*i] != **entry)
        .map(|(i, _)| i + 1)
        .collect();
    // Everything else is main's entry at the same ordinal, byte for byte.
    assert_eq!(divergent, RECORDED.map(|(n, _, _)| n));
    for (ordinal, name, expected) in RECORDED {
        assert_eq!(ledger[ordinal - 1].0, name);
        assert_eq!(checksum(ledger[ordinal - 1].1), expected, "entry {ordinal}");
    }
}

#[tokio::test]
async fn startup_still_refuses_the_pre_merge_ledger() -> Result<(), Error> {
    let s = Scratch::new();
    drop(premerge(&s.file("old.db"), 76).await?);
    let error = Database::open_local(s.file("old.db"))
        .await
        .err()
        .ok_or("must refuse")?;
    assert!(
        error
            .to_string()
            .contains("migration history mismatch at version 63"),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn full_history_converts_populated_state_without_touching_the_source() -> Result<(), Error> {
    let s = Scratch::new();
    let raw = premerge(&s.file("old.db"), 76).await?;
    let c = raw.connect()?;
    populate_library(&c, 76).await?;
    populate_providers(&c, 76).await?;
    let command = rss_tests::command(
        &c,
        "00000000-0000-4000-8000-0000000000c1",
        "00000000-0000-4000-8000-0000000000c2",
        "tv",
    )
    .await?;
    let candidate = rss_tests::candidate(&c, &command, "tv", Some(29), true).await?;
    populate_notifications(&c).await?;
    assert_eq!(
        count(
            &c,
            "SELECT seq FROM sqlite_sequence WHERE name='notification_deliveries'"
        )
        .await?,
        7
    );
    drop(c);
    drop(raw);
    let before = file_digest(&s.file("old.db")).await?;

    let report = convert_premerge_pr32(&s.file("old.db"), &s.file("new.db")).await?;
    assert_eq!(
        file_digest(&s.file("old.db")).await?,
        before,
        "the source is never modified"
    );
    assert_clean(&s, &["old.db", "new.db"]);
    assert_eq!(
        (report.source_version, report.destination_version),
        (76, MIGRATIONS.len())
    );
    assert_eq!(report.collections_unmonitored, 1);
    assert_eq!(report.pending_deliveries, 3);

    let db = Database::open_local(s.file("new.db")).await?;
    assert!(
        db.migration_backup().is_none(),
        "a converted database is already current"
    );
    let c = db.connect().await?;
    assert_eq!(version(&c).await?, MIGRATIONS.len());
    integrity(&c).await?;

    // Collections: catalog facts move as-is; policy now lives in settings; markers are carried.
    assert_eq!(count(&c, "SELECT count(*) FROM movie_collections WHERE monitored!=0 OR search_on_add!=0 OR root_folder_id IS NOT NULL OR quality_profile_id IS NOT NULL OR minimum_availability IS NOT NULL").await?, 0);
    let setting = |id: i64, column: &'static str| {
        format!("SELECT {column} FROM movie_collection_settings WHERE collection_id={id}")
    };
    assert_eq!(count(&c, &setting(1, "monitored")).await?, 1);
    assert_eq!(
        text(&c, &setting(1, "minimum_availability")).await?,
        "released"
    );
    assert_eq!(count(&c, &setting(1, "root_folder_id")).await?, 51);
    assert_eq!(count(&c, &setting(1, "quality_profile_id")).await?, 51);
    assert_eq!(
        (
            count(&c, &setting(1, "local_edit")).await?,
            count(&c, &setting(1, "snapshot_owned")).await?
        ),
        (1, 0)
    );
    assert_eq!(
        (
            count(&c, &setting(2, "local_edit")).await?,
            count(&c, &setting(2, "snapshot_owned")).await?
        ),
        (0, 1)
    );
    assert_eq!(count(&c, &setting(3, "local_edit")).await?, 0);
    assert_eq!(
        (
            count(&c, &setting(4, "monitored")).await?,
            count(&c, &setting(4, "local_edit")).await?
        ),
        (0, 1)
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM movie_collection_settings WHERE collection_id=5"
        )
        .await?,
        0
    );
    assert_eq!(count(&c, "SELECT count(*) FROM movie_collection_tags WHERE collection_id=3 AND tag_id=51 AND media_type='movies'").await?, 1);
    assert_eq!(count(&c, "SELECT count(*) FROM movie_collections WHERE id=1 AND metadata_revision=3 AND sort_title='owned' AND added='2024-01-02T03:04:05Z' AND last_info_sync='2024-02-03T04:05:06Z' AND images_json LIKE '%p.jpg%'").await?, 1);
    // Neither the owned movie nor catalog-only rows supplied a certification.
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM movie_metadata WHERE certification IS NULL"
        )
        .await?,
        3
    );
    assert_eq!(count(&c, "SELECT count(*) FROM movie_collection_members m JOIN movie_collections c ON c.id=m.collection_id WHERE m.metadata_revision=c.metadata_revision").await?, 3);
    assert_eq!(
        text(
            &c,
            "SELECT origin FROM movie_collection_members WHERE collection_id=1 AND metadata_id=2"
        )
        .await?,
        "snapshot"
    );
    assert_eq!(count(&c, "SELECT count(*) FROM movie_import_exclusions WHERE tmdb_id=102 AND local_edit=1 AND revision=4").await?, 1);
    assert_eq!(count(&c, "SELECT count(*) FROM snapshot_imports WHERE application='radarr' AND collection_version=1 AND provider_authority_version=0").await?, 1);

    // 0134 and 0139 normally seed these rows when the library already exists.
    assert_eq!(count(&c, "SELECT count(*) FROM library_move_incarnations WHERE owner_id=1 AND media_type IN ('tv','movies')").await?, 2);
    assert_eq!(count(&c, "SELECT count(*) FROM scene_refresh_schedules WHERE series_id=1 AND tvdb_id IS NULL AND next_run_at IS NULL").await?, 1);
    // Main 0079 adds native facts absent from this history; conversion must not invent them.
    for table in ["episodes", "movies"] {
        assert_eq!(
            count(
                &c,
                &format!("SELECT count(*) FROM {table} WHERE native_last_search_at IS NULL")
            )
            .await?,
            1
        );
    }
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM search_commands WHERE dispatch_completed_at IS NOT NULL OR interactive_season IS NOT NULL"
        )
        .await?,
        0
    );

    // Historical series have aired order and no DVD or cast evidence.
    assert_eq!(
        count(&c, "SELECT count(*) FROM series WHERE id=1 AND episode_order='aired' AND dvd_mapping IS NULL AND actors_json IS NULL").await?,
        1
    );
    // Historical candidates have neither the release quality nor publication time added in 0279.
    assert_eq!(
        c.query("SELECT count(*) FROM rss_candidates WHERE id=? AND series_id=1 AND status='pending' AND queue_grab_requested=0 AND size_bytes IS NULL AND queue_upgrades_json='[]' AND release_quality_id IS NULL AND release_published_at IS NULL", [candidate])
            .await?.next().await?.unwrap().get::<i64>(0)?,
        1
    );

    // Notifications: the fixture now includes two separate terminal system events; pending
    // deliveries retain recorded domains. Nothing is marked delivered or invented by conversion.
    assert_eq!(
        count(&c, "SELECT count(*) FROM notification_events").await?,
        6
    );
    assert_eq!(
        count(&c, "SELECT count(*) FROM notification_deliveries").await?,
        6
    );
    let delivery = |n: i64, column: &'static str| {
        format!("SELECT {column} FROM notification_deliveries WHERE id={n}")
    };
    assert_eq!(text(&c, &delivery(1, "media_type")).await?, "movies");
    assert_eq!(
        text(&c, &delivery(2, "media_type")).await?,
        "tv",
        "the pending delivery retains its recorded event scope"
    );
    assert_eq!(text(&c, &delivery(3, "media_type")).await?, "movies");
    assert_eq!(text(&c, &delivery(4, "media_type")).await?, "movies");
    assert_eq!(text(&c, &delivery(5, "state")).await?, "failed");
    assert_eq!(count(&c, &delivery(5, "attempts")).await?, 16);
    assert_eq!(text(&c, &delivery(1, "state")).await?, "pending");
    assert_eq!(
        (
            count(&c, &delivery(1, "attempts")).await?,
            count(&c, &delivery(1, "next_attempt_at")).await?
        ),
        (2, 10)
    );
    assert_eq!(
        count(&c, &delivery(1, "lease_until")).await?,
        0,
        "a stopped instance's claim is released"
    );
    assert_eq!(text(&c, &delivery(3, "last_error")).await?, "http_500");
    assert_eq!(text(&c, &delivery(4, "state")).await?, "delivered");
    assert_eq!(count(&c, &delivery(4, "completed_at")).await?, 5);
    assert_eq!(count(&c, "SELECT count(*) FROM notification_deliveries WHERE sent_parts!='[]' OR lease_owner IS NOT NULL").await?, 0);
    assert_eq!(
        count(
            &c,
            "SELECT seq FROM sqlite_sequence WHERE name='notification_deliveries'"
        )
        .await?,
        7,
        "ids already issued are never reused"
    );

    // Providers, library and tracker options survive.
    // Conversion must not opt existing providers into new rejection policies.
    assert_eq!(
        count(&c, "SELECT count(*) FROM provider_scopes WHERE multi_languages!='[]' OR fail_downloads!='[]' OR reject_blocklisted_hashes!=0 OR reject_blocked_extensions!=0").await?,
        0
    );
    assert_eq!(
        count(
            &c,
            "SELECT minimum_seeders FROM provider_scopes WHERE implementation='torrentrss'"
        )
        .await?,
        3
    );
    assert_eq!(
        text(
            &c,
            "SELECT category FROM provider_scopes WHERE implementation='downloadstation'"
        )
        .await?,
        "tv"
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM episodes e JOIN episode_files f ON f.id=e.episode_file_id"
        )
        .await?,
        1
    );
    assert_eq!(count(&c, "SELECT count(*) FROM movie_files").await?, 1);
    assert_eq!(
        count(&c, "SELECT count(*) FROM provider_status").await?,
        0,
        "no failure state is invented"
    );

    // The converted schema is exactly what a fresh install has, triggers included.
    let fresh = Database::open_local(s.file("fresh.db")).await?;
    let f = fresh.connect().await?;
    let schema = "SELECT group_concat(type||name||sql,char(10)) FROM (SELECT type,name,sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY type,name)";
    assert_eq!(text(&c, schema).await?, text(&f, schema).await?);
    let ledger = "SELECT group_concat(version||name||checksum||sql,char(10)) FROM (SELECT * FROM schema_migrations ORDER BY version)";
    assert_eq!(text(&c, ledger).await?, text(&f, ledger).await?);

    // Rerunning never overwrites; the converted database reopens unchanged.
    assert!(
        convert_premerge_pr32(&s.file("old.db"), &s.file("new.db"))
            .await
            .is_err()
    );
    drop((c, db));
    Database::open_local(s.file("new.db")).await?;
    Ok(())
}

#[tokio::test]
async fn every_supported_prefix_converts() -> Result<(), Error> {
    for upto in [63, 64, 66, 67, 68, 69, 70, 75, 76] {
        let s = Scratch::new();
        let raw = premerge(&s.file("old.db"), upto).await?;
        let c = raw.connect()?;
        populate_library(&c, upto)
            .await
            .map_err(|e| format!("library {upto}: {e}"))?;
        populate_notifications(&c)
            .await
            .map_err(|e| format!("notifications {upto}: {e}"))?;
        if upto >= 68 {
            populate_providers(&c, upto)
                .await
                .map_err(|e| format!("providers {upto}: {e}"))?;
        }
        drop((c, raw));
        let report = convert_premerge_pr32(&s.file("old.db"), &s.file("new.db"))
            .await
            .map_err(|e| format!("prefix {upto}: {e}"))?;
        assert_eq!(report.source_version, upto);
        let db = Database::open_local(s.file("new.db")).await?;
        let c = db.connect().await?;
        assert_eq!(version(&c).await?, MIGRATIONS.len());
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM notification_deliveries WHERE media_type IN ('tv','movies')"
            )
            .await?,
            6,
            "prefix {upto}"
        );
        if upto >= 67 {
            // Before the ownership markers a set policy was a person's edit, as in main's own migration.
            let marker = count(
                &c,
                "SELECT local_edit FROM movie_collection_settings WHERE collection_id=1",
            )
            .await?;
            assert_eq!(marker, 1, "prefix {upto}");
            assert_eq!(
                count(
                    &c,
                    "SELECT monitored FROM movie_collection_settings WHERE collection_id=1"
                )
                .await?,
                1,
                "prefix {upto}"
            );
        }
        if upto >= 75 {
            // A client's own transfer is still its choice after the conversion.
            assert_eq!(
                count(
                    &c,
                    "SELECT count(*) FROM download_processing_policies WHERE mode_override='hardlink'"
                )
                .await?,
                1,
                "prefix {upto}"
            );
        }
        // Seeds of migrations the source never ran are kept (the registry knows every implementation).
        assert_eq!(
            count(&c, "SELECT count(*) FROM provider_implementations").await?,
            count(
                &*Database::open_local(s.file("fresh.db"))
                    .await?
                    .connect()
                    .await?,
                "SELECT count(*) FROM provider_implementations"
            )
            .await?,
            "prefix {upto}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn unrecognized_state_is_refused_before_anything_is_written() -> Result<(), Error> {
    // A modified ledger entry, a stray table, an undeterminable delivery domain, a main-lineage
    // database and a non-empty write-ahead log are each refused with the source untouched.
    type Break = fn(
        &Connection,
    )
        -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), Error>> + '_>>;
    let cases: [(&str, Break, &str); 3] = [
        (
            "tampered",
            |c| {
                Box::pin(async move {
                    c.execute(
                        "UPDATE schema_migrations SET sql=sql||' ' WHERE version=70",
                        (),
                    )
                    .await?;
                    Ok(())
                })
            },
            "differs from the pinned pre-merge PR #32 ledger at version 70",
        ),
        (
            "stray",
            |c| {
                Box::pin(async move {
                    c.execute("CREATE TABLE stray(x)", ()).await?;
                    Ok(())
                })
            },
            "stray has no destination",
        ),
        (
            "unscoped",
            |c| {
                Box::pin(async move {
                    c.execute_batch(&format!("INSERT INTO notifications(id,name,implementation,settings_json,created_at,updated_at) VALUES('{NOTIFY_A}','A','webhook','{{}}',1,1);
              INSERT INTO notification_events(sequence,kind,scope,subject_id,payload_json,created_at) VALUES(1,'health_issue','system',NULL,'{{}}',1);
              INSERT INTO notification_deliveries(event_sequence,notification_id,next_attempt_at,created_at) VALUES(1,'{NOTIFY_A}',1,1);")).await?;
                    Ok(())
                })
            },
            // Pending system deliveries are ambiguous even before checking current scopes.
            "no recorded fan-out domain",
        ),
    ];
    for (label, tamper, expected) in cases {
        let s = Scratch::new();
        let raw = premerge(&s.file("old.db"), 76).await?;
        tamper(&raw.connect()?).await?;
        drop(raw);
        let before = file_digest(&s.file("old.db")).await?;
        let error = convert_premerge_pr32(&s.file("old.db"), &s.file("new.db"))
            .await
            .err()
            .ok_or(label)?;
        assert!(error.to_string().contains(expected), "{label}: {error}");
        assert_eq!(file_digest(&s.file("old.db")).await?, before, "{label}");
        assert_clean(&s, &["old.db"]);
    }

    let s = Scratch::new();
    drop(Database::open_local(s.file("main.db")).await?);
    let error = convert_premerge_pr32(&s.file("main.db"), &s.file("new.db"))
        .await
        .err()
        .ok_or("main lineage")?;
    assert!(
        error
            .to_string()
            .contains("differs from the pinned pre-merge PR #32 ledger at version 63"),
        "{error}"
    );
    assert_clean(&s, &["main.db"]);

    drop(premerge(&s.file("old.db"), 76).await?);
    std::fs::write(s.file("old.db-wal"), b"pending")?;
    let error = convert_premerge_pr32(&s.file("old.db"), &s.file("new.db"))
        .await
        .err()
        .ok_or("wal")?;
    assert!(error.to_string().contains("write-ahead log"), "{error}");
    std::fs::remove_file(s.file("old.db-wal"))?;
    std::fs::write(s.file("new.db"), b"occupied")?;
    assert!(
        convert_premerge_pr32(&s.file("old.db"), &s.file("new.db"))
            .await
            .err()
            .ok_or("exists")?
            .to_string()
            .contains("never overwrites")
    );
    assert_eq!(std::fs::read(s.file("new.db"))?, b"occupied");
    Ok(())
}

#[tokio::test]
async fn pending_system_deliveries_are_refused_regardless_of_current_scopes() -> Result<(), Error> {
    for scopes in ["'tv'", "'movies'", "'tv','movies'"] {
        let s = Scratch::new();
        let source = s.file("old.db");
        let raw = premerge(&source, 76).await?;
        let c = raw.connect()?;
        populate_notifications(&c).await?;
        // Simulate scope changes after fan-out: neither one scope nor two establish its domain.
        c.execute_batch(&format!("UPDATE notification_events SET scope='system' WHERE sequence=2;
            DELETE FROM notification_scopes WHERE notification_id='{NOTIFY_A}' AND media_type NOT IN ({scopes});")).await?;
        drop((c, raw));
        let before = file_digest(&source).await?;
        let error = convert_premerge_pr32(&source, &s.file("new.db"))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("no recorded fan-out domain"),
            "{error}"
        );
        assert_eq!(file_digest(&source).await?, before);
        assert_clean(&s, &["old.db"]);
    }
    Ok(())
}

#[tokio::test]
async fn source_ownership_excludes_conversion_and_application_opens() -> Result<(), Error> {
    let s = Scratch::new();
    let source = s.file("old.db");
    drop(premerge(&source, 76).await?);
    let before = file_digest(&source).await?;
    let owner = super::convert::lock_source(&source)?;
    let error = Database::open_local(&source)
        .await
        .err()
        .ok_or("application took owned source")?;
    assert!(error.to_string().contains("already owned"), "{error}");
    let error = convert_premerge_pr32(&source, &s.file("new.db"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("already owned"), "{error}");
    assert_eq!(file_digest(&source).await?, before);
    assert_clean(&s, &["old.db"]);
    drop(owner);
    // Ownership is released on refusal/completion; an offline source can then convert normally.
    convert_premerge_pr32(&source, &s.file("new.db")).await?;
    assert_eq!(file_digest(&source).await?, before);
    Ok(())
}

#[tokio::test]
async fn rollback_journal_is_refused_without_recovery_or_copy() -> Result<(), Error> {
    let s = Scratch::new();
    let source = s.file("old.db");
    drop(premerge(&source, 76).await?);
    let before = file_digest(&source).await?;
    let journal = s.file("old.db-journal");
    std::fs::write(&journal, b"unrecovered pages")?;
    let error = convert_premerge_pr32(&source, &s.file("new.db"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("rollback journal"), "{error}");
    assert_eq!(std::fs::read(&journal)?, b"unrecovered pages");
    assert_eq!(file_digest(&source).await?, before);
    assert_clean(&s, &["old.db", "old.db-journal"]);
    std::fs::remove_file(&journal)?;
    std::fs::create_dir(&journal)?;
    assert!(
        convert_premerge_pr32(&source, &s.file("new.db"))
            .await
            .is_err()
    );
    Ok(())
}

#[test]
fn publication_never_replaces_a_destination_created_after_preflight() -> Result<(), Error> {
    let s = Scratch::new();
    let built = s.file("built.db");
    let destination = s.file("new.db");
    std::fs::write(&built, b"converted")?;
    assert!(!destination.exists());
    // The destination appears after the converter's initial existence check.
    std::fs::write(&destination, b"another database")?;
    assert!(super::convert::publish(&built, &destination).is_err());
    assert_eq!(std::fs::read(&destination)?, b"another database");
    assert_eq!(std::fs::read(&built)?, b"converted");
    #[cfg(unix)]
    {
        std::fs::remove_file(&destination)?;
        std::os::unix::fs::symlink(s.file("missing.db"), &destination)?;
        assert!(super::convert::publish(&built, &destination).is_err());
        assert!(
            std::fs::symlink_metadata(&destination)?
                .file_type()
                .is_symlink()
        );
        assert!(!s.file("missing.db").exists());
    }
    Ok(())
}

/// #66: the private work directory sits beside a destination whose parent path is not UTF-8. A
/// publication race keeps the raced destination and the descriptor-relative publish succeeds once
/// the name is free; every outcome leaves no work directory and an untouched source.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[tokio::test]
async fn non_utf8_destination_parent_converts_through_a_descriptor_alias() -> Result<(), Error> {
    use std::os::unix::ffi::OsStringExt;
    let s = Scratch::new();
    let raw = |bytes: &[u8]| std::ffi::OsString::from_vec(bytes.to_vec());
    let source_parent = s.0.join(raw(b"source-\xfd"));
    let parent = s.0.join(raw(b"directory-\xff"));
    std::fs::create_dir(&source_parent)?;
    std::fs::create_dir(&parent)?;
    let source = source_parent.join(raw(b"old-\xfc.db"));
    drop(premerge(&s.file("old.db"), 76).await?);
    std::fs::copy(s.file("old.db"), &source)?;
    let before = file_digest(&source).await?;
    let entries = || -> Vec<std::ffi::OsString> {
        let mut names: Vec<_> = std::fs::read_dir(&parent)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        names
    };

    let destination = parent.join(raw(b"new-\xfe.db"));
    let raced = destination.clone();
    let error = super::convert::convert_premerge_pr32_with_hook(&source, &destination, move || {
        std::fs::write(&raced, b"raced").unwrap();
    })
    .await
    .expect_err("publication must never replace a destination that appeared late");
    assert!(!error.to_string().is_empty());
    assert_eq!(std::fs::read(&destination)?, b"raced");
    assert_eq!(entries(), [raw(b"new-\xfe.db")]);
    std::fs::remove_file(&destination)?;

    let report = convert_premerge_pr32(&source, &destination).await?;
    assert_eq!(report.source_version, 76);
    assert_eq!(report.destination_version, MIGRATIONS.len());
    assert_eq!(file_digest(&source).await?, before);
    assert_eq!(entries(), [raw(b"new-\xfe.db")]);
    // libSQL cannot open the byte-named file; verify a byte-identical copy under an ASCII name.
    let inspect = s.file("inspect.db");
    std::fs::copy(&destination, &inspect)?;
    assert_eq!(std::fs::read(&destination)?, std::fs::read(&inspect)?);
    let db = Database::open_local(&inspect).await?;
    assert!(db.migration_backup().is_none());
    let c = db.connect().await?;
    assert_eq!(
        count(&c, "SELECT count(*) FROM schema_migrations").await?,
        MIGRATIONS.len() as i64
    );
    Ok(())
}

/// #66: without a working procfs descriptor alias the converter refuses a non-UTF-8 destination
/// parent by name, after removing its private work directory and without touching the source.
#[cfg(unix)]
#[tokio::test]
async fn non_utf8_destination_parent_without_alias_is_refused_cleanly() -> Result<(), Error> {
    use std::os::unix::ffi::OsStringExt;
    let s = Scratch::new();
    let source = s.file("old.db");
    drop(premerge(&source, 76).await?);
    let before = file_digest(&source).await?;
    let parent =
        s.0.join(std::ffi::OsString::from_vec(b"directory-\xff".to_vec()));
    std::fs::create_dir(&parent)?;
    let destination = parent.join("new.db");
    let missing = s.file("no-procfs");
    let error = super::convert::convert_with(&source, &destination, &missing, || {})
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("not UTF-8"), "{error}");
    assert!(
        error.contains("choose a UTF-8 destination directory"),
        "{error}"
    );
    assert_eq!(
        std::fs::read_dir(&parent)?.count(),
        0,
        "no work directory or destination"
    );
    assert_eq!(file_digest(&source).await?, before);
    // An alias root that resolves elsewhere is refused too, not trusted by name. Only Linux and
    // Android validate an alias; other Unix platforms refuse before looking at the root.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let elsewhere = s.file("fake-procfs");
        std::fs::create_dir(&elsewhere)?;
        // Descriptors are allocated lowest-first, so the work directory's number is far below this.
        for fd in 0..1024 {
            std::fs::create_dir(elsewhere.join(fd.to_string()))?;
        }
        let error = super::convert::convert_with(&source, &destination, &elsewhere, || {})
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("does not resolve to the work directory"),
            "{error}"
        );
        assert_eq!(std::fs::read_dir(&parent)?.count(), 0);
        assert_eq!(file_digest(&source).await?, before);
    }
    Ok(())
}

/// Review of #66: the detached source copy resolves `source.db` through its own descriptor, never by
/// path. Moving the work directory and occupying its old name cannot redirect it, just as a closed
/// and reused `/proc/self/fd/<n>` alias number cannot after a cancelled conversion.
#[cfg(unix)]
#[test]
fn detached_source_copy_stays_in_its_own_work_directory() -> Result<(), Error> {
    let s = Scratch::new();
    let (work, moved) = (s.file("work"), s.file("moved"));
    std::fs::create_dir(&work)?;
    std::fs::write(s.file("old.db"), b"source bytes")?;
    let dir: std::os::fd::OwnedFd = std::fs::File::open(&work)?.into();
    std::fs::rename(&work, &moved)?;
    std::fs::create_dir(&work)?;
    let mut from = std::fs::File::open(s.file("old.db"))?;
    assert_eq!(super::convert::copy_source_into(&dir, &mut from)?, 12);
    assert_eq!(std::fs::read(moved.join("source.db"))?, b"source bytes");
    assert_eq!(
        std::fs::read_dir(&work)?.count(),
        0,
        "nothing lands at the old name"
    );
    // An existing entry is never replaced or followed.
    let mut again = std::fs::File::open(s.file("old.db"))?;
    assert!(super::convert::copy_source_into(&dir, &mut again).is_err());
    Ok(())
}

/// Review of #66: dropping the conversion future after its first poll must not drop the work
/// directory descriptor under in-flight blocking work. The conversion task keeps running, owns the
/// descriptor until its detached work finishes, publishes, and removes its work directory.
#[cfg(any(target_os = "linux", target_os = "android"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_caller_does_not_orphan_the_work_directory() -> Result<(), Error> {
    use std::future::Future;
    use std::os::unix::ffi::OsStringExt;
    let s = Scratch::new();
    let source = s.file("old.db");
    drop(premerge(&source, 76).await?);
    let before = file_digest(&source).await?;
    let parent =
        s.0.join(std::ffi::OsString::from_vec(b"directory-\xff".to_vec()));
    std::fs::create_dir(&parent)?;
    let destination = parent.join("new.db");
    {
        let mut conversion = Box::pin(convert_premerge_pr32(&source, &destination));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(conversion.as_mut().poll(&mut cx).is_pending());
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    loop {
        let names: Vec<_> = std::fs::read_dir(&parent)?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<std::io::Result<_>>()?;
        if names == [std::ffi::OsString::from("new.db")] {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "cancelled conversion left {names:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(file_digest(&source).await?, before);
    let inspect = s.file("inspect.db");
    std::fs::copy(&destination, &inspect)?;
    let db = Database::open_local(&inspect).await?;
    assert!(db.migration_backup().is_none());
    Ok(())
}
