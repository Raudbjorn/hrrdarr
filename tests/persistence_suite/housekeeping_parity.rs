//! Regression tests for #901 expanded daily housekeeping cleaners across TV and Movie domains:
//! unused tags, orphaned history/blocklist/pending/alt-titles/translations/collections/credits/
//! sidecars, CF-profile consistency, unreferenced & corrupt artwork covers, idempotent clean-title
//! recomputation, expired auth/OIDC records, and extended command/event/log retention.
use hrrdarr::{
    artwork::{ArtworkOwner, CACHE_DIRECTORY_SUFFIX, CoverType, record_sources},
    commands::housekeeping::{Policy, run_housekeeping},
    db::{Database, Error},
    logging::{DiskStream, DiskTier, RotatingDir, RotationConfig},
};
use libsql::params;
use std::{
    fs,
    io::Cursor,
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

struct Sandbox(PathBuf);
impl Sandbox {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("hrrdarr-{prefix}-{}", Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir)
    }
    fn db_path(&self) -> PathBuf {
        self.0.join("hrrdarr.db")
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn scalar_i64(db: &Database, sql: &str) -> i64 {
    db.connect()
        .await
        .unwrap()
        .query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}

async fn scalar_opt_text(db: &Database, sql: &str) -> Option<String> {
    db.connect()
        .await
        .unwrap()
        .query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}

fn sha256_hex(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn valid_png_bytes() -> Vec<u8> {
    let img = image::ImageBuffer::<image::Rgb<u8>, _>::from_pixel(1, 1, image::Rgb([12, 34, 56]));
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn write_private_file(path: &Path, bytes: &[u8]) {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    std::io::Write::write_all(&mut file, bytes).unwrap();
}

async fn seed_core_library_and_orphans(db: &Database, now: i64) -> Result<(), Error> {
    let c = db.connect().await?;
    let old = now - 30 * 86_400;
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,year,path,monitored,clean_title)
         VALUES(1,5001,'Caf\u{00e9}: The Show',2024,'/tv/cafe',1,'stale_series');
         INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);
         INSERT INTO episodes(id,series_id,season,number,title,monitored)
         VALUES(10,1,1,1,'Pilot',1);
         INSERT INTO movie_metadata(id,tmdb_id,title,year,clean_title)
         VALUES(1,6001,'Pok\u{00e9}mon: 2000',2000,'stale_movie');
         INSERT INTO movies(id,metadata_id,path,monitored) VALUES(1,1,'/movies/pokemon',1);
         INSERT INTO movie_collections(id,tmdb_id,title,monitored,search_on_add,clean_title)
         VALUES(1,7001,'Pok\u{00e9}mon Collection',1,0,'stale_col');
         INSERT INTO movie_collection_settings(collection_id) VALUES(1);
         INSERT INTO movie_collection_members(collection_id,metadata_id) VALUES(1,1);
         INSERT INTO tags(id,media_type,label) VALUES
           (1,'tv','tv-used-series'),
           (2,'tv','tv-used-rp'),
           (3,'tv','tv-unused'),
           (4,'movies','mov-used-movie'),
           (5,'movies','mov-used-col'),
           (6,'movies','mov-unused');
         INSERT INTO series_tags(series_id,tag_id) VALUES(1,1);
         INSERT INTO release_profiles(id,media_type,name,enabled,required_json,ignored_json,air_date_restriction,air_date_grace_period_days,allow_season_pack_without_all_episodes_aired)
         VALUES(1,'tv','RP',1,'[\"1080p\"]','[]',0,0,0);
         INSERT INTO release_profile_tags(profile_id,media_type,tag_id,kind) VALUES(1,'tv',2,'include');
         INSERT INTO movie_tags(movie_id,tag_id) VALUES(1,4);
         INSERT INTO movie_collection_tags(collection_id,tag_id) VALUES(1,5);
         INSERT INTO snapshot_series_translations(id,series_id,language_id,title,clean_title,overview) VALUES
           (1,1,2,'Caf\u{00e9} FR','wrong_fr','Bonjour'),
           (2,1,3,'   ',NULL,'   ');
         INSERT INTO series_scene_aliases(id,series_id,alias,normalized_alias,source)
         VALUES(1,1,'Caf\u{00e9} Show','wrong_norm','snapshot');
         INSERT INTO movie_translations(id,metadata_id,language_id,title,clean_title,overview) VALUES
           (1,1,2,'Pok\u{00e9}mon FR','wrong_mfr','Desc'),
           (2,1,3,'',NULL,'');
         INSERT INTO movie_alternative_titles(metadata_id,title,clean_title)
         VALUES(1,'Pok\u{00e9}mon Alt','wrong_alt');
         INSERT INTO movie_credits(id,metadata_id,credit_tmdb_id,person_tmdb_id,person_name,credit_order,credit_type)
         VALUES(1,1,'cred-valid',9001,'Actor One',0,'cast');",
    )
    .await?;

    // Valid vs orphaned blocklist entries (including an intentionally empty TV episode set).
    let fp = "a".repeat(64);
    let fd = "b".repeat(64);
    c.execute_batch(&format!(
        "INSERT INTO snapshot_imports(application,fingerprint,schema_version) VALUES
           ('sonarr','{fp}',241),
           ('radarr','{fp}',243);
         INSERT INTO snapshot_blocklist(application,fingerprint,source_id,facts_digest) VALUES
           ('sonarr','{fp}',1,'{fd}'),
           ('sonarr','{fp}',2,'{fd}'),
           ('radarr','{fp}',1,'{fd}'),
           ('radarr','{fp}',2,'{fd}');
         INSERT INTO blocklist_entries(application,fingerprint,source_id,media_type,series_id,movie_id,occurred_at,source_title)
         VALUES
           ('sonarr','{fp}',1,'tv',1,NULL,'2025-01-01 00:00:00','Valid Empty Episode Set TV'),
           ('radarr','{fp}',1,'movies',NULL,1,'2025-01-01 00:00:00','Valid Movie Blocklist');
         INSERT INTO history_actions(media_type,episode_id,movie_id,title,candidate_id,download_id,release_title,reason)
         VALUES
           ('episode',10,NULL,'Valid Ep','cand-1','dl-1','Rel1','failed'),
           ('episode',99999,NULL,'Orphan Ep','cand-2','dl-2','Rel2','failed'),
           ('movie',NULL,1,'Valid Mov','cand-3','dl-3','Rel3','failed'),
           ('movie',NULL,99999,'Orphan Mov','cand-4','dl-4','Rel4','failed');
         INSERT INTO download_history(media_type,event_type,series_id,movie_id,download_id,source_title,occurred_at)
         VALUES
           ('tv',1,1,NULL,'dl-v1','Valid TV DL','2025-01-01 00:00:00'),
           ('movies',1,NULL,1,'dl-v2','Valid Mov DL','2025-01-01 00:00:00');
         INSERT INTO pending_releases(media_type,series_id,movie_id,title,added,reason,release_json)
         VALUES
           ('tv',1,NULL,'Valid TV Pending','2025-01-01 00:00:00',1,'{{}}'),
           ('movies',NULL,1,'Valid Mov Pending','2025-01-01 00:00:00',1,'{{}}');
         INSERT INTO subtitle_files(media_type,series_id,movie_id,relative_path,extension)
         VALUES
           ('tv',1,NULL,'s01e01.en.srt','.srt'),
           ('movies',NULL,1,'movie.en.srt','.srt');
         INSERT INTO other_extra_files(media_type,series_id,movie_id,relative_path,extension)
         VALUES
           ('tv',1,NULL,'featurette.mkv','.mkv'),
           ('movies',NULL,1,'trailer.mkv','.mkv');
         INSERT INTO imported_metadata_files(media_type,series_id,movie_id,consumer,file_type,relative_path,extension)
         VALUES
           ('tv',1,NULL,'KodiMetadata',1,'tvshow.nfo','.nfo'),
           ('movies',NULL,1,'KodiMetadata',1,'movie.nfo','.nfo');"
    ))
    .await?;

    // Inject FK-off orphaned rows (simulating legacy/imported orphans) to prove housekeeping removes them.
    c.execute_batch(&format!(
        "PRAGMA foreign_keys=OFF;
         INSERT INTO blocklist_entries(application,fingerprint,source_id,media_type,series_id,movie_id,occurred_at,source_title)
         VALUES
           ('sonarr','{fp}',2,'tv',99999,NULL,'2025-01-01 00:00:00','Orphan TV Blocklist'),
           ('radarr','{fp}',2,'movies',NULL,99999,'2025-01-01 00:00:00','Orphan Movie Blocklist');
         INSERT INTO download_history(media_type,event_type,series_id,movie_id,download_id,source_title,occurred_at)
         VALUES
           ('tv',1,99999,NULL,'dl-o1','Orphan TV DL','2025-01-01 00:00:00'),
           ('movies',1,NULL,99999,'dl-o2','Orphan Mov DL','2025-01-01 00:00:00');
         INSERT INTO pending_releases(media_type,series_id,movie_id,title,added,reason,release_json)
         VALUES
           ('tv',99999,NULL,'Orphan TV Pending','2025-01-01 00:00:00',1,'{{}}'),
           ('movies',NULL,99999,'Orphan Mov Pending','2025-01-01 00:00:00',1,'{{}}');
         INSERT INTO subtitle_files(media_type,series_id,movie_id,relative_path,extension)
         VALUES
           ('tv',99999,NULL,'orphan.srt','.srt'),
           ('movies',NULL,99999,'orphan-m.srt','.srt');
         INSERT INTO other_extra_files(media_type,series_id,movie_id,relative_path,extension)
         VALUES
           ('tv',99999,NULL,'orphan-ex.mkv','.mkv'),
           ('movies',NULL,99999,'orphan-mex.mkv','.mkv');
         INSERT INTO imported_metadata_files(media_type,series_id,movie_id,consumer,file_type,relative_path,extension)
         VALUES
           ('tv',99999,NULL,'KodiMetadata',1,'orphan.nfo','.nfo'),
           ('movies',NULL,99999,'KodiMetadata',1,'orphan-m.nfo','.nfo');
         INSERT INTO movie_alternative_titles(metadata_id,title,clean_title) VALUES(99999,'Orphan Alt','orphanalt');
         INSERT INTO movie_credits(id,metadata_id,credit_tmdb_id,person_tmdb_id,person_name,credit_order,credit_type)
         VALUES(2,99999,'cred-orphan',9002,'Ghost Actor',0,'cast');
         INSERT INTO movie_collection_members(collection_id,metadata_id) VALUES(1,99999);
         PRAGMA foreign_keys=ON;"
    ))
    .await?;

    // CF-profile consistency: 1 nonzero score (kept), 1 zero score (cleaned), 1 empty non-cutoff group (cleaned).
    c.execute_batch(
        "INSERT INTO quality_profiles(id,media_type,name) VALUES
           (10,'tv','TV Profile'),
           (11,'movies','Movie Profile');
         INSERT INTO quality_profile_groups(id,profile_id,name,position,allowed) VALUES
           (100,10,'NonEmptyGroup',0,1),
           (101,10,'EmptyOrphanGroup',1,1),
           (102,11,'EmptyMovieGroup',0,1);
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,group_id,position,allowed)
         VALUES(10,'tv',4,100,0,1);
         INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specifications_json) VALUES
           (20,'tv','TV-Keep',0,'[{\"type\":\"release_title\",\"name\":\"r\",\"negate\":false,\"required\":true,\"pattern\":\"x265\"}]'),
           (21,'tv','TV-Zero',0,'[{\"type\":\"release_title\",\"name\":\"r\",\"negate\":false,\"required\":true,\"pattern\":\"cam\"}]'),
           (22,'movies','Mov-Zero',0,'[{\"type\":\"release_title\",\"name\":\"r\",\"negate\":false,\"required\":true,\"pattern\":\"cam\"}]');
         INSERT INTO quality_profile_format_scores(profile_id,format_id,media_type,score) VALUES
           (10,20,'tv',50),
           (10,21,'tv',0),
           (11,22,'movies',0);",
    )
    .await?;

    // Aged terminal rss_candidates (rejected) vs fresh one.
    let idx_id = Uuid::new_v4().to_string();
    let rss_cmd_id = Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)
         VALUES(?1,'torznab','HK Indexer',1,10,1,1,'http://127.0.0.1:9/rss')",
        [idx_id.clone()],
    )
    .await?;
    c.execute(
        "INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search)
         VALUES(?1,'torznab','tv','[5030]','[]',0)",
        [idx_id.clone()],
    )
    .await?;
    c.execute(
        "INSERT INTO rss_commands(id,name,media_type,priority,status,attempts,next_attempt_at,created_at,indexer_id,indexer_revision,selection_kind)
         VALUES(?1,'rss_sync','tv',0,'queued',0,?2,?2,?3,1,'default')",
        params![rss_cmd_id.clone(), old, idx_id.clone()],
    )
    .await?;
    c.execute(
        "INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,selection_kind,fingerprint,title,series_id,status,decision_reasons_json,created_at,updated_at)
         VALUES(?1,?2,'tv',?3,1,'default',?4,'Aged Rejected',1,'rejected','[\"low_score\"]',?5,?5)",
        params![
            Uuid::new_v4().to_string(),
            rss_cmd_id.clone(),
            idx_id.clone(),
            "c".repeat(64),
            old
        ],
    )
    .await?;
    c.execute(
        "INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,selection_kind,fingerprint,title,series_id,status,decision_reasons_json,created_at,updated_at)
         VALUES(?1,?2,'tv',?3,1,'default',?4,'Fresh Rejected',1,'rejected','[\"low_score\"]',?5,?5)",
        params![
            Uuid::new_v4().to_string(),
            rss_cmd_id,
            idx_id,
            "d".repeat(64),
            now - 60
        ],
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn housekeeping_cleans_unused_tags_orphans_cf_profiles_and_recomputes_clean_titles()
-> Result<(), Error> {
    let sandbox = Sandbox::new("hk-cleaners");
    let db = Database::open_local(sandbox.db_path()).await?;
    let now = 1_760_000_000i64;
    seed_core_library_and_orphans(&db, now).await?;

    let policy = Policy {
        retention_seconds: 14 * 86_400,
        min_keep: 1,
        batch_rows: 100,
        max_batches: 20,
        budget: Duration::from_secs(10),
    };
    let report = run_housekeeping(&db, &policy, now).await?;
    assert!(report.deleted() > 0, "expected cleaners to process rows");
    assert!(!report.more_pending);

    // Unused tags removed; referenced tags preserved; retired_tag_ids updated.
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM tags WHERE media_type='tv'").await,
        2
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM tags WHERE media_type='movies'").await,
        2
    );
    assert_eq!(
        scalar_i64(
            &db,
            "SELECT high_water FROM retired_tag_ids WHERE singleton=1"
        )
        .await,
        6
    );

    // Orphaned history, blocklist (preserving intentionally empty TV episode set), pending, sidecars.
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM history_actions").await,
        2
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM download_history").await,
        2
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM blocklist_entries").await,
        2
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM pending_releases").await,
        2
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM rss_candidates").await,
        1
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM subtitle_files").await,
        2
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM other_extra_files").await,
        2
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM imported_metadata_files").await,
        2
    );

    // Metadata aux & CF-profile consistency.
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM snapshot_series_translations").await,
        1
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM movie_translations").await,
        1
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM movie_alternative_titles").await,
        1
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM movie_credits").await,
        1
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM movie_collection_members").await,
        1
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM quality_profile_format_scores").await,
        1
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM quality_profile_groups").await,
        1
    );

    // Clean-title recomputation across both domains.
    assert_eq!(
        scalar_opt_text(&db, "SELECT clean_title FROM series WHERE id=1")
            .await
            .as_deref(),
        Some("cafeshow")
    );
    assert_eq!(
        scalar_opt_text(
            &db,
            "SELECT clean_title FROM snapshot_series_translations WHERE id=1"
        )
        .await
        .as_deref(),
        Some("cafefr")
    );
    assert_eq!(
        scalar_opt_text(
            &db,
            "SELECT normalized_alias FROM series_scene_aliases WHERE id=1"
        )
        .await
        .as_deref(),
        Some("caf\u{00e9}show")
    );
    assert_eq!(
        scalar_opt_text(&db, "SELECT clean_title FROM movie_metadata WHERE id=1")
            .await
            .as_deref(),
        Some("pokemon2000")
    );
    assert_eq!(
        scalar_opt_text(&db, "SELECT clean_title FROM movie_collections WHERE id=1")
            .await
            .as_deref(),
        Some("pokemoncollection")
    );
    assert_eq!(
        scalar_opt_text(
            &db,
            "SELECT clean_title FROM movie_alternative_titles WHERE metadata_id=1"
        )
        .await
        .as_deref(),
        Some("pokemonalt")
    );
    assert_eq!(
        scalar_opt_text(&db, "SELECT clean_title FROM movie_translations WHERE id=1")
            .await
            .as_deref(),
        Some("pokemonfr")
    );

    // Second pass is strictly idempotent.
    let rerun = run_housekeeping(&db, &policy, now).await?;
    assert_eq!(
        rerun.deleted(),
        0,
        "second housekeeping pass should be a no-op"
    );
    Ok(())
}

#[tokio::test]
async fn housekeeping_audits_corrupt_and_unreferenced_artwork_and_prunes_auth_commands_and_logs()
-> Result<(), Error> {
    let sandbox = Sandbox::new("hk-art-auth-logs");
    let db_path = sandbox.db_path();
    let db = Database::open_local(&db_path).await?;
    let c = db.connect().await?;
    let now = 1_760_000_000i64;
    let old = now - 30 * 86_400;

    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,year,path,monitored) VALUES(1,501,'Show',2024,'/tv/show',1);
         INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,601,'Movie',2024);",
    )
    .await?;

    // Artwork: valid PNG, corrupt non-image bytes, missing file on disk, and unreferenced orphan source.
    record_sources(
        &c,
        ArtworkOwner::series(501).unwrap(),
        &[
            (
                CoverType::Poster,
                "https://artworks.thetvdb.com/banners/valid.png".into(),
            ),
            (
                CoverType::Fanart,
                "https://artworks.thetvdb.com/banners/corrupt.png".into(),
            ),
        ],
    )
    .await?;
    record_sources(
        &c,
        ArtworkOwner::movie(601).unwrap(),
        &[(
            CoverType::Poster,
            "https://image.tmdb.org/t/p/original/missing.png".into(),
        )],
    )
    .await?;
    c.execute(
        "INSERT INTO artwork_sources(domain,owner_id,cover_type,remote_url,observed_at)
         VALUES('movie',999999,'banner','https://image.tmdb.org/t/p/original/orphan.png',?1)",
        [old],
    )
    .await?;

    let mut cache_dir_os = db_path.as_os_str().to_os_string();
    cache_dir_os.push(CACHE_DIRECTORY_SUFFIX);
    let cache_dir = PathBuf::from(cache_dir_os);
    fs::DirBuilder::new().mode(0o700).create(&cache_dir)?;

    let valid_png = valid_png_bytes();
    let valid_sha = sha256_hex(&valid_png);
    let valid_file = "a".repeat(32);
    write_private_file(&cache_dir.join(&valid_file), &valid_png);

    let corrupt_bytes = b"not-a-valid-png-header-at-all";
    let corrupt_sha = sha256_hex(corrupt_bytes);
    let corrupt_file = "b".repeat(32);
    write_private_file(&cache_dir.join(&corrupt_file), corrupt_bytes);

    let missing_file = "c".repeat(32);
    let orphan_file = "d".repeat(32);
    write_private_file(&cache_dir.join(&orphan_file), &valid_png);

    for (domain, owner_id, cover, url, fname, sha, len) in [
        (
            "series",
            501i64,
            "poster",
            "https://artworks.thetvdb.com/banners/valid.png",
            &valid_file,
            &valid_sha,
            valid_png.len() as i64,
        ),
        (
            "series",
            501,
            "fanart",
            "https://artworks.thetvdb.com/banners/corrupt.png",
            &corrupt_file,
            &corrupt_sha,
            corrupt_bytes.len() as i64,
        ),
        (
            "movie",
            601,
            "poster",
            "https://image.tmdb.org/t/p/original/missing.png",
            &missing_file,
            &valid_sha,
            valid_png.len() as i64,
        ),
        (
            "movie",
            999999,
            "banner",
            "https://image.tmdb.org/t/p/original/orphan.png",
            &orphan_file,
            &valid_sha,
            valid_png.len() as i64,
        ),
    ] {
        c.execute(
            "INSERT INTO artwork_cache(domain,owner_id,cover_type,source_url,file_name,content_sha256,byte_length,mime,fetched_at,validated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,'image/png',?8,?8)",
            params![domain, owner_id, cover, url, fname.clone(), sha.clone(), len, now],
        )
        .await?;
    }

    // Auth / OIDC / reset records: expired vs active.
    c.execute_batch(&format!(
        "INSERT INTO administrator(singleton,username,password_hash) VALUES(1,'admin','$argon2id$v=19$m=16,t=2,p=1$abc$def');
         INSERT INTO administrator_sessions(token_digest,proof_digest,created_at,used_at) VALUES
           ('{t1}','{p1}',{fresh},{fresh}),
           ('{t2}','{p2}',{fresh},{idle_old}),
           ('{t3}','{p3}',{max_old},{fresh});
         INSERT INTO administrator_reset(singleton,digest,expires_at) VALUES(1,'{r1}',{expired});
         INSERT INTO oidc_logout_jti(jti_digest,expires_at) VALUES
           ('{j1}',{expired}),
           ('{j2}',{future});",
        t1 = "1".repeat(64), p1 = "a".repeat(64),
        t2 = "2".repeat(64), p2 = "b".repeat(64),
        t3 = "3".repeat(64), p3 = "c".repeat(64),
        r1 = "4".repeat(64),
        j1 = "5".repeat(64), j2 = "6".repeat(64),
        fresh = now - 60,
        idle_old = now - 31 * 86_400,
        max_old = now - 181 * 86_400,
        expired = now - 10,
        future = now + 3600,
    ))
    .await?;

    // Aged terminal commands & system_events (3 aged + 1 recent) to test extended retention.
    for (idx, ts) in [old - 300, old - 200, old - 100, now - 60]
        .into_iter()
        .enumerate()
    {
        let cid = Uuid::new_v4().to_string();
        let bid = format!("{:032x}", idx + 1);
        c.execute(
            "INSERT INTO backup_commands(id,name,backup_type,status,attempts,next_attempt_at,created_at)
             VALUES(?1,'backup','manual','queued',0,?2,?2)",
            params![cid.clone(), ts],
        )
        .await?;
        c.execute(
            "UPDATE backup_commands SET status='running',attempts=1,started_at=?2 WHERE id=?1",
            params![cid.clone(), ts],
        )
        .await?;
        c.execute(
            "UPDATE backup_commands SET status='succeeded',completed_at=?2,backup_id=?3,backup_name='hrrdarr_backup_20250101T000000Z_01234567.zip',size_bytes=100 WHERE id=?1",
            params![cid, ts, bid],
        )
        .await?;
        c.execute(
            "INSERT INTO system_events(scope,source,state,level,recorded_at) VALUES('system','startup','succeeded','info',?1)",
            [ts],
        )
        .await?;
    }

    let policy = Policy {
        retention_seconds: 14 * 86_400,
        min_keep: 1,
        batch_rows: 100,
        max_batches: 20,
        budget: Duration::from_secs(10),
    };
    let _report = run_housekeeping(&db, &policy, now).await?;

    // Valid artwork stays on disk and in DB; corrupt, missing, and orphan covers are gone.
    assert!(cache_dir.join(&valid_file).exists());
    assert!(!cache_dir.join(&corrupt_file).exists());
    assert!(!cache_dir.join(&orphan_file).exists());
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM artwork_cache").await,
        1
    );
    assert_eq!(
        scalar_i64(
            &db,
            "SELECT count(*) FROM artwork_sources WHERE owner_id=999999"
        )
        .await,
        0
    );

    // Expired auth/reset/OIDC records pruned; active ones preserved.
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM administrator_sessions").await,
        1
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM administrator_reset").await,
        0
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM oidc_logout_jti").await,
        1
    );

    // Extended command & system_events retention keeps only min_keep newest (1).
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM backup_commands").await,
        1
    );
    assert_eq!(
        scalar_i64(&db, "SELECT count(*) FROM system_events").await,
        1
    );

    // Rotated disk log archive pruning: aged rotated file deleted, active & fresh archive preserved.
    let log_dir = sandbox.0.join("logs");
    let rotator = RotatingDir::open_or_create_under(
        &sandbox.0,
        "logs",
        RotationConfig {
            max_file_bytes: 4096,
            max_archive_files: 3,
        },
    )?;
    let line = "x".repeat(600);
    for _ in 0..16 {
        rotator.write_line(DiskTier::Info, &line)?;
    }
    // Archives are 0-indexed (`hrrdarr.0.txt` newest rotated, `hrrdarr.1.txt` older rotated).
    let archive1 = log_dir.join("hrrdarr.1.txt");
    assert!(archive1.exists(), "expected rotated archive hrrdarr.1.txt");
    let old_time = rustix::fs::Timestamps {
        last_access: rustix::fs::Timespec {
            tv_sec: old,
            tv_nsec: 0,
        },
        last_modification: rustix::fs::Timespec {
            tv_sec: old,
            tv_nsec: 0,
        },
    };
    rustix::fs::utimensat(
        rustix::fs::CWD,
        &archive1,
        &old_time,
        rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
    )
    .unwrap();
    let pruned = rotator.prune_expired_archives(DiskStream::Application, now - 14 * 86_400)?;
    assert_eq!(pruned, 1);
    assert!(!archive1.exists(), "aged rotated log must be pruned");
    assert!(
        log_dir.join("hrrdarr.txt").exists(),
        "active log must remain"
    );
    assert!(
        log_dir.join("hrrdarr.0.txt").exists(),
        "fresh archive must remain"
    );
    Ok(())
}
