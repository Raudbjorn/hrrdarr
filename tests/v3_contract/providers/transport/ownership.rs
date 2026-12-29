//! Editing a TV scope bumps the shared revision. Movie schedules and failure
//! handling must stay live, even when an earlier bulk target is safe to edit.
use super::*;

struct Selection {
    tv: String,
    shared: Value,
    ids: Value,
    movies: String,
    sibling: Value,
}

impl Selection {
    async fn seed(http: &reqwest::Client, origin: &str, family: &str, fields: Value) -> Self {
        let tv = format!("{origin}/sonarr/api/v3/{family}");
        let movies = format!("{origin}/radarr/api/v3/{family}");
        let shared = response(http, &tv, 200).await[0].clone();
        let sibling = response(http, &movies, 200).await;
        assert_eq!(shared["tags"], json!([11]));
        assert_eq!(sibling[0]["tags"], json!([12]));
        // A disabled, single-application provider can be edited or deleted freely.
        let enable = if family == "indexer" {
            "enableRss"
        } else {
            "enable"
        };
        let single = write(
            http.post(&tv),
            json!({"name":format!("TV {family}"),"implementation":shared["implementation"],
                   (enable):false,"priority":4,"tags":[11],"fields":fields}),
            201,
        )
        .await;
        assert_eq!(single["tags"], json!([11]));
        let ids = json!([single["id"], shared["id"]]);
        Self {
            tv,
            shared,
            ids,
            movies,
            sibling,
        }
    }

    async fn check(&self, http: &reqwest::Client, blocked: bool) -> Result<(), Error> {
        let detail = format!("{}/{}", self.tv, self.shared["id"]);
        let bulk = format!("{}/bulk", self.tv);
        let before = response(http, &self.tv, 200).await;
        let mut edit = self.shared.clone();
        edit["tags"] = json!([]);
        // Forcing an edit may skip a probe, never the ownership check.
        write(
            http.put(format!("{detail}?forceSave=true")),
            edit,
            if blocked { 409 } else { 202 },
        )
        .await;
        write(
            http.put(&bulk),
            json!({"ids":self.ids,"tags":[],"applyTags":"replace"}),
            if blocked { 409 } else { 202 },
        )
        .await;
        if blocked {
            assert_eq!(http.delete(&detail).send().await?.status(), 409);
        }
        write(
            http.delete(&bulk),
            json!({"ids":self.ids}),
            if blocked { 409 } else { 200 },
        )
        .await;
        assert_eq!(
            response(http, &self.tv, 200).await,
            if blocked { before } else { json!([]) }
        );
        assert_eq!(response(http, &self.movies, 200).await, self.sibling);
        Ok(())
    }
}

#[tokio::test]
async fn sibling_failure_policies_pin_shared_transports_and_schedules_do_not() -> Result<(), Error>
{
    let dir = Sandbox(std::env::temp_dir().join(format!("v3-ownership-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&dir.0)?;
    let db = Arc::new(Database::open_local(dir.0.join("db")).await?);
    let (_server, origin, _refresh) = serve_transports(&db, credential_key()).await?;
    let http = client()?;
    let port = reqwest::Url::parse(&origin)?.port().unwrap();
    seed_shared(&db, &http, &origin, port).await?;
    let c = db.connect().await?;
    // Remove the TV binding so it cannot independently block client deletion.
    assert_eq!(
        c.execute(
            "UPDATE provider_scopes SET download_client_id=NULL
        WHERE media_type='tv' AND download_client_id IS NOT NULL",
            ()
        )
        .await?,
        1
    );
    let indexers = Selection::seed(
        &http,
        &origin,
        "indexer",
        json!([
            {"name":"baseUrl","value":format!("{origin}/owned-indexer")},
            {"name":"categories","value":[5000]},{"name":"apiKey","value":"private-key"}
        ]),
    )
    .await;
    let clients = Selection::seed(&http, &origin, "downloadclient", json!([
        {"name":"host","value":"127.0.0.1"},{"name":"port","value":port},
        {"name":"useSsl","value":false},{"name":"tvCategory","value":"tv-only"},
        {"name":"username","value":"private-user"},{"name":"password","value":"private-password"}
    ])).await;
    let native = format!("{origin}/api/v1/providers");
    let before = response(&http, &native, 200).await;
    for (blocklist, retry) in [(1_i64, 0_i64), (0, 1)] {
        assert_eq!(
            c.execute(
                "INSERT INTO download_failure_policies(provider_id,media_type,provider_revision,
                 revision,blocklist,retry)
             SELECT p.id,'movies',p.revision,1,?,? FROM providers p
             JOIN provider_scopes s ON s.download_client_id=p.id WHERE s.media_type='movies'",
                [blocklist, retry],
            )
            .await?,
            1
        );
        clients.check(&http, true).await?;
        assert_eq!(response(&http, &native, 200).await, before);
        assert_eq!(
            c.execute(
                "DELETE FROM download_failure_policies WHERE media_type='movies'
            AND revision=1 AND blocklist=? AND retry=?",
                [blocklist, retry]
            )
            .await?,
            1
        );
    }

    for selection in [&indexers, &clients] {
        // This conflict occurs after the single-provider update, exercising rollback
        // separately from rejecting an entire selection during the initial checks.
        write(
            http.put(format!("{}/bulk", selection.tv)),
            json!({"ids":selection.ids,"priority":9}),
            409,
        )
        .await;
        assert_eq!(response(&http, &native, 200).await, before);
    }
    // Reasoning: a sibling schedule used to refuse these too. Since #332 every RSS indexer has one, and
    // the worker renews a schedule that an edit switched off, so it must not lock a shared provider.
    assert_eq!(
        c.execute(
            "INSERT INTO rss_schedules(id,media_type,indexer_id,indexer_revision,client_id,
             client_revision,interval_seconds,enabled,next_run_at,created_at)
         SELECT ?,'movies',i.id,i.revision,d.id,d.revision,300,1,900,100
         FROM provider_scopes s JOIN providers i ON i.id=s.provider_id
             JOIN providers d ON d.id=s.download_client_id WHERE s.media_type='movies'",
            [uuid::Uuid::new_v4().to_string()],
        )
        .await?,
        1
    );
    // Replay the same edits and deletes once all blockers have been removed.
    indexers.check(&http, false).await?;
    clients.check(&http, false).await?;
    // It keeps its time and carries the mark that the worker renews, not the one of a pause.
    let mut rows = c
        .query(
            "SELECT media_type,enabled,error_code,next_run_at FROM rss_schedules",
            (),
        )
        .await?;
    let row = rows.next().await?.unwrap();
    assert_eq!(row.get::<String>(0)?, "movies");
    assert_eq!(row.get::<i64>(1)?, 0);
    assert_eq!(row.get::<String>(2)?, "provider_changed");
    assert_eq!(row.get::<i64>(3)?, 900);
    assert!(rows.next().await?.is_none());
    Ok(())
}
