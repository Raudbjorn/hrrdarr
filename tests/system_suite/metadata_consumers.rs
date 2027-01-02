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
        // Every writer lists the options it offers with Sonarr's or Radarr's defaults.
        let options = |key: &str| match (domain, key) {
            ("tv", "plex") => json!({"plex_match_file":true}),
            ("tv", "kodi") => {
                json!({"series_metadata":true,"series_episode_guide":false,"series_url":false,"episode_image_thumb":false,"episode_metadata":true,"series_images":true,"season_images":true,"episode_images":true})
            }
            ("tv", _) => {
                json!({"episode_metadata":true,"series_images":true,"season_images":true,"episode_images":true})
            }
            (_, "mediabrowser") => json!({"movie_metadata":true}),
            (_, "kodi") => {
                json!({"movie_metadata":true,"movie_metadata_language":1,"movie_nfo":false,"movie_url":false,"collection_name":true,"movie_images":true,"certification_country":"global"})
            }
            _ => {
                json!({"movie_metadata":true,"movie_images":true,"certification_country":"global"})
            }
        };
        let expected:Vec<_>=[name,"kodi","wdtv","roksbox"].iter().map(|key|json!({"implementation":key,"enabled":false,"episode_mappings":false,"options":options(key),"revision":1})).collect();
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
        INSERT INTO movie_metadata(id,tmdb_id,imdb_id,title,year,runtime,genres_json,overview,certification)
          VALUES(9,83,'tt1234567','Film <A> & B',2023,88,'["Arts & Crafts"]','C < D & E','PG-13');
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
    f.db.connect().await?.execute_batch(r#"
        UPDATE series SET imdb_id='tt1234567' WHERE id=7;
        INSERT INTO library_settings(media_type,movie_id,added) VALUES('movies',7,'2024-02-29T17:08:09Z');
        UPDATE movie_metadata SET ratings_json='[{"source":"imdb","value":9,"votes":10},{"source":"tmdb","value":7.4,"votes":2}]' WHERE id=9;
    "#).await?;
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
                "Title: Example\nYear: 2024\nTvdbId: 99\nImdbId: tt1234567\nEpisode: S01E01-E02: Season 1/two.mkv\n"
            );
        } else {
            let xml = roxmltree::Document::parse(&bytes)?;
            assert_eq!(xml.root_element().tag_name().name(), "Movie");
            for (key, value) in [
                ("LocalTitle", "Film <A> & B"),
                ("Rating", "7.4"),
                ("Added", "02/29/2024 17:08:09 PM"),
                ("Genre", "Arts & Crafts"),
                ("RunningTime", "88"),
                ("Overview", "C < D & E"),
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
async fn plex_maps_shared_specials_and_cross_season_files() -> Result<(), Error> {
    let f = Fixture::new().await?;
    library(&f).await?;
    let c = f.db.connect().await?;
    c.execute_batch(
        "INSERT INTO seasons(series_id,number) VALUES(7,0),(7,2);
         INSERT INTO episodes(series_id,season,number,title,episode_file_id) VALUES(7,2,3,'Three',4);",
    )
    .await?;
    f.call(
        "PUT",
        "tv",
        "/plex",
        json!({"enabled":true,"episode_mappings":true,"revision":1}),
        200,
    )
    .await;
    for expected in ["S01E01-E02-E03", "SP04"] {
        let preview = f
            .call(
                "POST",
                "tv",
                "/plex/preview",
                json!({"library_id":7,"root_folder_id":1,"revision":2}),
                200,
            )
            .await;
        assert_eq!(
            preview["content"],
            format!(
                "Title: Example\nYear: 2024\nTvdbId: 99\nEpisode: {expected}: Season 1/two.mkv\n"
            )
        );
        if expected == "S01E01-E02-E03" {
            c.execute(
                "UPDATE episodes SET season=0,number=number+3 WHERE series_id=7",
                (),
            )
            .await?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn file_bound_formats_preserve_owner_and_conflicting_xml() -> Result<(), Error> {
    let f = Fixture::new().await?;
    library(&f).await?;
    let c = f.db.connect().await?;
    c.execute("UPDATE series SET overview='A < B & C',first_aired='2024-02-29',network='A & B',certification='TV-PG',rating=8.4,imdb_id='tt1234567',tmdb_id=41 WHERE id=7",()).await?;
    c.execute(
        r#"UPDATE series SET actors_json='[["A & B","<Lead>"],["C","Two"],["D","Three"],["E","Four"]]' WHERE id=7"#,
        (),
    )
    .await?;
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
    c.execute_batch(r#"
        UPDATE series SET tvmaze_id=32 WHERE id=7;
        UPDATE seasons SET title='First & only' WHERE series_id=7;
        UPDATE episodes SET credits_json='{"director":["Director"],"credits":["Writer"]}' WHERE series_id=7;
        UPDATE movie_metadata SET kodi_json='{"tagline":"Hello","countries":["Iceland"],"top250":121}' WHERE id=9;
        INSERT INTO tags(id,media_type,label) VALUES(71,'tv','family'),(72,'movies','classic');
        INSERT INTO series_tags(series_id,tag_id) VALUES(7,71);
        INSERT INTO movie_tags(movie_id,tag_id) VALUES(7,72);
        UPDATE movie_metadata SET ratings_json='[{"source":"imdb","value":7.8,"votes":12}]' WHERE id=9;
        INSERT INTO movie_credits(metadata_id,credit_tmdb_id,person_tmdb_id,person_name,character,credit_order,credit_type)
        VALUES(9,'abc',45,'A & B','<Lead>',0,'cast');
        INSERT INTO file_metadata(media_type,episode_file_id,media_info_json)
        VALUES('tv',4,'{"video_codec":"h264","width":1920,"height":1080,"video_bitrate":456,"video_fps":25,"scan_type":"Progressive","video_dynamic_range_type":"HDR10","runtime_ticks":600000000,"audio_streams":[{"format":"AAC","channels":2}],"subtitle_streams":[{"language":"en"}]}');
        INSERT INTO file_metadata(media_type,movie_file_id,media_info_json)
        VALUES('movies',8,'{"video_codec":"hevc","height":1080}');
    "#).await?;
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
        for (field, text) in [
            ("order", "0"),
            if tv {
                ("namedseason", "First & only")
            } else {
                ("tagline", "Hello")
            },
            if tv {
                ("studio", "A & B")
            } else {
                ("country", "Iceland")
            },
            ("name", "A & B"),
            ("role", "<Lead>"),
            ("tag", if tv { "family" } else { "classic" }),
        ] {
            assert!(
                standalone_xml
                    .descendants()
                    .any(|node| node.has_tag_name(field) && node.text() == Some(text)),
                "{field}"
            );
        }
        if tv {
            for (field, text) in [
                ("plot", "A < B & C"),
                ("premiered", "2024-02-29"),
                ("studio", "A & B"),
                ("mpaa", "TV-PG"),
                ("value", "8.4"),
            ] {
                assert!(
                    standalone_xml
                        .descendants()
                        .any(|node| node.has_tag_name(field) && node.text() == Some(text)),
                    "{field}"
                );
            }
            for (kind, value) in [("tvdb", "99"), ("imdb", "tt1234567"), ("tmdb", "41")] {
                let node = standalone_xml
                    .descendants()
                    .find(|node| {
                        node.has_tag_name("uniqueid") && node.attribute("type") == Some(kind)
                    })
                    .unwrap();
                assert_eq!(node.text(), Some(value));
                assert_eq!(node.attribute("default") == Some("true"), kind == "tvdb");
            }
            target["episode_id"] = json!(7);
            // Either occupant must select the complete file, in episode order rather than row ID order.
            fs::write(f.dir.join("tv/Show/Season 1/two.mkv"), "media fixture")?;
            for (writer, tag) in [
                ("kodi", "episodedetails"),
                ("wdtv", "details"),
                ("roksbox", "video"),
            ] {
                let route = format!("/{writer}/preview");
                let mut other = target.clone();
                other["episode_id"] = json!(6);
                let first = f.call("POST", domain, &route, target.clone(), 200).await;
                let second = f.call("POST", domain, &route, other, 200).await;
                assert_eq!(first["content"], second["content"]);
                let wrapped = format!(
                    "<fragments>{}</fragments>",
                    first["content"].as_str().unwrap()
                );
                let parsed = roxmltree::Document::parse(&wrapped)?;
                for fragment in parsed.root_element().children().filter(|n| n.is_element()) {
                    let field = |name: &str| {
                        fragment
                            .children()
                            .find(|n| n.has_tag_name(name))
                            .and_then(|n| n.text())
                    };
                    if writer == "kodi" {
                        for (name, text) in [
                            ("aspect", "1.7778"),
                            ("bitrate", "456"),
                            ("framerate", "25"),
                            ("scantype", "Progressive"),
                            ("hdrtype", "HDR10"),
                            ("duration", "1"),
                            ("director", "Director"),
                            ("credits", "Writer"),
                            ("codec", "h264"),
                            ("codec", "AAC"),
                            ("language", "en"),
                            ("watched", "false"),
                        ] {
                            assert!(
                                fragment
                                    .descendants()
                                    .any(|n| n.has_tag_name(name) && n.text() == Some(text)),
                                "{name}"
                            );
                        }
                    }
                    if writer == "wdtv" {
                        assert_eq!(
                            field("actor"),
                            Some("A & B - <Lead> / C - Two / D - Three / E - Four")
                        );
                    } else if writer == "roksbox" {
                        assert_eq!(
                            field("actors"),
                            Some("A & B - <Lead> , C - Two , D - Three")
                        );
                        assert_eq!(field("mpaa"), Some("TV-PG"));
                    }
                }
                let titles: Vec<_> = parsed
                    .root_element()
                    .children()
                    .filter(|e| e.has_tag_name(tag))
                    .map(|e| {
                        e.children()
                            .find(|n| n.has_tag_name("title"))
                            .unwrap()
                            .text()
                            .unwrap()
                    })
                    .collect();
                assert_eq!(titles.len(), 2);
                assert!(
                    titles[0].ends_with("One") && titles[1].ends_with("Two"),
                    "{writer} {titles:?}"
                );
            }
            c.execute("UPDATE series SET certification=NULL WHERE id=7", ())
                .await?;
            c.execute(
                "UPDATE episodes SET episode_file_id=8,overview='A & B' WHERE id=7",
                (),
            )
            .await?;
        } else {
            // Both Kodi filename modes describe the same movie.
            for (name, text) in [("codec", "hevc"), ("votes", "12"), ("value", "7.8")] {
                assert!(
                    standalone_xml
                        .descendants()
                        .any(|n| n.has_tag_name(name) && n.text() == Some(text)),
                    "{name}"
                );
            }
            assert!(
                standalone_xml
                    .descendants()
                    .any(|n| n.has_tag_name("plot") && n.text() == Some("C < D & E"))
            );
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
                if key == "roksbox" {
                    assert!(bytes.contains("<mpaa>UNRATED</mpaa>"));
                }
            } else {
                assert!(bytes.contains("Film &lt;A&gt; &amp; B"));
                let field = |tag: &str| {
                    xml.descendants()
                        .find(|n| n.has_tag_name(tag))
                        .and_then(|n| n.text())
                };
                let summary = match key {
                    "kodi" => "plot",
                    "wdtv" => "overview",
                    _ => "description",
                };
                assert_eq!(field(summary), Some("C < D & E"));
                if key == "roksbox" {
                    assert_eq!(field("mpaa"), Some("PG-13"));
                    assert_eq!(field("year"), Some("2023"));
                    assert_eq!(field("length"), Some("88"));
                }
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

/// A metadata refresh of `owner` that succeeded, as the command worker records it.
async fn refreshed(f: &Fixture, domain: &str, owner: i64) -> Result<(), Error> {
    let id = uuid::Uuid::new_v4().to_string();
    let (name, column, external, metadata) = if domain == "tv" {
        ("refresh_series", "series_id", 99, None)
    } else {
        ("refresh_movie", "movie_id", 83, Some(9))
    };
    let c = f.db.connect().await?;
    c.execute(
        &format!("INSERT INTO metadata_refresh_commands(id,name,media_type,{column},external_id,metadata_id,next_attempt_at,created_at)
         VALUES(?,?,?,?,?,?,0,0)"),
        libsql::params![id.clone(), name, domain, owner, external, metadata],
    )
    .await?;
    c.execute(
        "UPDATE metadata_refresh_commands SET status='running',attempts=1,started_at=0 WHERE id=?",
        [id.clone()],
    )
    .await?;
    c.execute(
        "UPDATE metadata_refresh_commands SET status='succeeded',completed_at=1 WHERE id=?",
        [id],
    )
    .await?;
    Ok(())
}
async fn run(f: &Fixture) -> bool {
    metadata_consumers::sidecars::execute_due(&f.db, None)
        .await
        .unwrap()
}
async fn job(f: &Fixture, domain: &str) -> Option<(String, Option<String>, Option<String>)> {
    let c = f.db.connect().await.unwrap();
    let mut rows = c
        .query(
            "SELECT state,last_error,last_path FROM metadata_write_jobs WHERE media_type=? AND owner_id=7",
            [domain],
        )
        .await
        .unwrap();
    let r = rows.next().await.unwrap()?;
    Some((r.get(0).unwrap(), r.get(1).unwrap(), r.get(2).unwrap()))
}

#[tokio::test]
async fn only_an_absent_title_without_files_under_a_reachable_root_is_skipped() -> Result<(), Error>
{
    for (domain, writer, title, document) in [
        ("tv", "kodi", "Show", "tvshow.nfo"),
        ("movies", "mediabrowser", "Film", "movie.xml"),
    ] {
        let f = Fixture::new().await?;
        library(&f).await?;
        let c = f.db.connect().await?;
        f.call(
            "PUT",
            domain,
            &format!("/{writer}"),
            json!({"enabled":true,"episode_mappings":false,"revision":1}),
            200,
        )
        .await;
        let root = f.dir.join(domain);
        let folder = root.join(title);
        fs::remove_dir_all(&folder)?;
        if domain == "tv" {
            // The existing episode file record makes a missing folder a storage failure.
            refreshed(&f, domain, 7).await?;
            assert!(run(&f).await);
            assert_eq!(
                job(&f, domain).await.unwrap().1.as_deref(),
                Some("metadata_consumer_filesystem_unavailable")
            );
            c.execute_batch("UPDATE episodes SET episode_file_id=NULL; DELETE FROM episode_files;")
                .await?;
        }
        refreshed(&f, domain, 7).await?;
        assert!(run(&f).await);
        assert_eq!(job(&f, domain).await, None);
        assert!(!folder.exists());

        // A later event can write even when the new directory is still empty.
        fs::create_dir(&folder)?;
        refreshed(&f, domain, 7).await?;
        assert!(run(&f).await);
        assert!(folder.join(document).is_file());

        fs::remove_dir_all(&root)?;
        refreshed(&f, domain, 7).await?;
        assert!(run(&f).await);
        assert_eq!(
            job(&f, domain).await.unwrap().1.as_deref(),
            Some("metadata_consumer_filesystem_unavailable")
        );
    }
    Ok(())
}

#[tokio::test]
async fn refreshes_write_enabled_sidecars_and_keep_only_their_own_files_current()
-> Result<(), Error> {
    use std::os::unix::fs::MetadataExt;
    let f = Fixture::new().await?;
    library(&f).await?;
    let show = f.dir.join("tv/Show");
    let c = f.db.connect().await?;
    c.execute(
        "INSERT INTO episode_files(id,series_id,path)VALUES(5,7,?)",
        [show.join("Season 1/three.mkv").to_str().unwrap()],
    )
    .await?;
    c.execute("INSERT INTO episodes(id,series_id,season,number,title,overview,episode_file_id)VALUES(8,7,1,3,'Three','Plot & more',5)", ()).await?;
    fs::write(show.join("Season 1/two.mkv"), b"media")?;
    fs::write(show.join("Season 1/three.mkv"), b"media")?;

    // Enabling writes nothing, and a refresh with no consumer enabled queues nothing.
    refreshed(&f, "tv", 7).await?;
    assert_eq!(job(&f, "tv").await, None);
    for consumer in ["plex", "kodi"] {
        f.call(
            "PUT",
            "tv",
            &format!("/{consumer}"),
            json!({"enabled":true,"episode_mappings":false,"revision":1}),
            200,
        )
        .await;
    }
    assert!(!run(&f).await);
    assert!(!show.join(".plexmatch").exists());

    refreshed(&f, "tv", 7).await?;
    assert_eq!(
        f.call("GET", "tv", "", Value::Null, 200).await["jobs"]["pending"],
        1
    );
    assert!(run(&f).await);
    assert_eq!(
        fs::read_to_string(show.join(".plexmatch"))?,
        "Title: Example\nYear: 2024\nTvdbId: 99\n"
    );
    let nfo = show.join("tvshow.nfo");
    let tvshow = roxmltree::Document::parse(&fs::read_to_string(&nfo)?)?
        .descendants()
        .find(|n| n.has_tag_name("title"))
        .and_then(|n| n.text().map(str::to_owned));
    assert_eq!(tvshow.as_deref(), Some("Example"));
    let episode = fs::read_to_string(show.join("Season 1/three.nfo"))?;
    let xml = roxmltree::Document::parse(&episode)?;
    assert_eq!(
        xml.descendants()
            .find(|n| n.has_tag_name("plot"))
            .and_then(|n| n.text()),
        Some("Plot & more")
    );
    // WDTV and Roksbox are disabled: no output.
    assert!(!show.join("Season 1/three.xml").exists());
    // The two occupants now share one updatable sidecar. A repeat pass must leave current files alone.
    let pair = show.join("Season 1/two.nfo");
    assert_eq!(
        fs::read_to_string(&pair)?
            .matches("<episodedetails>")
            .count(),
        2
    );
    assert_eq!(job(&f, "tv").await, None);
    let before = fs::metadata(&nfo)?;
    refreshed(&f, "tv", 7).await?;
    assert!(run(&f).await);
    let after = fs::metadata(&nfo)?;
    assert_eq!(
        (before.ino(), before.mtime_nsec()),
        (after.ino(), after.mtime_nsec())
    );

    // A changed title replaces hrrdarr's own files.
    c.execute("UPDATE series SET title='Renamed' WHERE id=7", ())
        .await?;
    c.execute("DELETE FROM episodes WHERE id=6", ()).await?;
    refreshed(&f, "tv", 7).await?;
    assert!(run(&f).await);
    assert!(fs::read_to_string(&nfo)?.contains("<title>Renamed</title>"));
    assert!(fs::read_to_string(show.join(".plexmatch"))?.starts_with("Title: Renamed\n"));
    // Losing one occupant must also remove its old fragment.
    let remaining = fs::read_to_string(&pair)?;
    assert!(remaining.contains("<title>One</title>") && !remaining.contains("<title>Two</title>"));
    assert_eq!(job(&f, "tv").await, None);
    let names: Vec<_> = fs::read_dir(&show)?
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.contains("hrrdarr"))
        .collect();
    assert!(names.is_empty(), "{names:?}");

    // An edit makes the file the user's: it is kept, the job fails visibly, and the other
    // documents still follow the catalog.
    fs::write(&nfo, "<tvshow><title>Mine</title></tvshow>\n")?;
    c.execute("UPDATE series SET title='Third' WHERE id=7", ())
        .await?;
    refreshed(&f, "tv", 7).await?;
    assert!(run(&f).await);
    assert_eq!(
        fs::read_to_string(&nfo)?,
        "<tvshow><title>Mine</title></tvshow>\n"
    );
    assert!(fs::read_to_string(show.join(".plexmatch"))?.starts_with("Title: Third\n"));
    let (state, error, path) = job(&f, "tv").await.unwrap();
    assert_eq!(
        (state.as_str(), error.as_deref(), path.as_deref()),
        ("failed", Some("metadata_file_user_owned"), nfo.to_str())
    );
    // Use the actual user edit to exercise failure reporting and manual retry now that shared files work.
    let listed = f.call("GET", "tv", "", Value::Null, 200).await["jobs"].clone();
    assert_eq!(listed["pending"], 0);
    assert_eq!(listed["failed"][0]["title"], "Third");
    assert_eq!(listed["failed"][0]["error"], "metadata_file_user_owned");
    let retried = f
        .call("POST", "tv", "/retry", json!({"owner_id":7}), 200)
        .await;
    assert_eq!(retried["retried"], 1);
    assert_eq!(
        f.call("POST", "tv", "/retry", json!({}), 200).await["retried"],
        0
    );
    assert!(run(&f).await);
    assert_eq!(
        fs::read_to_string(&nfo)?,
        "<tvshow><title>Mine</title></tvshow>\n"
    );
    let owned: i64 = c
        .query(
            "SELECT count(*) FROM metadata_files WHERE path=?",
            [nfo.to_str().unwrap()],
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(owned, 0);

    // A write recorded as pending (interrupted before its record settled) still marks the file as
    // hrrdarr's: the next pass replaces it.
    let plexmatch = show.join(".plexmatch");
    c.execute(
        "UPDATE metadata_files SET pending_sha256=sha256,sha256=? WHERE path=?",
        libsql::params!["0".repeat(64), plexmatch.to_str().unwrap()],
    )
    .await?;
    c.execute("UPDATE series SET title='Fourth' WHERE id=7", ())
        .await?;
    refreshed(&f, "tv", 7).await?;
    assert!(run(&f).await);
    assert!(fs::read_to_string(&plexmatch)?.starts_with("Title: Fourth\n"));

    // A file already present before any write is never taken over.
    let movie = f.dir.join("movies/Film/movie.xml");
    fs::write(&movie, "operator content")?;
    f.call(
        "PUT",
        "movies",
        "/mediabrowser",
        json!({"enabled":true,"episode_mappings":false,"revision":1}),
        200,
    )
    .await;
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    assert_eq!(fs::read_to_string(&movie)?, "operator content");
    assert_eq!(
        job(&f, "movies").await.unwrap().1.as_deref(),
        Some("metadata_file_user_owned")
    );

    // Disabled consumers queue and write nothing.
    for (consumer, revision) in [("plex", 2), ("kodi", 2)] {
        f.call(
            "PUT",
            "tv",
            &format!("/{consumer}"),
            json!({"enabled":false,"episode_mappings":false,"revision":revision}),
            200,
        )
        .await;
    }
    c.execute("DELETE FROM metadata_write_jobs WHERE media_type='tv'", ())
        .await?;
    refreshed(&f, "tv", 7).await?;
    assert_eq!(job(&f, "tv").await, None);
    Ok(())
}

#[tokio::test]
async fn passes_out_of_time_resume_where_they_stopped_and_keep_the_first_failure()
-> Result<(), Error> {
    let f = Fixture::new().await?;
    library(&f).await?;
    let show = f.dir.join("tv/Show");
    let c = f.db.connect().await?;
    c.execute(
        "INSERT INTO episode_files(id,series_id,path)VALUES(5,7,?)",
        [show.join("Season 1/three.mkv").to_str().unwrap()],
    )
    .await?;
    c.execute(
        "INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)VALUES(8,7,1,3,'Three',5)",
        (),
    )
    .await?;
    fs::write(show.join("Season 1/two.mkv"), b"media")?;
    // A user-owned companion is a permanent refusal even when the shared file can be rendered.
    fs::write(show.join("Season 1/two.nfo"), b"user")?;
    fs::write(show.join("Season 1/three.mkv"), b"media")?;
    // The user's own three.nfo: the last pass fails there too, but the first failure (carried from
    // an earlier pass) is the one the job keeps.
    fs::write(show.join("Season 1/three.nfo"), b"user")?;
    for consumer in ["plex", "kodi"] {
        f.call(
            "PUT",
            "tv",
            &format!("/{consumer}"),
            json!({"enabled":true,"episode_mappings":false,"revision":1}),
            200,
        )
        .await;
    }
    refreshed(&f, "tv", 7).await?;
    // Four documents: .plexmatch, tvshow.nfo, the shared file's (refused) and three.nfo. A zero
    // budget handles one per pass.
    let mut passes = 0;
    let mut cursors = Vec::new();
    while job(&f, "tv")
        .await
        .is_some_and(|(state, ..)| state == "pending")
    {
        assert!(
            metadata_consumers::sidecars::execute_due_within(&f.db, Duration::ZERO, None)
                .await
                .unwrap()
        );
        passes += 1;
        assert!(passes <= 4, "no progress");
        let mut rows = c
            .query(
                "SELECT resume_consumer,resume_target FROM metadata_write_jobs WHERE media_type='tv'",
                (),
            )
            .await?;
        if let Some(r) = rows.next().await? {
            cursors.push((r.get::<i64>(0)?, r.get::<i64>(1)?));
        }
    }
    assert_eq!(passes, 4);
    // Plex's only document, then Kodi's series document and each episode file in turn.
    assert_eq!(&cursors[..3], &[(1, 0), (1, 1), (1, 2)]);
    for name in [".plexmatch", "tvshow.nfo", "Season 1/three.nfo"] {
        assert!(show.join(name).exists(), "{name}");
    }
    let (state, error, path) = job(&f, "tv").await.unwrap();
    assert_eq!(
        (state.as_str(), error.as_deref()),
        ("failed", Some("metadata_file_user_owned"))
    );
    assert!(path.unwrap().ends_with("Season 1/two.nfo"));
    Ok(())
}

/// Mode 000 makes a folder unreadable only without CAP_DAC_OVERRIDE; those checks skip under root.
fn privileged() -> bool {
    rustix::process::geteuid().is_root()
}
async fn count(c: &libsql::Connection, sql: &str) -> i64 {
    c.query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}

/// Records whose companion media file is `media` (bound, so any path is valid SQL).
async fn bound_to(c: &libsql::Connection, media: &std::path::Path) -> i64 {
    c.query(
        "SELECT count(*) FROM metadata_files WHERE media_path=?",
        [media.to_str().unwrap()],
    )
    .await
    .unwrap()
    .next()
    .await
    .unwrap()
    .unwrap()
    .get(0)
    .unwrap()
}

#[tokio::test]
async fn moves_renames_and_deletions_carry_or_retire_hrrdarr_files() -> Result<(), Error> {
    let f = Fixture::new().await?;
    library(&f).await?;
    let c = f.db.connect().await?;
    // Single-episode files only: two.mkv serves 1x01, three.mkv 1x03.
    let show = f.dir.join("tv/Show");
    c.execute("DELETE FROM episodes WHERE id=6", ()).await?;
    c.execute(
        "INSERT INTO episode_files(id,series_id,path)VALUES(5,7,?)",
        [show.join("Season 1/three.mkv").to_str().unwrap()],
    )
    .await?;
    c.execute(
        "INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)VALUES(8,7,1,3,'Three',5)",
        (),
    )
    .await?;
    fs::write(show.join("Season 1/two.mkv"), b"media")?;
    fs::write(show.join("Season 1/three.mkv"), b"media")?;
    for consumer in ["plex", "kodi", "wdtv"] {
        f.call(
            "PUT",
            "tv",
            &format!("/{consumer}"),
            json!({"enabled":true,"episode_mappings":consumer=="plex","revision":1}),
            200,
        )
        .await;
    }
    refreshed(&f, "tv", 7).await?;
    // A loaded machine can run a pass out of its time budget; the job then resumes.
    for _ in 0..10 {
        if job(&f, "tv").await.is_none() {
            break;
        }
        assert!(run(&f).await);
    }
    assert_eq!(job(&f, "tv").await, None);
    let recorded = count(&c, "SELECT count(*) FROM metadata_files").await;
    // .plexmatch, tvshow.nfo, and a Kodi .nfo plus a WDTV .xml per episode file.
    assert_eq!(recorded, 6);

    // A folder move carries the records, so the moved documents stay hrrdarr's and a changed title
    // replaces them in their new place.
    let moved = f.dir.join("tv/Moved");
    fs::rename(&show, &moved)?;
    let (old, new) = (
        show.to_str().unwrap().to_owned(),
        moved.to_str().unwrap().to_owned(),
    );
    c.execute(
        "UPDATE series SET path=?2,title='Moved' WHERE id=7 AND path=?1",
        libsql::params![old.clone(), new.clone()],
    )
    .await?;
    c.execute(
        "UPDATE episode_files SET path=?2||substr(path,length(?1)+1) WHERE series_id=7",
        libsql::params![old.clone(), new.clone()],
    )
    .await?;
    let under = c
        .query(
            "SELECT count(*) FROM metadata_files WHERE substr(path,1,length(?1))=?1",
            [format!("{new}/")],
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get::<i64>(0)?;
    assert_eq!(under, recorded);
    assert_eq!(
        count(&c, "SELECT count(*) FROM metadata_files WHERE media_path IS NOT NULL AND media_path NOT IN (SELECT path FROM episode_files)").await,
        0
    );
    assert_eq!(job(&f, "tv").await.map(|j| j.0).as_deref(), Some("pending"));
    assert!(run(&f).await);
    assert_eq!(job(&f, "tv").await, None);
    assert!(fs::read_to_string(moved.join("tvshow.nfo"))?.contains("<title>Moved</title>"));
    assert!(fs::read_to_string(moved.join(".plexmatch"))?.starts_with("Title: Moved\n"));

    // A file rename moves same-stem sidecars, .xml included, and journals each move; the records
    // follow, and the media file's documents are rewritten for its new name.
    let (from, to) = (
        moved.join("Season 1/three.mkv"),
        moved.join("Season 1/Three.mkv"),
    );
    let mut sidecars = Vec::new();
    for ext in ["nfo", "xml"] {
        let (a, b) = (
            moved.join(format!("Season 1/three.{ext}")),
            moved.join(format!("Season 1/Three.{ext}")),
        );
        fs::rename(&a, &b)?;
        sidecars.push(json!({"old":a.to_str().unwrap(),"new":b.to_str().unwrap(),"ident":{}}));
    }
    fs::rename(&from, &to)?;
    let command = uuid::Uuid::new_v4().to_string();
    c.execute(
        "INSERT INTO rename_commands(id,name,media_type,next_attempt_at,created_at)VALUES(?,'rename_files','tv',0,0)",
        [command.clone()],
    )
    .await?;
    c.execute(
        "INSERT INTO rename_items(id,command_id,kind,series_id,file_id,old_path,new_path,identity_json,sidecars_json)
         VALUES(1,?,'file',7,5,?,?,'{}',?)",
        libsql::params![
            command,
            from.to_str().unwrap(),
            to.to_str().unwrap(),
            Value::Array(sidecars).to_string()
        ],
    )
    .await?;
    c.execute(
        "UPDATE episode_files SET path=? WHERE id=5",
        [to.to_str().unwrap()],
    )
    .await?;
    c.execute("UPDATE rename_items SET state='committed' WHERE id=1", ())
        .await?;
    assert_eq!(bound_to(&c, &to).await, 2);
    c.execute("UPDATE episodes SET title='Renamed three' WHERE id=8", ())
        .await?;
    assert!(run(&f).await);
    assert_eq!(job(&f, "tv").await, None);
    assert!(fs::read_to_string(moved.join("Season 1/Three.nfo"))?.contains("Renamed three"));
    assert!(fs::read_to_string(moved.join(".plexmatch"))?.contains("Season 1/Three.mkv"));

    // Deleting a media file retires its documents: hrrdarr's are removed, an edited one is kept.
    fs::write(moved.join("Season 1/Three.xml"), "<details>mine</details>")?;
    c.execute(
        "UPDATE episodes SET episode_file_id=NULL WHERE episode_file_id=5",
        (),
    )
    .await?;
    c.execute("DELETE FROM episode_files WHERE id=5", ())
        .await?;
    assert_eq!(
        count(&c, "SELECT count(*) FROM metadata_files WHERE retired=1").await,
        2
    );
    assert!(run(&f).await);
    assert!(!moved.join("Season 1/Three.nfo").exists());
    assert_eq!(
        fs::read_to_string(moved.join("Season 1/Three.xml"))?,
        "<details>mine</details>"
    );
    assert_eq!(
        count(&c, "SELECT count(*) FROM metadata_files WHERE retired=1").await,
        0
    );

    // A deletion whose path is back in the library before removal (a rescan replaced the record)
    // keeps its documents.
    let two = moved.join("Season 1/two.mkv");
    c.execute(
        "UPDATE episodes SET episode_file_id=NULL WHERE episode_file_id=4",
        (),
    )
    .await?;
    c.execute("DELETE FROM episode_files WHERE id=4", ())
        .await?;
    c.execute(
        "INSERT INTO episode_files(id,series_id,path)VALUES(6,7,?)",
        [two.to_str().unwrap()],
    )
    .await?;
    c.execute("UPDATE episodes SET episode_file_id=6 WHERE id=7", ())
        .await?;
    run(&f).await;
    assert!(moved.join("Season 1/two.nfo").exists());
    assert_eq!(
        count(&c, "SELECT count(*) FROM metadata_files WHERE retired=1").await,
        0
    );
    Ok(())
}

/// A movie with one file and the Kodi writer enabled; returns the movie file path.
async fn kodi_movie(f: &Fixture) -> Result<PathBuf, Error> {
    library(f).await?;
    let film = f.dir.join("movies/Film/Feature.mkv");
    fs::write(&film, "media fixture")?;
    f.db.connect()
        .await?
        .execute(
            "INSERT INTO movie_files(id,movie_id,path)VALUES(8,7,?)",
            [film.to_str().unwrap()],
        )
        .await?;
    f.call(
        "PUT",
        "movies",
        "/kodi",
        json!({"enabled":true,"episode_mappings":false,"revision":1}),
        200,
    )
    .await;
    Ok(film)
}
async fn retitled(f: &Fixture, title: &str) -> Result<(), Error> {
    f.db.connect()
        .await?
        .execute("UPDATE movie_metadata SET title=? WHERE id=9", [title])
        .await?;
    refreshed(f, "movies", 7).await
}

/// An automatic pass never takes over a file it did not write, even one identical to its render:
/// only an explicit export adopts such a file. When the render later changes, the file is the
/// user's and the write fails visibly instead of replacing it.
#[tokio::test]
async fn automatic_passes_leave_an_identical_unrecorded_file_to_the_user() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let nfo = f.dir.join("movies/Film/Feature.nfo");
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    let rendered = fs::read_to_string(&nfo)?;
    let c = f.db.connect().await?;
    c.execute("DELETE FROM metadata_files", ()).await?;
    // A first attempt that cannot read the folder claims nothing, so no later recovery can promote
    // a hash onto the user's file.
    if !privileged() {
        use std::os::unix::fs::PermissionsExt;
        let folder = f.dir.join("movies/Film");
        refreshed(&f, "movies", 7).await?;
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o000))?;
        let blocked = run(&f).await;
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755))?;
        assert!(blocked);
        assert_eq!(
            job(&f, "movies").await.and_then(|j| j.1).as_deref(),
            Some("metadata_consumer_filesystem_unavailable")
        );
        assert_eq!(count(&c, "SELECT count(*) FROM metadata_files").await, 0);
        c.execute("UPDATE metadata_write_jobs SET next_attempt_at=0", ())
            .await?;
    }
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    assert_eq!(job(&f, "movies").await, None);
    assert_eq!(count(&c, "SELECT count(*) FROM metadata_files").await, 0);
    retitled(&f, "Other").await?;
    assert!(run(&f).await);
    let (state, error, _) = job(&f, "movies").await.unwrap();
    assert_eq!(
        (state.as_str(), error.as_deref()),
        ("failed", Some("metadata_file_user_owned"))
    );
    assert_eq!(fs::read_to_string(&nfo)?, rendered);
    Ok(())
}

/// A write interrupted after its bytes landed leaves the new hash pending. The next write settles
/// which hash is on disk before recording its own, so that landed write stays hrrdarr's even when
/// the next write does not finish either (here: its media file is briefly missing).
#[tokio::test]
async fn an_interrupted_write_stays_ours_through_a_second_unfinished_write() -> Result<(), Error> {
    let f = Fixture::new().await?;
    let film = kodi_movie(&f).await?;
    let nfo = f.dir.join("movies/Film/Feature.nfo");
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    // A completed write, then the record rewound to "old hash written, landed hash pending",
    // the state a write interrupted after its bytes landed leaves.
    let c = f.db.connect().await?;
    let before = fs::read_to_string(&nfo)?;
    retitled(&f, "Landed").await?;
    assert!(run(&f).await);
    let landed = fs::read_to_string(&nfo)?;
    assert!(landed.contains("Landed") && landed != before);
    c.execute(
        "UPDATE metadata_files SET pending_sha256=sha256,sha256=?",
        [metadata_hash(&before)],
    )
    .await?;
    // The next write cannot finish: the media file is gone from disk for now.
    fs::rename(&film, f.dir.join("away.mkv"))?;
    retitled(&f, "Unfinished").await?;
    assert!(run(&f).await);
    assert_eq!(job(&f, "movies").await, None);
    fs::rename(f.dir.join("away.mkv"), &film)?;
    retitled(&f, "Final").await?;
    assert!(run(&f).await);
    assert_eq!(job(&f, "movies").await, None);
    assert!(fs::read_to_string(&nfo)?.contains("Final"));
    Ok(())
}
fn metadata_hash(content: &str) -> String {
    ring::digest::digest(&ring::digest::SHA256, content.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// An explicit Kodi export defaults to `movie.nfo` and adopts it; automatic passes keep that file
/// current next to the file-named document they write themselves.
#[tokio::test]
async fn an_adopted_movie_nfo_is_kept_current() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let target = json!({"library_id":7,"root_folder_id":2,"revision":2});
    let preview = f
        .call("POST", "movies", "/kodi/preview", target.clone(), 200)
        .await;
    assert_eq!(preview["file_name"], "movie.nfo");
    f.call(
        "POST",
        "movies",
        "/kodi/write",
        json!({"target":target,"proof":preview["proof"]}),
        200,
    )
    .await;
    retitled(&f, "Current").await?;
    assert!(run(&f).await);
    assert_eq!(job(&f, "movies").await, None);
    for name in ["movie.nfo", "Feature.nfo"] {
        assert!(
            fs::read_to_string(f.dir.join("movies/Film").join(name))?.contains("Current"),
            "{name}"
        );
    }
    Ok(())
}

/// A transient error after a partial pass carried a permanent failure starts the retry over, so
/// the failed document is met again and the job still ends failed instead of quietly succeeding.
#[tokio::test]
async fn a_transient_retry_keeps_a_failure_an_earlier_partial_pass_carried() -> Result<(), Error> {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new().await?;
    library(&f).await?;
    let show = f.dir.join("tv/Show");
    let c = f.db.connect().await?;
    c.execute(
        "INSERT INTO episode_files(id,series_id,path)VALUES(5,7,?)",
        [show.join("Season 1/three.mkv").to_str().unwrap()],
    )
    .await?;
    c.execute(
        "INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)VALUES(8,7,1,3,'Three',5)",
        (),
    )
    .await?;
    fs::write(show.join("Season 1/two.mkv"), b"media")?;
    // A user-owned companion is a permanent refusal even when the shared file can be rendered.
    fs::write(show.join("Season 1/two.nfo"), b"user")?;
    fs::write(show.join("Season 1/three.mkv"), b"media")?;
    f.call(
        "PUT",
        "tv",
        "/kodi",
        json!({"enabled":true,"episode_mappings":false,"revision":1}),
        200,
    )
    .await;
    refreshed(&f, "tv", 7).await?;
    // tvshow.nfo, then the shared file's document (refused, carried), one per zero-budget pass.
    for _ in 0..2 {
        assert!(
            metadata_consumers::sidecars::execute_due_within(&f.db, Duration::ZERO, None)
                .await
                .unwrap()
        );
    }
    let (state, error, _) = job(&f, "tv").await.unwrap();
    assert_eq!(
        (state.as_str(), error.as_deref()),
        ("pending", Some("metadata_file_user_owned"))
    );
    // three.nfo meets an unreachable folder: a transient error with a backoff.
    if privileged() {
        return Ok(());
    }
    fs::set_permissions(&show, fs::Permissions::from_mode(0o000))?;
    let transient =
        metadata_consumers::sidecars::execute_due_within(&f.db, Duration::ZERO, None).await;
    fs::set_permissions(&show, fs::Permissions::from_mode(0o755))?;
    assert!(transient.unwrap());
    let (state, error, _) = job(&f, "tv").await.unwrap();
    assert_eq!(
        (state.as_str(), error.as_deref()),
        ("pending", Some("metadata_consumer_filesystem_unavailable"))
    );
    c.execute("UPDATE metadata_write_jobs SET next_attempt_at=0", ())
        .await?;
    let mut passes = 0;
    while job(&f, "tv")
        .await
        .is_some_and(|(state, ..)| state == "pending")
    {
        assert!(run(&f).await);
        passes += 1;
        assert!(passes <= 4, "no progress");
    }
    assert!(show.join("Season 1/three.nfo").exists());
    let (state, error, _) = job(&f, "tv").await.expect("the carried failure is kept");
    assert_eq!(
        (state.as_str(), error.as_deref()),
        ("failed", Some("metadata_file_user_owned"))
    );
    Ok(())
}

/// Settling an interrupted write needs the disk. When the folder cannot be read, the pass fails
/// transiently and keeps the pending hash, so the landed write is still recognized as hrrdarr's
/// once the folder is back.
#[tokio::test]
async fn an_unreadable_folder_keeps_the_pending_hash_for_later() -> Result<(), Error> {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let folder = f.dir.join("movies/Film");
    let nfo = folder.join("Feature.nfo");
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    let before = fs::read_to_string(&nfo)?;
    retitled(&f, "Landed").await?;
    assert!(run(&f).await);
    let c = f.db.connect().await?;
    // Old hash written, landed hash pending: a write interrupted after its bytes landed.
    c.execute(
        "UPDATE metadata_files SET pending_sha256=sha256,sha256=?",
        [metadata_hash(&before)],
    )
    .await?;
    let landed = metadata_hash(&fs::read_to_string(&nfo)?);
    retitled(&f, "Blocked").await?;
    if privileged() {
        return Ok(());
    }
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o000))?;
    let blocked = metadata_consumers::sidecars::execute_due(&f.db, None).await;
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755))?;
    assert!(blocked.unwrap());
    let (state, error, _) = job(&f, "movies").await.unwrap();
    assert_eq!(
        (state.as_str(), error.as_deref()),
        ("pending", Some("metadata_consumer_filesystem_unavailable"))
    );
    let mut rows = c
        .query("SELECT pending_sha256 FROM metadata_files", ())
        .await?;
    assert_eq!(
        rows.next().await?.unwrap().get::<Option<String>>(0)?,
        Some(landed)
    );
    drop(rows);
    c.execute("UPDATE metadata_write_jobs SET next_attempt_at=0", ())
        .await?;
    assert!(run(&f).await);
    assert_eq!(job(&f, "movies").await, None);
    assert!(fs::read_to_string(&nfo)?.contains("Blocked"));
    Ok(())
}

/// A media file named `movie.mkv` has a file-bound companion at `movie.nfo`; it is not mistaken for
/// an adopted standalone `movie.nfo`, so deleting the media file still removes it.
#[tokio::test]
async fn a_companion_named_movie_nfo_stays_bound_to_its_media_file() -> Result<(), Error> {
    let f = Fixture::new().await?;
    library(&f).await?;
    let film = f.dir.join("movies/Film/movie.mkv");
    fs::write(&film, "media fixture")?;
    let c = f.db.connect().await?;
    c.execute(
        "INSERT INTO movie_files(id,movie_id,path)VALUES(8,7,?)",
        [film.to_str().unwrap()],
    )
    .await?;
    f.call(
        "PUT",
        "movies",
        "/kodi",
        json!({"enabled":true,"episode_mappings":false,"revision":1}),
        200,
    )
    .await;
    for _ in 0..2 {
        refreshed(&f, "movies", 7).await?;
        assert!(run(&f).await);
        assert_eq!(job(&f, "movies").await, None);
    }
    assert_eq!(bound_to(&c, &film).await, 1);
    c.execute("DELETE FROM movie_files WHERE id=8", ()).await?;
    assert!(run(&f).await);
    assert!(!f.dir.join("movies/Film/movie.nfo").exists());
    Ok(())
}

/// A recorded file the user edited is the user's, even when a later render matches the edit (the
/// user corrected a title before the provider did): the pass leaves it, drops the record, and a
/// later change fails as user-owned instead of overwriting the edit.
#[tokio::test]
async fn an_edit_that_a_later_render_matches_stays_the_users() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let nfo = f.dir.join("movies/Film/Feature.nfo");
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    let c = f.db.connect().await?;
    // The user's correction, byte for byte what the next render will be: rendered here by a pass,
    // then the record rewound to hrrdarr's previous bytes, which is the state a user edit between
    // two passes leaves.
    let before = fs::read_to_string(&nfo)?;
    retitled(&f, "Corrected").await?;
    assert!(run(&f).await);
    let edit = fs::read_to_string(&nfo)?;
    assert!(edit.contains("Corrected") && edit != before);
    c.execute(
        "UPDATE metadata_files SET sha256=?",
        [metadata_hash(&before)],
    )
    .await?;
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    assert_eq!(job(&f, "movies").await, None);
    assert_eq!(count(&c, "SELECT count(*) FROM metadata_files").await, 0);
    retitled(&f, "Later").await?;
    assert!(run(&f).await);
    let (state, error, _) = job(&f, "movies").await.unwrap();
    assert_eq!(
        (state.as_str(), error.as_deref()),
        ("failed", Some("metadata_file_user_owned"))
    );
    assert_eq!(fs::read_to_string(&nfo)?, edit);
    Ok(())
}

/// WDTV and Roksbox share the `.xml` path. A record the first writer left after its file was
/// deleted does not block the second: the empty path is claimed and kept current.
#[tokio::test]
async fn a_stale_record_from_another_writer_does_not_block_a_claim() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let xml = f.dir.join("movies/Film/Feature.xml");
    let put = |consumer: &'static str, enabled: bool, revision: i64| {
        f.call(
            "PUT",
            "movies",
            consumer,
            json!({"enabled":enabled,"episode_mappings":false,"revision":revision}),
            200,
        )
    };
    put("/wdtv", true, 1).await;
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    assert!(fs::read_to_string(&xml)?.starts_with("<details>"));
    put("/wdtv", false, 2).await;
    fs::remove_file(&xml)?;
    put("/roksbox", true, 1).await;
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    assert_eq!(job(&f, "movies").await, None);
    let c = f.db.connect().await?;
    assert_eq!(
        count(&c, "SELECT count(*) FROM metadata_files WHERE path LIKE '%/Feature.xml' AND implementation='roksbox' AND sha256 IS NOT NULL").await,
        1
    );
    retitled(&f, "Roksbox later").await?;
    assert!(run(&f).await);
    assert_eq!(job(&f, "movies").await, None);
    assert!(fs::read_to_string(&xml)?.contains("Roksbox later"));
    Ok(())
}

/// An explicit export records its intent before publishing, so an export whose ownership record
/// could not be settled afterwards (here: a storage error in adoption) still leaves a file that
/// later automatic passes keep current.
#[tokio::test]
async fn an_export_interrupted_after_publication_stays_hrrdarrs() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let c = f.db.connect().await?;
    c.execute(
        "CREATE TRIGGER block_adoption BEFORE UPDATE OF sha256 ON metadata_files
         WHEN NEW.sha256 IS NOT NULL BEGIN SELECT RAISE(ABORT,'blocked'); END",
        (),
    )
    .await?;
    let target = json!({"library_id":7,"root_folder_id":2,"revision":2});
    let preview = f
        .call("POST", "movies", "/kodi/preview", target.clone(), 200)
        .await;
    let reply = f
        .client
        .post(format!("{}/movies/metadata-consumers/kodi/write", f.base))
        .header("content-type", "application/json")
        .body(json!({"target":target,"proof":preview["proof"]}).to_string())
        .send()
        .await
        .unwrap();
    assert!(!reply.status().is_success(), "adoption was blocked");
    let nfo = f.dir.join("movies/Film/movie.nfo");
    assert!(nfo.exists(), "the export published before adoption failed");
    c.execute("DROP TRIGGER block_adoption", ()).await?;
    retitled(&f, "After export").await?;
    assert!(run(&f).await);
    assert_eq!(job(&f, "movies").await, None);
    assert!(fs::read_to_string(&nfo)?.contains("After export"));
    Ok(())
}

/// An explicit standalone `movie.nfo` export identical to an existing `movie.mkv` companion keeps
/// the companion's media binding, so deleting the media file still removes it.
#[tokio::test]
async fn an_identical_standalone_export_keeps_a_companions_binding() -> Result<(), Error> {
    let f = Fixture::new().await?;
    library(&f).await?;
    let film = f.dir.join("movies/Film/movie.mkv");
    fs::write(&film, "media fixture")?;
    let c = f.db.connect().await?;
    c.execute(
        "INSERT INTO movie_files(id,movie_id,path)VALUES(8,7,?)",
        [film.to_str().unwrap()],
    )
    .await?;
    f.call(
        "PUT",
        "movies",
        "/kodi",
        json!({"enabled":true,"episode_mappings":false,"revision":1}),
        200,
    )
    .await;
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    let target = json!({"library_id":7,"root_folder_id":2,"revision":2});
    let preview = f
        .call("POST", "movies", "/kodi/preview", target.clone(), 200)
        .await;
    assert_eq!(preview["file_name"], "movie.nfo");
    f.call(
        "POST",
        "movies",
        "/kodi/write",
        json!({"target":target,"proof":preview["proof"]}),
        200,
    )
    .await;
    assert_eq!(bound_to(&c, &film).await, 1);
    c.execute("DELETE FROM movie_files WHERE id=8", ()).await?;
    assert!(run(&f).await);
    assert!(!f.dir.join("movies/Film/movie.nfo").exists());
    Ok(())
}

/// A pass that runs out resumes an episode document by its episode, not its position: an earlier
/// episode file deleted meanwhile shifts the list, and the next document must still be written.
#[tokio::test]
async fn a_resumed_pass_finds_its_episode_after_an_earlier_file_left() -> Result<(), Error> {
    let f = Fixture::new().await?;
    library(&f).await?;
    let show = f.dir.join("tv/Show");
    let c = f.db.connect().await?;
    for (file, episode, name) in [(5, 8, "three"), (6, 9, "four")] {
        let media = show.join(format!("Season 1/{name}.mkv"));
        fs::write(&media, b"media")?;
        c.execute(
            "INSERT INTO episode_files(id,series_id,path)VALUES(?,7,?)",
            libsql::params![file, media.to_str().unwrap()],
        )
        .await?;
        c.execute(
            "INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)VALUES(?,7,1,?,'Next',?)",
            libsql::params![episode, episode, file],
        )
        .await?;
    }
    fs::write(show.join("Season 1/two.mkv"), b"media")?;
    f.call(
        "PUT",
        "tv",
        "/kodi",
        json!({"enabled":true,"episode_mappings":false,"revision":1}),
        200,
    )
    .await;
    refreshed(&f, "tv", 7).await?;
    // tvshow.nfo, then the shared file; the cursor now names three.nfo's episode.
    for _ in 0..2 {
        assert!(
            metadata_consumers::sidecars::execute_due_within(&f.db, Duration::ZERO, None)
                .await
                .unwrap()
        );
    }
    let mut rows = c
        .query(
            "SELECT resume_target,resume_episode FROM metadata_write_jobs",
            (),
        )
        .await?;
    let r = rows.next().await?.unwrap();
    assert_eq!((r.get::<i64>(0)?, r.get::<Option<i64>>(1)?), (2, Some(8)));
    drop(rows);
    // The shared file leaves: three.nfo is now second in the list, not third.
    c.execute_batch(
        "UPDATE episodes SET episode_file_id=NULL WHERE episode_file_id=4;
         DELETE FROM episode_files WHERE id=4;",
    )
    .await?;
    let mut passes = 0;
    while job(&f, "tv")
        .await
        .is_some_and(|(state, ..)| state == "pending")
    {
        assert!(
            metadata_consumers::sidecars::execute_due_within(&f.db, Duration::ZERO, None)
                .await
                .unwrap()
        );
        passes += 1;
        assert!(passes <= 4, "no progress");
    }
    for name in ["three", "four"] {
        assert!(
            show.join(format!("Season 1/{name}.nfo")).exists(),
            "{name}.nfo"
        );
    }
    Ok(())
}

/// A user edit a crash left parked mid-write is put back before the next pass decides ownership:
/// even when it matches the new render, it stays the user's and is never claimed or replaced.
#[tokio::test]
async fn a_parked_edit_put_back_by_a_pass_is_never_claimed() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let folder = f.dir.join("movies/Film");
    let nfo = folder.join("Feature.nfo");
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    let first = metadata_hash(&fs::read_to_string(&nfo)?);
    // The user's edit happens to equal a later render ("Third"); hrrdarr only ever owned "first".
    retitled(&f, "Third").await?;
    assert!(run(&f).await);
    let edit = fs::read_to_string(&nfo)?;
    let c = f.db.connect().await?;
    c.execute(
        "UPDATE metadata_files SET sha256=?,pending_sha256=NULL",
        [first],
    )
    .await?;
    // A crash between the exchanges left the edit parked and the path empty.
    let parked = ".hrrdarr-write.Feature.nfo";
    fs::rename(&nfo, folder.join(parked))?;
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    assert_eq!(fs::read_to_string(&nfo)?, edit);
    assert!(!folder.join(parked).exists());
    // Still the user's: a different render fails instead of replacing it.
    retitled(&f, "Fourth").await?;
    assert!(run(&f).await);
    assert_eq!(fs::read_to_string(&nfo)?, edit);
    let (state, error, _) = job(&f, "movies").await.unwrap();
    assert_eq!(
        (state.as_str(), error.as_deref()),
        ("failed", Some("metadata_file_user_owned"))
    );
    Ok(())
}

/// A sweep judges another writer's parked bytes by that document's recorded hashes, looked up by
/// path: hrrdarr's own parked render is removed, not kept as if it were a user edit.
#[tokio::test]
async fn a_sweep_removes_a_siblings_parked_render() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    f.call(
        "PUT",
        "movies",
        "/wdtv",
        json!({"enabled":true,"episode_mappings":false,"revision":1}),
        200,
    )
    .await;
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    let folder = f.dir.join("movies/Film");
    // A WDTV write stopped after staging its (recorded) render under its parking name.
    fs::copy(
        folder.join("Feature.xml"),
        folder.join(".hrrdarr-write.Feature.xml"),
    )?;
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    assert_eq!(job(&f, "movies").await, None);
    let mut names: Vec<_> = fs::read_dir(&folder)?
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["Feature.mkv", "Feature.nfo", "Feature.xml"]);
    Ok(())
}

fn gif(red: u8) -> Vec<u8> {
    vec![
        71, 73, 70, 56, 57, 97, 1, 0, 1, 0, 128, 0, 0, red, 0, 0, 255, 255, 255, 44, 0, 0, 0, 0, 1,
        0, 1, 0, 0, 2, 2, 68, 1, 0, 59,
    ]
}
type Images = Arc<std::sync::Mutex<std::collections::HashMap<String, Option<Vec<u8>>>>>;
/// A 1x1 PNG.
fn png() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0x0d, 0x49, 0x48, 0x44, 0x52, 0,
        0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 0x0a, 0x49, 0x44,
        0x41, 0x54, 0x78, 0x9c, 0x63, 0, 1, 0, 0, 5, 0, 1, 0x0d, 0x0a, 0x2d, 0xb4, 0, 0, 0, 0,
        0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ]
}
/// A 1x1 RGB PNG, unlike [`png`].
fn red_png() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90,
        0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0x38,
        0x21, 0x17, 0x05, 0x00, 0x02, 0xf2, 0x01, 0x41, 0xd7, 0x2f, 0xd1, 0x66, 0x00, 0x00, 0x00,
        0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ]
}
/// Mimic a CDN that prefers WebP whenever advertised, even for PNG sources.
async fn provider(
    axum::extract::State(images): axum::extract::State<Images>,
    uri: axum::http::Uri,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    use base64::Engine as _;
    match images.lock().unwrap().get(uri.path()).cloned() {
        Some(Some(bytes)) => {
            if headers["accept"].to_str().unwrap().contains("image/webp") {
                let webp = base64::engine::general_purpose::STANDARD
                    .decode("UklGRh4AAABXRUJQVlA4TBEAAAAvAUAAAAdQhSJXof+BiOh/AAA=")
                    .unwrap();
                return ([("content-type", "image/webp")], webp).into_response();
            }
            assert_eq!(headers["accept"], "image/jpeg, image/png, image/gif");
            let mime = if bytes.starts_with(b"\x89PNG") {
                "image/png"
            } else {
                "image/gif"
            };
            ([("content-type", mime)], bytes).into_response()
        }
        Some(None) => axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response(),
        None => axum::http::StatusCode::NOT_FOUND.into_response(),
    }
}
async fn artwork_service(
    f: &Fixture,
    images: &Images,
) -> Result<(Arc<hrrdarr::artwork::Service>, tokio::task::JoinHandle<()>), Error> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let app = axum::Router::new()
        .fallback(provider)
        .with_state(images.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let service = hrrdarr::artwork::Service::with_loopback_fixture(f.db.clone(), port)
        .expect("artwork service");
    Ok((service, server))
}
async fn sources(f: &Fixture, covers: &[(&str, &str)]) -> Result<(), Error> {
    let images: Vec<_> = covers
        .iter()
        .map(|(cover, name)| {
            (
                hrrdarr::artwork::CoverType::parse(cover).unwrap(),
                format!("https://image.tmdb.org/t/p/original/{name}"),
            )
        })
        .collect();
    let c = f.db.connect().await?;
    let tx = c.transaction().await?;
    hrrdarr::artwork::record_sources(
        &tx,
        hrrdarr::artwork::ArtworkOwner::movie(83).unwrap(),
        &images,
    )
    .await
    .unwrap();
    tx.commit().await?;
    Ok(())
}
/// Runs due work with artwork until the movie's job settles and no retired record is left.
async fn settle(
    f: &Fixture,
    service: &hrrdarr::artwork::Service,
) -> Option<(String, Option<String>, Option<String>)> {
    let c = f.db.connect().await.unwrap();
    for _ in 0..12 {
        let pending = job(f, "movies")
            .await
            .is_some_and(|(state, ..)| state == "pending");
        let retired = count(&c, "SELECT count(*) FROM metadata_files WHERE retired=1").await;
        if !pending && retired == 0 {
            break;
        }
        c.execute(
            "UPDATE metadata_write_jobs SET next_attempt_at=0 WHERE state='pending'",
            (),
        )
        .await
        .unwrap();
        metadata_consumers::sidecars::execute_due_within(
            &f.db,
            Duration::from_secs(30),
            Some(service),
        )
        .await
        .unwrap();
    }
    job(f, "movies").await
}

/// Each enabled writer copies the title's recorded artwork under its own names (Kodi every cover by
/// type, WDTV the poster as `folder`). A cover whose source is gone is
/// removed while it is still hrrdarr's; an edited copy stays the user's.
#[tokio::test]
async fn artwork_copies_follow_recorded_sources_and_leave_with_them() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    // WDTV and Roksbox share the `.xml` document path (one per title), so Roksbox's name is
    // checked in its own test.
    f.call(
        "PUT",
        "movies",
        "/wdtv",
        json!({"enabled":true,"episode_mappings":false,"revision":1}),
        200,
    )
    .await;
    let images: Images = Arc::default();
    for (name, red) in [("poster.gif", 1), ("fanart.gif", 2), ("banner.gif", 3)] {
        images.lock().unwrap().insert(
            format!("/image.tmdb.org/t/p/original/{name}"),
            Some(gif(red)),
        );
    }
    let (service, server) = artwork_service(&f, &images).await?;
    sources(
        &f,
        &[
            ("poster", "poster.gif"),
            ("fanart", "fanart.gif"),
            ("banner", "banner.gif"),
        ],
    )
    .await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    let film = f.dir.join("movies/Film");
    for (name, red) in [
        ("poster.gif", 1),
        ("fanart.gif", 2),
        ("banner.gif", 3),
        ("folder.gif", 1),
    ] {
        assert_eq!(fs::read(film.join(name))?, gif(red), "{name}");
    }
    assert!(film.join("Feature.nfo").exists());

    // The fanart and banner sources go; the banner copy was edited and stays the user's.
    fs::write(film.join("banner.gif"), gif(9))?;
    sources(&f, &[("poster", "poster.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert!(!film.join("fanart.gif").exists());
    assert_eq!(fs::read(film.join("banner.gif"))?, gif(9));
    assert_eq!(fs::read(film.join("poster.gif"))?, gif(1));
    let c = f.db.connect().await?;
    assert_eq!(
        count(&c, "SELECT count(*) FROM metadata_files WHERE path LIKE '%/banner.gif' OR path LIKE '%/fanart.gif'").await,
        0
    );

    // A provider that cannot answer defers the job; the documents are still written.
    images
        .lock()
        .unwrap()
        .insert("/image.tmdb.org/t/p/original/poster2.gif".into(), None);
    sources(&f, &[("poster", "poster2.gif")]).await?;
    retitled(&f, "Later").await?;
    // One target per pass, so the attempt's cursor ends past the deferred copy.
    while metadata_consumers::sidecars::execute_due_within(&f.db, Duration::ZERO, Some(&service))
        .await
        .unwrap()
    {}
    let (state, error, _) = job(&f, "movies").await.unwrap();
    assert_eq!(
        (state.as_str(), error.as_deref()),
        ("pending", Some("metadata_artwork_unavailable"))
    );
    assert!(fs::read_to_string(film.join("Feature.nfo"))?.contains("Later"));

    // Once the provider answers, the retry starts over and copies the poster; the earlier outage is
    // not carried into it. A new service stands in for its failure cooldown having passed.
    images.lock().unwrap().insert(
        "/image.tmdb.org/t/p/original/poster2.gif".into(),
        Some(gif(5)),
    );
    server.abort();
    let (service, server) = artwork_service(&f, &images).await?;
    c.execute(
        "UPDATE metadata_write_jobs SET next_attempt_at=0 WHERE state='pending'",
        (),
    )
    .await?;
    while metadata_consumers::sidecars::execute_due_within(&f.db, Duration::ZERO, Some(&service))
        .await
        .unwrap()
    {}
    assert_eq!(job(&f, "movies").await, None);
    assert_eq!(fs::read(film.join("poster.gif"))?, gif(5));
    assert_eq!(fs::read(film.join("folder.gif"))?, gif(5));
    server.abort();
    Ok(())
}

/// Moves the fixture film (and its media file) into the title folder `name`.
async fn relocated(f: &Fixture, name: &str) -> Result<PathBuf, Error> {
    let folder = f.dir.join("movies").join(name);
    fs::create_dir_all(&folder)?;
    fs::rename(
        f.dir.join("movies/Film/Feature.mkv"),
        folder.join("Feature.mkv"),
    )?;
    let c = f.db.connect().await?;
    c.execute(
        "UPDATE movies SET path=? WHERE id=7",
        [folder.to_str().unwrap()],
    )
    .await?;
    c.execute(
        "UPDATE movie_files SET path=? WHERE id=8",
        [folder.join("Feature.mkv").to_str().unwrap()],
    )
    .await?;
    Ok(folder)
}
async fn roksbox_on(f: &Fixture) {
    f.call(
        "PUT",
        "movies",
        "/roksbox",
        json!({"enabled":true,"episode_mappings":false,"revision":1}),
        200,
    )
    .await;
}

/// A title folder whose name cannot name a file gets no Roksbox poster copy; the Roksbox document
/// and the other writers' images are still written.
#[tokio::test]
async fn an_unusable_folder_name_skips_only_the_roksbox_copy() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let name = "x".repeat(245);
    let film = relocated(&f, &name).await?;
    roksbox_on(&f).await;
    let images: Images = Arc::default();
    images.lock().unwrap().insert(
        "/image.tmdb.org/t/p/original/poster.gif".into(),
        Some(gif(4)),
    );
    let (service, server) = artwork_service(&f, &images).await?;
    sources(&f, &[("poster", "poster.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert!(film.join("Feature.xml").exists());
    assert_eq!(fs::read(film.join("poster.gif"))?, gif(4));
    assert!(!film.join(format!("{name}.gif")).exists());
    server.abort();
    Ok(())
}

/// A title folder that is also a root folder is refused by the documents; its artwork is neither
/// written nor pruned there either.
#[tokio::test]
async fn a_title_folder_that_is_also_a_root_gets_no_artwork() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let film = f.dir.join("movies/Film");
    fs::write(film.join("fanart.gif"), gif(9))?;
    f.db.connect()
        .await?
        .execute(
            "INSERT INTO root_folders(id,media_type,path) VALUES(3,'movies',?)",
            [film.to_str().unwrap()],
        )
        .await?;
    let images: Images = Arc::default();
    images.lock().unwrap().insert(
        "/image.tmdb.org/t/p/original/poster.gif".into(),
        Some(gif(4)),
    );
    let (service, server) = artwork_service(&f, &images).await?;
    sources(&f, &[("poster", "poster.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    let failed = Some((
        "failed".into(),
        Some("metadata_consumer_changed".into()),
        None,
    ));
    assert_eq!(settle(&f, &service).await, failed);
    assert!(!film.join("poster.gif").exists());
    assert!(!film.join("movie.nfo").exists());
    assert_eq!(fs::read(film.join("fanart.gif"))?, gif(9));
    server.abort();
    Ok(())
}

/// A title folder registered as a root while its artwork is being fetched gets no copy: ownership is
/// checked again once the provider has answered.
#[tokio::test]
async fn a_root_registered_during_the_artwork_fetch_gets_no_artwork() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let film = f.dir.join("movies/Film");
    let (db, path) = (f.db.clone(), film.to_str().unwrap().to_owned());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let app = axum::Router::new().fallback(move || {
        let (db, path) = (db.clone(), path.clone());
        async move {
            db.connect()
                .await
                .unwrap()
                .execute(
                    "INSERT OR IGNORE INTO root_folders(media_type,path) VALUES('movies',?)",
                    [path],
                )
                .await
                .unwrap();
            ([("content-type", "image/gif")], gif(4))
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let service = hrrdarr::artwork::Service::with_loopback_fixture(f.db.clone(), port)
        .expect("artwork service");
    sources(&f, &[("poster", "poster.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    let affected = film.join("poster").to_str().unwrap().to_owned();
    let failed = Some((
        "failed".into(),
        Some("metadata_consumer_changed".into()),
        Some(affected),
    ));
    assert_eq!(settle(&f, &service).await, failed);
    assert!(!film.join("poster.gif").exists());
    server.abort();
    Ok(())
}

/// A saved prune runs after the fetch too: once the title folder is registered as a root meanwhile,
/// the artwork recorded there is neither retired nor removed.
#[tokio::test]
async fn a_root_registered_during_the_artwork_fetch_keeps_its_artwork() -> Result<(), Error> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let film = f.dir.join("movies/Film");
    let register = Arc::new(AtomicBool::new(false));
    let (db, path, flag) = (
        f.db.clone(),
        film.to_str().unwrap().to_owned(),
        register.clone(),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let app = axum::Router::new().fallback(move || {
        let (db, path, flag) = (db.clone(), path.clone(), flag.clone());
        async move {
            if flag.load(Ordering::SeqCst) {
                db.connect()
                    .await
                    .unwrap()
                    .execute(
                        "INSERT OR IGNORE INTO root_folders(media_type,path) VALUES('movies',?)",
                        [path],
                    )
                    .await
                    .unwrap();
            }
            ([("content-type", "image/gif")], gif(4))
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let service = hrrdarr::artwork::Service::with_loopback_fixture(f.db.clone(), port)
        .expect("artwork service");
    sources(&f, &[("fanart", "fanart.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(fs::read(film.join("fanart.gif"))?, gif(4));

    // Fanart is gone and a poster is fetched; the folder becomes a root during that fetch.
    register.store(true, Ordering::SeqCst);
    sources(&f, &[("poster", "poster.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    let (status, code, _) = settle(&f, &service).await.expect("a failed job");
    assert_eq!(
        (status.as_str(), code.as_deref()),
        ("failed", Some("metadata_consumer_changed"))
    );
    assert!(!film.join("poster.gif").exists());
    assert_eq!(fs::read(film.join("fanart.gif"))?, gif(4));
    let c = f.db.connect().await?;
    assert_eq!(
        count(&c, "SELECT count(*) FROM metadata_files WHERE retired=1").await,
        0
    );
    server.abort();
    Ok(())
}

/// Two writers can give an image the same name (a title folder named `poster` gives Roksbox Kodi's
/// poster name). When Kodi no longer needs that name, the file stays while Roksbox does.
#[tokio::test]
async fn an_image_name_another_writer_still_needs_is_not_retired() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let film = relocated(&f, "poster").await?;
    roksbox_on(&f).await;
    let images: Images = Arc::default();
    for name in ["poster.gif", "fanart.gif"] {
        images
            .lock()
            .unwrap()
            .insert(format!("/image.tmdb.org/t/p/original/{name}"), Some(gif(6)));
    }
    let (service, server) = artwork_service(&f, &images).await?;
    sources(&f, &[("poster", "poster.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(fs::read(film.join("poster.gif"))?, gif(6));

    // Only fanart remains: Kodi copies it, and Roksbox falls back to it under the folder's name.
    sources(&f, &[("fanart", "fanart.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(fs::read(film.join("fanart.gif"))?, gif(6));
    assert_eq!(fs::read(film.join("poster.gif"))?, gif(6));
    let c = f.db.connect().await?;
    assert_eq!(
        count(&c, "SELECT count(*) FROM metadata_files WHERE retired=1").await,
        0
    );
    server.abort();
    Ok(())
}

/// A writer whose images are off needs no image name: Kodi's copy of a name only Roksbox would
/// share is retired as usual once Kodi no longer needs it.
#[tokio::test]
async fn a_writer_with_images_off_keeps_no_shared_image_name() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let film = relocated(&f, "poster").await?;
    f.call(
        "PUT",
        "movies",
        "/roksbox",
        json!({"enabled":true,"episode_mappings":false,"options":{"movie_images":false},"revision":1}),
        200,
    )
    .await;
    let images: Images = Arc::default();
    for name in ["poster.gif", "fanart.gif"] {
        images
            .lock()
            .unwrap()
            .insert(format!("/image.tmdb.org/t/p/original/{name}"), Some(gif(6)));
    }
    let (service, server) = artwork_service(&f, &images).await?;
    sources(&f, &[("poster", "poster.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(fs::read(film.join("poster.gif"))?, gif(6));
    sources(&f, &[("fanart", "fanart.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert!(!film.join("poster.gif").exists());
    assert_eq!(fs::read(film.join("fanart.gif"))?, gif(6));
    server.abort();
    Ok(())
}

/// A pass stopped part-way keeps a cursor into the writer's target list. Options saved before it
/// resumes can change that list, so the job starts again from the first target and skips nothing.
#[tokio::test]
async fn an_options_change_between_passes_restarts_the_job() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let film = f.dir.join("movies/Film");
    let images: Images = Arc::default();
    images.lock().unwrap().insert(
        "/image.tmdb.org/t/p/original/poster.gif".into(),
        Some(gif(6)),
    );
    let (service, server) = artwork_service(&f, &images).await?;
    sources(&f, &[("poster", "poster.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    // One target per pass: the document is written and the cursor stops before the poster.
    metadata_consumers::sidecars::execute_due_within(&f.db, Duration::ZERO, Some(&service))
        .await
        .unwrap();
    let c = f.db.connect().await?;
    assert_eq!(
        count(
            &c,
            "SELECT resume_target FROM metadata_write_jobs WHERE state='pending'"
        )
        .await,
        1
    );
    let generation = count(&c, "SELECT generation FROM metadata_write_jobs").await;
    assert!(!film.join("poster.gif").exists());
    // Without the document target the poster is now first; a kept cursor would skip it.
    f.call(
        "PUT",
        "movies",
        "/kodi",
        json!({"enabled":true,"episode_mappings":false,"options":{"movie_metadata":false},"revision":2}),
        200,
    )
    .await;
    assert_eq!(
        count(
            &c,
            "SELECT resume_target FROM metadata_write_jobs WHERE state='pending'"
        )
        .await,
        0
    );
    assert_eq!(
        count(&c, "SELECT generation FROM metadata_write_jobs").await,
        generation + 1
    );
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(fs::read(film.join("poster.gif"))?, gif(6));
    server.abort();
    Ok(())
}

/// A key the writer does not offer is refused even with a null value, and nothing is saved.
#[tokio::test]
async fn an_unoffered_option_key_is_refused_even_when_null() -> Result<(), Error> {
    let f = Fixture::new().await?;
    for options in [
        json!({"series_metadata":null}),
        json!({"plex_match_file":null}),
    ] {
        f.call(
            "PUT",
            "movies",
            "/kodi",
            json!({"enabled":true,"episode_mappings":false,"options":options,"revision":1}),
            400,
        )
        .await;
    }
    // An offered key with null keeps its stored value and is accepted.
    f.call(
        "PUT",
        "movies",
        "/kodi",
        json!({"enabled":true,"episode_mappings":false,"options":{"movie_metadata":null},"revision":1}),
        200,
    )
    .await;
    Ok(())
}

/// Saving options that change nothing leaves a paused job where it was.
#[tokio::test]
async fn an_unchanged_options_save_keeps_the_job_cursor() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let images: Images = Arc::default();
    images.lock().unwrap().insert(
        "/image.tmdb.org/t/p/original/poster.gif".into(),
        Some(gif(6)),
    );
    let (service, server) = artwork_service(&f, &images).await?;
    sources(&f, &[("poster", "poster.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    metadata_consumers::sidecars::execute_due_within(&f.db, Duration::ZERO, Some(&service))
        .await
        .unwrap();
    async fn paused(c: &libsql::Connection) -> (i64, i64, Option<String>, Option<String>) {
        let row = c
            .query(
                "SELECT resume_target,generation,last_error,last_path FROM metadata_write_jobs",
                (),
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        (
            row.get(0).unwrap(),
            row.get(1).unwrap(),
            row.get(2).unwrap(),
            row.get(3).unwrap(),
        )
    }
    let c = f.db.connect().await?;
    let before = paused(&c).await;
    assert_eq!(before.0, 1);
    f.call(
        "PUT",
        "movies",
        "/kodi",
        json!({"enabled":true,"episode_mappings":false,"options":{"movie_metadata":true},"revision":2}),
        200,
    )
    .await;
    // Cursor, generation and carried result are all untouched.
    assert_eq!(paused(&c).await, before);
    server.abort();
    Ok(())
}

/// When the writer that copied a shared image name no longer needs it, the other writer takes the
/// name over, even with other bytes, instead of calling the file the user's.
#[tokio::test]
async fn a_writer_takes_over_an_image_name_another_writer_recorded() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let film = relocated(&f, "poster").await?;
    roksbox_on(&f).await;
    let images: Images = Arc::default();
    for (name, red) in [("poster.gif", 6), ("fanart.gif", 7)] {
        images.lock().unwrap().insert(
            format!("/image.tmdb.org/t/p/original/{name}"),
            Some(gif(red)),
        );
    }
    let (service, server) = artwork_service(&f, &images).await?;
    sources(&f, &[("poster", "poster.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(fs::read(film.join("poster.gif"))?, gif(6));

    // Only fanart remains: Roksbox's copy under the folder's name now holds the fanart.
    sources(&f, &[("fanart", "fanart.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(fs::read(film.join("fanart.gif"))?, gif(7));
    assert_eq!(fs::read(film.join("poster.gif"))?, gif(7));
    server.abort();
    Ok(())
}

/// A copy another writer recorded under a name it no longer gives is retired when the name's cover
/// arrives in another format.
#[tokio::test]
async fn a_format_change_retires_the_old_copy_another_writer_recorded() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let film = relocated(&f, "poster").await?;
    roksbox_on(&f).await;
    let images: Images = Arc::default();
    images.lock().unwrap().insert(
        "/image.tmdb.org/t/p/original/fanart.png".into(),
        Some(png()),
    );
    images.lock().unwrap().insert(
        "/image.tmdb.org/t/p/original/poster2.gif".into(),
        Some(gif(3)),
    );
    let (service, server) = artwork_service(&f, &images).await?;
    // Without a poster, Roksbox copies the fanart under the folder's name and records it.
    sources(&f, &[("fanart", "fanart.png")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(fs::read(film.join("poster.png"))?, png());

    // Roksbox goes; Kodi's poster arrives as a GIF and the PNG under its name is stale.
    f.call(
        "PUT",
        "movies",
        "/roksbox",
        json!({"enabled":false,"episode_mappings":false,"revision":2}),
        200,
    )
    .await;
    sources(&f, &[("fanart", "fanart.png"), ("poster", "poster2.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(fs::read(film.join("poster.gif"))?, gif(3));
    assert!(!film.join("poster.png").exists());
    assert_eq!(fs::read(film.join("fanart.png"))?, png());
    server.abort();
    Ok(())
}

/// The recorder of a name's copy for one cover in a shared folder.
async fn recorder(f: &Fixture, path: &std::path::Path) -> Result<Option<String>, Error> {
    let c = f.db.connect().await?;
    let mut rows = c
        .query(
            "SELECT implementation FROM metadata_files WHERE path=? AND retired=0",
            [path.to_str().unwrap()],
        )
        .await?;
    Ok(match rows.next().await? {
        Some(r) => Some(r.get::<String>(0)?),
        None => None,
    })
}

/// One name, two covers, one PNG: Kodi records the shared copy, then its fanart turns GIF. Roksbox
/// still writes the poster's PNG under the folder's name, so the copy changes hands instead of
/// being retired.
#[tokio::test]
async fn a_left_format_another_writer_still_writes_changes_hands() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let film = relocated(&f, "fanart").await?;
    roksbox_on(&f).await;
    let images: Images = Arc::default();
    for name in ["poster.png", "fanart.png"] {
        images
            .lock()
            .unwrap()
            .insert(format!("/image.tmdb.org/t/p/original/{name}"), Some(png()));
    }
    images.lock().unwrap().insert(
        "/image.tmdb.org/t/p/original/fanart2.gif".into(),
        Some(gif(2)),
    );
    let (service, server) = artwork_service(&f, &images).await?;
    sources(&f, &[("poster", "poster.png"), ("fanart", "fanart.png")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(
        recorder(&f, &film.join("fanart.png")).await?.as_deref(),
        Some("kodi")
    );

    sources(&f, &[("poster", "poster.png"), ("fanart", "fanart2.gif")]).await?;
    for _ in 0..2 {
        refreshed(&f, "movies", 7).await?;
        assert_eq!(settle(&f, &service).await, None);
        assert_eq!(fs::read(film.join("fanart.gif"))?, gif(2));
        assert_eq!(fs::read(film.join("fanart.png"))?, png());
        assert_eq!(fs::read(film.join("poster.png"))?, png());
    }
    assert_eq!(
        recorder(&f, &film.join("fanart.png")).await?.as_deref(),
        Some("roksbox")
    );
    server.abort();
    Ok(())
}

/// The other order: Roksbox records the shared PNG before Kodi gives the name, then the poster
/// turns GIF. Kodi, which ran first and still writes the fanart's PNG there, receives the copy.
#[tokio::test]
async fn a_left_format_an_earlier_writer_still_writes_changes_hands() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let film = relocated(&f, "fanart").await?;
    roksbox_on(&f).await;
    let images: Images = Arc::default();
    for name in ["poster.png", "fanart.png"] {
        images
            .lock()
            .unwrap()
            .insert(format!("/image.tmdb.org/t/p/original/{name}"), Some(png()));
    }
    images.lock().unwrap().insert(
        "/image.tmdb.org/t/p/original/poster2.gif".into(),
        Some(gif(3)),
    );
    let (service, server) = artwork_service(&f, &images).await?;
    // Without a fanart, only Roksbox gives the folder's name.
    sources(&f, &[("poster", "poster.png")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(
        recorder(&f, &film.join("fanart.png")).await?.as_deref(),
        Some("roksbox")
    );
    // Kodi's identical fanart copy leaves Roksbox's record in place.
    sources(&f, &[("poster", "poster.png"), ("fanart", "fanart.png")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(
        recorder(&f, &film.join("fanart.png")).await?.as_deref(),
        Some("roksbox")
    );

    sources(&f, &[("poster", "poster2.gif"), ("fanart", "fanart.png")]).await?;
    for _ in 0..2 {
        refreshed(&f, "movies", 7).await?;
        assert_eq!(settle(&f, &service).await, None);
        assert_eq!(fs::read(film.join("fanart.gif"))?, gif(3));
        assert_eq!(fs::read(film.join("poster.gif"))?, gif(3));
        assert_eq!(fs::read(film.join("fanart.png"))?, png());
    }
    assert_eq!(
        recorder(&f, &film.join("fanart.png")).await?.as_deref(),
        Some("kodi")
    );
    server.abort();
    Ok(())
}

/// Roksbox holds `fanart.png` (the poster, in a title folder named `fanart`). When the poster turns
/// GIF and Kodi's fanart becomes another PNG in the same refresh, Roksbox no longer writes that
/// file, so Kodi takes it over with the new bytes instead of failing it as a user-owned file.
#[tokio::test]
async fn a_writer_leaving_a_shared_name_does_not_block_its_new_bytes() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let film = relocated(&f, "fanart").await?;
    roksbox_on(&f).await;
    let other = red_png();
    let images: Images = Arc::default();
    for (name, bytes) in [
        ("poster.png", png()),
        ("poster2.gif", gif(3)),
        ("fanart2.png", other.clone()),
    ] {
        images
            .lock()
            .unwrap()
            .insert(format!("/image.tmdb.org/t/p/original/{name}"), Some(bytes));
    }
    let (service, server) = artwork_service(&f, &images).await?;
    sources(&f, &[("poster", "poster.png")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(
        recorder(&f, &film.join("fanart.png")).await?.as_deref(),
        Some("roksbox")
    );

    sources(&f, &[("poster", "poster2.gif"), ("fanart", "fanart2.png")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(fs::read(film.join("fanart.png"))?, other);
    assert_eq!(fs::read(film.join("fanart.gif"))?, gif(3));
    assert_eq!(
        recorder(&f, &film.join("fanart.png")).await?.as_deref(),
        Some("kodi")
    );
    server.abort();
    Ok(())
}

/// While the cover of a writer sharing a name cannot be learnt, that writer's copy is not taken and
/// its refusal is not a fixed failure: the job waits for the cover instead of failing as user-owned.
#[tokio::test]
async fn an_unknown_cover_defers_a_shared_name_instead_of_failing() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let film = relocated(&f, "fanart").await?;
    roksbox_on(&f).await;
    let images: Images = Arc::default();
    for (name, bytes) in [
        ("poster.png", Some(png())),
        ("fanart.gif", Some(gif(2))),
        ("fanart2.png", Some(red_png())),
        ("down.gif", None),
        ("poster3.gif", Some(gif(3))),
    ] {
        images
            .lock()
            .unwrap()
            .insert(format!("/image.tmdb.org/t/p/original/{name}"), bytes);
    }
    let (service, server) = artwork_service(&f, &images).await?;
    sources(&f, &[("poster", "poster.png"), ("fanart", "fanart.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(
        recorder(&f, &film.join("fanart.png")).await?.as_deref(),
        Some("roksbox")
    );

    // The fanart turns PNG while the poster's new source is down.
    sources(&f, &[("poster", "down.gif"), ("fanart", "fanart2.png")]).await?;
    refreshed(&f, "movies", 7).await?;
    let c = f.db.connect().await?;
    c.execute(
        "UPDATE metadata_write_jobs SET next_attempt_at=0 WHERE state='pending'",
        (),
    )
    .await?;
    metadata_consumers::sidecars::execute_due_within(
        &f.db,
        Duration::from_secs(30),
        Some(&service),
    )
    .await
    .unwrap();
    let (state, error, _) = job(&f, "movies").await.expect("job");
    assert_eq!(
        (state.as_str(), error.as_deref()),
        ("pending", Some("metadata_artwork_unavailable"))
    );
    assert_eq!(fs::read(film.join("fanart.png"))?, png());

    // Once the poster is known again, Kodi takes the PNG name and Roksbox the GIF one.
    sources(&f, &[("poster", "poster3.gif"), ("fanart", "fanart2.png")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(fs::read(film.join("fanart.png"))?, red_png());
    assert_eq!(fs::read(film.join("fanart.gif"))?, gif(3));
    assert_eq!(
        recorder(&f, &film.join("fanart.png")).await?.as_deref(),
        Some("kodi")
    );
    server.abort();
    Ok(())
}

/// Two writers giving one name to the same cover write the same bytes. Roksbox recorded the copy
/// (the fanart, before there was a poster); when the poster arrives, Kodi, which runs first, updates
/// the copy instead of calling it the user's.
#[tokio::test]
async fn a_writer_sharing_the_cover_updates_a_copy_another_recorded() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let film = relocated(&f, "poster").await?;
    roksbox_on(&f).await;
    let images: Images = Arc::default();
    for (name, red) in [("fanart.gif", 1), ("poster.gif", 2)] {
        images.lock().unwrap().insert(
            format!("/image.tmdb.org/t/p/original/{name}"),
            Some(gif(red)),
        );
    }
    let (service, server) = artwork_service(&f, &images).await?;
    sources(&f, &[("fanart", "fanart.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(fs::read(film.join("poster.gif"))?, gif(1));
    assert_eq!(
        recorder(&f, &film.join("poster.gif")).await?.as_deref(),
        Some("roksbox")
    );

    sources(&f, &[("fanart", "fanart.gif"), ("poster", "poster.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(fs::read(film.join("poster.gif"))?, gif(2));
    server.abort();
    Ok(())
}

/// The relocated title folder, the artwork service and its image server.
type RetiredFanart = (
    PathBuf,
    Arc<hrrdarr::artwork::Service>,
    tokio::task::JoinHandle<()>,
);

/// Kodi's fanart turns GIF while Roksbox is off: one pass writes the GIF and retires the PNG, which
/// no enabled writer gives, leaving the retired copy on disk until cleanup.
async fn retired_kodi_fanart(f: &Fixture) -> Result<RetiredFanart, Error> {
    kodi_movie(f).await?;
    let film = relocated(f, "fanart").await?;
    let images: Images = Arc::default();
    for name in ["poster.png", "fanart.png"] {
        images
            .lock()
            .unwrap()
            .insert(format!("/image.tmdb.org/t/p/original/{name}"), Some(png()));
    }
    images.lock().unwrap().insert(
        "/image.tmdb.org/t/p/original/fanart2.gif".into(),
        Some(gif(2)),
    );
    let (service, server) = artwork_service(f, &images).await?;
    sources(f, &[("poster", "poster.png"), ("fanart", "fanart.png")]).await?;
    refreshed(f, "movies", 7).await?;
    assert_eq!(settle(f, &service).await, None);

    sources(f, &[("poster", "poster.png"), ("fanart", "fanart2.gif")]).await?;
    refreshed(f, "movies", 7).await?;
    let c = f.db.connect().await?;
    c.execute(
        "UPDATE metadata_write_jobs SET next_attempt_at=0 WHERE state='pending'",
        (),
    )
    .await?;
    metadata_consumers::sidecars::execute_due_within(
        &f.db,
        Duration::from_secs(30),
        Some(&service),
    )
    .await
    .unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM metadata_files WHERE retired=1 AND path LIKE '%/fanart.png'"
        )
        .await,
        1
    );
    Ok((film, service, server))
}

/// A copy its writer retired is free to take: a writer enabled before cleanup that writes the same
/// bytes keeps it.
#[tokio::test]
async fn a_retired_copy_another_writer_writes_again_is_kept() -> Result<(), Error> {
    let f = Fixture::new().await?;
    let (film, service, server) = retired_kodi_fanart(&f).await?;
    // Roksbox arrives before cleanup; its pending pass holds the removal.
    roksbox_on(&f).await;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    assert_eq!(fs::read(film.join("fanart.png"))?, png());
    assert_eq!(fs::read(film.join("fanart.gif"))?, gif(2));
    assert_eq!(
        recorder(&f, &film.join("fanart.png")).await?.as_deref(),
        Some("roksbox")
    );
    server.abort();
    Ok(())
}

/// The hash rule still decides a retired copy's claim: bytes the user replaced it with stay the
/// user's, are reported, and survive cleanup.
#[tokio::test]
async fn a_retired_copy_the_user_replaced_stays_the_users() -> Result<(), Error> {
    let f = Fixture::new().await?;
    let (film, service, server) = retired_kodi_fanart(&f).await?;
    fs::write(film.join("fanart.png"), gif(9))?;
    roksbox_on(&f).await;
    refreshed(&f, "movies", 7).await?;
    let (state, error, _) = settle(&f, &service).await.expect("the claim is reported");
    assert_eq!(
        (state.as_str(), error.as_deref()),
        ("failed", Some("metadata_file_user_owned"))
    );
    assert_eq!(fs::read(film.join("fanart.png"))?, gif(9));
    assert_eq!(recorder(&f, &film.join("fanart.png")).await?, None);
    server.abort();
    Ok(())
}

/// Two writers that give one name to different covers in the same format conflict visibly: the
/// writer that recorded the copy keeps it, and the other's differing bytes are refused.
#[tokio::test]
async fn one_name_for_two_covers_in_one_format_is_a_visible_conflict() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let film = relocated(&f, "fanart").await?;
    roksbox_on(&f).await;
    let images: Images = Arc::default();
    for (name, red) in [("poster.gif", 1), ("fanart.gif", 2)] {
        images.lock().unwrap().insert(
            format!("/image.tmdb.org/t/p/original/{name}"),
            Some(gif(red)),
        );
    }
    let (service, server) = artwork_service(&f, &images).await?;
    sources(&f, &[("poster", "poster.gif"), ("fanart", "fanart.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    let (state, error, _) = settle(&f, &service).await.unwrap();
    assert_eq!(
        (state.as_str(), error.as_deref()),
        ("failed", Some("metadata_file_user_owned"))
    );
    assert_eq!(fs::read(film.join("fanart.gif"))?, gif(2));
    server.abort();
    Ok(())
}

/// Writers can give one name to different covers (in a title folder named `fanart`, Kodi's fanart
/// copy and Roksbox's poster copy). In different formats both stay: neither retires the other's.
#[tokio::test]
async fn one_name_for_two_covers_keeps_both_formats() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let film = relocated(&f, "fanart").await?;
    roksbox_on(&f).await;
    let images: Images = Arc::default();
    images.lock().unwrap().insert(
        "/image.tmdb.org/t/p/original/poster.png".into(),
        Some(png()),
    );
    images.lock().unwrap().insert(
        "/image.tmdb.org/t/p/original/fanart.gif".into(),
        Some(gif(2)),
    );
    let (service, server) = artwork_service(&f, &images).await?;
    sources(&f, &[("poster", "poster.png"), ("fanart", "fanart.gif")]).await?;
    for _ in 0..2 {
        refreshed(&f, "movies", 7).await?;
        assert_eq!(settle(&f, &service).await, None);
        assert_eq!(fs::read(film.join("fanart.gif"))?, gif(2));
        assert_eq!(fs::read(film.join("fanart.png"))?, png());
        assert_eq!(fs::read(film.join("poster.png"))?, png());
    }
    server.abort();
    Ok(())
}

/// Roksbox names the poster copy after the title folder.
#[tokio::test]
async fn roksbox_names_the_poster_copy_after_the_title_folder() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    f.call(
        "PUT",
        "movies",
        "/roksbox",
        json!({"enabled":true,"episode_mappings":false,"revision":1}),
        200,
    )
    .await;
    let images: Images = Arc::default();
    images.lock().unwrap().insert(
        "/image.tmdb.org/t/p/original/poster.gif".into(),
        Some(gif(4)),
    );
    let (service, server) = artwork_service(&f, &images).await?;
    sources(&f, &[("poster", "poster.gif")]).await?;
    refreshed(&f, "movies", 7).await?;
    assert_eq!(settle(&f, &service).await, None);
    let film = f.dir.join("movies/Film");
    assert_eq!(fs::read(film.join("Film.gif"))?, gif(4));
    assert!(film.join("Feature.xml").exists());
    // Kodi's own copy is named by cover type.
    assert_eq!(fs::read(film.join("poster.gif"))?, gif(4));
    server.abort();
    Ok(())
}

#[tokio::test]
async fn movie_documents_use_selected_language_and_rating_region() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let c = f.db.connect().await?;
    c.execute_batch(
        r#"UPDATE movie_metadata SET original_title='Original',original_language=2,
        translations_json='[{"language":"is","title":"Ís & snjór"}]',
        localized_plots_json='{"is-is":"A < B","fr":"Résumé"}',
        regional_certifications_json='{"gb":"12A","us":"PG-13"}' WHERE id=9;"#,
    )
    .await?;
    for writer in ["kodi", "wdtv", "roksbox"] {
        let mut options = json!({"certification_country":"gb"});
        let revision = if writer == "kodi" {
            options["movie_metadata_language"] = json!(9);
            2
        } else {
            1
        };
        let response=f.call("PUT","movies",&format!("/{writer}"),json!({"revision":revision,"enabled":true,"episode_mappings":false,"options":options}),200).await;
        let preview = f
            .call(
                "POST",
                "movies",
                &format!("/{writer}/preview"),
                json!({"library_id":7,"root_folder_id":2,"revision":response["revision"]}),
                200,
            )
            .await;
        let content = preview["content"].as_str().unwrap();
        assert!(content.contains("<mpaa>12A</mpaa>"), "{content}");
        if writer == "kodi" {
            assert!(
                content.contains("<title>Ís &amp; snjór</title>")
                    && content.contains("<plot>A &lt; B</plot>"),
                "{content}"
            );
        }
    }
    // Original language must prefer the stored original title. A missing region must not reuse a different country's rating.
    f.call("PUT","movies","/kodi",json!({"revision":3,"enabled":true,"episode_mappings":false,"options":{"certification_country":"de","movie_metadata_language":-2}}),200).await;
    let preview = f
        .call(
            "POST",
            "movies",
            "/kodi/preview",
            json!({"library_id":7,"root_folder_id":2,"revision":4}),
            200,
        )
        .await;
    let content = preview["content"].as_str().unwrap();
    assert!(
        content.contains("<title>Original</title>")
            && content.contains("<plot>Résumé</plot>")
            && !content.contains("<mpaa>"),
        "{content}"
    );
    Ok(())
}

#[tokio::test]
async fn kodi_thumb_is_opt_in_and_cannot_publish_private_queries() -> Result<(), Error> {
    let f = Fixture::new().await?;
    library(&f).await?;
    fs::write(f.dir.join("tv/Show/Season 1/two.mkv"), "media")?;
    f.db.connect().await?.execute_batch("INSERT INTO episode_stills(episode_id,url) VALUES (7,'https://artworks.thetvdb.com/one.jpg'),(6,'https://artworks.thetvdb.com/two.jpg?token=private')").await?;
    for (revision, enabled) in [(1, false), (2, true)] {
        f.call("PUT","tv","/kodi",json!({"revision":revision,"enabled":true,"episode_mappings":false,"options":{"episode_image_thumb":enabled}}),200).await;
        let preview = f
            .call(
                "POST",
                "tv",
                "/kodi/preview",
                json!({"library_id":7,"root_folder_id":1,"episode_id":6,"revision":revision+1}),
                200,
            )
            .await;
        let content = preview["content"].as_str().unwrap();
        assert_eq!(
            content.contains("<thumb>https://artworks.thetvdb.com/one.jpg</thumb>"),
            enabled
        );
        assert!(!content.contains("two.jpg"));
    }
    Ok(())
}

/// Writer options follow Sonarr's and Radarr's settings: a PUT changes only the keys it names,
/// refuses keys the writer does not offer, and the documents a pass writes follow the result.
#[tokio::test]
async fn writer_options_choose_the_documents_and_their_lines() -> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    let put = |revision: i64, options: Value, status: u16| {
        let body =
            json!({"enabled":true,"episode_mappings":false,"options":options,"revision":revision});
        f.call("PUT", "movies", "/kodi", body, status)
    };
    put(2, json!({"plex_match_file":true}), 400).await;
    put(2, json!({"movie_nfo":"yes"}), 400).await;
    put(2, json!({"bogus":true}), 400).await;
    let saved = put(
        2,
        json!({"movie_nfo":true,"movie_url":true,"collection_name":false}),
        200,
    )
    .await;
    assert_eq!(
        saved["options"],
        json!({"movie_metadata":true,"movie_metadata_language":1,"movie_nfo":true,"movie_url":true,"collection_name":false,"movie_images":true,"certification_country":"global"})
    );
    // A PUT without options keeps them.
    let kept = f
        .call(
            "PUT",
            "movies",
            "/kodi",
            json!({"enabled":true,"episode_mappings":false,"revision":3}),
            200,
        )
        .await;
    assert_eq!(kept["options"], saved["options"]);
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    let folder = f.dir.join("movies/Film");
    assert!(
        !folder.join("Feature.nfo").exists(),
        "movie_nfo names the document movie.nfo"
    );
    let nfo = fs::read_to_string(folder.join("movie.nfo"))?;
    assert!(nfo.starts_with("<movie><title>"), "{nfo}");
    // Refresh must use the same escaped catalog overview as manual preview.
    assert!(nfo.contains("<plot>C &lt; D &amp; E</plot>"), "{nfo}");
    assert!(
        nfo.ends_with(
            "</movie>\nhttps://www.themoviedb.org/movie/83\nhttps://www.imdb.com/title/tt1234567\n"
        ),
        "{nfo}"
    );
    // URL lines alone, as Radarr writes them with movie metadata off.
    put(4, json!({"movie_metadata":false}), 200).await;
    refreshed(&f, "movies", 7).await?;
    assert!(run(&f).await);
    assert_eq!(
        fs::read_to_string(folder.join("movie.nfo"))?,
        "https://www.themoviedb.org/movie/83\nhttps://www.imdb.com/title/tt1234567\n"
    );
    // With neither, there is no document to preview or write.
    put(5, json!({"movie_url":false}), 200).await;
    let target = json!({"library_id":7,"root_folder_id":2,"revision":6});
    let refused = f.call("POST", "movies", "/kodi/preview", target, 409).await;
    assert_eq!(
        refused["error"]["code"], "metadata_option_disabled",
        "{refused}"
    );
    Ok(())
}

/// The guide and the shared episode document can be switched independently.
#[tokio::test]
async fn kodi_series_options_add_the_guide_and_skip_episode_documents() -> Result<(), Error> {
    let f = Fixture::new().await?;
    library(&f).await?;
    fs::write(f.dir.join("tv/Show/Season 1/two.mkv"), "media fixture")?;
    let options = json!({"series_episode_guide":true,"series_url":true,"episode_metadata":false});
    f.call(
        "PUT",
        "tv",
        "/kodi",
        json!({"enabled":true,"episode_mappings":false,"options":options,"revision":1}),
        200,
    )
    .await;
    refreshed(&f, "tv", 7).await?;
    assert!(run(&f).await);
    assert_eq!(job(&f, "tv").await, None, "nothing failed");
    let show = f.dir.join("tv/Show");
    assert_eq!(
        fs::read_to_string(show.join("tvshow.nfo"))?,
        "<tvshow><title>Example</title><id>99</id><uniqueid type=\"tvdb\" default=\"true\">99</uniqueid><year>2024</year><episodeguide>{\"tvdb\":\"99\"}</episodeguide></tvshow>\nhttps://www.thetvdb.com/?tab=series&id=99\n"
    );
    assert!(!show.join("Season 1/two.nfo").exists());
    Ok(())
}

#[tokio::test]
async fn tv_writer_images_use_the_first_episode_and_survive_cursor_resumption() -> Result<(), Error>
{
    for (writer, poster, still) in [
        ("kodi", "season01-poster.jpg", "two-thumb.jpg"),
        ("wdtv", "Season 1/folder.jpg", "two.metathumb"),
        ("roksbox", "Season 1/Season 1.jpg", "two.jpg"),
    ] {
        let f = Fixture::new().await?;
        library(&f).await?;
        let show = f.dir.join("tv/Show");
        let folder = show.join("Season 1");
        fs::write(folder.join("two.mkv"), b"fixture")?;
        f.call(
            "PUT",
            "tv",
            &format!("/{writer}"),
            json!({"enabled":true,"episode_mappings":false,"revision":1}),
            200,
        )
        .await;
        let c = f.db.connect().await?;
        c.execute_batch("INSERT INTO seasons(series_id,number) VALUES(7,0);
            UPDATE seasons SET banner_url='https://artworks.thetvdb.com/banners/posters/banner.png' WHERE series_id=7 AND number=1;
            INSERT INTO artwork_sources(domain,owner_id,cover_type,remote_url,observed_at) VALUES('series',99,'poster','https://artworks.thetvdb.com/banners/posters/series.png',1);
            INSERT INTO season_posters VALUES(7,0,'https://artworks.thetvdb.com/banners/posters/s.png'),(7,1,'https://artworks.thetvdb.com/banners/posters/s.png');
            INSERT INTO episode_stills VALUES(7,'https://artworks.thetvdb.com/banners/posters/e.png');").await?;
        let images: Images = Arc::default();
        // Distinct dimensions survive JPEG transcoding and expose wrong source selection.
        for (name, width) in [("s", 1), ("e", 1), ("banner", 2), ("series", 3)] {
            let mut image = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(width, 1)
                .write_to(&mut image, image::ImageFormat::Png)?;
            images.lock().unwrap().insert(
                format!("/artworks.thetvdb.com/banners/posters/{name}.png"),
                Some(image.into_inner()),
            );
        }
        let (service, server) = artwork_service(&f, &images).await?;
        refreshed(&f, "tv", 7).await?;
        for _ in 0..12 {
            if !metadata_consumers::sidecars::execute_due_within(
                &f.db,
                Duration::ZERO,
                Some(&service),
            )
            .await
            .unwrap()
            {
                break;
            }
        }
        assert_eq!(job(&f, "tv").await, None, "{writer}");
        for path in [show.join(poster), folder.join(still)] {
            let bytes = fs::read(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
            assert_eq!(
                image::guess_format(&bytes).unwrap(),
                image::ImageFormat::Jpeg
            );
            assert_eq!(image::load_from_memory(&bytes).unwrap().width(), 1);
        }
        if writer == "kodi" {
            assert!(show.join("season-specials-poster.jpg").exists());
            for (name, width) in [("season01-banner.jpg", 2), ("season-all-poster.jpg", 3)] {
                assert_eq!(image::open(show.join(name))?.width(), width);
                assert_eq!(
                    image::guess_format(&fs::read(show.join(name))?)?,
                    image::ImageFormat::Jpeg
                );
            }
        }
        if writer == "kodi" {
            // An absent new banner plus a conflicting still must leave the previous banner active.
            c.execute("UPDATE seasons SET banner_url='https://artworks.thetvdb.com/banners/posters/unavailable.png' WHERE series_id=7 AND number=1",()).await?;
        }
        fs::write(folder.join(still), b"edited")?;
        refreshed(&f, "tv", 7).await?;
        metadata_consumers::sidecars::execute_due(&f.db, Some(&service))
            .await
            .unwrap();
        assert_eq!(fs::read(folder.join(still))?, b"edited");
        if writer == "kodi" {
            assert_eq!(count(&c,"SELECT count(*) FROM metadata_files WHERE retired=0 AND path LIKE '%/season01-banner.jpg'").await,1);
        }
        assert_eq!(
            job(&f, "tv").await.unwrap().1.as_deref(),
            Some("metadata_file_user_owned")
        );
        server.abort();
    }
    Ok(())
}

#[tokio::test]
async fn rescans_recognize_matching_external_documents_without_taking_write_ownership()
-> Result<(), Error> {
    let f = Fixture::new().await?;
    kodi_movie(&f).await?;
    fs::write(f.dir.join("tv/Show/Season 1/two.mkv"), "fixture")?;
    f.call(
        "PUT",
        "tv",
        "/kodi",
        json!({"enabled":true,"episode_mappings":false,"revision":1}),
        200,
    )
    .await;
    let c = f.db.connect().await?;
    for (domain, column, path, content) in [
        (
            "tv",
            "series_id",
            "tv/Show/tvshow.nfo",
            "<tvshow><title>Example</title><notes>External</notes></tvshow>",
        ),
        (
            "movies",
            "movie_id",
            "movies/Film/Feature.nfo",
            r#"<movie><uniqueid type="tmdb">83</uniqueid><notes>External</notes></movie>"#,
        ),
    ] {
        let path = f.dir.join(path);
        fs::write(&path, content)?;
        c.execute_batch(&format!("INSERT INTO rescan_commands(id,media_type,{column},next_attempt_at,created_at) VALUES('{}','{domain}',7,0,1);
            UPDATE rescan_commands SET status='running',attempts=1,started_at=2 WHERE status='queued';
            UPDATE rescan_commands SET status='succeeded',completed_at=3,files_adopted=0,files_removed=0 WHERE status='running';",uuid::Uuid::new_v4())).await?;
        assert!(run(&f).await);
        assert_eq!(job(&f, domain).await, None);
        assert_eq!(
            count(
                &c,
                &format!("SELECT count(*) FROM metadata_imports WHERE {column}=7")
            )
            .await,
            1
        );
        assert_eq!(count(&c,&format!("SELECT count(*) FROM metadata_files WHERE media_type='{domain}' AND path LIKE '%.nfo' AND media_path IS NULL")).await,0);
        assert_eq!(fs::read_to_string(&path)?, content);
    }
    // Both domains have owner 7. Recognition survives normal jobs without
    // authorizing a second registration outside a rescan.
    assert_eq!(count(&c, "SELECT count(*) FROM metadata_imports").await, 2);
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM metadata_write_jobs WHERE import_existing=1"
        )
        .await,
        0
    );
    c.execute("INSERT INTO metadata_imports(path,implementation,movie_id,sha256) SELECT path,'wdtv',movie_id,sha256 FROM metadata_imports WHERE movie_id=7",()).await?;
    assert_eq!(
        count(&c, "SELECT count(*) FROM metadata_imports WHERE movie_id=7").await,
        2
    );
    Ok(())
}
