//! Real list adds, durable search admission and the command worker against owned HTTP fixtures.
use super::import_lists_support;
use axum::{
    extract::{Query, State},
    response::IntoResponse,
};
use hrrdarr::{commands, import_lists, providers};
use import_lists_support::{Harness, KEY_HEX};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

struct Server(tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}
async fn serve(router: axum::Router) -> (String, Server) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    (
        url,
        Server(tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap()
        })),
    )
}
#[derive(Clone, Default)]
struct Indexer {
    searches: Arc<Mutex<Vec<String>>>,
}
async fn indexer(
    State(state): State<Indexer>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    if q.get("t").is_some_and(|t| t == "caps") {
        return r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/></category><category id="2000"><subcat id="2030"/></category></categories></caps>"#.to_owned();
    }
    let tv = q.get("t").is_some_and(|t| t == "tvsearch");
    state
        .searches
        .lock()
        .unwrap()
        .push(if tv { "tv" } else { "movies" }.into());
    let (title, category) = if tv {
        ("Show.S01E01.1080p.WEB-DL", 5030)
    } else {
        ("Film.2020.1080p.WEB-DL", 2030)
    };
    let published = chrono::Utc::now().to_rfc2822();
    format!(
        r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item><title>{title}</title><guid>fixture-{category}</guid><pubDate>{published}</pubDate><link>https://fixture.invalid/file.torrent</link><torznab:attr name="category" value="{category}"/><torznab:attr name="size" value="1073741824"/><torznab:attr name="seeders" value="10"/></item></channel></rss>"#
    )
}
async fn provider_api(h: &Harness) -> (String, Server, providers::RefreshClient) {
    let (router, client) = providers::router_with_refresh(
        h.db.clone(),
        Some(Arc::new(
            providers::CredentialKey::from_hex(KEY_HEX).unwrap(),
        )),
    );
    let (base, server) = serve(router).await;
    (base, server, client)
}
async fn create_indexer(base: &str, endpoint: &str, name: &str) -> Value {
    let response = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap()
        .post(format!("{base}/api/v1/providers"))
        .header("content-type", "application/json")
        .body(json!({"name":name,"enabled":true,"priority":1,"settings":{"implementation":"torznab","endpoint":endpoint,
            "tv":{"categories":[5030],"anime_categories":[],"enable_rss":false},
            "movies":{"categories":[2030],"enable_rss":false}}}).to_string())
        .send().await.unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status.as_u16(), 201, "{body}");
    serde_json::from_str(&body).unwrap()
}
async fn list(h: &Harness, media: &str, search: bool, monitor: &str) -> String {
    let tv = media == "tv";
    let path = format!("/{media}-{search}-{monitor}.json");
    h.feed.json(
        &path,
        if tv {
            json!([{"tvdb_id":101,"title":"Show","year":2020}])
        } else {
            json!([{"tmdb_id":201,"title":"Film","year":2020}])
        },
    );
    let mut input = h.input(
        &format!("{media}-{search}-{monitor}"),
        "custom",
        media,
        json!({"url":format!("{}{path}",h.feed_base)}),
    );
    input["search_on_add"] = json!(search);
    input["monitor"] = json!(monitor);
    h.create(input).await
}
fn restarted(h: &Harness) -> import_lists::sync::Engine {
    import_lists::engine(
        h.db.clone(),
        Some(Arc::new(
            providers::CredentialKey::from_hex(KEY_HEX).unwrap(),
        )),
        h.deps.clone(),
    )
}

#[tokio::test]
async fn list_searches_execute_for_both_domains_and_keep_background_policy_after_restart() {
    let h = Harness::new().await;
    h.meta.show(101, "Show", Some(2020));
    h.meta.movie(201, "Film", Some(2020), None);
    let remote = Indexer::default();
    let (endpoint, _remote) = serve(
        axum::Router::new()
            .fallback(indexer)
            .with_state(remote.clone()),
    )
    .await;
    let (base, _api, client) = provider_api(&h).await;
    create_indexer(&base, &endpoint, "search").await;
    let tv = list(&h, "tv", true, "first_season").await;
    let movie = list(&h, "movies", true, "all").await;
    assert_eq!(h.sync(&tv).await["status"], "succeeded");
    assert_eq!(h.sync(&movie).await["status"], "succeeded");
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, 2);
    assert_eq!(h.count("SELECT count(*) FROM search_commands WHERE media_type='tv' AND requested_episode_id IN (SELECT id FROM episodes WHERE season=1)").await,1);
    assert_eq!(h.count("SELECT count(*) FROM search_commands WHERE media_type='movies' AND requested_movie_id=1").await,1);
    let items = h.items(&tv, "added").await;
    assert_eq!(items[0]["search_status"], "admitted");

    // The same IDs belong to different domains, with ordinary background availability/delay.
    h.sql("UPDATE episodes SET runtime=45; UPDATE movie_metadata SET runtime=100,digital_release='2999-01-01T00:00:00Z',physical_release='2999-01-01T00:00:00Z',in_cinemas='2999-01-01T00:00:00Z'; UPDATE quality_definitions SET min_size=0; UPDATE quality_profile_items SET allowed=1; INSERT OR REPLACE INTO release_delay_policies VALUES('tv',60,60,0),('movies',0,0,0)").await;
    let driver = commands::start_driven(h.db.clone(), client.clone())
        .await
        .unwrap();
    for _ in 0..12 {
        driver.step().await.unwrap();
        if h.count("SELECT count(*) FROM search_commands WHERE fetch_complete=1")
            .await
            == 2
        {
            break;
        }
    }
    assert_eq!(
        h.count("SELECT count(*) FROM search_commands WHERE fetch_complete=1")
            .await,
        2
    );
    // List searches record real dispatch for Wanted ordering while retaining background authority.
    assert_eq!(
        h.count("SELECT count(*) FROM search_commands WHERE dispatch_completed_at IS NOT NULL")
            .await,
        2
    );
    assert_eq!(
        h.count("SELECT count(*) FROM episodes WHERE native_last_search_at IS NOT NULL")
            .await,
        1
    );
    assert_eq!(
        h.count("SELECT count(*) FROM movies WHERE native_last_search_at IS NOT NULL")
            .await,
        1
    );
    assert_eq!(h.count("SELECT count(*) FROM search_results s JOIN search_commands c ON c.id=s.command_id WHERE c.media_type='movies' AND s.decision_json LIKE '%movie_unavailable%'").await,1);
    assert_eq!(
        h.count("SELECT count(*) FROM rss_candidates WHERE media_type='movies'")
            .await,
        0
    );
    assert_eq!(
        h.count("SELECT count(*) FROM rss_candidates WHERE media_type='tv' AND status='pending'")
            .await,
        1
    );

    // Removing provenance must not grant the pending candidate the user-search delay bypass.
    let c = h.db.connect().await.unwrap();
    assert!(
        c.execute("DELETE FROM import_list_search_commands", ())
            .await
            .is_err()
    );
    h.sql("DELETE FROM import_list_additions WHERE media_type='tv'")
        .await;
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_search_commands WHERE addition_id IS NULL")
            .await,
        1
    );
    drop(driver);
    let driver = commands::start_driven(h.db.clone(), client).await.unwrap();
    for _ in 0..12 {
        driver.step().await.unwrap();
        if h.count(
            "SELECT count(*) FROM rss_candidates WHERE media_type='tv' AND not_before>unixepoch()",
        )
        .await
            == 1
        {
            break;
        }
    }
    assert_eq!(h.count("SELECT count(*) FROM rss_candidates WHERE media_type='tv' AND status='pending' AND not_before>unixepoch() AND decision_reasons_json LIKE '%configured_delay%'").await,1);
    assert_eq!(
        h.count("SELECT count(*) FROM rss_client_attempts").await,
        0,
        "no early submission or client selection while delayed"
    );
    drop(driver);
    restarted(&h).tick(0).await.unwrap();
    h.sync(&movie).await;
    assert_eq!(
        h.count("SELECT count(*) FROM search_commands").await,
        2,
        "completed searches are not re-admitted by sync or engine restart"
    );
    let requests = remote.searches.lock().unwrap();
    assert!(
        requests.iter().any(|s| s == "tv") && requests.iter().any(|s| s == "movies"),
        "{requests:?}"
    );
}

#[tokio::test]
async fn search_intent_retries_missing_indexers_and_capacity_atomically_after_restart() {
    let h = Harness::new().await;
    h.meta.show(101, "Show", Some(2020));
    h.meta.movie(201, "Film", Some(2020), None);
    let tv = list(&h, "tv", true, "first_season").await;
    h.sync(&tv).await;
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, 0);
    let items = h.items(&tv, "added").await;
    assert_eq!(items[0]["search_status"], "pending");
    assert_eq!(items[0]["search_error_code"], "no_search_indexer");
    let (base, _api, _client) = provider_api(&h).await;
    create_indexer(&base, &h.feed_base, "first").await;
    h.sql("UPDATE import_list_search_requests SET next_attempt_at=0")
        .await;
    restarted(&h).tick(0).await.unwrap();
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, 1);
    // Seed the existing active-command pool using valid clones of the captured target. A second
    // request must admit no partial work, then succeed once the pool is available after restart.
    h.sql("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<1023) INSERT INTO search_commands(id,mode,decision_context,media_type,requested_episode_id,requested_movie_id,captured_target_json,indexer_id,indexer_revision,client_id,client_revision,priority,status,attempts,next_attempt_at,created_at,fetched,fetch_complete,selection_kind) SELECT printf('%08x-0000-4000-8000-%012x',x,x),c.mode,c.decision_context,c.media_type,c.requested_episode_id,c.requested_movie_id,c.captured_target_json,c.indexer_id,c.indexer_revision,c.client_id,c.client_revision,0,'queued',0,0,0,0,0,c.selection_kind FROM n CROSS JOIN (SELECT * FROM search_commands LIMIT 1) c").await;
    create_indexer(&base, &h.feed_base, "second").await;
    // One slot is free, but this movie requires two indexers: admitting a prefix would lose work.
    h.sql("UPDATE search_commands SET status='cancelled',completed_at=unixepoch() WHERE id='00000001-0000-4000-8000-000000000001'").await;
    let movie = list(&h, "movies", true, "all").await;
    h.sync(&movie).await;
    assert_eq!(
        h.count("SELECT count(*) FROM search_commands WHERE media_type='movies'")
            .await,
        0
    );
    let items = h.items(&movie, "added").await;
    assert_eq!(items[0]["search_error_code"], "command_history_full");
    h.sql("UPDATE search_commands SET status='cancelled',completed_at=unixepoch() WHERE status='queued'; UPDATE import_list_search_requests SET next_attempt_at=0 WHERE status='pending'").await;
    // Requested work survives deletion of its source list and is not conditional on future syncs.
    assert_eq!(
        h.call(
            "DELETE",
            &format!("/api/v1/importlist/{movie}"),
            Value::Null
        )
        .await
        .0,
        204
    );
    restarted(&h).tick(0).await.unwrap();
    assert_eq!(
        h.count("SELECT count(*) FROM search_commands WHERE media_type='movies'")
            .await,
        2
    );
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_search_requests WHERE status='pending'")
            .await,
        0
    );
    // Terminal history retention does not define idempotence: the admitted outbox marker does.
    h.sql("UPDATE search_commands SET status='cancelled',completed_at=unixepoch() WHERE status='queued'; DELETE FROM search_commands").await;
    restarted(&h).tick(0).await.unwrap();
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, 0);
}

#[tokio::test]
async fn disabled_search_and_unmonitored_adds_do_not_queue_searches() {
    let h = Harness::new().await;
    h.meta.show(101, "Show", Some(2020));
    h.meta.movie(201, "Film", Some(2020), None);
    let tv = list(&h, "tv", false, "all").await;
    let movie = list(&h, "movies", true, "none").await;
    h.sync(&tv).await;
    h.sync(&movie).await;
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_additions").await,
        2
    );
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_search_requests")
            .await,
        0
    );
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, 0);
}

#[tokio::test]
async fn list_search_admission_includes_searchable_trackers_for_both_domains() {
    let h = Harness::new().await;
    h.meta.show(101, "Show", Some(2020));
    h.meta.movie(201, "Film", Some(2020), None);
    let (base, _api, _client) = provider_api(&h).await;
    for (name, implementation, enabled, automatic) in [
        ("tracker", "nyaa", true, true),
        ("disabled", "nyaa", false, true),
        ("rss-only", "iptorrents", true, false),
    ] {
        let response = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap()
            .post(format!("{base}/api/v1/providers"))
            .header("content-type", "application/json")
            .body(json!({"name":name,"enabled":enabled,"priority":1,"settings":{"implementation":implementation,"endpoint":h.feed_base,
                "tv":{"enable_rss":true,"enable_automatic_search":automatic,"enable_interactive_search":automatic},
                "movies":{"enable_rss":true,"enable_automatic_search":automatic,"enable_interactive_search":automatic}}}).to_string())
            .send().await.unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status.as_u16(), 201, "{body}");
    }
    let tv = list(&h, "tv", true, "first_season").await;
    let movie = list(&h, "movies", true, "all").await;
    for id in [tv, movie] {
        assert_eq!(h.sync(&id).await["status"], "succeeded");
        assert_eq!(h.items(&id, "added").await[0]["search_status"], "admitted");
    }
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, 2);
    assert_eq!(h.count("SELECT count(*) FROM search_commands c JOIN providers p ON p.id=c.indexer_id WHERE p.name='tracker'").await, 2);
    assert_eq!(
        h.count("SELECT count(DISTINCT media_type) FROM search_commands")
            .await,
        2
    );
}

#[tokio::test]
async fn interrupted_adds_before_and_after_the_library_transaction_keep_one_addition_and_search() {
    let h = Harness::new().await;
    h.meta.show(101, "Show", Some(2020));
    h.meta.movie(201, "Film", Some(2020), None);
    let (base, _api, _client) = provider_api(&h).await;
    create_indexer(&base, &h.feed_base, "search").await;
    let tv = list(&h, "tv", true, "first_season").await;
    let movie = list(&h, "movies", true, "all").await;

    // 1. The process stops inside the add, before its library transaction: nothing is recorded.
    h.call(
        "POST",
        &format!("/api/v1/importlist/{tv}/sync"),
        Value::Null,
    )
    .await;
    h.meta.hold(101);
    h.interrupt_at("show:101", 1).await;
    for table in [
        "series",
        "import_list_additions",
        "import_list_search_requests",
        "search_commands",
    ] {
        assert_eq!(
            h.count(&format!("SELECT count(*) FROM {table}")).await,
            0,
            "{table}"
        );
    }
    h.meta.release(101);
    h.sql("UPDATE import_list_runs SET lease_until=1 WHERE status='running'")
        .await;
    h.restarted().tick(1).await.unwrap();
    assert_eq!(h.items(&tv, "added").await.len(), 1);
    assert_eq!(h.count("SELECT count(*) FROM series").await, 1);
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_additions").await,
        1
    );
    assert_eq!(
        h.count("SELECT count(*) FROM search_commands WHERE media_type='tv'")
            .await,
        1
    );

    // 2. The process stops after the library transaction committed but before the item settled
    // (modelled by failing the settle write): the addition and its search intent already exist.
    h.sql("CREATE TRIGGER crash_after_add BEFORE UPDATE OF state ON import_list_items WHEN NEW.state!='pending' BEGIN SELECT RAISE(ABORT,'simulated stop after add'); END").await;
    h.call(
        "POST",
        &format!("/api/v1/importlist/{movie}/sync"),
        Value::Null,
    )
    .await;
    assert!(h.restarted().tick(1).await.is_err());
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 1);
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_search_requests WHERE status='pending'")
            .await,
        1
    );
    assert_eq!(h.items(&movie, "pending").await.len(), 1);
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_runs WHERE status='running'")
            .await,
        1
    );
    h.sql("DROP TRIGGER crash_after_add; UPDATE import_list_runs SET lease_until=1 WHERE status='running'").await;
    h.restarted().tick(1).await.unwrap();
    // The resumed item finds the committed record: it is not added twice and its one durable
    // search request is admitted once.
    let items = h.items(&movie, "existing").await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["library_id"], 1);
    assert_eq!(items[0]["search_status"], "admitted");
    let (_, runs) = h
        .call(
            "GET",
            &format!("/api/v1/importlist/{movie}/runs?limit=1"),
            Value::Null,
        )
        .await;
    assert_eq!(
        (
            runs["items"][0]["status"].as_str(),
            runs["items"][0]["interruptions"].as_i64()
        ),
        (Some("succeeded"), Some(0)),
        "{runs}"
    );
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 1);
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_additions").await,
        2
    );
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_search_requests WHERE status='admitted'")
            .await,
        2
    );
    assert_eq!(
        h.count("SELECT count(*) FROM search_commands WHERE media_type='movies'")
            .await,
        1
    );
    // Further syncs and restarts neither re-add nor re-search.
    h.sync(&tv).await;
    h.sync(&movie).await;
    h.restarted().tick(4).await.unwrap();
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, 2);
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_additions").await,
        2
    );
}

/// Seeds `n` extra monitored season-1 episodes of series 1 (the fixture show has S01E01 and
/// S02E01), so `first_season` captures `n + 1` targets.
async fn extra_episodes(h: &Harness, n: i64) {
    h.sql(&format!("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<{n}) INSERT INTO episodes(series_id,season,number,title,monitored) SELECT 1,1,x+1,'Extra',1 FROM n")).await;
}
async fn request_row(h: &Harness) -> (i64, i64, i64) {
    (
        h.count("SELECT cursor_target FROM import_list_search_requests")
            .await,
        h.count("SELECT targets_admitted FROM import_list_search_requests")
            .await,
        h.count("SELECT commands_admitted FROM import_list_search_requests")
            .await,
    )
}
/// Ends every queued command, as the worker eventually does; terminal history stays.
async fn complete_queued(h: &Harness) {
    h.sql("UPDATE search_commands SET status='cancelled',completed_at=unixepoch() WHERE status='queued'; UPDATE import_list_search_requests SET next_attempt_at=0 WHERE status='pending'").await;
}
async fn no_duplicate_searches(h: &Harness) {
    assert_eq!(
        h.count("SELECT count(*) FROM (SELECT media_type,requested_episode_id,requested_movie_id,indexer_id FROM search_commands GROUP BY 1,2,3,4 HAVING count(*)>1)").await,
        0,
        "every target/indexer pair is admitted at most once"
    );
}

// Reasoning for the changed contract (issue #67): this fixture previously asserted that a
// 1,025-target capture stays pending with zero commands. Chunked admission now persists a cursor
// with each bounded chunk, so a partial admission no longer risks losing the tail.
#[tokio::test]
async fn oversized_search_capture_is_admitted_in_bounded_durable_chunks() {
    let h = Harness::new().await;
    h.meta.show(101, "Show", Some(2020));
    let tv = list(&h, "tv", true, "first_season").await;
    h.sync(&tv).await;
    extra_episodes(&h, 1025).await;
    // Both the capture count and its pages must include individually monitored episodes.
    h.sql("UPDATE seasons SET monitored=0 WHERE number=1").await;
    h.sql("UPDATE import_list_search_requests SET next_attempt_at=0")
        .await;
    let (base, _api, _client) = provider_api(&h).await;
    create_indexer(&base, &h.feed_base, "first").await;
    restarted(&h).tick(0).await.unwrap();
    // Reasoning: was 0 commands; the first chunk is bounded by LIST_SEARCH_CHUNK (256).
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, 256);
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_search_commands")
            .await,
        256
    );
    let items = h.items(&tv, "added").await;
    // Reasoning: still `pending` (never called complete) but now visibly partly admitted, with
    // no error: the capture is no longer refused.
    assert_eq!(items[0]["search_status"], "pending");
    assert_eq!(items[0]["search_progress"], "partial");
    assert_eq!(items[0]["search_error_code"], Value::Null);
    assert_eq!(items[0]["search_targets_total"], 1026);
    assert_eq!(items[0]["search_targets_admitted"], 256);
    assert_eq!(items[0]["search_commands_admitted"], 256);
    let first_cursor = request_row(&h).await.0;
    assert_eq!(
        h.count("SELECT max(requested_episode_id) FROM search_commands")
            .await,
        first_cursor
    );

    // Two concurrent passes (e.g. overlapping engines) serialise on the cursor: no duplicates.
    let (a, b) = (restarted(&h), restarted(&h));
    let (ra, rb) = tokio::join!(a.tick(0), b.tick(0));
    ra.unwrap();
    rb.unwrap();
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, 512);
    no_duplicate_searches(&h).await;
    // Neither a skipped tick nor a capacity refusal may consume the next captured target.
    let at_capacity = request_row(&h).await;
    assert_eq!((at_capacity.1, at_capacity.2), (512, 512));
    // The oversized capture never holds more than half of the shared pool.
    // Either concurrent tick can already have seen the limit. Start a fresh retry window
    // to distinguish a skipped pass from an actual capacity refusal, even within one second.
    h.sql("UPDATE import_list_search_requests SET next_attempt_at=unixepoch()+3600,error_code=NULL WHERE status='pending'").await;
    restarted(&h).tick(0).await.unwrap();
    assert_eq!(request_row(&h).await, at_capacity);
    let items = h.items(&tv, "added").await;
    assert_eq!(items[0]["search_progress"], "partial");
    assert_eq!(items[0]["search_error_code"], Value::Null);
    h.sql("UPDATE import_list_search_requests SET next_attempt_at=0 WHERE status='pending'")
        .await;
    restarted(&h).tick(0).await.unwrap();
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, 512);
    assert_eq!(request_row(&h).await, at_capacity);
    let items = h.items(&tv, "added").await;
    assert_eq!(
        (
            items[0]["search_progress"].as_str(),
            items[0]["search_error_code"].as_str()
        ),
        (Some("partial"), Some("command_history_full"))
    );

    // A chunk that fails mid-way rolls back with its cursor; nothing of it is kept or lost.
    complete_queued(&h).await;
    h.sql("CREATE TRIGGER fail_chunk BEFORE INSERT ON import_list_search_commands WHEN (SELECT count(*) FROM import_list_search_commands)>=600 BEGIN SELECT RAISE(ABORT,'simulated stop mid-chunk'); END").await;
    let before = request_row(&h).await;
    restarted(&h).tick(0).await.unwrap();
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, 512);
    assert_eq!(request_row(&h).await, before);
    h.sql("DROP TRIGGER fail_chunk; UPDATE import_list_search_requests SET next_attempt_at=0")
        .await;

    // Pruned terminal history does not make admitted chunks eligible again: the cursor does.
    h.sql("DELETE FROM search_commands").await;
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_search_commands")
            .await,
        0
    );
    restarted(&h).tick(0).await.unwrap();
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, 256);
    assert!(
        h.count("SELECT min(requested_episode_id) FROM search_commands")
            .await
            > before.0,
        "only targets after the committed cursor"
    );
    for _ in 0..8 {
        complete_queued(&h).await;
        restarted(&h).tick(0).await.unwrap();
    }
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_search_requests WHERE status='admitted' AND error_code IS NULL").await,
        1
    );
    assert_eq!(request_row(&h).await.1, 1026);
    assert_eq!(request_row(&h).await.2, 1026);
    assert_eq!(
        h.count("SELECT cursor_target FROM import_list_search_requests")
            .await,
        h.count("SELECT max(id) FROM episodes WHERE season=1").await
    );
    let items = h.items(&tv, "added").await;
    assert_eq!(items[0]["search_status"], "admitted");
    assert_eq!(items[0]["search_progress"], "admitted");
    // Further ticks and syncs admit nothing more.
    let total = h.count("SELECT count(*) FROM search_commands").await;
    complete_queued(&h).await;
    restarted(&h).tick(0).await.unwrap();
    h.sync(&tv).await;
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, total);
}

async fn edit_indexer(base: &str, provider: &Value, name: &str, enabled: bool) -> Value {
    let response = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap()
        .put(format!("{base}/api/v1/providers/{}", provider["id"].as_str().unwrap()))
        .header("content-type", "application/json")
        .body(json!({"revision":provider["revision"],"name":name,"enabled":enabled,"priority":1,"settings":provider["settings"]}).to_string())
        .send().await.unwrap();
    let status = response.status();
    let body: Value = serde_json::from_str(&response.text().await.unwrap()).unwrap();
    assert_eq!(status.as_u16(), 200, "{body}");
    body
}

#[tokio::test]
async fn chunked_capture_follows_provider_edits_target_removal_list_deletion_and_domains() {
    let h = Harness::new().await;
    h.meta.show(101, "Show", Some(2020));
    h.meta.movie(201, "Film", Some(2020), None);
    let tv = list(&h, "tv", true, "first_season").await;
    let movie = list(&h, "movies", true, "all").await;
    h.sync(&tv).await;
    h.sync(&movie).await;
    extra_episodes(&h, 600).await;
    h.sql("UPDATE import_list_search_requests SET next_attempt_at=0")
        .await;
    let (base, _api, _client) = provider_api(&h).await;
    let first = create_indexer(&base, &h.feed_base, "first").await;
    let second = create_indexer(&base, &h.feed_base, "second").await;
    // 601 targets x 2 indexers exceed the pool: chunks of 128 whole targets (256 commands). The
    // movie request (1 target x 2) is admitted at once, in the same tick, from its own domain.
    restarted(&h).tick(0).await.unwrap();
    assert_eq!(
        h.count("SELECT count(*) FROM search_commands WHERE media_type='tv'")
            .await,
        256
    );
    assert_eq!(h.count("SELECT count(*) FROM search_commands WHERE media_type='movies' AND requested_movie_id=1 AND requested_episode_id IS NULL").await, 2);
    // Episode 1 and movie 1 share a number but remain separate targets with separate progress.
    assert_eq!(h.count("SELECT count(*) FROM search_commands WHERE media_type='tv' AND requested_episode_id=1 AND requested_movie_id IS NULL").await, 2);
    assert_eq!(
        h.items(&movie, "added").await[0]["search_progress"],
        "admitted"
    );
    let cursor = h.count("SELECT cursor_target FROM import_list_search_requests r JOIN import_list_additions a ON a.id=r.addition_id WHERE a.media_type='tv'").await;
    assert_eq!(h.count(&format!("SELECT count(*) FROM search_commands WHERE media_type='tv' AND requested_episode_id>{cursor}")).await, 0);

    // Between chunks: one indexer is edited (new revision), the other disabled, 50 targets after
    // the cursor are unmonitored, and the source list is deleted.
    complete_queued(&h).await;
    let first = edit_indexer(&base, &first, "first-edited", true).await;
    assert!(first["revision"].as_i64() > Some(1));
    edit_indexer(&base, &second, "second", false).await;
    h.sql(&format!(
        "UPDATE episodes SET monitored=0 WHERE season=1 AND id>{cursor} AND id<={}",
        cursor + 50
    ))
    .await;
    assert_eq!(
        h.call("DELETE", &format!("/api/v1/importlist/{tv}"), Value::Null)
            .await
            .0,
        204
    );
    for _ in 0..4 {
        restarted(&h).tick(0).await.unwrap();
        complete_queued(&h).await;
    }
    assert_eq!(
        h.count("SELECT count(*) FROM import_list_search_requests WHERE status='admitted'")
            .await,
        2
    );
    let later = format!("media_type='tv' AND requested_episode_id>{cursor}");
    // Remaining targets use the indexers valid at their chunk, at their current revision.
    assert_eq!(
        h.count(&format!(
            "SELECT count(*) FROM search_commands WHERE {later}"
        ))
        .await,
        601 - 128 - 50
    );
    assert_eq!(h.count(&format!("SELECT count(*) FROM search_commands WHERE {later} AND indexer_id='{}' AND indexer_revision={}", first["id"].as_str().unwrap(), first["revision"])).await, 601 - 128 - 50);
    // Unmonitored targets were skipped, not queued.
    assert_eq!(h.count(&format!("SELECT count(*) FROM search_commands WHERE media_type='tv' AND requested_episode_id>{cursor} AND requested_episode_id<={}", cursor + 50)).await, 0);
    assert_eq!(h.count("SELECT targets_total FROM import_list_search_requests r JOIN import_list_additions a ON a.id=r.addition_id WHERE a.media_type='tv'").await, 601);
    assert_eq!(h.count("SELECT targets_admitted FROM import_list_search_requests r JOIN import_list_additions a ON a.id=r.addition_id WHERE a.media_type='tv'").await, 601 - 50);
    // The list deletion kept the request and its authority markers (link nulled, intent kept).
    assert_eq!(
        h.count(
            "SELECT count(*) FROM import_list_additions WHERE list_id IS NULL AND media_type='tv'"
        )
        .await,
        1
    );
    no_duplicate_searches(&h).await;
}

#[tokio::test]
async fn smaller_list_requests_are_not_starved_by_a_chunked_capture() {
    let h = Harness::new().await;
    h.meta.show(101, "Show", Some(2020));
    h.meta.movie(201, "Film", Some(2020), None);
    let tv = list(&h, "tv", true, "first_season").await;
    let movie = list(&h, "movies", true, "all").await;
    h.sync(&tv).await;
    h.sync(&movie).await;
    extra_episodes(&h, 1100).await;
    let (base, _api, _client) = provider_api(&h).await;
    create_indexer(&base, &h.feed_base, "first").await;
    let tv_due = "UPDATE import_list_search_requests SET next_attempt_at=0 WHERE addition_id=(SELECT id FROM import_list_additions WHERE media_type='tv')";
    let movie_due = "UPDATE import_list_search_requests SET next_attempt_at=0 WHERE addition_id=(SELECT id FROM import_list_additions WHERE media_type='movies')";
    h.sql("UPDATE import_list_search_requests SET next_attempt_at=4102444800")
        .await;
    h.sql(tv_due).await;
    restarted(&h).tick(0).await.unwrap();
    restarted(&h).tick(0).await.unwrap();
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, 512);
    // Other work fills the rest of the shared pool; the small movie request must wait.
    h.sql("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<512) INSERT INTO search_commands(id,mode,decision_context,media_type,requested_episode_id,requested_movie_id,captured_target_json,indexer_id,indexer_revision,client_id,client_revision,priority,status,attempts,next_attempt_at,created_at,fetched,fetch_complete,selection_kind) SELECT printf('%08x-0000-4000-8000-%012x',x,x),c.mode,c.decision_context,c.media_type,c.requested_episode_id,c.requested_movie_id,c.captured_target_json,c.indexer_id,c.indexer_revision,c.client_id,c.client_revision,0,'queued',0,0,0,0,0,c.selection_kind FROM n CROSS JOIN (SELECT * FROM search_commands LIMIT 1) c").await;
    h.sql(movie_due).await;
    restarted(&h).tick(0).await.unwrap();
    let items = h.items(&movie, "added").await;
    assert_eq!(
        (
            items[0]["search_progress"].as_str(),
            items[0]["search_error_code"].as_str()
        ),
        (Some("pending"), Some("command_history_full")),
        "waiting for capacity is pending work, not blocked"
    );
    // Capacity frees up while the movie request is still backing off. The chunked capture is due
    // but yields instead of taking the slots the smaller request is waiting for.
    complete_queued(&h).await;
    h.sql("UPDATE import_list_search_requests SET next_attempt_at=4102444800")
        .await;
    h.sql(tv_due).await;
    restarted(&h).tick(0).await.unwrap();
    assert_eq!(
        h.count("SELECT count(*) FROM search_commands WHERE status='queued'")
            .await,
        0
    );
    assert_eq!(
        h.items(&tv, "added").await[0]["search_error_code"],
        "command_history_full"
    );
    h.sql(movie_due).await;
    restarted(&h).tick(0).await.unwrap();
    assert_eq!(
        h.count(
            "SELECT count(*) FROM search_commands WHERE media_type='movies' AND status='queued'"
        )
        .await,
        1
    );
    assert_eq!(
        h.items(&movie, "added").await[0]["search_progress"],
        "admitted"
    );
    // With nobody waiting, the chunked capture continues.
    h.sql(tv_due).await;
    restarted(&h).tick(0).await.unwrap();
    assert_eq!(
        h.count("SELECT count(*) FROM search_commands WHERE media_type='tv' AND status='queued'")
            .await,
        256
    );
    assert_eq!(h.items(&tv, "added").await[0]["search_progress"], "partial");
}

// Review fix (PR #96): a chunked capture whose remaining targets were all unmonitored completes,
// even while no automatic-search indexer is enabled; it previously waited as no_search_indexer.
#[tokio::test]
async fn exhausted_chunked_capture_completes_without_search_prerequisites() {
    let h = Harness::new().await;
    h.meta.show(101, "Show", Some(2020));
    let tv = list(&h, "tv", true, "first_season").await;
    h.sync(&tv).await;
    extra_episodes(&h, 1025).await;
    h.sql("UPDATE import_list_search_requests SET next_attempt_at=0")
        .await;
    let (base, _api, _client) = provider_api(&h).await;
    let indexer = create_indexer(&base, &h.feed_base, "first").await;
    restarted(&h).tick(0).await.unwrap();
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, 256);
    let cursor = request_row(&h).await.0;
    h.sql(&format!(
        "UPDATE episodes SET monitored=0 WHERE id>{cursor}"
    ))
    .await;
    edit_indexer(&base, &indexer, "first", false).await;
    h.sql("UPDATE import_list_search_requests SET next_attempt_at=0")
        .await;
    restarted(&h).tick(0).await.unwrap();
    let items = h.items(&tv, "added").await;
    assert_eq!(items[0]["search_status"], "admitted");
    assert_eq!(items[0]["search_progress"], "admitted");
    assert_eq!(items[0]["search_error_code"], Value::Null);
    assert_eq!(items[0]["search_targets_admitted"], 256);
    assert_eq!(h.count("SELECT count(*) FROM search_commands").await, 256);
}

#[tokio::test]
async fn background_ticks_wait_for_the_writer_without_blocking_its_release() {
    let h = Harness::new().await;
    let (_, client) = providers::router_with_refresh(h.db.clone(), None);
    let worker = commands::start_driven(h.db.clone(), client).await.unwrap();
    let c = h.db.connect().await.unwrap();
    let held = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await
        .unwrap();
    // Poll both ticks before releasing on the same executor. A synchronous busy
    // wait would prevent the third future from releasing the lock.
    let (lists, commands, release) = tokio::join!(biased;
        h.engine.tick(1),worker.step(),held.rollback());
    release.unwrap();
    assert_eq!(lists.unwrap(), 0);
    commands.unwrap();
}
