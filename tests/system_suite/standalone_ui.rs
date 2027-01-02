//! Exercise the packaged binary from a separate working directory, never a running service.
use reqwest::{
    Client, StatusCode,
    header::{CACHE_CONTROL, CONTENT_TYPE, HOST, ORIGIN},
};
use std::{
    fs,
    path::PathBuf,
    process::{Child, Command},
    time::Duration,
};

struct Installation(PathBuf);
impl Drop for Installation {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Installation {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hrrdarr-install-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("data")).unwrap();
        fs::copy(env!("CARGO_BIN_EXE_hrrdarr"), root.join("hrrdarr")).unwrap();
        Self(root)
    }
    fn start(&self, hosts: Option<&str>, trust_proxy: bool, oidc_secret: Option<&str>) -> Server {
        self.start_under("127.0.0.1:0", hosts, trust_proxy, oidc_secret, None)
    }
    fn start_under(
        &self,
        bind: &str,
        hosts: Option<&str>,
        trust_proxy: bool,
        oidc_secret: Option<&str>,
        url_base: Option<&str>,
    ) -> Server {
        let mut cmd = Command::new(self.0.join("hrrdarr"));
        let log = fs::File::create(self.0.join("startup.log")).unwrap();
        cmd.env_clear()
            .env("SQLITE_TMPDIR", self.0.join("data"))
            .env("HRRDARR_BIND", bind)
            .env("HRRDARR_DATABASE_PATH", self.0.join("data/library.db"))
            .current_dir(self.0.join("data"))
            .stdout(log.try_clone().unwrap())
            .stderr(log);
        if let Some(hosts) = hosts {
            cmd.env("HRRDARR_ALLOWED_HOSTS", hosts);
        }
        if trust_proxy {
            cmd.env("HRRDARR_TRUSTED_NETWORKS", "127.0.0.1/32");
        }
        if let Some(base) = url_base {
            cmd.env("HRRDARR_URL_BASE", base);
        }
        if let Some(secret) = oidc_secret {
            cmd.env("HRRDARR_OIDC_ISSUER", "https://issuer.test")
                .env("HRRDARR_OIDC_ORIGIN", "https://library.test")
                .env("HRRDARR_OIDC_CLIENT_ID", "test-client")
                .env("HRRDARR_OIDC_CLIENT_SECRET", secret)
                .env("HRRDARR_OIDC_SUBJECT", "test-operator");
        }
        Server(cmd.spawn().unwrap())
    }
    fn log(&self) -> String {
        fs::read_to_string(self.0.join("startup.log")).unwrap()
    }
    async fn ready(
        &self,
        client: &Client,
        hosts: Option<&str>,
        trust_proxy: bool,
    ) -> (Server, String) {
        self.wait_for_listener(client, self.start(hosts, trust_proxy, None))
            .await
    }
    async fn wait_for_listener(&self, client: &Client, mut server: Server) -> (Server, String) {
        let origin = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                assert!(server.0.try_wait().unwrap().is_none(), "{}", self.log());
                if let Some(url) = self
                    .log()
                    .lines()
                    .find_map(|s| s.strip_prefix("hrrdarr listening on http://"))
                {
                    let port = url.parse::<std::net::SocketAddr>().unwrap().port();
                    let origin = format!("http://127.0.0.1:{port}");
                    if client
                        .get(format!("{origin}/api/v1/config/host"))
                        .send()
                        .await
                        .is_ok()
                    {
                        return origin;
                    }
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("installed server did not respond");
        (server, origin)
    }
    async fn invalid(&self) {
        let mut server = self.start(None, false, None);
        tokio::time::timeout(Duration::from_secs(30), async {
            while server.0.try_wait().unwrap().is_none() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("incomplete web bundle was served");
        assert!(!server.0.wait().unwrap().success());
        let log = self.log();
        assert!(
            log.contains("web_ui") && !log.contains("listening on"),
            "{log}"
        );
    }
}

#[tokio::test]
async fn installed_ui_respects_host_policy_and_never_falls_back() {
    let install = Installation::new();
    let web = install.0.join("web");
    let assets = web.join("assets");
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    {
        let (_server, origin) = install.ready(&client, None, false).await;
        assert_eq!(client.get(&origin).send().await.unwrap().status(), 404);
        assert!(install.log().contains("api_only"));
    }
    fs::create_dir_all(&assets).unwrap();
    let html = r#"<!doctype html><link rel="stylesheet" href="/assets/index-abCD1234.css"><div id="app"></div><script type="module" src="/assets/index-12_4abcD.js"></script>"#;
    fs::write(web.join("index.html"), html).unwrap();
    fs::write(assets.join("index-12_4abcD.js"), "export {};").unwrap();
    install.invalid().await;
    // Small replies are not worth compressing, so the stylesheet is large enough to be.
    fs::write(assets.join("index-abCD1234.css"), "body{}".repeat(1000)).unwrap();
    #[cfg(unix)]
    {
        let link = assets.join("alias");
        std::os::unix::fs::symlink(install.0.join("data"), &link).unwrap();
        install.invalid().await;
        fs::remove_file(link).unwrap();
        fs::rename(&web, install.0.join("bundle")).unwrap();
        std::os::unix::fs::symlink(install.0.join("bundle"), &web).unwrap();
        install.invalid().await;
        fs::remove_file(&web).unwrap();
        fs::rename(install.0.join("bundle"), &web).unwrap();
    }
    fs::write(assets.join("debug.js.map"), "private-source").unwrap();
    fs::write(assets.join("library.db"), "private-config").unwrap();
    {
        // A published port can differ from the wildcard listener's actual port.
        let server = install.start_under("0.0.0.0:0", Some("library.test"), false, None, None);
        let (_server, origin) = install.wait_for_listener(&client, server).await;
        assert_eq!(client.get(&origin).send().await.unwrap().status(), 403);
        for (path, expected) in [
            ("/", 200),
            ("/assets/index-12_4abcD.js", 200),
            ("/api/v1/movies", 401),
        ] {
            let response = client
                .get(format!("{origin}{path}"))
                .header(HOST, "library.test:8760")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "{path}");
        }
    }
    {
        let (_server, origin) = install.ready(&client, None, false).await;
        for url in ["/", "/index.html"] {
            let r = client.get(format!("{origin}{url}")).send().await.unwrap();
            assert_eq!(r.status(), 200);
            assert_eq!(r.headers()[CACHE_CONTROL], "no-cache");
            assert_eq!(r.headers()["x-frame-options"], "DENY");
            assert_eq!(r.headers()["x-content-type-options"], "nosniff");
            assert_eq!(r.headers()["referrer-policy"], "same-origin");
            let policy = r.headers()["content-security-policy"].to_str().unwrap();
            assert!(policy.contains("frame-ancestors 'none'"), "{policy}");
            assert!(policy.contains("default-src 'self'"), "{policy}");
            // Installed HTML carries a bootstrap marker. The bundle content remains intact.
            let marked = r.text().await.unwrap();
            assert_eq!(
                marked.strip_prefix(r#"<meta name="hrrdarr-auth" content="required">"#),
                Some(html)
            );
            let head = client.head(format!("{origin}{url}")).send().await.unwrap();
            assert_eq!(head.status(), 200);
            assert!(head.bytes().await.unwrap().is_empty());
        }
        for (asset, mime) in [
            ("index-12_4abcD.js", "javascript"),
            ("index-abCD1234.css", "text/css"),
        ] {
            let r = client
                .get(format!("{origin}/assets/{asset}"))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 200);
            assert!(r.headers()[CONTENT_TYPE].to_str().unwrap().contains(mime));
            assert!(
                r.headers()[CACHE_CONTROL]
                    .to_str()
                    .unwrap()
                    .contains("immutable")
            );
        }
        let compressed = client
            .get(format!("{origin}/assets/index-abCD1234.css"))
            .header("accept-encoding", "gzip")
            .send()
            .await
            .unwrap();
        assert_eq!(compressed.headers()["content-encoding"], "gzip");
        assert_eq!(compressed.headers()["vary"], "accept-encoding");
        assert!(compressed.bytes().await.unwrap().len() < 1000);
        for path in [
            "/assets/",
            "/assets/gone-abcd1234.js",
            "/assets/debug.js.map",
            "/assets/library.db",
            "/assets/%2e%2e%2findex.html",
            "/assets/..%5clibrary.db",
            "/data/library.db",
            "/api/not-found",
            "/feed/unknown",
            "/unknown",
        ] {
            let r = client.get(format!("{origin}{path}")).send().await.unwrap();
            assert!(r.status().is_client_error(), "{path}: {}", r.status());
            assert!(
                !r.headers()
                    .get(CONTENT_TYPE)
                    .is_some_and(|v| v.to_str().unwrap().contains("text/html"))
            );
        }
        for path in [
            "/",
            "/assets/index-12_4abcD.js",
            "/api/v1/config/host",
            "/api/v1/movies",
        ] {
            for host in ["foreign.invalid", "localhost:1"] {
                assert_eq!(
                    client
                        .get(format!("{origin}{path}"))
                        .header(HOST, host)
                        .send()
                        .await
                        .unwrap()
                        .status(),
                    403
                );
            }
        }
        let port = origin.rsplit_once(':').unwrap().1;
        assert_eq!(
            client
                .get(&origin)
                .header(HOST, format!("localhost:{port}"))
                .send()
                .await
                .unwrap()
                .status(),
            200
        );
        // Installation requires the local bootstrap secret before exposing either library.
        let public = client
            .get(format!("{origin}/api/v1/movies"))
            .send()
            .await
            .unwrap();
        assert_eq!(public.status(), 401);
        let setup_path = install.0.join("data/library.db.setup");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&setup_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let token = fs::read_to_string(&setup_path).unwrap();
        let password = uuid::Uuid::new_v4().to_string();
        let payload =
            serde_json::json!({"username":"owner","password":password,"setup_token":token.trim()});
        let setup = || {
            client
                .post(format!("{origin}/api/v1/auth/setup"))
                .header(ORIGIN, &origin)
                .header(CONTENT_TYPE, "application/json")
                .body(payload.to_string())
        };
        assert_eq!(
            setup()
                .header("x-forwarded-for", "127.0.0.1")
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
        let accepted = setup().send().await.unwrap();
        assert_eq!(accepted.status(), 200);
        assert!(!setup_path.exists());
        assert_eq!(setup().send().await.unwrap().status(), 403);
        let set_cookie = accepted.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .to_owned();
        assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Strict"));
        let cookie = set_cookie.split(';').next().unwrap();
        let status: serde_json::Value =
            serde_json::from_slice(&accepted.bytes().await.unwrap()).unwrap();
        assert_eq!(status["authenticated"], true);
        let csrf = status["csrf_token"].as_str().unwrap();
        let mutation = || {
            client
                .post(format!("{origin}/api/v1/tv/autotagging/reapply"))
                .header("cookie", cookie)
                .header(CONTENT_TYPE, "application/json")
                .body("{}")
        };
        // A cookie alone no longer identifies a session, even on the status route.
        let info = client
            .get(format!("{origin}/api/v1/auth/status"))
            .header("cookie", cookie)
            .send()
            .await
            .unwrap();
        let public: serde_json::Value =
            serde_json::from_slice(&info.bytes().await.unwrap()).unwrap();
        assert_eq!(public["authenticated"], false);
        assert!(public["csrf_token"].is_null());
        assert_eq!(
            client
                .get(format!("{origin}/api/v1/movies"))
                .header("cookie", cookie)
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        assert_eq!(
            mutation()
                .header(ORIGIN, &origin)
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        assert_eq!(
            mutation()
                .header("x-csrf-token", csrf)
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
        // With both guards present the handler reaches input validation.
        assert_eq!(
            mutation()
                .header(ORIGIN, &origin)
                .header("x-csrf-token", csrf)
                .send()
                .await
                .unwrap()
                .status(),
            400
        );
        for path in ["/api/v1/tv/series", "/api/v1/movies"] {
            let res = client
                .get(format!("{origin}{path}"))
                .header("cookie", cookie)
                .header("x-csrf-token", csrf)
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), 200);
            let body: serde_json::Value =
                serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
            assert_eq!(body["total"], 0);
        }
        let logout = client
            .post(format!("{origin}/api/v1/auth/logout"))
            .header(ORIGIN, &origin)
            .header("cookie", cookie)
            .header("x-csrf-token", csrf)
            .header(CONTENT_TYPE, "application/json")
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(logout.status(), 200);
        assert_eq!(
            client
                .get(format!("{origin}/api/v1/movies"))
                .header("cookie", cookie)
                .header("x-csrf-token", csrf)
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        let login = client
            .post(format!("{origin}/api/v1/auth/login"))
            .header(ORIGIN, &origin)
            .header(CONTENT_TYPE, "application/json")
            .body(serde_json::json!({"username":"owner","password":password}).to_string())
            .send()
            .await
            .unwrap();
        assert_eq!(login.status(), 200);
        let log = install.log();
        assert!(
            !log.contains(token.trim())
                && !log.contains(&password)
                && !log.contains(cookie)
                && !log.contains(csrf)
        );
        for (sender, expected) in [
            ("https://foreign.invalid", StatusCode::FORBIDDEN),
            ("null", StatusCode::FORBIDDEN),
            (&*origin, StatusCode::NOT_FOUND),
        ] {
            assert_eq!(
                client
                    .post(format!("{origin}/api/unknown"))
                    .header(ORIGIN, sender)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                expected
            );
        }
    }
    let (direct, origin) = install.ready(&client, Some("only.example"), false).await;
    assert_eq!(client.get(&origin).send().await.unwrap().status(), 403);
    assert_eq!(
        client
            .get(&origin)
            .header(HOST, "only.example")
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    drop(direct);
    let (_proxy, origin) = install
        .ready(&client, Some("library.example,other.example,[::1]"), true)
        .await;
    // An allowed origin reaches the unknown API route (404). A denied origin
    // must stop at the mutation guard (403), even for another allowed host.
    let secure = "library.example:443";
    let plain = "library.example:80";
    let browser = "https://library.example";
    for (scheme, host, sender, allowed) in [
        ("https", secure, browser, true),
        ("http", plain, "http://library.example", true),
        (
            "https",
            "library.example",
            "https://library.example:443",
            true,
        ),
        ("http", "library.example", "http://library.example:80", true),
        ("https", "[::1]:443", "https://[::1]", true),
        (
            "https",
            "library.example:8443",
            "https://library.example:8443",
            true,
        ),
        ("https", "library.example:8443", browser, false),
        (
            "https",
            "library.example",
            "https://library.example:80",
            false,
        ),
        ("http", secure, "http://library.example", false),
        ("https", secure, "http://library.example:443", false),
        ("https", secure, "https://other.example", false),
        ("https", secure, "https://library.example.", false),
        ("https", secure, "https://library.example/", false),
        ("https", secure, "https://library.example:65536", false),
    ] {
        let res = client
            .post(format!("{origin}/api/unknown"))
            .header("x-forwarded-for", "192.0.2.1")
            .header("x-forwarded-host", host)
            .header("x-forwarded-proto", scheme)
            .header(ORIGIN, sender)
            .send()
            .await
            .unwrap();
        let expected = if allowed {
            StatusCode::NOT_FOUND
        } else {
            StatusCode::FORBIDDEN
        };
        assert_eq!(res.status(), expected, "{scheme}://{host} from {sender}");
        if !allowed {
            let body: serde_json::Value =
                serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
            assert_eq!(body["error"]["code"], "origin_not_allowed");
        }
    }
    let duplicate = client
        .post(format!("{origin}/api/unknown"))
        .header(HOST, "library.example:80")
        .header(ORIGIN, "http://library.example")
        .header(ORIGIN, "http://library.example")
        .send()
        .await
        .unwrap();
    assert_eq!(duplicate.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn installed_enrollment_survives_an_interruption_and_an_older_restore() {
    use hrrdarr::{db::Database, host::auth::Auth};
    use std::sync::Arc;

    let install = Installation::new();
    let path = install.0.join("data/library.db");
    let setup = path.with_added_extension("setup");
    let db = Arc::new(Database::open_local(&path).await.unwrap());
    assert!(Auth::initialize(db.clone(), false).await.unwrap().is_none());
    assert!(Auth::initialize(db.clone(), true).await.unwrap().is_some());
    let original = fs::read(&setup).unwrap();
    Auth::initialize(db.clone(), true).await.unwrap();
    assert!(original == fs::read(&setup).unwrap());

    // Interrupted publication leaves a committed digest without its private file.
    fs::remove_file(&setup).unwrap();
    Auth::initialize(db.clone(), true).await.unwrap();
    assert!(original != fs::read(&setup).unwrap());

    // Restoring a pre-enrollment database and losing the UI must still require setup.
    fs::remove_file(&setup).unwrap();
    db.connect()
        .await
        .unwrap()
        .execute("DELETE FROM administrator", ())
        .await
        .unwrap();
    assert!(Auth::initialize(db.clone(), false).await.unwrap().is_some());
    let other = install.0.join("unrelated");
    fs::rename(&setup, &other).unwrap();
    std::os::unix::fs::symlink(&other, &setup).unwrap();
    assert!(Auth::initialize(db.clone(), false).await.is_err());
    assert!(setup.is_symlink() && other.is_file());
    fs::remove_file(&setup).unwrap();
    fs::write(&setup, b"unrelated data").unwrap();
    assert!(Auth::initialize(db, false).await.is_err());
    assert_eq!(fs::read(&setup).unwrap(), b"unrelated data");
}

#[tokio::test]
async fn configured_oidc_requires_local_enrollment_and_only_advertises_on_its_origin() {
    let install = Installation::new();
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let secret = uuid::Uuid::new_v4().to_string();
    {
        // No web bundle and no previous owner. Explicit identity configuration
        // still requires local setup. Status must never contact the issuer.
        let server = install.start(Some("127.0.0.1,library.test"), true, Some(&secret));
        let (_server, origin) = install.wait_for_listener(&client, server).await;
        assert_eq!(
            client
                .get(format!("{origin}/api/v1/config/host"))
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        assert!(install.0.join("data/library.db.setup").is_file());
        for public in [false, true] {
            let mut request = client.get(format!("{origin}/api/v1/auth/status"));
            if public {
                request = request
                    .header("x-forwarded-host", "library.test")
                    .header("x-forwarded-proto", "https")
                    .header("x-forwarded-for", "192.0.2.12");
            }
            let response = request.send().await.unwrap();
            assert_eq!(response.status(), 200);
            assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
            let text = response.text().await.unwrap();
            assert!(!text.contains(&secret) && !text.contains("test-operator"));
            let status: serde_json::Value = serde_json::from_str(&text).unwrap();
            assert_eq!(status["oidc"], public);
            assert_eq!(status["basic"], false);
            assert_eq!(status["configured"], false);
            assert_eq!(status["authenticated"], false);
        }
        // Browser navigations must return to the app without echoing callback data.
        for query in [
            "error=access_denied&state=abandoned&error_description=private",
            "code=expired&state=unknown",
            "code=invalid",
        ] {
            let response = client
                .get(format!("{origin}/api/v1/auth/oidc/callback?{query}"))
                .header("x-forwarded-host", "library.test")
                .header("x-forwarded-proto", "https")
                .header("x-forwarded-for", "192.0.2.12")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            assert_eq!(response.headers()["location"], "/?signin=oidc-failed");
            assert_eq!(response.headers()["referrer-policy"], "no-referrer");
            assert!(!response.headers().contains_key("set-cookie"));
        }
        assert!(!install.log().contains(&secret));
    }
    // Disabling external sign-in cannot return the database to anonymous API access.
    let (_server, origin) = install.ready(&client, None, false).await;
    assert_eq!(
        client
            .get(format!("{origin}/api/v1/config/host"))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
}

/// Under a URL base, external sign-in is advertised under the base and a failed callback
/// returns to the app at the base, without a session and without echoing callback data.
#[tokio::test]
async fn external_sign_in_returns_under_the_url_base() {
    let install = Installation::new();
    let client = Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let secret = uuid::Uuid::new_v4().to_string();
    let server = install.start_under(
        "127.0.0.1:0",
        Some("127.0.0.1,library.test"),
        true,
        Some(&secret),
        Some("/media/tools"),
    );
    let (_server, origin) = install.wait_for_listener(&client, server).await;
    let public = |request: reqwest::RequestBuilder| {
        request
            .header("x-forwarded-host", "library.test")
            .header("x-forwarded-proto", "https")
            .header("x-forwarded-for", "192.0.2.12")
    };
    let status = public(client.get(format!("{origin}/media/tools/api/v1/auth/status")))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let status: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!(status["oidc"], true);
    // Reasoning (#890): requests missing the configured UrlBase prefix return 307
    // Temporary Redirect to the UrlBase-prefixed path without issuing a session.
    let outside = public(client.get(format!("{origin}/api/v1/auth/status")))
        .send()
        .await
        .unwrap();
    assert_eq!(outside.status(), StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        outside.headers()["location"],
        "/media/tools/api/v1/auth/status"
    );
    assert!(!outside.headers().contains_key("set-cookie"));
    for query in [
        "error=access_denied&state=abandoned&error_description=private",
        "code=x&state=unknown",
    ] {
        let response = public(client.get(format!(
            "{origin}/media/tools/api/v1/auth/oidc/callback?{query}"
        )))
        .send()
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response.headers()["location"],
            "/media/tools/?signin=oidc-failed"
        );
        assert!(!response.headers().contains_key("set-cookie"));
    }
    assert!(!install.log().contains(&secret));
}

#[tokio::test]
async fn installed_ui_revalidates_html_with_etag_and_if_none_match() {
    use reqwest::header::{ETAG, IF_NONE_MATCH};

    let install = Installation::new();
    let web = install.0.join("web");
    let assets = web.join("assets");
    fs::create_dir_all(&assets).unwrap();
    let raw_html = r#"<!doctype html><head><link rel="stylesheet" href="/assets/index-abCD1234.css"></head><div id="app"></div><script type="module" src="/assets/index-12_4abcD.js"></script>"#;
    fs::write(web.join("index.html"), raw_html).unwrap();
    fs::write(assets.join("index-12_4abcD.js"), "export {};").unwrap();
    fs::write(assets.join("index-abCD1234.css"), "body{}".repeat(1000)).unwrap();

    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();

    let root_etag = {
        let (_server, origin) = install.ready(&client, None, false).await;
        let first = client.get(format!("{origin}/")).send().await.unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        assert_eq!(first.headers()[CACHE_CONTROL], "no-cache");
        let etag = first.headers()[ETAG].to_str().unwrap().to_owned();
        let body = first.text().await.unwrap();
        let digest = ring::digest::digest(&ring::digest::SHA256, body.as_bytes());
        let expected_etag = format!("\"{}\"", hex::encode(digest.as_ref()));
        assert_eq!(
            etag, expected_etag,
            "ETag must be strong SHA-256 of rendered HTML"
        );

        for url in ["/", "/index.html"] {
            let full = client.get(format!("{origin}{url}")).send().await.unwrap();
            assert_eq!(full.status(), StatusCode::OK, "{url}");
            assert_eq!(full.headers()[ETAG], etag.as_str(), "{url}");
            assert_eq!(full.headers()[CACHE_CONTROL], "no-cache", "{url}");
            assert_eq!(full.text().await.unwrap(), body, "{url}");

            let head = client.head(format!("{origin}{url}")).send().await.unwrap();
            assert_eq!(head.status(), StatusCode::OK, "HEAD {url}");
            assert_eq!(head.headers()[ETAG], etag.as_str(), "HEAD {url}");
            assert_eq!(head.headers()[CACHE_CONTROL], "no-cache", "HEAD {url}");
            assert!(head.bytes().await.unwrap().is_empty(), "HEAD {url}");

            for inm in [
                etag.clone(),
                format!("W/{etag}"),
                format!("\"other\", {etag}"),
                "*".to_owned(),
            ] {
                let not_mod = client
                    .get(format!("{origin}{url}"))
                    .header(IF_NONE_MATCH, &inm)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(
                    not_mod.status(),
                    StatusCode::NOT_MODIFIED,
                    "GET {url} If-None-Match: {inm}"
                );
                assert_eq!(not_mod.headers()[ETAG], etag.as_str());
                assert_eq!(not_mod.headers()[CACHE_CONTROL], "no-cache");
                assert!(not_mod.bytes().await.unwrap().is_empty());

                let head_304 = client
                    .head(format!("{origin}{url}"))
                    .header(IF_NONE_MATCH, &inm)
                    .send()
                    .await
                    .unwrap();
                assert_eq!(
                    head_304.status(),
                    StatusCode::NOT_MODIFIED,
                    "HEAD {url} If-None-Match: {inm}"
                );
                assert_eq!(head_304.headers()[ETAG], etag.as_str());
                assert_eq!(head_304.headers()[CACHE_CONTROL], "no-cache");
                assert!(head_304.bytes().await.unwrap().is_empty());
            }

            let stale = client
                .get(format!("{origin}{url}"))
                .header(
                    IF_NONE_MATCH,
                    "\"0000000000000000000000000000000000000000000000000000000000000000\"",
                )
                .send()
                .await
                .unwrap();
            assert_eq!(stale.status(), StatusCode::OK, "stale {url}");
            assert_eq!(stale.headers()[ETAG], etag.as_str());
            assert_eq!(stale.headers()[CACHE_CONTROL], "no-cache");
            assert_eq!(stale.text().await.unwrap(), body);
        }
        etag
    };

    // Serving under a URL base rewrites the rendered HTML and therefore changes the ETag.
    let server = install.start_under("127.0.0.1:0", None, false, None, Some("/media/tools"));
    let (_server, origin) = install.wait_for_listener(&client, server).await;
    let based = client
        .get(format!("{origin}/media/tools/"))
        .header(IF_NONE_MATCH, &root_etag)
        .send()
        .await
        .unwrap();
    assert_eq!(based.status(), StatusCode::OK);
    let based_etag = based.headers()[ETAG].to_str().unwrap().to_owned();
    assert_ne!(based_etag, root_etag);
    let based_body = based.text().await.unwrap();
    assert!(based_body.contains(r#"<meta name="hrrdarr-base" content="/media/tools">"#));
    let based_304 = client
        .get(format!("{origin}/media/tools/index.html"))
        .header(IF_NONE_MATCH, &based_etag)
        .send()
        .await
        .unwrap();
    assert_eq!(based_304.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(based_304.headers()[ETAG], based_etag.as_str());
    assert_eq!(based_304.headers()[CACHE_CONTROL], "no-cache");
    assert!(based_304.bytes().await.unwrap().is_empty());
}

#[tokio::test]
async fn wildcard_bind_without_allowed_hosts_rejects_foreign_and_lan_hosts() {
    let install = Installation::new();
    let web = install.0.join("web");
    let assets = web.join("assets");
    fs::create_dir_all(&assets).unwrap();
    let html = r#"<!doctype html><link rel="stylesheet" href="/assets/index-abCD1234.css"><div id="app"></div><script type="module" src="/assets/index-12_4abcD.js"></script>"#;
    fs::write(web.join("index.html"), html).unwrap();
    fs::write(assets.join("index-12_4abcD.js"), "export {};").unwrap();
    fs::write(assets.join("index-abCD1234.css"), "body{}".repeat(1000)).unwrap();

    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();

    // Bind wildcard with HRRDARR_ALLOWED_HOSTS unset: default policy keeps foreign/LAN hosts rejected.
    let server = install.start_under("0.0.0.0:0", None, false, None, None);
    let (_server, origin) = install.wait_for_listener(&client, server).await;
    let port = origin.rsplit_once(':').unwrap().1;

    for (path, expected) in [
        ("/", StatusCode::OK),
        ("/index.html", StatusCode::OK),
        ("/assets/index-12_4abcD.js", StatusCode::OK),
        ("/api/v1/movies", StatusCode::UNAUTHORIZED),
    ] {
        let ok = client
            .get(format!("{origin}{path}"))
            .header(HOST, format!("localhost:{port}"))
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), expected, "localhost:{port} {path}");
    }

    for path in [
        "/",
        "/index.html",
        "/assets/index-12_4abcD.js",
        "/api/v1/config/host",
        "/api/v1/movies",
    ] {
        for host in [
            format!("192.168.1.50:{port}"),
            format!("10.0.0.5:{port}"),
            format!("192.0.2.10:{port}"),
            format!("nas.local:{port}"),
            format!("foreign.invalid:{port}"),
            "foreign.invalid".to_owned(),
            format!("127.0.0.1:{port}"),
            "localhost:1".to_owned(),
        ] {
            let rejected = client
                .get(format!("{origin}{path}"))
                .header(HOST, &host)
                .send()
                .await
                .unwrap();
            assert_eq!(
                rejected.status(),
                StatusCode::FORBIDDEN,
                "wildcard default host policy must reject Host={host} on {path}"
            );
        }
    }
}
