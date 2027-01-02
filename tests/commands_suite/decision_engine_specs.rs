//! Focused TV and Movie regression tests for Download Decision Engine specifications (#897):
//! `AlreadyImportedSpecification`, `HistorySpecification` (12h RSS guard),
//! `SameEpisodesGrabSpecification`, `MultiSeasonSpecification`, `SplitEpisodeSpecification`,
//! and per-release `BlockedIndexerSpecification`.
use hrrdarr::{
    api::MediaDomain,
    db::Database,
    providers::indexer,
    search::{self, Disposition, ReleaseDecision, SearchContext},
};
use libsql::{Connection, params};
use serde_json::json;
use std::path::PathBuf;
use uuid::Uuid;

static SPEC_TERM_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn release_with_guid(title: &str, guid: &str, tv: bool) -> indexer::Release {
    let category = if tv { 5030 } else { 2030 };
    let xml = format!(
        r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item><title>{title}</title><guid>{guid}</guid><pubDate>Thu, 24 Sep 2026 12:00:00 +0000</pubDate><link>https://example.invalid/{guid}</link><torznab:attr name="category" value="{category}"/><torznab:attr name="size" value="1073741824"/></item></channel></rss>"#
    );
    let domain = if tv {
        MediaDomain::Tv
    } else {
        MediaDomain::Movies
    };
    indexer::parse_page(&xml, 0, 100, true, domain)
        .unwrap()
        .items
        .remove(0)
}

async fn eval(
    c: &Connection,
    domain: MediaDomain,
    provider: Uuid,
    title: &str,
    guid: &str,
    ctx: SearchContext,
    now: i64,
) -> ReleaseDecision {
    let rel = release_with_guid(title, guid, domain == MediaDomain::Tv);
    search::evaluate(c, domain, provider, &rel, ctx, now)
        .await
        .unwrap()
}

async fn setup_db(tag: &str) -> (Scratch, Database, hrrdarr::db::PooledConnection, Uuid) {
    let scratch = Scratch(std::env::temp_dir().join(format!("hrrdarr-{tag}-{}", Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Database::open_local(scratch.0.join("db")).await.unwrap();
    let c = db.connect().await.unwrap();
    let provider = Uuid::new_v4();
    c.execute(
        "INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)
         VALUES(?,'torznab','Spec Indexer',1,1,1,1,'http://fixture.invalid')",
        [provider.to_string()],
    )
    .await
    .unwrap();
    for media in ["tv", "movies"] {
        c.execute(
            "INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year)
             VALUES(?,'torznab',?,'[2000,5000]','[]',?,?)",
            params![
                provider.to_string(),
                media,
                (media == "tv").then_some(0),
                (media == "movies").then_some(0)
            ],
        )
        .await
        .unwrap();
    }
    c.execute_batch(
        "INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD');
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES
           (1,'tv',5,0,1),(1,'tv',3,1,1),(1,'tv',7,2,1),
           (2,'movies',5,0,1),(2,'movies',3,1,1),(2,'movies',7,2,1);
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id) VALUES
           (1,'tv',1,7,0,0,1,NULL),
           (2,'movies',1,7,0,0,1,-1);
         UPDATE quality_definitions SET min_size=0,max_size=NULL WHERE quality_id IN (3,5,7);
         INSERT INTO series(id,title,year,path,monitored) VALUES(1,'Harbor',2020,'/synthetic/tv',1);
         INSERT INTO seasons(series_id,number,monitored) VALUES(1,0,1),(1,1,1);
         INSERT INTO episodes(id,series_id,season,number,title,monitored,runtime,air_date,air_date_utc) VALUES
           (1,1,1,1,'Pilot',1,45,'2020-01-01','2020-01-01 00:00:00'),
           (2,1,1,2,'Second',1,45,'2020-01-08','2020-01-08 00:00:00'),
           (3,1,1,3,'Third',1,45,'2020-01-15','2020-01-15 00:00:00');
         INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)
           VALUES('tv',1,1,'standard',0);
         INSERT INTO movie_metadata(id,title,year,runtime,status,digital_release,original_language)
           VALUES(1,'Harbor',2020,100,'released','2020-01-01T00:00:00Z',1);
         INSERT INTO movies(id,metadata_id,path,monitored) VALUES(1,1,'/synthetic/movie',1);
         INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)
           VALUES('movies',1,2,'released');
         INSERT INTO snapshot_imports(application,fingerprint,schema_version) VALUES
           ('sonarr','snap-tv',1),('radarr','snap-mv',1);",
    )
    .await
    .unwrap();
    (scratch, db, c, provider)
}

#[tokio::test]
async fn already_imported_rejects_same_release_for_tv_and_movie_when_cdh_enabled_and_file_exists() {
    let _serial = SPEC_TERM_LOCK.lock().await;
    let (_scratch, _db, c, provider) = setup_db("already-imported").await;
    let now = 1_790_253_000i64;

    // Existing 720p files on disk paired with a completed import of a 1080p release title:
    // AlreadyImportedSpecification breaks the re-grab loop for both RSS and UserSearch.
    c.execute_batch(
        "INSERT INTO episode_files(id,series_id,path) VALUES(10,1,'/synthetic/tv/ep1.mkv');
         UPDATE episodes SET episode_file_id=10 WHERE id=1;
         INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json)
           VALUES('tv',10,5,'{\"version\":1,\"real\":0,\"is_repack\":false}');
         INSERT INTO movie_files(id,movie_id,path) VALUES(20,1,'/synthetic/movie/harbor.mkv');
         INSERT INTO file_metadata(media_type,movie_file_id,quality_id,revision_json)
           VALUES('movies',20,5,'{\"version\":1,\"real\":0,\"is_repack\":false}');
         INSERT INTO snapshot_history_events(application,fingerprint,source_id,media_type,episode_id,occurred_at,event_type,source_event_type,source_title,download_id) VALUES
           ('sonarr','snap-tv',1,'episode',1,'2026-09-20T10:00:00Z','grabbed',1,'Harbor.S01E01.1080p.WEB-DL-LOOP','dl-tv-1'),
           ('sonarr','snap-tv',2,'episode',1,'2026-09-20T10:05:00Z','download_folder_imported',3,'Harbor.S01E01.1080p.WEB-DL-LOOP','dl-tv-1');
         INSERT INTO snapshot_history_events(application,fingerprint,source_id,media_type,movie_id,occurred_at,event_type,source_event_type,source_title,download_id) VALUES
           ('radarr','snap-mv',1,'movie',1,'2026-09-20T10:00:00Z','grabbed',1,'Harbor.2020.1080p.WEB-DL-LOOP','dl-mv-1'),
           ('radarr','snap-mv',2,'movie',1,'2026-09-20T10:05:00Z','download_folder_imported',3,'Harbor.2020.1080p.WEB-DL-LOOP','dl-mv-1');",
    )
    .await
    .unwrap();

    for (domain, title, alt) in [
        (
            MediaDomain::Tv,
            "Harbor.S01E01.1080p.WEB-DL-LOOP",
            "Harbor.S01E01.1080p.WEB-DL-OTHER",
        ),
        (
            MediaDomain::Movies,
            "Harbor.2020.1080p.WEB-DL-LOOP",
            "Harbor.2020.1080p.WEB-DL-OTHER",
        ),
    ] {
        for ctx in [SearchContext::Rss, SearchContext::UserSearch] {
            let rej = eval(&c, domain, provider, title, "g1", ctx, now).await;
            assert_eq!(rej.disposition, Disposition::Reject, "{title} {ctx:?}");
            assert!(
                rej.reasons.iter().any(|r| r == "already_imported"),
                "{title} {ctx:?}: {:?}",
                rej.reasons
            );
            let ok = eval(&c, domain, provider, alt, "other-guid", ctx, now).await;
            assert_eq!(
                ok.disposition,
                Disposition::Accept,
                "{alt}: {:?}",
                ok.reasons
            );
        }
    }

    // Disabling CDH bypasses AlreadyImportedSpecification.
    c.execute(
        "UPDATE completed_download_handling_settings SET enabled=0",
        (),
    )
    .await
    .unwrap();
    for (domain, title) in [
        (MediaDomain::Tv, "Harbor.S01E01.1080p.WEB-DL-LOOP"),
        (MediaDomain::Movies, "Harbor.2020.1080p.WEB-DL-LOOP"),
    ] {
        let ok = eval(&c, domain, provider, title, "g1", SearchContext::Rss, now).await;
        assert_eq!(
            ok.disposition,
            Disposition::Accept,
            "{title}: {:?}",
            ok.reasons
        );
    }

    // Deleting the on-disk file allows re-grabbing even with CDH enabled.
    c.execute_batch(
        "UPDATE completed_download_handling_settings SET enabled=1;
         UPDATE episodes SET episode_file_id=NULL WHERE id=1;
         DELETE FROM file_metadata WHERE media_type='movies' AND movie_file_id=20;
         DELETE FROM movie_files WHERE id=20;",
    )
    .await
    .unwrap();
    for (domain, title) in [
        (MediaDomain::Tv, "Harbor.S01E01.1080p.WEB-DL-LOOP"),
        (MediaDomain::Movies, "Harbor.2020.1080p.WEB-DL-LOOP"),
    ] {
        let ok = eval(&c, domain, provider, title, "g1", SearchContext::Rss, now).await;
        assert_eq!(
            ok.disposition,
            Disposition::Accept,
            "{title}: {:?}",
            ok.reasons
        );
    }
}

#[tokio::test]
async fn history_specification_enforces_12h_rss_guard_and_bypasses_user_search() {
    let _serial = SPEC_TERM_LOCK.lock().await;
    let (_scratch, _db, c, provider) = setup_db("history-spec").await;
    let grab_ts = 1_790_208_000i64;
    c.execute_batch(
        "INSERT INTO snapshot_history_events(application,fingerprint,source_id,media_type,episode_id,occurred_at,event_type,source_event_type,source_title,quality_id) VALUES
           ('sonarr','snap-tv',10,'episode',1,'2026-09-24T00:00:00Z','grabbed',1,'Harbor.S01E01.1080p.WEB-DL-GRP',3);
         INSERT INTO snapshot_history_events(application,fingerprint,source_id,media_type,movie_id,occurred_at,event_type,source_event_type,source_title,quality_id) VALUES
           ('radarr','snap-mv',10,'movie',1,'2026-09-24T00:00:00Z','grabbed',1,'Harbor.2020.1080p.WEB-DL-GRP',3);",
    )
    .await
    .unwrap();

    for (domain, same_title, upgrade_title) in [
        (
            MediaDomain::Tv,
            "Harbor.S01E01.1080p.WEB-DL-OTHER",
            "Harbor.S01E01.1080p.Bluray-OTHER",
        ),
        (
            MediaDomain::Movies,
            "Harbor.2020.1080p.WEB-DL-OTHER",
            "Harbor.2020.1080p.Bluray-OTHER",
        ),
    ] {
        let within_12h = grab_ts + 6 * 3600;
        let rej = eval(
            &c,
            domain,
            provider,
            same_title,
            "g1",
            SearchContext::Rss,
            within_12h,
        )
        .await;
        assert_eq!(rej.disposition, Disposition::Reject, "{same_title}");
        assert!(
            rej.reasons.iter().any(|r| r == "grabbed_recently"),
            "{:?}",
            rej.reasons
        );

        let up = eval(
            &c,
            domain,
            provider,
            upgrade_title,
            "g2",
            SearchContext::Rss,
            within_12h,
        )
        .await;
        assert_eq!(
            up.disposition,
            Disposition::Accept,
            "{upgrade_title}: {:?}",
            up.reasons
        );

        let user_ok = eval(
            &c,
            domain,
            provider,
            same_title,
            "g1",
            SearchContext::UserSearch,
            within_12h,
        )
        .await;
        assert_eq!(
            user_ok.disposition,
            Disposition::Accept,
            "{:?}",
            user_ok.reasons
        );

        let after_12h = grab_ts + 12 * 3600;
        let expired = eval(
            &c,
            domain,
            provider,
            same_title,
            "g1",
            SearchContext::Rss,
            after_12h,
        )
        .await;
        assert_eq!(
            expired.disposition,
            Disposition::Accept,
            "{:?}",
            expired.reasons
        );

        c.execute(
            "UPDATE completed_download_handling_settings SET enabled=0",
            (),
        )
        .await
        .unwrap();
        let cdh_off = eval(
            &c,
            domain,
            provider,
            same_title,
            "g1",
            SearchContext::Rss,
            after_12h + 3600,
        )
        .await;
        assert_eq!(cdh_off.disposition, Disposition::Reject, "{same_title}");
        assert!(
            cdh_off.reasons.iter().any(|r| r == "grabbed_recently"),
            "{:?}",
            cdh_off.reasons
        );
        c.execute(
            "UPDATE completed_download_handling_settings SET enabled=1",
            (),
        )
        .await
        .unwrap();
    }

    // A newer settling event (`download_failed`) clears the guard.
    c.execute_batch(
        "INSERT INTO snapshot_history_events(application,fingerprint,source_id,media_type,episode_id,occurred_at,event_type,source_event_type,source_title) VALUES
           ('sonarr','snap-tv',11,'episode',1,'2026-09-24T01:00:00Z','download_failed',4,'Harbor.S01E01.1080p.WEB-DL-GRP');
         INSERT INTO snapshot_history_events(application,fingerprint,source_id,media_type,movie_id,occurred_at,event_type,source_event_type,source_title) VALUES
           ('radarr','snap-mv',11,'movie',1,'2026-09-24T01:00:00Z','download_failed',4,'Harbor.2020.1080p.WEB-DL-GRP');",
    )
    .await
    .unwrap();
    for (domain, title) in [
        (MediaDomain::Tv, "Harbor.S01E01.1080p.WEB-DL-OTHER"),
        (MediaDomain::Movies, "Harbor.2020.1080p.WEB-DL-OTHER"),
    ] {
        let ok = eval(
            &c,
            domain,
            provider,
            title,
            "g1",
            SearchContext::Rss,
            grab_ts + 2 * 3600,
        )
        .await;
        assert_eq!(
            ok.disposition,
            Disposition::Accept,
            "{title}: {:?}",
            ok.reasons
        );
    }
}

#[tokio::test]
async fn same_episodes_grab_blocked_indexer_and_typed_pack_split_specs() {
    let _serial = SPEC_TERM_LOCK.lock().await;
    let (_scratch, _db, c, provider) = setup_db("grab-backoff-specs").await;
    let now = 1_790_253_000i64;

    c.execute_batch(
        "INSERT INTO episode_files(id,series_id,path) VALUES(10,1,'/synthetic/tv/s01e01e02.mkv');
         UPDATE episodes SET episode_file_id=10 WHERE id IN (1,2);
         INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json)
           VALUES('tv',10,5,'{\"version\":1,\"real\":0,\"is_repack\":false}');",
    )
    .await
    .unwrap();

    for (title, expect_reject) in [
        ("Harbor.S01E01.1080p.WEB-DL", true),
        ("Harbor.S01E02E03.1080p.WEB-DL", true),
        ("Harbor.S01E01E02.1080p.WEB-DL", false),
        ("Harbor.S01E01E02E03.1080p.WEB-DL", false),
        ("Harbor.S01.1080p.WEB-DL", false),
    ] {
        let d = eval(
            &c,
            MediaDomain::Tv,
            provider,
            title,
            "g1",
            SearchContext::Rss,
            now,
        )
        .await;
        if expect_reject {
            assert_eq!(d.disposition, Disposition::Reject, "{title}");
            assert!(
                d.reasons
                    .iter()
                    .any(|r| r == "episode_file_contains_more_episodes"),
                "{title}: {:?}",
                d.reasons
            );
        } else {
            assert_eq!(
                d.disposition,
                Disposition::Accept,
                "{title}: {:?}",
                d.reasons
            );
        }
    }

    // Revision-fenced per-domain BlockedIndexerSpecification.
    c.execute(
        "INSERT INTO indexer_status(provider_id,media_type,config_revision,failure_count,initial_failure_at,last_failure_at,disabled_until,next_health_at)
         VALUES(?1,'tv',1,1,?2,?2,?3,?3)",
        params![provider.to_string(), now - 60, now + 300],
    )
    .await
    .unwrap();
    let tv_blocked = eval(
        &c,
        MediaDomain::Tv,
        provider,
        "Harbor.S01E03.1080p.WEB-DL",
        "g1",
        SearchContext::Rss,
        now,
    )
    .await;
    assert_eq!(tv_blocked.disposition, Disposition::Reject);
    assert!(
        tv_blocked.reasons.iter().any(|r| r == "indexer_blocked"),
        "{:?}",
        tv_blocked.reasons
    );

    let mv_ok = eval(
        &c,
        MediaDomain::Movies,
        provider,
        "Harbor.2020.1080p.WEB-DL",
        "g1",
        SearchContext::Rss,
        now,
    )
    .await;
    assert_eq!(
        mv_ok.disposition,
        Disposition::Accept,
        "{:?}",
        mv_ok.reasons
    );

    let tv_expired = eval(
        &c,
        MediaDomain::Tv,
        provider,
        "Harbor.S01E03.1080p.WEB-DL",
        "g1",
        SearchContext::Rss,
        now + 300,
    )
    .await;
    assert_eq!(
        tv_expired.disposition,
        Disposition::Accept,
        "{:?}",
        tv_expired.reasons
    );

    c.execute(
        "INSERT INTO indexer_status(provider_id,media_type,config_revision,failure_count,initial_failure_at,last_failure_at,disabled_until,next_health_at)
         VALUES(?1,'movies',1,1,?2,?2,?3,?3)",
        params![provider.to_string(), now - 60, now + 300],
    )
    .await
    .unwrap();
    let mv_blocked = eval(
        &c,
        MediaDomain::Movies,
        provider,
        "Harbor.2020.1080p.WEB-DL",
        "g1",
        SearchContext::UserSearch,
        now,
    )
    .await;
    assert_eq!(mv_blocked.disposition, Disposition::Reject);
    assert!(
        mv_blocked.reasons.iter().any(|r| r == "indexer_blocked"),
        "{:?}",
        mv_blocked.reasons
    );

    c.execute(
        "UPDATE providers SET revision=2 WHERE id=?",
        [provider.to_string()],
    )
    .await
    .unwrap();
    let mv_rev = eval(
        &c,
        MediaDomain::Movies,
        provider,
        "Harbor.2020.1080p.WEB-DL",
        "g1",
        SearchContext::UserSearch,
        now,
    )
    .await;
    assert_eq!(
        mv_rev.disposition,
        Disposition::Accept,
        "{:?}",
        mv_rev.reasons
    );

    // MultiSeasonSpecification, PartialSeason, and SplitEpisodeSpecification retain parsed facts.
    for (title, expected_reason) in [
        ("Harbor.S01-S03.1080p.WEB-DL", "multi_season_pack"),
        ("Harbor.Complete.Series.1080p.WEB-DL", "multi_season_pack"),
        ("Harbor.S01.Part.1.1080p.WEB-DL", "partial_season_pack"),
        ("Harbor.S01E01a.1080p.WEB-DL", "split_episode"),
    ] {
        for ctx in [SearchContext::Rss, SearchContext::UserSearch] {
            let d = eval(&c, MediaDomain::Tv, provider, title, "g1", ctx, now).await;
            assert_eq!(d.disposition, Disposition::Reject, "{title} {ctx:?}");
            assert_eq!(d.reasons, [expected_reason], "{title} {ctx:?}");
            assert!(d.parsed.is_some(), "{title} must retain parsed numbering");
        }
    }
}

#[tokio::test]
async fn native_rss_grab_and_import_history_drive_history_and_already_imported_specs() {
    let _serial = SPEC_TERM_LOCK.lock().await;
    let (_scratch, _db, c, provider) = setup_db("native-history-specs").await;
    let (client_id, cmd_tv, cmd_mv) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (cand_tv, cand_mv, op_tv, op_mv) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let grab_ts = 1_790_208_000i64;
    let (hash_tv, hash_mv, sha) = ("a".repeat(40), "b".repeat(40), "c".repeat(64));
    let sub_tv = json!({"version":1,"target":{"media_type":"episode","id":1},"hashes":[hash_tv],"settings_fingerprint":sha,"payload_sha256":sha}).to_string();
    let sub_mv = json!({"version":1,"target":{"media_type":"movie","id":1},"hashes":[hash_mv],"settings_fingerprint":sha,"payload_sha256":sha}).to_string();

    c.execute(
        "INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)
         VALUES(?,'qbittorrent','Client',1,1,1,1,'http://fixture.invalid')",
        [client_id.to_string()],
    )
    .await
    .unwrap();
    for media in ["tv", "movies"] {
        c.execute(
            "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)
             VALUES(?,'qbittorrent',?,?,0,0,'started','default',0,0,0)",
            params![client_id.to_string(), media, media],
        )
        .await
        .unwrap();
    }
    for (cmd_id, cand, media, series_id, movie_id, fp, title, sub, hash) in [
        (
            cmd_tv.to_string(),
            cand_tv.to_string(),
            "tv",
            Some(1i64),
            None::<i64>,
            "1".repeat(64),
            "Harbor.S01E01.1080p.WEB-DL-NATIVE",
            sub_tv,
            hash_tv,
        ),
        (
            cmd_mv.to_string(),
            cand_mv.to_string(),
            "movies",
            None::<i64>,
            Some(1i64),
            "2".repeat(64),
            "Harbor.2020.1080p.WEB-DL-NATIVE",
            sub_mv,
            hash_mv,
        ),
    ] {
        c.execute(
            "INSERT INTO rss_commands(id,name,media_type,indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at)
             VALUES(?1,'rss_sync',?2,?3,1,?4,1,?5,?5)",
            params![cmd_id.clone(), media, provider.to_string(), client_id.to_string(), grab_ts],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,movie_id,status,decision_reasons_json,created_at,updated_at,selection_kind,release_quality_id)
             VALUES(?1,?2,?3,?4,1,?5,1,?6,?7,?8,?9,?10,'pending','[]',?11,?11,'legacy_fixed',3)",
            params![
                cand.clone(),
                cmd_id,
                media,
                provider.to_string(),
                client_id.to_string(),
                fp,
                title,
                vec![1u8; 29],
                series_id,
                movie_id,
                grab_ts
            ],
        )
        .await
        .unwrap();
        if series_id.is_some() {
            c.execute(
                "INSERT INTO rss_candidate_episodes(candidate_id,series_id,episode_id) VALUES(?1,1,1)",
                [cand.clone()],
            )
            .await
            .unwrap();
        }
        c.execute(
            "UPDATE rss_candidates SET status='prepared',submission_identity_json=?1 WHERE id=?2",
            params![sub, cand.clone()],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO rss_hash_claims SELECT client_id,?1,id FROM rss_candidates WHERE id=?2",
            params![hash.clone(), cand.clone()],
        )
        .await
        .unwrap();
        c.execute(
            "UPDATE rss_candidates SET status='submitting',private_payload=NULL WHERE id=?1",
            [cand.clone()],
        )
        .await
        .unwrap();
        c.execute(
            "UPDATE rss_candidates SET status='observed',observed_hash=?1,updated_at=?2 WHERE id=?3",
            params![hash, grab_ts, cand],
        )
        .await
        .unwrap();
    }

    // Unsettled native observed grabs trigger 12h RSS HistorySpecification.
    for (domain, title) in [
        (MediaDomain::Tv, "Harbor.S01E01.1080p.WEB-DL-OTHER"),
        (MediaDomain::Movies, "Harbor.2020.1080p.WEB-DL-OTHER"),
    ] {
        let rej = eval(
            &c,
            domain,
            provider,
            title,
            "g1",
            SearchContext::Rss,
            grab_ts + 3600,
        )
        .await;
        assert_eq!(rej.disposition, Disposition::Reject, "{title}");
        assert!(
            rej.reasons.iter().any(|r| r == "grabbed_recently"),
            "{:?}",
            rej.reasons
        );
    }

    // Complete native imports linked to those grabs with lower-quality files on disk (720p):
    // HistorySpecification clears while AlreadyImportedSpecification rejects the same release.
    c.execute_batch(&format!(
        "INSERT INTO operations(id,media_type,episode_id,source,mode,destination,status,message)
           VALUES('{op_tv}','episode',1,'/dl/tv.mkv','copy','/synthetic/tv/ep1-native.mkv','completed','');
         INSERT INTO operations(id,media_type,movie_id,source,mode,destination,status,message)
           VALUES('{op_mv}','movie',1,'/dl/mv.mkv','copy','/synthetic/movie/mv-native.mkv','completed','');
         INSERT INTO import_journal(operation_id,plan_json,stage_json,phase) VALUES
           ('{op_tv}','{{}}','{{}}','preview'),('{op_mv}','{{}}','{{}}','preview');
         INSERT INTO rss_candidate_imports(candidate_id,operation_id,quality_id,revision_json,provenance_json) VALUES
           ('{cand_tv}','{op_tv}',5,'{{\"version\":1,\"real\":0,\"is_repack\":false}}','{{}}'),
           ('{cand_mv}','{op_mv}',5,'{{\"version\":1,\"real\":0,\"is_repack\":false}}','{{}}');
         INSERT INTO episode_files(id,series_id,path) VALUES(30,1,'/synthetic/tv/ep1-native.mkv');
         UPDATE episodes SET episode_file_id=30 WHERE id=1;
         INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json)
           VALUES('tv',30,5,'{{\"version\":1,\"real\":0,\"is_repack\":false}}');
         INSERT INTO movie_files(id,movie_id,path) VALUES(31,1,'/synthetic/movie/mv-native.mkv');
         INSERT INTO file_metadata(media_type,movie_file_id,quality_id,revision_json)
           VALUES('movies',31,5,'{{\"version\":1,\"real\":0,\"is_repack\":false}}');
         INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256,imported_at)
           VALUES('{op_tv}','episode',1,30,'/dl/tv.mkv','/synthetic/tv/ep1-native.mkv',100,'{sha}','2026-09-24 00:10:00');
         INSERT INTO import_history(operation_id,media_type,movie_id,movie_file_id,source,destination,size,sha256,imported_at)
           VALUES('{op_mv}','movie',1,31,'/dl/mv.mkv','/synthetic/movie/mv-native.mkv',100,'{sha}','2026-09-24 00:10:00');
         UPDATE import_journal SET phase='complete' WHERE operation_id IN ('{op_tv}','{op_mv}');"
    ))
    .await
    .unwrap();

    for (domain, same_title, other_title) in [
        (
            MediaDomain::Tv,
            "Harbor.S01E01.1080p.WEB-DL-NATIVE",
            "Harbor.S01E01.1080p.WEB-DL-OTHER",
        ),
        (
            MediaDomain::Movies,
            "Harbor.2020.1080p.WEB-DL-NATIVE",
            "Harbor.2020.1080p.WEB-DL-OTHER",
        ),
    ] {
        let rej = eval(
            &c,
            domain,
            provider,
            same_title,
            "g1",
            SearchContext::Rss,
            grab_ts + 3600,
        )
        .await;
        assert_eq!(rej.disposition, Disposition::Reject, "{same_title}");
        assert!(
            rej.reasons.iter().any(|r| r == "already_imported"),
            "{:?}",
            rej.reasons
        );
        assert!(
            !rej.reasons.iter().any(|r| r == "grabbed_recently"),
            "{:?}",
            rej.reasons
        );

        let ok = eval(
            &c,
            domain,
            provider,
            other_title,
            "fresh-guid",
            SearchContext::Rss,
            grab_ts + 3600,
        )
        .await;
        assert_eq!(
            ok.disposition,
            Disposition::Accept,
            "{other_title}: {:?}",
            ok.reasons
        );
    }
}
