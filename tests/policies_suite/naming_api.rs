use hrrdarr::{db::Database, naming};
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
            std::env::temp_dir().join(format!("hrrdarr-naming-api-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
async fn open_db() -> (Sandbox, Arc<Database>) {
    let scratch = Sandbox::new();
    let path = scratch.0.join("db");
    let db = Arc::new(Database::open_local(&path).await.unwrap());
    (scratch, db)
}
async fn serve(db: Arc<Database>) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = naming::router(db);
    (
        address,
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        }),
    )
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
        let status: u16 = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        (
            status,
            if status == 204 {
                assert!(body.is_empty());
                Value::Null
            } else {
                serde_json::from_str(body).expect("naming response must be JSON")
            },
        )
    })
    .await
    .unwrap()
}
/// Percent-encodes a query value so token syntax like `{Series Title}` survives
/// as one path segment on the raw HTTP request line this harness writes by hand.
fn encode_query_value(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

const TV_ROUTE: &str = "/api/v1/tv/config/naming";
const MOVIES_ROUTE: &str = "/api/v1/movies/config/naming";

fn fresh_tv_body(revision: i64) -> Value {
    json!({
        "revision": revision,
        "rename_enabled": false,
        "replace_illegal_characters": true,
        "colon_replacement": "smart",
        "custom_colon_replacement": null,
        "standard_episode_format": null,
        "daily_episode_format": null,
        "anime_episode_format": null,
        "series_folder_format": null,
        "season_folder_format": "Season {season}",
        "specials_folder_format": "Specials",
        "multi_episode_style": null
    })
}
fn fresh_movie_body(revision: i64) -> Value {
    json!({
        "revision": revision,
        "rename_enabled": false,
        "replace_illegal_characters": true,
        "colon_replacement": "smart",
        "custom_colon_replacement": null,
        "standard_movie_format": null,
        "movie_folder_format": null
    })
}

#[tokio::test]
async fn fresh_install_returns_seeded_defaults_for_both_domains() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;
    let (status, tv) = request(address, "GET", TV_ROUTE, "").await;
    assert_eq!(status, 200, "{tv}");
    // Naming works as soon as it is turned on, for every series type (#447).
    let mut expected = fresh_tv_body(3);
    for (field, format) in [
        (
            "standard_episode_format",
            "{Series Title} - S{season:00}E{episode:00} - {Episode Title} [{Quality Title}]",
        ),
        (
            "daily_episode_format",
            "{Series Title} - {Air-Date} - {Episode Title} [{Quality Title}]",
        ),
        (
            "anime_episode_format",
            "{Series Title} - S{season:00}E{episode:00} - {Episode Title} [{Quality Title}]",
        ),
    ] {
        expected[field] = json!(format);
    }
    expected["multi_episode_style"] = json!(5);
    assert_eq!(tv, expected);
    let (status, movies) = request(address, "GET", MOVIES_ROUTE, "").await;
    assert_eq!(status, 200, "{movies}");
    assert_eq!(movies, fresh_movie_body(1));
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn tv_put_round_trip_updates_and_bumps_revision() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;
    let mut body = fresh_tv_body(3);
    body["rename_enabled"] = json!(true);
    body["standard_episode_format"] = json!("{Series Title} - S{season:00}E{episode:00}");
    let (status, updated) = request(address, "PUT", TV_ROUTE, &body.to_string()).await;
    assert_eq!(status, 200, "{updated}");
    assert_eq!(updated["revision"], 4);
    assert_eq!(updated["rename_enabled"], true);
    assert_eq!(
        updated["standard_episode_format"],
        "{Series Title} - S{season:00}E{episode:00}"
    );
    let (status, fetched) = request(address, "GET", TV_ROUTE, "").await;
    assert_eq!(status, 200);
    assert_eq!(fetched, updated);
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn tv_put_stale_revision_conflicts_and_leaves_state_unchanged() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;
    let mut first = fresh_tv_body(3);
    first["rename_enabled"] = json!(true);
    let (status, _) = request(address, "PUT", TV_ROUTE, &first.to_string()).await;
    assert_eq!(status, 200);
    let mut stale = fresh_tv_body(3);
    // Keep the stale request valid so it reaches revision validation.
    stale["standard_episode_format"] = json!("S{season:00}E{episode:00}");
    let (status, error) = request(address, "PUT", TV_ROUTE, &stale.to_string()).await;
    assert_eq!(status, 409, "{error}");
    assert_eq!(error["error"]["code"], "naming_revision_conflict");
    let (_, fetched) = request(address, "GET", TV_ROUTE, "").await;
    assert_eq!(fetched["revision"], 4);
    assert_eq!(fetched["rename_enabled"], true);
    assert_eq!(fetched["standard_episode_format"], Value::Null);
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn tv_put_omitting_nullable_field_is_rejected() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;
    let base = fresh_tv_body(3);
    for key in [
        "standard_episode_format",
        "daily_episode_format",
        "anime_episode_format",
        "series_folder_format",
        "season_folder_format",
        "specials_folder_format",
        "multi_episode_style",
        "custom_colon_replacement",
    ] {
        let mut missing = base.clone();
        missing.as_object_mut().unwrap().remove(key);
        let (status, error) = request(address, "PUT", TV_ROUTE, &missing.to_string()).await;
        assert_eq!(status, 400, "omitting {key} should be a hard 400: {error}");
        assert_eq!(error["error"]["code"], "invalid_naming_config");
    }
    let (_, fetched) = request(address, "GET", TV_ROUTE, "").await;
    assert_eq!(
        fetched["revision"], 3,
        "no rejected attempt may have written"
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn tv_put_rejects_unknown_token_naming_it() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;
    let mut body = fresh_tv_body(3);
    body["standard_episode_format"] = json!("{Not A Real Token}");
    let (status, error) = request(address, "PUT", TV_ROUTE, &body.to_string()).await;
    assert_eq!(status, 400, "{error}");
    assert_eq!(error["error"]["code"], "unknown_naming_token");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("{Not A Real Token}")
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn tv_put_rejects_movie_token_as_cross_domain() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;
    let mut body = fresh_tv_body(3);
    body["standard_episode_format"] = json!("{Movie Title}");
    let (status, error) = request(address, "PUT", TV_ROUTE, &body.to_string()).await;
    assert_eq!(status, 400, "{error}");
    assert_eq!(error["error"]["code"], "cross_domain_naming_token");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("{Movie Title}")
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn tv_put_rejects_token_not_allowed_in_field() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;
    let mut body = fresh_tv_body(3);
    body["series_folder_format"] = json!("{Series Title} [{Quality Title}]");
    let (status, error) = request(address, "PUT", TV_ROUTE, &body.to_string()).await;
    assert_eq!(status, 400, "{error}");
    assert_eq!(error["error"]["code"], "naming_token_not_allowed_in_field");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("{Quality Title}")
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn put_rejects_inconsistent_colon_replacement_and_custom_text() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;
    let mut text_without_custom_mode = fresh_tv_body(3);
    text_without_custom_mode["colon_replacement"] = json!("dash");
    text_without_custom_mode["custom_colon_replacement"] = json!("~");
    let (status, error) = request(
        address,
        "PUT",
        TV_ROUTE,
        &text_without_custom_mode.to_string(),
    )
    .await;
    assert_eq!(status, 400, "{error}");
    assert_eq!(error["error"]["code"], "invalid_naming_config");

    let mut custom_mode_without_text = fresh_tv_body(3);
    custom_mode_without_text["colon_replacement"] = json!("custom");
    let (status, error) = request(
        address,
        "PUT",
        TV_ROUTE,
        &custom_mode_without_text.to_string(),
    )
    .await;
    assert_eq!(status, 400, "{error}");
    assert_eq!(error["error"]["code"], "invalid_naming_config");

    let (_, fetched) = request(address, "GET", TV_ROUTE, "").await;
    assert_eq!(
        fetched["revision"], 3,
        "no rejected attempt may have written"
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn examples_render_configured_formats_against_fixed_facts() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;

    let mut tv_body = fresh_tv_body(3);
    tv_body["colon_replacement"] = json!("dash");
    tv_body["standard_episode_format"] =
        json!("{Series Title} - S{season:00}E{episode:00} - {Episode Title} [{Quality Title}]");
    let (status, _) = request(address, "PUT", TV_ROUTE, &tv_body.to_string()).await;
    assert_eq!(status, 200);
    let (status, tv_examples) = request(address, "GET", &format!("{TV_ROUTE}/examples"), "").await;
    assert_eq!(status, 200, "{tv_examples}");
    assert_eq!(
        tv_examples["standard_episode_format"],
        "Halcyon Vale - S03E07 - The Long Dark [WEBDL-1080p]"
    );

    let mut movie_body = fresh_movie_body(1);
    movie_body["colon_replacement"] = json!("dash");
    movie_body["standard_movie_format"] =
        json!("{Movie Title} ({Release Year}) {Edition Tags} [{Quality Title}]");
    let (status, _) = request(address, "PUT", MOVIES_ROUTE, &movie_body.to_string()).await;
    assert_eq!(status, 200);
    let (status, movie_examples) =
        request(address, "GET", &format!("{MOVIES_ROUTE}/examples"), "").await;
    assert_eq!(status, 200, "{movie_examples}");
    assert_eq!(
        movie_examples["standard_movie_format"],
        "The Wandering Harbor (2023) Director's Cut [Bluray-1080p]"
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn examples_query_override_previews_without_persisting() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;
    let mut body = fresh_tv_body(3);
    body["colon_replacement"] = json!("dash");
    body["standard_episode_format"] = json!("{Series Title} {season:0}x{episode:0}");
    let (status, _) = request(address, "PUT", TV_ROUTE, &body.to_string()).await;
    assert_eq!(status, 200);

    let overridden = format!(
        "{TV_ROUTE}/examples?standard_episode_format={}",
        encode_query_value("{Series Title} S{season:00}E{episode:00}")
    );
    let (status, preview) = request(address, "GET", &overridden, "").await;
    assert_eq!(status, 200, "{preview}");
    assert_eq!(preview["standard_episode_format"], "Halcyon Vale S03E07");

    let (_, stored) = request(address, "GET", TV_ROUTE, "").await;
    assert_eq!(
        stored["standard_episode_format"], "{Series Title} {season:0}x{episode:0}",
        "the query override must not have been persisted"
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn examples_override_away_from_custom_colon_does_not_require_stored_custom_text() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;
    let mut body = fresh_tv_body(3);
    body["colon_replacement"] = json!("custom");
    body["custom_colon_replacement"] = json!("~");
    body["standard_episode_format"] = json!("S{season:00}E{episode:00} {Episode Title}");
    let (status, _) = request(address, "PUT", TV_ROUTE, &body.to_string()).await;
    assert_eq!(status, 200);

    // Overriding colon_replacement away from the stored `custom` mode, with no
    // custom_colon_replacement override, must not fall back to the stored "~" and
    // fail validate_common (which rejects custom text outside custom mode).
    let overridden = format!("{TV_ROUTE}/examples?colon_replacement=smart");
    let (status, preview) = request(address, "GET", &overridden, "").await;
    assert_eq!(status, 200, "{preview}");
    // The saved template includes the required numbering.
    assert_eq!(preview["standard_episode_format"], "S03E07 The Long Dark");
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn examples_rejects_wrong_domain_query_parameter() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;
    let (status, error) = request(
        address,
        "GET",
        &format!("{TV_ROUTE}/examples?standard_movie_format=X"),
        "",
    )
    .await;
    assert_eq!(status, 400, "{error}");
    let (status, error) = request(
        address,
        "GET",
        &format!("{MOVIES_ROUTE}/examples?standard_episode_format=X"),
        "",
    )
    .await;
    assert_eq!(status, 400, "{error}");
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn put_tv_config_does_not_affect_movie_config_and_vice_versa() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;

    let mut tv_body = fresh_tv_body(3);
    tv_body["rename_enabled"] = json!(true);
    tv_body["standard_episode_format"] = json!("{Series Title} {season:0}x{episode:0}");
    let (status, _) = request(address, "PUT", TV_ROUTE, &tv_body.to_string()).await;
    assert_eq!(status, 200);
    let (_, movies_after_tv_put) = request(address, "GET", MOVIES_ROUTE, "").await;
    assert_eq!(
        movies_after_tv_put,
        fresh_movie_body(1),
        "a TV write must not touch the movie singleton row"
    );

    let mut movie_body = fresh_movie_body(1);
    movie_body["rename_enabled"] = json!(true);
    movie_body["standard_movie_format"] = json!("{Movie Title}");
    let (status, _) = request(address, "PUT", MOVIES_ROUTE, &movie_body.to_string()).await;
    assert_eq!(status, 200);
    let (_, tv_after_movie_put) = request(address, "GET", TV_ROUTE, "").await;
    assert_eq!(tv_after_movie_put["revision"], 4);
    assert_eq!(tv_after_movie_put["rename_enabled"], true);
    assert_eq!(
        tv_after_movie_put["standard_episode_format"], "{Series Title} {season:0}x{episode:0}",
        "a movie write must not touch the TV singleton row"
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn examples_renders_episode_title_only_template_against_fixture_with_title() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;
    // #294: such a format can no longer be saved, so the preview takes it as a draft.
    let draft = encode_query_value("{Episode Title}");
    let path = format!("{TV_ROUTE}/examples?standard_episode_format={draft}");
    let (status, preview) = request(address, "GET", &path, "").await;
    assert_eq!(status, 200, "{preview}");
    assert_eq!(preview["standard_episode_format"], "The Long Dark");
    // Residual risk (docs/naming-api.md): the fixed example episode always has a
    // title, so this only proves the happy path renders. This API exposes no way to
    // inject a no-title fixture into `/examples` to exercise that failure over HTTP.
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn custom_format_examples_are_available_in_both_domains() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;
    // #294: saved formats must identify their item, so each starts with its own tokens.
    for (route, field, mut body, identity, shown) in [
        (
            TV_ROUTE,
            "standard_episode_format",
            fresh_tv_body(3),
            "{season:0}x{episode:0}",
            "3x7",
        ),
        (
            MOVIES_ROUTE,
            "standard_movie_format",
            fresh_movie_body(1),
            "{Movie Title}",
            "The Wandering Harbor",
        ),
    ] {
        let formats = "{[Custom Formats:-x265]} {CUSTOM.FORMAT:x265} {-Custom Format:absent}";
        body[field] = json!(format!("{identity} {formats}"));
        let (status, result) = request(address, "PUT", route, &body.to_string()).await;
        assert_eq!(status, 200, "{result}");
        let (status, result) = request(address, "GET", &format!("{route}/examples"), "").await;
        assert_eq!(status, 200, "{result}");
        assert_eq!(result[field], format!("{shown} [Surround Sound] X265"));
    }
    server.abort();
    let _ = server.await;
}

/// #294: a format has to tell apart what it names. Previews of drafts still render.
#[tokio::test]
async fn formats_that_cannot_identify_an_item_are_refused_and_older_ones_reported() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db.clone()).await;
    let save = async |route: &str, field: &str, format: &str| {
        let (_, mut body) = request(address, "GET", route, "").await;
        body[field] = json!(format);
        request(address, "PUT", route, &body.to_string()).await
    };
    for (route, field, label, refused, accepted) in [
        (
            TV_ROUTE,
            "standard_episode_format",
            "Standard episode format",
            "{Series Title} S{season:00}",
            "S{season:00}E{episode:00}",
        ),
        (
            TV_ROUTE,
            "daily_episode_format",
            "Daily episode format",
            "{Series Title}",
            "{Air-Date}",
        ),
        (
            TV_ROUTE,
            "anime_episode_format",
            "Anime episode format",
            "{Episode Title}",
            "{absolute:000}",
        ),
        (
            TV_ROUTE,
            "series_folder_format",
            "Series folder format",
            "-1",
            "{Series Title}",
        ),
        (
            TV_ROUTE,
            "season_folder_format",
            "Season folder format",
            "{Series Title}",
            "Season {season:0}",
        ),
        (
            MOVIES_ROUTE,
            "standard_movie_format",
            "Standard movie format",
            "{Release Year}",
            "{Movie Title}",
        ),
        (
            MOVIES_ROUTE,
            "movie_folder_format",
            "Movie folder format",
            "ZZZZ",
            "{Movie Title} ({Release Year})",
        ),
        (
            MOVIES_ROUTE,
            "movie_folder_format",
            "Movie folder format",
            "{Movie TitleFirstCharacter}",
            "{Movie TitleFirstCharacter}/{Movie Title}",
        ),
    ] {
        let (status, error) = save(route, field, refused).await;
        assert_eq!(status, 400, "{field} {error}");
        assert_eq!(error["error"]["code"], "naming_format_not_identifying");
        let message = error["error"]["message"].as_str().unwrap();
        assert!(
            message.starts_with(&format!("{label} must contain")),
            "{message}"
        );
        let (status, saved) = save(route, field, accepted).await;
        assert_eq!(status, 200, "{field} {saved}");
    }
    // Every season-zero episode shares one folder, so a fixed name is right there.
    let (status, saved) = save(TV_ROUTE, "specials_folder_format", "Specials").await;
    assert_eq!(status, 200, "{saved}");
    assert!(saved.get("format_problems").is_none(), "{saved}");
    let (status, error) = save(TV_ROUTE, "series_folder_format", "{Series Title}//x").await;
    assert_eq!(status, 400);
    assert_eq!(
        error["error"]["message"],
        "Series folder format produces an empty path component"
    );

    // Saved before this rule: reported, unchanged.
    let conn = db.connect().await.unwrap();
    conn.execute(
        "UPDATE naming_settings SET series_folder_format='-1',revision=revision+1 WHERE domain='tv'",
        (),
    )
    .await
    .unwrap();
    let (_, stored) = request(address, "GET", TV_ROUTE, "").await;
    assert_eq!(stored["series_folder_format"], "-1");
    let problems = stored["format_problems"].as_array().unwrap();
    assert_eq!(problems.len(), 1, "{stored}");
    assert_eq!(problems[0]["field"], "series_folder_format");
    // The Add form should fall back to a per-title name instead of reusing "-1".
    let (status, suggestion) = request(
        address,
        "GET",
        &format!("{TV_ROUTE}/title-folder?title=Arrival"),
        "",
    )
    .await;
    assert_eq!((status, suggestion), (200, json!({"folder":"Arrival"})));
    server.abort();
    let _ = server.await;
}

/// #288: the Add form suggests the folder the saved format would give the title.
#[tokio::test]
async fn title_folder_applies_the_saved_folder_format() {
    let (_scratch, db) = open_db().await;
    let (address, server) = serve(db).await;
    let folder = async |route: &str, query: &str| {
        request(address, "GET", &format!("{route}/title-folder?{query}"), "").await
    };
    // Without a saved format, the form suggests the folder that a list would use (#452).
    for (route, dated) in [
        (TV_ROUTE, "Mission Impossible"),
        (MOVIES_ROUTE, "Mission Impossible (1996)"),
    ] {
        for (query, expected) in [
            ("title=Mission%3A%20Impossible&year=1996", json!(dated)),
            ("title=Mission%3A%20Impossible", json!("Mission Impossible")),
            ("title=...", json!(null)),
        ] {
            let (status, unset) = folder(route, query).await;
            assert_eq!(
                (status, unset),
                (200, json!({"folder":expected})),
                "{query}"
            );
        }
    }
    let mut body = fresh_tv_body(3);
    body["series_folder_format"] = json!("{Series Title} [tv]");
    let (status, saved) = request(address, "PUT", TV_ROUTE, &body.to_string()).await;
    assert_eq!(status, 200, "{saved}");
    let (_, tv) = folder(TV_ROUTE, "title=The%20Expanse%20(2015)&year=2015").await;
    assert_eq!(tv, json!({"folder":"The Expanse (2015) [tv]"}));

    let mut body = fresh_movie_body(1);
    body["movie_folder_format"] = json!("{Release Year} {Movie Title}");
    let (status, saved) = request(address, "PUT", MOVIES_ROUTE, &body.to_string()).await;
    assert_eq!(status, 200, "{saved}");
    let (_, movie) = folder(MOVIES_ROUTE, "title=Arrival&year=2016").await;
    assert_eq!(movie, json!({"folder":"2016 Arrival"}));

    // Adding a title creates one directory, so a nested format has no usable suggestion.
    body["revision"] = json!(2);
    body["movie_folder_format"] = json!("{Release Year}/{Movie Title}");
    let (status, saved) = request(address, "PUT", MOVIES_ROUTE, &body.to_string()).await;
    assert_eq!(status, 200, "{saved}");
    let (_, movie) = folder(MOVIES_ROUTE, "title=Arrival&year=2016").await;
    assert_eq!(movie, json!({"folder":null}));

    for query in ["", "title=", "title=A&edition=x"] {
        assert_eq!(folder(TV_ROUTE, query).await.0, 400, "{query}");
    }
    server.abort();
    let _ = server.await;
}

/// fnd.019: TV `{TmdbId}` & `{TvMazeId}` (with `series.tvmaze_id` persistence & exposure) and
/// Movie `{Movie Certification}`, `{Movie Collection}`, `{Movie CollectionThe}` naming tokens.
#[tokio::test]
async fn tv_tmdb_tvmaze_and_movie_certification_collection_tokens_config_examples_and_library_persistence()
 {
    let (_scratch, db) = open_db().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = naming::router(db.clone()).merge(hrrdarr::library::router(db.clone()));
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    // TV accepts {TmdbId} and {TvMazeId} in both episode and folder formats.
    // Reasoning: 0257_season_folder_defaults advances initial TV naming revision from 2 to 3.
    let mut tv = fresh_tv_body(3);
    tv["standard_episode_format"] =
        json!("{Series Title} S{season:00}E{episode:00} [tmdb-{TmdbId}][tvmaze-{TvMazeId}]");
    tv["series_folder_format"] = json!("{Series Title} [tmdb-{TmdbId}][tvmaze-{TvMazeId}]");
    let (st, saved_tv) = request(address, "PUT", TV_ROUTE, &tv.to_string()).await;
    assert_eq!(st, 200, "{saved_tv}");
    let (st, tv_ex) = request(address, "GET", &format!("{TV_ROUTE}/examples"), "").await;
    assert_eq!(st, 200, "{tv_ex}");
    assert!(
        tv_ex["standard_episode_format"]
            .as_str()
            .unwrap()
            .contains("[tmdb-12345][tvmaze-67890]")
    );
    assert!(
        tv_ex["series_folder_format"]
            .as_str()
            .unwrap()
            .contains("[tmdb-12345][tvmaze-67890]")
    );

    // TV rejects movie-only certification/collection tokens as cross-domain.
    for token in [
        "{Movie Certification}",
        "{Movie Collection}",
        "{Movie CollectionThe}",
    ] {
        let mut bad = fresh_tv_body(4);
        bad["standard_episode_format"] = json!(format!("S{{season:00}}E{{episode:00}} {token}"));
        let (st, err) = request(address, "PUT", TV_ROUTE, &bad.to_string()).await;
        assert_eq!(st, 400, "{token}: {err}");
        assert_eq!(err["error"]["code"], "cross_domain_naming_token");
    }

    // Movies accept {Movie Certification}, {Movie Collection}, {Movie CollectionThe} and reject {TvMazeId}.
    let mut mov = fresh_movie_body(1);
    mov["standard_movie_format"] =
        json!("{Movie Collection} - {Movie Title} ({Release Year}) [{Movie Certification}]");
    mov["movie_folder_format"] = json!("{Movie CollectionThe}/{Movie Title} ({Release Year})");
    let (st, saved_mov) = request(address, "PUT", MOVIES_ROUTE, &mov.to_string()).await;
    assert_eq!(st, 200, "{saved_mov}");
    let (st, mov_ex) = request(address, "GET", &format!("{MOVIES_ROUTE}/examples"), "").await;
    assert_eq!(st, 200, "{mov_ex}");
    assert_eq!(
        mov_ex["standard_movie_format"],
        "The Harbor Collection - The Wandering Harbor (2023) [PG-13]"
    );
    assert_eq!(
        mov_ex["movie_folder_format"],
        "Harbor Collection, The/The Wandering Harbor (2023)"
    );
    let mut bad_mov = fresh_movie_body(2);
    bad_mov["standard_movie_format"] = json!("{Movie Title} {TvMazeId}");
    let (st, err) = request(address, "PUT", MOVIES_ROUTE, &bad_mov.to_string()).await;
    assert_eq!(st, 400, "{err}");
    assert_eq!(err["error"]["code"], "cross_domain_naming_token");

    // Library series creation persists optional `tvmaze_id` and exposes it on read; movies reject it.
    let (st, created) = request(
        address,
        "POST",
        "/api/v1/tv/series",
        &json!({
            "title": "Maze Show",
            "year": 2024,
            "tvdb_id": 55001,
            "tvmaze_id": 4242,
            "path": "/tv/Maze Show"
        })
        .to_string(),
    )
    .await;
    assert_eq!(st, 201, "{created}");
    assert_eq!(created["tvmaze_id"], 4242);
    let sid = created["id"].as_i64().unwrap();
    let (st, fetched) = request(address, "GET", &format!("/api/v1/tv/series/{sid}"), "").await;
    assert_eq!(st, 200, "{fetched}");
    assert_eq!(fetched["tvmaze_id"], 4242);
    let (st, bad_movie_tvmaze) = request(
        address,
        "POST",
        "/api/v1/movies",
        &json!({
            "title": "Wrong Maze",
            "year": 2024,
            "tmdb_id": 55002,
            "tvmaze_id": 4242,
            "path": "/movies/Wrong Maze"
        })
        .to_string(),
    )
    .await;
    assert_eq!(st, 400, "{bad_movie_tvmaze}");

    server.abort();
    let _ = server.await;
}
