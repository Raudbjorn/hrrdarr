use super::*;
use std::collections::BTreeSet;

/// Imported titles only carry what the client declared, so their metadata refresh is queued with
/// them instead of waiting for the scheduled one (#405).
#[tokio::test]
async fn imported_titles_queue_their_refresh_and_reuse_known_catalog_entries() -> Result<(), Error>
{
    let root = Sandbox(std::env::temp_dir().join(format!("v3-import-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0)?;
    let db = Arc::new(Database::open_local(root.0.join("db")).await?);
    let c = db.connect().await?;
    c.execute_batch("
        INSERT INTO quality_profiles(id,media_type,name) VALUES(31,'tv','Shows'),(32,'movies','Films');
        INSERT INTO movie_metadata(id,tmdb_id,imdb_id,title,year,overview)
          VALUES(5,102,'tt0000102','Beacon Rising',2012,'Kept');
    ").await?;
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .no_proxy()
        .build()?;
    for (app, list, name, key, rows) in [
        (
            "sonarr",
            "series",
            "RefreshSeries",
            "seriesIds",
            json!([
                {"tvdbId":101,"title":"Signal","path":"/tv/Signal","qualityProfileId":31,"monitored":false},
                {"tvdbId":102,"title":"Harbor","path":"/tv/Harbor","qualityProfileId":31,"monitored":false},
            ]),
        ),
        (
            "radarr",
            "movie",
            "RefreshMovie",
            "movieIds",
            // The second movie was removed earlier and is still in the catalog under a fuller title.
            json!([
                {"tmdbId":101,"title":"Beacon","year":2021,"path":"/films/Beacon","qualityProfileId":32},
                {"tmdbId":102,"title":"Beacon 2","year":2013,"path":"/films/Beacon 2","qualityProfileId":32},
            ]),
        ),
    ] {
        let api = format!("{base}/{app}/api/v3");
        let import = format!("{api}/{list}/import");
        let added = write(client.post(&import), rows.clone(), 200).await;
        let ids = added
            .as_array()
            .unwrap()
            .iter()
            .map(|title| title["id"].as_i64().unwrap())
            .collect::<BTreeSet<_>>();
        assert_eq!(ids.len(), 2);
        let commands = response(&client, &format!("{api}/command"), 200).await;
        let refreshed = commands
            .as_array()
            .unwrap()
            .iter()
            .map(|command| {
                assert_eq!(command["name"], name);
                assert_eq!(command["status"], "queued");
                command["body"][key][0].as_i64().unwrap()
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(refreshed, ids);
        if app == "radarr" {
            assert_eq!(added[1]["title"], "Beacon Rising");
            assert_eq!(added[1]["overview"], "Kept");
        }
        // A refused import queues nothing either.
        write(client.post(&import), rows, 409).await;
        assert_eq!(
            response(&client, &format!("{api}/command"), 200).await,
            commands
        );
    }
    Ok(())
}
