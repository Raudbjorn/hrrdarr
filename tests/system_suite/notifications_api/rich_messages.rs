use super::*;

#[tokio::test]
async fn tv_links_use_series_ids_and_reject_unknown_discord_fields() {
    let h = harness().await;
    let (code, _) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "Bad",
                "discord",
                json!({"grab_fields":"quality,unknown"}),
                json!({"webhook_url":format!("{}/discord",h.fake_base)}),
                tv_only(json!({"on_grab":true})),
            ),
        )
        .await;
    assert_eq!(code, 400);
    let (code, response) = h
        .call(
            "POST",
            "/api/v1/notifications",
            input(
                "TV",
                "gotify",
                json!({"server_url":h.fake_base,"include_tvmaze":true,"preferred_link":"tvmaze"}),
                json!({"app_token":"private"}),
                tv_only(json!({"on_grab":true})),
            ),
        )
        .await;
    assert_eq!(code, 201, "{response}");
    h.sql(r#"INSERT INTO series(id,title,path,tvdb_id,tvmaze_id) VALUES(1,'Show','/tv/show',101,202);
    INSERT INTO notification_events(kind,scope,subject_id,payload_json,tag_ids_json,created_at) VALUES('grab','tv',1,'{"release_title":"Show.S01E01.720p"}','[]',1);"#).await;
    h.pump().await;
    let j = h
        .seen()
        .into_iter()
        .find(|r| r.target == "/message")
        .unwrap()
        .json();
    assert!(
        j["message"]
            .as_str()
            .unwrap()
            .contains("[TVDb](https://thetvdb.com/dereferrer/series/101)")
    );
    assert_eq!(
        j["extras"]["client::notification"]["click"]["url"],
        "https://www.tvmaze.com/shows/202"
    );
    assert!(j["extras"]["client::notification"]["bigImageUrl"].is_null());
}

#[tokio::test]
async fn rich_destinations_use_saved_options_and_event_metadata() {
    let h = harness().await;
    for (name, settings, secrets) in [
        (
            "discord",
            json!({"author":"Library", "grab_fields":"poster,fanart,links,rating,genres,release", "import_fields":"quality,video_codec,subtitles", "manual_interaction_fields":"overview"}),
            json!({"webhook_url":format!("{}/discord-private",h.fake_base)}),
        ),
        (
            "apprise",
            json!({"server_url":h.fake_base,"tags":"room","notification_type":"warning","include_poster":true}),
            json!({"stateless_urls":"secret://private"}),
        ),
        (
            "gotify",
            json!({"server_url":h.fake_base,"include_poster":true,"include_imdb":true,"preferred_link":"imdb"}),
            json!({"app_token":"private"}),
        ),
        (
            "pushcut",
            json!({"notification_name":"Watch","include_poster":true,"time_sensitive":true,"include_trakt":true}),
            json!({"api_key":"private"}),
        ),
        (
            "telegram",
            json!({"chat_id":"42","include_app_name":true,"include_instance_name":true,"include_tmdb":true,"preview_link":"tmdb"}),
            json!({"bot_token":"private"}),
        ),
    ] {
        let (code, response) = h.call(
            "POST",
            "/api/v1/notifications",
            input(
                name,
                name,
                settings,
                secrets,
                both(
                    json!({"on_grab":true}),
                    json!({"on_grab":true,"on_import":true,"on_manual_interaction_required":true}),
                ),
            ),
        )
        .await;
        assert_eq!(code, 201, "{name}: {response}");
        assert!(!response.to_string().contains("private"));
    }
    h.sql(r#"INSERT INTO movie_metadata(id,tmdb_id,title,year,imdb_id,overview,genres_json,ratings_json) VALUES(1,201,'Film',2020,'tt1234567','The plot','["Drama"]','[{"source":"imdb","value":8,"votes":2}]');
        INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/film');
        INSERT INTO artwork_sources(domain,owner_id,cover_type,remote_url,observed_at) VALUES('movie',201,'poster','https://img.example/p.jpg',1),('movie',201,'fanart','https://img.example/f.jpg',1);
        INSERT INTO notification_events(kind,scope,subject_id,payload_json,tag_ids_json,created_at) VALUES
        ('grab','movies',1,'{"release_title":"Film.2020.1080p.WEB-DL-GROUP"}','[]',1),
        ('import','movies',1,'{"is_upgrade":0,"facts":{"quality":"WEBDL-1080p","mediaInfo":{"videoCodec":"AVC","subtitles":"French"}}}','[]',1),
        ('manual_interaction','movies',1,'{"release_title":"Film"}','[]',1);"#).await;
    h.pump().await;
    let seen = h.seen();
    let body = |target: &str| seen.iter().find(|r| r.target == target).unwrap().json();
    let poster = "https://img.example/p.jpg";
    let a = body("/notify");
    assert_eq!(a["attachment"], poster);
    assert_eq!(a["type"], "warning");
    assert_eq!(a["tag"], "room");
    let g = body("/message");
    assert_eq!(g["extras"]["client::notification"]["bigImageUrl"], poster);
    assert_eq!(
        g["extras"]["client::notification"]["click"]["url"],
        "https://www.imdb.com/title/tt1234567/"
    );
    assert!(g["message"].as_str().unwrap().contains("[IMDb]"));
    let p = body("/v1/notifications/Watch");
    assert_eq!(p["isTimeSensitive"], true);
    assert_eq!(p["image"], poster);
    assert_eq!(p["actions"][0]["name"], "Trakt");
    let t = body("/botprivate/sendMessage");
    assert!(
        t["text"]
            .as_str()
            .unwrap()
            .starts_with("<b>hrrdarr [hrrdarr]")
    );
    assert_eq!(
        t["link_preview_options"]["url"],
        "https://www.themoviedb.org/movie/201"
    );
    let embeds: Vec<_> = seen
        .iter()
        .filter(|r| r.target == "/discord-private")
        .map(|r| r.json()["embeds"][0].take())
        .collect();
    let grab = embeds
        .iter()
        .find(|e| e["thumbnail"]["url"] == poster)
        .unwrap();
    assert_eq!(grab["image"]["url"], "https://img.example/f.jpg");
    assert_eq!(grab["author"]["name"], "Library");
    assert!(grab["fields"].to_string().contains("Drama"));
    assert!(grab["fields"].to_string().contains("Rating"));
    assert!(
        embeds
            .iter()
            .any(|e| e["fields"][1]["value"] == "AVC" && e["thumbnail"].is_null())
    );
    assert!(embeds.iter().any(
        |e| e["fields"][0]["value"] == "The plot" && e["fields"].as_array().unwrap().len() == 1
    ));
}
