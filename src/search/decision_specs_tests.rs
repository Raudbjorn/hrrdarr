use super::*;
use crate::{db::Database, providers::indexer, search::Disposition};

struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn test_release(title: &str, tv: bool) -> Release {
    let cat = if tv { 5030 } else { 2030 };
    let xml = format!(
        r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item><title>{title}</title><guid>g-{title}</guid><pubDate>Thu, 24 Sep 2026 12:00:00 +0000</pubDate><link>https://example.invalid/{title}</link><torznab:attr name="category" value="{cat}"/><torznab:attr name="size" value="1073741824"/></item></channel></rss>"#
    );
    indexer::parse_page(
        &xml,
        0,
        100,
        true,
        if tv {
            MediaDomain::Tv
        } else {
            MediaDomain::Movies
        },
    )
    .unwrap()
    .items
    .remove(0)
}

#[tokio::test]
async fn snapshot_attribution_provenance_precedence_and_joint_pack_eligibility() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-spec-review-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Database::open_local(scratch.0.join("db")).await.unwrap();
    let c = db.connect().await.unwrap();
    let idx = uuid::Uuid::new_v4();
    let cli = uuid::Uuid::new_v4();
    let cmd = uuid::Uuid::new_v4();
    let cand = uuid::Uuid::new_v4();
    let op = uuid::Uuid::new_v4();
    let hash = "a".repeat(40);
    let sha = "c".repeat(64);
    c.execute(
        "INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,'torznab','Idx',1,1,1,1,'http://fixture.invalid')",
        [idx.to_string()],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search)VALUES(?,'torznab','tv','[5000]','[]',0)",
        [idx.to_string()],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,'qbittorrent','Cli',1,1,1,1,'http://fixture.invalid')",
        [cli.to_string()],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)VALUES(?,'qbittorrent','tv','tv',0,0,'started','default',0,0,0)",
        [cli.to_string()],
    )
    .await
    .unwrap();
    c.execute_batch(&format!(
        "INSERT INTO quality_profiles VALUES(1,'tv','HD');
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',5,0,1),(1,'tv',3,1,1),(1,'tv',7,2,1);
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',1,7,0,0,1,NULL);
         UPDATE quality_definitions SET min_size=0,max_size=NULL WHERE quality_id IN (3,5,7);
         INSERT INTO series(id,title,year,path,monitored)VALUES(1,'Harbor',2020,'/synthetic/tv',1);
         INSERT INTO seasons(series_id,number,monitored)VALUES(1,1,1);
         INSERT INTO episodes(id,series_id,season,number,title,monitored,runtime,air_date_utc)VALUES
           (1,1,1,1,'One',1,45,'2020-01-01 00:00:00'),(2,1,1,2,'Two',1,45,'2020-01-08 00:00:00');
         INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',1,1,'standard',0);
         INSERT INTO snapshot_imports(application,fingerprint,schema_version)VALUES('sonarr','fp-a',1),('sonarr','fp-b',1);
         INSERT INTO rss_commands(id,name,media_type,indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at)VALUES('{cmd}','rss_sync','tv','{idx}',1,'{cli}',1,100,100);
         INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,status,decision_reasons_json,created_at,updated_at,selection_kind)VALUES('{cand}','{cmd}','tv','{idx}',1,'{cli}',1,'{sha}','Harbor.S01E01.1080p.WEB-DL-OLDNATIVE',zeroblob(29),1,'pending','[]',100,100,'legacy_fixed');
         INSERT INTO rss_candidate_episodes VALUES('{cand}',1,1);
         UPDATE rss_candidates SET status='prepared',submission_identity_json='{{\"version\":1,\"target\":{{\"media_type\":\"episode\",\"id\":1}},\"hashes\":[\"{hash}\"],\"settings_fingerprint\":\"{sha}\",\"payload_sha256\":\"{sha}\"}}' WHERE id='{cand}';
         INSERT INTO rss_hash_claims VALUES('{cli}','{hash}','{cand}');
         UPDATE rss_candidates SET status='submitting',private_payload=NULL WHERE id='{cand}';
         UPDATE rss_candidates SET status='observed',observed_hash='{hash}' WHERE id='{cand}';
         INSERT INTO operations(id,media_type,episode_id,source,mode,destination,status,message)VALUES('{op}','episode',1,'/dl/o.mkv','copy','/synthetic/tv/ep1.mkv','completed','');
         INSERT INTO import_journal(operation_id,plan_json,stage_json,phase)VALUES('{op}','{{}}','{{}}','preview');
         INSERT INTO rss_candidate_imports(candidate_id,operation_id,quality_id,revision_json,provenance_json)VALUES('{cand}','{op}',5,'{{\"version\":1,\"real\":0,\"is_repack\":false}}','{{}}');
         INSERT INTO episode_files(id,series_id,path)VALUES(10,1,'/synthetic/tv/ep1.mkv');
         UPDATE episodes SET episode_file_id=10 WHERE id=1;
         INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json)VALUES('tv',10,5,'{{\"version\":1,\"real\":0,\"is_repack\":false}}');
         INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256,imported_at)VALUES('{op}','episode',1,10,'/dl/o.mkv','/synthetic/tv/ep1.mkv',100,'{sha}','2026-09-19 10:00:00');
         UPDATE import_journal SET phase='complete' WHERE operation_id='{op}';
         INSERT INTO snapshot_history_events(application,fingerprint,source_id,media_type,episode_id,occurred_at,event_type,source_event_type,source_title,download_id)VALUES
           ('sonarr','fp-a',1,'episode',1,'2026-09-20T10:00:00Z','grabbed',1,'Harbor.S01E01.1080p.WEB-DL-CROSSFP','dl-shared'),
           ('sonarr','fp-b',1,'episode',1,'2026-09-20T11:00:00Z','download_folder_imported',3,'Harbor.S01E01.720p.WEB-DL-OTHER','dl-shared');"
    ))
    .await
    .unwrap();
    let now = 1_790_253_000i64;
    // Cross-provenance snapshot import (fp-b with dl-shared) must NOT correlate to fp-a's grab,
    // and its newer timestamp must supersede the older linked native import (2026-09-19).
    for title in [
        "Harbor.S01E01.1080p.WEB-DL-CROSSFP",
        "Harbor.S01E01.1080p.WEB-DL-OLDNATIVE",
    ] {
        let d = crate::search::evaluate(
            &c,
            MediaDomain::Tv,
            idx,
            &test_release(title, true),
            SearchContext::UserSearch,
            now,
        )
        .await
        .unwrap();
        assert_eq!(
            d.disposition,
            Disposition::Accept,
            "{title}: {:?}",
            d.reasons
        );
    }

    // Unlinked snapshot import (NULL download_id) must NOT attribute to an earlier grab in the
    // same provenance and must still supersede older native imports.
    c.execute(
        "INSERT INTO snapshot_history_events(application,fingerprint,source_id,media_type,episode_id,occurred_at,event_type,source_event_type,source_title,download_id)VALUES
           ('sonarr','fp-a',2,'episode',1,'2026-09-20T12:00:00Z','series_folder_imported',2,'Harbor.S01E01.720p.WEB-DL-MANUAL',NULL)",
        (),
    )
    .await
    .unwrap();
    for title in [
        "Harbor.S01E01.1080p.WEB-DL-CROSSFP",
        "Harbor.S01E01.1080p.WEB-DL-OLDNATIVE",
    ] {
        let d = crate::search::evaluate(
            &c,
            MediaDomain::Tv,
            idx,
            &test_release(title, true),
            SearchContext::UserSearch,
            now,
        )
        .await
        .unwrap();
        assert_eq!(
            d.disposition,
            Disposition::Accept,
            "{title}: {:?}",
            d.reasons
        );
    }

    // Joint season-pack eligibility under SeasonPackUpgrade::Any: ep1 blocked on disk (1080p
    // WEB-DL already on disk), ep2 blocked by recent snapshot grab -> 0/2 jointly eligible -> reject.
    c.execute_batch(
        "UPDATE file_metadata SET quality_id=3 WHERE episode_file_id=10;
         INSERT INTO snapshot_history_events(application,fingerprint,source_id,media_type,episode_id,occurred_at,event_type,source_event_type,source_title,quality_id)VALUES
           ('sonarr','fp-a',99,'episode',2,'2026-09-24T10:00:00Z','grabbed',1,'Harbor.S01E02.1080p.WEB-DL-RECENT',3);",
    )
    .await
    .unwrap();
    let pack = crate::search::evaluate(
        &c,
        MediaDomain::Tv,
        idx,
        &test_release("Harbor.S01.1080p.WEB-DL", true),
        SearchContext::Rss,
        now,
    )
    .await
    .unwrap();
    assert_eq!(pack.disposition, Disposition::Reject, "{:?}", pack.reasons);
    assert!(
        pack.reasons.iter().any(|r| r == "grabbed_recently"),
        "{:?}",
        pack.reasons
    );
}
