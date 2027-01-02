use super::*;
use hrrdarr::{api::MediaDomain, v3};

async fn start(file: &std::path::Path) -> Result<(SocketAddr, tokio::task::JoinHandle<()>), Error> {
    let db = Arc::new(Database::open_local(file).await?);
    let router = library::router(db.clone())
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    Ok((
        addr,
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() }),
    ))
}

#[tokio::test]
async fn display_choices_follow_the_domain_and_survive_old_editors_and_reopen() -> Result<(), Error>
{
    let scratch = Sandbox::new();
    let path = scratch.0.join("display.db");
    let (addr, server) = start(&path).await?;
    let endpoint = "/api/v1/config/ui";
    let mut settings = request(addr, "GET", endpoint, "").await.1;
    let tv = json!({"language":"is","locale":"is-IS","time_zone":"Atlantic/Reykjavik","date_style":"short",
        "time_style":"twenty_four","theme":"dark","columns":["profile","size"],"unmonitored":true,
         "first_day_of_week":1,"week_column_header":"short_date","show_relative_dates":true,
         "specials":false,"premieres_only":true,"all_day":true});
    let movies = json!({"language":"en","movie_info_language":"es","locale":"en-GB","time_zone":"America/New_York","date_style":"full",
        "time_style":"twelve","theme":"system","columns":[],"unmonitored":false,"release_types":["digital"]});
    settings["library"]["tv"]["display"] = tv.clone();
    settings["library"]["movies"]["display"] = movies.clone();
    for (scope, key, bad) in [
        ("tv", "language", json!("other")),
        ("tv", "movie_info_language", json!("es")),
        ("movies", "movie_info_language", json!("not a language")),
        ("tv", "locale", json!("abc")),
        ("tv", "time_zone", json!("../../etc/passwd")),
        ("movies", "time_zone", json!("unknown")),
        ("tv", "theme", json!("invalid")),
        ("movies", "first_day_of_week", json!(7)),
        ("tv", "week_column_header", json!("invalid")),
        ("movies", "show_relative_dates", json!("true")),
        ("tv", "columns", json!(["size", "size"])),
        ("tv", "columns", json!(["private"])),
        ("movies", "release_types", json!(["digital", "digital"])),
        ("movies", "specials", json!(true)),
        ("tv", "release_types", json!([])),
    ] {
        let mut invalid = settings.clone();
        invalid["library"][scope]["display"][key] = bad;
        assert_eq!(
            request(addr, "PUT", endpoint, &invalid.to_string()).await.0,
            400,
            "{key}"
        );
    }
    let (code, mut current) = request(addr, "PUT", endpoint, &settings.to_string()).await;
    assert_eq!(code, 200, "{current}");
    assert_eq!(current["revision"], 1);
    assert_eq!(current["library"], settings["library"]);
    for domain in ["tv", "movies"] {
        current["library"][domain]
            .as_object_mut()
            .unwrap()
            .remove("display");
    }
    current["library"]["tv"]["limit"] = json!(50);
    assert_eq!(
        request(addr, "PUT", endpoint, &current.to_string()).await.0,
        200
    );
    assert_eq!(
        request(addr, "PUT", endpoint, &settings.to_string())
            .await
            .0,
        409
    );
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());

    let (addr, server) = start(&path).await?;
    let saved = request(addr, "GET", endpoint, "").await.1;
    assert_eq!(saved["library"]["tv"]["limit"], 50);
    assert_eq!(saved["library"]["tv"]["display"], tv);
    assert_eq!(saved["library"]["movies"]["display"], movies);
    for (app, code, id, library) in [("sonarr", "is", 9, "Safn"), ("radarr", "en", 1, "Library")] {
        let base = format!("/{app}/api/v3");
        assert_eq!(
            request(addr, "GET", &format!("{base}/localization/language"), "")
                .await
                .1["identifier"],
            code
        );
        assert_eq!(
            request(addr, "GET", &format!("{base}/localization"), "")
                .await
                .1["strings"]["Library"],
            library
        );
        let route = format!("{base}/config/ui/1");
        let value = request(addr, "GET", &route, "").await.1;
        assert_eq!(value["uiLanguage"], id);
        // Both pinned ConfigControllers return Accepted for a full UI resource.
        assert_eq!(
            request(addr, "PUT", &route, &value.to_string()).await.0,
            202
        );
    }
    assert_eq!(
        request(addr, "GET", endpoint, "").await.1["library"],
        saved["library"]
    );
    server.abort();
    Ok(())
}

#[tokio::test]
async fn all_required_interface_languages_persist_and_drive_v3() -> Result<(), Error> {
    use hrrdarr::localization::InterfaceLanguage;

    let scratch = Sandbox::new();
    let path = scratch.0.join("display-languages.db");
    let (addr, server) = start(&path).await?;
    let endpoint = "/api/v1/config/ui";

    for &lang in InterfaceLanguage::ALL {
        let mut settings = request(addr, "GET", endpoint, "").await.1;
        settings["library"]["tv"]["display"] = json!({
            "language": lang.code(),
            "locale": lang.default_locale(),
            "time_zone": "UTC",
            "date_style": "short",
            "time_style": "twenty_four",
            "theme": "light",
            "columns": ["year"],
            "unmonitored": false
        });
        let (code, saved) = request(addr, "PUT", endpoint, &settings.to_string()).await;
        assert_eq!(code, 200, "TV save failed for {}: {saved}", lang.code());
        assert_eq!(
            request(addr, "GET", "/sonarr/api/v3/localization/language", "")
                .await
                .1["identifier"],
            lang.code()
        );
        assert_eq!(
            request(addr, "GET", "/sonarr/api/v3/config/ui/1", "")
                .await
                .1["uiLanguage"],
            lang.v3_id(MediaDomain::Tv).unwrap()
        );
        // Movies stays on its own language while TV rotates through all 16 options.
        assert_eq!(
            request(addr, "GET", "/radarr/api/v3/localization/language", "")
                .await
                .1["identifier"],
            "en"
        );
    }

    // Exercise V3 PUT uiLanguage with distinct domain IDs for pt-br (TV=33, Movies=30)
    // and verify movie_info_language inherits the selected movie UI language when omitted.
    assert_eq!(
        request(
            addr,
            "PUT",
            "/sonarr/api/v3/config/ui/1",
            &json!({"uiLanguage": 30}).to_string()
        )
        .await
        .0,
        400
    );
    assert_eq!(
        request(
            addr,
            "PUT",
            "/radarr/api/v3/config/ui/1",
            &json!({"uiLanguage": 33}).to_string()
        )
        .await
        .0,
        400
    );
    assert_eq!(
        request(
            addr,
            "PUT",
            "/sonarr/api/v3/config/ui/1",
            &json!({"uiLanguage": 4}).to_string()
        )
        .await
        .0,
        202
    );
    assert_eq!(
        request(
            addr,
            "PUT",
            "/radarr/api/v3/config/ui/1",
            &json!({"uiLanguage": 30}).to_string()
        )
        .await
        .0,
        202
    );
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());

    let (addr, server) = start(&path).await?;
    assert_eq!(
        request(addr, "GET", "/sonarr/api/v3/localization/language", "")
            .await
            .1["identifier"],
        "de"
    );
    assert_eq!(
        request(addr, "GET", "/radarr/api/v3/localization/language", "")
            .await
            .1["identifier"],
        "pt-br"
    );
    assert_eq!(
        request(addr, "GET", "/sonarr/api/v3/config/ui/1", "")
            .await
            .1["uiLanguage"],
        4
    );
    assert_eq!(
        request(addr, "GET", "/radarr/api/v3/config/ui/1", "")
            .await
            .1["uiLanguage"],
        30
    );
    assert_eq!(
        request(addr, "GET", "/radarr/api/v3/config/ui/1", "")
            .await
            .1["movieInfoLanguage"],
        30
    );
    let persisted = request(addr, "GET", endpoint, "").await.1;
    assert_eq!(persisted["library"]["tv"]["display"]["language"], "de");
    assert_eq!(
        persisted["library"]["movies"]["display"]["language"],
        "pt-br"
    );
    // An idempotent V3 PUT with unchanged uiLanguage must not advance native UI revision.
    let rev_before = persisted["revision"].clone();
    assert_eq!(
        request(
            addr,
            "PUT",
            "/sonarr/api/v3/config/ui/1",
            &json!({"uiLanguage": 4}).to_string()
        )
        .await
        .0,
        202
    );
    assert_eq!(
        request(addr, "GET", endpoint, "").await.1["revision"],
        rev_before
    );
    server.abort();
    Ok(())
}
