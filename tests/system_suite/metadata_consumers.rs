use hrrdarr::{
    db::{Database, Error},
    metadata_consumers,
};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, sync::Arc, time::Duration};

struct Fixture {
    dir: PathBuf,
    db: Arc<Database>,
    client: reqwest::Client,
    base: String,
    server: tokio::task::JoinHandle<()>,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
        fs::remove_dir_all(&self.dir).unwrap();
    }
}
impl Fixture {
    async fn new() -> Result<Self, Error> {
        let dir = std::env::temp_dir().join(format!("hrr-consumers-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir)?;
        let db = Arc::new(Database::open_local(dir.join("library.db")).await?);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/api/v1", listener.local_addr()?);
        let app = metadata_consumers::router(db.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(12))
            .build()?;
        Ok(Self {
            dir,
            db,
            client,
            base,
            server,
        })
    }
    async fn call(
        &self,
        method: &str,
        domain: &str,
        suffix: &str,
        input: Value,
        status: u16,
    ) -> Value {
        let url = format!("{}/{domain}/metadata-consumers{suffix}", self.base);
        let reply = self
            .client
            .request(method.parse().unwrap(), &url)
            .header("content-type", "application/json")
            .body(input.to_string())
            .send()
            .await
            .unwrap();
        let actual = reply.status().as_u16();
        let text = reply.text().await.unwrap();
        assert_eq!(actual, status, "{method} {url}: {text}");
        serde_json::from_str(&text).unwrap()
    }
}
#[tokio::test]
async fn settings_are_scoped_opt_in_and_revision_checked() -> Result<(), Error> {
    let f = Fixture::new().await?;
    for (domain, name, foreign) in [
        ("tv", "plex", "mediabrowser"),
        ("movies", "mediabrowser", "plex"),
    ] {
        let settings = f.call("GET", domain, "", Value::Null, 200).await;
        // Migration 0122 adds three disabled formats per domain without
        // invalidating the settings or revisions of the first implementation.
        let expected:Vec<_>=[name,"kodi","wdtv","roksbox"].iter().map(|key|json!({"implementation":key,"enabled":false,"episode_mappings":false,"revision":1})).collect();
        assert_eq!(settings["consumers"], json!(expected));
        let body = json!({"revision":1,"enabled":true,"episode_mappings":domain=="tv"});
        f.call("PUT", domain, &format!("/{foreign}"), body.clone(), 404)
            .await;
        if domain == "movies" {
            f.call(
                "PUT",
                domain,
                "/mediabrowser",
                json!({"revision":1,"enabled":true,"episode_mappings":true}),
                400,
            )
            .await;
        }
        let item = format!("/{name}");
        let saved = f.call("PUT", domain, &item, body.clone(), 200).await;
        assert_eq!(saved["revision"], 2);
        f.call("PUT", domain, &item, body, 409).await;
        assert_eq!(
            f.call("GET", domain, "", Value::Null, 200).await["consumers"][0],
            saved
        );
    }
    assert!(
        f.db.connect()
            .await?
            .execute(
                "UPDATE metadata_consumers SET episode_mappings=1 WHERE media_type='movies'",
                ()
            )
            .await
            .is_err()
    );
    Ok(())
}

async fn library(f: &Fixture) -> Result<(), Error> {
    let tv = f.dir.join("tv/Show");
    let movie = f.dir.join("movies/Film");
    fs::create_dir_all(tv.join("Season 1"))?;
    fs::create_dir_all(&movie)?;
    let c = f.db.connect().await?;
    for (id, media) in [(1, "tv"), (2, "movies")] {
        c.execute(
            "INSERT INTO root_folders(id,media_type,path) VALUES(?,?,?)",
            libsql::params![id as i64, media, f.dir.join(media).to_str().unwrap()],
        )
        .await?;
    }
    c.execute(
        "INSERT INTO series(id,tvdb_id,title,year,path)VALUES(7,99,'Example',2024,?)",
        [tv.to_str().unwrap()],
    )
    .await?;
    c.execute(
        "INSERT INTO episode_files(id,series_id,path)VALUES(4,7,?)",
        [tv.join("Season 1/two.mkv").to_str().unwrap()],
    )
    .await?;
    c.execute_batch(r#"
        INSERT INTO seasons(series_id,number)VALUES(7,1);
        INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)VALUES(6,7,1,2,'Two',4),(7,7,1,1,'One',4);
        INSERT INTO movie_metadata(id,tmdb_id,imdb_id,title,year,runtime,genres_json)
          VALUES(9,83,'tt1234567','Film <A> & B',2023,88,'["Arts & Crafts"]');
    "#).await?;
    c.execute(
        "INSERT INTO movies(id,metadata_id,path)VALUES(7,9,?)",
        [movie.to_str().unwrap()],
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn approved_exports_are_scoped_parseable_and_preserve_existing_files() -> Result<(), Error> {
    let f = Fixture::new().await?;
    library(&f).await?;
    for (domain, consumer, root, relative) in [
        ("tv", "plex", 1, "tv/Show/.plexmatch"),
        ("movies", "mediabrowser", 2, "movies/Film/movie.xml"),
    ] {
        let file = f.dir.join(relative);
        let preview = format!("/{consumer}/preview");
        let write = format!("/{consumer}/write");
        let mut target = json!({"library_id":7,"root_folder_id":root,"revision":1});
        f.call("POST", domain, &preview, target.clone(), 409).await;
        f.call(
            "PUT",
            domain,
            &format!("/{consumer}"),
            json!({"enabled":true,"episode_mappings":domain=="tv","revision":1}),
            200,
        )
        .await;
        target["revision"] = json!(2);
        let mut wrong = target.clone();
        wrong["root_folder_id"] = json!(3 - root);
        f.call("POST", domain, &preview, wrong, 404).await;
        let body = f.call("POST", domain, &preview, target.clone(), 200).await;
        assert_eq!(body["unchanged"], false);
        assert!(!file.exists());
        let request = json!({"target":target,"proof":body["proof"]});
        f.call(
            "POST",
            domain,
            &write,
            json!({"target":target,"proof":"a".repeat(64)}),
            409,
        )
        .await;
        let created = f.call("POST", domain, &write, request.clone(), 200).await;
        assert_eq!(created["created"], true);
        let bytes = fs::read_to_string(&file)?;
        assert_eq!(body["content"], bytes);
        if domain == "tv" {
            assert_eq!(
                bytes,
                "Title: Example\nYear: 2024\nTvdbId: 99\nEpisode: S01E01-E02: Season 1/two.mkv\n"
            );
        } else {
            let xml = roxmltree::Document::parse(&bytes)?;
            assert_eq!(xml.root_element().tag_name().name(), "Movie");
            for (key, value) in [
                ("LocalTitle", "Film <A> & B"),
                ("Genre", "Arts & Crafts"),
                ("RunningTime", "88"),
                ("IMDB", "tt1234567"),
            ] {
                assert_eq!(
                    xml.descendants()
                        .find(|n| n.has_tag_name(key))
                        .and_then(|n| n.text()),
                    Some(value)
                );
            }
        }
        let again = f.call("POST", domain, &preview, target.clone(), 200).await;
        assert_eq!(again["unchanged"], true);
        let outcome = f
            .call(
                "POST",
                domain,
                &write,
                json!({"target":target,"proof":again["proof"]}),
                200,
            )
            .await;
        assert_eq!(outcome["created"], false);
        fs::write(&file, "operator content")?;
        f.call("POST", domain, &write, request, 409).await;
        assert_eq!(fs::read_to_string(file)?, "operator content");
    }
    Ok(())
}

#[tokio::test]
async fn path_substitution_edited_content_and_disabled_policy_invalidate_preview()
-> Result<(), Error> {
    let f = Fixture::new().await?;
    library(&f).await?;
    let target = json!({"library_id":7,"root_folder_id":1,"revision":2});
    f.call(
        "PUT",
        "tv",
        "/plex",
        json!({"enabled":true,"episode_mappings":false,"revision":1}),
        200,
    )
    .await;
    let preview = f
        .call("POST", "tv", "/plex/preview", target.clone(), 200)
        .await;
    assert!(!preview["content"].as_str().unwrap().contains("Episode:"));
    let request = json!({"target":target,"proof":preview["proof"]});
    let path = f.dir.join("tv/Show");
    let original = f.dir.join("tv/offline");
    fs::rename(&path, &original)?;
    std::os::unix::fs::symlink(&original, &path)?;
    f.call("POST", "tv", "/plex/write", request.clone(), 409)
        .await;
    fs::remove_file(&path)?;
    fs::create_dir(&path)?;
    f.call("POST", "tv", "/plex/write", request.clone(), 409)
        .await;
    assert!(!path.join(".plexmatch").exists());
    fs::remove_dir(&path)?;
    fs::rename(&original, &path)?;
    let witness = f.dir.join("operator-private");
    fs::write(&witness, "other")?;
    std::os::unix::fs::symlink(&witness, path.join(".plexmatch"))?;
    f.call("POST", "tv", "/plex/write", request.clone(), 409)
        .await;
    assert_eq!(fs::read_to_string(&witness)?, "other");
    fs::remove_file(path.join(".plexmatch"))?;
    let c = f.db.connect().await?;
    c.execute("UPDATE series SET title='Edited' WHERE id=7", ())
        .await?;
    f.call("POST", "tv", "/plex/write", request.clone(), 409)
        .await;
    c.execute("UPDATE series SET title='Example' WHERE id=7", ())
        .await?;
    f.call(
        "PUT",
        "tv",
        "/plex",
        json!({"enabled":false,"episode_mappings":false,"revision":2}),
        200,
    )
    .await;
    f.call("POST", "tv", "/plex/write", request, 409).await;
    assert!(!path.join(".plexmatch").exists());
    Ok(())
}

#[tokio::test]
async fn file_bound_formats_preserve_owner_and_conflicting_xml() -> Result<(), Error> {
    let f = Fixture::new().await?;
    library(&f).await?;
    let c = f.db.connect().await?;
    let ep = f.dir.join("tv/Show/Season 1/one.mkv");
    let film = f.dir.join("movies/Film/Feature.mkv");
    for path in [&ep, &film] {
        fs::write(path, "media fixture")?;
    }
    c.execute(
        "INSERT INTO episode_files(id,series_id,path)VALUES(8,7,?)",
        [ep.to_str().unwrap()],
    )
    .await?;
    c.execute(
        "INSERT INTO movie_files(id,movie_id,path)VALUES(8,7,?)",
        [film.to_str().unwrap()],
    )
    .await?;
    for (domain, root) in [("tv", 1), ("movies", 2)] {
        for implementation in ["kodi", "wdtv", "roksbox"] {
            f.call(
                "PUT",
                domain,
                &format!("/{implementation}"),
                json!({"revision":1,"enabled":true,"episode_mappings":false}),
                200,
            )
            .await;
        }
        let mut target = json!({"library_id":7,"root_folder_id":root,"revision":2});
        let standalone = f
            .call("POST", domain, "/kodi/preview", target.clone(), 200)
            .await;
        let tv = domain == "tv";
        assert_eq!(
            standalone["file_name"],
            if tv { "tvshow.nfo" } else { "movie.nfo" }
        );
        let standalone_xml = roxmltree::Document::parse(standalone["content"].as_str().unwrap())?;
        assert_eq!(
            standalone_xml.root_element().tag_name().name(),
            if tv { "tvshow" } else { "movie" }
        );
        if tv {
            target["episode_id"] = json!(7);
            // The existing file represents two episodes. Refuse to describe
            // only one of its occupants until they have separate files.
            f.call("POST", domain, "/kodi/preview", target.clone(), 409)
                .await;
            c.execute(
                "UPDATE episodes SET episode_file_id=8,overview='A & B' WHERE id=7",
                (),
            )
            .await?;
        } else {
            target["use_movie_filename"] = json!(true);
        }
        let parent = if tv {
            f.dir.join("tv/Show")
        } else {
            f.dir.join("movies/Film")
        };
        let stem = if tv { "Season 1/one" } else { "Feature" };
        for (key, ext, element) in [
            ("kodi", "nfo", if tv { "episodedetails" } else { "movie" }),
            ("wdtv", "xml", "details"),
            ("roksbox", "xml", "video"),
        ] {
            if !tv && key != "kodi" {
                target.as_object_mut().unwrap().remove("use_movie_filename");
            }
            let route = format!("/{key}/preview");
            let file = parent.join(format!("{stem}.{ext}"));
            if key == "roksbox" {
                let existing = fs::read(&file)?;
                f.call("POST", domain, &route, target.clone(), 409).await;
                assert_eq!(fs::read(&file)?, existing);
                fs::remove_file(&file)?;
            }
            let preview = f.call("POST", domain, &route, target.clone(), 200).await;
            assert_eq!(preview["file_name"], format!("{stem}.{ext}"));
            let request = json!({"target":target,"proof":preview["proof"]});
            let write = format!("/{key}/write");
            if tv && key == "kodi" {
                fs::write(&ep, "changed media fixture")?;
                f.call("POST", domain, &write, request, 409).await;
                assert!(!file.exists());
                let refreshed = f.call("POST", domain, &route, target.clone(), 200).await;
                f.call(
                    "POST",
                    domain,
                    &write,
                    json!({"target":target,"proof":refreshed["proof"]}),
                    200,
                )
                .await;
            } else {
                f.call("POST", domain, &write, request, 200).await;
            }
            let bytes = fs::read_to_string(file)?;
            assert_eq!(preview["content"], bytes);
            let xml = roxmltree::Document::parse(&bytes)?;
            assert_eq!(xml.root_element().tag_name().name(), element);
            if tv {
                assert!(bytes.contains("A &amp; B"));
            } else {
                assert!(bytes.contains("Film &lt;A&gt; &amp; B"));
            }
        }
    }
    assert_eq!(fs::read_to_string(ep)?, "changed media fixture");
    assert_eq!(fs::read_to_string(film)?, "media fixture");
    Ok(())
}

#[tokio::test]
async fn format_upgrade_preserves_prior_revisions_and_opt_in() -> Result<(), Error> {
    let db = libsql::Builder::new_local(":memory:").build().await?;
    let c = db.connect()?;
    c.execute_batch(include_str!("../../migrations/0121_metadata_consumers.sql"))
        .await?;
    c.execute("UPDATE metadata_consumers SET enabled=1,episode_mappings=1,revision=7 WHERE implementation='plex'",()).await?;
    c.execute_batch(include_str!(
        "../../migrations/0122_metadata_consumer_formats.sql"
    ))
    .await?;
    let row=c.query("SELECT count(*),sum(enabled),sum(episode_mappings),sum(revision) FROM metadata_consumers",()).await?.next().await?.unwrap();
    assert_eq!(
        (
            row.get::<i64>(0)?,
            row.get::<i64>(1)?,
            row.get::<i64>(2)?,
            row.get::<i64>(3)?
        ),
        (8, 1, 1, 14)
    );
    assert!(
        c.execute(
            "UPDATE metadata_consumers SET episode_mappings=1 WHERE implementation='kodi'",
            ()
        )
        .await
        .is_err()
    );
    Ok(())
}
