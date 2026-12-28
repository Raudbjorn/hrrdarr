//! #121 provider completion: AniList status combinations, airing filters and ambiguous titles;
//! Sonarr peer per-season monitoring transfer; custom TV lists resolved by TMDb and IMDb ids; and
//! the movie RSS import's IMDb presets and per-item IMDb extraction. Everything runs against
//! in-process fakes; no real service is contacted.
use super::import_lists_support;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use hrrdarr::{
    import_lists::{self, Deps},
    metadata::MetadataClient,
    providers::CredentialKey,
};
use import_lists_support::{Harness, KEY_HEX};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};

fn named(h: &Harness, imp: &str, media: &str, settings: Value, secrets: Value) -> Value {
    let mut v = h.input(
        &format!("{imp}-{}", uuid::Uuid::new_v4()),
        imp,
        media,
        settings,
    );
    v["secrets"] = secrets;
    v
}
/// Creates a list that records membership without adding, syncs it and returns the pending items as
/// `[title, year, tvdb_id, tmdb_id, imdb_id]` rows in list order.
async fn snapshot(h: &Harness, imp: &str, media: &str, settings: Value) -> Vec<Value> {
    let mut d = named(h, imp, media, settings, json!({}));
    d["enable_automatic_add"] = json!(false);
    let id = h.create(d).await;
    let run = h.sync(&id).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    rows(&h.items(&id, "pending").await)
}
fn rows(items: &[Value]) -> Vec<Value> {
    items
        .iter()
        .map(|i| {
            json!([
                i["title"],
                i["year"],
                i["tvdb_id"],
                i["tmdb_id"],
                i["imdb_id"]
            ])
        })
        .collect()
}
async fn create_status(h: &Harness, input: Value) -> (u16, Value) {
    h.call("POST", "/api/v1/importlist", input).await
}

// ------------------------------------------------------------------------------------- AniList

fn entry(list_status: &str, title: &str, year: Value, airing: Value) -> Value {
    json!({"status": list_status, "media": {"title": {"romaji": title, "english": null},
        "startDate": {"year": year}, "format": "TV", "status": airing}})
}
fn collection(entries: Vec<Value>) -> Value {
    json!({"data": {"MediaListCollection": {"lists": [{"entries": entries}]}}})
}

#[tokio::test]
async fn anilist_combines_several_list_statuses_in_one_request_and_rechecks_each_entry() {
    let h = Harness::new().await;
    h.feed.json(
        "/",
        collection(vec![
            entry("CURRENT", "Watching Now", json!(2020), json!("RELEASING")),
            entry("COMPLETED", "Done Already", json!(2018), json!("FINISHED")),
            // A custom list repeats an entry of a status that was not asked for.
            entry("PLANNING", "Only Planned", json!(2021), json!("FINISHED")),
        ]),
    );
    let settings = json!({"username": "alice", "status": "multiple", "import_current": true,
        "import_planning": false, "import_completed": true});
    let items = snapshot(&h, "anilist", "tv", settings).await;
    assert_eq!(
        items,
        vec![
            json!(["Watching Now", 2020, null, null, null]),
            json!(["Done Already", 2018, null, null, null])
        ]
    );
    let seen = h.feed.requests();
    assert_eq!(seen.len(), 1);
    let body = seen[0].json();
    assert_eq!(
        body["variables"],
        json!({"userName": "alice", "statuses": ["CURRENT", "COMPLETED"]})
    );
    let query = body["query"].as_str().unwrap();
    assert!(
        query.contains("$statuses: [MediaListStatus]")
            && query.contains(
                "MediaListCollection(userName: $userName, type: ANIME, status_in: $statuses)"
            )
            && query.contains("entries { status media {")
            && query.contains("format status }"),
        "{query}"
    );
    // The reference's defaults for a combination are watching and planning.
    let (status, list) = create_status(
        &h,
        named(
            &h,
            "anilist",
            "tv",
            json!({"username": "bob", "status": "multiple"}),
            json!({}),
        ),
    )
    .await;
    assert_eq!(status, 201, "{list}");
    assert_eq!(
        (
            list["settings"]["import_current"].clone(),
            list["settings"]["import_planning"].clone(),
            list["settings"]["import_completed"].clone()
        ),
        (json!(true), json!(true), json!(false))
    );
    // A combination with nothing ticked could never import anything, so it is rejected.
    let none = json!({"username": "carol", "status": "multiple", "import_current": false,
        "import_planning": false});
    let (status, body) = create_status(&h, named(&h, "anilist", "tv", none, json!({}))).await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("at least one ticked list status")
    );
    // Booleans are type-checked.
    let wrong = json!({"username": "dave", "status": "multiple", "import_current": "yes"});
    assert_eq!(
        create_status(&h, named(&h, "anilist", "tv", wrong, json!({})))
            .await
            .0,
        400
    );
    // AniList refreshes at most every 12 hours.
    let mut fast = named(&h, "anilist", "tv", json!({"username": "erin"}), json!({}));
    fast["interval_minutes"] = json!(719);
    assert_eq!(create_status(&h, fast.clone()).await.0, 400);
    fast["interval_minutes"] = json!(720);
    assert_eq!(create_status(&h, fast).await.0, 201);
}

#[tokio::test]
async fn anilist_airing_filters_keep_only_ticked_airing_statuses() {
    let h = Harness::new().await;
    h.feed.json(
        "/",
        collection(vec![
            entry("CURRENT", "Finished Show", json!(2001), json!("FINISHED")),
            entry("CURRENT", "Airing Show", json!(2002), json!("RELEASING")),
            entry(
                "CURRENT",
                "Future Show",
                json!(2003),
                json!("NOT_YET_RELEASED"),
            ),
            entry("CURRENT", "Cancelled Show", json!(2004), json!("CANCELLED")),
            entry("CURRENT", "Paused Show", json!(2005), json!("HIATUS")),
            entry("CURRENT", "Unknown Status Show", json!(2006), Value::Null),
        ]),
    );
    let titles = |items: Vec<Value>| -> Vec<String> {
        items
            .iter()
            .map(|r| r[0].as_str().unwrap().to_owned())
            .collect()
    };
    // Defaults: finished and airing shows. As in the reference, a show without an airing status
    // is not imported.
    assert_eq!(
        titles(snapshot(&h, "anilist", "tv", json!({"username": "alice"})).await),
        ["Finished Show", "Airing Show"]
    );
    let picked = json!({"username": "alice", "airing_finished": false, "airing_releasing": true,
        "airing_not_yet_released": true, "airing_cancelled": true, "airing_hiatus": true});
    assert_eq!(
        titles(snapshot(&h, "anilist", "tv", picked).await),
        [
            "Airing Show",
            "Future Show",
            "Cancelled Show",
            "Paused Show"
        ]
    );
    // Turning every airing status off is rejected rather than saved as a list that is always empty.
    let none = json!({"username": "alice", "airing_finished": false, "airing_releasing": false});
    let (status, body) = create_status(&h, named(&h, "anilist", "tv", none, json!({}))).await;
    assert_eq!(status, 400, "{body}");
    // A list saved before the airing filters existed keeps importing every entry, including the
    // one without an airing status.
    let mut legacy = named(&h, "anilist", "tv", json!({"username": "alice"}), json!({}));
    legacy["enable_automatic_add"] = json!(false);
    let id = h.create(legacy).await;
    h.sql(&format!(
        "UPDATE import_lists SET settings_json='{{\"username\":\"alice\",\"status\":\"current\"}}' WHERE id='{id}'"
    ))
    .await;
    let run = h.sync(&id).await;
    assert_eq!(run["items_fetched"], 6, "{run}");
    // A malformed airing status fails the fetch instead of being guessed.
    h.feed.json(
        "/",
        collection(vec![entry("CURRENT", "Odd", json!(2001), json!(7))]),
    );
    let run = h.sync(&id).await;
    assert_eq!(
        (run["status"].as_str(), run["error_code"].as_str()),
        (Some("failed"), Some("invalid_response")),
        "{run}"
    );
}

#[tokio::test]
async fn anilist_legacy_lists_stay_unfiltered_across_unrelated_edits() {
    let h = Harness::new().await;
    h.feed.json(
        "/",
        collection(vec![
            entry("CURRENT", "Finished Show", json!(2001), json!("FINISHED")),
            entry(
                "CURRENT",
                "Future Show",
                json!(2003),
                json!("NOT_YET_RELEASED"),
            ),
            entry("CURRENT", "Unknown Status Show", json!(2006), Value::Null),
        ]),
    );
    let mut input = named(&h, "anilist", "tv", json!({"username": "alice"}), json!({}));
    input["enable_automatic_add"] = json!(false);
    let id = h.create(input.clone()).await;
    // Saved before the airing filters existed: none of their keys.
    h.sql(&format!(
        "UPDATE import_lists SET settings_json='{{\"username\":\"alice\",\"status\":\"current\"}}' WHERE id='{id}'"
    ))
    .await;
    let airing_keys = format!(
        "SELECT count(*) FROM import_lists WHERE id='{id}' AND settings_json LIKE '%airing_%'"
    );
    let revision = |list: Value| list["revision"].as_i64().unwrap();
    let path = format!("/api/v1/importlist/{id}");
    // A bulk edit of an unrelated field re-validates the stored settings without narrowing them.
    let rev = revision(h.call("GET", &path, Value::Null).await.1);
    let (status, body) = h
        .call(
            "PUT",
            "/api/v1/importlist/bulk",
            json!({"lists": [{"id": id, "revision": rev}], "search_on_add": true}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["items"][0]["search_on_add"], true);
    assert_eq!(h.count(&airing_keys).await, 0, "{body}");
    assert_eq!(h.sync(&id).await["items_fetched"], 3);
    // So does an ordinary edit that leaves the airing filters out.
    let rev = revision(h.call("GET", &path, Value::Null).await.1);
    let mut renamed = input.clone();
    renamed["name"] = json!(format!("renamed-{id}"));
    renamed["settings"] = json!({"username": "alice", "status": "current"});
    renamed["revision"] = json!(rev);
    let (status, body) = h.call("PUT", &path, renamed.clone()).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(h.count(&airing_keys).await, 0, "{body}");
    assert_eq!(h.sync(&id).await["items_fetched"], 3);
    // Choosing an airing filter opts the list in; unchosen filters take their defaults.
    let mut chosen = renamed;
    chosen["settings"]["airing_finished"] = json!(true);
    chosen["revision"] = json!(revision(h.call("GET", &path, Value::Null).await.1));
    let (status, body) = h.call("PUT", &path, chosen).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        (
            body["settings"]["airing_releasing"].clone(),
            body["settings"]["airing_not_yet_released"].clone()
        ),
        (json!(true), json!(false))
    );
    assert_eq!(h.sync(&id).await["items_fetched"], 1);
}

#[tokio::test]
async fn anilist_ambiguous_titles_stay_unresolved_and_are_never_guessed() {
    let h = Harness::new().await;
    // Two catalog series share a title; only the year tells them apart.
    h.meta.show(501, "Hunter Hunt", Some(2011));
    h.meta.show(502, "Hunter Hunt", Some(1999));
    h.meta.show(503, "Lone Title", Some(2014));
    h.feed.json(
        "/",
        collection(vec![
            entry("CURRENT", "Hunter Hunt", Value::Null, json!("FINISHED")),
            entry("CURRENT", "Hunter Hunt", json!(2011), json!("FINISHED")),
            entry("CURRENT", "Lone Title", json!(2014), json!("FINISHED")),
        ]),
    );
    let id = h
        .create(named(
            &h,
            "anilist",
            "tv",
            json!({"username": "alice"}),
            json!({}),
        ))
        .await;
    let run = h.sync(&id).await;
    assert_eq!(
        (
            run["status"].as_str(),
            run["added"].as_i64(),
            run["unresolved"].as_i64()
        ),
        (Some("succeeded"), Some(2), Some(1)),
        "{run}"
    );
    assert_eq!(
        h.count("SELECT count(*) FROM series WHERE tvdb_id IN (501,503)")
            .await,
        2
    );
    assert_eq!(
        h.count("SELECT count(*) FROM series WHERE tvdb_id=502")
            .await,
        0,
        "the same-title series of another year is never picked"
    );
    let unresolved = h.items(&id, "unresolved").await;
    assert_eq!(
        (
            unresolved[0]["title"].as_str(),
            unresolved[0]["year"].clone()
        ),
        (Some("Hunter Hunt"), Value::Null)
    );
    // Rerunning keeps the ambiguous item unresolved and adds nothing twice.
    let again = h.sync(&id).await;
    assert_eq!(again["added"], 0, "{again}");
    assert_eq!(h.count("SELECT count(*) FROM series").await, 2);
}

// ----------------------------------------------------------------------- Sonarr season monitoring

fn source_series() -> Value {
    json!([
        {"id": 1, "title": "Picked Seasons", "tvdbId": 601, "year": 2019, "qualityProfileId": 4,
         "tags": [], "rootFolderPath": "/tv/",
         "seasons": [{"seasonNumber": 0, "monitored": false}, {"seasonNumber": 1, "monitored": false},
                     {"seasonNumber": 2, "monitored": true}]},
        {"id": 2, "title": "No Seasons", "tvdbId": 602, "year": 2020, "qualityProfileId": 4,
         "tags": [], "rootFolderPath": "/tv/", "seasons": []},
        {"id": 3, "title": "Extra Season", "tvdbId": 603, "year": 2021, "qualityProfileId": 4,
         "tags": [], "rootFolderPath": "/tv/",
         "seasons": [{"seasonNumber": 1, "monitored": true}, {"seasonNumber": 7, "monitored": true}]},
        {"id": 4, "title": "Other Profile", "tvdbId": 604, "year": 2022, "qualityProfileId": 9,
         "tags": [], "rootFolderPath": "/tv/",
         "seasons": [{"seasonNumber": 2, "monitored": true}]}
    ])
}
fn register_sources(h: &Harness) {
    h.meta.show(601, "Picked Seasons", Some(2019));
    h.meta.show(602, "No Seasons", Some(2020));
    h.meta.show(603, "Extra Season", Some(2021));
    h.meta.show(604, "Other Profile", Some(2022));
}
/// `season:monitored` pairs of a library series, in season order.
async fn seasons_of(h: &Harness, tvdb: i64) -> Vec<String> {
    let c = h.db.connect().await.unwrap();
    let mut rows = c
        .query(
            "SELECT s.number,s.monitored FROM seasons s JOIN series r ON r.id=s.series_id WHERE r.tvdb_id=? ORDER BY s.number",
            [tvdb],
        )
        .await
        .unwrap();
    let mut out = Vec::new();
    while let Some(r) = rows.next().await.unwrap() {
        out.push(format!(
            "{}:{}",
            r.get::<i64>(0).unwrap(),
            r.get::<i64>(1).unwrap()
        ));
    }
    out
}
fn peer(h: &Harness, sync: bool) -> Value {
    let mut input = named(
        h,
        "sonarr",
        "tv",
        json!({"url": format!("{}/sonarr/", h.feed_base), "quality_profile_ids": "4",
            "sync_season_monitoring": sync}),
        json!({"api_key": "remote-key"}),
    );
    input["monitor"] = json!("first_season");
    input
}

#[tokio::test]
async fn sonarr_sync_season_monitoring_copies_each_source_series_seasons() {
    let h = Harness::new().await;
    register_sources(&h);
    h.feed.json("/sonarr/api/v3/series", source_series());
    // The series vanished from the source between the fetch and its add.
    h.feed.json("/sonarr/api/v3/series?tvdbId=603", json!([]));
    let id = h.create(peer(&h, true)).await;
    let run = h.sync(&id).await;
    // The profile filter still applies: 604 is not on the list.
    assert_eq!(
        (
            run["status"].as_str(),
            run["items_fetched"].as_i64(),
            run["added"].as_i64(),
            run["failed"].as_i64()
        ),
        (Some("succeeded"), Some(3), Some(2), Some(1)),
        "{run}"
    );
    // Exactly the source's monitoring: season 2 only, even though the list says first season.
    assert_eq!(seasons_of(&h, 601).await, ["0:0", "1:0", "2:1"]);
    assert_eq!(
        h.count("SELECT count(*) FROM episodes e JOIN series r ON r.id=e.series_id WHERE r.tvdb_id=601 AND e.monitored=1 AND e.season!=2").await,
        0
    );
    assert_eq!(
        h.count("SELECT count(*) FROM episodes e JOIN series r ON r.id=e.series_id WHERE r.tvdb_id=601 AND e.monitored=1 AND e.season=2").await,
        1
    );
    // A source series without seasons has nothing to copy: the list's first_season applies.
    assert_eq!(seasons_of(&h, 602).await, ["0:0", "1:1", "2:0"]);
    assert_eq!(
        h.count("SELECT count(*) FROM series WHERE tvdb_id IN (603,604)")
            .await,
        0
    );
    let failed = h.items(&id, "failed").await;
    assert_eq!(
        (failed[0]["key"].as_str(), failed[0]["error_code"].as_str()),
        (Some("tvdb:603"), Some("source_series_missing"))
    );
    // Each add read that one series from the source, with the key, before adding it.
    let lookups: Vec<String> = h
        .feed
        .requests()
        .iter()
        .filter(|r| r.target.contains("tvdbId="))
        .map(|r| {
            assert_eq!(r.header("x-api-key"), Some("remote-key"));
            r.target.clone()
        })
        .collect();
    assert_eq!(
        lookups,
        [
            "/sonarr/api/v3/series?tvdbId=601",
            "/sonarr/api/v3/series?tvdbId=602",
            "/sonarr/api/v3/series?tvdbId=603"
        ]
    );
    // A source season the catalog lacks is ignored; catalog seasons the source lacks stay off.
    h.feed
        .json("/sonarr/api/v3/series?tvdbId=603", source_series());
    h.sql(&format!(
        "UPDATE import_list_items SET updated_at=0 WHERE list_id='{id}' AND state='failed'"
    ))
    .await;
    let run = h.sync(&id).await;
    assert_eq!(
        (run["added"].as_i64(), run["failed"].as_i64()),
        (Some(1), Some(0)),
        "{run}"
    );
    assert_eq!(seasons_of(&h, 603).await, ["0:0", "1:1", "2:0"]);
    // Reruns never re-add or re-read series that are already in the library.
    h.feed.clear();
    let again = h.sync(&id).await;
    assert_eq!(again["added"], 0, "{again}");
    assert_eq!(h.count("SELECT count(*) FROM series").await, 3);
    assert!(
        h.feed
            .requests()
            .iter()
            .all(|r| !r.target.contains("tvdbId=")),
        "existing series need no source lookup"
    );
}

#[tokio::test]
async fn sonarr_without_season_sync_applies_the_list_monitor_setting() {
    let h = Harness::new().await;
    register_sources(&h);
    h.feed.json("/sonarr/api/v3/series", source_series());
    let (status, list) = create_status(&h, peer(&h, false)).await;
    assert_eq!(status, 201, "{list}");
    assert_eq!(list["settings"]["sync_season_monitoring"], false);
    let id = list["id"].as_str().unwrap();
    let run = h.sync(id).await;
    assert_eq!(run["added"], 3, "{run}");
    for tvdb in [601, 602, 603] {
        assert_eq!(seasons_of(&h, tvdb).await, ["0:0", "1:1", "2:0"], "{tvdb}");
    }
    assert!(
        h.feed
            .requests()
            .iter()
            .all(|r| !r.target.contains("tvdbId=")),
        "the source is read once per sync when nothing is copied"
    );
    // The default is off, and the setting is validated as a boolean.
    let mut bad = peer(&h, false);
    bad["settings"]["sync_season_monitoring"] = json!("yes");
    assert_eq!(create_status(&h, bad).await.0, 400);
    let mut absent = peer(&h, false);
    absent["settings"]
        .as_object_mut()
        .unwrap()
        .remove("sync_season_monitoring");
    let (_, created) = create_status(&h, absent).await;
    assert_eq!(created["settings"]["sync_season_monitoring"], false);
}

// -------------------------------------------------------------- custom TV ids through the catalog

/// Title, year, TMDb id and IMDb id of one catalog series.
type CatalogShow = (String, Option<i64>, Option<i64>, Option<String>);
/// A TV catalog that also answers the `tmdb:N` / `imdb:ttN` search terms.
#[derive(Clone, Default)]
struct Catalog {
    shows: Arc<Mutex<BTreeMap<i64, CatalogShow>>>,
    terms: Arc<Mutex<Vec<String>>>,
}
impl Catalog {
    fn show(&self, tvdb: i64, title: &str, year: i64, tmdb: Option<i64>, imdb: Option<&str>) {
        self.shows.lock().unwrap().insert(
            tvdb,
            (title.to_owned(), Some(year), tmdb, imdb.map(str::to_owned)),
        );
    }
    fn terms(&self) -> Vec<String> {
        self.terms.lock().unwrap().clone()
    }
}
fn show_body(id: i64, title: &str, year: Option<i64>, imdb: &Option<String>) -> Value {
    let mut v = json!({"tvdbId": id, "title": title,
        "firstAired": format!("{}-01-01", year.unwrap_or(2020)),
        "seasons": [{"seasonNumber": 1}],
        "episodes": [{"tvdbId": id * 10 + 1, "seasonNumber": 1, "episodeNumber": 1, "title": "Pilot",
            "airDate": "2020-01-02", "airDateUtc": "2020-01-02T12:00:00Z"}]});
    if let Some(imdb) = imdb {
        v["imdbId"] = json!(imdb);
    }
    v
}
async fn catalog_show(State(c): State<Catalog>, Path(id): Path<i64>) -> Response {
    match c.shows.lock().unwrap().get(&id) {
        Some((t, y, _, i)) => Json(show_body(id, t, *y, i)).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}
async fn catalog_search(
    State(c): State<Catalog>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let term = q.get("term").cloned().unwrap_or_default();
    c.terms.lock().unwrap().push(term.clone());
    let shows = c.shows.lock().unwrap();
    let hits = shows.iter().filter(|(_, (t, _, tmdb, imdb))| {
        if let Some(id) = term.strip_prefix("tmdb:") {
            tmdb.is_some_and(|n| n.to_string() == id)
        } else if let Some(id) = term.strip_prefix("imdb:") {
            imdb.as_deref() == Some(id)
        } else {
            t.to_lowercase().contains(&term.to_lowercase())
        }
    });
    Json(
        hits.map(|(id, (t, y, _, i))| show_body(*id, t, *y, i))
            .collect::<Vec<_>>(),
    )
    .into_response()
}
/// The harness's list database and transport, with an engine whose catalog is `catalog`.
async fn engine_with(h: &Harness, catalog: &Catalog) -> import_lists::sync::Engine {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let router = Router::new()
        .route("/shows/en/{id}", get(catalog_show))
        .route("/search/en", get(catalog_search))
        .with_state(catalog.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    import_lists::engine(
        h.db.clone(),
        Some(Arc::new(CredentialKey::from_hex(KEY_HEX).unwrap())),
        Deps {
            transport: h.deps.transport.clone(),
            metadata: Arc::new(MetadataClient::with_origins(&base, &base).unwrap()),
        },
    )
}
async fn sync_with(h: &Harness, engine: &import_lists::sync::Engine, id: &str) -> Value {
    let (status, run) = h
        .call(
            "POST",
            &format!("/api/v1/importlist/{id}/sync"),
            Value::Null,
        )
        .await;
    assert_eq!(status, 202, "{run}");
    engine.drain().await.unwrap();
    let (_, runs) = h
        .call(
            "GET",
            &format!("/api/v1/importlist/{id}/runs?limit=1"),
            Value::Null,
        )
        .await;
    runs["items"][0].clone()
}

/// Titles of the list's added items, keyed by item key.
async fn added_titles(h: &Harness, id: &str) -> BTreeMap<String, String> {
    h.items(id, "added")
        .await
        .iter()
        .map(|i| {
            (
                i["key"].as_str().unwrap().to_owned(),
                i["title"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}
/// Titleless items take the catalog title once resolved, by TMDb (keyed by its TMDb id) or by
/// IMDb; titles the source supplied are kept.
fn expected_titles() -> BTreeMap<String, String> {
    [
        ("tmdb-tv:7001", "Mapped By Tmdb"),
        ("imdb:tt0800002", "Mapped By Imdb"),
        ("imdb:tt0800003", "Whatever"),
        ("tvdb:806", "Has Tvdb"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect()
}

#[tokio::test]
async fn custom_tv_items_with_one_title_and_different_ids_stay_distinct() {
    let h = Harness::new().await;
    let catalog = Catalog::default();
    catalog.show(901, "Same Name", 2001, Some(9001), None);
    catalog.show(902, "Same Name", 2002, Some(9002), None);
    let engine = engine_with(&h, &catalog).await;
    // Two different shows a list names identically: only their ids tell them apart.
    h.feed.json(
        "/twins.json",
        json!([
            {"tmdb_id": 9001, "title": "Same Name"},
            {"tmdb_id": 9002, "title": "Same Name"},
            {"imdb_id": "tt0900003", "title": "Same Name"},
            {"title": "Same Name"}
        ]),
    );
    let id = h
        .create(named(
            &h,
            "custom",
            "tv",
            json!({"url": format!("{}/twins.json", h.feed_base)}),
            json!({}),
        ))
        .await;
    let run = sync_with(&h, &engine, &id).await;
    assert_eq!(
        (
            run["items_fetched"].as_i64(),
            run["added"].as_i64(),
            run["unresolved"].as_i64()
        ),
        (Some(4), Some(2), Some(2)),
        "{run}"
    );
    let keys: Vec<String> = h
        .items(&id, "added")
        .await
        .iter()
        .chain(h.items(&id, "unresolved").await.iter())
        .map(|i| i["key"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        keys,
        [
            "tmdb-tv:9001",
            "tmdb-tv:9002",
            "imdb:tt0900003",
            "title:samename:"
        ]
    );
    assert_eq!(
        h.count("SELECT count(DISTINCT path) FROM series WHERE tvdb_id IN (901,902) AND (path LIKE '%/Same Name' OR path LIKE '%/Same Name [tvdb-90_]')")
            .await,
        2
    );
}

#[tokio::test]
async fn custom_tv_items_resolve_by_tmdb_then_imdb_and_never_by_title() {
    let h = Harness::new().await;
    let catalog = Catalog::default();
    catalog.show(801, "Mapped By Tmdb", 2015, Some(7001), None);
    catalog.show(802, "Mapped By Imdb", 2016, None, Some("tt0800002"));
    catalog.show(803, "Both Agree", 2017, Some(7003), Some("tt0800003"));
    catalog.show(804, "Tmdb Side", 2018, Some(7004), None);
    catalog.show(805, "Imdb Side", 2019, None, Some("tt0800005"));
    catalog.show(806, "Has Tvdb", 2020, Some(7006), None);
    catalog.show(807, "Title Twin", 2021, None, None);
    let engine = engine_with(&h, &catalog).await;
    h.feed.json(
        "/ids.json",
        json!([
            {"tmdb_id": 7001},
            {"imdb_id": "tt0800002"},
            {"tmdbId": 7003, "imdbId": "tt0800003", "title": "Whatever"},
            {"tmdb_id": 7004, "imdb_id": "tt0800005", "title": "Conflict"},
            {"tvdb_id": 806, "tmdb_id": 7004, "title": "Has Tvdb"},
            {"tmdb_id": 7999, "title": "Title Twin"}
        ]),
    );
    let id = h
        .create(named(
            &h,
            "custom",
            "tv",
            json!({"url": format!("{}/ids.json", h.feed_base)}),
            json!({}),
        ))
        .await;
    let run = sync_with(&h, &engine, &id).await;
    assert_eq!(
        (
            run["status"].as_str(),
            run["items_fetched"].as_i64(),
            run["added"].as_i64(),
            run["unresolved"].as_i64(),
            run["failed"].as_i64()
        ),
        (Some("succeeded"), Some(6), Some(4), Some(2), Some(0)),
        "{run}"
    );
    let ids: Vec<i64> = {
        let c = h.db.connect().await.unwrap();
        let mut r = c
            .query("SELECT tvdb_id FROM series ORDER BY tvdb_id", ())
            .await
            .unwrap();
        let mut out = Vec::new();
        while let Some(row) = r.next().await.unwrap() {
            out.push(row.get(0).unwrap());
        }
        out
    };
    // Conflicting ids (804 vs 805) and an unknown TMDb id with a matching title (807) stay out.
    assert_eq!(ids, [801, 802, 803, 806]);
    // A titleless item is named by the catalog, never after its IMDb id.
    let root = h.dir.join("tv");
    for (tvdb, folder) in [(801, "Mapped By Tmdb"), (802, "Mapped By Imdb")] {
        assert_eq!(
            h.count(&format!(
                "SELECT count(*) FROM series WHERE tvdb_id={tvdb} AND path='{}/{folder}'",
                root.display()
            ))
            .await,
            1,
            "{tvdb}"
        );
    }
    assert_eq!(
        h.count("SELECT count(*) FROM series WHERE path LIKE '%tt08%' OR title LIKE 'tt%'")
            .await,
        0
    );
    let unresolved: Vec<String> = h
        .items(&id, "unresolved")
        .await
        .iter()
        .map(|i| i["title"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(unresolved, ["Conflict", "Title Twin"]);
    // The list items themselves take the catalog title in place of their stand-ins.
    assert_eq!(added_titles(&h, &id).await, expected_titles());
    // TMDb is asked first, then IMDb; a TVDB id needs no mapping; no title search is made.
    let terms = catalog.terms();
    assert_eq!(
        terms,
        [
            "tmdb:7001",
            "imdb:tt0800002",
            "tmdb:7003",
            "imdb:tt0800003",
            "tmdb:7004",
            "imdb:tt0800005",
            "tmdb:7999"
        ]
    );
    // Reruns are safe: everything resolved is already in the library.
    let again = sync_with(&h, &engine, &id).await;
    assert_eq!(
        (again["status"].as_str(), again["added"].as_i64()),
        (Some("succeeded"), Some(0)),
        "{again}"
    );
    assert_eq!(h.count("SELECT count(*) FROM series").await, 4);
    assert_eq!(
        added_titles(&h, &id).await,
        expected_titles(),
        "a refetch keeps the resolved titles"
    );
    // Custom lists refresh at most every 6 hours.
    let mut fast = named(
        &h,
        "custom",
        "tv",
        json!({"url": format!("{}/ids.json", h.feed_base)}),
        json!({}),
    );
    fast["interval_minutes"] = json!(359);
    assert_eq!(create_status(&h, fast.clone()).await.0, 400);
    fast["interval_minutes"] = json!(360);
    assert_eq!(create_status(&h, fast).await.0, 201);
}

// -------------------------------------------------------------------------- movie RSS presets

const IMDB_FEED: &str = r#"<?xml version="1.0"?>
<rss version="2.0"><channel><title>Watchlist</title><link>http://www.imdb.com/list/ls005547488/</link>
<item><title>Think Like a Man Too (2014)</title><link>http://www.imdb.com/title/tt2239832/</link><guid>http://www.imdb.com/title/tt2239832/</guid></item>
<item><title>Some Drama (TV Series 2010-2012)</title><link>http://www.imdb.com/title/tt1000011/</link></item>
<item><title>A Short Run (TV Mini-Series 2015)</title><link>http://www.imdb.com/title/tt1000012/</link></item>
<item><title>Broken Link (2013)</title><link>http://www.imdb.com/title/tt12/</link></item>
<item><title>Too Many Digits (2015)</title><link>http://www.imdb.com/title/tt123456789/</link></item>
<item><title>Guid Only (2016)</title><link>http://www.imdb.com/list/ls1/</link><guid>http://www.imdb.com/title/tt7000016/</guid><description>tt7000017</description></item>
<item><title>Eight Digits (2020)</title><link>https://www.imdb.com/title/tt10000018/</link></item>
</channel></rss>"#;

#[tokio::test]
async fn rss_imdb_presets_build_imdb_urls_and_take_each_id_from_the_item_link() {
    // The harness's scripted feed stands in for IMDb's RSS host.
    let source = Harness::new().await;
    let h = Harness::with_origins(vec![(
        "https://rss.imdb.com".to_owned(),
        source.feed_base.clone(),
    )])
    .await;
    source
        .feed
        .set("/list/ls012345678", 200, "application/rss+xml", IMDB_FEED);
    let list = json!({"preset": "imdb_list", "imdb_id": "ls012345678"});
    assert_eq!(
        snapshot(&h, "rss", "movies", list).await,
        vec![
            json!(["Think Like a Man Too", 2014, null, null, "tt2239832"]),
            // Malformed or out-of-range ids are not identities; the title still is.
            json!(["Broken Link", 2013, null, null, null]),
            json!(["Too Many Digits", 2015, null, null, null]),
            // Only the title and link carry the id, as in the movie RSS import.
            json!(["Guid Only", 2016, null, null, null]),
            json!(["Eight Digits", 2020, null, null, "tt10000018"])
        ]
    );
    assert_eq!(source.feed.requests()[0].target, "/list/ls012345678");
    source.feed.clear();
    source.feed.set(
        "/user/ur7654321/watchlist",
        200,
        "application/rss+xml",
        IMDB_FEED,
    );
    let watchlist = json!({"preset": "imdb_watchlist", "imdb_id": "ur7654321"});
    assert_eq!(
        snapshot(&h, "rss", "movies", watchlist.clone()).await.len(),
        5
    );
    assert_eq!(
        source.feed.requests()[0].target,
        "/user/ur7654321/watchlist"
    );

    // End to end: the IMDb id resolves the movie even though the list's title differs.
    h.meta
        .movie(9101, "Think Like a Man Too", Some(2014), Some("tt2239832"));
    let id = h
        .create(named(&h, "rss", "movies", watchlist, json!({})))
        .await;
    let run = h.sync(&id).await;
    assert_eq!(run["status"], "succeeded", "{run}");
    assert_eq!(run["added"], 1, "{run}");
    assert_eq!(h.meta.seen("imdb:tt2239832"), 1);

    // A response that is not an RSS document fails the fetch.
    source.feed.set(
        "/user/ur7654321/watchlist",
        200,
        "application/atom+xml",
        r#"<feed xmlns="http://www.w3.org/2005/Atom"><entry><title>X</title></entry></feed>"#,
    );
    let run = h.sync(&id).await;
    assert_eq!(
        (run["status"].as_str(), run["error_code"].as_str()),
        (Some("failed"), Some("invalid_response")),
        "{run}"
    );
}

#[tokio::test]
async fn rss_presets_and_movie_minimum_are_validated() {
    let h = Harness::new().await;
    let url = format!("{}/feed.xml", h.feed_base);
    for (media, settings, expected) in [
        (
            "movies",
            json!({"preset": "imdb_list", "imdb_id": "ls1"}),
            201,
        ),
        (
            "movies",
            json!({"preset": "imdb_watchlist", "imdb_id": "ur1"}),
            201,
        ),
        ("movies", json!({"url": url}), 201),
        ("movies", json!({}), 400),
        (
            "movies",
            json!({"preset": "imdb_list", "imdb_id": "ur1"}),
            400,
        ),
        (
            "movies",
            json!({"preset": "imdb_watchlist", "imdb_id": "ls1"}),
            400,
        ),
        (
            "movies",
            json!({"preset": "imdb_list", "imdb_id": "ls"}),
            400,
        ),
        ("movies", json!({"preset": "imdb_list"}), 400),
        (
            "movies",
            json!({"preset": "imdb_list", "imdb_id": "ls1", "url": url}),
            400,
        ),
        ("movies", json!({"url": url, "imdb_id": "ls1"}), 400),
        ("movies", json!({"preset": "letterboxd", "url": url}), 400),
        ("tv", json!({"preset": "imdb_list", "imdb_id": "ls1"}), 400),
        ("tv", json!({"url": url}), 201),
    ] {
        let (status, body) =
            create_status(&h, named(&h, "rss", media, settings.clone(), json!({}))).await;
        assert_eq!(status, expected, "{media} {settings}: {body}");
    }
    // One implementation, two domain minimums: 6 hours for TV, 12 hours for movies.
    for (media, minimum) in [("tv", 360), ("movies", 720)] {
        let mut fast = named(&h, "rss", media, json!({"url": url}), json!({}));
        fast["interval_minutes"] = json!(minimum - 1);
        assert_eq!(create_status(&h, fast.clone()).await.0, 400, "{media}");
        fast["interval_minutes"] = json!(minimum);
        let (status, created) = create_status(&h, fast.clone()).await;
        assert_eq!(
            (status, created["interval_minutes"].clone()),
            (201, json!(minimum)),
            "{media}"
        );
        // Without an interval the list starts at its domain's minimum.
        let default = named(&h, "rss", media, json!({"url": url}), json!({}));
        let (_, created) = create_status(&h, default).await;
        assert_eq!(created["interval_minutes"], minimum, "{media}");
    }
    // A generic movie feed also skips entries titled as television.
    h.feed.set(
        "/feed.xml",
        200,
        "application/rss+xml",
        r#"<rss><channel><item><title>Film (2020)</title></item><item><title>Show (TV Episode 2019)</title></item></channel></rss>"#,
    );
    assert_eq!(
        snapshot(&h, "rss", "movies", json!({"url": url})).await,
        vec![json!(["Film", 2020, null, null, null])]
    );
}
