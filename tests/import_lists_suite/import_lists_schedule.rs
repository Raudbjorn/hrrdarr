//! job.006: lists poll on their own recurring clock, never faster than the provider minimum
//! for their current settings, and a targeted manual sync leaves that clock alone.
use crate::import_lists_support::Harness;
use serde_json::json;

/// One scheduled sweep with the five-minute dispatch deadline made due, so the count (including
/// zero) reflects only the per-list clocks.
async fn sweep(h: &Harness) -> usize {
    h.sql("UPDATE import_list_schedule SET next_run_at=1").await;
    h.engine.schedule_due().await.unwrap()
}

/// Simulates `seconds` of elapsed time for every list: both the last sync and the recurring
/// clock move back together, as they would on a real clock.
async fn elapse(h: &Harness, seconds: i64) {
    h.sql(&format!(
        "UPDATE import_lists SET last_sync_at=last_sync_at-{seconds},scheduled_sync_at=scheduled_sync_at-{seconds}"
    ))
    .await;
}

async fn clocks(h: &Harness, id: &str) -> (i64, i64) {
    (
        h.count(&format!(
            "SELECT last_sync_at FROM import_lists WHERE id='{id}'"
        ))
        .await,
        h.count(&format!(
            "SELECT scheduled_sync_at FROM import_lists WHERE id='{id}'"
        ))
        .await,
    )
}

#[tokio::test]
async fn targeted_manual_sync_preserves_the_recurring_clock() {
    let h = Harness::new().await;
    h.feed.json("/s.json", json!([]));
    let mut input = h.input(
        "Clock",
        "custom",
        "tv",
        json!({"url": format!("{}/s.json", h.feed_base)}),
    );
    input["interval_minutes"] = json!(360);
    let id = h.create(input).await;
    assert_eq!(sweep(&h).await, 1);
    h.engine.drain().await.unwrap();
    let (last, anchor) = clocks(&h, &id).await;
    assert_eq!(last, anchor, "a scheduled run starts the recurring clock");

    // Five hours in, a targeted sync runs. It records its own sync time but does not move
    // the clock: the next scheduled poll is still due one interval after the scheduled run.
    elapse(&h, 5 * 3600).await;
    let run = h.sync(&id).await;
    assert_eq!(
        (run["origin"].as_str(), run["status"].as_str()),
        (Some("manual"), Some("succeeded"))
    );
    let (last, after) = clocks(&h, &id).await;
    assert_eq!(
        after,
        anchor - 5 * 3600,
        "a manual sync must not reset the clock"
    );
    assert!(last > after);
    assert_eq!(sweep(&h).await, 0);
    // One hour and a minute later the scheduled poll is due, although the manual sync was
    // only an hour ago: the clock was neither delayed nor brought forward.
    elapse(&h, 3660).await;
    assert_eq!(sweep(&h).await, 1);
    h.engine.drain().await.unwrap();
    let (last, anchor) = clocks(&h, &id).await;
    assert_eq!(last, anchor, "the scheduled run advances the clock again");
}

#[tokio::test]
async fn a_manual_sync_before_any_scheduled_run_starts_the_clock() {
    let h = Harness::new().await;
    h.feed.json("/s.json", json!([]));
    let mut input = h.input(
        "Fresh",
        "custom",
        "tv",
        json!({"url": format!("{}/s.json", h.feed_base)}),
    );
    input["interval_minutes"] = json!(360);
    let id = h.create(input).await;
    h.sync(&id).await;
    // Without this fallback the list would poll again seconds after its first sync.
    assert_eq!(sweep(&h).await, 0);
    h.sql("UPDATE import_lists SET last_sync_at=last_sync_at-21660")
        .await;
    assert_eq!(sweep(&h).await, 1);
}

#[tokio::test]
async fn the_provider_minimum_applies_at_schedule_time_and_to_failure_retries() {
    let h = Harness::new().await;
    h.feed.json("/m.json", json!([]));
    let input = h.input(
        "Minimum",
        "radarr_custom",
        "movies",
        json!({"url": format!("{}/m.json", h.feed_base)}),
    );
    let id = h.create(input).await;
    assert_eq!(sweep(&h).await, 1);
    h.engine.drain().await.unwrap();
    // A row saved before the provider minimum was raised (or edited outside the API) keeps
    // a shorter stored interval. The scheduler still waits the 12 h provider minimum.
    h.sql("UPDATE import_lists SET interval_minutes=60").await;
    elapse(&h, 61 * 60).await;
    assert_eq!(sweep(&h).await, 0);
    elapse(&h, 659 * 60).await;
    assert_eq!(sweep(&h).await, 1);
    h.engine.drain().await.unwrap();

    // A failing list retries sooner than its own interval, but never below the provider
    // minimum: 30 minutes would poll a 12 h provider 24 times too often.
    h.feed.set("/m.json", 400, "text/plain", "no");
    h.sql("UPDATE import_lists SET interval_minutes=2880").await;
    elapse(&h, 2880 * 60).await;
    assert_eq!(sweep(&h).await, 1);
    h.engine.drain().await.unwrap();
    assert!(
        h.count(&format!(
            "SELECT last_error IS NOT NULL FROM import_lists WHERE id='{id}'"
        ))
        .await
            == 1
    );
    elapse(&h, 31 * 60).await;
    assert_eq!(sweep(&h).await, 0);
    elapse(&h, 690 * 60).await;
    assert_eq!(sweep(&h).await, 1);
}

#[tokio::test]
async fn the_minimum_follows_the_settings_that_raise_it() {
    // Trakt Smart Lists carry their own 12 h minimum on an option. The scheduler reads the
    // list's current settings, so a short stored interval cannot bypass the option minimum.
    use hrrdarr::{api::MediaDomain::*, import_lists::sync::due_after};
    let smart = json!({"list_type":"smart_list","smart_list_id":"seven"}).to_string();
    let named = json!({"list_type":"user_list","username":"a","list_slug":"b"}).to_string();
    assert_eq!(due_after("trakt", Tv, &smart, 60, false), 720 * 60);
    // Reasoning: #121 raised every Trakt list to the upstream 12 h minimum, so a named list now
    // shares the Smart List floor instead of polling sooner.
    assert_eq!(due_after("trakt", Tv, &named, 60, false), 720 * 60);
    // Unknown implementations or unreadable settings keep the stored interval.
    assert_eq!(due_after("nonexistent", Tv, "{}", 60, false), 3600);
    assert_eq!(
        due_after("custom", Movies, "not json", 400, false),
        400 * 60
    );
    // Failure retries: capped at 30 minutes, but never below the minimum.
    assert_eq!(due_after("trakt", Tv, &smart, 1440, true), 720 * 60);
}

#[tokio::test]
async fn rss_movie_lists_poll_no_faster_than_radarr_allows() {
    // One RSS implementation serves both domains: Radarr's RSSImport floor is 12 h, Sonarr's
    // RssImportBase 6 h. The minimum follows the list's domain, on save and when scheduling.
    use hrrdarr::{api::MediaDomain::*, import_lists::sync::due_after};
    assert_eq!(due_after("rss", Movies, "{}", 60, false), 720 * 60);
    assert!(due_after("rss", Tv, "{}", 60, false) < 720 * 60);
    assert_eq!(due_after("rss", Movies, "{}", 1440, true), 720 * 60);

    let h = Harness::new().await;
    let feed = |media: &str, interval: i64| {
        let mut input = h.input(
            &format!("Feed {media} {interval}"),
            "rss",
            media,
            json!({"url": "https://example.com/feed.xml"}),
        );
        input["interval_minutes"] = json!(interval);
        if media == "movies" {
            input["monitor"] = json!("none");
        }
        input
    };
    let (status, body) = h
        .call("POST", "/api/v1/importlist", feed("movies", 360))
        .await;
    assert_eq!(status, 400, "{body}");
    assert!(body.to_string().contains("720"), "{body}");
    h.create(feed("movies", 720)).await;
    h.create(feed("tv", 360)).await;

    let (_, schema) = h
        .call("GET", "/api/v1/importlist/schema", serde_json::Value::Null)
        .await;
    let rss = schema["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["implementation"] == "rss")
        .unwrap();
    assert_eq!(
        rss["domain_min_interval_minutes"],
        json!([{"media_type":"movies","minutes":720}])
    );
}

#[tokio::test]
async fn a_provider_outage_lasts_until_the_minimum_bound_retry() {
    // After three transport failures the list is reported unavailable until the scheduler's
    // next retry, which for a failing list is the 30-minute cap raised to the provider minimum.
    // A 12-hour RSS movie list must not stop being reported after 30 minutes while it waits.
    let h = Harness::new().await;
    h.feed.set("/down.xml", 503, "text/plain", "down");
    let mut input = h.input(
        "Down",
        "rss",
        "movies",
        json!({"url": format!("{}/down.xml", h.feed_base)}),
    );
    input["monitor"] = json!("none");
    let id = h.create(input).await;
    h.call(
        "POST",
        &format!("/api/v1/importlist/{id}/sync"),
        serde_json::Value::Null,
    )
    .await;
    h.engine.drain().await.unwrap();
    for _ in 0..2 {
        h.sql("UPDATE import_list_runs SET next_attempt_at=0 WHERE status='queued'")
            .await;
        h.engine.drain().await.unwrap();
    }
    let remaining = h
        .count(&format!(
            "SELECT disabled_until-CAST(strftime('%s','now') AS INTEGER) FROM import_list_outages WHERE list_id='{id}'"
        ))
        .await;
    assert!(
        (720 * 60 - 120..=720 * 60).contains(&remaining),
        "outage lasts until the 12-hour retry, not the 30-minute cap: {remaining}s"
    );
}
