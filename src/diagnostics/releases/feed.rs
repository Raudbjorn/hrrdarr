//! Only an operator may select a feed. Keep downloaded bytes in a dedicated,
//! private directory and reuse local verification at check and staging time.
use super::*;
use std::os::unix::fs::MetadataExt;
use tokio::io::AsyncWriteExt;

const FETCH: &str = "Unable to download a bounded release file.";
const CACHE: &str = "Cannot prepare the private release cache.";

pub(super) fn configured() -> Checked<Option<url::Url>> {
    match env::var("HRRDARR_UPDATE_FEED") {
        Err(env::VarError::NotPresent) => Ok(None),
        Ok(raw) => parse(&raw).map(Some),
        _ => Err(BAD_CONFIGURATION),
    }
}

fn parse(raw: &str) -> Checked<url::Url> {
    let url = url::Url::parse(raw).map_err(|_| BAD_CONFIGURATION)?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.path().ends_with('/')
    {
        return Err(BAD_CONFIGURATION);
    }
    Ok(url)
}

pub(super) fn cache(parent: &File) -> Checked<File> {
    let name = ".hrrdarr-feed";
    match fs::mkdirat(parent, name, Mode::RWXU) {
        Ok(()) | Err(rustix::io::Errno::EXIST) => (),
        Err(_) => return Err(CACHE),
    }
    let dir = File::from(
        fs::openat(
            parent,
            name,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW,
            Mode::empty(),
        )
        .map_err(|_| CACHE)?,
    );
    let meta = dir.metadata().map_err(|_| CACHE)?;
    if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o777 != 0o700 {
        return Err(CACHE);
    }
    Ok(dir)
}

pub(super) fn asset(base: &url::Url, name: &str) -> url::Url {
    base.join(&format!("{}-{name}", platform()))
        .expect("fixed asset path on HTTPS origin")
}

async fn fetch(
    client: &reqwest::Client,
    base: &url::Url,
    dir: &File,
    name: &str,
    limit: u64,
) -> Checked<()> {
    let mut response = client
        .get(asset(base, name))
        .send()
        .await
        .map_err(|_| FETCH)?;
    if response.status() != StatusCode::OK || response.content_length().is_some_and(|n| n > limit) {
        return Err(FETCH);
    }
    let fd = fs::openat(
        dir,
        "pending",
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR,
    )
    .map_err(|_| CACHE)?;
    let mut out = tokio::fs::File::from_std(fd.into());
    let mut remaining = limit;
    while let Some(chunk) = response.chunk().await.map_err(|_| FETCH)? {
        remaining = remaining.checked_sub(chunk.len() as u64).ok_or(FETCH)?;
        out.write_all(&chunk).await.map_err(|_| CACHE)?;
    }
    if remaining == limit {
        return Err(FETCH);
    }
    out.flush().await.map_err(|_| CACHE)?;
    fs::renameat(dir, "pending", dir, name).map_err(|_| CACHE)
}

impl Source {
    pub(super) fn check(&self) -> Checked<Manifest> {
        if let Some(base) = &self.feed {
            let dir = self.open_directory()?;
            dir.try_lock().map_err(|_| CACHE)?;
            match fs::unlinkat(&dir, "pending", AtFlags::empty()) {
                Ok(()) | Err(rustix::io::Errno::NOENT) => (),
                Err(_) => return Err(CACHE),
            }
            let client = reqwest::Client::builder()
                .https_only(true)
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(180))
                .redirect(reqwest::redirect::Policy::limited(5))
                .build()
                .map_err(|_| FETCH)?;
            // The caller is a blocking worker. Never hold a DB transaction over I/O.
            let result =
                tokio::runtime::Handle::current().block_on(self.refresh(&client, base, &dir));
            if result.is_err() {
                let _ = fs::unlinkat(&dir, "pending", AtFlags::empty());
            }
            return result;
        }
        self.verify()
    }

    async fn refresh(
        &self,
        client: &reqwest::Client,
        base: &url::Url,
        dir: &File,
    ) -> Checked<Manifest> {
        fetch(client, base, dir, "manifest.json", MANIFEST_LIMIT).await?;
        fetch(client, base, dir, "manifest.sig", 64).await?;
        let manifest = self.manifest(dir)?;
        if manifest.release_date.is_none() {
            return Err("Missing release date.");
        }
        if manifest.version == VERSION {
            return Ok(manifest);
        }
        for (name, digest) in [
            ("hrrdarr", &manifest.binary_sha256),
            ("web.tar.gz", &manifest.web_sha256),
        ] {
            if !matches_digest(dir, name, digest) {
                fetch(client, base, dir, name, ARTIFACT_LIMIT).await?;
            }
        }
        let verified = self.verify()?;
        if verified != manifest {
            return Err("The checked release has changed.");
        }
        Ok(verified)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::{
        rand::SystemRandom,
        signature::{Ed25519KeyPair, KeyPair},
    };

    #[test]
    fn feed_is_an_https_directory_without_credentials_or_parameters() {
        for invalid in [
            "http://example.org/",
            "https://user@example.org/",
            "https://example.org/latest",
            "https://example.org/?token=x",
            "https://example.org/#secret",
        ] {
            assert!(parse(invalid).is_err());
        }
        let url = parse("https://example.org/releases/latest/download/").unwrap();
        assert_eq!(
            asset(&url, "hrrdarr").path(),
            format!("/releases/latest/download/{}-hrrdarr", platform())
        );
    }

    #[tokio::test]
    async fn signed_feed_bounds_and_verifies_artifacts() {
        let root = env::temp_dir().join(Uuid::new_v4().to_string());
        std::fs::create_dir_all(root.join("cache")).unwrap();
        std::fs::create_dir(root.join("data")).unwrap();
        std::fs::write(root.join("data/db"), b"fixture").unwrap();
        let der = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let key = Ed25519KeyPair::from_pkcs8(der.as_ref()).unwrap();
        let source = Source {
            feed: Some(parse("https://example.org/").unwrap()),
            directory: root.join("cache"),
            database: root.join("data/db"),
            channel: "stable".into(),
            key: key.public_key().as_ref().try_into().unwrap(),
        };
        let sha = |b: &[u8]| hex::encode(digest::digest(&digest::SHA256, b));
        let bytes = serde_json::to_vec(&serde_json::json!({
            "format":1,"product":"hrrdarr","channel":"stable","target":platform(),
            "version":"9.0.0","release_date":"2027-01-01T00:00:00Z",
            "binary_sha256":sha(b"binary"),"web_sha256":sha(b"web")
        }))
        .unwrap();
        let signature = key.sign(&bytes).as_ref().to_vec();
        let dir = source.open_directory().unwrap();
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .no_proxy()
            .build()
            .unwrap();
        for scenario in ["oversize", "unsigned", "tampered", "ok"] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}/", listener.local_addr().unwrap())
                .parse()
                .unwrap();
            let bytes = bytes.clone();
            let signature = signature.clone();
            let route = |name: &str| format!("/{}-{name}", platform());
            let routes = Router::new()
                .route(
                    &route("manifest.json"),
                    get(move || async move {
                        if scenario == "oversize" {
                            vec![0; MANIFEST_LIMIT as usize + 1]
                        } else {
                            bytes
                        }
                    }),
                )
                .route(
                    &route("manifest.sig"),
                    get(move || async move {
                        if scenario == "unsigned" {
                            vec![0; 64]
                        } else {
                            signature
                        }
                    }),
                )
                .route(
                    &route("hrrdarr"),
                    get(move || async move {
                        if scenario == "tampered" {
                            "other"
                        } else {
                            "binary"
                        }
                    }),
                )
                .route(&route("web.tar.gz"), get(|| async { "web" }));
            let server = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
            let result = source.refresh(&client, &base, &dir).await;
            server.abort();
            match scenario {
                "oversize" => assert_eq!(result.err(), Some(FETCH)),
                "unsigned" => {
                    assert_eq!(result.err(), Some(BAD_SIGNATURE));
                    assert!(file(&dir, "hrrdarr", ARTIFACT_LIMIT).is_none());
                }
                "tampered" => assert!(result.err().unwrap().contains("digest mismatch")),
                _ => assert_eq!(result.unwrap().version, "9.0.0"),
            }
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
