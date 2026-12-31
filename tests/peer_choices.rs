mod import_lists_support;
use import_lists_support::Harness;
use serde_json::json;

#[tokio::test]
async fn peer_choices_use_saved_key_and_fail_closed() {
    let h = Harness::new().await;
    let route = "/api/v1/importlist/peer-choices";
    for (provider, media) in [("sonarr", "tv"), ("radarr", "movies")] {
        h.feed.clear();
        h.feed
            .json("/peer/api/v3/qualityprofile", json!([{"id":7,"name":"HD"}]));
        h.feed
            .json("/peer/api/v3/tag", json!([{"id":9,"label":"kids"}]));
        h.feed
            .json("/peer/api/v3/rootfolder", json!([{"path":"/Kids TV"}]));
        let mut draft = h.input(
            provider,
            provider,
            media,
            json!({"url":format!("{}/peer",h.feed_base),"tag_ids":"11 12"}),
        );
        draft["secrets"] = json!({"api_key":"peer-secret"});
        let id = h.create(draft.clone()).await;
        draft["secrets"] = json!({});
        let mut input = json!({"draft":draft,"existing_id":id});
        let (status, result) = h.call("POST", route, input.clone()).await;
        assert_eq!(status, 200, "{result}");
        assert_eq!(
            result,
            json!({
                "quality_profile_ids":[{"name":"HD","value":7}],
                "tag_ids":[{"name":"kids","value":9}],
                "root_folder_filter":[{"name":"/Kids TV","value":"/Kids TV"}]
            })
        );
        let requests = h.feed.requests();
        assert_eq!(requests.len(), 3);
        assert!(
            requests
                .iter()
                .all(|r| r.header("x-api-key") == Some("peer-secret"))
        );
        h.feed
            .set("/peer/api/v3/tag", 503, "text/plain", "peer-secret");
        let (status, error) = h.call("POST", route, input.clone()).await;
        assert_eq!(status, 502);
        assert!(!error.to_string().contains("peer-secret"));
        assert!(error.to_string().contains("peer_choices_failed"));
        for bad in [
            json!([{"id":9,"label":"peer-secret"}]),
            json!(vec![json!({"id":9,"label":"kids"}); 1001]),
        ] {
            h.feed.json("/peer/api/v3/tag", bad);
            let (status, error) = h.call("POST", route, input.clone()).await;
            assert_eq!(status, 502);
            assert!(!error.to_string().contains("peer-secret"));
        }
        input["draft"]["settings"]["url"] = json!(h.feed_base);
        h.feed.clear();
        assert_eq!(h.call("POST", route, input).await.0, 400);
        assert!(h.feed.requests().is_empty());
    }
}
