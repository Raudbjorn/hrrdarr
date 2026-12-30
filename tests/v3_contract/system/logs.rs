use super::*;

#[tokio::test]
async fn scoped_logs_sort_before_pagination_and_keep_stable_ties() -> Result<(), Error> {
    let root = Sandbox(std::env::temp_dir().join(format!("v3-logs-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&root.0)?;
    let db = Arc::new(Database::open_local(root.0.join("instance.db")).await?);
    // IDs deliberately disagree with the clock and each domain has two equal timestamps.
    db.connect()
        .await?
        .execute_batch(
            "INSERT INTO system_events(id,recorded_at,scope,source,state,level) VALUES
         (10,90,'system','startup','starting','info'),
         (20,30,'tv','search','retry_wait','warn'),
         (30,30,'movies','list','retry_wait','warn'),
         (40,30,'tv','search','failed','error'),
         (50,30,'movies','list','failed','error');
         INSERT INTO system_versions(version,recorded_at) VALUES('1.2.3',90);",
        )
        .await?;
    let (origin, _server) = commands::installed(db).await?;
    let clients = commands::clients(&root.0, &origin).await?;
    for (index, mount, first, last) in [(0, "sonarr", 20, 40), (1, "radarr", 30, 50)] {
        let client = &clients[index];
        let url = format!("{origin}/{mount}/api/v3/log");
        assert_eq!(clients[1 - index].get(&url).send().await?.status(), 401);
        let default = response(client, &url, 200).await;
        assert_eq!(default["sortKey"], "time");
        assert_eq!(default["sortDirection"], "descending");
        assert_eq!(default["records"][0]["time"], "1970-01-01T00:01:30Z");
        for (level, expected) in [
            ("info", &["info", "error", "warn"][..]),
            ("Warn", &["error", "warn"][..]),
            ("error", &["error"][..]),
        ] {
            for (i, severity) in expected.iter().enumerate() {
                let path = format!("{url}?level={level}&pageSize=1&page={}", i + 1);
                let data = response(client, &path, 200).await;
                assert_eq!(data["totalRecords"], expected.len(), "{path}");
                assert_eq!(data["records"][0]["level"], *severity, "{path}");
            }
        }
        for (key, direction, expected) in [
            ("time", "descending", [10, last, first]),
            ("time", "ascending", [first, last, 10]),
            ("id", "descending", [last, first, 10]),
            ("id", "ascending", [10, first, last]),
        ] {
            for (i, id) in expected.into_iter().enumerate() {
                let page = i + 1;
                let path =
                    format!("{url}?page={page}&pageSize=1&sortKey={key}&sortDirection={direction}");
                let data = response(client, &path, 200).await;
                assert_eq!(data["totalRecords"], 3);
                assert_eq!(data["records"].as_array().unwrap().len(), 1);
                assert_eq!(data["records"][0]["id"], id, "{path}");
            }
        }
        for query in [
            "sortKey=unknown",
            "sortDirection=sideways",
            "pageSize=0",
            "level=fatal",
            "level=debug",
            "level=trace",
        ] {
            response(client, &format!("{url}?{query}"), 400).await;
        }
        // The reference ignores parameters it does not declare, and clients depend on that.
        // It widens nothing: the answer stays within this application.
        assert_eq!(
            response(client, &format!("{url}?scope=system"), 200).await,
            response(client, &url, 200).await
        );
        for (suffix, name) in [("", "application.txt"), ("/update", "update.txt")] {
            let base = format!("{url}/file{suffix}");
            let list = response(client, &base, 200).await;
            assert_eq!(list[0]["filename"], name);
            assert_eq!(
                format!("{origin}{}", list[0]["contentsUrl"].as_str().unwrap()),
                format!("{base}/{name}")
            );
            let log = client.get(format!("{base}/{name}")).send().await?;
            assert_eq!(log.status(), 200);
            assert!(
                !log.text()
                    .await?
                    .contains(if index == 0 { " movies " } else { " tv " })
            );
            response(client, &format!("{base}/unknown.txt"), 404).await;
        }
    }
    Ok(())
}
