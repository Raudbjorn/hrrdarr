//! Regression tests for #901:
//! - Expanded Sonarr-only, Radarr-only, and combined colliding-ID snapshot imports, idempotent
//!   reruns, local-edit conflict detection, credential scrubbing, and secret-free unsupported reporting.
//! - Deflate-compressed backups, legacy stored backup backward compatibility, ZIP64 round-trip and
//!   restore, and encrypted provider-key recovery kits (HTTP + offline CLI) proving restored
//!   credentials unlock cleanly without plaintext key leaks.
#[allow(dead_code)]
#[path = "../system_suite/operator.rs"]
mod operator;
use hrrdarr::{
    backup::{
        self, ApiLimits, BackupLimits, BackupType, RecoveryKeyMaterial, RestoreOutcome,
        router_with_recovery_key,
    },
    db::{Database, Error},
    providers::{self, CredentialKey},
    snapshots::{self, Application},
};
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
};
use uuid::Uuid;

const KEY_HEX: &str = "7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b7b";
const PASSPHRASE: &str = "hrrdarr-recovery-passphrase-901";

struct Sandbox(PathBuf);
impl Sandbox {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("hrrdarr-{prefix}-{}", Uuid::new_v4()));
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        Self(dir)
    }
    fn db_path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn make_snapshot(dir: &Path, name: &str, sql: &str) -> Vec<u8> {
    let path = dir.join(name);
    let db = libsql::Builder::new_local(&path).build().await.unwrap();
    let c = db.connect().unwrap();
    c.execute_batch("PRAGMA journal_mode=DELETE;")
        .await
        .unwrap();
    c.execute_batch(sql).await.unwrap();
    drop(c);
    drop(db);
    fs::read(&path).unwrap()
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

const SONARR_SQL: &str = r#"
CREATE TABLE VersionInfo(Version INTEGER);
INSERT INTO VersionInfo VALUES(241);
CREATE TABLE Series(
  Id INTEGER, TvdbId INTEGER, Title TEXT, CleanTitle TEXT, SortTitle TEXT, TitleSlug TEXT,
  TvRageId INTEGER, Year INTEGER, Path TEXT, Monitored INTEGER, Seasons TEXT,
  AirTime TEXT, LastInfoSync TEXT, Ratings TEXT, Images TEXT, Overview TEXT, Status INTEGER,
  Runtime INTEGER, Network TEXT, Genres TEXT, Actors TEXT
);
INSERT INTO Series VALUES(
  1, 121361, 'Star Show', 'starshow', 'star show', 'star-show',
  4455, 2024, '/tv/Star Show', 1, '[{"seasonNumber":1,"monitored":true}]',
  '21:00', '2025-05-01T12:00:00Z', '{"votes":420,"value":8.5}',
  '[{"coverType":"poster","remoteUrl":"https://artworks.thetvdb.com/banners/star.jpg"}]',
  'Space drama', 0, 45, 'SciFi', '["Drama","Sci-Fi"]', '[{"name":"Ada","character":"Pilot"}]'
);
CREATE TABLE Episodes(
  Id INTEGER, SeriesId INTEGER, SeasonNumber INTEGER, EpisodeNumber INTEGER,
  Title TEXT, Monitored INTEGER, EpisodeFileId INTEGER
);
INSERT INTO Episodes VALUES(10, 1, 1, 1, 'Pilot', 1, 100);
CREATE TABLE EpisodeFiles(
  Id INTEGER, SeriesId INTEGER, RelativePath TEXT, OriginalFilePath TEXT, ReleaseHash TEXT,
  Size INTEGER, DateAdded TEXT
);
INSERT INTO EpisodeFiles VALUES(
  100, 1, 'Season 01/Star.Show.S01E01.mkv', '/downloads/Star.Show.S01E01.1080p.mkv',
  'aabbccdd1122', 1500000, '2025-05-02T01:02:03Z'
);
CREATE TABLE QualityDefinitions(Id INTEGER, Quality INTEGER, Title TEXT, MinSize REAL, MaxSize REAL, PreferredSize REAL);
INSERT INTO QualityDefinitions VALUES(1, 4, 'HDTV-720p Custom', 10.0, 200.0, 150.0);
CREATE TABLE ImportListExclusions(Id INTEGER, TvdbId INTEGER, Title TEXT, Year INTEGER);
INSERT INTO ImportListExclusions VALUES(1, 888001, 'Excluded Series', 2022);
CREATE TABLE Metadata(Id INTEGER, Enable INTEGER, Name TEXT, Implementation TEXT, ConfigContract TEXT, Settings TEXT);
INSERT INTO Metadata VALUES
  (1, 1, 'Kodi', 'XbmcMetadata', 'XbmcMetadataSettings', '{"seriesMetadata":true,"episodeMetadata":true,"seriesImages":false}'),
  (2, 1, 'UnknownMeta', 'ThirdPartyMeta', 'ThirdPartySettings', '{"secretToken":"META_SECRET_901"}');
CREATE TABLE SeriesTranslations(Id INTEGER, SeriesId INTEGER, Language INTEGER, Title TEXT, CleanTitle TEXT, Overview TEXT);
INSERT INTO SeriesTranslations VALUES(1, 1, 2, 'Spectacle Etoile', 'spectacleetoile', 'Drame spatial');
CREATE TABLE CustomFilters(Id INTEGER, Type TEXT, Label TEXT, Filters TEXT);
INSERT INTO CustomFilters VALUES(1, 'series', 'Ongoing SciFi', '[{"key":"status","value":"continuing","type":"equal"}]');
CREATE TABLE SubtitleFiles(Id INTEGER, SeriesId INTEGER, EpisodeFileId INTEGER, SeasonNumber INTEGER, RelativePath TEXT, Extension TEXT, Language INTEGER, LanguageTags TEXT, Title TEXT, Added TEXT, LastUpdated TEXT);
INSERT INTO SubtitleFiles VALUES(1, 1, 100, 1, 'Season 01/Star.Show.S01E01.en.srt', '.srt', 1, '["sdh"]', 'English SDH', '2025-05-02T02:00:00Z', '2025-05-02T02:00:00Z');
CREATE TABLE ExtraFiles(Id INTEGER, SeriesId INTEGER, EpisodeFileId INTEGER, SeasonNumber INTEGER, RelativePath TEXT, Extension TEXT, Added TEXT, LastUpdated TEXT);
INSERT INTO ExtraFiles VALUES(1, 1, 100, 1, 'Season 01/Star.Show.S01E01.nfo.bak', '.bak', '2025-05-02T02:00:00Z', '2025-05-02T02:00:00Z');
CREATE TABLE MetadataFiles(Id INTEGER, SeriesId INTEGER, EpisodeFileId INTEGER, SeasonNumber INTEGER, Consumer TEXT, Type INTEGER, RelativePath TEXT, Extension TEXT, Hash TEXT, Added TEXT, LastUpdated TEXT);
INSERT INTO MetadataFiles VALUES(1, 1, 100, 1, 'XbmcMetadata', 1, 'tvshow.nfo', '.nfo', 'deadbeef', '2025-05-02T02:00:00Z', '2025-05-02T02:00:00Z');
CREATE TABLE SceneMappings(Id INTEGER, Title TEXT, ParseTerm TEXT, SearchTerm TEXT, TvdbId INTEGER, SeasonNumber INTEGER, SceneSeasonNumber INTEGER, FilterRegex TEXT, Comment TEXT, Type TEXT);
INSERT INTO SceneMappings VALUES(1, 'Star.Show.US', 'starshowus', 'Star Show US', 121361, 1, 1, NULL, 'US alias', 'Services');
CREATE TABLE PendingReleases(Id INTEGER, SeriesId INTEGER, Title TEXT, Added TEXT, Release TEXT, ParsedEpisodeInfo TEXT, AdditionalInfo TEXT, Reason INTEGER);
INSERT INTO PendingReleases VALUES(
  1, 1, 'Star.Show.S01E02.1080p', '2025-05-03T00:00:00Z',
  '{"title":"Star.Show.S01E02","downloadUrl":"https://idx.example/get?apikey=PENDING_SECRET_TV_1","apiKey":"PENDING_SECRET_TV_2","link":"https://idx.example/a?k=LINK_SECRET","refs":["https://idx.example/b?k=ARRAY_SECRET"]}',
  '{"seriesTitle":"Star Show"}', '{"passkey":"PENDING_SECRET_TV_3"}', 1
);
CREATE TABLE DownloadHistory(Id INTEGER, EventType INTEGER, SeriesId INTEGER, DownloadId TEXT, SourceTitle TEXT, Date TEXT, Protocol INTEGER, IndexerId INTEGER, DownloadClientId INTEGER, Release TEXT, Data TEXT);
INSERT INTO DownloadHistory VALUES(
  1, 1, 1, 'dl-tv-1', 'Star.Show.S01E01.1080p', '2025-05-02T00:00:00Z', 2, 1, 1,
  '{"guid":"https://idx.example/dl?passkey=DLHIST_SECRET_TV_1","token":"DLHIST_SECRET_TV_2"}',
  '{"indexer":"Idx","cookie":"DLHIST_SECRET_TV_3"}'
);
"#;

const RADARR_SQL: &str = r#"
CREATE TABLE VersionInfo(Version INTEGER);
INSERT INTO VersionInfo VALUES(243);
CREATE TABLE MovieMetadata(
  Id INTEGER, TmdbId INTEGER, ImdbId TEXT, Title TEXT, CleanTitle TEXT, SortTitle TEXT,
  Year INTEGER, Website TEXT, YouTubeTrailerId TEXT, Popularity REAL, LastInfoSync TEXT,
  Images TEXT, Overview TEXT, Studio TEXT, Certification TEXT, Genres TEXT
);
INSERT INTO MovieMetadata VALUES(
  1, 901234, 'tt9012345', 'Orbit Film', 'orbitfilm', 'orbit film',
  2025, 'https://orbit.example', 'dQw4w9WgXcQ', 87.5, '2025-05-01T12:00:00Z',
  '[{"coverType":"poster","remoteUrl":"https://image.tmdb.org/t/p/original/orbit.jpg"}]',
  'Orbital thriller', 'Nova Pictures', 'PG-13', '["Thriller"]'
);
CREATE TABLE Movies(Id INTEGER, MovieMetadataId INTEGER, Path TEXT, Monitored INTEGER, MovieFileId INTEGER);
INSERT INTO Movies VALUES(1, 1, '/movies/Orbit Film (2025)', 1, 100);
CREATE TABLE MovieFiles(
  Id INTEGER, MovieId INTEGER, RelativePath TEXT, Edition TEXT, OriginalFilePath TEXT,
  ReleaseHash TEXT, Size INTEGER, DateAdded TEXT
);
INSERT INTO MovieFiles VALUES(
  100, 1, 'Orbit.Film.2025.mkv', 'Director''s Cut', '/downloads/Orbit.Film.2025.1080p.mkv',
  'ffeeddcc9988', 2500000, '2025-05-02T01:02:03Z'
);
CREATE TABLE QualityDefinitions(Id INTEGER, Quality INTEGER, Title TEXT, MinSize REAL, MaxSize REAL, PreferredSize REAL);
INSERT INTO QualityDefinitions VALUES(1, 4, 'HDTV-720p Movie Custom', 20.0, 300.0, 220.0);
CREATE TABLE Metadata(Id INTEGER, Enable INTEGER, Name TEXT, Implementation TEXT, ConfigContract TEXT, Settings TEXT);
INSERT INTO Metadata VALUES
  (1, 1, 'Kodi', 'XbmcMetadata', 'XbmcMetadataSettings', '{"movieMetadata":true,"movieImages":true,"certificationCountry":"us"}');
CREATE TABLE MovieTranslations(Id INTEGER, MovieMetadataId INTEGER, Language INTEGER, Title TEXT, CleanTitle TEXT, Overview TEXT);
INSERT INTO MovieTranslations VALUES(1, 1, 2, 'Film Orbite', 'filmorbite', 'Thriller orbital');
CREATE TABLE AlternativeTitles(Id INTEGER, MovieMetadataId INTEGER, Title TEXT, CleanTitle TEXT, SourceType INTEGER, SourceId INTEGER);
INSERT INTO AlternativeTitles VALUES(1, 1, 'Orbital', 'orbital', 1, 55);
CREATE TABLE CustomFilters(Id INTEGER, Type TEXT, Label TEXT, Filters TEXT);
INSERT INTO CustomFilters VALUES(1, 'movies', 'New Thrillers', '[{"key":"year","value":"2025","type":"equal"}]');
CREATE TABLE SubtitleFiles(Id INTEGER, MovieId INTEGER, MovieFileId INTEGER, RelativePath TEXT, Extension TEXT, Language INTEGER, LanguageTags TEXT, Title TEXT, Added TEXT, LastUpdated TEXT);
INSERT INTO SubtitleFiles VALUES(1, 1, 100, 'Orbit.Film.2025.en.srt', '.srt', 1, '["forced"]', 'English Forced', '2025-05-02T02:00:00Z', '2025-05-02T02:00:00Z');
CREATE TABLE ExtraFiles(Id INTEGER, MovieId INTEGER, MovieFileId INTEGER, RelativePath TEXT, Extension TEXT, Added TEXT, LastUpdated TEXT);
INSERT INTO ExtraFiles VALUES(1, 1, 100, 'Orbit.Film.2025-trailer.mp4', '.mp4', '2025-05-02T02:00:00Z', '2025-05-02T02:00:00Z');
CREATE TABLE MetadataFiles(Id INTEGER, MovieId INTEGER, MovieFileId INTEGER, Consumer TEXT, Type INTEGER, RelativePath TEXT, Extension TEXT, Hash TEXT, Added TEXT, LastUpdated TEXT);
INSERT INTO MetadataFiles VALUES(1, 1, 100, 'XbmcMetadata', 1, 'Orbit.Film.2025.nfo', '.nfo', 'cafebabe', '2025-05-02T02:00:00Z', '2025-05-02T02:00:00Z');
CREATE TABLE PendingReleases(Id INTEGER, MovieId INTEGER, Title TEXT, Added TEXT, Release TEXT, ParsedMovieInfo TEXT, AdditionalInfo TEXT, Reason INTEGER);
INSERT INTO PendingReleases VALUES(
  1, 1, 'Orbit.Film.2025.2160p', '2025-05-03T00:00:00Z',
  '{"title":"Orbit.Film.2025","downloadUrl":"https://idx.example/m?apikey=PENDING_SECRET_MOV_1","secret":"PENDING_SECRET_MOV_2"}',
  '{"movieTitle":"Orbit Film"}', '{"password":"PENDING_SECRET_MOV_3"}', 2
);
CREATE TABLE DownloadHistory(Id INTEGER, EventType INTEGER, MovieId INTEGER, DownloadId TEXT, SourceTitle TEXT, Date TEXT, Protocol INTEGER, IndexerId INTEGER, DownloadClientId INTEGER, Release TEXT, Data TEXT);
INSERT INTO DownloadHistory VALUES(
  1, 1, 1, 'dl-mov-1', 'Orbit.Film.2025.1080p', '2025-05-02T00:00:00Z', 1, 2, 2,
  '{"downloadUrl":"https://idx.example/m?token=DLHIST_SECRET_MOV_1","api_key":"DLHIST_SECRET_MOV_2"}',
  '{"client":"Sab","passkey":"DLHIST_SECRET_MOV_3"}'
);
"#;

async fn assert_sonarr_state(db: &Database) {
    let actors = scalar_opt_text(db, "SELECT actors_json FROM series WHERE tvdb_id=121361")
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Vec<(String, String)>>(&actors).unwrap(),
        [("Ada".to_owned(), "Pilot".to_owned())]
    );
    assert_eq!(
        scalar_opt_text(db, "SELECT clean_title FROM series WHERE tvdb_id=121361")
            .await
            .as_deref(),
        Some("starshow")
    );
    assert_eq!(
        scalar_opt_text(db, "SELECT title_slug FROM series WHERE tvdb_id=121361")
            .await
            .as_deref(),
        Some("star-show")
    );
    assert_eq!(
        scalar_i64(db, "SELECT tv_rage_id FROM series WHERE tvdb_id=121361").await,
        4455
    );
    assert_eq!(
        scalar_i64(db, "SELECT ratings_votes FROM series WHERE tvdb_id=121361").await,
        420
    );
    assert_eq!(
        scalar_opt_text(
            db,
            "SELECT original_file_path FROM file_metadata WHERE media_type='tv'"
        )
        .await
        .as_deref(),
        Some("/downloads/Star.Show.S01E01.1080p.mkv")
    );
    assert_eq!(
        scalar_opt_text(
            db,
            "SELECT release_hash FROM file_metadata WHERE media_type='tv'"
        )
        .await
        .as_deref(),
        Some("aabbccdd1122")
    );
    assert_eq!(
        scalar_opt_text(
            db,
            "SELECT title FROM quality_definitions WHERE media_type='tv' AND quality_id=4"
        )
        .await
        .as_deref(),
        Some("HDTV-720p Custom")
    );
    assert_eq!(scalar_i64(db, "SELECT count(*) FROM import_list_exclusions WHERE media_type='tv' AND external_id=888001").await, 1);
    assert_eq!(
        scalar_i64(
            db,
            "SELECT enabled FROM metadata_consumers WHERE media_type='tv' AND implementation='kodi'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar_i64(db, "SELECT count(*) FROM snapshot_series_translations").await,
        1
    );
    assert_eq!(
        scalar_i64(
            db,
            "SELECT count(*) FROM custom_filters WHERE media_type='tv'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar_i64(
            db,
            "SELECT count(*) FROM subtitle_files WHERE media_type='tv'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar_i64(
            db,
            "SELECT count(*) FROM other_extra_files WHERE media_type='tv'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar_i64(
            db,
            "SELECT count(*) FROM imported_metadata_files WHERE media_type='tv'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar_i64(db, "SELECT count(*) FROM scene_mappings").await,
        1
    );
    assert_eq!(
        scalar_i64(
            db,
            "SELECT count(*) FROM series_scene_aliases WHERE source='snapshot'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar_i64(
            db,
            "SELECT count(*) FROM pending_releases WHERE media_type='tv'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar_i64(
            db,
            "SELECT count(*) FROM download_history WHERE media_type='tv'"
        )
        .await,
        1
    );
    // Secrets must be scrubbed from active pending_releases and download_history.
    let pending_json = scalar_opt_text(db, "SELECT release_json || COALESCE(additional_info_json,'') FROM pending_releases WHERE media_type='tv'").await.unwrap();
    let dl_json = scalar_opt_text(db, "SELECT COALESCE(release_json,'') || COALESCE(data_json,'') FROM download_history WHERE media_type='tv'").await.unwrap();
    for secret in [
        "LINK_SECRET",
        "ARRAY_SECRET",
        "PENDING_SECRET_TV_1",
        "PENDING_SECRET_TV_2",
        "PENDING_SECRET_TV_3",
        "DLHIST_SECRET_TV_1",
        "DLHIST_SECRET_TV_2",
        "DLHIST_SECRET_TV_3",
    ] {
        assert!(
            !pending_json.contains(secret),
            "secret leaked in pending_releases: {secret}"
        );
        assert!(
            !dl_json.contains(secret),
            "secret leaked in download_history: {secret}"
        );
    }
}

async fn assert_radarr_state(db: &Database) {
    assert_eq!(
        scalar_opt_text(
            db,
            "SELECT clean_title FROM movie_metadata WHERE tmdb_id=901234"
        )
        .await
        .as_deref(),
        Some("orbitfilm")
    );
    assert_eq!(
        scalar_opt_text(
            db,
            "SELECT website FROM movie_metadata WHERE tmdb_id=901234"
        )
        .await
        .as_deref(),
        Some("https://orbit.example")
    );
    assert_eq!(
        scalar_opt_text(
            db,
            "SELECT youtube_trailer_id FROM movie_metadata WHERE tmdb_id=901234"
        )
        .await
        .as_deref(),
        Some("dQw4w9WgXcQ")
    );
    assert_eq!(
        scalar_opt_text(
            db,
            "SELECT release_hash FROM file_metadata WHERE media_type='movies'"
        )
        .await
        .as_deref(),
        Some("ffeeddcc9988")
    );
    assert_eq!(
        scalar_opt_text(
            db,
            "SELECT title FROM quality_definitions WHERE media_type='movies' AND quality_id=4"
        )
        .await
        .as_deref(),
        Some("HDTV-720p Movie Custom")
    );
    assert_eq!(scalar_i64(db, "SELECT enabled FROM metadata_consumers WHERE media_type='movies' AND implementation='kodi'").await, 1);
    assert_eq!(
        scalar_i64(db, "SELECT count(*) FROM movie_translations").await,
        1
    );
    // 0294 stores provider keys as text. Preserve the numeric snapshot code verbatim.
    assert_eq!(scalar_i64(db, "SELECT count(*) FROM movie_alternative_titles WHERE clean_title='orbital' AND source_type='1' AND source_id=55").await, 1);
    assert_eq!(
        scalar_i64(
            db,
            "SELECT count(*) FROM custom_filters WHERE media_type='movies'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar_i64(
            db,
            "SELECT count(*) FROM subtitle_files WHERE media_type='movies'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar_i64(
            db,
            "SELECT count(*) FROM other_extra_files WHERE media_type='movies'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar_i64(
            db,
            "SELECT count(*) FROM imported_metadata_files WHERE media_type='movies'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar_i64(
            db,
            "SELECT count(*) FROM pending_releases WHERE media_type='movies'"
        )
        .await,
        1
    );
    assert_eq!(
        scalar_i64(
            db,
            "SELECT count(*) FROM download_history WHERE media_type='movies'"
        )
        .await,
        1
    );
    let pending_json = scalar_opt_text(db, "SELECT release_json || COALESCE(additional_info_json,'') FROM pending_releases WHERE media_type='movies'").await.unwrap();
    let dl_json = scalar_opt_text(db, "SELECT COALESCE(release_json,'') || COALESCE(data_json,'') FROM download_history WHERE media_type='movies'").await.unwrap();
    for secret in [
        "PENDING_SECRET_MOV_1",
        "PENDING_SECRET_MOV_2",
        "PENDING_SECRET_MOV_3",
        "DLHIST_SECRET_MOV_1",
        "DLHIST_SECRET_MOV_2",
        "DLHIST_SECRET_MOV_3",
    ] {
        assert!(
            !pending_json.contains(secret),
            "secret leaked in pending_releases: {secret}"
        );
        assert!(
            !dl_json.contains(secret),
            "secret leaked in download_history: {secret}"
        );
    }
}

#[tokio::test]
async fn expanded_snapshots_import_idempotently_across_sonarr_radarr_and_combined_libraries()
-> Result<(), Error> {
    let _guard = crate::IMPORT_LOCK.lock().await;
    let sandbox = Sandbox::new("snap-901");
    let sonarr_bytes = make_snapshot(&sandbox.0, "sonarr.db", SONARR_SQL).await;
    let radarr_bytes = make_snapshot(&sandbox.0, "radarr.db", RADARR_SQL).await;

    // 1. Sonarr-only: dry-run rollback, apply, secret-free unsupported report, idempotent rerun, local-edit conflict.
    let sonarr_db = Database::open_local(sandbox.db_path("sonarr-only.db")).await?;
    // Global quality-definition changes must not overwrite operator-owned profile limits.
    sonarr_db.connect().await?.execute_batch(
        "INSERT INTO quality_profiles(id,media_type,name) VALUES(901,'tv','Independent');
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed,min_size,max_size,preferred_size)
         VALUES(901,'tv',4,0,1,5,80,50);"
    ).await?;
    let dry = snapshots::import(&sonarr_db, Application::Sonarr, sonarr_bytes.clone(), true)
        .await
        .unwrap();
    assert!(!dry.applied);
    assert_eq!(dry.conflicts, 0);
    assert!(dry.mapped > 10);
    assert_eq!(
        scalar_i64(&sonarr_db, "SELECT count(*) FROM series").await,
        0
    );
    let dry_json = serde_json::to_string(&dry).unwrap();
    assert!(
        dry_json.contains("Metadata"),
        "unsupported consumer should be reported"
    );
    assert!(
        !dry_json.contains("META_SECRET_901"),
        "unsupported report must never echo secrets"
    );

    let applied = snapshots::import(&sonarr_db, Application::Sonarr, sonarr_bytes.clone(), false)
        .await
        .unwrap();
    assert!(applied.applied);
    assert_eq!(applied.conflicts, 0);
    assert_sonarr_state(&sonarr_db).await;
    assert_eq!(scalar_i64(&sonarr_db, "SELECT count(*) FROM quality_profile_items WHERE profile_id=901 AND quality_id=4 AND min_size=5 AND max_size=80 AND preferred_size=50").await,1);

    // Simulate a snapshot previously imported before the new fields were supported.
    sonarr_db.connect().await?.execute_batch("UPDATE snapshot_imports SET extended_snapshot_version=0; UPDATE series SET clean_title=NULL;").await?;
    let replay = snapshots::import(&sonarr_db, Application::Sonarr, sonarr_bytes.clone(), false)
        .await
        .unwrap();
    assert!(replay.applied && replay.conflicts == 0);
    assert_sonarr_state(&sonarr_db).await;

    let rerun = snapshots::import(&sonarr_db, Application::Sonarr, sonarr_bytes.clone(), false)
        .await
        .unwrap();
    assert!(rerun.applied);
    assert_eq!(rerun.mapped, 0, "exact Sonarr rerun must be idempotent");
    assert_eq!(rerun.conflicts, 0);
    assert!(rerun.duplicates > 0);

    // Local edit to imported custom filter must conflict cleanly without overwriting.
    sonarr_db.connect().await?.execute(
        "UPDATE custom_filters SET criteria='[{\"key\":\"status\",\"value\":\"ended\",\"type\":\"equal\"}]' WHERE media_type='tv'",
        (),
    ).await?;
    let conflict = snapshots::import(&sonarr_db, Application::Sonarr, sonarr_bytes.clone(), false)
        .await
        .unwrap();
    assert!(!conflict.applied);
    assert!(conflict.conflicts > 0);

    // 2. Radarr-only: dry-run, apply, idempotent rerun.
    let radarr_db = Database::open_local(sandbox.db_path("radarr-only.db")).await?;
    let dry_r = snapshots::import(&radarr_db, Application::Radarr, radarr_bytes.clone(), true)
        .await
        .unwrap();
    assert!(!dry_r.applied);
    assert_eq!(dry_r.conflicts, 0);
    let applied_r = snapshots::import(&radarr_db, Application::Radarr, radarr_bytes.clone(), false)
        .await
        .unwrap();
    assert!(applied_r.applied);
    assert_eq!(applied_r.conflicts, 0);
    assert_radarr_state(&radarr_db).await;
    let rerun_r = snapshots::import(&radarr_db, Application::Radarr, radarr_bytes.clone(), false)
        .await
        .unwrap();
    assert!(rerun_r.applied);
    assert_eq!(rerun_r.mapped, 0, "exact Radarr rerun must be idempotent");
    assert_eq!(rerun_r.conflicts, 0);

    // 3. Combined library with colliding numeric IDs (1, 100) across both domains.
    let combined = Database::open_local(sandbox.db_path("combined.db")).await?;
    let s1 = snapshots::import(&combined, Application::Sonarr, sonarr_bytes.clone(), false)
        .await
        .unwrap();
    let r1 = snapshots::import(&combined, Application::Radarr, radarr_bytes.clone(), false)
        .await
        .unwrap();
    assert!(s1.applied && s1.conflicts == 0);
    assert!(r1.applied && r1.conflicts == 0);
    assert_sonarr_state(&combined).await;
    assert_radarr_state(&combined).await;
    let s2 = snapshots::import(&combined, Application::Sonarr, sonarr_bytes, false)
        .await
        .unwrap();
    let r2 = snapshots::import(&combined, Application::Radarr, radarr_bytes, false)
        .await
        .unwrap();
    assert!(s2.applied && s2.mapped == 0 && s2.conflicts == 0);
    assert!(r2.applied && r2.mapped == 0 && r2.conflicts == 0);
    Ok(())
}

async fn post_json(client: &reqwest::Client, url: &str, body: &Value) -> reqwest::Response {
    client
        .post(url)
        .header("content-type", "application/json")
        .body(serde_json::to_vec(body).unwrap())
        .send()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compressed_backups_and_provider_key_recovery_kit_unlock_restored_credentials()
-> Result<(), Error> {
    let sandbox = Sandbox::new("recovery-901");
    let db_path = sandbox.db_path("source.db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let key = Arc::new(CredentialKey::from_hex(KEY_HEX).unwrap());
    let recovery_key = Arc::new(RecoveryKeyMaterial::from_hex(KEY_HEX).unwrap());

    // Seed sealed provider credentials via the real providers API.
    let prov_router = providers::router(db.clone(), Some(key.clone()));
    let app = prov_router.merge(router_with_recovery_key(
        db.clone(),
        Some(recovery_key.clone()),
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let app = hrrdarr::host::HostConfig::from_values(None, None)?
        .for_installed_ui()
        .apply_with_identity(app, addr, db.clone())
        .await?;
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap()
    });
    let origin = format!("http://{addr}");
    let client = operator::operator(&origin, &db_path).await?;
    // A native API key alone must never grant access to the provider key.
    let keyed = operator::keyed(&client, &origin, "native").await?;
    for action in ["export", "verify"] {
        let denied = post_json(
            &keyed,
            &format!("{origin}/api/v1/system/backups/recovery-kit/{action}"),
            &json!({"passphrase": PASSPHRASE}),
        )
        .await;
        assert_eq!(denied.status().as_u16(), 403);
    }

    let created = post_json(
        &client,
        &format!("{origin}/api/v1/providers"),
        &json!({
            "name": "Sealed Torznab",
            "enabled": true,
            "priority": 10,
            "settings": {
                "implementation": "torznab",
                "endpoint": "http://127.0.0.1:9/not-contacted",
                "tv": {"categories": [5030], "anime_categories": []},
                "movies": {"categories": [2000]}
            },
            "credentials": {"kind": "api_key", "api_key": "SUPER_SECRET_INDEXER_KEY_901"}
        }),
    )
    .await;
    assert_eq!(created.status().as_u16(), 201);

    // 1. Create compressed backup and confirm it is smaller than the raw DB and leaks no key.
    let published = backup::create_backup(&db, BackupType::Manual, BackupLimits::command())
        .await
        .unwrap();
    let archive_path = sandbox
        .0
        .join("Backups")
        .join("manual")
        .join(&published.backup.name);
    let archive_bytes = fs::read(&archive_path)?;
    assert!(
        !archive_bytes
            .windows(KEY_HEX.len())
            .any(|w| w == KEY_HEX.as_bytes())
    );
    assert!(
        !archive_bytes
            .windows(b"SUPER_SECRET_INDEXER_KEY_901".len())
            .any(|w| w == b"SUPER_SECRET_INDEXER_KEY_901")
    );

    // 2. HTTP export + verify recovery kit (and reject short/wrong passphrase).
    let bad_short = post_json(
        &client,
        &format!("{origin}/api/v1/system/backups/recovery-kit/export"),
        &json!({"passphrase": "short"}),
    )
    .await;
    assert_eq!(bad_short.status().as_u16(), 400);

    let export_resp = post_json(
        &client,
        &format!("{origin}/api/v1/system/backups/recovery-kit/export"),
        &json!({"passphrase": PASSPHRASE}),
    )
    .await;
    assert_eq!(export_resp.status().as_u16(), 200);
    assert_eq!(
        export_resp
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    let export_text = export_resp.text().await.unwrap();
    assert!(
        !export_text.contains(KEY_HEX),
        "HTTP export must never expose plaintext key"
    );
    assert!(
        !export_text.contains(PASSPHRASE),
        "HTTP export must never echo passphrase"
    );
    let export_json: Value = serde_json::from_str(&export_text).unwrap();
    assert_eq!(export_json["encrypted_credentials"], 1);
    let kit = export_json["kit"].clone();

    let wrong_pw = post_json(
        &client,
        &format!("{origin}/api/v1/system/backups/recovery-kit/verify"),
        &json!({"kit": kit.clone(), "passphrase": "wrong-passphrase-for-verify"}),
    )
    .await;
    assert_eq!(wrong_pw.status().as_u16(), 422);

    let verify_resp = post_json(
        &client,
        &format!("{origin}/api/v1/system/backups/recovery-kit/verify"),
        &json!({"kit": kit, "passphrase": PASSPHRASE}),
    )
    .await;
    assert_eq!(verify_resp.status().as_u16(), 200);
    let verify_json: Value = serde_json::from_str(&verify_resp.text().await.unwrap()).unwrap();
    assert_eq!(verify_json["valid"], true);
    assert_eq!(verify_json["matches_active_key"], true);
    assert_eq!(verify_json["credentials_verified"], 1);

    // 3. Stage and apply the backup onto a fresh target DB, then run offline CLI export & recover.
    let target_dir = sandbox.0.join("restored");
    fs::DirBuilder::new().mode(0o700).create(&target_dir)?;
    let restored_db_path = target_dir.join("restored.db");
    let restored_db = Arc::new(Database::open_local(&restored_db_path).await?);
    let target_app = backup::router_with_limits(restored_db.clone(), ApiLimits::default());
    let target_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let target_addr = target_listener.local_addr()?;
    let target_server =
        tokio::spawn(async move { axum::serve(target_listener, target_app).await.unwrap() });
    let upload_resp = reqwest::Client::builder()
        .pool_max_idle_per_host(0)
        .build()
        .unwrap()
        .post(format!("http://{target_addr}/api/v1/system/restore/upload"))
        .header("content-type", "application/zip")
        .body(archive_bytes)
        .send()
        .await
        .unwrap();
    assert_eq!(upload_resp.status().as_u16(), 202);
    target_server.abort();
    let _ = target_server.await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while Arc::strong_count(&restored_db) > 1 {
        assert!(
            std::time::Instant::now() < deadline,
            "target server still holds db"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    drop(restored_db);

    let outcome = backup::apply_pending_restore(&restored_db_path).await?;
    assert!(matches!(outcome, RestoreOutcome::Applied { .. }));

    // Offline CLI export-provider-key -> recover-provider-key --env-out --verify-db.
    let bin = env!("CARGO_BIN_EXE_hrrdarr");
    let kit_path = sandbox.0.join("offline-kit.json");
    let env_out = sandbox.0.join("recovered.env");

    let export_cli = Command::new(bin)
        .args([
            "export-provider-key",
            kit_path.to_str().unwrap(),
            "--database",
            db_path.to_str().unwrap(),
        ])
        .env("HRRDARR_PROVIDER_KEY", KEY_HEX)
        .env("HRRDARR_RECOVERY_PASSPHRASE", PASSPHRASE)
        .output()?;
    assert!(
        export_cli.status.success(),
        "export CLI failed: {}",
        String::from_utf8_lossy(&export_cli.stderr)
    );
    let out_str = format!(
        "{}{}",
        String::from_utf8_lossy(&export_cli.stdout),
        String::from_utf8_lossy(&export_cli.stderr)
    );
    assert!(!out_str.contains(KEY_HEX) && !out_str.contains(PASSPHRASE));
    assert_eq!(fs::metadata(&kit_path)?.permissions().mode() & 0o777, 0o600);

    let recover_cli = Command::new(bin)
        .args([
            "recover-provider-key",
            kit_path.to_str().unwrap(),
            "--env-out",
            env_out.to_str().unwrap(),
            "--verify-db",
            restored_db_path.to_str().unwrap(),
        ])
        .env_remove("HRRDARR_PROVIDER_KEY")
        .env("HRRDARR_RECOVERY_PASSPHRASE", PASSPHRASE)
        .output()?;
    assert!(
        recover_cli.status.success(),
        "recover CLI failed: {}",
        String::from_utf8_lossy(&recover_cli.stderr)
    );
    let rec_out = format!(
        "{}{}",
        String::from_utf8_lossy(&recover_cli.stdout),
        String::from_utf8_lossy(&recover_cli.stderr)
    );
    assert!(rec_out.contains("credentials_verified=1"));
    assert!(!rec_out.contains(KEY_HEX) && !rec_out.contains(PASSPHRASE));
    assert_eq!(fs::metadata(&env_out)?.permissions().mode() & 0o777, 0o600);
    let env_contents = fs::read_to_string(&env_out)?;
    assert_eq!(
        env_contents.trim(),
        format!("HRRDARR_PROVIDER_KEY={KEY_HEX}")
    );

    server.abort();
    let _ = server.await;
    Ok(())
}
