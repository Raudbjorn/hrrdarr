//! Local companions only. All paths and both HTTP libraries live in a private fixture.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use hrrdarr::{db::Database, library};
use reqwest::Client;
use std::{fs, os::unix::fs::symlink, path::PathBuf, sync::Arc, time::Duration};

struct Sandbox(PathBuf);
impl Drop for Sandbox {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

struct Listener(tokio::task::JoinHandle<()>);
impl Drop for Listener {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn rejected(client: &Client, url: &str, status: u16) {
    let reply = client.get(url).send().await.unwrap();
    assert_eq!(reply.status(), status);
    let text = reply.text().await.unwrap();
    let error: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(error["error"]["code"].is_string());
    assert!(!text.contains("private-artwork") && !text.contains("fixture-secret"));
}

async fn image(client: &Client, url: &str, mime: &str, expected: &[u8]) {
    let reply = client.get(url).send().await.unwrap();
    assert_eq!(reply.status(), 200);
    assert_eq!(reply.headers()["content-type"], mime);
    assert_eq!(reply.headers()["x-content-type-options"], "nosniff");
    assert_eq!(reply.headers()["cache-control"], "private, no-store");
    assert_eq!(reply.bytes().await.unwrap().as_ref(), expected);
}

// A single opaque pixel. Different palettes distinguish equal numeric IDs.
fn gif(red: u8) -> [u8; 35] {
    [
        71, 73, 70, 56, 57, 97, 1, 0, 1, 0, 128, 0, 0, red, 0, 0, 255, 255, 255, 44, 0, 0, 0, 0, 1,
        0, 1, 0, 0, 2, 2, 68, 1, 0, 59,
    ]
}

#[tokio::test]
async fn local_artwork_is_scoped_bounded_and_read_only() -> Result<(), hrrdarr::db::Error> {
    let root =
        Sandbox(std::env::temp_dir().join(format!("private-artwork-{}", uuid::Uuid::new_v4())));
    fs::create_dir(&root.0)?;
    let db = Arc::new(Database::open_local(root.0.join("db")).await?);
    let c = db.connect().await?;
    let app = library::router(db);
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}/api/v1", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, app).await.unwrap()
    }));
    let client = Client::builder()
        .timeout(Duration::from_secs(10))
        .no_proxy()
        .build()?;

    c.execute(
        "INSERT INTO movie_metadata(id,tmdb_id,title) VALUES(7,777,'Movie'),(8,778,'Catalog only')",
        (),
    )
    .await?;
    rejected(&client, &format!("{base}/movies/8/artwork/poster.gif"), 404).await;
    let private = root.0.join("fixture-secret.gif");
    fs::write(&private, gif(127))?;
    // Deterministic one-pixel, black grayscale companion images.
    let png=STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAAAAAA6fptVAAAACklEQVR42mNgAAAAAgAB5Sfe/AAAAABJRU5ErkJggg==")?;
    let jpg=STANDARD.decode("/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAACP/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AP7//2Q==")?;
    for (route, domain, other, red) in [
        ("tv/series", "tv", "movies", 0),
        ("movies", "movies", "tv", 255),
    ] {
        let parent = root.0.join(format!("{domain}-library"));
        let folder = parent.join("Title");
        fs::create_dir_all(&folder)?;
        let sql = if domain == "tv" {
            "INSERT INTO series(id,tvdb_id,title,path) VALUES(7,777,'Series',?)"
        } else {
            "INSERT INTO movies(id,metadata_id,path) VALUES(7,7,?)"
        };
        c.execute(sql, [folder.to_str().unwrap()]).await?;
        let url = format!("{base}/{route}/7/artwork");
        let poster = format!("{url}/poster.gif");
        let path = folder.join("poster.gif");
        fs::write(&path, gif(red))?;
        rejected(&client, &poster, 404).await;
        // Neither a lexical prefix nor an exact root for the other domain grants access.
        let prefix = root.0.join(domain);
        for (media, root_path) in [(domain, &prefix), (other, &parent)] {
            c.execute(
                "INSERT INTO root_folders(media_type,path) VALUES(?,?)",
                [media, root_path.to_str().unwrap()],
            )
            .await?;
        }
        rejected(&client, &poster, 404).await;
        c.execute(
            "DELETE FROM root_folders WHERE media_type=? AND path=?",
            [other, parent.to_str().unwrap()],
        )
        .await?;
        c.execute(
            "INSERT INTO root_folders(media_type,path) VALUES(?,?)",
            [domain, parent.to_str().unwrap()],
        )
        .await?;
        image(&client, &poster, "image/gif", &gif(red)).await;
        fs::write(folder.join("fanart.jpg"), &jpg)?;
        fs::write(folder.join("banner.png"), &png)?;
        image(&client, &format!("{url}/fanart.jpg"), "image/jpeg", &jpg).await;
        image(&client, &format!("{url}/banner.png"), "image/png", &png).await;

        // A read must not expose a file through a link, a special name or a mismatched extension.
        symlink(&private, folder.join("logo.gif"))?;
        fs::hard_link(&private, folder.join("clearlogo.gif"))?;
        fs::write(folder.join("private.gif"), gif(127))?;
        fs::write(folder.join("landscape.jpg"), &png)?;
        fs::create_dir(folder.join("logo.png"))?;
        for name in [
            "logo.gif",
            "clearlogo.gif",
            "private.gif",
            "landscape.jpg",
            "logo.png",
            "..%2Fposter.gif",
            "poster.svg",
        ] {
            rejected(&client, &format!("{url}/{name}"), 404).await;
        }
        rejected(&client, &format!("{poster}?path=fixture-secret"), 400).await;
        fs::File::create(folder.join("clearlogo.png"))?.set_len(8 * 1024 * 1024 + 1)?;
        rejected(&client, &format!("{url}/clearlogo.png"), 413).await;
        assert_eq!(fs::read(&path)?, gif(red));

        // A previously served image cannot survive a symlinked parent, replacement or removal.
        let moved = parent.join("Moved");
        fs::rename(&folder, &moved)?;
        symlink(&moved, &folder)?;
        rejected(&client, &poster, 404).await;
        fs::remove_file(&folder)?;
        fs::rename(&moved, &folder)?;
        fs::write(&path, gif(red ^ 15))?;
        image(&client, &poster, "image/gif", &gif(red ^ 15)).await;
        fs::remove_file(&path)?;
        rejected(&client, &poster, 404).await;
        fs::write(&path, gif(red))?;
    }
    // Keep both titles and images present. A route must select by domain
    // even when the other title has the same native and provider IDs.
    let tv = format!("{base}/tv/series/7/artwork/poster.gif");
    let movie = format!("{base}/movies/7/artwork/poster.gif");
    image(&client, &tv, "image/gif", &gif(0)).await;
    image(&client, &movie, "image/gif", &gif(255)).await;
    // Revoking the TV root must immediately stop reads without affecting movies.
    c.execute("DELETE FROM root_folders WHERE media_type='tv'", ())
        .await?;
    rejected(&client, &tv, 404).await;
    image(&client, &movie, "image/gif", &gif(255)).await;
    assert_eq!(fs::read(private)?, gif(127));
    Ok(())
}
