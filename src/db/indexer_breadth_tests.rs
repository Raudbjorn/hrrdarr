//! Migration 0090 (indexer breadth): nine tracker implementations, the tracker options side table,
//! widened durable backoff, and the guards that stay deliberately narrow.
use super::*;

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "hrrdarr-indexer-breadth-schema-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
const TRACKERS: [&str; 9] = [
    "nyaa",
    "fanzub",
    "iptorrents",
    "torrentleech",
    "broadcasthenet",
    "filelist",
    "hdbits",
    "passthepopcorn",
    "torrentpotato",
];
const SEARCHABLE: [&str; 7] = [
    "nyaa",
    "fanzub",
    "broadcasthenet",
    "filelist",
    "hdbits",
    "passthepopcorn",
    "torrentpotato",
];
// Main's 83 published entries remain unchanged; tracker breadth is appended.
const BREADTH_MIGRATION: usize = 83;

async fn count(c: &Connection, sql: &str) -> Result<i64, Error> {
    Ok(c.query(sql, ()).await?.next().await?.unwrap().get(0)?)
}
async fn rows(c: &Connection, table: &str) -> Result<Vec<Vec<libsql::Value>>, Error> {
    let mut cursor = c
        .query(&format!("SELECT * FROM {table} ORDER BY rowid"), ())
        .await?;
    let mut values = Vec::new();
    while let Some(row) = cursor.next().await? {
        values.push(
            (0..row.column_count())
                .map(|i| row.get_value(i))
                .collect::<Result<Vec<_>, _>>()?,
        );
    }
    Ok(values)
}
async fn rejects(c: &Connection, sql: &str, args: impl libsql::params::IntoParams) -> bool {
    c.execute(sql, args).await.is_err()
}
async fn tracker(
    c: &Connection,
    implementation: &str,
    scopes: &[(&str, i64)],
) -> Result<String, Error> {
    let id = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,?,'tracker',1,1,1,1,'http://127.0.0.1:9/x')", params![id.clone(), implementation]).await?;
    for (media, search) in scopes {
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,enable_rss,enable_automatic_search,enable_interactive_search) VALUES(?,?,?,1,?,?)", params![id.clone(), implementation, *media, *search, *search]).await?;
        c.execute("INSERT INTO tracker_scope_options(provider_id,media_type,implementation,categories,minimum_seeders) VALUES(?,?,?,'[]',NULL)", params![id.clone(), *media, implementation]).await?;
    }
    Ok(id)
}
async fn at_prior(path: &Path) -> Result<(libsql::Database, Connection), Error> {
    let raw = libsql::Builder::new_local(path).build().await?;
    let c = raw.connect()?;
    c.execute("PRAGMA foreign_keys=OFF", ()).await?;
    c.execute(HISTORY_SQL, ()).await?;
    for (i, (name, sql)) in MIGRATIONS.iter().take(BREADTH_MIGRATION).enumerate() {
        c.execute_batch(sql).await?;
        c.execute(
            "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
            params![i as i64 + 1, *name, checksum(sql), *sql],
        )
        .await?;
    }
    c.execute("PRAGMA foreign_keys=ON", ()).await?;
    Ok((raw, c))
}

#[tokio::test]
async fn registry_rows_and_storage_guards_on_a_fresh_database() -> Result<(), Error> {
    let scratch = Scratch::new();
    let db = Database::open_local(scratch.0.join("db")).await?;
    let c = db.connect().await?;
    assert_eq!(MIGRATIONS[BREADTH_MIGRATION].0, "indexer_breadth");
    for kind in TRACKERS {
        let row = c
            .query(
                "SELECT kind,protocol FROM provider_implementations WHERE implementation=?",
                [kind],
            )
            .await?
            .next()
            .await?
            .unwrap();
        assert_eq!(row.get::<String>(0)?, "indexer", "{kind}");
        assert_eq!(
            row.get::<String>(1)?,
            if kind == "fanzub" {
                "usenet"
            } else {
                "torrent"
            },
            "{kind}"
        );
    }
    // Searchable trackers take free search flags; the RSS-only ones are forced to zero.
    for kind in SEARCHABLE {
        let id = tracker(&c, kind, &[("tv", 1), ("movies", 0)]).await?;
        assert!(rejects(&c, "UPDATE provider_scopes SET categories='[5000]' WHERE provider_id=? AND media_type='tv'", [id.clone()]).await, "{kind}: no native categories");
        assert!(
            rejects(
                &c,
                "UPDATE provider_scopes SET category='tv' WHERE provider_id=? AND media_type='tv'",
                [id.clone()]
            )
            .await,
            "{kind}: no client columns"
        );
        assert!(rejects(&c, "UPDATE provider_scopes SET anime_standard_format_search=0 WHERE provider_id=? AND media_type='tv'", [id.clone()]).await, "{kind}: no native options");
        assert!(rejects(&c, "UPDATE provider_scopes SET initial_state='started' WHERE provider_id=? AND media_type='tv'", [id.clone()]).await, "{kind}: no client options");
        // Reasoning: migration 0291 (#899) extended per-indexer policies (download_client_id,
        // multi_languages, fail_downloads, and torrent grab rejection flags) to all 9 non-Znab
        // trackers; invalid UUIDs, torrent-only flags on fanzub, and movie blocked-extensions stay rejected.
        c.execute(
            "UPDATE provider_scopes SET download_client_id='abcdefab-1234-5678-9abc-def012345678',multi_languages='[1]',fail_downloads='[0]' WHERE provider_id=? AND media_type='tv'",
            [id.clone()],
        )
        .await?;
        assert!(
            rejects(
                &c,
                "UPDATE provider_scopes SET download_client_id='not-a-uuid' WHERE provider_id=? AND media_type='tv'",
                [id.clone()]
            )
            .await,
            "{kind}: malformed download_client_id rejected"
        );
        if kind == "fanzub" {
            assert!(
                rejects(
                    &c,
                    "UPDATE provider_scopes SET reject_blocklisted_hashes=1 WHERE provider_id=? AND media_type='tv'",
                    [id.clone()]
                )
                .await,
                "fanzub: usenet rejects torrent hash flag"
            );
            assert!(
                rejects(
                    &c,
                    "UPDATE provider_scopes SET reject_blocked_extensions=1 WHERE provider_id=? AND media_type='tv'",
                    [id.clone()]
                )
                .await,
                "fanzub: usenet rejects torrent extension flag"
            );
        } else {
            c.execute(
                "UPDATE provider_scopes SET reject_blocklisted_hashes=1,reject_blocked_extensions=1 WHERE provider_id=? AND media_type='tv'",
                [id.clone()],
            )
            .await?;
            assert!(
                rejects(
                    &c,
                    "UPDATE provider_scopes SET reject_blocked_extensions=1 WHERE provider_id=? AND media_type='movies'",
                    [id.clone()]
                )
                .await,
                "{kind}: movies rejects TV-only blocked extensions flag"
            );
        }
        c.execute("UPDATE provider_scopes SET enable_automatic_search=0,enable_interactive_search=1 WHERE provider_id=? AND media_type='tv'", [id]).await?;
    }
    for kind in ["iptorrents", "torrentleech"] {
        let id = tracker(&c, kind, &[("tv", 0)]).await?;
        assert!(rejects(&c, "UPDATE provider_scopes SET enable_interactive_search=1 WHERE provider_id=? AND media_type='tv'", [id.clone()]).await, "{kind}: RSS only");
        assert!(rejects(&c, "UPDATE provider_scopes SET enable_automatic_search=1 WHERE provider_id=? AND media_type='tv'", [id]).await, "{kind}: RSS only");
        assert!(rejects(&c, "INSERT INTO provider_scopes(provider_id,implementation,media_type,enable_rss,enable_automatic_search,enable_interactive_search) VALUES(?,?,'movies',1,1,0)", params![uuid::Uuid::new_v4().to_string(), kind]).await);
    }
    // The generic feed keeps its zero search flags and its own minimum_seeders column.
    let feed = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'torrentrss','Feed',1,1,1,1,'http://127.0.0.1:9/feed')", [feed.clone()]).await?;
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,enable_rss,enable_automatic_search,enable_interactive_search,minimum_seeders) VALUES(?,'torrentrss','tv',1,0,0,5)", [feed.clone()]).await?;
    assert!(
        rejects(
            &c,
            "UPDATE provider_scopes SET enable_interactive_search=1 WHERE provider_id=?",
            [feed.clone()]
        )
        .await
    );
    // A tracker cannot use the feed-only column.
    let id = tracker(&c, "nyaa", &[("tv", 1)]).await?;
    assert!(
        rejects(
            &c,
            "UPDATE provider_scopes SET minimum_seeders=3 WHERE provider_id=?",
            [id.clone()]
        )
        .await
    );

    // Options side table: bounded, owned by a matching scope, immutable identity, cascading.
    assert!(
        rejects(
            &c,
            "UPDATE tracker_scope_options SET minimum_seeders=1000001 WHERE provider_id=?",
            [id.clone()]
        )
        .await
    );
    assert!(
        rejects(
            &c,
            "UPDATE tracker_scope_options SET minimum_seeders=-1 WHERE provider_id=?",
            [id.clone()]
        )
        .await
    );
    assert!(
        rejects(
            &c,
            "UPDATE tracker_scope_options SET categories='{}' WHERE provider_id=?",
            [id.clone()]
        )
        .await
    );
    assert!(
        rejects(
            &c,
            "UPDATE tracker_scope_options SET categories='not json' WHERE provider_id=?",
            [id.clone()]
        )
        .await
    );
    assert!(
        rejects(
            &c,
            "UPDATE tracker_scope_options SET media_type='movies' WHERE provider_id=?",
            [id.clone()]
        )
        .await
    );
    assert!(rejects(&c, "INSERT INTO tracker_scope_options(provider_id,media_type,implementation,categories) VALUES(?,'movies','nyaa','[]')", [id.clone()]).await, "no scope, no options");
    assert!(rejects(&c, "INSERT INTO tracker_scope_options(provider_id,media_type,implementation,categories) VALUES(?,'tv','hdbits','[]')", [feed.clone()]).await);
    assert!(rejects(&c, "INSERT INTO tracker_scope_options(provider_id,media_type,implementation,categories) VALUES(?,'tv','torrentrss','[]')", [feed]).await, "feeds have no side-table row");
    c.execute("UPDATE tracker_scope_options SET minimum_seeders=1000000,categories='[2,7]' WHERE provider_id=?", [id.clone()]).await?;
    c.execute(
        "DELETE FROM provider_scopes WHERE provider_id=?",
        [id.clone()],
    )
    .await?;
    assert_eq!(
        count(
            &c,
            &format!("SELECT count(*) FROM tracker_scope_options WHERE provider_id='{id}'")
        )
        .await?,
        0
    );

    // Durable backoff accepts trackers and rejects clients.
    let owner = tracker(&c, "broadcasthenet", &[("tv", 1)]).await?;
    c.execute("INSERT INTO indexer_status(provider_id,media_type,config_revision,failure_count,initial_failure_at,last_failure_at,disabled_until) VALUES(?,'tv',1,1,10,10,70)", [owner]).await?;
    let client = super::refresh_tests::provider(&c).await?;
    assert!(rejects(&c, "INSERT INTO indexer_status(provider_id,media_type,config_revision,failure_count,initial_failure_at,last_failure_at,disabled_until) VALUES(?,'tv',1,1,10,10,70)", [client]).await);
    Ok(())
}

#[tokio::test]
async fn upgrade_from_the_previous_head_preserves_data_and_applies_the_breadth_schema()
-> Result<(), Error> {
    let scratch = Scratch::new();
    let path = scratch.0.join("db");
    let (raw, c) = at_prior(&path).await?;
    let native = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'torznab','Native',1,2,3,1,'http://127.0.0.1:9/api')", [native.clone()]).await?;
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search) VALUES(?,'torznab','tv','[5000]','[]',0)", [native.clone()]).await?;
    let feed = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'torrentrss','Feed',1,1,1,1,'http://127.0.0.1:9/feed')", [feed.clone()]).await?;
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,enable_rss,enable_automatic_search,enable_interactive_search,minimum_seeders) VALUES(?,'torrentrss','movies',1,0,0,7)", [feed.clone()]).await?;
    c.execute_batch("INSERT INTO tags(id,media_type,label) VALUES(1,'tv','kept');
        INSERT INTO movie_collections(id,tmdb_id,title) VALUES(1,123,'Kept collection');
        INSERT INTO movie_collection_settings(collection_id,search_on_add,local_edit) VALUES(1,1,1);
        INSERT INTO movie_collection_intents(tmdb_id,local_edit,removed,removal_reason) VALUES(456,1,1,'user');").await?;
    c.execute(
        "INSERT INTO provider_scope_tags(provider_id,media_type,tag_id) VALUES(?,'tv',1)",
        [native.clone()],
    )
    .await?;
    c.execute("INSERT INTO provider_status(provider_id,escalation_level,status_version,last_observed_config_revision,initial_failure,most_recent_failure,disabled_until) VALUES(?,1,1,3,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z','2026-01-01T00:05:00Z')", [native.clone()]).await?;
    let preserved = [
        "schema_migrations",
        "providers",
        "provider_scopes",
        "provider_scope_tags",
        "provider_status",
        "movie_collections",
        "movie_collection_settings",
        "movie_collection_intents",
    ];
    let mut before = Vec::new();
    for table in preserved {
        before.push(rows(&c, table).await?);
    }
    assert_eq!(
        count(&c, "SELECT count(*) FROM schema_migrations").await?,
        BREADTH_MIGRATION as i64
    );
    assert!(
        c.query(
            "SELECT 1 FROM sqlite_schema WHERE name='tracker_scope_options'",
            ()
        )
        .await?
        .next()
        .await?
        .is_none()
    );
    drop(c);
    drop(raw);
    let db = Database::open_local(&path).await?;
    assert!(db.migration_backup().is_some());
    let c = db.connect().await?;
    for (table, expected) in preserved.iter().zip(&before) {
        let actual = rows(&c, table).await?;
        if *table == "schema_migrations" {
            assert_eq!(&actual[..BREADTH_MIGRATION], expected);
        } else if *table == "movie_collections" {
            // 0166 appends collection translations, unknown until the next refresh, and 0183 the
            // failed refresh mark, which no collection has yet.
            let mut expected = expected.clone();
            for row in &mut expected {
                row.extend([libsql::Value::Null, libsql::Value::Integer(0)]);
                // 0295 appends clean_title, unknown until housekeeping runs.
                row.push(libsql::Value::Null);
            }
            assert_eq!(&actual, &expected, "changed main authority in {table}");
        } else if *table == "provider_scopes" {
            let mut expected = expected.clone();
            crate::db::upgrade_defaults::provider_scopes(&mut expected);
            assert_eq!(&actual, &expected, "changed main authority in {table}");
        } else {
            assert_eq!(&actual, expected, "changed main authority in {table}");
        }
    }
    integrity(&c).await?;
    assert_eq!(
        count(&c, "SELECT count(*) FROM schema_migrations").await?,
        MIGRATIONS.len() as i64 // Reasoning: opening the 83-entry prior head applies 84 (breadth) and every later entry, so the history is the whole registry.
    );
    assert_eq!(
        c.query("SELECT name FROM schema_migrations WHERE version=84", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<String>(0)?,
        "indexer_breadth"
    );
    let row = c
        .query(
            "SELECT name,priority,revision FROM providers WHERE id=?",
            [native.clone()],
        )
        .await?
        .next()
        .await?
        .unwrap();
    assert_eq!(
        (
            row.get::<String>(0)?,
            row.get::<i64>(1)?,
            row.get::<i64>(2)?
        ),
        ("Native".to_string(), 2, 3)
    );
    assert_eq!(count(&c, &format!("SELECT count(*) FROM provider_scopes WHERE provider_id='{native}' AND categories='[5000]'")).await?, 1);
    assert_eq!(
        count(
            &c,
            &format!("SELECT minimum_seeders FROM provider_scopes WHERE provider_id='{feed}'")
        )
        .await?,
        7
    );
    assert_eq!(
        count(&c, "SELECT count(*) FROM tracker_scope_options").await?,
        0
    );
    let id = tracker(&c, "hdbits", &[("tv", 1), ("movies", 1)]).await?;
    assert_eq!(
        count(
            &c,
            &format!("SELECT count(*) FROM tracker_scope_options WHERE provider_id='{id}'")
        )
        .await?,
        2
    );
    // Reopening is a no-op.
    drop(c);
    drop(db);
    let reopened = Database::open_local(&path).await?;
    assert!(reopened.migration_backup().is_none());
    assert_eq!(
        count(
            &*reopened.connect().await?,
            "SELECT count(*) FROM schema_migrations"
        )
        .await?,
        MIGRATIONS.len() as i64 // Reasoning: opening the 83-entry prior head applies 84 (breadth) and every later entry, so the history is the whole registry.
    );
    Ok(())
}

#[tokio::test]
async fn published_pr32_histories_upgrade_preserving_trackers_receipts_and_replay()
-> Result<(), Error> {
    use crate::{
        api::MediaDomain,
        commands::{CommandPriority, rss::RssTargetInput, search::admit_wanted},
        providers,
    };
    use std::sync::Arc;
    use uuid::Uuid;
    // These are the exact tracker/receipt SQL bytes published by both PR #32 histories.
    assert_eq!(
        checksum(MIGRATIONS[83].1),
        "50673b8113cf6102a7356a346095d7ef9b15e045ccc7b0c76ca5d571dffcdc99"
    );
    assert_eq!(
        checksum(MIGRATIONS[84].1),
        "491bd8399c1ecc1fc4c403e3c4196ac35166fc3551f1ccb96a513d22a863f8f6"
    );
    for (history, prefix, has_receipts) in [
        (INDEXER_EARLY_MIGRATIONS, 79, false),
        (INDEXER_EARLY_MIGRATIONS, 80, true),
        (INDEXER_MAIN_MIGRATIONS, 82, false),
        (INDEXER_MAIN_MIGRATIONS, 83, true),
    ] {
        let scratch = Scratch::new();
        let path = scratch.0.join("db");
        let raw = libsql::Builder::new_local(&path).build().await?;
        let c = raw.connect()?;
        c.execute("PRAGMA foreign_keys=OFF", ()).await?;
        c.execute(HISTORY_SQL, ()).await?;
        for (i, (name, sql)) in history.iter().take(prefix).enumerate() {
            c.execute_batch(sql).await?;
            c.execute(
                "INSERT INTO schema_migrations(version,name,checksum,sql)VALUES(?,?,?,?)",
                params![i as i64 + 1, *name, checksum(sql), *sql],
            )
            .await?;
        }
        c.execute("PRAGMA foreign_keys=ON", ()).await?;
        let tracker_id = tracker(&c, "nyaa", &[("tv", 1), ("movies", 1)]).await?;
        c.execute_batch("INSERT INTO series(id,title,path) VALUES(1,'Retained TV','/owned/tv');
            INSERT INTO seasons(series_id,number) VALUES(1,1);
            INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Retained episode');
            INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(1,101,'Retained movie');
            INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/owned/movie');").await?;
        let request = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        let command = [Uuid::new_v4(), Uuid::new_v4()];
        if has_receipts {
            for (i, media) in ["tv", "movies", "tv"].iter().enumerate() {
                let admitted = i64::from(i < 2);
                c.execute("INSERT INTO wanted_search_receipts(request_id,media_type,digest,matched,skipped_active,admitted,created_at,expires_at) VALUES(?,?,zeroblob(32),?,0,?,1000,9007199254740991)",params![request[i].to_string(), *media, admitted, admitted]).await?;
                if i < 2 {
                    c.execute("INSERT INTO wanted_search_receipt_targets(request_id,target_id,command_id)VALUES(?,1,?)",params![request[i].to_string(),command[i].to_string()]).await?;
                }
            }
        }
        let before = rows(&c, "schema_migrations").await?;
        let providers_before = rows(&c, "providers").await?;
        let mut scopes_before = rows(&c, "provider_scopes").await?;
        crate::db::upgrade_defaults::provider_scopes(&mut scopes_before);
        drop(c);
        drop(raw);
        for reopen in 0..2 {
            let db = Arc::new(Database::open_local(&path).await?);
            assert_eq!(db.migration_backup().is_some(), reopen == 0);
            let c = db.connect().await?;
            assert_eq!(migration_history(&c).await?, (history.len(), history));
            assert_eq!(
                &rows(&c, "schema_migrations").await?[..prefix],
                before.as_slice()
            );
            assert_eq!(rows(&c, "providers").await?, providers_before);
            assert_eq!(rows(&c, "provider_scopes").await?, scopes_before);
            assert_eq!(
                count(
                    &c,
                    "SELECT count(*) FROM tracker_scope_options WHERE implementation='nyaa'"
                )
                .await?,
                2
            );
            assert_eq!(count(&c, "SELECT count(*) FROM episodes WHERE id=1 AND title='Retained episode' AND native_last_search_at IS NULL").await?, 1);
            assert_eq!(count(&c, "SELECT count(*) FROM movies WHERE id=1 AND metadata_id=1 AND native_last_search_at IS NULL").await?, 1);
            if has_receipts {
                let (_router, client) = providers::router_with_refresh(db.clone(), None);
                for (i, media) in [MediaDomain::Tv, MediaDomain::Movies, MediaDomain::Tv]
                    .iter()
                    .enumerate()
                {
                    let source = RssTargetInput {
                        media_type: *media,
                        indexer_id: Uuid::parse_str(&tracker_id)?,
                        indexer_revision: 1,
                        client_selection: Some(providers::ClientSelection::Default {}),
                        client_id: None,
                        client_revision: None,
                    };
                    let replay = admit_wanted(
                        &db,
                        &client,
                        request[i],
                        [0; 32],
                        source,
                        CommandPriority::Normal,
                        true,
                        async |_, _| panic!("a retained receipt must not recapture targets"),
                    )
                    .await
                    .unwrap();
                    assert!(replay.replayed);
                    assert_eq!(replay.matched, Some(u32::from(i < 2)));
                    assert_eq!(replay.children.len(), usize::from(i < 2));
                    if i < 2 {
                        assert_eq!(replay.children[0].command_id, command[i]);
                        assert_eq!(
                            replay.children[0].target,
                            if i == 0 {
                                MediaTarget::Episode(1)
                            } else {
                                MediaTarget::Movie(1)
                            }
                        );
                    }
                    let changed = admit_wanted(
                        &db,
                        &client,
                        request[i],
                        [1; 32],
                        source,
                        CommandPriority::Normal,
                        true,
                        async |_, _| panic!("changed receipt must conflict before recapture"),
                    )
                    .await;
                    assert!(changed.is_err());
                }
            }
            integrity(&c).await?;
        }
        // Exact-history recognition must never accept a similar but edited PR ledger.
        let raw = libsql::Builder::new_local(&path).build().await?;
        let c = raw.connect()?;
        c.execute(
            "UPDATE schema_migrations SET sql=sql||' ' WHERE version=?",
            [prefix as i64],
        )
        .await?;
        drop(c);
        drop(raw);
        assert!(
            Database::open_local(&path)
                .await
                .err()
                .unwrap()
                .to_string()
                .contains("migration history mismatch")
        );
    }
    Ok(())
}

#[tokio::test]
async fn early_pr32_79_and_80_histories_convert_to_canonical_ledger_preserving_state_and_races()
-> Result<(), Error> {
    use super::convert::{convert_premerge_pr32, convert_premerge_pr32_with_hook};
    use crate::{
        api::MediaDomain,
        commands::{CommandPriority, rss::RssTargetInput, search::admit_wanted},
        providers,
    };
    use std::sync::Arc;
    use uuid::Uuid;

    let file_digest = |path: &std::path::Path| -> Result<String, Error> {
        Ok(hex(ring::digest::digest(
            &ring::digest::SHA256,
            &std::fs::read(path)?,
        )
        .as_ref()))
    };
    let assert_clean = |scratch: &Scratch, keep: &[&str]| {
        let mut names: Vec<_> = std::fs::read_dir(&scratch.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        let mut expected: Vec<_> = keep.iter().map(|s| (*s).to_owned()).collect();
        expected.sort();
        assert_eq!(names, expected, "no work dir or partial file may remain");
    };

    for (prefix, has_receipts) in [(79usize, false), (80usize, true)] {
        let scratch = Scratch::new();
        let source = scratch.0.join("old.db");
        let dest = scratch.0.join("new.db");
        let raw = libsql::Builder::new_local(&source).build().await?;
        let c = raw.connect()?;
        c.execute("PRAGMA foreign_keys=OFF", ()).await?;
        c.execute(HISTORY_SQL, ()).await?;
        for (i, (name, sql)) in INDEXER_EARLY_MIGRATIONS.iter().take(prefix).enumerate() {
            c.execute_batch(sql).await?;
            c.execute(
                "INSERT INTO schema_migrations(version,name,checksum,sql)VALUES(?,?,?,?)",
                params![i as i64 + 1, *name, checksum(sql), *sql],
            )
            .await?;
        }
        c.execute("PRAGMA foreign_keys=ON", ()).await?;
        let tracker_id = tracker(&c, "nyaa", &[("tv", 1), ("movies", 1)]).await?;
        let native_id = Uuid::new_v4().to_string();
        c.execute(
            "INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)
             VALUES(?,'torznab','Native',1,2,1,1,'http://127.0.0.1:9/native')",
            [native_id.clone()],
        )
        .await?;
        c.execute(
            "INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search)
             VALUES(?,'torznab','tv','[5000]','[]',0)",
            [native_id.clone()],
        )
        .await?;
        c.execute_batch(
            "INSERT INTO series(id,title,path) VALUES(1,'Converted TV','/owned/tv');
             INSERT INTO seasons(series_id,number) VALUES(1,1);
             INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Converted Ep');
             INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(1,101,'Converted Movie');
             INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/owned/movie');
             INSERT INTO root_folders(id,media_type,path) VALUES(1,'movies','/owned/movies');
             INSERT INTO quality_profiles(id,media_type,name) VALUES(1,'movies','HD');
             INSERT INTO tags(id,media_type,label) VALUES(1,'tv','anime');
             INSERT INTO movie_collections(id,tmdb_id,title,metadata_revision) VALUES(1,900,'Saga',2);
             INSERT INTO movie_collection_members(collection_id,metadata_id,origin,metadata_revision) VALUES(1,1,'graph',2);
             INSERT INTO movie_collection_settings(collection_id,monitored,root_folder_id,quality_profile_id,minimum_availability,search_on_add,local_edit,snapshot_owned)
               VALUES(1,1,1,1,'released',1,1,0);
             INSERT INTO movie_collection_intents(tmdb_id,local_edit,removed,removal_reason) VALUES(901,1,1,'user');
             INSERT INTO notifications(id,name,implementation,settings_json,created_at,updated_at)
               VALUES('00000000-0000-4000-8000-0000000000a1','Hook','webhook','{}',10,10);
             INSERT INTO notification_scopes(notification_id,media_type,on_add)
               VALUES('00000000-0000-4000-8000-0000000000a1','movies',1);
             INSERT INTO notification_events(sequence,kind,scope,subject_id,payload_json,created_at)
               VALUES(1,'add','movies',1,'{}',10);
             INSERT INTO notification_deliveries(id,event_sequence,notification_id,media_type,state,attempts,next_attempt_at,lease_until,sent_parts,created_at)
               VALUES(1,1,'00000000-0000-4000-8000-0000000000a1','movies','pending',1,20,0,'[\"part1\"]',10);",
        )
        .await?;
        assert_eq!(
            c.execute(
                "UPDATE health_checks SET generation=1, observed_generation=1, observed_epoch='00000000-0000-4000-8000-0000000000e1', checked_at=555, severity=0 WHERE scope='tv' AND check_key='completed_download_handling'",
                (),
            )
            .await?,
            1
        );
        c.execute(
            "INSERT INTO provider_scope_tags(provider_id,media_type,tag_id) VALUES(?,'tv',1)",
            [tracker_id.clone()],
        )
        .await?;
        c.execute(
            "INSERT INTO indexer_status(provider_id,media_type,config_revision,failure_count,initial_failure_at,last_failure_at,disabled_until,next_health_at)
             VALUES(?,'tv',1,2,1000,1060,1360,1360)",
            [tracker_id.clone()],
        )
        .await?;
        c.execute(
            "INSERT INTO provider_status(provider_id,escalation_level,status_version,last_observed_config_revision,initial_failure,most_recent_failure,disabled_until)
             VALUES(?,1,1,1,'2026-01-01T00:00:00Z','2026-01-01T00:00:00Z','2026-01-01T00:05:00Z')",
            [native_id],
        )
        .await?;
        // Receipts: [0] active TV target 1, [1] active Movie target 1 (equal numeric ID),
        // [2] active empty receipt, [3] already-expired receipt (expires_at < now).
        let request = [
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        ];
        let command = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        if has_receipts {
            for (i, (media, expires_at)) in [
                ("tv", 9_007_199_254_740_991_i64),
                ("movies", 9_007_199_254_740_991_i64),
                ("tv", 9_007_199_254_740_991_i64),
                ("tv", 200_i64),
            ]
            .iter()
            .enumerate()
            {
                let admitted = i64::from(i != 2);
                let created_at = if i == 3 { 100_i64 } else { 1000_i64 };
                c.execute(
                    "INSERT INTO wanted_search_receipts(request_id,media_type,digest,matched,skipped_active,admitted,created_at,expires_at)
                     VALUES(?,?,zeroblob(32),?,0,?,?,?)",
                    params![
                        request[i].to_string(),
                        *media,
                        admitted,
                        admitted,
                        created_at,
                        *expires_at
                    ],
                )
                .await?;
                if admitted == 1 {
                    let cmd_idx = if i == 3 { 2 } else { i };
                    c.execute(
                        "INSERT INTO wanted_search_receipt_targets(request_id,target_id,command_id) VALUES(?,1,?)",
                        params![request[i].to_string(), command[cmd_idx].to_string()],
                    )
                    .await?;
                }
            }
        }
        drop(c);
        drop(raw);
        let source_before = file_digest(&source)?;

        // Destination publication race: destination appears after preflight and conversion succeed.
        let raced = scratch.0.join("raced.db");
        let raced_hook = raced.clone();
        let race_err = convert_premerge_pr32_with_hook(&source, &raced, move || {
            std::fs::write(&raced_hook, b"raced-destination").unwrap();
        })
        .await
        .expect_err("publication race must fail without replacing destination");
        assert!(!race_err.to_string().is_empty());
        // Distinguish a converter failure before publication from a lost race.
        assert!(
            raced.exists(),
            "publication hook was never reached: {race_err}"
        );
        assert_eq!(std::fs::read(&raced)?, b"raced-destination");
        assert_eq!(file_digest(&source)?, source_before);
        assert_clean(&scratch, &["old.db", "raced.db"]);
        std::fs::remove_file(&raced)?;

        // Successful conversion builds a canonical MIGRATIONS database and leaves source untouched.
        let report = convert_premerge_pr32(&source, &dest).await?;
        assert_eq!(report.source_version, prefix);
        assert_eq!(report.destination_version, MIGRATIONS.len());
        assert_eq!(report.collection_settings, 1);
        assert_eq!(report.collections_unmonitored, 0);
        assert_eq!(report.pending_deliveries, 1);
        assert_eq!(file_digest(&source)?, source_before);
        assert_clean(&scratch, &["old.db", "new.db"]);

        // Reopen twice under the normal runner: canonical ledger, zero migration backups needed.
        for _ in 0..2 {
            let db = Arc::new(Database::open_local(&dest).await?);
            assert!(db.migration_backup().is_none());
            let c = db.connect().await?;
            assert_eq!(migration_history(&c).await?, (MIGRATIONS.len(), MIGRATIONS));
            integrity(&c).await?;
            // Schema and ledger match a fresh install byte for byte.
            let fresh_path = scratch.0.join("fresh.db");
            let fresh = Database::open_local(&fresh_path).await?;
            let fc = fresh.connect().await?;
            let schema_q = "SELECT group_concat(type||name||sql,char(10)) FROM (SELECT type,name,sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY type,name)";
            let ledger_q = "SELECT group_concat(version||name||checksum||sql,char(10)) FROM (SELECT * FROM schema_migrations ORDER BY version)";
            assert_eq!(
                c.query(schema_q, ())
                    .await?
                    .next()
                    .await?
                    .unwrap()
                    .get::<String>(0)?,
                fc.query(schema_q, ())
                    .await?
                    .next()
                    .await?
                    .unwrap()
                    .get::<String>(0)?
            );
            assert_eq!(
                c.query(ledger_q, ())
                    .await?
                    .next()
                    .await?
                    .unwrap()
                    .get::<String>(0)?,
                fc.query(ledger_q, ())
                    .await?
                    .next()
                    .await?
                    .unwrap()
                    .get::<String>(0)?
            );
            drop((fc, fresh));
            std::fs::remove_file(&fresh_path)?;

            // Preserved tracker, tags, backoff, collection authority, notifications, and health.
            assert_eq!(
                count(
                    &c,
                    "SELECT count(*) FROM tracker_scope_options WHERE implementation='nyaa'"
                )
                .await?,
                2
            );
            assert_eq!(
                count(
                    &c,
                    "SELECT count(*) FROM provider_scope_tags WHERE media_type='tv' AND tag_id=1"
                )
                .await?,
                1
            );
            assert_eq!(
                count(
                    &c,
                    "SELECT count(*) FROM indexer_status WHERE media_type='tv' AND failure_count=2 AND disabled_until=1360"
                )
                .await?,
                1
            );
            assert_eq!(
                count(
                    &c,
                    "SELECT count(*) FROM provider_status WHERE escalation_level=1"
                )
                .await?,
                1
            );
            // The old graph has membership and revision evidence but no release status.
            assert_eq!(count(&c, "SELECT count(*) FROM movie_collection_members WHERE collection_id=1 AND metadata_id=1 AND origin='graph' AND metadata_revision=2 AND release_status IS NULL").await?, 1);
            assert_eq!(count(&c, "SELECT count(*) FROM movie_collection_settings WHERE collection_id=1 AND monitored=1 AND search_on_add=1 AND local_edit=1").await?, 1);
            assert_eq!(
                count(
                    &c,
                    "SELECT count(*) FROM movie_collection_intents WHERE tmdb_id=901 AND removed=1"
                )
                .await?,
                1
            );
            // 0129 must not treat the historical retry as evidence of an outage.
            assert_eq!(count(&c, "SELECT count(*) FROM notification_deliveries WHERE id=1 AND media_type='movies' AND state='pending' AND attempts=1 AND sent_parts='[\"part1\"]' AND outage_revision IS NULL").await?, 1);
            assert_eq!(count(&c, "SELECT count(*) FROM health_checks WHERE scope='tv' AND check_key='completed_download_handling' AND checked_at=555").await?, 1);
            assert_eq!(
                count(
                    &c,
                    "SELECT count(*) FROM health_checks WHERE check_key='root_folder'"
                )
                .await?,
                2
            );
            assert_eq!(
                count(&c, "SELECT count(*) FROM backup_settings WHERE id=1").await?,
                1
            );
            assert_eq!(count(&c, "SELECT count(*) FROM backup_commands").await?, 0);
            assert_eq!(
                count(
                    &c,
                    "SELECT count(*) FROM episodes WHERE id=1 AND native_last_search_at IS NULL"
                )
                .await?,
                1
            );
            assert_eq!(
                count(
                    &c,
                    "SELECT count(*) FROM movies WHERE id=1 AND native_last_search_at IS NULL"
                )
                .await?,
                1
            );
            assert_eq!(
                count(
                    &c,
                    "SELECT count(*) FROM search_commands WHERE dispatch_completed_at IS NOT NULL"
                )
                .await?,
                0
            );
        }

        // Verify receipt replay, changed-body refusal, and expired-receipt replacement on version 80.
        if has_receipts {
            let db = Arc::new(Database::open_local(&dest).await?);
            let key = Arc::new(
                providers::CredentialKey::from_hex(
                    "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                )
                .unwrap(),
            );
            let (_router, client) = providers::router_with_refresh(db.clone(), Some(key));
            for (i, media) in [MediaDomain::Tv, MediaDomain::Movies, MediaDomain::Tv]
                .iter()
                .enumerate()
            {
                let source_in = RssTargetInput {
                    media_type: *media,
                    indexer_id: Uuid::parse_str(&tracker_id)?,
                    indexer_revision: 1,
                    client_selection: Some(providers::ClientSelection::Default {}),
                    client_id: None,
                    client_revision: None,
                };
                let replay = admit_wanted(
                    &db,
                    &client,
                    request[i],
                    [0; 32],
                    source_in,
                    CommandPriority::Normal,
                    true,
                    async |_, _| {
                        panic!("unexpired receipt must replay without recapturing targets")
                    },
                )
                .await
                .unwrap();
                assert!(replay.replayed);
                assert_eq!(replay.matched, Some(u32::from(i < 2)));
                assert_eq!(replay.children.len(), usize::from(i < 2));
                if i < 2 {
                    assert_eq!(replay.children[0].command_id, command[i]);
                    assert_eq!(
                        replay.children[0].target,
                        if i == 0 {
                            MediaTarget::Episode(1)
                        } else {
                            MediaTarget::Movie(1)
                        }
                    );
                }
                let changed = admit_wanted(
                    &db,
                    &client,
                    request[i],
                    [1; 32],
                    source_in,
                    CommandPriority::Normal,
                    true,
                    async |_, _| panic!("changed receipt digest must conflict"),
                )
                .await;
                assert!(changed.is_err());
            }
            // The expired receipt survived conversion without error and is swept & re-admitted on reuse.
            let c = db.connect().await?;
            assert_eq!(
                count(
                    &c,
                    &format!(
                        "SELECT count(*) FROM wanted_search_receipts WHERE deferred=0 AND request_id='{}'",
                        request[3]
                    )
                )
                .await?,
                1,
                "legacy receipts survive with zero deferrals because the old batch was all-or-nothing"
            );
            drop(c);
            let source_in = RssTargetInput {
                media_type: MediaDomain::Tv,
                indexer_id: Uuid::parse_str(&tracker_id)?,
                indexer_revision: 1,
                client_selection: Some(providers::ClientSelection::Default {}),
                client_id: None,
                client_revision: None,
            };
            let fresh_admit = admit_wanted(
                &db,
                &client,
                request[3],
                [2; 32],
                source_in,
                CommandPriority::Normal,
                true,
                async |_, _| Ok(vec![1]),
            )
            .await
            .unwrap();
            assert!(!fresh_admit.replayed, "expired receipt must not replay");
            assert_eq!(fresh_admit.matched, Some(1));
            assert_eq!(fresh_admit.children.len(), 1);
            assert_eq!(fresh_admit.children[0].target, MediaTarget::Episode(1));
            assert_ne!(fresh_admit.children[0].command_id, command[2]);
        }

        // Tampering with the 79/80 ledger is refused without touching source or writing output.
        let tampered = scratch.0.join("tampered.db");
        std::fs::copy(&source, &tampered)?;
        let raw = libsql::Builder::new_local(&tampered).build().await?;
        raw.connect()?
            .execute(
                "UPDATE schema_migrations SET sql=sql||' ' WHERE version=?",
                [prefix as i64],
            )
            .await?;
        drop(raw);
        let tampered_before = file_digest(&tampered)?;
        let err = convert_premerge_pr32(&tampered, &scratch.0.join("tampered-out.db"))
            .await
            .expect_err("tampered 79/80 ledger must be refused");
        assert!(
            err.to_string()
                .contains(&format!("pinned 79-80 PR #32 ledger at version {prefix}")),
            "{err}"
        );
        assert_eq!(file_digest(&tampered)?, tampered_before);
        assert!(!scratch.0.join("tampered-out.db").exists());
    }
    Ok(())
}
