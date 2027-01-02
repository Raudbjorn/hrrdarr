use hrrdarr::{
    db::{Database, Error},
    import,
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("hrrdarr-import-api-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
async fn request(addr: SocketAddr, method: &str, path: &str, body: &str) -> (u16, Value) {
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    tokio::task::spawn_blocking(move || {
        let mut stream =
            std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut bytes = Vec::new();
        stream
            .take(9 * 1024 * 1024)
            .read_to_end(&mut bytes)
            .unwrap();
        let response = String::from_utf8(bytes).unwrap();
        let (headers, body) = response.split_once("\r\n\r\n").unwrap();
        let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        (
            status,
            serde_json::from_str(body).expect("import response must be JSON"),
        )
    })
    .await
    .unwrap()
}
#[tokio::test]
async fn initial_import_http_both_domains_modes_and_preservation() -> Result<(), Error> {
    use std::os::unix::fs::{MetadataExt, symlink};
    let scratch = Sandbox::new();
    let db_path = scratch.0.join("library.db");
    let db = Arc::new(Database::open_local(&db_path).await?);
    let c = db.connect().await?;
    let tv_root = scratch.0.join("tv");
    let movie_root = scratch.0.join("movies");
    let incoming = scratch.0.join("incoming");
    for dir in [&tv_root, &movie_root, &incoming] {
        std::fs::create_dir(dir)?;
    }
    c.execute(
        "INSERT INTO series(id,title,path) VALUES(1,'TV',?1)",
        libsql::params![tv_root.to_str().unwrap()],
    )
    .await?;
    c.execute_batch("INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);")
        .await?;
    for id in 1..=8 {
        c.execute(
            "INSERT INTO episodes(id,series_id,season,number,title) VALUES(?1,1,1,?1,'Episode')",
            [id],
        )
        .await?;
        c.execute(
            "INSERT INTO movie_metadata(id,title) VALUES(?1,'Movie')",
            [id],
        )
        .await?;
        let root = movie_root.join(id.to_string());
        std::fs::create_dir(&root)?;
        c.execute(
            "INSERT INTO movies(id,metadata_id,path) VALUES(?1,?1,?2)",
            libsql::params![id, root.to_str().unwrap()],
        )
        .await?;
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = import::router(db.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let mut completed = Vec::new();
    for media in ["episode", "movie"] {
        for (index, mode) in ["copy", "move", "hardlink"].iter().enumerate() {
            let id = index as i64 + 1;
            let source = incoming.join(format!("{media}-{mode}.mkv"));
            let destination = if media == "episode" {
                tv_root.join(format!("{mode}.mkv"))
            } else {
                movie_root.join(id.to_string()).join("file.mkv")
            };
            let bytes = format!("unique {media} {mode} bytes").into_bytes();
            std::fs::write(&source, &bytes)?;
            let source_inode = std::fs::metadata(&source)?.ino();
            let body = json!({"target":{"media_type":media,"id":id},"source":source,"destination":destination,"mode":mode});
            let (status, preview) =
                request(address, "POST", "/api/v1/imports", &body.to_string()).await;
            assert_eq!(status, 202, "{preview}");
            assert_eq!(preview["target"], body["target"]);
            assert_eq!(preview["status"], "preview");
            assert!(!destination.exists());
            assert_eq!(std::fs::read(&source)?, bytes);
            let op = preview["id"].as_str().unwrap();
            let execute = format!("/api/v1/imports/{op}/execute");
            let (status, done) = request(address, "POST", &execute, "").await;
            assert_eq!(status, 200, "{done}");
            assert_eq!(done["status"], "complete");
            assert!(done["error_code"].is_null());
            assert_eq!(std::fs::read(&destination)?, bytes);
            if *mode == "move" {
                assert!(!source.exists());
            } else {
                assert_eq!(std::fs::read(&source)?, bytes);
            }
            if *mode == "hardlink" {
                assert_eq!(std::fs::metadata(&destination)?.ino(), source_inode);
            }
            let (status, retry) = request(address, "POST", &execute, "").await;
            assert_eq!(status, 200, "{retry}");
            assert_eq!(retry["id"], preview["id"]);
            let (_, read) = request(address, "GET", &format!("/api/v1/imports/{op}"), "").await;
            assert_eq!(read["status"], "complete");
            assert_eq!(read["target"], body["target"]);
            let row = c
                .query(
                    "SELECT media_type,size,destination FROM import_history WHERE operation_id=?1",
                    [op],
                )
                .await?
                .next()
                .await?
                .unwrap();
            assert_eq!(row.get::<String>(0)?, media);
            assert_eq!(row.get::<i64>(1)?, bytes.len() as i64);
            assert_eq!(row.get::<String>(2)?, destination.to_str().unwrap());
            // Existing associations are rejected; this proves refusal safety, not replacement support.
            let replacement = incoming.join(format!("replacement-{media}-{mode}"));
            std::fs::write(&replacement, b"replacement")?;
            let mut rejected = body.clone();
            rejected["source"] = json!(replacement);
            let (status, error) =
                request(address, "POST", "/api/v1/imports", &rejected.to_string()).await;
            assert_eq!(status, 409, "{error}");
            assert_eq!(std::fs::read(&destination)?, bytes);
            assert_eq!(std::fs::read(&replacement)?, b"replacement");
            completed.push(op.to_owned());
        }
    }
    assert_eq!(
        c.query("SELECT count(*) FROM import_history", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        6
    );
    assert_eq!(
        c.query(
            "SELECT count(*) FROM episodes WHERE episode_file_id IS NOT NULL",
            ()
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get::<i64>(0)?,
        3
    );
    assert_eq!(
        c.query("SELECT count(*) FROM movie_files", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        3
    );
    // Managed media must never be used as a move source for another unassociated target.
    let protected_source = tv_root.join("copy.mkv");
    let protected_bytes = std::fs::read(&protected_source)?;
    let managed = json!({"target":{"media_type":"movie","id":4},"source":protected_source,"destination":movie_root.join("4/new.mkv"),"mode":"move"});
    let (status, error) = request(address, "POST", "/api/v1/imports", &managed.to_string()).await;
    assert_eq!(status, 409, "{error}");
    assert_eq!(error["error"]["code"], "source_is_library");
    assert_eq!(std::fs::read(&protected_source)?, protected_bytes);
    for alias in [
        protected_source.to_str().unwrap().replace("/tv/", "//tv/"),
        protected_source.to_str().unwrap().replace("/tv/", "/tv/./"),
    ] {
        let mut aliased = managed.clone();
        aliased["source"] = json!(alias);
        let (status, error) =
            request(address, "POST", "/api/v1/imports", &aliased.to_string()).await;
        assert_eq!(status, 400, "{error}");
        assert_eq!(std::fs::read(&protected_source)?, protected_bytes);
    }
    // Two simultaneous executions can serialize or return busy, but cannot duplicate effects.
    let concurrent_source = incoming.join("concurrent.mkv");
    std::fs::write(&concurrent_source, b"concurrent bytes")?;
    let concurrent = json!({"target":{"media_type":"episode","id":6},"source":concurrent_source,"destination":tv_root.join("concurrent.mkv"),"mode":"copy"});
    let (status, preview) =
        request(address, "POST", "/api/v1/imports", &concurrent.to_string()).await;
    assert_eq!(status, 202, "{preview}");
    let execute = format!(
        "/api/v1/imports/{}/execute",
        preview["id"].as_str().unwrap()
    );
    let (first, second) = tokio::join!(
        request(address, "POST", &execute, ""),
        request(address, "POST", &execute, "")
    );
    for (status, response) in [first, second] {
        if status == 409 {
            assert_eq!(response["error"]["code"], "import_busy");
        } else {
            assert_eq!(status, 200, "{response}");
        }
    }
    assert_eq!(request(address, "POST", &execute, "").await.0, 200);
    assert_eq!(
        c.query("SELECT count(*) FROM import_history WHERE episode_id=6", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        1
    );
    let source = incoming.join("untouched.mkv");
    std::fs::write(&source, b"original")?;
    let destination = tv_root.join("occupied.mkv");
    std::fs::write(&destination, b"keep")?;
    let base = json!({"target":{"media_type":"episode","id":4},"source":source,"destination":destination,"mode":"copy"});
    assert_eq!(
        request(address, "POST", "/api/v1/imports", &base.to_string())
            .await
            .0,
        409
    );
    assert_eq!(std::fs::read(&destination)?, b"keep");
    for patch in [
        json!({"mode":"delete"}),
        json!({"target":{"media_type":"movie","id":0}}),
        json!({"unknown":true}),
    ] {
        let mut bad = base.clone();
        for (key, value) in patch.as_object().unwrap() {
            bad[key] = value.clone();
        }
        assert_eq!(
            request(address, "POST", "/api/v1/imports", &bad.to_string())
                .await
                .0,
            400
        );
    }
    let mut outside = base.clone();
    outside["destination"] = json!(scratch.0.join("escape.mkv"));
    assert_eq!(
        request(address, "POST", "/api/v1/imports", &outside.to_string())
            .await
            .0,
        409
    );
    // Each wrong destination is named; "changed since preview" is only for actual changes.
    let subtitle = incoming.join("untouched.srt");
    std::fs::write(&subtitle, b"text")?;
    for (from, to, code) in [
        (
            &source,
            scratch.0.join("escape.mkv"),
            "destination_outside_title",
        ),
        (&source, tv_root.clone(), "destination_outside_title"),
        (
            &source,
            movie_root.join("4/new.mkv"),
            "destination_in_other_title",
        ),
        (
            &source,
            tv_root.join("video.txt"),
            "destination_extension_mismatch",
        ),
        (
            &source,
            tv_root.join("video"),
            "destination_extension_mismatch",
        ),
        (
            &source,
            tv_root.join("video.mp4"),
            "destination_extension_mismatch",
        ),
        (
            &subtitle,
            tv_root.join("video.srt"),
            "unsupported_file_type",
        ),
        (
            &source,
            tv_root.join("gone/video.mkv"),
            "destination_folder_missing",
        ),
        (&source, destination.clone(), "destination_exists"),
    ] {
        let mut wrong = base.clone();
        wrong["source"] = json!(from);
        wrong["destination"] = json!(to);
        let (status, error) = request(address, "POST", "/api/v1/imports", &wrong.to_string()).await;
        assert_eq!(status, 409, "{to:?} {error}");
        assert_eq!(error["error"]["code"], code, "{to:?}");
    }
    assert_eq!(std::fs::read(&destination)?, b"keep");
    let alias = incoming.join("symlink.mkv");
    symlink(&source, &alias)?;
    let mut linked = base.clone();
    linked["source"] = json!(alias);
    linked["destination"] = json!(tv_root.join("linked.mkv"));
    assert_eq!(
        request(address, "POST", "/api/v1/imports", &linked.to_string())
            .await
            .0,
        409
    );
    // A legacy-shaped new preview gets a journal; an old stored preview cannot execute.
    let destination = tv_root.join("changed.mkv");
    let legacy = json!({"episode_id":4,"source":source,"destination":destination,"mode":"move"});
    let (status, preview) = request(address, "POST", "/api/v1/imports", &legacy.to_string()).await;
    assert_eq!(status, 202, "{preview}");
    std::fs::write(&source, b"changed after preview")?;
    let (status, error) = request(
        address,
        "POST",
        &format!(
            "/api/v1/imports/{}/execute",
            preview["id"].as_str().unwrap()
        ),
        "",
    )
    .await;
    assert_eq!(status, 409, "{error}");
    assert_eq!(std::fs::read(&source)?, b"changed after preview");
    assert!(!destination.exists());
    let legacy_id = uuid::Uuid::new_v4().to_string();
    c.execute("INSERT INTO operations(id,media_type,episode_id,source,mode,destination,status,message) VALUES(?1,'episode',5,?2,'copy',?3,'preview','legacy')",libsql::params![legacy_id.clone(),source.to_str().unwrap(),tv_root.join("legacy.mkv").to_str().unwrap()]).await?;
    let (status, error) = request(
        address,
        "POST",
        &format!("/api/v1/imports/{legacy_id}/execute"),
        "",
    )
    .await;
    assert_eq!(status, 409);
    assert_eq!(error["error"]["code"], "preview_required");
    server.abort();
    let _ = server.await;
    drop(c);
    drop(db);
    let reopened = Arc::new(Database::open_local(&db_path).await?);
    for op in completed {
        assert_eq!(
            import::status(reopened.clone(), &op).await.unwrap().status,
            "complete"
        );
    }
    assert_eq!(std::fs::read(source)?, b"changed after preview");
    Ok(())
}

/// api.018 / cmd.014: General manual replacement (TV & Movies, different-path & same-path,
/// recycle-bin retirement, pre-commit rollback preserving original, shared-TV-file retention)
/// and multi-episode manual import (`episode_ids` -> `operation_episodes` +
/// `import_history_episodes`).
#[tokio::test]
async fn manual_replacement_and_multi_episode_import_http_both_domains() -> Result<(), Error> {
    let scratch = Sandbox::new();
    let tv_root = scratch.0.join("tv/Show");
    let tv_other = scratch.0.join("tv/OtherShow");
    let movie_root = scratch.0.join("movies/Film (2024)");
    let incoming = scratch.0.join("incoming");
    let tv_bin = scratch.0.join("tv-bin");
    let movie_bin = scratch.0.join("movie-bin");
    for d in [
        &tv_root,
        &tv_other,
        &movie_root,
        &incoming,
        &tv_bin,
        &movie_bin,
    ] {
        std::fs::create_dir_all(d)?;
    }
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await?);
    let c = db.connect().await?;
    c.execute(
        "INSERT INTO series(id,title,path) VALUES(1,'Show',?1),(2,'OtherShow',?2)",
        libsql::params![tv_root.to_str().unwrap(), tv_other.to_str().unwrap()],
    )
    .await?;
    c.execute_batch("INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1),(2,1,1);")
        .await?;
    c.execute_batch(
        "INSERT INTO episodes(id,series_id,season,number,title) VALUES
            (1,1,1,1,'One'),(2,1,1,2,'Two'),(3,1,1,3,'Three'),(4,2,1,1,'Other');",
    )
    .await?;
    c.execute(
        "INSERT INTO movie_metadata(id,title,year) VALUES(1,'Film',2024)",
        (),
    )
    .await?;
    c.execute(
        "INSERT INTO movies(id,metadata_id,path) VALUES(1,1,?1)",
        [movie_root.to_str().unwrap()],
    )
    .await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let router = import::router(db.clone())
        .merge(hrrdarr::media_files::router(db.clone()))
        .merge(hrrdarr::recycle_bin::router(db.clone()));
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    // Configure recycle bins for both domains so replaced files retire safely into their bins.
    for (domain, bin) in [("tv", &tv_bin), ("movies", &movie_bin)] {
        let (_, cur) = request(address, "GET", &format!("/api/v1/{domain}/recycle-bin"), "").await;
        let (st, res) = request(
            address,
            "PUT",
            &format!("/api/v1/{domain}/recycle-bin"),
            &json!({"revision": cur["revision"], "path": bin, "cleanup_days": 7, "accept_existing_files": false}).to_string(),
        )
        .await;
        assert_eq!(st, 200, "{domain}: {res}");
    }

    // 1) Initial TV import for episode 1, then different-path replacement with replace=true.
    let src1 = incoming.join("ep1-v1.mkv");
    std::fs::write(&src1, b"ep1-v1-bytes")?;
    let dst1 = tv_root.join("Show.S01E01.v1.mkv");
    let (st, prev) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({"target":{"media_type":"episode","id":1},"source":src1,"destination":dst1,"mode":"copy"}).to_string(),
    )
    .await;
    assert_eq!(st, 202, "{prev}");
    assert_eq!(
        request(
            address,
            "POST",
            &format!("/api/v1/imports/{}/execute", prev["id"].as_str().unwrap()),
            ""
        )
        .await
        .0,
        200
    );

    // Without replace=true, replacement is still refused with 409 replacement_unsupported.
    let src2 = incoming.join("ep1-v2.mkv");
    std::fs::write(&src2, b"ep1-v2-bytes")?;
    let dst2 = tv_root.join("Show.S01E01.v2.mkv");
    let (st, err) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({"target":{"media_type":"episode","id":1},"source":src2,"destination":dst2,"mode":"copy"}).to_string(),
    )
    .await;
    assert_eq!(st, 409, "{err}");
    assert_eq!(err["error"]["code"], "replacement_unsupported");

    // With replace=true, different-path TV replacement commits new file and recycles original.
    let (st, prev) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({"target":{"media_type":"episode","id":1},"source":src2,"destination":dst2,"mode":"copy","replace":true}).to_string(),
    )
    .await;
    assert_eq!(st, 202, "{prev}");
    let (st, done) = request(
        address,
        "POST",
        &format!("/api/v1/imports/{}/execute", prev["id"].as_str().unwrap()),
        "",
    )
    .await;
    assert_eq!(st, 200, "{done}");
    assert_eq!(done["status"], "complete");
    assert_eq!(std::fs::read(&dst2)?, b"ep1-v2-bytes");
    assert!(!dst1.exists());
    assert_eq!(
        std::fs::read(tv_bin.join("Show/Show.S01E01.v1.mkv"))?,
        b"ep1-v1-bytes"
    );
    let (_, tv_files) = request(address, "GET", "/api/v1/tv/files?series_id=1", "").await;
    assert_eq!(tv_files["items"].as_array().unwrap().len(), 1);
    assert_eq!(tv_files["items"][0]["relative_path"], "Show.S01E01.v2.mkv");

    // 2) Same-path TV replacement: rollback on pre-commit failure preserves original, then succeeds.
    let src3 = incoming.join("ep1-v3.mkv");
    std::fs::write(&src3, b"ep1-v3-bytes")?;
    let (st, prev_fail) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({"target":{"media_type":"episode","id":1},"source":src3,"destination":dst2,"mode":"copy","replace":true}).to_string(),
    )
    .await;
    assert_eq!(st, 202, "{prev_fail}");
    // Tamper with source after preview -> execute must fail without harming dst2!
    std::fs::write(&src3, b"tampered-bytes")?;
    let (st, err) = request(
        address,
        "POST",
        &format!(
            "/api/v1/imports/{}/execute",
            prev_fail["id"].as_str().unwrap()
        ),
        "",
    )
    .await;
    assert_eq!(st, 409, "{err}");
    assert_eq!(std::fs::read(&dst2)?, b"ep1-v2-bytes");

    // Fresh same-path TV replacement executes cleanly and recycles v2.
    let (st, prev_ok) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({"target":{"media_type":"episode","id":1},"source":src3,"destination":dst2,"mode":"copy","replace":true}).to_string(),
    )
    .await;
    assert_eq!(st, 202, "{prev_ok}");
    let (st, done) = request(
        address,
        "POST",
        &format!(
            "/api/v1/imports/{}/execute",
            prev_ok["id"].as_str().unwrap()
        ),
        "",
    )
    .await;
    assert_eq!(st, 200, "{done}");
    assert_eq!(std::fs::read(&dst2)?, b"tampered-bytes");
    assert_eq!(
        std::fs::read(tv_bin.join("Show/Show.S01E01.v2.mkv"))?,
        b"ep1-v2-bytes"
    );

    // 3) Movie replacement: different-path then same-path, preserving movie_files.id & recycling originals.
    let m1 = incoming.join("movie-v1.mkv");
    let m2 = incoming.join("movie-v2.mkv");
    let m3 = incoming.join("movie-v3.mkv");
    std::fs::write(&m1, b"movie-v1")?;
    std::fs::write(&m2, b"movie-v2")?;
    std::fs::write(&m3, b"movie-v3")?;
    let mdst1 = movie_root.join("Film-v1.mkv");
    let mdst2 = movie_root.join("Film-v2.mkv");
    let (st, p) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({"target":{"media_type":"movie","id":1},"source":m1,"destination":mdst1,"mode":"copy"}).to_string(),
    )
    .await;
    assert_eq!(st, 202, "{p}");
    assert_eq!(
        request(
            address,
            "POST",
            &format!("/api/v1/imports/{}/execute", p["id"].as_str().unwrap()),
            ""
        )
        .await
        .0,
        200
    );
    let orig_movie_file_id: i64 = c
        .query("SELECT id FROM movie_files WHERE movie_id=1", ())
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    let (st, p) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({"target":{"media_type":"movie","id":1},"source":m2,"destination":mdst2,"mode":"copy","replace":true}).to_string(),
    )
    .await;
    assert_eq!(st, 202, "{p}");
    assert_eq!(
        request(
            address,
            "POST",
            &format!("/api/v1/imports/{}/execute", p["id"].as_str().unwrap()),
            ""
        )
        .await
        .0,
        200
    );
    assert_eq!(std::fs::read(&mdst2)?, b"movie-v2");
    assert!(!mdst1.exists());
    assert_eq!(
        std::fs::read(movie_bin.join("Film (2024)/Film-v1.mkv"))?,
        b"movie-v1"
    );
    assert_eq!(
        c.query("SELECT id FROM movie_files WHERE movie_id=1", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        orig_movie_file_id
    );
    let (st, p) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({"target":{"media_type":"movie","id":1},"source":m3,"destination":mdst2,"mode":"copy","replace":true}).to_string(),
    )
    .await;
    assert_eq!(st, 202, "{p}");
    assert_eq!(
        request(
            address,
            "POST",
            &format!("/api/v1/imports/{}/execute", p["id"].as_str().unwrap()),
            ""
        )
        .await
        .0,
        200
    );
    assert_eq!(std::fs::read(&mdst2)?, b"movie-v3");
    assert_eq!(
        std::fs::read(movie_bin.join("Film (2024)/Film-v2.mkv"))?,
        b"movie-v2"
    );

    // 4) Multi-episode manual import via operation_episodes & import_history_episodes + shared retention.
    let multi_src = incoming.join("Show.S01E02E03.mkv");
    std::fs::write(&multi_src, b"multi-ep-bytes")?;
    let multi_dst = tv_root.join("Show.S01E02E03.mkv");
    // Validation errors for episode_ids.
    for (bad, expect) in [
        (
            json!({"target":{"media_type":"movie","id":1},"episode_ids":[1],"source":multi_src,"destination":movie_root.join("x.mkv"),"mode":"copy"}),
            400,
        ),
        (
            json!({"target":{"media_type":"episode","id":2},"episode_ids":[3],"source":multi_src,"destination":multi_dst,"mode":"copy"}),
            400,
        ),
        (
            json!({"target":{"media_type":"episode","id":2},"episode_ids":[2,2],"source":multi_src,"destination":multi_dst,"mode":"copy"}),
            400,
        ),
        (
            json!({"target":{"media_type":"episode","id":2},"episode_ids":[2,4],"source":multi_src,"destination":multi_dst,"mode":"copy"}),
            409,
        ),
    ] {
        assert_eq!(
            request(address, "POST", "/api/v1/imports", &bad.to_string())
                .await
                .0,
            expect,
            "{bad}"
        );
    }
    let (st, multi_prev) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({"target":{"media_type":"episode","id":2},"episode_ids":[2,3],"source":multi_src,"destination":multi_dst,"mode":"copy"}).to_string(),
    )
    .await;
    assert_eq!(st, 202, "{multi_prev}");
    let multi_op = multi_prev["id"].as_str().unwrap().to_owned();
    assert_eq!(
        c.query(
            "SELECT count(*) FROM operation_episodes WHERE operation_id=?",
            [multi_op.clone()]
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get::<i64>(0)?,
        2
    );
    let (st, multi_done) = request(
        address,
        "POST",
        &format!("/api/v1/imports/{multi_op}/execute"),
        "",
    )
    .await;
    assert_eq!(st, 200, "{multi_done}");
    let ep2_fid: i64 = c
        .query("SELECT episode_file_id FROM episodes WHERE id=2", ())
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    let ep3_fid: i64 = c
        .query("SELECT episode_file_id FROM episodes WHERE id=3", ())
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(ep2_fid, ep3_fid);
    assert_eq!(
        c.query("SELECT count(*) FROM import_history_episodes WHERE operation_id=? AND episode_file_id=?", libsql::params![multi_op, ep2_fid]).await?.next().await?.unwrap().get::<i64>(0)?,
        2
    );
    // Same-path replacing ONLY episode 2 while episode 3 still shares the file is rejected.
    let solo_src = incoming.join("Show.S01E02.solo.mkv");
    std::fs::write(&solo_src, b"solo-ep2-bytes")?;
    let (st, err) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({"target":{"media_type":"episode","id":2},"source":solo_src,"destination":multi_dst,"mode":"copy","replace":true}).to_string(),
    )
    .await;
    assert_eq!(st, 409, "{err}");
    assert_eq!(err["error"]["code"], "shared_file_conflict");
    // Different-path replacing ONLY episode 2 preserves the shared original file on disk for episode 3!
    let solo_dst = tv_root.join("Show.S01E02.solo.mkv");
    let (st, solo_prev) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({"target":{"media_type":"episode","id":2},"source":solo_src,"destination":solo_dst,"mode":"copy","replace":true}).to_string(),
    )
    .await;
    assert_eq!(st, 202, "{solo_prev}");
    assert_eq!(
        request(
            address,
            "POST",
            &format!(
                "/api/v1/imports/{}/execute",
                solo_prev["id"].as_str().unwrap()
            ),
            ""
        )
        .await
        .0,
        200
    );
    assert_eq!(std::fs::read(&solo_dst)?, b"solo-ep2-bytes");
    assert_eq!(std::fs::read(&multi_dst)?, b"multi-ep-bytes");
    assert_eq!(
        c.query("SELECT episode_file_id FROM episodes WHERE id=3", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        ep3_fid
    );
    server.abort();
    let _ = server.await;
    Ok(())
}

/// api.018 / api.038 / api.006 / ui.014: Manual import safely creates a missing title/season folder
/// inside a registered root folder (refusing an unmounted empty root with recorded files), applies
/// POSIX chmod (with non-fatal unprivileged chown_group), rewrites file_date mtime (air-date,
/// cinemas, release), and carries movie-level extra files (`movie.nfo`, `poster.jpg`, `.srt`).
#[tokio::test]
async fn manual_import_creates_missing_title_folder_and_applies_permissions_file_date_and_movie_extras()
-> Result<(), Error> {
    use std::os::unix::fs::MetadataExt;
    let scratch = Sandbox::new();
    let tv_root_folder = scratch.0.join("tv-root");
    let movie_root_folder = scratch.0.join("movie-root");
    let incoming_tv = scratch.0.join("in-tv");
    let incoming_movie = scratch.0.join("in-movie");
    for d in [
        &tv_root_folder,
        &movie_root_folder,
        &incoming_tv,
        &incoming_movie,
    ] {
        std::fs::create_dir_all(d)?;
    }
    // Note: title folders below tv_root_folder and movie_root_folder are intentionally NOT created!
    let series_folder = tv_root_folder.join("Missing Show");
    let movie_folder = movie_root_folder.join("Missing Film (2022)");
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await?);
    let c = db.connect().await?;
    c.execute(
        "INSERT INTO root_folders(media_type,path) VALUES('tv',?1),('movies',?2)",
        libsql::params![
            tv_root_folder.to_str().unwrap(),
            movie_root_folder.to_str().unwrap()
        ],
    )
    .await?;
    c.execute(
        "INSERT INTO series(id,title,path) VALUES(1,'Missing Show',?1)",
        [series_folder.to_str().unwrap()],
    )
    .await?;
    c.execute_batch("INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);")
        .await?;
    c.execute_batch(
        "INSERT INTO episodes(id,series_id,season,number,title,air_date,air_date_utc) VALUES
            (1,1,1,1,'Pilot','2023-07-04','2023-07-05T02:00:00Z'),
            (2,1,1,2,'Second','2023-07-11',NULL);",
    )
    .await?;
    c.execute_batch(
        "INSERT INTO movie_metadata(id,title,year,in_cinemas,digital_release,physical_release)
         VALUES(1,'Missing Film',2022,'2022-03-10T00:00:00Z','2022-06-15T00:00:00Z','2022-07-01T00:00:00Z');",
    )
    .await?;
    c.execute(
        "INSERT INTO movies(id,metadata_id,path) VALUES(1,1,?1)",
        [movie_folder.to_str().unwrap()],
    )
    .await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let router = import::router(db.clone()).merge(hrrdarr::import_policy::router(db.clone()));
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    // Enable Linux permissions (0750 + nonexistent chown_group to prove non-fatal handling) & utc_air_date on TV.
    let (st, tv_pol) = request(
        address,
        "PUT",
        "/api/v1/tv/import-policy",
        &json!({
            "revision": 1,
            "skip_free_space_check_when_importing": true,
            "minimum_free_space_mib": 100,
            "download_client_working_folders": "_UNPACK_|_FAILED_",
            "use_hardlinks": false,
            "import_extra_files": true,
            "extra_file_extensions": "srt",
            "set_permissions_linux": true,
            "chmod_folder": "0750",
            "chown_group": "nonexistent_hrrdarr_group_999",
            "file_date": "utc_air_date"
        })
        .to_string(),
    )
    .await;
    assert_eq!(st, 200, "{tv_pol}");

    // Enable Linux permissions (0755), release file_date, and movie extra files on Movies.
    let (st, mov_pol) = request(
        address,
        "PUT",
        "/api/v1/movies/import-policy",
        &json!({
            "revision": 1,
            "skip_free_space_check_when_importing": true,
            "minimum_free_space_mib": 100,
            "download_client_working_folders": "_UNPACK_|_FAILED_",
            "use_hardlinks": false,
            "import_extra_files": true,
            "extra_file_extensions": "srt,nfo,jpg",
            "set_permissions_linux": true,
            "chmod_folder": "755",
            "chown_group": null,
            "file_date": "release"
        })
        .to_string(),
    )
    .await;
    assert_eq!(st, 200, "{mov_pol}");

    // 1) TV import creates Missing Show/Season 01 automatically, sets 0640/0750 modes, and sets UTC air-date mtime.
    let tv_src = incoming_tv.join("ep1.mkv");
    std::fs::write(&tv_src, b"tv-pilot-bytes")?;
    std::fs::write(incoming_tv.join("ep1.en.srt"), b"tv subtitles")?;
    let tv_dst = series_folder.join("Season 01/ep1.mkv");
    assert!(!series_folder.exists());
    let (st, p) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({"target":{"media_type":"episode","id":1},"source":tv_src,"destination":tv_dst,"mode":"copy"}).to_string(),
    )
    .await;
    assert_eq!(st, 202, "{p}");
    let (st, done) = request(
        address,
        "POST",
        &format!("/api/v1/imports/{}/execute", p["id"].as_str().unwrap()),
        "",
    )
    .await;
    assert_eq!(st, 200, "{done}");
    assert_eq!(std::fs::metadata(&tv_dst)?.mode() & 0o777, 0o640);
    assert_eq!(
        std::fs::metadata(series_folder.join("Season 01"))?.mode() & 0o777,
        0o750
    );
    assert_eq!(std::fs::metadata(&series_folder)?.mode() & 0o777, 0o750);
    // 2023-07-05T02:00:00Z == 1688522400
    assert_eq!(std::fs::metadata(&tv_dst)?.mtime(), 1688522400);

    // Switch TV file_date to local_air_date and import episode 2.
    let (st, _) = request(
        address,
        "PUT",
        "/api/v1/tv/import-policy",
        &json!({
            "revision": 2,
            "skip_free_space_check_when_importing": true,
            "minimum_free_space_mib": 100,
            "download_client_working_folders": "_UNPACK_|_FAILED_",
            "use_hardlinks": false,
            "import_extra_files": false,
            "extra_file_extensions": "srt",
            "file_date": "local_air_date"
        })
        .to_string(),
    )
    .await;
    assert_eq!(st, 200);
    let tv_src2 = incoming_tv.join("ep2.mkv");
    std::fs::write(&tv_src2, b"tv-ep2-bytes")?;
    let tv_dst2 = series_folder.join("Season 01/ep2.mkv");
    let (st, p2) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({"target":{"media_type":"episode","id":2},"source":tv_src2,"destination":tv_dst2,"mode":"copy"}).to_string(),
    )
    .await;
    assert_eq!(st, 202, "{p2}");
    assert_eq!(
        request(
            address,
            "POST",
            &format!("/api/v1/imports/{}/execute", p2["id"].as_str().unwrap()),
            ""
        )
        .await
        .0,
        200
    );
    // 2023-07-11 midnight in any UTC offset lies within +/- 14 hours of 1689033600.
    let mtime2 = std::fs::metadata(&tv_dst2)?.mtime();
    assert!(
        (mtime2 - 1689033600).abs() <= 14 * 3600,
        "unexpected local air-date mtime {mtime2}"
    );

    // 2) Movie import creates Missing Film (2022) automatically, applies 0644/0755 & release mtime,
    // and carries over both stem-matched (.srt) and movie-level unassociated (movie.nfo, poster.jpg) extras.
    let mov_src = incoming_movie.join("film.mkv");
    std::fs::write(&mov_src, b"movie-bytes")?;
    std::fs::write(incoming_movie.join("film.en.srt"), b"sub-bytes")?;
    std::fs::write(incoming_movie.join("movie.nfo"), b"<movie/>")?;
    std::fs::write(incoming_movie.join("poster.jpg"), b"poster-bytes")?;
    let mov_dst = movie_folder.join("Missing Film (2022).mkv");
    assert!(!movie_folder.exists());
    let (st, pm) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({"target":{"media_type":"movie","id":1},"source":mov_src,"destination":mov_dst,"mode":"copy"}).to_string(),
    )
    .await;
    assert_eq!(st, 202, "{pm}");
    let (st, dm) = request(
        address,
        "POST",
        &format!("/api/v1/imports/{}/execute", pm["id"].as_str().unwrap()),
        "",
    )
    .await;
    assert_eq!(st, 200, "{dm}");
    assert_eq!(std::fs::metadata(&mov_dst)?.mode() & 0o777, 0o644);
    assert_eq!(std::fs::metadata(&movie_folder)?.mode() & 0o777, 0o755);
    // Earlier of digital_release (2022-06-15T00:00:00Z = 1655251200) and physical_release (2022-07-01).
    assert_eq!(std::fs::metadata(&mov_dst)?.mtime(), 1655251200);
    assert_eq!(
        std::fs::read(movie_folder.join("Missing Film (2022).en.srt"))?,
        b"sub-bytes"
    );
    assert_eq!(std::fs::read(movie_folder.join("movie.nfo"))?, b"<movie/>");
    assert_eq!(
        std::fs::read(movie_folder.join("poster.jpg"))?,
        b"poster-bytes"
    );

    // Both configured roots contain nested titles. Inventory paths start at the title.
    for (media, expected) in [
        ("tv", "Season 01/ep1.en.srt"),
        ("movies", "Missing Film (2022).en.srt"),
    ] {
        let row = c.query("SELECT relative_path FROM subtitle_files WHERE media_type=? AND locally_discovered=1",[media]).await?.next().await?.unwrap();
        assert_eq!(row.get::<String>(0)?, expected);
    }

    // Switch Movies file_date to cinemas and replace movie 1 -> mtime becomes in_cinemas (2022-03-10T00:00:00Z = 1646870400).
    let (st, _) = request(
        address,
        "PUT",
        "/api/v1/movies/import-policy",
        &json!({
            "revision": 2,
            "skip_free_space_check_when_importing": true,
            "minimum_free_space_mib": 100,
            "download_client_working_folders": "_UNPACK_|_FAILED_",
            "use_hardlinks": false,
            "import_extra_files": false,
            "extra_file_extensions": "srt",
            "file_date": "cinemas"
        })
        .to_string(),
    )
    .await;
    assert_eq!(st, 200);
    let mov_src2 = incoming_movie.join("film-v2.mkv");
    std::fs::write(&mov_src2, b"movie-v2-bytes")?;
    let (st, pm2) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({"target":{"media_type":"movie","id":1},"source":mov_src2,"destination":mov_dst,"mode":"copy","replace":true}).to_string(),
    )
    .await;
    assert_eq!(st, 202, "{pm2}");
    assert_eq!(
        request(
            address,
            "POST",
            &format!("/api/v1/imports/{}/execute", pm2["id"].as_str().unwrap()),
            ""
        )
        .await
        .0,
        200
    );
    assert_eq!(std::fs::metadata(&mov_dst)?.mtime(), 1646870400);

    server.abort();
    let _ = server.await;
    Ok(())
}

/// Regression for V3 multi-episode `ManualImport` interoperability: a `Typed` preview (whose
/// `plan.manual_members` is empty) followed by rows in `operation_episodes` must link every
/// listed episode, record all `import_history_episodes` rows, pass post-commit `committed_members`
/// verification to reach `complete`, and refuse execution if any listed episode already has a file
/// (since `Typed` does not authorize replacement).
#[tokio::test]
async fn typed_preview_with_operation_episodes_executes_multi_episode_and_rejects_occupied_member()
-> Result<(), Error> {
    let scratch = Sandbox::new();
    let tv_root = scratch.0.join("tv/Show");
    let incoming = scratch.0.join("incoming");
    std::fs::create_dir_all(&tv_root)?;
    std::fs::create_dir_all(&incoming)?;
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await?);
    let c = db.connect().await?;
    c.execute(
        "INSERT INTO series(id,title,path) VALUES(1,'Show',?1)",
        [tv_root.to_str().unwrap()],
    )
    .await?;
    c.execute_batch("INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);")
        .await?;
    c.execute_batch(
        "INSERT INTO episodes(id,series_id,season,number,title) VALUES
            (1,1,1,1,'One'),(2,1,1,2,'Two'),(3,1,1,3,'Three'),(4,1,1,4,'Four');",
    )
    .await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let router = import::router(db.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    // 1) Happy path: Typed preview (no episode_ids in request) + operation_episodes rows for [1, 2].
    let src = incoming.join("Show.S01E01E02.mkv");
    std::fs::write(&src, b"v3-multi-ep-bytes")?;
    let dst = tv_root.join("Show.S01E01E02.mkv");
    let preview = import::preview(
        db.clone(),
        import::ImportInput::Typed(import::ManualImportRequest {
            quality_id: None,
            languages: None,
            target: hrrdarr::db::MediaTarget::Episode(1),
            source: src.to_str().unwrap().into(),
            mode: import::Mode::Copy,
            destination: dst.to_str().unwrap().into(),
        }),
    )
    .await
    .unwrap();
    let opid = preview.id.to_string();
    c.execute(
        "INSERT INTO operation_episodes(operation_id,episode_id) VALUES(?1,1),(?1,2)",
        [opid.clone()],
    )
    .await?;
    let (st, done) = request(
        address,
        "POST",
        &format!("/api/v1/imports/{opid}/execute"),
        "",
    )
    .await;
    assert_eq!(st, 200, "{done}");
    assert_eq!(done["status"], "complete");
    assert_eq!(std::fs::read(&dst)?, b"v3-multi-ep-bytes");
    let ep1_fid: i64 = c
        .query("SELECT episode_file_id FROM episodes WHERE id=1", ())
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    let ep2_fid: i64 = c
        .query("SELECT episode_file_id FROM episodes WHERE id=2", ())
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(ep1_fid, ep2_fid);
    let hist_members: i64 = c
        .query(
            "SELECT count(*) FROM import_history_episodes WHERE operation_id=?1 AND episode_file_id=?2",
            libsql::params![opid, ep1_fid],
        )
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert_eq!(hist_members, 2);

    // 2) Occupied secondary member: Typed preview for unoccupied ep 3, plus operation_episodes [3, 2]
    // where ep 2 already has a file -> execute must refuse with 409 replacement_unsupported and
    // leave ep 3 unlinked and ep 2's file intact.
    let src2 = incoming.join("Show.S01E03.mkv");
    std::fs::write(&src2, b"must-not-replace")?;
    let dst2 = tv_root.join("Show.S01E03.mkv");
    let preview2 = import::preview(
        db.clone(),
        import::ImportInput::Typed(import::ManualImportRequest {
            quality_id: None,
            languages: None,
            target: hrrdarr::db::MediaTarget::Episode(3),
            source: src2.to_str().unwrap().into(),
            mode: import::Mode::Copy,
            destination: dst2.to_str().unwrap().into(),
        }),
    )
    .await
    .unwrap();
    let opid2 = preview2.id.to_string();
    c.execute(
        "INSERT INTO operation_episodes(operation_id,episode_id) VALUES(?1,3),(?1,2)",
        [opid2.clone()],
    )
    .await?;
    let (st, err) = request(
        address,
        "POST",
        &format!("/api/v1/imports/{opid2}/execute"),
        "",
    )
    .await;
    assert_eq!(st, 409, "{err}");
    assert_eq!(err["error"]["code"], "replacement_unsupported");
    assert!(!dst2.exists());
    assert!(
        c.query("SELECT episode_file_id FROM episodes WHERE id=3", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<Option<i64>>(0)?
            .is_none()
    );
    assert_eq!(
        c.query("SELECT episode_file_id FROM episodes WHERE id=2", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get::<i64>(0)?,
        ep2_fid
    );

    server.abort();
    let _ = server.await;
    Ok(())
}

/// #892: Extended manual import validates domain-scoped `indexer_flags`, TV-only `release_type`,
/// and `release_group` length/NUL constraints, and persists accepted metadata into `file_metadata`.
#[tokio::test]
async fn manual_import_persists_indexer_flags_and_release_type_and_validates_domains()
-> Result<(), Error> {
    let scratch = Sandbox::new();
    let tv_root = scratch.0.join("tv/Show");
    let movie_root = scratch.0.join("movies/Film (2024)");
    let incoming = scratch.0.join("incoming");
    std::fs::create_dir_all(&tv_root)?;
    std::fs::create_dir_all(&movie_root)?;
    std::fs::create_dir_all(&incoming)?;
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await?);
    let c = db.connect().await?;
    c.execute(
        "INSERT INTO series(id,title,path) VALUES(1,'Show',?1)",
        [tv_root.to_str().unwrap()],
    )
    .await?;
    c.execute_batch(
        "INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);
         INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'Pilot');
         INSERT INTO movie_metadata(id,title,year) VALUES(1,'Film',2024);",
    )
    .await?;
    c.execute(
        "INSERT INTO movies(id,metadata_id,path) VALUES(1,1,?1)",
        [movie_root.to_str().unwrap()],
    )
    .await?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let router = import::router(db.clone());
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });

    let tv_src = incoming.join("Show.S01E01.1080p.mkv");
    let movie_src = incoming.join("Film.2024.1080p.mkv");
    std::fs::write(&tv_src, b"tv-meta-bytes")?;
    std::fs::write(&movie_src, b"movie-meta-bytes")?;
    let tv_dst = tv_root.join("Show.S01E01.mkv");
    let movie_dst = movie_root.join("Film (2024).mkv");

    // Validation refusals: movie release_type, out-of-range TV flags (>511), negative flags,
    // out-of-range TV release_type (>3), and NUL in release_group.
    for bad in [
        json!({"target":{"media_type":"movie","id":1},"source":movie_src,"destination":movie_dst,"mode":"copy","release_type":1}),
        json!({"target":{"media_type":"episode","id":1},"source":tv_src,"destination":tv_dst,"mode":"copy","indexer_flags":512}),
        json!({"target":{"media_type":"movie","id":1},"source":movie_src,"destination":movie_dst,"mode":"copy","indexer_flags":4096}),
        json!({"target":{"media_type":"episode","id":1},"source":tv_src,"destination":tv_dst,"mode":"copy","indexer_flags":-1}),
        json!({"target":{"media_type":"episode","id":1},"source":tv_src,"destination":tv_dst,"mode":"copy","release_type":4}),
        json!({"target":{"media_type":"episode","id":1},"source":tv_src,"destination":tv_dst,"mode":"copy","release_group":"Bad\u{0000}Grp"}),
    ] {
        let (st, body) = request(address, "POST", "/api/v1/imports", &bad.to_string()).await;
        assert_eq!(st, 400, "expected 400 for {bad}, got {body}");
    }

    // TV execute persists release_group, indexer_flags (G_Freeleech|G_Internal = 1|32 = 33), and release_type (2 = MultiEpisode).
    let (st, tv_prev) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({
            "target":{"media_type":"episode","id":1},
            "source":tv_src,
            "destination":tv_dst,
            "mode":"copy",
            "release_group":"NTb",
            "indexer_flags":33,
            "release_type":2
        })
        .to_string(),
    )
    .await;
    assert_eq!(st, 202, "{tv_prev}");
    let (st, tv_done) = request(
        address,
        "POST",
        &format!(
            "/api/v1/imports/{}/execute",
            tv_prev["id"].as_str().unwrap()
        ),
        "",
    )
    .await;
    assert_eq!(st, 200, "{tv_done}");
    let tv_meta = c
        .query(
            "SELECT release_group,indexer_flags,release_type FROM file_metadata WHERE media_type='tv'",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap();
    assert_eq!(tv_meta.get::<Option<String>>(0)?.as_deref(), Some("NTb"));
    assert_eq!(tv_meta.get::<Option<i64>>(1)?, Some(33));
    assert_eq!(tv_meta.get::<Option<i64>>(2)?, Some(2));
    drop(tv_meta);

    // Movie execute persists release_group and Movie-catalog indexer_flags (Freeleech|Nuked = 1|2048 = 2049) with null release_type.
    let (st, mov_prev) = request(
        address,
        "POST",
        "/api/v1/imports",
        &json!({
            "target":{"media_type":"movie","id":1},
            "source":movie_src,
            "destination":movie_dst,
            "mode":"copy",
            "release_group":"SPARKS",
            "indexer_flags":2049
        })
        .to_string(),
    )
    .await;
    assert_eq!(st, 202, "{mov_prev}");
    let (st, mov_done) = request(
        address,
        "POST",
        &format!(
            "/api/v1/imports/{}/execute",
            mov_prev["id"].as_str().unwrap()
        ),
        "",
    )
    .await;
    assert_eq!(st, 200, "{mov_done}");
    assert_eq!(mov_done["status"], "complete", "{mov_done}");
    let mov_meta = c
        .query(
            "SELECT release_group,indexer_flags,release_type FROM file_metadata WHERE media_type='movies'",
            (),
        )
        .await?
        .next()
        .await?
        .unwrap();
    assert_eq!(
        mov_meta.get::<Option<String>>(0)?.as_deref(),
        Some("SPARKS")
    );
    assert_eq!(mov_meta.get::<Option<i64>>(1)?, Some(2049));
    assert_eq!(mov_meta.get::<Option<i64>>(2)?, None);

    server.abort();
    let _ = server.await;
    Ok(())
}
