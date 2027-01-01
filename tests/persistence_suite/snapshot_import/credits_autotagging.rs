//! Radarr movie credits (`api.037`) and Sonarr/Radarr AutoTagging rules (`api.002`) snapshot
//! import tests: dry-run parity, ID remapping, headshot persistence, unknown/unsupported
//! reporting, replay idempotency, conflict protection, and rule evaluation.
use super::{IMPORT_LOCK, Sandbox, count, fixture};
use axum::{body::Body, http::Request};
use hrrdarr::{
    db::{Database, Error},
    snapshots::{self, Application},
};
use serde_json::Value;
use std::sync::Arc;
use tower_service::Service;

const RADARR_CREDITS_AND_AUTOTAGGING: &str = r#"
CREATE TABLE VersionInfo (Version INTEGER); INSERT INTO VersionInfo VALUES(242);
CREATE TABLE CustomFormats (Id INTEGER PRIMARY KEY, Name TEXT);
CREATE TABLE QualityProfiles (Id INTEGER PRIMARY KEY, Name TEXT, Items TEXT, UpgradeAllowed INTEGER, Cutoff INTEGER, MinFormatScore INTEGER, CutoffFormatScore INTEGER, MinUpgradeFormatScore INTEGER, FormatItems TEXT, Language INTEGER);
INSERT INTO QualityProfiles VALUES(10,'HD-1080p','[{"id":0,"quality":7,"items":[],"allowed":true}]',1,7,0,0,1,'[]',-2);
CREATE TABLE Tags (Id INTEGER PRIMARY KEY, Label TEXT);
INSERT INTO Tags VALUES(4,'british-12a'),(5,'a24-studio'),(6,'classic-tag');
CREATE TABLE MovieMetadata (Id INTEGER PRIMARY KEY, TmdbId INTEGER, ImdbId TEXT, Title TEXT, Year INTEGER, Certification TEXT, Studio TEXT, Genres TEXT, Status INTEGER, Runtime INTEGER);
INSERT INTO MovieMetadata VALUES(101,5501,'tt5501','Harbor Light',2024,'12A','A24','["Drama","Thriller"]',2,118);
CREATE TABLE Movies (Id INTEGER PRIMARY KEY, MovieMetadataId INTEGER, Path TEXT, Monitored INTEGER, MovieFileId INTEGER, QualityProfileId INTEGER, Tags TEXT);
INSERT INTO Movies VALUES(1,101,'/movies/Harbor Light (2024)',1,0,10,'[6]');
CREATE TABLE MovieFiles (Id INTEGER PRIMARY KEY, MovieId INTEGER, RelativePath TEXT, Edition TEXT);
CREATE TABLE Credits (
    Id INTEGER PRIMARY KEY,
    CreditTmdbId TEXT,
    PersonTmdbId INTEGER,
    MovieMetadataId INTEGER,
    PersonName TEXT,
    Images TEXT,
    Department TEXT,
    Job TEXT,
    Character TEXT,
    "Order" INTEGER,
    Type INTEGER,
    ExtraNote TEXT
);
INSERT INTO Credits VALUES
    (1,'cred-cast-1',9001,101,'Sora Lind','[{"coverType":"headshot","remoteUrl":"https://image.tmdb.org/t/p/original/sora.jpg","url":"/MediaCover/9001.jpg"}]',NULL,NULL,'Captain',0,0,'unmapped-col'),
    (2,'cred-crew-1',9002,101,'Maren Holm','[{"coverType":"headshot","url":"/MediaCover/local-only.jpg"}]','Directing','Director',NULL,1,1,NULL);
CREATE TABLE AutoTagging (
    Id INTEGER PRIMARY KEY,
    Name TEXT,
    RemoveTagsAutomatically INTEGER,
    Tags TEXT,
    Specifications TEXT,
    ExtraColumn TEXT
);
INSERT INTO AutoTagging VALUES
    (1,'A24 GB 12A',1,'[4,5]','[
        {"name":"Studio","implementation":"StudioSpecification","negate":false,"required":true,"fields":{"value":["A24"]}},
        {"name":"Cert","implementation":"CertificationSpecification","negate":false,"required":true,"fields":[{"name":"value","value":["GB:12A"]}]},
        {"name":"Profile","implementation":"QualityProfileSpecification","negate":false,"required":true,"fields":{"value":[10]}},
        {"name":"HasClassic","implementation":"TagSpecification","negate":false,"required":false,"fields":{"value":[6]}},
        {"name":"Runtime","implementation":"RuntimeSpecification","negate":false,"required":false,"fields":{"min":90,"max":180}}
    ]','extra-meta'),
    (2,'Unsupported Spec Rule',0,'[4]','[
        {"name":"Future","implementation":"UnknownFutureSpecification","negate":false,"required":true,"fields":{"value":["x"]}}
    ]',NULL),
    (3,'Missing Tag Ref Rule',0,'[999]','[
        {"name":"Genre","implementation":"GenreSpecification","negate":false,"required":true,"fields":{"value":["Drama"]}}
    ]',NULL);
"#;

const SONARR_AUTOTAGGING: &str = r#"
CREATE TABLE VersionInfo (Version INTEGER); INSERT INTO VersionInfo VALUES(233);
CREATE TABLE CustomFormats (Id INTEGER PRIMARY KEY, Name TEXT);
CREATE TABLE QualityProfiles (Id INTEGER PRIMARY KEY, Name TEXT, Items TEXT, UpgradeAllowed INTEGER, Cutoff INTEGER, MinFormatScore INTEGER, CutoffFormatScore INTEGER, MinUpgradeFormatScore INTEGER, FormatItems TEXT);
INSERT INTO QualityProfiles VALUES(12,'WEB-1080p','[{"quality":3,"items":[],"allowed":true}]',1,3,0,0,1,'[]');
CREATE TABLE Tags (Id INTEGER PRIMARY KEY, Label TEXT);
INSERT INTO Tags VALUES(2,'bbc-uk'),(3,'seed-tag');
CREATE TABLE Series (Id INTEGER PRIMARY KEY, TvdbId INTEGER, Title TEXT, Year INTEGER, Path TEXT, Monitored INTEGER, Seasons TEXT, QualityProfileId INTEGER, Tags TEXT, SeriesType INTEGER);
INSERT INTO Series VALUES(7,8801,'North Sea',2023,'/tv/North Sea',1,'[{"seasonNumber":1,"monitored":true}]',12,'[3]',0);
CREATE TABLE Episodes (Id INTEGER PRIMARY KEY, SeriesId INTEGER, SeasonNumber INTEGER, EpisodeNumber INTEGER, Title TEXT, Monitored INTEGER, EpisodeFileId INTEGER);
INSERT INTO Episodes VALUES(1,7,1,1,'Pilot',1,0);
CREATE TABLE EpisodeFiles (Id INTEGER PRIMARY KEY, SeriesId INTEGER, RelativePath TEXT, Quality TEXT);
CREATE TABLE AutoTagging (
    Id INTEGER PRIMARY KEY,
    Name TEXT,
    RemoveTagsAutomatically INTEGER,
    Tags TEXT,
    Specifications TEXT
);
INSERT INTO AutoTagging VALUES
    (1,'BBC Standard',1,'[2]','[
        {"name":"Network","implementation":"NetworkSpecification","negate":false,"required":true,"fields":[{"name":"value","value":["BBC"]}]},
        {"name":"Type","implementation":"SeriesTypeSpecification","negate":false,"required":true,"fields":{"value":[0]}},
        {"name":"Root","implementation":"RootFolderSpecification","negate":false,"required":false,"fields":{"value":"/tv"}},
        {"name":"Year","implementation":"YearSpecification","negate":false,"required":false,"fields":{"min":2020,"max":2026}},
        {"name":"Profile","implementation":"QualityProfileSpecification","negate":false,"required":true,"fields":{"value":[12]}},
        {"name":"Tag","implementation":"TagSpecification","negate":false,"required":true,"fields":{"value":[3]}},
        {"name":"Monitored","implementation":"MonitoredSpecification","negate":false,"required":false,"fields":{"value":true}}
    ]');
"#;

#[tokio::test]
async fn import_lists_remap_both_domains_and_replay_without_resync() -> Result<(), Error> {
    let _guard = IMPORT_LOCK.lock().await;
    let files = Sandbox::new();
    let db = Database::open_local(files.0.join("dest.db")).await?;
    let c = db.connect().await?;
    let tv = r#"
        CREATE TABLE RootFolders(Id INTEGER PRIMARY KEY,Path TEXT);
        INSERT INTO RootFolders VALUES(8,'/tv');
        CREATE TABLE ImportLists(Id INTEGER PRIMARY KEY,Name TEXT,Implementation TEXT,Settings TEXT,Tags TEXT,QualityProfileId INTEGER,RootFolderPath TEXT,EnableAutomaticAdd INTEGER,SearchForMissingEpisodes INTEGER,MonitorNewItems INTEGER);
        INSERT INTO ImportLists VALUES(1,'Shared','CustomImport','{"baseUrl":"https://example.org/tv","futureField":"private-value"}','[2]',12,'/tv/',1,1,1);
        CREATE TABLE ImportListItems(Id INTEGER PRIMARY KEY,ImportListId INTEGER,TvdbId INTEGER,Title TEXT,Year INTEGER);
        INSERT INTO ImportListItems VALUES(1,1,5501,'TV pick',2022);
    "#;
    let movies = r#"
        CREATE TABLE RootFolders(Id INTEGER PRIMARY KEY,Path TEXT);
        INSERT INTO RootFolders VALUES(8,'/movies');
        CREATE TABLE ImportLists(Id INTEGER PRIMARY KEY,Name TEXT,Implementation TEXT,Settings TEXT,Tags TEXT,QualityProfileId INTEGER,RootFolderPath TEXT,Enabled INTEGER,EnableAuto INTEGER,MinimumAvailability INTEGER);
        INSERT INTO ImportLists VALUES(1,'Shared','RadarrListImport','{"url":"https://example.org/movies","futureField":"private-value"}','[4]',10,'/movies',1,0,3);
        CREATE TABLE ImportListMovies(Id INTEGER PRIMARY KEY,ListId INTEGER,MovieMetadataId INTEGER);
        INSERT INTO ImportListMovies VALUES(1,1,101);
    "#;
    for (app, file, base, lists) in [
        (Application::Sonarr, "tv.db", SONARR_AUTOTAGGING, tv),
        (
            Application::Radarr,
            "movies.db",
            RADARR_CREDITS_AND_AUTOTAGGING,
            movies,
        ),
    ] {
        let bytes = fixture(&files, file, &format!("{base}{lists}")).await;
        let before = count(&c, "SELECT count(*) FROM import_lists").await;
        let dry = snapshots::import(&db, app, bytes.clone(), true).await?;
        assert!(
            dry.unsupported.iter().any(|u| u.table == "ImportLists"
                && u.columns.iter().any(|c| c == "Settings.futureField"))
        );
        assert!(
            !serde_json::to_string(&dry)
                .unwrap()
                .contains("private-value")
        );
        assert_eq!(count(&c, "SELECT count(*) FROM import_lists").await, before);
        assert!(
            snapshots::import(&db, app, bytes.clone(), false)
                .await?
                .applied
        );
        c.execute("UPDATE import_list_items SET state='existing'", ())
            .await?;
        assert!(snapshots::import(&db, app, bytes, false).await?.applied);
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM import_list_items WHERE state='existing'"
            )
            .await,
            before + 1
        );
    }
    assert_eq!(count(&c, "SELECT count(*) FROM import_lists").await, 2);
    assert_eq!(count(&c, "SELECT count(*) FROM import_list_items").await, 2);
    assert_eq!(count(&c, "SELECT count(*) FROM import_lists l
        JOIN import_list_tags lt ON lt.list_id=l.id JOIN tags t ON t.id=lt.tag_id AND t.media_type=l.media_type
        JOIN quality_profiles p ON p.id=l.quality_profile_id AND p.media_type=l.media_type
        JOIN root_folders r ON r.id=l.root_folder_id AND r.media_type=l.media_type
        JOIN import_list_items i ON i.list_id=l.id
        WHERE l.enabled=0 AND l.name='Shared' AND json_extract(l.settings_json,'$.futureField') IS NULL AND (
        (l.implementation='custom' AND l.monitor_new_items='none' AND l.search_on_add=1 AND l.enable_automatic_add=1 AND t.label='bbc-uk' AND r.path='/tv' AND json_extract(l.settings_json,'$.url')='https://example.org/tv' AND i.key='tvdb:5501' AND i.title='TV pick') OR
        (l.implementation='radarr_custom' AND l.minimum_availability='released' AND l.enable_automatic_add=0 AND t.label='british-12a' AND r.path='/movies' AND json_extract(l.settings_json,'$.url')='https://example.org/movies' AND i.key='tmdb:5501' AND i.title='Harbor Light'))").await, 2);
    Ok(())
}

#[tokio::test]
async fn radarr_credits_and_both_domain_autotagging_snapshots_import_and_replay_cleanly()
-> Result<(), Error> {
    let _guard = IMPORT_LOCK.lock().await;
    let files = Sandbox::new();
    let radarr_bytes = fixture(&files, "radarr-ca.db", RADARR_CREDITS_AND_AUTOTAGGING).await;
    let sonarr_bytes = fixture(&files, "sonarr-at.db", SONARR_AUTOTAGGING).await;
    let db = Arc::new(Database::open_local(files.0.join("dest.db")).await?);
    let c = db.connect().await?;
    // Seed pre-existing tags/profiles with distinct IDs so destination remapping is forced.
    c.execute_batch(
        "INSERT INTO tags(id,media_type,label) VALUES (100,'movies','existing-mv'),(101,'tv','existing-tv');
         INSERT INTO root_folders(id,media_type,path) VALUES (1,'tv','/tv'),(2,'movies','/movies');",
    )
    .await?;

    // Dry run must leave movie_credits and autotagging_rules untouched.
    let dry = snapshots::import(&db, Application::Radarr, radarr_bytes.clone(), true).await?;
    assert!(!dry.applied && dry.conflicts == 0);
    assert_eq!(count(&c, "SELECT count(*) FROM movie_credits").await, 0);
    assert_eq!(count(&c, "SELECT count(*) FROM autotagging_rules").await, 0);

    // Apply Radarr snapshot.
    let report = snapshots::import(&db, Application::Radarr, radarr_bytes.clone(), false).await?;
    assert!(report.applied && report.conflicts == 0, "{report:?}");
    assert_eq!(dry.mapped, report.mapped);
    assert_eq!(dry.unsupported.len(), report.unsupported.len());
    assert_eq!(count(&c, "SELECT count(*) FROM movie_credits").await, 2);
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM snapshot_mappings WHERE destination_table='movie_credits'"
        )
        .await,
        2
    );
    // Extra column and local-only credit image are reported in unsupported.
    assert!(
        report
            .unsupported
            .iter()
            .any(|u| u.table == "Credits" && u.columns.iter().any(|col| col == "ExtraNote"))
    );
    assert!(report.unsupported.iter().any(|u| {
        u.table == "Credits" && u.columns.iter().any(|col| col.contains("local-only"))
    }));
    // Native credits endpoint serves both imported credits and preserves remote headshot URL.
    let mut credits_api = hrrdarr::credits::router(db.clone());
    let movie_id = count(&c, "SELECT id FROM movies LIMIT 1").await;
    let resp = credits_api
        .call(
            Request::get(format!("/api/v1/movies/credits?movie_id={movie_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap(),
    )
    .unwrap();
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{body}");
    let cast = items
        .iter()
        .find(|item| item["credit_tmdb_id"] == "cred-cast-1")
        .unwrap();
    assert_eq!(cast["person_name"], "Sora Lind");
    assert_eq!(cast["character"], "Captain");
    assert_eq!(cast["type"], "cast");
    assert_eq!(
        cast["images"][0]["url"],
        "https://image.tmdb.org/t/p/original/sora.jpg"
    );
    let crew = items
        .iter()
        .find(|item| item["credit_tmdb_id"] == "cred-crew-1")
        .unwrap();
    assert_eq!(crew["type"], "crew");
    assert_eq!(crew["job"], "Director");

    // Only the valid AutoTagging rule is imported; unsupported spec & unmapped tag stay archived.
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM autotagging_rules WHERE media_type='movies'"
        )
        .await,
        1
    );
    assert!(
        report
            .unsupported
            .iter()
            .any(|u| u.table == "AutoTagging" && u.columns.iter().any(|col| col == "ExtraColumn"))
    );
    assert!(report.unsupported.iter().any(|u| {
        u.table == "AutoTagging"
            && u.columns
                .iter()
                .any(|col| col.contains("unsupported specification"))
    }));
    assert!(report.unsupported.iter().any(|u| {
        u.table == "AutoTagging"
            && u.columns
                .iter()
                .any(|col| col.contains("tag_ids") || col.contains("unmapped"))
    }));

    // Verify imported Radarr rule via native API and remapped IDs.
    let mut at_api = hrrdarr::autotagging::router(db.clone());
    let resp = at_api
        .call(
            Request::get("/api/v1/movies/autotagging")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let mv_rules: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap(),
    )
    .unwrap();
    let mv_rule = &mv_rules[0];
    assert_eq!(mv_rule["name"], "A24 GB 12A");
    assert_eq!(mv_rule["remove_tags_automatically"], true);
    assert_eq!(mv_rule["tag_ids"].as_array().unwrap().len(), 2);
    assert_eq!(mv_rule["specifications"].as_array().unwrap().len(), 5);

    // Import Sonarr snapshot into the same DB: equal AutoTagging source Id=1 stays isolated in TV.
    let tv_report =
        snapshots::import(&db, Application::Sonarr, sonarr_bytes.clone(), false).await?;
    assert!(
        tv_report.applied && tv_report.conflicts == 0,
        "{tv_report:?}"
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM autotagging_rules WHERE media_type='tv'"
        )
        .await,
        1
    );
    // Credits remain untouched by Sonarr snapshot.
    assert_eq!(count(&c, "SELECT count(*) FROM movie_credits").await, 2);

    let resp = at_api
        .call(
            Request::get("/api/v1/tv/autotagging")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let tv_rules: Value = serde_json::from_slice(
        &axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap(),
    )
    .unwrap();
    let tv_rule = &tv_rules[0];
    assert_eq!(tv_rule["name"], "BBC Standard");
    assert_eq!(tv_rule["specifications"].as_array().unwrap().len(), 7);

    // Replays of both snapshots are strictly idempotent.
    let mv_replay =
        snapshots::import(&db, Application::Radarr, radarr_bytes.clone(), false).await?;
    assert!(mv_replay.applied && mv_replay.mapped == 0 && mv_replay.conflicts == 0);
    let tv_replay =
        snapshots::import(&db, Application::Sonarr, sonarr_bytes.clone(), false).await?;
    assert!(tv_replay.applied && tv_replay.mapped == 0 && tv_replay.conflicts == 0);

    // Local edits to imported credits or rules trigger conflicts on replay instead of overwriting.
    c.execute(
        "UPDATE movie_credits SET character='Local Edit' WHERE credit_tmdb_id='cred-cast-1'",
        (),
    )
    .await?;
    let credit_conflict =
        snapshots::import(&db, Application::Radarr, radarr_bytes.clone(), false).await?;
    assert!(!credit_conflict.applied && credit_conflict.conflicts > 0);
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM movie_credits WHERE character='Local Edit'"
        )
        .await,
        1
    );

    c.execute(
        "UPDATE autotagging_rules SET remove_tags_automatically=0 WHERE media_type='tv'",
        (),
    )
    .await?;
    let rule_conflict = snapshots::import(&db, Application::Sonarr, sonarr_bytes, false).await?;
    assert!(!rule_conflict.applied && rule_conflict.conflicts > 0);
    assert_eq!(
        count(
            &c,
            "SELECT remove_tags_automatically FROM autotagging_rules WHERE media_type='tv'"
        )
        .await,
        0
    );
    Ok(())
}

#[tokio::test]
async fn radarr_split_schema_boundaries_preserve_owner_and_policy() -> Result<(), Error> {
    let _guard = IMPORT_LOCK.lock().await;
    let files = Sandbox::new();
    // Movie 1 points at metadata 101. Joining credits by movie ID would drop both.
    for version in [207, 229, 230, 241, 243] {
        let mut sql =
            format!("{RADARR_CREDITS_AND_AUTOTAGGING} UPDATE VersionInfo SET Version={version};");
        if version < 239 {
            sql.push_str("ALTER TABLE QualityProfiles DROP COLUMN MinUpgradeFormatScore;");
        }
        if version < 230 {
            sql.push_str(
                "ALTER TABLE QualityProfiles RENAME TO Profiles;
                          ALTER TABLE Movies RENAME COLUMN QualityProfileId TO ProfileId;",
            );
        }
        if version == 207 {
            sql.push_str(r#"
                DROP TABLE AutoTagging;
                ALTER TABLE MovieMetadata ADD COLUMN Collection TEXT;
                UPDATE MovieMetadata SET Collection='{"tmdbId":900,"name":"Harbor"}';
                CREATE TABLE Restrictions(Id INTEGER,Required TEXT,Ignored TEXT,Preferred TEXT,Tags TEXT);
                INSERT INTO Restrictions VALUES(7,'WEB','CAM',NULL,'[]');
                CREATE TABLE ImportLists(Id INTEGER,Name TEXT,Implementation TEXT,Settings TEXT,Tags TEXT,ProfileId INTEGER,ShouldMonitor INTEGER,MinimumAvailability INTEGER);
                INSERT INTO ImportLists VALUES(1,'Imported','RadarrListImport','{"url":"https://example.org/movies"}','[]',10,0,3);
            "#);
        }
        let db = Database::open_local(files.0.join(format!("target-{version}.db"))).await?;
        let c = db.connect().await?;
        let bytes = fixture(&files, &format!("source-{version}.db"), &sql).await;
        let applied = snapshots::import(&db, Application::Radarr, bytes.clone(), false).await?;
        assert!(applied.applied && applied.conflicts == 0, "{applied:?}");
        assert_eq!(applied.schema_version, version);
        assert_eq!(count(&c, "SELECT count(*) FROM movie_credits").await, 2);
        assert_eq!(count(&c, "SELECT count(*) FROM library_settings s JOIN quality_profile_policies p ON s.quality_profile_id=p.profile_id WHERE p.min_upgrade_format_score=1").await, 1, "{version}: {applied:?}");
        if version == 207 {
            assert_eq!(
                count(&c, "SELECT count(*) FROM movie_collection_members").await,
                1
            );
            assert_eq!(count(&c, "SELECT count(*) FROM release_profiles").await, 1);
            assert_eq!(count(&c, "SELECT count(*) FROM import_lists WHERE monitor='none' AND quality_profile_id IS NOT NULL AND enabled=0").await, 1, "{applied:?}");
            let replay = snapshots::import(&db, Application::Radarr, bytes, false).await?;
            assert!(replay.applied && replay.conflicts == 0, "{replay:?}");
            assert_eq!(count(&c, "SELECT count(*) FROM movie_credits").await, 2);
            let invalid = fixture(
                &files,
                "invalid.db",
                &format!("{sql} UPDATE Movies SET MovieMetadataId=1;"),
            )
            .await;
            assert!(
                snapshots::import(&db, Application::Radarr, invalid, false)
                    .await
                    .is_err()
            );
            assert_eq!(count(&c, "SELECT count(*) FROM snapshot_imports").await, 1);
        }
    }
    Ok(())
}
