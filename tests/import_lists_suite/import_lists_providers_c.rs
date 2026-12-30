//! #121 provider completion for Trakt, TMDb and StevenLu lists against the in-process fake list
//! source: upstream refresh minimums, Trakt recommended/period/box-office charts and their filters,
//! Trakt user watched/collection/sorted watchlists, TMDb chart filters and release windows, strict
//! TMDb discover paging for company and keyword lists, option-combination validation, and a named
//! Trakt list read again after its OAuth token is refreshed. No real third-party service is used.
use super::import_lists_support;
use axum::{Json, Router, body::Bytes, extract::State, routing::post};
use chrono::{Months, Utc};
use import_lists_support::Harness;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

const TRAKT_ID: &str = "trakt-CLIENT-SECRET-121";
const TRAKT_TOKEN: &str = "trakt-TOKEN-SECRET-121";
const TMDB_TOKEN: &str = "tmdb-TOKEN-SECRET-121";

// ---------------------------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------------------------

async fn probe(h: &Harness, draft: &Value) -> Value {
    let (status, body) = h
        .call("POST", "/api/v1/importlist/test", json!({"draft": draft}))
        .await;
    assert_eq!(status, 200, "{body}");
    body
}
async fn count_of(h: &Harness, draft: &Value) -> i64 {
    let body = probe(h, draft).await;
    assert_eq!(body["ok"], true, "{body}");
    body["item_count"].as_i64().unwrap()
}
async fn error_of(h: &Harness, draft: &Value) -> String {
    let body = probe(h, draft).await;
    assert_eq!(body["ok"], false, "{body}");
    body["error"].as_str().unwrap_or_default().to_owned()
}
fn targets(h: &Harness) -> Vec<String> {
    h.feed.requests().iter().map(|r| r.target.clone()).collect()
}
/// Saving is refused with a message containing `needle`, and nothing reaches the wire.
async fn refused(h: &Harness, input: Value, needle: &str) {
    h.feed.clear();
    let (status, body) = h.call("POST", "/api/v1/importlist", input.clone()).await;
    assert_eq!(status, 400, "{input} -> {body}");
    let message = body["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains(needle), "{needle:?} not in {body}");
    assert!(h.feed.requests().is_empty());
}
fn schema_of(schema: &Value, implementation: &str) -> Value {
    schema["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["implementation"] == implementation)
        .unwrap_or_else(|| panic!("{implementation} is available"))
        .clone()
}
fn field_of(spec: &Value, name: &str) -> Value {
    spec["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["name"] == name)
        .unwrap_or_else(|| panic!("field {name}"))
        .clone()
}

fn trakt_ids(i: i64) -> Value {
    json!({"trakt": i, "slug": format!("item-{i}"), "imdb": format!("tt{i:07}"), "tvdb": 1000 + i, "tmdb": 5000 + i})
}
fn trakt_show(i: i64) -> Value {
    json!({"title": format!("Show {i}"), "year": 2000 + i % 20, "ids": trakt_ids(i)})
}
fn trakt_movie(i: i64) -> Value {
    json!({"title": format!("Movie {i}"), "year": 2000 + i % 20, "ids": trakt_ids(i)})
}
fn trakt(h: &Harness, media: &str, settings: Value) -> Value {
    let mut input = h.input("Trakt", "trakt", media, settings);
    input["secrets"] = json!({"client_id": TRAKT_ID, "access_token": TRAKT_TOKEN});
    input
}

fn tmdb_results(range: std::ops::RangeInclusive<i64>) -> Vec<Value> {
    range
        .map(|i| json!({"id": 9000 + i, "title": format!("Film {i}"), "release_date": format!("{}-06-01", 1990 + i % 30)}))
        .collect()
}
fn tmdb_page(page: i64, total_pages: i64, results: Vec<Value>) -> Value {
    json!({"page": page, "total_pages": total_pages, "total_results": total_pages * 20, "results": results})
}
fn tmdb(h: &Harness, settings: Value) -> Value {
    let mut input = h.input("TMDb", "tmdb", "movies", settings);
    input["secrets"] = json!({"access_token": TMDB_TOKEN});
    input
}

// ---------------------------------------------------------------------------------------------
// Refresh minimums (lst.008/012/013/014/016/018/024/025/027)
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn trakt_tmdb_and_stevenlu_lists_respect_the_upstream_refresh_minimums() {
    let h = Harness::new().await;
    let (_, schema) = h
        .call("GET", "/api/v1/importlist/schema", Value::Null)
        .await;
    for (implementation, minimum) in [("trakt", 720), ("tmdb", 720), ("stevenlu", 1440)] {
        let spec = schema_of(&schema, implementation);
        assert_eq!(spec["min_interval_minutes"], minimum, "{implementation}");
        assert_eq!(
            spec["default_interval_minutes"], minimum,
            "{implementation}"
        );
    }
    let inputs = [
        // Every Trakt list type shares the minimum, not only Smart Lists.
        trakt(&h, "tv", json!({"list_type": "popular"})),
        trakt(
            &h,
            "movies",
            json!({"list_type": "user_list", "username": "jane", "list_slug": "picks"}),
        ),
        trakt(
            &h,
            "tv",
            json!({"list_type": "user_watched", "username": "jane"}),
        ),
        trakt(&h, "movies", json!({"list_type": "recommended"})),
        tmdb(&h, json!({"list_type": "list", "target_id": 5})),
        tmdb(&h, json!({"list_type": "company", "target_id": 5})),
        tmdb(&h, json!({"list_type": "keyword", "target_id": 5})),
        tmdb(&h, json!({"list_type": "now_playing"})),
        h.input("StevenLu", "stevenlu", "movies", json!({})),
    ];
    for (n, input) in inputs.into_iter().enumerate() {
        let minimum = if input["implementation"] == "stevenlu" {
            1440
        } else {
            720
        };
        let mut fast = input.clone();
        fast["name"] = json!(format!("fast {n}"));
        fast["interval_minutes"] = json!(minimum - 1);
        let (status, body) = h.call("POST", "/api/v1/importlist", fast).await;
        assert_eq!(status, 400, "{input}: {body}");
        let mut defaulted = input.clone();
        defaulted["name"] = json!(format!("default {n}"));
        let (status, created) = h.call("POST", "/api/v1/importlist", defaulted).await;
        assert_eq!(status, 201, "{created}");
        assert_eq!(created["interval_minutes"], minimum, "{input}");
        let mut exact = input;
        exact["name"] = json!(format!("exact {n}"));
        exact["interval_minutes"] = json!(minimum);
        assert_eq!(h.call("POST", "/api/v1/importlist", exact).await.0, 201);
    }
}

// ---------------------------------------------------------------------------------------------
// Trakt charts (lst.016)
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn trakt_recommended_periods_and_box_office_use_their_endpoints_in_both_domains() {
    let h = Harness::new().await;
    for (media, kind, wrap) in [("tv", "shows", "show"), ("movies", "movies", "movie")] {
        let entry = |i: i64| {
            let node = if media == "tv" {
                trakt_show(i)
            } else {
                trakt_movie(i)
            };
            json!({"user_count": 10 - i, wrap: node})
        };
        for (list_type, period, path) in [
            ("recommended", None, format!("/{kind}/recommended")),
            (
                "recommended",
                Some("weekly"),
                format!("/{kind}/recommended/weekly"),
            ),
            (
                "recommended",
                Some("monthly"),
                format!("/{kind}/recommended/monthly"),
            ),
            (
                "recommended",
                Some("all"),
                format!("/{kind}/recommended/all"),
            ),
            ("watched", Some("weekly"), format!("/{kind}/watched/weekly")),
            (
                "watched",
                Some("monthly"),
                format!("/{kind}/watched/monthly"),
            ),
            ("watched", Some("all"), format!("/{kind}/watched/all")),
        ] {
            let route = format!("{path}?page=1&limit=100");
            h.feed
                .json(&route, json!([entry(1), entry(2), {"user_count": 1}]));
            let mut settings = json!({"list_type": list_type});
            if let Some(period) = period {
                settings["period"] = json!(period);
            }
            h.feed.clear();
            assert_eq!(
                count_of(&h, &trakt(&h, media, settings.clone())).await,
                2,
                "{media} {settings}"
            );
            assert_eq!(targets(&h), [route]);
            let request = &h.feed.requests()[0];
            assert_eq!(request.header("trakt-api-key"), Some(TRAKT_ID));
        }
    }
    // Box office: movies only, entries wrapped with their revenue.
    let route = "/movies/boxoffice?page=1&limit=100";
    h.feed.json(
        route,
        json!([{"revenue": 9_000_000, "movie": trakt_movie(1)}, {"revenue": 8_000_000, "movie": trakt_movie(2)}]),
    );
    h.feed.clear();
    let boxoffice = trakt(&h, "movies", json!({"list_type": "boxoffice"}));
    assert_eq!(count_of(&h, &boxoffice).await, 2);
    assert_eq!(targets(&h), [route]);
    let id = h.create(boxoffice).await;
    let (_, saved) = h
        .call("GET", &format!("/api/v1/importlist/{id}"), Value::Null)
        .await;
    assert_eq!(saved["settings"]["list_type"], "boxoffice");
    refused(
        &h,
        trakt(&h, "tv", json!({"list_type": "boxoffice"})),
        "Box office is a movie list",
    )
    .await;
    // Trakt dropped yearly charts upstream; the option is not offered.
    let (_, schema) = h
        .call("GET", "/api/v1/importlist/schema", Value::Null)
        .await;
    let spec = schema_of(&schema, "trakt");
    assert_eq!(
        field_of(&spec, "period")["options"],
        json!(["weekly", "monthly", "all"])
    );
    assert!(field_of(&spec, "period")["default"].is_null());
    let (status, _) = h
        .call(
            "POST",
            "/api/v1/importlist",
            trakt(
                &h,
                "tv",
                json!({"list_type": "watched", "period": "yearly"}),
            ),
        )
        .await;
    assert_eq!(status, 400);
}

#[tokio::test]
async fn trakt_chart_and_tv_user_list_filters_become_trakt_query_parameters() {
    let h = Harness::new().await;
    // Movies: all four filters, genres and certifications sent lowercase; the second page keeps them.
    let query = "years=2015-2020&ratings=70-100&genres=action%2Cscience-fiction&certifications=pg-13%2Cr&languages=en%2Cfr&countries=us";
    let first = format!("/movies/popular?page=1&limit=100&{query}");
    let second = format!("/movies/popular?page=2&limit=100&{query}");
    h.feed
        .json(&first, Value::Array((1..=100).map(trakt_movie).collect()));
    h.feed.json(
        &second,
        Value::Array((101..=120).map(trakt_movie).collect()),
    );
    let filtered = trakt(
        &h,
        "movies",
        json!({"limit": 200, "years": "2015-2020", "rating": "70-100",
            "genres": "Action,science-fiction", "certifications": "PG-13,r",
            "additional_parameters": "languages=en,fr&countries=us"}),
    );
    h.feed.clear();
    assert_eq!(count_of(&h, &filtered).await, 120);
    assert_eq!(targets(&h), [first, second]);

    // TV charts take years, rating and genres.
    let route = "/shows/trending?page=1&limit=100&years=2010&genres=drama&networks=BBC+One";
    h.feed
        .json(route, json!([{"watchers": 3, "show": trakt_show(1)}]));
    h.feed.clear();
    assert_eq!(
        count_of(
            &h,
            &trakt(
                &h,
                "tv",
                json!({"list_type": "trending", "years": "2010", "genres": "drama", "additional_parameters": "networks=BBC One"})
            )
        )
        .await,
        1
    );
    assert_eq!(targets(&h), [route]);
    // The period goes in the path, the filters in the query.
    let route = "/movies/recommended/monthly?page=1&limit=100&ratings=0-100";
    h.feed
        .json(route, json!([{"user_count": 3, "movie": trakt_movie(1)}]));
    h.feed.clear();
    assert_eq!(
        count_of(
            &h,
            &trakt(
                &h,
                "movies",
                json!({"list_type": "recommended", "period": "monthly", "rating": "0-100"})
            )
        )
        .await,
        1
    );
    assert_eq!(targets(&h), [route]);
    // TV watchlists, watched history and named lists take the filters too (Sonarr's user and list
    // settings do). Reasoning: the collection case that stood here moved to
    // `trakt_collections_refuse_filters_trakt_ignores`; Trakt never applies them on that route.
    for (settings, route) in [
        (
            json!({"list_type": "user_list", "username": "jane", "list_slug": "picks", "years": "2001-2003"}),
            "/users/jane/lists/picks/items/show,season,episode?page=1&limit=100&years=2001-2003",
        ),
        (
            json!({"list_type": "user_watchlist", "username": "jane", "rating": "50-100"}),
            "/users/jane/watchlist/shows?page=1&limit=100&ratings=50-100",
        ),
        (
            json!({"list_type": "user_watched", "username": "jane", "genres": "drama"}),
            "/users/jane/watched/shows?page=1&limit=100&genres=drama",
        ),
    ] {
        h.feed
            .json(route, json!([{"type": "show", "show": trakt_show(2)}]));
        h.feed.clear();
        assert_eq!(count_of(&h, &trakt(&h, "tv", settings)).await, 1);
        assert_eq!(targets(&h), [route]);
    }
}

#[tokio::test]
async fn trakt_option_combinations_and_filter_formats_are_validated_on_save() {
    let h = Harness::new().await;
    for (media, settings, needle) in [
        (
            "tv",
            json!({"list_type": "popular", "period": "weekly"}),
            "Period applies only to watched and recommended",
        ),
        (
            "movies",
            json!({"list_type": "user_watchlist", "username": "u", "period": "all"}),
            "Period applies only",
        ),
        (
            "tv",
            json!({"list_type": "user_list", "username": "u", "list_slug": "s", "watchlist_sort": "added"}),
            "Watchlist sorting applies only to user_watchlist",
        ),
        (
            "movies",
            json!({"list_type": "user_watched", "username": "u", "watched_progress": "completed"}),
            "Watched progress applies only to TV user_watched",
        ),
        (
            "tv",
            json!({"list_type": "user_collection", "username": "u", "watched_progress": "all"}),
            "Watched progress applies only",
        ),
        (
            "tv",
            json!({"list_type": "popular", "certifications": "pg"}),
            "Certifications apply only to movie chart lists",
        ),
        (
            "movies",
            json!({"list_type": "user_list", "username": "u", "list_slug": "s", "certifications": "pg"}),
            "Certifications apply only",
        ),
        (
            "movies",
            json!({"list_type": "user_watchlist", "username": "u", "years": "2020"}),
            "Years, rating and genres apply",
        ),
        (
            "tv",
            json!({"list_type": "smart_list", "smart_list_id": "x", "years": "2020"}),
            "Years, rating and genres apply",
        ),
        (
            "tv",
            json!({"additional_parameters":"page=2"}),
            "Additional",
        ),
        (
            "tv",
            json!({"additional_parameters":"access_token=secret"}),
            "Additional",
        ),
        (
            "tv",
            json!({"additional_parameters":"languages=en&languages=de"}),
            "Additional",
        ),
        (
            "tv",
            json!({"additional_parameters":"countries=us#fragment"}),
            "Additional",
        ),
        ("tv", json!({"years": "2020-2015"}), "Years must be"),
        ("tv", json!({"years": "20"}), "Years must be"),
        ("tv", json!({"years": "0999"}), "Years must be"),
        ("tv", json!({"years": "2020-"}), "Years must be"),
        ("tv", json!({"years": "abcd"}), "Years must be"),
        ("tv", json!({"rating": "70"}), "Rating must be"),
        ("tv", json!({"rating": "70-101"}), "Rating must be"),
        ("tv", json!({"rating": "070-100"}), "Rating must be"),
        ("tv", json!({"rating": "80-70"}), "Rating must be"),
        ("tv", json!({"rating": "+1-5"}), "Rating must be"),
        ("tv", json!({"genres": "drama,,comedy"}), "Genres must be"),
        ("tv", json!({"genres": "drama;x=1"}), "Genres must be"),
        ("tv", json!({"genres": "drama,Drama"}), "Genres must be"),
        (
            "movies",
            json!({"certifications": "pg-14"}),
            "Certifications must be",
        ),
        (
            "movies",
            json!({"certifications": "pg,PG"}),
            "Certifications must be",
        ),
        (
            "movies",
            json!({"certifications": "pg&extended=full"}),
            "Certifications must be",
        ),
    ] {
        refused(&h, trakt(&h, media, settings), needle).await;
    }
    // Option values outside the schema are refused by the generic option check.
    for settings in [
        json!({"list_type": "watched", "period": "yearly"}),
        json!({"list_type": "user_watchlist", "username": "u", "watchlist_sort": "random"}),
        json!({"list_type": "user_watched", "username": "u", "watched_progress": "half"}),
    ] {
        refused(&h, trakt(&h, "tv", settings), "permitted options").await;
    }
    // The accepted counterparts save, with exactly the settings sent.
    for (media, settings) in [
        (
            "tv",
            json!({"list_type": "watched", "period": "all", "years": "1999-2001", "rating": "0-100", "genres": "drama"}),
        ),
        (
            "movies",
            json!({"list_type": "boxoffice", "certifications": "g,pg,pg-13,r,nc-17,nr"}),
        ),
        (
            "movies",
            json!({"list_type": "user_watchlist", "username": "u", "watchlist_sort": "released"}),
        ),
        (
            "tv",
            json!({"list_type": "user_watched", "username": "u", "watched_progress": "in_progress", "years": "2010"}),
        ),
    ] {
        let (status, body) = h
            .call(
                "POST",
                "/api/v1/importlist",
                trakt(&h, media, settings.clone()),
            )
            .await;
        assert_eq!(status, 201, "{settings}: {body}");
        for (key, value) in settings.as_object().unwrap() {
            assert_eq!(&body["settings"][key], value, "{key}");
        }
        let id = body["id"].as_str().unwrap().to_owned();
        let (status, _) = h
            .call("DELETE", &format!("/api/v1/importlist/{id}"), Value::Null)
            .await;
        assert!(status < 300);
    }
}

#[tokio::test]
async fn trakt_collections_refuse_filters_trakt_ignores() {
    // Trakt's collection route never reads the media filters (trakt/trakt-api#1077, closed by
    // #1088 removing them from its contract): sending them would import the whole collection as
    // if it were filtered. TV collections therefore refuse them on save and before each fetch.
    let h = Harness::new().await;
    for filter in [
        json!({"years": "2020"}),
        json!({"rating": "50-100"}),
        json!({"genres": "drama"}),
    ] {
        let mut settings = json!({"list_type": "user_collection", "username": "jane"});
        settings
            .as_object_mut()
            .unwrap()
            .extend(filter.as_object().unwrap().clone());
        refused(
            &h,
            trakt(&h, "tv", settings),
            "Trakt ignores them on collections",
        )
        .await;
    }
    // A collection saved before the rule (or edited in storage) fails its fetch without a request.
    let id = h
        .create(trakt(
            &h,
            "tv",
            json!({"list_type": "user_collection", "username": "jane"}),
        ))
        .await;
    h.sql(&format!(
        "UPDATE import_lists SET settings_json=json_set(settings_json,'$.years','2020') WHERE id='{id}'"
    ))
    .await;
    h.feed.clear();
    let (status, body) = h
        .call(
            "POST",
            &format!("/api/v1/importlist/{id}/test"),
            Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        (body["ok"].clone(), body["error"].clone()),
        (json!(false), json!("invalid_settings")),
        "{body}"
    );
    assert!(h.feed.requests().is_empty());
}

// ---------------------------------------------------------------------------------------------
// Trakt user lists (lst.018)
// ---------------------------------------------------------------------------------------------

fn watched_show(i: i64, aired: Value, seasons: Value) -> Value {
    let mut show = trakt_show(i);
    show["aired_episodes"] = aired;
    json!({"plays": 3, "last_watched_at": "2024-01-01T00:00:00.000Z", "show": show, "seasons": seasons})
}
fn season(number: i64, episodes: i64) -> Value {
    json!({"number": number, "episodes": (1..=episodes).map(|e| json!({"number": e, "plays": 1})).collect::<Vec<_>>()})
}

#[tokio::test]
async fn trakt_user_watched_collection_and_sorted_watchlists_in_both_domains() {
    let h = Harness::new().await;
    // Watchlist sorting is a path segment; without it Trakt's default order is used.
    for (media, kind, wrap) in [("tv", "shows", "show"), ("movies", "movies", "movie")] {
        for sort in ["rank", "added", "title", "released"] {
            let route = format!("/users/Jane%20Doe/watchlist/{kind}/{sort}?page=1&limit=100");
            let node = if media == "tv" {
                trakt_show(1)
            } else {
                trakt_movie(1)
            };
            h.feed.json(
                &route,
                json!([{"rank": 1, "type": wrap, wrap: node}, {"rank": 2, "type": "season", "season": {"number": 1}}]),
            );
            h.feed.clear();
            let draft = trakt(
                &h,
                media,
                json!({"list_type": "user_watchlist", "username": "Jane Doe", "watchlist_sort": sort}),
            );
            assert_eq!(count_of(&h, &draft).await, 1, "{media} {sort}");
            assert_eq!(targets(&h), [route]);
        }
        // Collection and watched history: wrapped entries without a type.
        for (list_type, segment) in [
            ("user_collection", "collection"),
            ("user_watched", "watched"),
        ] {
            let route = format!("/users/jane/{segment}/{kind}?page=1&limit=100");
            let node = |i| {
                if media == "tv" {
                    trakt_show(i)
                } else {
                    trakt_movie(i)
                }
            };
            h.feed.json(
                &route,
                json!([{"last_collected_at": "2024-01-01T00:00:00.000Z", wrap: node(1)},
                       {"plays": 2, wrap: node(2)}]),
            );
            h.feed.clear();
            let draft = trakt(
                &h,
                media,
                json!({"list_type": list_type, "username": "jane"}),
            );
            assert_eq!(count_of(&h, &draft).await, 2, "{media} {list_type}");
            assert_eq!(targets(&h), [route]);
        }
    }
    // A movie entry in a TV collection is not a show.
    h.feed.json(
        "/users/jane/collection/shows?page=1&limit=100",
        json!([{"movie": trakt_movie(1)}, {"show": trakt_show(2)}]),
    );
    assert_eq!(
        count_of(
            &h,
            &trakt(
                &h,
                "tv",
                json!({"list_type": "user_collection", "username": "jane"})
            )
        )
        .await,
        1
    );
    for (media, kind, key) in [("tv", "shows", "show"), ("movies", "movies", "movie")] {
        for route in ["watched", "collection", "watchlist"] {
            h.feed.clear();
            let target = format!("/users/me/{route}/{kind}?page=1&limit=100");
            let item = if media == "tv" {
                trakt_show(1)
            } else {
                trakt_movie(1)
            };
            h.feed.json(&target, json!([{(key): item}]));
            let draft = trakt(&h, media, json!({"list_type": format!("user_{route}")}));
            assert_eq!(count_of(&h, &draft).await, 1);
            assert_eq!(targets(&h), [target]);
            assert_eq!(
                h.feed.requests()[0].header("authorization"),
                Some(format!("Bearer {TRAKT_TOKEN}").as_str())
            );
        }
    }
}

#[tokio::test]
async fn trakt_tv_watched_progress_counts_regular_season_episodes_against_aired_episodes() {
    let h = Harness::new().await;
    for i in 1..=4 {
        h.meta.show(1000 + i, &format!("Show {i}"), Some(2000 + i));
    }
    let history = json!([
        // 5 of 10 aired: in progress, even with 7 specials watched.
        watched_show(1, json!(10), json!([season(0, 7), season(1, 5)])),
        // 10 of 10 across two seasons: completed.
        watched_show(2, json!(10), json!([season(1, 6), season(2, 4)])),
        // Nothing aired yet but watched nothing: completed (nothing left to watch).
        watched_show(3, json!(0), json!([])),
        // 12 of 10 (a re-numbered season): completed, not in progress.
        watched_show(4, json!(10), json!([season(1, 12)])),
    ]);
    // Reasoning: this route asked for `extended=full` until Trakt's watched-endpoint change
    // (trakt/trakt-api discussion #775, enforced after 2026-06-30) made `full` a no-op and seasons
    // opt-in through `extended=progress`.
    let full = "/users/jane/watched/shows?page=1&limit=100&extended=progress";
    h.feed.json(full, history.clone());
    let plain = "/users/jane/watched/shows?page=1&limit=100";
    h.feed.json(plain, history);
    let draft = |progress: Option<&str>| {
        let mut settings = json!({"list_type": "user_watched", "username": "jane"});
        if let Some(progress) = progress {
            settings["watched_progress"] = json!(progress);
        }
        trakt(&h, "tv", settings)
    };
    for (progress, route, expected) in [
        (None, plain, 4),
        (Some("all"), plain, 4),
        (Some("in_progress"), full, 1),
        (Some("completed"), full, 3),
    ] {
        h.feed.clear();
        assert_eq!(
            count_of(&h, &draft(progress)).await,
            expected,
            "{progress:?}"
        );
        assert_eq!(targets(&h), [route], "{progress:?}");
    }
    let id = h.create(draft(Some("in_progress"))).await;
    let run = h.sync(&id).await;
    assert_eq!(
        (run["status"].as_str(), run["items_fetched"].as_i64()),
        (Some("succeeded"), Some(1)),
        "{run}"
    );
    let (_, items) = h
        .call(
            "GET",
            &format!("/api/v1/importlist/{id}/items?limit=10"),
            Value::Null,
        )
        .await;
    assert_eq!(items["items"][0]["key"], "tvdb:1001");

    // The progress filter needs the counts: malformed or missing ones fail instead of guessing.
    for bad in [
        json!([watched_show(1, Value::Null, json!([season(1, 1)]))]),
        json!([watched_show(1, json!("ten"), json!([season(1, 1)]))]),
        json!([watched_show(1, json!(-1), json!([season(1, 1)]))]),
        json!([watched_show(1, json!(3), json!({"number": 1}))]),
        // Seasons left out (as Trakt now does unless asked) must not read as nothing watched.
        json!([{"plays": 3, "show": {"title": "Show 1", "aired_episodes": 3, "ids": trakt_ids(1)}}]),
        json!([watched_show(1, json!(3), Value::Null)]),
        json!([watched_show(1, json!(3), json!([{"number": 1}]))]),
        json!([watched_show(
            1,
            json!(3),
            json!([{"number": "one", "episodes": []}])
        )]),
    ] {
        h.feed.json(full, bad.clone());
        assert_eq!(
            error_of(&h, &draft(Some("completed"))).await,
            "invalid_response",
            "{bad}"
        );
    }
}

#[tokio::test]
async fn trakt_named_lists_page_past_distinct_episodes_of_one_show() {
    let h = Harness::new().await;
    let draft = trakt(
        &h,
        "tv",
        json!({"list_type":"user_list","list_slug":"picks","limit":2}),
    );
    let path = "/users/me/lists/picks/items/show,season,episode";
    let episode =
        |id| json!({"type":"episode","show":trakt_show(1),"episode":{"ids":{"trakt":id}}});
    for page in 1..=2 {
        h.feed.json(
            &format!("{path}?page={page}&limit=2"),
            json!([episode(page * 2), episode(page * 2 + 1)]),
        );
    }
    let last = format!("{path}?page=3&limit=2");
    h.feed
        .json(&last, json!([{"type":"season","show":trakt_show(2)}]));
    assert_eq!(count_of(&h, &draft).await, 2);
    h.feed.json(&last, json!([episode(4), episode(5)]));
    assert_eq!(error_of(&h, &draft).await, "invalid_response");
}

#[tokio::test]
async fn trakt_full_pages_that_repeat_seen_titles_fail_instead_of_inflating_or_truncating() {
    let h = Harness::new().await;
    let page = Value::Array((1..=100).map(trakt_show).collect());
    for (settings, path) in [
        (json!({"limit": 300}), "/shows/popular"),
        (
            json!({"list_type": "user_list", "username": "jane", "list_slug": "big", "limit": 300}),
            "/users/jane/lists/big/items/show,season,episode",
        ),
        (
            json!({"list_type": "user_watched", "username": "jane", "limit": 300}),
            "/users/jane/watched/shows",
        ),
    ] {
        let wrapped = if path == "/shows/popular" {
            page.clone()
        } else {
            Value::Array(
                (1..=100)
                    .map(|i| json!({"type": "show", "show": trakt_show(i)}))
                    .collect(),
            )
        };
        // A service ignoring `page` answers every page with the same full page.
        for n in 1..=3 {
            h.feed
                .json(&format!("{path}?page={n}&limit=100"), wrapped.clone());
        }
        h.feed.clear();
        let draft = trakt(&h, "tv", settings.clone());
        assert_eq!(error_of(&h, &draft).await, "invalid_response", "{settings}");
        assert_eq!(h.feed.requests().len(), 2, "stops at the first repeat");
        // A genuine second page that overlaps but adds titles is accepted.
        let overlapping = if path == "/shows/popular" {
            Value::Array((51..=120).map(trakt_show).collect())
        } else {
            Value::Array(
                (51..=120)
                    .map(|i| json!({"type": "show", "show": trakt_show(i)}))
                    .collect(),
            )
        };
        h.feed
            .json(&format!("{path}?page=2&limit=100"), overlapping);
        assert_eq!(count_of(&h, &draft).await, 120, "{settings}");
    }
}

// ---------------------------------------------------------------------------------------------
// Trakt named list after a token refresh (lst.008)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Auth {
    refreshes: Arc<Mutex<Vec<Value>>>,
}
async fn auth_device_code() -> Json<Value> {
    Json(
        json!({"device_code": "DEVICE-CODE-SECRET-121", "user_code": "UC121", "verification_url": "https://trakt.example/activate", "expires_in": 600, "interval": 1}),
    )
}
async fn auth_device_token() -> Json<Value> {
    Json(
        json!({"access_token": "ACCESS-TOKEN-SECRET-1", "token_type": "bearer", "expires_in": 7200,
        "refresh_token": "REFRESH-TOKEN-SECRET-1", "scope": "public", "created_at": 1_700_000_000}),
    )
}
async fn auth_refresh(State(auth): State<Auth>, body: Bytes) -> Json<Value> {
    auth.refreshes
        .lock()
        .unwrap()
        .push(serde_json::from_slice(&body).unwrap_or(Value::Null));
    Json(
        json!({"access_token": "ACCESS-TOKEN-SECRET-2", "token_type": "bearer", "expires_in": 7200,
        "refresh_token": "REFRESH-TOKEN-SECRET-2", "scope": "public", "created_at": 1_700_000_001}),
    )
}

#[tokio::test]
async fn a_named_tv_list_keeps_its_slug_years_and_identity_checks_after_a_token_refresh() {
    let auth = Auth::default();
    let app = Router::new()
        .route("/oauth/device/code", post(auth_device_code))
        .route("/oauth/device/token", post(auth_device_token))
        .route("/oauth/token", post(auth_refresh))
        .with_state(auth.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let auth_base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let h = Harness::with_origins(vec![("https://auth.trakt.tv".into(), auth_base)]).await;
    for i in 1..=2 {
        h.meta.show(1000 + i, &format!("Show {i}"), Some(2000 + i));
    }
    let route = "/users/Jane%20Doe/lists/my%20list%2Bx/items/show,season,episode?page=1&limit=100&years=2001-2002";
    h.feed.json(
        route,
        json!([{"type": "season", "show": trakt_show(1), "season": {"ids": trakt_ids(7)}},
               {"type": "movie", "movie": trakt_movie(3)},
               {"type": "episode", "show": trakt_show(2), "episode": {"ids": trakt_ids(8)}},
               {"type": "show", "show": trakt_show(1)}, {"type": "episode", "episode": {"season": 1}}]),
    );
    let mut input = h.input(
        "Named",
        "trakt",
        "tv",
        json!({"list_type": "user_list", "username": "Jane Doe", "list_slug": "my list+x", "years": "2001-2002"}),
    );
    input["secrets"] = json!({"client_id": TRAKT_ID});
    let id = h.create(input).await;
    let auth_path = format!("/api/v1/importlist/{id}/authorization");
    assert_eq!(h.call("POST", &auth_path, Value::Null).await.0, 201);
    h.sql(&format!(
        "UPDATE import_list_oauth_sessions SET next_poll_at=0 WHERE list_id='{id}'"
    ))
    .await;
    let (_, polled) = h
        .call("POST", &format!("{auth_path}/poll"), Value::Null)
        .await;
    assert_eq!(polled["state"], "connected", "{polled}");

    h.feed.clear();
    let run = h.sync(&id).await;
    assert_eq!(
        (run["status"].as_str(), run["items_fetched"].as_i64()),
        (Some("succeeded"), Some(2)),
        "{run}"
    );
    let seen = h.feed.requests();
    assert_eq!(targets(&h), [route]);
    assert_eq!(
        seen[0].header("authorization"),
        Some("Bearer ACCESS-TOKEN-SECRET-1")
    );

    // The token expires; the next sync refreshes it once and reads the same list with the new one.
    h.sql(&format!(
        "UPDATE import_list_oauth_connections SET refresh_after=0,expires_at=strftime('%s','now')-1,revision=revision+1 WHERE list_id='{id}'"
    ))
    .await;
    h.feed.clear();
    let run = h.sync(&id).await;
    assert_eq!(
        (run["status"].as_str(), run["items_fetched"].as_i64()),
        (Some("succeeded"), Some(2)),
        "{run}"
    );
    let refreshes = auth.refreshes.lock().unwrap().clone();
    assert_eq!(refreshes.len(), 1);
    assert_eq!(refreshes[0]["refresh_token"], "REFRESH-TOKEN-SECRET-1");
    assert_eq!(targets(&h), [route]);
    assert_eq!(
        h.feed.requests()[0].header("authorization"),
        Some("Bearer ACCESS-TOKEN-SECRET-2")
    );
    let (_, items) = h
        .call(
            "GET",
            &format!("/api/v1/importlist/{id}/items?limit=10"),
            Value::Null,
        )
        .await;
    let keys: Vec<&str> = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["key"].as_str().unwrap())
        .collect();
    assert_eq!(keys, ["tvdb:1001", "tvdb:1002"]);
    assert_eq!(items["items"][0]["year"], 2001);
    // No token in any URL, response or stored settings.
    let (_, list) = h
        .call("GET", &format!("/api/v1/importlist/{id}"), Value::Null)
        .await;
    for marker in ["ACCESS-TOKEN-SECRET", "REFRESH-TOKEN-SECRET", TRAKT_ID] {
        assert!(!list.to_string().contains(marker));
        assert!(h.feed.requests().iter().all(|r| !r.target.contains(marker)));
        assert_eq!(
            h.count(&format!(
                "SELECT count(*) FROM import_lists WHERE instr(settings_json,'{marker}')>0"
            ))
            .await,
            0
        );
    }
}

#[tokio::test]
async fn a_named_movie_list_keeps_its_slug_and_identity_checks_after_a_token_refresh() {
    let auth = Auth::default();
    let app = Router::new()
        .route("/oauth/device/code", post(auth_device_code))
        .route("/oauth/device/token", post(auth_device_token))
        .route("/oauth/token", post(auth_refresh))
        .with_state(auth.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let auth_base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let h = Harness::with_origins(vec![("https://auth.trakt.tv".into(), auth_base)]).await;
    for i in 1..=2 {
        h.meta.movie(
            5000 + i,
            &format!("Movie {i}"),
            Some(2000 + i),
            Some(&format!("tt{i:07}")),
        );
    }
    let route = "/users/Jane%20Doe/lists/my%20films%2Bx/items/movies?page=1&limit=100";
    h.feed.json(
        route,
        json!([
            {"type": "movie", "movie": trakt_movie(1)},
            {"type": "show", "show": trakt_show(3)},
            {"type": "movie", "movie": trakt_movie(2)},
            {"type": "episode", "episode": {"season": 1}}
        ]),
    );
    let mut input = h.input(
        "Named Movies",
        "trakt",
        "movies",
        json!({"list_type": "user_list", "username": "Jane Doe", "list_slug": "my films+x"}),
    );
    input["secrets"] = json!({"client_id": TRAKT_ID});
    let id = h.create(input).await;
    let auth_path = format!("/api/v1/importlist/{id}/authorization");
    assert_eq!(h.call("POST", &auth_path, Value::Null).await.0, 201);
    h.sql(&format!(
        "UPDATE import_list_oauth_sessions SET next_poll_at=0 WHERE list_id='{id}'"
    ))
    .await;
    let (_, polled) = h
        .call("POST", &format!("{auth_path}/poll"), Value::Null)
        .await;
    assert_eq!(polled["state"], "connected", "{polled}");

    h.feed.clear();
    let run = h.sync(&id).await;
    assert_eq!(
        (run["status"].as_str(), run["items_fetched"].as_i64()),
        (Some("succeeded"), Some(2)),
        "{run}"
    );
    assert_eq!(targets(&h), [route]);
    assert_eq!(
        h.feed.requests()[0].header("authorization"),
        Some("Bearer ACCESS-TOKEN-SECRET-1")
    );

    // Expire token and verify single refresh rotation + private movie list access.
    h.sql(&format!(
        "UPDATE import_list_oauth_connections SET refresh_after=0,expires_at=strftime('%s','now')-1,revision=revision+1 WHERE list_id='{id}'"
    ))
    .await;
    h.feed.clear();
    let run = h.sync(&id).await;
    assert_eq!(
        (run["status"].as_str(), run["items_fetched"].as_i64()),
        (Some("succeeded"), Some(2)),
        "{run}"
    );
    let refreshes = auth.refreshes.lock().unwrap().clone();
    assert_eq!(refreshes.len(), 1);
    assert_eq!(refreshes[0]["refresh_token"], "REFRESH-TOKEN-SECRET-1");
    assert_eq!(targets(&h), [route]);
    assert_eq!(
        h.feed.requests()[0].header("authorization"),
        Some("Bearer ACCESS-TOKEN-SECRET-2")
    );
    let (_, items) = h
        .call(
            "GET",
            &format!("/api/v1/importlist/{id}/items?limit=10"),
            Value::Null,
        )
        .await;
    let keys: Vec<&str> = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["key"].as_str().unwrap())
        .collect();
    assert_eq!(keys, ["tmdb:5001", "tmdb:5002"]);
    let (_, list) = h
        .call("GET", &format!("/api/v1/importlist/{id}"), Value::Null)
        .await;
    for marker in ["ACCESS-TOKEN-SECRET", "REFRESH-TOKEN-SECRET", TRAKT_ID] {
        assert!(!list.to_string().contains(marker));
        assert!(h.feed.requests().iter().all(|r| !r.target.contains(marker)));
        assert_eq!(
            h.count(&format!(
                "SELECT count(*) FROM import_lists WHERE instr(settings_json,'{marker}')>0"
            ))
            .await,
            0
        );
    }
}

// ---------------------------------------------------------------------------------------------
// TMDb chart filters (lst.027)
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn tmdb_chart_filters_read_discover_with_sorting_and_release_windows() {
    let h = Harness::new().await;
    let filters = json!({"vote_average_min": "6.5", "vote_count_min": 100, "certification": "PG-13",
        "with_genres": "28,12", "without_genres": "27|53", "original_language": "en",
        "with_companies":"1|2","without_companies":"3,4"});
    let query = "vote_average.gte=6.5&vote_count.gte=100&certification_country=US&certification=PG-13&with_genres=28%2C12&without_genres=27%7C53&with_companies=1%7C2&without_companies=3%2C4&with_original_language=en&";
    let today = Utc::now().date_naive();
    let window = Months::new(3);
    for (list_type, prefix, sort) in [
        ("popular", String::new(), "popularity.desc"),
        ("top_rated", String::new(), "vote_average.desc"),
        (
            "now_playing",
            format!(
                "primary_release_date.gte={}&primary_release_date.lte={today}&",
                today.checked_sub_months(window).unwrap()
            ),
            "popularity.desc",
        ),
        (
            "upcoming",
            format!(
                "primary_release_date.gte={today}&primary_release_date.lte={}&",
                today.checked_add_months(window).unwrap()
            ),
            "popularity.desc",
        ),
    ] {
        let route =
            |page: i64| format!("/3/discover/movie?{prefix}{query}page={page}&sort_by={sort}");
        h.feed
            .json(&route(1), tmdb_page(1, 2, tmdb_results(1..=20)));
        h.feed
            .json(&route(2), tmdb_page(2, 2, tmdb_results(21..=25)));
        let mut settings = filters.clone();
        settings["list_type"] = json!(list_type);
        h.feed.clear();
        assert_eq!(count_of(&h, &tmdb(&h, settings)).await, 25, "{list_type}");
        assert_eq!(targets(&h), [route(1), route(2)], "{list_type}");
        assert_eq!(
            h.feed.requests()[0].header("authorization"),
            Some(format!("Bearer {TMDB_TOKEN}").as_str())
        );
    }
    // One filter is enough to switch to discover; release windows apply without other filters.
    let route = format!(
        "/3/discover/movie?primary_release_date.gte={}&primary_release_date.lte={today}&with_original_language=is&page=1&sort_by=popularity.desc",
        today.checked_sub_months(window).unwrap()
    );
    h.feed.json(&route, tmdb_page(1, 1, tmdb_results(1..=3)));
    h.feed.clear();
    assert_eq!(
        count_of(
            &h,
            &tmdb(
                &h,
                json!({"list_type": "now_playing", "original_language": "is"})
            )
        )
        .await,
        3
    );
    assert_eq!(targets(&h), [route]);
    // Without filters the dedicated endpoint is still used.
    h.feed.json(
        "/3/movie/upcoming?page=1",
        tmdb_page(1, 1, tmdb_results(1..=2)),
    );
    h.feed.clear();
    assert_eq!(
        count_of(&h, &tmdb(&h, json!({"list_type": "upcoming"}))).await,
        2
    );
    assert_eq!(targets(&h), ["/3/movie/upcoming?page=1"]);
}

#[tokio::test]
async fn tmdb_filters_are_validated_and_only_apply_to_chart_lists() {
    let h = Harness::new().await;
    let needle_scope = "apply to popular, top_rated, now_playing and upcoming";
    for (settings, needle) in [
        (
            json!({"list_type": "company", "target_id": 4, "vote_count_min": 5}),
            needle_scope,
        ),
        (
            json!({"list_type": "keyword", "target_id": 4, "with_genres": "28"}),
            needle_scope,
        ),
        (
            json!({"list_type": "list", "target_id": 4, "certification": "R"}),
            needle_scope,
        ),
        (
            json!({"list_type": "person", "target_id": 4, "original_language": "en"}),
            needle_scope,
        ),
        (json!({"vote_average_min": "11"}), "Minimum rating"),
        (json!({"vote_average_min": "6.55"}), "Minimum rating"),
        (json!({"vote_average_min": "06"}), "Minimum rating"),
        (json!({"vote_average_min": "6."}), "Minimum rating"),
        (json!({"vote_average_min": "-1"}), "Minimum rating"),
        (json!({"vote_average_min": "NaN"}), "Minimum rating"),
        (json!({"with_genres": "28,,12"}), "Genre IDs"),
        (json!({"with_genres": "28,28"}), "Genre IDs"),
        (json!({"with_genres": "0"}), "Genre IDs"),
        (json!({"without_genres": "28,12|3"}), "Genre IDs"),
        (json!({"without_genres": "28&page=9"}), "Genre IDs"),
        (json!({"with_genres": "028"}), "Genre IDs"),
        (json!({"with_companies": "1,2|3"}), "Company IDs"),
        (json!({"without_companies": "1&page=2"}), "Company IDs"),
        (json!({"original_language": "EN"}), "Original language"),
        (json!({"original_language": "e1"}), "Original language"),
    ] {
        refused(&h, tmdb(&h, settings), needle).await;
    }
    for settings in [
        json!({"certification": "PG-14"}),
        json!({"vote_count_min": 0}),
        json!({"original_language": "eng"}),
    ] {
        let (status, body) = h
            .call("POST", "/api/v1/importlist", tmdb(&h, settings.clone()))
            .await;
        assert_eq!(status, 400, "{settings}: {body}");
    }
    let (_, schema) = h
        .call("GET", "/api/v1/importlist/schema", Value::Null)
        .await;
    let spec = schema_of(&schema, "tmdb");
    assert_eq!(
        field_of(&spec, "certification")["options"],
        json!(["NR", "G", "PG", "PG-13", "R", "NC-17"])
    );
    for name in [
        "vote_average_min",
        "vote_count_min",
        "certification",
        "with_genres",
        "without_genres",
        "original_language",
    ] {
        assert!(
            field_of(&spec, name)["default"].is_null(),
            "{name} is unset by default"
        );
    }
    // Accepted forms save unchanged.
    for (n, settings) in [
        json!({"vote_average_min": "0", "vote_count_min": 1, "with_genres": "28|12", "without_genres": "99"}),
        json!({"list_type": "top_rated", "vote_average_min": "10", "certification": "NC-17", "original_language": "is"}),
        json!({"list_type": "upcoming", "vote_average_min": "7.5"}),
    ]
    .into_iter()
    .enumerate()
    {
        let mut input = tmdb(&h, settings.clone());
        input["name"] = json!(format!("ok {n}"));
        let (status, body) = h.call("POST", "/api/v1/importlist", input).await;
        assert_eq!(status, 201, "{settings}: {body}");
        for (key, value) in settings.as_object().unwrap() {
            assert_eq!(&body["settings"][key], value, "{key}");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// TMDb company and keyword lists (lst.024/025)
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn tmdb_company_and_keyword_lists_select_their_id_and_page_strictly() {
    let h = Harness::new().await;
    for (list_type, param) in [("company", "with_companies"), ("keyword", "with_keywords")] {
        let route = |id: i64, page: i64| {
            format!("/3/discover/movie?{param}={id}&page={page}&sort_by=popularity.desc")
        };
        let draft = |id: i64, limit: i64| {
            tmdb(
                &h,
                json!({"list_type": list_type, "target_id": id, "limit": limit}),
            )
        };
        // The configured id selects the source; total_pages ends it.
        h.feed
            .json(&route(77, 1), tmdb_page(1, 2, tmdb_results(1..=20)));
        h.feed
            .json(&route(77, 2), tmdb_page(2, 2, tmdb_results(21..=27)));
        h.feed
            .json(&route(78, 1), tmdb_page(1, 1, tmdb_results(101..=103)));
        h.feed.clear();
        assert_eq!(count_of(&h, &draft(77, 500)).await, 27, "{list_type}");
        assert_eq!(targets(&h), [route(77, 1), route(77, 2)]);
        h.feed.clear();
        assert_eq!(count_of(&h, &draft(78, 500)).await, 3);
        assert_eq!(targets(&h), [route(78, 1)]);
        // The limit stops paging early.
        h.feed.clear();
        assert_eq!(count_of(&h, &draft(77, 5)).await, 5);
        assert_eq!(targets(&h), [route(77, 1)]);

        // An empty result is a successful empty list.
        h.feed.json(&route(79, 1), tmdb_page(1, 0, vec![]));
        assert_eq!(count_of(&h, &draft(79, 500)).await, 0);
        // Reasoning: the former fixture here was tmdb_page(1, 1, vec![]), which announces 20 results
        // while carrying none; that contradiction is now rejected below. A true empty page counts 0.
        h.feed.json(
            &route(79, 1),
            json!({"page": 1, "total_pages": 1, "total_results": 0, "results": []}),
        );
        assert_eq!(count_of(&h, &draft(79, 500)).await, 0);
        h.feed.json(
            &route(79, 1),
            json!({"page": 1, "total_pages": 1, "results": []}),
        );
        assert_eq!(count_of(&h, &draft(79, 500)).await, 0);

        // Anything else that is empty, repeated or inconsistent fails instead of truncating.
        let bad_pages = [
            // Empty page before the announced end.
            (
                tmdb_page(1, 3, tmdb_results(1..=20)),
                tmdb_page(2, 3, vec![]),
            ),
            // Page 2 repeats page 1 (a service ignoring `page`).
            (
                tmdb_page(1, 3, tmdb_results(1..=20)),
                tmdb_page(2, 3, tmdb_results(1..=20)),
            ),
            // The same movies in another order are still a repeat.
            (
                tmdb_page(1, 3, tmdb_results(1..=20)),
                tmdb_page(2, 3, tmdb_results(1..=20).into_iter().rev().collect()),
            ),
            // The page number is not echoed.
            (
                tmdb_page(1, 3, tmdb_results(1..=20)),
                tmdb_page(1, 3, tmdb_results(21..=40)),
            ),
            // total_pages changes between pages.
            (
                tmdb_page(1, 3, tmdb_results(1..=20)),
                tmdb_page(2, 4, tmdb_results(21..=40)),
            ),
            // total_results changes between pages.
            (
                tmdb_page(1, 3, tmdb_results(1..=20)),
                json!({"page": 2, "total_pages": 3, "total_results": 59, "results": tmdb_results(21..=40)}),
            ),
            // total_pages missing.
            (
                tmdb_page(1, 3, tmdb_results(1..=20)),
                json!({"page": 2, "results": tmdb_results(21..=40)}),
            ),
        ];
        for (first, second) in bad_pages {
            h.feed.json(&route(80, 1), first.clone());
            h.feed.json(&route(80, 2), second.clone());
            assert_eq!(
                error_of(&h, &draft(80, 500)).await,
                "invalid_response",
                "{list_type}: {second}"
            );
        }
        for first in [
            // Results under a zero page count, an empty first page announcing more, no page number.
            tmdb_page(1, 0, tmdb_results(1..=2)),
            tmdb_page(1, 2, vec![]),
            // An empty page that announces results would replace the snapshot with nothing.
            json!({"page": 1, "total_pages": 1, "total_results": 20, "results": []}),
            json!({"page": 1, "total_pages": 0, "total_results": 3, "results": []}),
            // Results under a zero result count.
            json!({"page": 1, "total_pages": 1, "total_results": 0, "results": tmdb_results(1..=2)}),
            json!({"total_pages": 1, "results": tmdb_results(1..=2)}),
            json!({"page": "1", "total_pages": 1, "results": tmdb_results(1..=2)}),
        ] {
            h.feed.json(&route(81, 1), first.clone());
            assert_eq!(
                error_of(&h, &draft(81, 500)).await,
                "invalid_response",
                "{list_type}: {first}"
            );
        }

        // Ids are positive integers, checked on save; a missing one never reaches the wire.
        for target in [json!(0), json!(-3), json!("77")] {
            let (status, _) = h
                .call(
                    "POST",
                    "/api/v1/importlist",
                    tmdb(&h, json!({"list_type": list_type, "target_id": target})),
                )
                .await;
            assert_eq!(status, 400, "{list_type} {target}");
        }
        h.feed.clear();
        assert_eq!(
            error_of(&h, &tmdb(&h, json!({"list_type": list_type}))).await,
            "invalid_settings"
        );
        assert!(h.feed.requests().is_empty());
    }
}

#[tokio::test]
async fn tmdb_company_filters_apply_to_company_and_chart_lists_and_validate_strictly() {
    let h = Harness::new().await;
    // Company list combining target_id + with_companies (deduplicated) + without_companies across 2 pages.
    let p1 = "/3/discover/movie?with_companies=77%7C41077&without_companies=2%2C3&page=1&sort_by=popularity.desc";
    let p2 = "/3/discover/movie?with_companies=77%7C41077&without_companies=2%2C3&page=2&sort_by=popularity.desc";
    h.feed.json(p1, tmdb_page(1, 2, tmdb_results(1..=20)));
    h.feed.json(p2, tmdb_page(2, 2, tmdb_results(21..=24)));
    h.feed.clear();
    let draft = tmdb(
        &h,
        json!({
            "list_type": "company",
            "target_id": 77,
            "with_companies": "77|41077",
            "without_companies": "2,3",
            "limit": 100
        }),
    );
    assert_eq!(count_of(&h, &draft).await, 24);
    assert_eq!(targets(&h), [p1, p2]);

    // Company list driven solely by with_companies (no target_id) + without_companies.
    let standalone = "/3/discover/movie?with_companies=41077%2C19&without_companies=5&page=1&sort_by=popularity.desc";
    h.feed
        .json(standalone, tmdb_page(1, 1, tmdb_results(1..=4)));
    h.feed.clear();
    let standalone_draft = tmdb(
        &h,
        json!({
            "list_type": "company",
            "with_companies": "41077,19",
            "without_companies": "5"
        }),
    );
    assert_eq!(count_of(&h, &standalone_draft).await, 4);
    assert_eq!(targets(&h), [standalone]);

    // Chart list switches to discover when company filters are supplied.
    let chart_route =
        "/3/discover/movie?with_companies=41077&without_companies=2&page=1&sort_by=popularity.desc";
    h.feed
        .json(chart_route, tmdb_page(1, 1, tmdb_results(1..=6)));
    h.feed.clear();
    let chart_draft = tmdb(
        &h,
        json!({
            "list_type": "popular",
            "with_companies": "41077",
            "without_companies": "2"
        }),
    );
    assert_eq!(count_of(&h, &chart_draft).await, 6);
    assert_eq!(targets(&h), [chart_route]);

    // Company-only exclusions without target_id or with_companies are refused on company lists.
    refused(
        &h,
        tmdb(
            &h,
            json!({"list_type": "company", "without_companies": "2"}),
        ),
        "company ID",
    )
    .await;

    // Company filters are refused on non-company/non-chart list types and for invalid ID lists.
    for (settings, needle) in [
        (
            json!({"list_type": "list", "target_id": 5, "with_companies": "41077"}),
            "Company filters apply",
        ),
        (
            json!({"list_type": "person", "target_id": 5, "without_companies": "2"}),
            "Company filters apply",
        ),
        (
            json!({"list_type": "keyword", "target_id": 5, "with_companies": "41077"}),
            "Company filters apply",
        ),
        (
            json!({"list_type": "company", "target_id": 5, "with_companies": "0"}),
            "Company IDs",
        ),
        (
            json!({"list_type": "company", "target_id": 5, "with_companies": "41,41"}),
            "Company IDs",
        ),
        (
            json!({"list_type": "company", "target_id": 5, "without_companies": "1,2|3"}),
            "Company IDs",
        ),
        (
            json!({"list_type": "popular", "without_companies": "041"}),
            "Company IDs",
        ),
    ] {
        refused(&h, tmdb(&h, settings), needle).await;
    }

    // Combined target_id + 50 distinct other with_companies IDs (51 total) is refused on save.
    let fifty_other: String = (100..150)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    refused(
        &h,
        tmdb(
            &h,
            json!({"list_type": "company", "target_id": 77, "with_companies": fifty_other}),
        ),
        "at most 50",
    )
    .await;
    // Overlapping target_id + 50 IDs including target_id (50 distinct total) is accepted.
    let mut fifty_including_primary: Vec<String> = (100..149).map(|n| n.to_string()).collect();
    fifty_including_primary.push("77".into());
    let mut fifty_save = tmdb(
        &h,
        json!({
            "list_type": "company",
            "target_id": 77,
            "with_companies": fifty_including_primary.join(",")
        }),
    );
    fifty_save["name"] = json!("Fifty distinct companies");
    assert_eq!(
        h.call("POST", "/api/v1/importlist", fifty_save).await.0,
        201
    );

    // Valid company filter configuration saves cleanly and preserves settings.
    let mut save = tmdb(
        &h,
        json!({
            "list_type": "company",
            "target_id": 77,
            "with_companies": "41077",
            "without_companies": "2|3"
        }),
    );
    save["name"] = json!("A24 filtered");
    let (status, saved) = h.call("POST", "/api/v1/importlist", save).await;
    assert_eq!(status, 201, "{saved}");
    assert_eq!(saved["settings"]["with_companies"], "41077");
    assert_eq!(saved["settings"]["without_companies"], "2|3");
}
