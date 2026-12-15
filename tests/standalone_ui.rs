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
    fn start(&self, hosts: Option<&str>) -> Server {
        let mut cmd = Command::new(self.0.join("hrrdarr"));
        let log = fs::File::create(self.0.join("startup.log")).unwrap();
        cmd.env_clear()
            .env("HRRDARR_BIND", "127.0.0.1:0")
            .env("HRRDARR_DATABASE_PATH", self.0.join("data/library.db"))
            .current_dir(self.0.join("data"))
            .stdout(log.try_clone().unwrap())
            .stderr(log);
        if let Some(hosts) = hosts {
            cmd.env("HRRDARR_ALLOWED_HOSTS", hosts);
        }
        Server(cmd.spawn().unwrap())
    }
    fn log(&self) -> String {
        fs::read_to_string(self.0.join("startup.log")).unwrap()
    }
    async fn ready(&self, client: &Client, hosts: Option<&str>) -> (Server, String) {
        let mut server = self.start(hosts);
        let origin = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                assert!(server.0.try_wait().unwrap().is_none(), "{}", self.log());
                if let Some(url) = self
                    .log()
                    .lines()
                    .find_map(|s| s.strip_prefix("hrrdarr listening on http://127.0.0.1:"))
                {
                    let origin = format!("http://127.0.0.1:{}", url.parse::<u16>().unwrap());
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
        let mut server = self.start(None);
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
async fn installed_ui_is_loopback_scoped_and_never_a_fallback() {
    let install = Installation::new();
    let web = install.0.join("web");
    let assets = web.join("assets");
    let client = Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    {
        let (_server, origin) = install.ready(&client, None).await;
        assert_eq!(client.get(&origin).send().await.unwrap().status(), 404);
        assert!(install.log().contains("api_only"));
    }
    fs::create_dir_all(&assets).unwrap();
    let html = r#"<!doctype html><link rel="stylesheet" href="/assets/index-abCD1234.css"><div id="app"></div><script type="module" src="/assets/index-12_4abcD.js"></script>"#;
    fs::write(web.join("index.html"), html).unwrap();
    fs::write(assets.join("index-12_4abcD.js"), "export {};").unwrap();
    install.invalid().await;
    fs::write(assets.join("index-abCD1234.css"), "body{}").unwrap();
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
        let (_server, origin) = install.ready(&client, None).await;
        for url in ["/", "/index.html"] {
            let r = client.get(format!("{origin}{url}")).send().await.unwrap();
            assert_eq!(r.status(), 200);
            assert_eq!(r.headers()[CACHE_CONTROL], "no-cache");
            assert_eq!(r.text().await.unwrap(), html);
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
        for path in ["/api/v1/tv/series", "/api/v1/movies"] {
            let res = client.get(format!("{origin}{path}")).send().await.unwrap();
            assert_eq!(res.status(), 200);
            let body: serde_json::Value =
                serde_json::from_slice(&res.bytes().await.unwrap()).unwrap();
            assert_eq!(body["total"], 0);
        }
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
    let (_server, origin) = install.ready(&client, Some("only.example")).await;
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
}
