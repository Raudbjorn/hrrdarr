use hrrdarr::{
    api::MediaDomain,
    db::{self, Database, Error},
    root_folders, v3,
};
use serde_json::Value;
use std::{sync::Arc, time::Duration};

async fn status(client: &reqwest::Client, url: String) -> Result<Value, Error> {
    let response = client.get(url).send().await?;
    assert_eq!(response.status(), 200);
    Ok(serde_json::from_slice(&response.bytes().await?)?)
}

pub(super) async fn check(db: Arc<Database>) -> Result<(), Error> {
    let app = root_folders::router(db.clone())
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(15))
        .build()?;
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(socket, app).with_graceful_shutdown(async {
        let _ = stopped.await;
    });
    // Release the server's database handle before the lifecycle fixture reopens the worker.
    let requests = async move {
        let native = status(&client, format!("{base}/api/v1/system/status")).await?;
        assert_eq!(native["database"], "remote");
        assert_eq!(native["database_type"], "libSql");
        assert!(
            native["database_version"]
                .as_str()
                .is_some_and(|v| !v.is_empty())
        );
        assert_eq!(native["migration_version"], db::latest_schema_version());
        for (mount, name) in [("sonarr", "Sonarr"), ("radarr", "Radarr")] {
            let wire = status(&client, format!("{base}/{mount}/api/v3/system/status")).await?;
            assert_eq!(wire["appName"], name);
            // Both pinned V3 schemas allow only sqLite and postgreSQL.
            assert_eq!(wire["databaseType"], "sqLite");
            assert_eq!(wire["databaseVersion"], native["database_version"]);
            assert_eq!(wire["migrationVersion"], native["migration_version"]);
        }
        let _ = stop.send(());
        Ok::<(), Error>(())
    };
    tokio::try_join!(async { server.await.map_err(Error::from) }, requests)?;
    Ok(())
}
