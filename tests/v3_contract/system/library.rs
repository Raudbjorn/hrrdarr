//! Exercise library edits through the installed identity middleware on both mounts.
use super::*;
use commands::{clients, installed};

#[tokio::test]
async fn typed_file_edits_and_shared_episode_links_survive_reopen() -> Result<(), Error> {
    let dir = Sandbox(std::env::temp_dir().join(format!("v3-files-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let path = dir.0.join("instance.db");
    let db = Arc::new(Database::open_local(&path).await?);
    let tv = dir.0.join("tv");
    let movies = dir.0.join("movies");
    std::fs::create_dir(&tv)?;
    std::fs::create_dir(&movies)?;
    let pair = tv.join("Both.mkv");
    let movie = movies.join("Film.mkv");
    std::fs::write(&pair, b"two episodes")?;
    std::fs::write(&movie, b"one movie")?;
    let c = db.connect().await?;
    c.execute(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(7,777,'TV',?)",
        [tv.to_str().unwrap()],
    )
    .await?;
    c.execute(
        "INSERT INTO episode_files(id,series_id,path) VALUES(3,7,?)",
        [pair.to_str().unwrap()],
    )
    .await?;
    c.execute_batch(
        "INSERT INTO seasons(series_id,number,monitored) VALUES(7,1,1);
         INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)
           VALUES(7,7,1,1,'One',3),(8,7,1,2,'Two',3);
         INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(81,777,'Film');",
    )
    .await?;
    c.execute(
        "INSERT INTO movies(id,metadata_id,path) VALUES(7,81,?)",
        [movies.to_str().unwrap()],
    )
    .await?;
    c.execute(
        "INSERT INTO movie_files(id,movie_id,path) VALUES(3,7,?)",
        [movie.to_str().unwrap()],
    )
    .await?;
    drop(c);
    let (origin, mut server) = installed(db).await?;
    let http = clients(&dir.0, &origin).await?;
    let routes = [
        ("sonarr", "episodefile", "seriesId", "TVGROUP"),
        ("radarr", "moviefile", "movieId", "FILMGROUP"),
    ];
    for (i, (app, files, owner, group)) in routes.iter().enumerate() {
        let graph = http[i]
            .get(format!("{origin}/{app}/api/v3/system/routes"))
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;
        check_library_routes(&graph, app);
        let endpoint = format!("{origin}/{app}/api/v3/{files}");
        let detail = format!("{endpoint}/3");
        let before = response(&http[i], &detail, 200).await;
        assert_eq!(before[*owner], 7);
        assert_eq!(http[1 - i].get(&detail).send().await?.status(), 401);
        // Foreign ownership must fail even when the numeric file ID exists.
        write(
            http[i].put(&detail),
            json!({*owner:8,"releaseGroup":"Wrong"}),
            400,
        )
        .await;
        assert_eq!(response(&http[i], &detail, 200).await, before);
        // The movie reference answers an accepted file update with 202.
        let changed = write(
            http[i].put(&detail),
            json!({"releaseGroup":group}),
            if i == 1 { 202 } else { 200 },
        )
        .await;
        assert_eq!(changed["releaseGroup"], *group);
        // The second target is missing. The first must retain its saved metadata.
        write(
            http[i].put(format!("{endpoint}/bulk")),
            json!([{"id":3,"releaseGroup":"Wrong"},{"id":99,"releaseGroup":"Missing"}]),
            404,
        )
        .await;
    }
    server.0.abort();
    let _ = (&mut server.0).await;
    let db = Arc::new(Database::open_local(&path).await?);
    let (next, _server) = installed(db.clone()).await?;
    for (i, (app, files, _, group)) in routes.iter().enumerate() {
        let detail = format!("{next}/{app}/api/v3/{files}/3");
        assert_eq!(
            response(&http[i], &detail, 200).await["releaseGroup"],
            *group
        );
        assert_eq!(http[1 - i].get(&detail).send().await?.status(), 401);
    }
    let episodes = response(
        &http[0],
        &format!("{next}/sonarr/api/v3/episode?episodeFileId=3&includeEpisodeFile=true"),
        200,
    )
    .await;
    let episodes = episodes.as_array().unwrap();
    assert_eq!(episodes.len(), 2);
    for episode in episodes {
        assert_eq!(episode["episodeFile"]["releaseGroup"], "TVGROUP");
        assert_eq!(episode["episodeFileId"], 3);
    }
    let c = db.connect().await?;
    let mut saved = c
        .query(
            "SELECT media_type,release_group FROM file_metadata ORDER BY media_type",
            (),
        )
        .await?;
    for (media, group) in [("movies", "FILMGROUP"), ("tv", "TVGROUP")] {
        let row = saved.next().await?.unwrap();
        assert_eq!(row.get::<String>(0)?, media);
        assert_eq!(row.get::<String>(1)?, group);
    }
    assert!(saved.next().await?.is_none());
    assert_eq!(std::fs::read(pair)?, b"two episodes");
    assert_eq!(std::fs::read(movie)?, b"one movie");
    Ok(())
}

// Compare discovery with the same checked-in operation manifest that is
// checked against the two pinned OpenAPI sets. This is route inventory only.
fn check_library_routes(graph: &str, app: &str) {
    let (domain, count) = if app == "sonarr" {
        ("TV", 39)
    } else {
        ("Movie", 44)
    };
    let mut checked = 0;
    for line in include_str!("../../../docs/parity-ledger.md")
        .lines()
        .filter(|line| line.starts_with("| api."))
    {
        let fields = line.split('|').map(str::trim).collect::<Vec<_>>();
        if fields[2] != domain || fields[4] != "library" {
            continue;
        }
        for entry in fields[8].split("; ") {
            let (methods, path) = entry.trim_matches('`').split_once(' ').unwrap();
            for method in ["GET", "POST", "PUT", "DELETE"] {
                let declared = methods.split(',').any(|expected| expected == method);
                let operation = format!("\"{method} /{app}/api/v3/{path}\"");
                // Optional body IDs are absent from the pinned OpenAPI sets.
                if method == "PUT"
                    && matches!(
                        path,
                        "series"
                            | "movie"
                            | "episode"
                            | "episodefile"
                            | "moviefile"
                            | "remotepathmapping"
                    )
                {
                    assert!(!declared && graph.contains(&operation), "{operation}");
                    continue;
                }
                assert_eq!(graph.contains(&operation), declared, "{operation}");
                checked += usize::from(declared);
            }
        }
    }
    assert_eq!(checked, count);
}

#[tokio::test]
async fn published_files_are_hidden_until_native_import_recovery_commits() -> Result<(), Error> {
    use hrrdarr::{
        db::MediaTarget,
        import::{self, ImportInput, ManualImportRequest, Mode},
    };
    let dir = Sandbox(std::env::temp_dir().join(format!("v3-journal-{}", uuid::Uuid::new_v4())));
    for child in ["tv", "movies", "incoming"] {
        std::fs::create_dir_all(dir.0.join(child))?;
    }
    let path = dir.0.join("instance.db");
    let db = Arc::new(Database::open_local(&path).await?);
    let c = db.connect().await?;
    c.execute(
        "INSERT INTO series(id,title,path) VALUES(1,'TV',?)",
        [dir.0.join("tv").to_str().unwrap()],
    )
    .await?;
    c.execute_batch(
        "INSERT INTO seasons(series_id,number) VALUES(1,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Pilot');
         INSERT INTO movie_metadata(id,title) VALUES(1,'Film');
         CREATE TRIGGER interrupt_import BEFORE INSERT ON import_history
         BEGIN SELECT RAISE(ABORT,'fixture transaction failure'); END;",
    )
    .await?;
    c.execute(
        "INSERT INTO movies(id,metadata_id,path) VALUES(1,1,?)",
        [dir.0.join("movies").to_str().unwrap()],
    )
    .await?;
    let (origin, mut server) = installed(db.clone()).await?;
    let http = clients(&dir.0, &origin).await?;
    let mut pending = Vec::new();
    // POST manualimport only reprocesses candidate paths. Start actual transfers
    // through the native journal and observe their visibility via V3.
    for (i, (kind, endpoint, target)) in [
        (
            "tv",
            "sonarr/api/v3/episodefile?seriesId=1",
            MediaTarget::Episode(1),
        ),
        (
            "movies",
            "radarr/api/v3/moviefile?movieId=1",
            MediaTarget::Movie(1),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let source = dir.0.join(format!("incoming/{kind}.mkv"));
        let destination = dir.0.join(kind).join("media.mkv");
        std::fs::write(&source, kind.as_bytes())?;
        let input = ImportInput::Typed(ManualImportRequest {
            quality_id: None,
            languages: None,
            target,
            source: source.to_str().unwrap().into(),
            destination: destination.to_str().unwrap().into(),
            mode: Mode::Move,
        });
        let id = import::preview(db.clone(), input)
            .await
            .unwrap()
            .id
            .to_string();
        assert!(import::execute(db.clone(), &id).await.is_err());
        // The file reached disk, but the file and history transaction rolled back.
        assert_eq!(
            import::status(db.clone(), &id).await.unwrap().status,
            "published"
        );
        assert_eq!(std::fs::read(&source)?, kind.as_bytes());
        assert_eq!(std::fs::read(&destination)?, kind.as_bytes());
        assert_eq!(
            response(&http[i], &format!("{origin}/{endpoint}"), 200).await,
            json!([])
        );
        pending.push((id, kind, endpoint, source, destination));
    }
    c.execute_batch("DROP TRIGGER interrupt_import;").await?;
    server.0.abort();
    let _ = (&mut server.0).await;
    drop(c);
    drop(db);
    let db = Arc::new(Database::open_local(&path).await?);
    let (next, _server) = installed(db.clone()).await?;
    for (i, (id, kind, endpoint, source, destination)) in pending.into_iter().enumerate() {
        let url = format!("{next}/{endpoint}");
        assert_eq!(response(&http[i], &url, 200).await, json!([]));
        assert_eq!(
            import::execute(db.clone(), &id).await.unwrap().status,
            "complete"
        );
        let files = response(&http[i], &url, 200).await;
        assert_eq!(files.as_array().unwrap().len(), 1);
        assert_eq!(files[0]["path"], destination.to_str().unwrap());
        assert_eq!(std::fs::read(&destination)?, kind.as_bytes());
        assert!(!source.try_exists()?);
    }
    let row = db
        .connect()
        .await?
        .query("SELECT COUNT(*) FROM import_history", ())
        .await?
        .next()
        .await?
        .unwrap();
    assert_eq!(row.get::<i64>(0)?, 2);
    Ok(())
}
