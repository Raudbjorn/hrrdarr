//! Exercise the real move routes and worker against the lifecycle's disposable sqld.
use axum::{
    Router,
    body::{Body, to_bytes},
    http::Request,
};
use hrrdarr::{
    commands,
    db::{Database, Error},
    library, providers,
};
use libsql::params;
use serde_json::{Value, json};
use std::{fs, path::Path, sync::Arc};
use tower_service::Service;

async fn post(app: &mut Router, path: &str, body: Value, expected: u16) -> Result<Value, Error> {
    let request = Request::post(path)
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let response = app.call(request).await.unwrap();
    let status = response.status();
    let result: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?;
    assert_eq!(status, expected, "{path}: {result}");
    Ok(result)
}

pub(super) async fn check(db: Arc<Database>, dir: &Path) -> Result<(), Error> {
    assert!(db.permits_local_imports() && db.local_path().is_none());
    let c = db.connect().await?;
    let mut app = library::router(db.clone());
    let (_, client) = providers::router_with_refresh(db.clone(), None);
    let worker = commands::start_driven(db.clone(), client)
        .await
        .map_err(|e| format!("move worker {e:?}"))?;
    let dir = dir.canonicalize()?;
    // Equal file and owner IDs must remain domain-specific across admission and commit.
    for (media, table, files, root) in [
        ("tv", "series", "episode_files", 41_i64),
        ("movies", "movies", "movie_files", 43),
    ] {
        let old = dir.join(media).join("old");
        let new = dir.join(media).join("new");
        let source = old.join("Title");
        let destination = new.join("Title");
        fs::create_dir_all(&source)?;
        fs::create_dir_all(&new)?;
        fs::write(source.join("file.mkv"), media)?;
        c.execute(
            "INSERT INTO root_folders(id,media_type,path) VALUES(?1,?2,?3),(?4,?2,?5)",
            params![
                root,
                media,
                old.to_str().unwrap(),
                root + 1,
                new.to_str().unwrap()
            ],
        )
        .await?;
        if media == "tv" {
            c.execute(
                "INSERT INTO series(id,title,path) VALUES(42,'Moved series',?)",
                [source.to_str().unwrap()],
            )
            .await?;
            c.execute(
                "INSERT INTO episode_files(id,series_id,path) VALUES(42,42,?)",
                [source.join("file.mkv").to_str().unwrap()],
            )
            .await?;
        } else {
            c.execute(
                "INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(42,4242,'Moved movie')",
                (),
            )
            .await?;
            c.execute(
                "INSERT INTO movies(id,metadata_id,path) VALUES(42,42,?)",
                [source.to_str().unwrap()],
            )
            .await?;
            c.execute(
                "INSERT INTO movie_files(id,movie_id,path) VALUES(42,42,?)",
                [source.join("file.mkv").to_str().unwrap()],
            )
            .await?;
        }
        let base = format!("/api/v1/{media}/library-moves");
        let plan = post(
            &mut app,
            &format!("{base}/preview"),
            json!({"owner_ids":[42],"destination_root_id":root+1,"apply_naming":false}),
            200,
        )
        .await?;
        assert_eq!(plan["items"][0]["phase"], "preview", "{plan}");
        assert_eq!(plan["items"][0]["file_count"], 1);
        assert!(!destination.exists() && source.is_dir());
        post(
            &mut app,
            &base,
            json!({"preview_id":plan["id"],"confirm":true}),
            202,
        )
        .await?;
        // The move worker yields one ordinary command turn after each move.
        for _ in 0..2 {
            Box::pin(worker.step())
                .await
                .map_err(|_| "move worker failed")?;
            if destination.exists() {
                break;
            }
        }
        assert_eq!(fs::read_to_string(destination.join("file.mkv"))?, media);
        assert!(!source.exists());
        let row=c.query(&format!("SELECT o.path,f.path,m.phase FROM {table} o JOIN {files} f ON f.id=42 JOIN library_moves m ON m.owner_id=o.id AND m.batch_id=? WHERE o.id=42"),[plan["id"].as_str().unwrap()]).await?.next().await?.unwrap();
        assert_eq!(row.get::<String>(0)?, destination.to_str().unwrap());
        assert_eq!(
            row.get::<String>(1)?,
            destination.join("file.mkv").to_str().unwrap()
        );
        assert_eq!(row.get::<String>(2)?, "complete");
    }
    Ok(())
}
