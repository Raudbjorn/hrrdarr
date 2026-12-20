//! #121 provider completion: AniList status combinations, airing filters and ambiguous titles;
//! Sonarr peer per-season monitoring transfer; custom TV lists resolved by TMDb and IMDb ids; and
//! the movie RSS import's IMDb presets and per-item IMDb extraction. Everything runs against
//! in-process fakes; no real service is contacted.
use super::import_lists_support;
use import_lists_support::Harness;
use serde_json::{Value, json};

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
    // Defaults: finished and airing shows; a show without an airing status is not filtered.
    assert_eq!(
        titles(snapshot(&h, "anilist", "tv", json!({"username": "alice"})).await),
        ["Finished Show", "Airing Show", "Unknown Status Show"]
    );
    let picked = json!({"username": "alice", "airing_finished": false, "airing_releasing": true,
        "airing_not_yet_released": true, "airing_cancelled": true, "airing_hiatus": true});
    assert_eq!(
        titles(snapshot(&h, "anilist", "tv", picked).await),
        [
            "Airing Show",
            "Future Show",
            "Cancelled Show",
            "Paused Show",
            "Unknown Status Show"
        ]
    );
    // Turning every airing status off is rejected rather than saved as a list that is always empty.
    let none = json!({"username": "alice", "airing_finished": false, "airing_releasing": false});
    let (status, body) = create_status(&h, named(&h, "anilist", "tv", none, json!({}))).await;
    assert_eq!(status, 400, "{body}");
    // A list saved before the airing filters existed keeps importing every airing status.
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
