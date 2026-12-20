//! Exercise the installed authority and identity middleware on a private listener.
//! HostConfig's explicit inputs stand in for the captured process environment.
use super::operator::*;
use hrrdarr::{
    db::{Database, Error},
    host::HostConfig,
};
use reqwest::{Client, RequestBuilder, header::HeaderMap};
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc};

const HOST: &str = "/api/v1/config/host";
const PREFERENCES: &str = "/api/v1/config/host/preferences";
const PREFIX: &str = "/media/tools";

async fn fixture() -> Result<(Temp, Arc<Database>), Error> {
    let tmp = Temp(std::env::temp_dir().join(format!("host-prefs-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&tmp.0)?;
    let db = Database::open_local(tmp.0.join("host.db")).await?;
    Ok((tmp, Arc::new(db)))
}

async fn serve(
    db: &Arc<Database>,
    hosts: Option<&str>,
    trust: Option<&str>,
) -> Result<(Server, String), Error> {
    let mut config =
        HostConfig::from_values_with_trusted_networks(Some("127.0.0.1:0"), hosts, trust)?;
    config.load_preferences(db).await?;
    let listener = tokio::net::TcpListener::bind(config.bind_address()).await?;
    let bound = listener.local_addr()?;
    let app = config
        .for_installed_ui()
        .apply_with_identity(axum::Router::new(), bound, db.clone())
        .await?;
    let server = Server(tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    }));
    Ok((server, format!("http://{bound}")))
}

fn put(client: &Client, url: &str, body: &Value) -> RequestBuilder {
    client
        .put(url)
        .header("content-type", "application/json")
        .body(body.to_string())
}

async fn json_reply(req: RequestBuilder, expected: u16) -> Result<Value, Error> {
    let reply = req.send().await?;
    assert_eq!(reply.status(), expected);
    assert_eq!(reply.headers()["cache-control"], "no-store");
    Ok(serde_json::from_slice(&reply.bytes().await?)?)
}

#[tokio::test]
async fn complete_host_writes_require_an_operator_and_compare_the_whole_revision()
-> Result<(), Error> {
    let (tmp, db) = fixture().await?;
    let (_server, base) = serve(&db, None, Some("")).await?;
    let op = operator(&base, &tmp.0.join("host.db")).await?;
    let native = keyed(&op, &base, "native").await?;
    let url = format!("{base}{PREFERENCES}");
    let initial = json_reply(op.get(&url), 200).await?;
    assert_eq!(initial["revision"], 1);
    assert_eq!(initial["restart_required"], false);
    assert_eq!(initial["sources"]["trusted_networks"], "environment");
    let mut write = json!({"revision": 1, "stored": initial["stored"]});
    write["stored"]["log_level"] = json!("warn");
    assert_eq!(
        http(HeaderMap::new())?.get(&url).send().await?.status(),
        401
    );
    assert_eq!(native.get(&url).send().await?.status(), 403);
    assert_eq!(put(&native, &url, &write).send().await?.status(), 403);
    let truncated = op
        .put(&url)
        .header("content-type", "application/json")
        .body(r#"{"revision":1,"stored":{"#);
    assert_eq!(
        json_reply(truncated, 400).await?["error"]["code"],
        "invalid_host_preferences"
    );
    assert_eq!(op.get(format!("{url}?extra=1")).send().await?.status(), 400);
    assert_eq!(
        put(&op, &format!("{url}?extra=1"), &write)
            .send()
            .await?
            .status(),
        400
    );
    for invalid in [
        json!({"revision":1, "stored":{"log_level":"warn"}}),
        json!({"stored":write["stored"]}),
        json!({"revision":0, "stored":write["stored"]}),
        json!({"revision":1, "stored":write["stored"], "active":{}}),
    ] {
        assert_eq!(put(&op, &url, &invalid).send().await?.status(), 400);
    }
    for (field, value) in [
        ("bind", "0.0.0.0:8800"),
        ("bind", "127.0.0.1:0"),
        ("allowed_hosts", "*.invalid"),
        ("trusted_networks", "127.0.0.1/33"),
        ("url_base", "/app/../other"),
        ("url_base", "/app/"),
        ("proxy", "http://127.0.0.1:8000"),
        ("tls", "direct"),
        ("log_level", "trace"),
        ("update_channel", "nightly"),
        ("unknown", "not a setting"),
    ] {
        let mut invalid = write.clone();
        invalid["stored"][field] = json!(value);
        assert_eq!(
            put(&op, &url, &invalid).send().await?.status(),
            400,
            "{field}"
        );
    }
    // An explicitly empty environment override disables proxy trust even if
    // a stored network would have made this TLS policy valid on its own.
    let mut invalid = write.clone();
    invalid["stored"]["tls"] = json!("proxy");
    invalid["stored"]["allowed_hosts"] = json!("media.example");
    invalid["stored"]["trusted_networks"] = json!("127.0.0.1/32");
    assert_eq!(put(&op, &url, &invalid).send().await?.status(), 400);
    assert_eq!(get(&op, &url).await, initial);

    let mut other = write.clone();
    other["stored"]["log_level"] = json!("error");
    other["stored"]["update_channel"] = json!("preview");
    let (left, right) = tokio::join!(put(&op, &url, &write).send(), put(&op, &url, &other).send());
    let (left, right) = (left?, right?);
    let (winning, accepted, conflict) = if left.status() == 200 {
        (&write, left, right)
    } else {
        (&other, right, left)
    };
    assert_eq!(accepted.status(), 200);
    assert_eq!(conflict.status(), 409);
    let saved: Value = serde_json::from_slice(&accepted.bytes().await?)?;
    assert_eq!(saved["revision"], 2);
    assert_eq!(saved["stored"], winning["stored"]);
    assert_eq!(saved["active"], initial["active"]);
    assert_eq!(saved["restart_required"], true);
    assert_eq!(get(&op, &url).await, saved);

    // Valid JSON with a partial stored contract must fail closed both on
    // readback and during startup. The active listener remains unchanged.
    db.connect()
        .await?
        .execute("UPDATE host_preferences SET settings='{}' WHERE id=1", ())
        .await?;
    let invalid = json_reply(op.get(&url), 503).await?;
    assert_eq!(invalid["error"]["code"], "host_preferences_unavailable");
    assert!(serve(&db, None, None).await.is_err());
    assert_eq!(
        get(&op, &format!("{base}{HOST}")).await["configured_bind"],
        "127.0.0.1:0"
    );
    Ok(())
}

#[tokio::test]
async fn restarting_applies_the_saved_prefix_without_merging_application_key_scopes()
-> Result<(), Error> {
    let (tmp, db) = fixture().await?;
    let (server, base) = serve(&db, Some("127.0.0.1"), None).await?;
    let op = operator(&base, &tmp.0.join("host.db")).await?;
    let native = keyed(&op, &base, "native").await?;
    let tv = keyed(&op, &base, "sonarr").await?;
    let movies = keyed(&op, &base, "radarr").await?;
    let url = format!("{base}{PREFERENCES}");
    let first = get(&op, &url).await;
    let mut write = json!({"revision":1,"stored":first["stored"]});
    write["stored"]["bind"] = json!("127.0.0.1:8800");
    write["stored"]["allowed_hosts"] = json!("127.0.0.1,media.example");
    let shadowed = json_reply(put(&op, &url, &write), 200).await?;
    assert_eq!(shadowed["restart_required"], false);
    assert_eq!(shadowed["stored"], write["stored"]);
    assert_eq!(shadowed["effective"], first["active"]);
    assert_eq!(shadowed["sources"]["allowed_hosts"], "environment");
    write["revision"] = shadowed["revision"].clone();
    write["stored"]["url_base"] = json!(PREFIX);
    let pending = json_reply(put(&op, &url, &write), 200).await?;
    assert_eq!(pending["active"]["url_base"], "");
    assert_eq!(pending["effective"]["url_base"], PREFIX);
    assert_eq!(pending["sources"]["url_base"], "stored");
    assert_eq!(pending["restart_required"], true);
    assert_eq!(get(&op, &url).await, pending);
    assert_eq!(
        native
            .get(format!("{base}{PREFIX}{HOST}"))
            .send()
            .await?
            .status(),
        404
    );
    drop(server);

    // Rebuild the listener from the same database, dropping only the host override.
    let (_server, base) = serve(&db, None, None).await?;
    let root = format!("{base}{PREFIX}");
    let host = json_reply(native.get(format!("{root}{HOST}")), 200).await?;
    assert_eq!(host["configured_bind"], "127.0.0.1:0");
    assert_eq!(host["bind_source"], "environment");
    assert_eq!(host["allowed_hosts_source"], "stored");
    assert_eq!(host["allowed_hosts"], json!(["127.0.0.1", "media.example"]));
    for wrong in ["", "/media/toolset", "/media/tools/media/tools"] {
        assert_eq!(
            native
                .get(format!("{base}{wrong}{HOST}"))
                .send()
                .await?
                .status(),
            404
        );
    }
    assert_eq!(
        native
            .get(format!("{root}{PREFERENCES}"))
            .send()
            .await?
            .status(),
        403
    );
    for (app, name, own, other) in [
        ("sonarr", "Sonarr", &tv, &movies),
        ("radarr", "Radarr", &movies, &tv),
    ] {
        let status = format!("{root}/{app}/api/v3/system/status");
        let report = json_reply(own.get(&status), 200).await?;
        assert_eq!(report["appName"], name);
        // Clients need the externally mounted path to form further V3 requests.
        assert_eq!(report["urlBase"], format!("{PREFIX}/{app}"));
        let schema =
            json_reply(own.get(format!("{root}/{app}/api/v3/indexer/schema")), 200).await?;
        let provider = &schema[0];
        assert_eq!(
            provider["infoLink"],
            format!(
                "https://wiki.servarr.com/{app}/supported#{}",
                provider["implementation"]
                    .as_str()
                    .unwrap()
                    .to_ascii_lowercase()
            )
        );
        assert_eq!(other.get(&status).send().await?.status(), 401);
        assert_eq!(native.get(&status).send().await?.status(), 401);
        assert_eq!(own.get(format!("{root}{HOST}")).send().await?.status(), 401);
    }
    Ok(())
}

#[tokio::test]
async fn proxy_tls_checks_the_transport_peer_and_effective_https_authority() -> Result<(), Error> {
    let (tmp, db) = fixture().await?;
    let (server, base) = serve(&db, None, None).await?;
    let op = operator(&base, &tmp.0.join("host.db")).await?;
    let native = keyed(&op, &base, "native").await?;
    let url = format!("{base}{PREFERENCES}");
    let first = get(&op, &url).await;
    let mut write = json!({"revision":1,"stored":first["stored"]});
    write["stored"]["tls"] = json!("proxy");
    write["stored"]["trusted_networks"] = json!("127.0.0.1/32");
    // Implicit installed defaults cannot substitute for an explicit HTTPS host.
    assert_eq!(put(&op, &url, &write).send().await?.status(), 400);
    write["stored"]["allowed_hosts"] = json!("media.example");
    let saved = json_reply(put(&op, &url, &write), 200).await?;
    assert_eq!(saved["active"]["tls"], "off");
    assert_eq!(saved["effective"]["tls"], "proxy");
    drop(server);

    let forwarded = |root: &str, scheme: &str, host: &str| {
        native
            .get(format!("{root}{HOST}"))
            .header("x-forwarded-for", "192.0.2.8")
            .header("x-forwarded-host", host)
            .header("x-forwarded-proto", scheme)
    };
    let (server, base) = serve(&db, None, None).await?;
    assert_eq!(
        native.get(format!("{base}{HOST}")).send().await?.status(),
        403
    );
    assert_eq!(
        forwarded(&base, "http", "media.example")
            .send()
            .await?
            .status(),
        403
    );
    assert_eq!(
        forwarded(&base, "https", "other.example")
            .send()
            .await?
            .status(),
        403
    );
    let host = json_reply(forwarded(&base, "https", "media.example"), 200).await?;
    assert_eq!(host["forwarding_enabled"], true);
    drop(server);

    let (_server, base) = serve(&db, None, Some("192.0.2.0/24")).await?;
    let refused = forwarded(&base, "https", "media.example").send().await?;
    assert_eq!(refused.status(), 403);
    let error: Value = serde_json::from_slice(&refused.bytes().await?)?;
    assert_eq!(error["error"]["code"], "https_required");
    Ok(())
}
