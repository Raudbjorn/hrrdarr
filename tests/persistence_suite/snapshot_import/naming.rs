use super::*;

#[tokio::test]
async fn upgraded_tv_save_at_the_seed_revision_is_not_a_default() -> Result<(), Error> {
    let _guard = IMPORT_LOCK.lock().await;
    let files = Sandbox::new();
    let db = Database::open_local(files.0.join("library.db")).await?;
    let c = db.connect().await?;
    // A save after 0238, before 0257, can have the same revision as a fresh installation.
    c.execute_batch("DELETE FROM naming_settings WHERE domain='tv';
        INSERT INTO naming_settings(domain,replace_illegal_characters,colon_replacement,revision) VALUES('tv',1,'smart',1);").await?;
    c.execute_batch(include_str!("../../../migrations/0238_naming_defaults.sql"))
        .await?;
    c.execute("UPDATE naming_settings SET season_folder_format='Local {season}', specials_folder_format='Specials', revision=revision+1 WHERE domain='tv'", ()).await?;
    c.execute_batch(include_str!(
        "../../../migrations/0257_season_folder_defaults.sql"
    ))
    .await?;
    let bytes = fixture(
        &files,
        "upgraded.db",
        &(TV.replace("VALUES(233)", "VALUES(241)") + SONARR),
    )
    .await;
    let report = snapshots::import(&db, Application::Sonarr, bytes, false).await?;
    assert!(!report.applied && report.conflicts == 1, "{report:?}");
    assert_eq!(count(&c, "SELECT count(*) FROM naming_settings WHERE domain='tv' AND revision=3 AND season_folder_format='Local {season}'").await, 1);
    assert_eq!(count(&c, "SELECT count(*) FROM series").await, 0);
    Ok(())
}

const SONARR: &str = "CREATE TABLE NamingConfig(Id, RenameEpisodes, ReplaceIllegalCharacters, ColonReplacementFormat, CustomColonReplacementFormat, MultiEpisodeStyle, StandardEpisodeFormat, DailyEpisodeFormat, AnimeEpisodeFormat, SeriesFolderFormat, SeasonFolderFormat, SpecialsFolderFormat);
INSERT INTO NamingConfig VALUES(1,1,1,5,' ~ ',2,'{Series Title} S{season:00}E{episode:00}', '{Series Title} {Air-Date}', '{Series Title} S{season:00}E{episode:00}', '{Series Title}', 'S{season:00}', 'Extras');";
const RADARR: &str = "CREATE TABLE NamingConfig(Id, RenameMovies, ReplaceIllegalCharacters, ColonReplacementFormat, StandardMovieFormat, MovieFolderFormat);
INSERT INTO NamingConfig VALUES(1,1,0,2,'{Movie Title} ({Release Year}) {Quality Full}', '{Movie Title} ({Release Year})');";

#[tokio::test]
async fn pinned_naming_applies_once_to_fresh_and_upgraded_libraries() -> Result<(), Error> {
    let _guard = IMPORT_LOCK.lock().await;
    let files = Sandbox::new();
    let db = Database::open_local(files.0.join("library.db")).await?;
    let c = db.connect().await?;
    let old = fixture(&files, "before.db", MOVIES).await;
    assert!(
        snapshots::import(&db, Application::Radarr, old, false)
            .await?
            .applied
    );
    for (app, sql, expected) in [
        (
            Application::Sonarr,
            TV.replace("VALUES(233)", "VALUES(241)") + SONARR,
            "domain='tv' AND revision=4 AND rename_enabled=1 AND replace_illegal_characters=1 AND colon_replacement='custom' AND custom_colon_replacement=' ~ ' AND multi_episode_style=2 AND standard_episode_format='{Series Title} S{season:00}E{episode:00}' AND daily_episode_format='{Series Title} {Air-Date}' AND anime_episode_format=standard_episode_format AND series_folder_format='{Series Title}' AND season_folder_format='S{season:00}' AND specials_folder_format='Extras'",
        ),
        (
            Application::Radarr,
            MOVIES.replace("VALUES(242)", "VALUES(243)") + RADARR,
            "domain='movies' AND revision=2 AND rename_enabled=1 AND replace_illegal_characters=0 AND colon_replacement='space_dash' AND standard_movie_format='{Movie Title} ({Release Year}) {Quality Full}' AND movie_folder_format='{Movie Title} ({Release Year})'",
        ),
    ] {
        let bytes = fixture(&files, &format!("{app:?}.db"), &sql).await;
        let query = format!("SELECT count(*) FROM naming_settings WHERE {expected}");
        for dry in [true, false, false] {
            let report = snapshots::import(&db, app, bytes.clone(), dry).await?;
            assert_eq!(report.applied, !dry, "{report:?}");
            assert!(
                !report.unsupported.iter().any(|u| u.table == "NamingConfig"),
                "{report:?}"
            );
            assert_eq!(count(&c, &query).await, i64::from(!dry));
        }
    }
    Ok(())
}

#[tokio::test]
async fn local_naming_and_unsupported_settings_survive_import() -> Result<(), Error> {
    let _guard = IMPORT_LOCK.lock().await;
    let files = Sandbox::new();
    let db = Database::open_local(files.0.join("library.db")).await?;
    let c = db.connect().await?;
    c.execute("UPDATE naming_settings SET movie_folder_format='{Movie Title}',revision=revision+1 WHERE domain='movies'", ()).await?;
    let movies = fixture(
        &files,
        "movies.db",
        &(MOVIES.replace("VALUES(242)", "VALUES(243)") + RADARR),
    )
    .await;
    let report = snapshots::import(&db, Application::Radarr, movies, false).await?;
    assert!(!report.applied && report.conflicts == 1, "{report:?}");
    assert_eq!(count(&c, "SELECT count(*) FROM naming_settings WHERE domain='movies' AND movie_folder_format='{Movie Title}' AND revision=2").await, 1);
    for (name, config) in [
        (
            "extra",
            format!("{SONARR} ALTER TABLE NamingConfig ADD COLUMN FutureSetting TEXT;"),
        ),
        ("enum", SONARR.replace("1,1,5,", "1,1,99,")),
        ("invalid", SONARR.replace("Extras", "../private")),
    ] {
        let bytes = fixture(
            &files,
            &format!("{name}.db"),
            &(TV.replace("VALUES(233)", "VALUES(241)") + &config),
        )
        .await;
        let report = snapshots::import(&db, Application::Sonarr, bytes, false).await?;
        assert!(
            report.applied && report.unsupported.iter().any(|u| u.table == "NamingConfig"),
            "{report:?}"
        );
        assert_eq!(
            count(&c, "SELECT revision FROM naming_settings WHERE domain='tv'").await,
            3
        );
    }
    Ok(())
}
