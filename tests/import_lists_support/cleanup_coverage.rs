//! Coverage for the unattended list-cleanup path (#124) against the real sync engine and the real
//! installed HTTP routes: per-mode effects, presence through exclusions, every documented veto,
//! revocation of unclaimed work, re-adds and domain isolation of same-numbered owners.
//! Conflicting policies, complete wipes and file removal are covered in `cleanup.rs`.
use super::cleanup::{Operator, sync};
use super::*;

async fn text(h: &Harness, sql: &str) -> String {
    let c = h.db.connect().await.unwrap();
    let mut rows = c.query(sql, ()).await.unwrap();
    rows.next().await.unwrap().unwrap().get(0).unwrap()
}
async fn reason(h: &Harness, media: &str) -> String {
    text(
        h,
        &format!("SELECT reason FROM list_cleanup_domains WHERE media_type='{media}'"),
    )
    .await
}
async fn generation(h: &Harness, media: &str) -> i64 {
    h.count(&format!(
        "SELECT generation FROM list_cleanup_domains WHERE media_type='{media}'"
    ))
    .await
}
async fn effects(h: &Harness) -> i64 {
    h.count("SELECT count(*) FROM list_cleanup_effects").await
}
async fn streak(h: &Harness, media: &str) -> i64 {
    h.count(&format!(
        "SELECT count(*) FROM list_cleanup_candidates WHERE media_type='{media}'"
    ))
    .await
}
/// Everything about a series a non-destructive cleanup must not touch, in one comparable string.
async fn series_state(h: &Harness, tvdb: i64) -> String {
    text(h, &format!("SELECT s.monitored||'|'||s.path||'|'||coalesce((SELECT group_concat(tag_id) FROM (SELECT tag_id FROM series_tags WHERE series_id=s.id ORDER BY tag_id)),'') FROM series s WHERE s.tvdb_id={tvdb}")).await
}
async fn monitored(h: &Harness, tvdb: i64) -> i64 {
    h.count(&format!(
        "SELECT monitored FROM series WHERE tvdb_id={tvdb}"
    ))
    .await
}
fn tv_input(h: &Harness, name: &str, feed: &str) -> Value {
    h.input(
        name,
        "custom",
        "tv",
        json!({"url":format!("{}{feed}",h.feed_base)}),
    )
}
fn cleanup_path(media: &str, id: &str) -> String {
    format!("/api/v1/{media}/import-lists/{id}/cleanup")
}

/// One custom TV list carrying 81 and 82, both added to the library and attributed to it, with a
/// complete first generation. Returns the list id and its cleanup endpoint.
async fn tv_fixture(h: &Harness) -> (String, String) {
    h.meta.show(81, "Leaving", Some(2024));
    h.meta.show(82, "Staying", Some(2023));
    h.feed.json("/tv", json!([{"tvdb_id":81},{"tvdb_id":82}]));
    let id = h.create(tv_input(h, "Shows", "/tv")).await;
    sync(h, &id).await;
    assert_eq!(h.count("SELECT count(*) FROM series").await, 2);
    assert_eq!(reason(h, "tv").await, "complete");
    let path = cleanup_path("tv", &id);
    (id, path)
}

/// `tv_fixture`, an unmonitor grant and one complete generation in which 81 is absent: the absence
/// streak exists but has not claimed anything yet.
async fn armed_tv(h: &Harness, operator: &Operator) -> (String, String) {
    let (id, path) = tv_fixture(h).await;
    operator.grant(&path, json!({"mode":"unmonitor"})).await;
    h.feed.json("/tv", json!([{"tvdb_id":82}]));
    sync(h, &id).await;
    assert_eq!(streak(h, "tv").await, 1, "first absent generation recorded");
    assert_eq!(effects(h).await, 0);
    assert_eq!(monitored(h, 81).await, 1);
    (id, path)
}

/// After a veto the next clean absent generation must start a new streak (no effect) and only the
/// one after it may act. This proves the veto erased the earlier observation instead of merely
/// delaying it, and that the policy itself survived the veto.
async fn assert_streak_restarts(h: &Harness, id: &str) {
    assert_eq!(streak(h, "tv").await, 0, "veto clears the absence streak");
    h.feed.json("/tv", json!([{"tvdb_id":82}]));
    sync(h, id).await;
    assert_eq!(
        effects(h).await,
        0,
        "the pre-veto generation must not count"
    );
    assert_eq!(monitored(h, 81).await, 1);
    sync(h, id).await;
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_effects WHERE external_id=81 AND mode='unmonitor' AND result='applied'")
            .await,
        1
    );
    assert_eq!(monitored(h, 81).await, 0);
    assert_eq!(monitored(h, 82).await, 1);
}

#[tokio::test]
async fn tv_log_mode_records_an_effect_and_leaves_the_series_untouched() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let (id, path) = tv_fixture(&h).await;
    h.sql("INSERT INTO tags(media_type,label) VALUES('tv','keeper')")
        .await;
    h.sql("INSERT INTO series_tags(series_id,tag_id) SELECT s.id,t.id FROM series s,tags t WHERE s.tvdb_id=81 AND t.label='keeper'").await;
    let before = series_state(&h, 81).await;
    let other = series_state(&h, 82).await;
    assert!(before.starts_with("1|"), "{before}");
    operator.grant(&path, json!({"mode":"log"})).await;
    h.feed.json("/tv", json!([{"tvdb_id":82}]));
    sync(&h, &id).await;
    assert_eq!(effects(&h).await, 0, "one absent generation is not enough");
    sync(&h, &id).await;
    assert_eq!(
        h.count(&format!("SELECT count(*) FROM list_cleanup_effects WHERE media_type='tv' AND external_id=81 AND list_id='{id}' AND mode='log' AND result='applied'"))
            .await,
        1
    );
    assert_eq!(effects(&h).await, 1);
    assert_eq!(series_state(&h, 81).await, before, "log mutates nothing");
    assert_eq!(series_state(&h, 82).await, other);
    assert_eq!(h.count("SELECT count(*) FROM series").await, 2);
    let status = operator.call("GET", &path, Value::Null, 200).await;
    assert_eq!(
        (
            status["policy"]["mode"].as_str(),
            status["reason"].as_str(),
            status["last_effects"].as_i64()
        ),
        (Some("log"), Some("complete"), Some(1)),
        "{status}"
    );
    // A third absent generation does not log the same owner again.
    sync(&h, &id).await;
    assert_eq!(effects(&h).await, 1);
}

#[tokio::test]
async fn tv_tag_mode_adds_only_the_chosen_tv_tag_and_preview_refuses_foreign_tags() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let (id, path) = tv_fixture(&h).await;
    h.sql("INSERT INTO tags(media_type,label) VALUES('tv','list-gone'),('movies','film-only')")
        .await;
    let tv_tag = h
        .count("SELECT id FROM tags WHERE media_type='tv' AND label='list-gone'")
        .await;
    let movie_tag = h
        .count("SELECT id FROM tags WHERE media_type='movies' AND label='film-only'")
        .await;
    let preview = format!("{path}/preview");
    for refused in [
        json!({"mode":"tag","tag_id":tv_tag + movie_tag + 1000}),
        json!({"mode":"tag","tag_id":movie_tag}),
        json!({"mode":"tag"}),
        json!({"mode":"unmonitor","tag_id":tv_tag}),
    ] {
        let body = operator.call("POST", &preview, refused.clone(), 400).await;
        assert!(body["preview_token"].is_null(), "{refused}: {body}");
    }
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_previews").await,
        0
    );
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_policies").await,
        0
    );
    let before = series_state(&h, 81).await;
    let other = series_state(&h, 82).await;
    operator
        .grant(&path, json!({"mode":"tag","tag_id":tv_tag}))
        .await;
    h.feed.json("/tv", json!([{"tvdb_id":82}]));
    sync(&h, &id).await;
    assert_eq!(h.count("SELECT count(*) FROM series_tags").await, 0);
    sync(&h, &id).await;
    // Exactly the chosen tag was added; monitoring and path are untouched.
    assert_eq!(series_state(&h, 81).await, format!("{before}{tv_tag}"));
    assert_eq!(series_state(&h, 82).await, other);
    assert_eq!(h.count("SELECT count(*) FROM series_tags").await, 1);
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_effects WHERE external_id=81 AND mode='tag' AND result='applied'")
            .await,
        1
    );
    assert_eq!(h.count("SELECT count(*) FROM movie_tags").await, 0);
}

#[tokio::test]
async fn excluded_list_entry_still_counts_as_presence() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    for (tvdb, title) in [(81, "Excluded"), (82, "Staying"), (83, "Leaving")] {
        h.meta.show(tvdb, title, Some(2020));
    }
    h.feed
        .json("/a", json!([{"tvdb_id":81},{"tvdb_id":82},{"tvdb_id":83}]));
    let a = h.create(tv_input(&h, "Owner", "/a")).await;
    sync(&h, &a).await;
    // All three owners are attributed to A before B exists.
    assert_eq!(
        h.count(&format!(
            "SELECT count(*) FROM import_list_additions WHERE list_id='{a}'"
        ))
        .await,
        3
    );
    h.feed.json("/b", json!([{"tvdb_id":81}]));
    let b = h.create(tv_input(&h, "Watcher", "/b")).await;
    sync(&h, &b).await;
    let (status, _) = h
        .call(
            "POST",
            "/api/v1/importlist/exclusions",
            json!({"media_type":"tv","external_id":81,"title":"Excluded"}),
        )
        .await;
    assert!(matches!(status, 200 | 201), "{status}");
    sync(&h, &a).await;
    sync(&h, &b).await;
    let excluded = format!(
        "SELECT count(*) FROM import_list_items WHERE list_id='{b}' AND tvdb_id=81 AND state='excluded'"
    );
    assert_eq!(h.count(&excluded).await, 1, "B's entry is now excluded");
    sync(&h, &a).await;
    assert_eq!(reason(&h, "tv").await, "complete");
    operator
        .grant(&cleanup_path("tv", &a), json!({"mode":"unmonitor"}))
        .await;
    // A drops 81 and 83. 81 survives only as B's excluded entry.
    h.feed.json("/a", json!([{"tvdb_id":82}]));
    for _ in 0..2 {
        sync(&h, &a).await;
        sync(&h, &b).await;
    }
    assert_eq!(h.count(&excluded).await, 1);
    assert_eq!(monitored(&h, 83).await, 0, "control owner was cleaned up");
    assert_eq!(monitored(&h, 81).await, 1, "excluded entry is presence");
    assert_eq!(monitored(&h, 82).await, 1);
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_effects WHERE result='applied'")
            .await,
        1
    );
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_effects WHERE external_id=81")
            .await,
        0
    );
}

#[tokio::test]
async fn failed_run_vetoes_and_restarts_the_absence_streak() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let (id, _) = armed_tv(&h, &operator).await;
    // Not an array: a non-retryable invalid response fails the run outright.
    h.feed.json("/tv", json!({"items":[{"tvdb_id":82}]}));
    let run = h.sync(&id).await;
    assert_eq!(run["status"], "failed", "{run}");
    assert_eq!(reason(&h, "tv").await, "incomplete_run");
    assert_eq!(effects(&h).await, 0);
    assert_eq!(monitored(&h, 81).await, 1);
    assert_streak_restarts(&h, &id).await;
}

#[tokio::test]
async fn interrupted_run_vetoes_and_restarts_the_absence_streak() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let (id, _) = armed_tv(&h, &operator).await;
    h.meta.show(84, "Newcomer", Some(2022));
    h.meta.hold(84);
    h.feed.json("/tv", json!([{"tvdb_id":82},{"tvdb_id":84}]));
    let (status, _) = h
        .call(
            "POST",
            &format!("/api/v1/importlist/{id}/sync"),
            Value::Null,
        )
        .await;
    assert_eq!(status, 202);
    // The process stops after the snapshot (and its cleanup observation) was persisted, while the
    // new item is being added.
    h.interrupt_at("show:84", 1).await;
    assert_eq!(
        h.count(&format!("SELECT count(*) FROM list_cleanup_runs WHERE list_id='{id}' AND generation IS NULL AND members IS NOT NULL"))
            .await,
        1,
        "the interrupted run had already captured its observation"
    );
    h.meta.release(84);
    h.sql("UPDATE import_list_runs SET lease_until=1 WHERE status='running'")
        .await;
    // The reclaim counts an interruption, which bumps the epoch; the resumed run then finishes.
    h.engine.drain().await.unwrap();
    let (_, runs) = h
        .call(
            "GET",
            &format!("/api/v1/importlist/{id}/runs?limit=1"),
            Value::Null,
        )
        .await;
    assert_eq!(runs["items"][0]["status"], "succeeded", "{runs}");
    assert_eq!(h.count("SELECT count(*) FROM series").await, 3);
    assert_eq!(reason(&h, "tv").await, "incomplete_run");
    assert_eq!(
        h.count(&format!(
            "SELECT count(*) FROM list_cleanup_runs WHERE list_id='{id}' AND generation IS NULL"
        ))
        .await,
        0,
        "the interrupted observation was discarded"
    );
    assert_eq!(effects(&h).await, 0);
    assert_eq!(monitored(&h, 81).await, 1);
    // 84 stays listed from here on; it is present, 81 is still absent.
    h.feed.json("/tv", json!([{"tvdb_id":82},{"tvdb_id":84}]));
    assert_eq!(streak(&h, "tv").await, 0);
    sync(&h, &id).await;
    assert_eq!(
        effects(&h).await,
        0,
        "the pre-interruption generation must not count"
    );
    sync(&h, &id).await;
    assert_eq!(monitored(&h, 81).await, 0);
    assert_eq!(monitored(&h, 84).await, 1);
}

#[tokio::test]
async fn stale_generation_vetoes_and_restarts_the_absence_streak() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    h.meta.show(81, "Leaving", Some(2024));
    h.meta.show(82, "Staying", Some(2023));
    h.feed.json("/a", json!([{"tvdb_id":81},{"tvdb_id":82}]));
    h.feed.json("/b", json!([{"tvdb_id":82}]));
    let a = h.create(tv_input(&h, "Owner", "/a")).await;
    sync(&h, &a).await;
    let b = h.create(tv_input(&h, "Peer", "/b")).await;
    sync(&h, &b).await;
    sync(&h, &a).await;
    assert_eq!(reason(&h, "tv").await, "complete");
    operator
        .grant(&cleanup_path("tv", &a), json!({"mode":"unmonitor"}))
        .await;
    h.feed.json("/a", json!([{"tvdb_id":82}]));
    sync(&h, &a).await;
    assert_eq!(reason(&h, "tv").await, "awaiting_participants");
    sync(&h, &b).await;
    assert_eq!(streak(&h, "tv").await, 1);
    let before = generation(&h, "tv").await;
    sync(&h, &a).await;
    // A's pending observation outlives its six-hour interval before B completes the union: the
    // fetch time is moved back instead of waiting, as a clock that passed would.
    h.sql(&format!(
        "UPDATE list_cleanup_runs SET fetched_at=fetched_at-86400 WHERE list_id='{a}' AND generation IS NULL"
    ))
    .await;
    sync(&h, &b).await;
    assert_eq!(reason(&h, "tv").await, "stale_generation");
    assert_eq!(generation(&h, "tv").await, before, "no generation formed");
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_runs WHERE generation IS NULL")
            .await,
        0
    );
    assert_eq!(effects(&h).await, 0);
    assert_eq!(monitored(&h, 81).await, 1);
    assert_eq!(streak(&h, "tv").await, 0);
    // The first post-veto union is a new first absence, not the second one.
    sync(&h, &a).await;
    sync(&h, &b).await;
    assert_eq!(generation(&h, "tv").await, before + 1);
    assert_eq!(
        effects(&h).await,
        0,
        "the pre-veto generation must not count"
    );
    assert_eq!(monitored(&h, 81).await, 1);
    sync(&h, &a).await;
    sync(&h, &b).await;
    assert_eq!(monitored(&h, 81).await, 0);
    assert_eq!(monitored(&h, 82).await, 1);
}

#[tokio::test]
async fn unresolved_items_veto_and_restart_the_absence_streak() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let (id, _) = armed_tv(&h, &operator).await;
    // A listed id the catalog does not know settles as unresolved: the run succeeds but proves
    // nothing about the union.
    h.feed.json("/tv", json!([{"tvdb_id":82},{"tvdb_id":999}]));
    sync(&h, &id).await;
    assert_eq!(h.items(&id, "unresolved").await.len(), 1);
    assert_eq!(reason(&h, "tv").await, "incomplete_or_repeated_run");
    assert_eq!(effects(&h).await, 0);
    assert_eq!(monitored(&h, 81).await, 1);
    assert_streak_restarts(&h, &id).await;
}

#[tokio::test]
async fn item_without_direct_identifier_vetoes_and_restarts_the_absence_streak() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let (id, _) = armed_tv(&h, &operator).await;
    h.feed.json(
        "/tv",
        json!([{"tvdb_id":82},{"imdb_id":"tt0999999","title":"Only an IMDb id"}]),
    );
    sync(&h, &id).await;
    assert_eq!(reason(&h, "tv").await, "empty_or_unresolved");
    assert_eq!(effects(&h).await, 0);
    assert_eq!(monitored(&h, 81).await, 1);
    assert_streak_restarts(&h, &id).await;
}

#[tokio::test]
async fn empty_list_vetoes_and_restarts_the_absence_streak() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let (id, _) = armed_tv(&h, &operator).await;
    h.feed.json("/tv", json!([]));
    sync(&h, &id).await;
    assert_eq!(reason(&h, "tv").await, "empty_or_unresolved");
    assert_eq!(effects(&h).await, 0);
    assert_eq!(monitored(&h, 81).await, 1);
    assert_eq!(h.count("SELECT count(*) FROM series").await, 2);
    assert_streak_restarts(&h, &id).await;
}

/// A paginated provider that announces more pages than it delivers still "succeeds" as a fetch. The
/// implementation refuses every non-custom kind as a union participant (`completeness_unproven`),
/// which covers this truncation: with such a list enabled no generation ever forms in its domain.
#[tokio::test]
async fn truncated_paginated_participant_vetoes_every_generation() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    h.meta.movie(81, "Leaving", Some(2024), Some("tt1000081"));
    h.meta.movie(82, "Staying", Some(2023), Some("tt1000082"));
    for i in 1..=3 {
        h.meta
            .movie(9000 + i, &format!("Popular {i}"), Some(2020), None);
    }
    h.feed
        .json("/movies", json!([{"tmdb_id":81},{"tmdb_id":82}]));
    let a = h
        .create(h.input(
            "Owner",
            "custom",
            "movies",
            json!({"url":format!("{}/movies",h.feed_base)}),
        ))
        .await;
    sync(&h, &a).await;
    let path = cleanup_path("movies", &a);
    operator.grant(&path, json!({"mode":"unmonitor"})).await;
    let granted = generation(&h, "movies").await;
    // Three pages announced; the second is empty, so the fetch ends early with page one only.
    let results = |range: std::ops::RangeInclusive<i64>| -> Vec<Value> {
        range
            .map(|i| json!({"id":9000 + i,"title":format!("Popular {i}"),"release_date":"2020-06-01"}))
            .collect()
    };
    h.feed.json(
        "/3/movie/popular?page=1",
        json!({"page":1,"total_pages":3,"total_results":60,"results":results(1..=3)}),
    );
    h.feed.json(
        "/3/movie/popular?page=2",
        json!({"page":2,"total_pages":3,"total_results":60,"results":[]}),
    );
    let mut input = h.input("Popular", "tmdb", "movies", json!({}));
    input["secrets"] = json!({"access_token":"tmdb-cleanup-token"});
    let b = h.create(input).await;
    h.feed.json("/movies", json!([{"tmdb_id":82}]));
    for _ in 0..3 {
        sync(&h, &a).await;
        let run = h.sync(&b).await;
        assert_eq!(run["status"], "succeeded", "{run}");
        assert_eq!(run["items_fetched"], 3, "{run}");
        assert_eq!(reason(&h, "movies").await, "completeness_unproven");
    }
    assert_eq!(generation(&h, "movies").await, granted);
    assert_eq!(effects(&h).await, 0);
    assert_eq!(
        h.count("SELECT count(*) FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=81 AND m.monitored=1")
            .await,
        1
    );
    // No fresh preview can be issued while an unprovable participant is enabled.
    operator
        .call(
            "POST",
            &format!("{path}/preview"),
            json!({"mode":"unmonitor"}),
            409,
        )
        .await;
}

#[tokio::test]
async fn revoking_consent_after_one_absent_generation_stops_the_effect() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let (id, path) = armed_tv(&h, &operator).await;
    let status = operator
        .call("PUT", &path, json!({"policy":{"mode":"off"}}), 200)
        .await;
    assert_eq!(status["policy"]["mode"], "off");
    assert_eq!(reason(&h, "tv").await, "consent_changed");
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_policies").await,
        0
    );
    for _ in 0..3 {
        sync(&h, &id).await;
    }
    assert_eq!(effects(&h).await, 0);
    assert_eq!(monitored(&h, 81).await, 1);
}

#[tokio::test]
async fn editing_the_list_after_one_absent_generation_revokes_consent() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let (id, path) = armed_tv(&h, &operator).await;
    // Same members behind a different source URL: a source change, not a membership change.
    h.feed.json("/tv-moved", json!([{"tvdb_id":82}]));
    let mut update = tv_input(&h, "Shows", "/tv-moved");
    update["revision"] = json!(1);
    let (status, body) = h
        .call("PUT", &format!("/api/v1/importlist/{id}"), update)
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(reason(&h, "tv").await, "participants_changed");
    let current = operator.call("GET", &path, Value::Null, 200).await;
    assert_eq!(current["policy"]["mode"], "off", "{current}");
    assert_eq!(streak(&h, "tv").await, 0);
    for _ in 0..3 {
        sync(&h, &id).await;
    }
    assert_eq!(reason(&h, "tv").await, "complete");
    assert_eq!(effects(&h).await, 0);
    assert_eq!(monitored(&h, 81).await, 1);
}

#[tokio::test]
async fn owner_reappearing_between_generations_restarts_the_streak() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let (id, _) = armed_tv(&h, &operator).await;
    h.feed.json("/tv", json!([{"tvdb_id":81},{"tvdb_id":82}]));
    sync(&h, &id).await;
    assert_eq!(streak(&h, "tv").await, 0, "presence clears the candidate");
    h.feed.json("/tv", json!([{"tvdb_id":82}]));
    sync(&h, &id).await;
    assert_eq!(effects(&h).await, 0, "absences were not consecutive");
    assert_eq!(monitored(&h, 81).await, 1);
    sync(&h, &id).await;
    assert_eq!(monitored(&h, 81).await, 0);
    assert_eq!(effects(&h).await, 1);
}

/// Behaviour pinned, not prescribed by the docs: an unmonitored owner that reappears is recorded as
/// an existing library member and stays unmonitored (cleanup never reverses itself and a list never
/// re-monitors an existing series). Leaving again later starts a fresh streak, which re-applies the
/// idempotent unmonitor as a second effect row.
#[tokio::test]
async fn reappearance_after_unmonitor_neither_remonitors_nor_reclaims() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    let (id, _) = armed_tv(&h, &operator).await;
    sync(&h, &id).await;
    assert_eq!(monitored(&h, 81).await, 0);
    assert_eq!(effects(&h).await, 1);
    let unmonitored = series_state(&h, 81).await;
    h.feed.json("/tv", json!([{"tvdb_id":81},{"tvdb_id":82}]));
    for _ in 0..2 {
        sync(&h, &id).await;
        assert_eq!(series_state(&h, 81).await, unmonitored);
        assert_eq!(effects(&h).await, 1);
    }
    assert_eq!(
        h.count(&format!(
            "SELECT count(*) FROM import_list_items WHERE list_id='{id}' AND tvdb_id=81 AND state='existing'"
        ))
        .await,
        1
    );
    assert_eq!(h.count("SELECT count(*) FROM series").await, 2);
    h.feed.json("/tv", json!([{"tvdb_id":82}]));
    sync(&h, &id).await;
    assert_eq!(effects(&h).await, 1);
    sync(&h, &id).await;
    assert_eq!(series_state(&h, 81).await, unmonitored);
    assert_eq!(
        h.count(
            "SELECT count(*) FROM list_cleanup_effects WHERE external_id=81 AND result='applied'"
        )
        .await,
        2
    );
}

#[tokio::test]
async fn same_numbered_tv_and_movie_owners_never_cross_domains() {
    let h = Harness::new().await;
    let operator = Operator::new(&h).await;
    h.meta.show(81, "Shared number show", Some(2024));
    h.meta.show(82, "Kept show", Some(2023));
    h.meta
        .movie(81, "Shared number film", Some(2024), Some("tt1000081"));
    h.meta.movie(82, "Kept film", Some(2023), Some("tt1000082"));
    h.feed.json("/tv", json!([{"tvdb_id":81},{"tvdb_id":82}]));
    h.feed
        .json("/movies", json!([{"tmdb_id":81},{"tmdb_id":82}]));
    let tv = h.create(tv_input(&h, "Shows", "/tv")).await;
    sync(&h, &tv).await;
    let movies = h
        .create(h.input(
            "Films",
            "custom",
            "movies",
            json!({"url":format!("{}/movies",h.feed_base)}),
        ))
        .await;
    sync(&h, &movies).await;
    let c = h.db.connect().await.unwrap();
    let series_dir = text(&h, "SELECT path FROM series WHERE tvdb_id=81").await;
    let movie_dir = text(&h, "SELECT m.path FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=81").await;
    std::fs::create_dir_all(&series_dir).unwrap();
    std::fs::create_dir_all(&movie_dir).unwrap();
    let episode = std::path::Path::new(&series_dir).join("S01E01.mkv");
    let film = std::path::Path::new(&movie_dir).join("film.mkv");
    std::fs::write(&episode, b"episode bytes of tvdb 81").unwrap();
    std::fs::write(&film, b"film bytes of tmdb 81").unwrap();
    c.execute(
        "INSERT INTO episode_files(series_id,path) SELECT id,? FROM series WHERE tvdb_id=81",
        [episode.to_str().unwrap()],
    )
    .await
    .unwrap();
    c.execute("INSERT INTO movie_files(movie_id,path) SELECT m.id,? FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=81",[film.to_str().unwrap()]).await.unwrap();
    let intact = || {
        assert_eq!(
            std::fs::read(&episode).unwrap(),
            b"episode bytes of tvdb 81"
        );
        assert_eq!(std::fs::read(&film).unwrap(), b"film bytes of tmdb 81");
    };
    let movie_81 = "SELECT count(*) FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=81 AND m.monitored=1";
    operator
        .grant(&cleanup_path("tv", &tv), json!({"mode":"unmonitor"}))
        .await;
    operator
        .grant(
            &cleanup_path("movies", &movies),
            json!({"mode":"remove_keep_files"}),
        )
        .await;

    // TV 81 leaves its list; movie 81 is still listed. Only the series is touched.
    h.feed.json("/tv", json!([{"tvdb_id":82}]));
    sync(&h, &tv).await;
    sync(&h, &tv).await;
    assert_eq!(monitored(&h, 81).await, 0);
    assert_eq!(h.count(movie_81).await, 1, "same-numbered movie untouched");
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 2);
    assert_eq!(h.count("SELECT count(*) FROM movie_files").await, 1);
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_effects WHERE media_type='movies'")
            .await,
        0
    );
    intact();

    // Movie 81 leaves its list while the series, unmonitored, keeps its row and episode file.
    h.feed.json("/movies", json!([{"tmdb_id":82}]));
    sync(&h, &movies).await;
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 2);
    sync(&h, &movies).await;
    assert_eq!(h.count("SELECT count(*) FROM movies").await, 1);
    assert_eq!(h.count(movie_81).await, 0);
    assert_eq!(
        h.count("SELECT count(*) FROM series WHERE tvdb_id=81")
            .await,
        1
    );
    assert_eq!(
        h.count("SELECT count(*) FROM episode_files f JOIN series s ON s.id=f.series_id WHERE s.tvdb_id=81")
            .await,
        1
    );
    assert_eq!(h.count("SELECT count(*) FROM series").await, 2);
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_effects WHERE media_type='tv' AND external_id=81 AND mode='unmonitor' AND result='applied'")
            .await,
        1
    );
    assert_eq!(
        h.count("SELECT count(*) FROM list_cleanup_effects WHERE media_type='movies' AND external_id=81 AND mode='remove_keep_files' AND result='applied'")
            .await,
        1
    );
    assert_eq!(effects(&h).await, 2);
    intact();
}
