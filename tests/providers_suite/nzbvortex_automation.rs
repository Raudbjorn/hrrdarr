include!("../support/usenet_flow.rs");
#[tokio::test]
async fn vortex_imports_both_domains_and_preserves_receipts_on_restart() {
    usenet_flow(UsenetFixture::Vortex).await;
}
#[tokio::test]
async fn vortex_reconciles_lost_upload_without_resubmission() {
    lost_usenet_response(UsenetFixture::Vortex).await;
}

#[tokio::test]
async fn password_request_blocklists_the_original_and_searches_once() {
    let app = usenet_app("password", UsenetFixture::Vortex).await;
    app.state.fail_original.store(true, Ordering::SeqCst);
    let (status, command) = enqueue(&app.base, target(&app.indexer, &app.sab, "tv")).await;
    assert_eq!(status, 202, "{command}");
    let driver = commands::start_driven_with_metadata(
        app.db.clone(),
        app.client.clone(),
        app.metadata.clone(),
    )
    .await
    .unwrap();
    for _ in 0..40 {
        driver.step().await.unwrap();
        if count(
            &app.db,
            "SELECT count(*) FROM rss_candidates WHERE status='observed'",
        )
        .await
            == 1
        {
            break;
        }
    }
    let refresh = json!({"name":"refresh_downloads","target":{"provider_id":app.sab["id"],"media_type":"tv"},"provider_revision":app.sab["revision"],"priority":"high"});
    for _ in 0..2 {
        let (status, result) =
            request(&app.base, "POST", "/api/v1/commands", refresh.clone()).await;
        assert_eq!(status, 202, "{result}");
        for _ in 0..40 {
            if !driver.step().await.unwrap() && app.state.adds.lock().unwrap().len() == 2 {
                break;
            }
        }
    }
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM download_failures WHERE manual=0 AND blocklisted=1 AND replacement='admitted'").await,
        1
    );
    assert_eq!(
        count(&app.db, "SELECT count(*) FROM search_commands").await,
        1
    );
    let jobs = app.state.history.lock().unwrap();
    assert_eq!(jobs.len(), 2);
    assert!(jobs[1]["uiTitle"].as_str().unwrap().contains(".ALT"));
}
