//! api.014: native bulk edit and delete. One request applies to every named list or to none.
use crate::import_lists_support::Harness;
use serde_json::{Value, json};

async fn list(h: &Harness, id: &str) -> Value {
    let (status, body) = h
        .call("GET", &format!("/api/v1/importlist/{id}"), Value::Null)
        .await;
    assert_eq!(status, 200, "{body}");
    body
}

fn target(list: &Value) -> Value {
    json!({"id": list["id"], "revision": list["revision"]})
}

async fn custom(h: &Harness, name: &str, media: &str) -> Value {
    let path = if media == "tv" { "/s.json" } else { "/m.json" };
    let implementation = if media == "tv" {
        "custom"
    } else {
        "radarr_custom"
    };
    let id = h
        .create(h.input(
            name,
            implementation,
            media,
            json!({"url": format!("{}{path}", h.feed_base)}),
        ))
        .await;
    list(h, &id).await
}

#[tokio::test]
async fn bulk_edit_applies_one_change_to_every_list_atomically() {
    let h = Harness::new().await;
    h.sql("INSERT INTO tags(id,media_type,label) VALUES(7,'tv','kids'),(9,'tv','drama')")
        .await;
    let a = custom(&h, "A", "tv").await;
    let b = custom(&h, "B", "tv").await;
    let (status, body) = h
        .call(
            "PUT",
            "/api/v1/importlist/bulk",
            json!({"lists":[target(&a),target(&b)],"enabled":false,"monitor":"first_season",
                "season_folder":false,"interval_minutes":720,"tags":{"mode":"add","ids":[9,7,7]}}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    for (item, before) in items.iter().zip([&a, &b]) {
        assert_eq!(item["id"], before["id"], "request order is preserved");
        assert_eq!(item["enabled"], false);
        assert_eq!(item["monitor"], "first_season");
        assert_eq!(item["season_folder"], false);
        assert_eq!(item["interval_minutes"], 720);
        assert_eq!(
            item["tag_ids"],
            json!([7, 9]),
            "added tags are sorted and unique"
        );
        assert_eq!(item["revision"], before["revision"].as_i64().unwrap() + 1);
        // Untouched per-list values are kept.
        assert_eq!(item["name"], before["name"]);
        assert_eq!(item["settings"], before["settings"]);
        assert_eq!(item["quality_profile_id"], before["quality_profile_id"]);
    }
    // Remove one tag from both, then replace.
    let (a, b) = (
        list(&h, a["id"].as_str().unwrap()).await,
        list(&h, b["id"].as_str().unwrap()).await,
    );
    let (status, body) = h
        .call(
            "PUT",
            "/api/v1/importlist/bulk",
            json!({"lists":[target(&a),target(&b)],"tags":{"mode":"remove","ids":[7]}}),
        )
        .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["items"][1]["tag_ids"], json!([9]));
}

#[tokio::test]
async fn a_stale_revision_or_an_invalid_change_applies_nothing() {
    let h = Harness::new().await;
    let a = custom(&h, "A", "tv").await;
    let b = custom(&h, "B", "tv").await;
    let movie = custom(&h, "M", "movies").await;
    let mut stale = target(&b);
    stale["revision"] = json!(b["revision"].as_i64().unwrap() + 5);
    let (status, body) = h
        .call(
            "PUT",
            "/api/v1/importlist/bulk",
            json!({"lists":[target(&a), stale],"enabled":false}),
        )
        .await;
    assert_eq!(status, 409, "{body}");
    // The first list was updated inside the transaction and must have been rolled back.
    assert_eq!(list(&h, a["id"].as_str().unwrap()).await["enabled"], true);
    assert_eq!(
        list(&h, a["id"].as_str().unwrap()).await["revision"],
        a["revision"]
    );

    // Movie availability is invalid for the TV list, so the movie list is not changed either.
    let (status, body) = h
        .call(
            "PUT",
            "/api/v1/importlist/bulk",
            json!({"lists":[target(&movie), target(&a)],"minimum_availability":"released"}),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(
        list(&h, movie["id"].as_str().unwrap()).await["revision"],
        movie["revision"]
    );

    // Bulk edits share the provider minimum with single edits (radarr_custom: 720 minutes).
    let (status, body) = h
        .call(
            "PUT",
            "/api/v1/importlist/bulk",
            json!({"lists":[target(&movie)],"interval_minutes":60}),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    // A profile from the other domain is rejected by the same reference checks.
    let (status, body) = h
        .call(
            "PUT",
            "/api/v1/importlist/bulk",
            json!({"lists":[target(&a)],"quality_profile_id":h.movie_profile}),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(
        list(&h, a["id"].as_str().unwrap()).await["revision"],
        a["revision"]
    );
}

#[tokio::test]
async fn bulk_requests_are_bounded_and_explicit() {
    let h = Harness::new().await;
    let a = custom(&h, "A", "tv").await;
    for (body, code) in [
        (json!({"lists":[],"enabled":false}), 400),
        (
            json!({"lists":[target(&a),target(&a)],"enabled":false}),
            400,
        ),
        (json!({"lists":[target(&a)]}), 400),
        (json!({"lists":[target(&a)],"name":"renamed"}), 400),
        (
            json!({"lists":[target(&a)],"tags":{"mode":"merge","ids":[1]}}),
            400,
        ),
        (
            json!({"lists":[target(&a)],"tags":{"mode":"add","ids":[0]}}),
            400,
        ),
        (
            json!({"lists":[{"id":"00000000-0000-4000-8000-000000000000","revision":1}],"enabled":false}),
            404,
        ),
    ] {
        let (status, response) = h.call("PUT", "/api/v1/importlist/bulk", body.clone()).await;
        assert_eq!(status, code, "{body} -> {response}");
    }
    assert_eq!(
        list(&h, a["id"].as_str().unwrap()).await["revision"],
        a["revision"]
    );
}

#[tokio::test]
async fn bulk_delete_removes_every_list_or_none() {
    let h = Harness::new().await;
    let a = custom(&h, "A", "tv").await;
    let b = custom(&h, "B", "movies").await;
    let mut stale = target(&b);
    stale["revision"] = json!(b["revision"].as_i64().unwrap() + 1);
    let (status, body) = h
        .call(
            "DELETE",
            "/api/v1/importlist/bulk",
            json!({"lists":[target(&a), stale]}),
        )
        .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(h.count("SELECT count(*) FROM import_lists").await, 2);
    let (status, body) = h
        .call(
            "DELETE",
            "/api/v1/importlist/bulk",
            json!({"lists":[target(&a), target(&b)]}),
        )
        .await;
    assert_eq!(status, 204, "{body}");
    assert_eq!(h.count("SELECT count(*) FROM import_lists").await, 0);
    let (status, _) = h
        .call(
            "DELETE",
            "/api/v1/importlist/bulk",
            json!({"lists":[target(&a)]}),
        )
        .await;
    assert_eq!(status, 404);
}
