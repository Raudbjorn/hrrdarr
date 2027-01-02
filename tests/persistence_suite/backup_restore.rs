//! Backup/restore (job.002, scn.008) through real HTTP with scratch directories only. Instance A
//! runs in-process with a driven command worker; the isolated instance B is the real binary on a
//! fresh data directory. No installed service, library or live data directory is touched.
use axum::Router;
use hrrdarr::{
    backup::{self, ApiLimits, BackupLimits, BackupType, RestoreOutcome},
    commands,
    db::{Database, Error},
    episodes, import_lists, library,
    metadata::MetadataClient,
    providers,
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

const KEY_HEX: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";
const SECRET: &str = "BACKUP_PROVIDER_SECRET_SENTINEL_4417";
const LIST_SECRET: &str = "BACKUP_IMPORT_LIST_SECRET_SENTINEL_8812";

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("hrrdarr-backup-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn db(&self) -> PathBuf {
        self.0.join("library.db")
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ---- Independent stored-ZIP reader/writer (does not reuse the code under test) ----
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for b in bytes {
        crc ^= u32::from(*b);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}
fn u16_at(b: &[u8], at: usize) -> usize {
    u16::from_le_bytes([b[at], b[at + 1]]) as usize
}
fn u32_at(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes([
        b[at],
        b[at + 1],
        b[at + 2],
        b[at + 3],
        b[at + 4],
        b[at + 5],
        b[at + 6],
        b[at + 7],
    ])
}
// Independent ZIP reader supporting stored (method 0), deflate (method 8), and ZIP64 records.
fn unzip(bytes: &[u8]) -> Vec<(String, Vec<u8>)> {
    let end = bytes.len() - 22;
    assert_eq!(&bytes[end..end + 4], b"PK\x05\x06", "end record");
    let (count, mut at) =
        if bytes.len() >= 22 + 20 + 56 && &bytes[end - 20..end - 16] == b"PK\x06\x07" {
            let z64 = u64_at(bytes, end - 12) as usize;
            assert_eq!(&bytes[z64..z64 + 4], b"PK\x06\x06", "zip64 end record");
            (
                u64_at(bytes, z64 + 32) as usize,
                u64_at(bytes, z64 + 48) as usize,
            )
        } else {
            (u16_at(bytes, end + 10), u32_at(bytes, end + 16))
        };
    let mut out = Vec::new();
    for _ in 0..count {
        assert_eq!(&bytes[at..at + 4], b"PK\x01\x02");
        let method = u16_at(bytes, at + 10);
        assert!(
            matches!(method, 0 | 8),
            "expected stored (0) or deflate (8), got {method}"
        );
        let name_len = u16_at(bytes, at + 28);
        let extra_len = u16_at(bytes, at + 30);
        let mut comp_size = u32_at(bytes, at + 20) as u64;
        let mut uncomp_size = u32_at(bytes, at + 24) as u64;
        let mut local = u32_at(bytes, at + 42) as u64;
        if extra_len > 0 {
            let ex = &bytes[at + 46 + name_len..at + 46 + name_len + extra_len];
            assert_eq!(u16_at(ex, 0), 0x0001, "zip64 extra field");
            let mut pos = 4;
            if uncomp_size == u64::from(u32::MAX) {
                uncomp_size = u64_at(ex, pos);
                pos += 8;
            }
            if comp_size == u64::from(u32::MAX) {
                comp_size = u64_at(ex, pos);
                pos += 8;
            }
            if local == u64::from(u32::MAX) {
                local = u64_at(ex, pos);
            }
        }
        let crc = u32_at(bytes, at + 16) as u32;
        let name = String::from_utf8(bytes[at + 46..at + 46 + name_len].to_vec()).unwrap();
        let local = local as usize;
        let data = local + 30 + u16_at(bytes, local + 26) + u16_at(bytes, local + 28);
        let raw = &bytes[data..data + comp_size as usize];
        let content = if method == 8 {
            let mut dec = flate2::read::DeflateDecoder::new(raw);
            let mut buf = Vec::with_capacity(uncomp_size as usize);
            dec.read_to_end(&mut buf).unwrap();
            assert_eq!(buf.len() as u64, uncomp_size, "{name} uncompressed size");
            buf
        } else {
            raw.to_vec()
        };
        assert_eq!(crc32(&content), crc, "{name} crc");
        out.push((name, content));
        at += 46 + name_len + extra_len + u16_at(bytes, at + 32);
    }
    out
}
fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut directory = Vec::new();
    for (name, data) in entries {
        let offset = out.len() as u32;
        let crc = crc32(data);
        let mut header = Vec::new();
        header.extend_from_slice(b"PK\x03\x04");
        header.extend_from_slice(&20u16.to_le_bytes());
        header.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0x21, 0]);
        header.extend_from_slice(&crc.to_le_bytes());
        header.extend_from_slice(&(data.len() as u32).to_le_bytes());
        header.extend_from_slice(&(data.len() as u32).to_le_bytes());
        header.extend_from_slice(&(name.len() as u16).to_le_bytes());
        header.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&header);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);
        directory.extend_from_slice(b"PK\x01\x02");
        directory.extend_from_slice(&((3u16 << 8) | 20).to_le_bytes());
        directory.extend_from_slice(&20u16.to_le_bytes());
        directory.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0x21, 0]);
        directory.extend_from_slice(&crc.to_le_bytes());
        directory.extend_from_slice(&(data.len() as u32).to_le_bytes());
        directory.extend_from_slice(&(data.len() as u32).to_le_bytes());
        directory.extend_from_slice(&(name.len() as u16).to_le_bytes());
        directory.extend_from_slice(&[0; 8]);
        directory.extend_from_slice(&0u32.to_le_bytes());
        directory.extend_from_slice(&offset.to_le_bytes());
        directory.extend_from_slice(name.as_bytes());
    }
    let start = out.len() as u32;
    out.extend_from_slice(&directory);
    out.extend_from_slice(b"PK\x05\x06\0\0\0\0");
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(directory.len() as u32).to_le_bytes());
    out.extend_from_slice(&start.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}
fn sha256(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

// ---- Instance A: in-process app over real HTTP ----
struct Instance {
    db: Arc<Database>,
    addr: SocketAddr,
    server: tokio::task::JoinHandle<()>,
    driver: commands::Driver,
}
impl Instance {
    async fn start(path: &Path, limits: ApiLimits) -> Self {
        let db = Arc::new(Database::open_local(path).await.unwrap());
        let key = Arc::new(providers::CredentialKey::from_hex(KEY_HEX).unwrap());
        let lists = import_lists::router(
            db.clone(),
            Some(key.clone()),
            import_lists::Deps::production(Arc::new(MetadataClient::new().unwrap())),
        );
        let (provider_routes, refresh) = providers::router_with_refresh(db.clone(), Some(key));
        let app: Router = library::router(db.clone())
            .merge(episodes::router(db.clone()))
            .merge(commands::router(db.clone()))
            .merge(backup::router_with_limits(db.clone(), limits))
            .merge(provider_routes)
            .merge(lists);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let driver = commands::start_driven(db.clone(), refresh).await.unwrap();
        Self {
            db,
            addr,
            server,
            driver,
        }
    }
    fn origin(&self) -> String {
        format!("http://{}", self.addr)
    }
    async fn stop(self) {
        self.server.abort();
        let _ = self.server.await;
        drop(self.driver);
        // Connection tasks spawned by the server release their router clones asynchronously.
        let deadline = Instant::now() + Duration::from_secs(10);
        while Arc::strong_count(&self.db) > 1 {
            assert!(Instant::now() < deadline, "database owners still alive");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        drop(self.db);
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()
        .unwrap()
}
async fn call(origin: &str, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let mut request = client().request(method.parse().unwrap(), format!("{origin}{path}"));
    if let Some(body) = body {
        request = request
            .header("Content-Type", "application/json")
            .body(body.to_string());
    }
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    (
        status,
        if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        },
    )
}
async fn upload(origin: &str, bytes: Vec<u8>, content_type: &str) -> (u16, Value) {
    let response = client()
        .post(format!("{origin}/api/v1/system/restore/upload"))
        .header("Content-Type", content_type)
        .body(bytes)
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}
/// Raw request so dot segments and encoded separators reach the server unnormalized.
async fn raw(addr: SocketAddr, method: &str, path: &str) -> u16 {
    raw_with(
        addr,
        format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
        ),
    )
    .await
}
async fn raw_with(addr: SocketAddr, request: String) -> u16 {
    tokio::task::spawn_blocking(move || {
        let mut stream =
            std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut bytes = Vec::new();
        stream.take(1024 * 1024).read_to_end(&mut bytes).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        text.split_whitespace().nth(1).unwrap().parse().unwrap()
    })
    .await
    .unwrap()
}

/// TV and movie rows deliberately share numeric ids (series/episode/movie 1, files 7).
async fn seed(db: &Database) {
    db.connect()
        .await
        .unwrap()
        .execute_batch(
            r#"
        INSERT INTO series(id,tvdb_id,title,path,monitored) VALUES(1,4401,'Backup Harbor','/fictional/tv/Backup Harbor',1);
        INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);
        INSERT INTO episode_files VALUES(7,1,'/fictional/tv/Backup Harbor/S01E01.mkv');
        INSERT INTO episodes(id,series_id,season,number,title,episode_file_id,monitored) VALUES(1,1,1,1,'Backup pilot',7,1);
        INSERT INTO movie_metadata(id,tmdb_id,title,year) VALUES(1,9901,'Backup Movie',2021);
        INSERT INTO movies(id,metadata_id,path,monitored) VALUES(1,1,'/fictional/movies/Backup Movie (2021)',1);
        INSERT INTO movie_files(id,movie_id,path) VALUES(7,1,'/fictional/movies/Backup Movie (2021)/movie.mkv');
    "#,
        )
        .await
        .unwrap();
}
async fn add_provider(origin: &str) -> String {
    let (status, created) = call(origin, "POST", "/api/v1/providers", Some(json!({"name":"Backup indexer","enabled":true,"priority":10,"settings":{"implementation":"torznab","endpoint":"http://127.0.0.1:9/not-contacted","tv":{"categories":[5030],"anime_categories":[]},"movies":{"categories":[2000]}},"credentials":{"kind":"api_key","api_key":SECRET}}))).await;
    assert_eq!(status, 201, "{created}");
    created["id"].as_str().unwrap().to_owned()
}
async fn scalar(db: &Database, sql: &str) -> i64 {
    db.connect()
        .await
        .unwrap()
        .query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}
async fn ciphertext(db: &Database, id: &str) -> Vec<u8> {
    db.connect()
        .await
        .unwrap()
        .query("SELECT credentials FROM providers WHERE id=?1", [id])
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}
/// Enqueues a manual backup through the API and runs exactly one worker claim.
async fn manual_backup(a: &Instance) -> Value {
    let (status, queued) = call(
        &a.origin(),
        "POST",
        "/api/v1/system/backup-commands",
        Some(json!({})),
    )
    .await;
    assert_eq!(status, 202, "{queued}");
    assert_eq!(queued["status"], "queued");
    assert_eq!(queued["backup_type"], "manual");
    assert!(a.driver.step().await.unwrap(), "backup command claimed");
    let (status, done) = call(
        &a.origin(),
        "GET",
        &format!(
            "/api/v1/system/backup-commands/{}",
            queued["id"].as_str().unwrap()
        ),
        None,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(done["status"], "succeeded", "{done}");
    done
}
async fn download(origin: &str, id: &str) -> Vec<u8> {
    let response = client()
        .get(format!("{origin}/api/v1/system/backups/{id}/download"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(response.headers()["content-type"], "application/zip");
    assert_eq!(response.headers()["cache-control"], "no-store");
    let disposition = response.headers()["content-disposition"]
        .to_str()
        .unwrap()
        .to_owned();
    assert!(
        disposition.starts_with("attachment; filename=\"hrrdarr_backup_"),
        "{disposition}"
    );
    response.bytes().await.unwrap().to_vec()
}
fn names_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|r| {
            r.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}
fn old_name(year: u32, random: &str) -> String {
    format!("hrrdarr_backup_{year}0101T000000Z_{random}.zip")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manual_and_scheduled_backups_publish_verified_archives_without_key_material()
-> Result<(), Error> {
    let files = Sandbox::new();
    let a = Instance::start(&files.db(), ApiLimits::default()).await;
    seed(&a.db).await;
    let provider = add_provider(&a.origin()).await;
    let sealed = ciphertext(&a.db, &provider).await;
    assert!(
        !contains(&sealed, SECRET.as_bytes()),
        "credentials are sealed at the source"
    );

    let (status, settings) = call(&a.origin(), "GET", "/api/v1/system/backup-settings", None).await;
    assert_eq!(status, 200);
    let folder = files.0.join("Backups");
    assert_eq!(settings["folder"], Value::Null);
    assert_eq!(settings["effective_folder"], folder.to_str().unwrap());
    assert_eq!(
        (
            settings["interval_days"].as_i64(),
            settings["retention_days"].as_i64()
        ),
        (Some(7), Some(28))
    );

    // A manual backup winning a due slot must not consume the scheduled backup.
    a.db.connect()
        .await?
        .execute("UPDATE backup_settings SET next_backup_at=1 WHERE id=1", ())
        .await?;
    let done = manual_backup(&a).await;
    assert_eq!(
        scalar(&a.db, "SELECT next_backup_at FROM backup_settings").await,
        1
    );
    let id = done["backup_id"].as_str().unwrap().to_owned();
    assert_eq!(done["pruned"], 0);
    let (status, page) = call(&a.origin(), "GET", "/api/v1/system/backups?limit=10", None).await;
    assert_eq!(status, 200);
    assert_eq!(page["total"], 1);
    assert_eq!(page["items"][0]["id"], id.as_str());
    assert_eq!(page["items"][0]["backup_type"], "manual");
    assert_eq!(page["items"][0]["name"], done["backup_name"]);
    assert_eq!(
        names_in(&folder.join(".staging")),
        Vec::<String>::new(),
        "staging is cleaned"
    );

    let bytes = download(&a.origin(), &id).await;
    assert_eq!(bytes.len() as i64, done["size_bytes"].as_i64().unwrap());
    // Secrets: plaintext and every encoding of the key are absent from both the compressed archive
    // and the extracted database. Reasoning for updating the ciphertext check from raw `&bytes` to
    // extracted `database`: #901 switches backups to deflate compression, so stored AEAD ciphertext
    // inside `database.db` is deflate-encoded on the wire and verified after decompression.
    assert!(!contains(&bytes, SECRET.as_bytes()));
    assert!(!contains(&bytes, KEY_HEX.as_bytes()));
    assert!(!contains(&bytes, KEY_HEX.to_uppercase().as_bytes()));
    assert!(!contains(&bytes, &[0x5a; 32]), "raw key bytes absent");
    let entries = unzip(&bytes);
    assert_eq!(
        entries.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
        ["manifest.json", "database.db"]
    );
    let manifest: Value = serde_json::from_slice(&entries[0].1).unwrap();
    let database = &entries[1].1;
    assert!(
        contains(database, &sealed),
        "encrypted credentials are retained as stored inside the archived database"
    );
    assert!(!contains(database, SECRET.as_bytes()));
    assert!(!contains(database, KEY_HEX.as_bytes()));
    assert!(
        bytes.len() < database.len(),
        "deflate-compressed backup archive ({}) should be smaller than uncompressed database ({})",
        bytes.len(),
        database.len()
    );
    assert_eq!(manifest["format"], 1);
    assert_eq!(manifest["backup_type"], "manual");
    assert_eq!(manifest["backend"], "local-libsql");
    assert_eq!(
        manifest["schema_version"],
        hrrdarr::db::latest_schema_version()
    );
    assert_eq!(
        manifest["migrations"].as_array().unwrap().len(),
        hrrdarr::db::latest_schema_version()
    );
    assert_eq!(manifest["migrations"][0]["name"], "prototype");
    assert_eq!(manifest["files"][0]["name"], "database.db");
    assert_eq!(manifest["files"][0]["size"], database.len());
    assert_eq!(manifest["files"][0]["sha256"], sha256(database));
    assert_eq!(manifest["secrets"]["key_included"], false);
    assert_eq!(manifest["secrets"]["encrypted_credentials"], 1);
    assert!(
        manifest["secrets"]["key_source"]
            .as_str()
            .unwrap()
            .contains("HRRDARR_PROVIDER_KEY")
    );
    assert!(
        manifest.to_string().contains("media files"),
        "excludes media"
    );
    // The archive carries the administrator's password hash; say so, since that is why
    // downloading or restoring one needs the signed-in operator.
    assert!(
        manifest["includes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i.as_str().unwrap().contains("Argon2 password hash")),
        "declares identity data"
    );
    let (status, detail) = call(
        &a.origin(),
        "GET",
        &format!("/api/v1/system/backups/{id}"),
        None,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(detail["manifest"], manifest);

    // The snapshot is a self-contained database holding both domains with colliding ids.
    let copy = files.0.join("extracted.db");
    std::fs::write(&copy, database)?;
    {
        let snapshot = libsql::Builder::new_local(&copy).build().await?;
        let c = snapshot.connect()?;
        let row = c.query("SELECT (SELECT title FROM series WHERE id=1),(SELECT title FROM episodes WHERE id=1),(SELECT m.title FROM movies v JOIN movie_metadata m ON m.id=v.metadata_id WHERE v.id=1),(SELECT path FROM episode_files WHERE id=7),(SELECT path FROM movie_files WHERE id=7)", ()).await?.next().await?.unwrap();
        assert_eq!(row.get::<String>(0)?, "Backup Harbor");
        assert_eq!(row.get::<String>(1)?, "Backup pilot");
        assert_eq!(row.get::<String>(2)?, "Backup Movie");
        assert!(row.get::<String>(3)?.ends_with("S01E01.mkv"));
        assert!(row.get::<String>(4)?.ends_with("movie.mkv"));
        let stored: Vec<u8> = c
            .query("SELECT credentials FROM providers", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get(0)?;
        assert_eq!(stored, sealed);
        let journal: String = c
            .query("PRAGMA journal_mode", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get(0)?;
        assert_eq!(
            journal, "delete",
            "self-contained rollback-journal snapshot"
        );
    }
    std::fs::remove_file(&copy)?;

    // Scheduled backup: the interval elapses, the worker enqueues and runs it, then retention
    // prunes only expired scheduled backups (manual ones are never pruned automatically).
    std::fs::write(
        folder.join("scheduled").join(old_name(2020, "0000aaaa")),
        b"expired scheduled",
    )
    .or_else(|_| {
        std::fs::create_dir(folder.join("scheduled"))?;
        std::fs::write(
            folder.join("scheduled").join(old_name(2020, "0000aaaa")),
            b"expired scheduled",
        )
    })?;
    std::fs::write(
        folder.join("manual").join(old_name(2020, "0000bbbb")),
        b"old manual",
    )?;
    std::fs::write(folder.join("scheduled").join("notes.txt"), b"not a backup")?;
    a.db.connect()
        .await?
        .execute("UPDATE backup_settings SET next_backup_at=1 WHERE id=1", ())
        .await?;
    let before = unix_now();
    assert!(a.driver.step().await.unwrap());
    let (_, commands) = call(&a.origin(), "GET", "/api/v1/system/backup-commands", None).await;
    // Creation times have second precision; a manual command in the same second may sort first.
    let scheduled: Vec<_> = commands["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|command| command["backup_type"] == "scheduled")
        .collect();
    assert_eq!(scheduled.len(), 1, "{commands}");
    let scheduled = scheduled[0];
    assert_eq!(scheduled["backup_type"], "scheduled", "{commands}");
    assert_eq!(scheduled["status"], "succeeded", "{scheduled}");
    assert_eq!(scheduled["pruned"], 1);
    let next = scalar(&a.db, "SELECT next_backup_at FROM backup_settings").await;
    assert!(
        next >= before + 7 * 86_400,
        "next scheduled slot is one interval later"
    );
    let scheduled_names = names_in(&folder.join("scheduled"));
    assert!(
        !scheduled_names.contains(&old_name(2020, "0000aaaa")),
        "expired scheduled pruned"
    );
    assert!(
        scheduled_names.contains(&"notes.txt".to_owned()),
        "foreign files are never pruned"
    );
    assert!(
        names_in(&folder.join("manual")).contains(&old_name(2020, "0000bbbb")),
        "manual kept"
    );
    let (_, typed) = call(
        &a.origin(),
        "GET",
        "/api/v1/system/backups?backup_type=scheduled",
        None,
    )
    .await;
    assert_eq!(typed["total"], 1);

    // A failure mid-archive publishes nothing and prunes nothing.
    std::fs::write(
        folder.join("scheduled").join(old_name(2021, "0000cccc")),
        b"expired again",
    )?;
    let listed = names_in(&folder.join("scheduled"));
    let failure = backup::create_backup(
        &a.db,
        BackupType::Scheduled,
        BackupLimits {
            max_archive_bytes: 64 * 1024,
            ..BackupLimits::command()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(failure.0, "backup_too_large");
    assert_eq!(
        names_in(&folder.join("scheduled")),
        listed,
        "nothing published or pruned"
    );
    assert_eq!(
        names_in(&folder.join(".staging")),
        Vec::<String>::new(),
        "partial archive removed"
    );
    // A snapshot that exceeds the database bound is refused before any copy is made.
    let failure = backup::create_backup(
        &a.db,
        BackupType::Manual,
        BackupLimits {
            max_database_bytes: 1024,
            ..BackupLimits::command()
        },
    )
    .await
    .unwrap_err();
    assert_eq!(failure.0, "backup_too_large");
    // Reasoning: this failure happens on the async path, where staging is removed on the
    // blocking pool without being awaited (so a stalled mount cannot block the request); the
    // removal is still required, just not before the call returns.
    let give_up = std::time::Instant::now() + Duration::from_secs(10);
    while !names_in(&folder.join(".staging")).is_empty() {
        assert!(std::time::Instant::now() < give_up, "staging removed");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Explicit delete removes exactly one archive.
    let (status, _) = call(
        &a.origin(),
        "DELETE",
        &format!("/api/v1/system/backups/{id}"),
        None,
    )
    .await;
    assert_eq!(status, 204);
    let (status, _) = call(
        &a.origin(),
        "DELETE",
        &format!("/api/v1/system/backups/{id}"),
        None,
    )
    .await;
    assert_eq!(status, 404);
    a.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_validate_folder_paths_and_move_publication() -> Result<(), Error> {
    let files = Sandbox::new();
    let a = Instance::start(&files.db(), ApiLimits::default()).await;
    seed(&a.db).await;
    let library_root = files.0.join("media");
    std::fs::create_dir(&library_root)?;
    a.db.connect()
        .await?
        .execute(
            "INSERT INTO root_folders(media_type,path) VALUES('tv',?1)",
            [library_root.to_str().unwrap()],
        )
        .await?;
    let update = |folder: Value, revision: i64| json!({"revision":revision,"folder":folder,"interval_days":3,"retention_days":10});
    for (folder, status, code) in [
        (json!("relative/backups"), 400, "invalid_backup_request"),
        (json!("/"), 400, "invalid_backup_request"),
        (
            json!(format!("{}/../escape", files.0.display())),
            400,
            "invalid_backup_request",
        ),
        (
            json!(library_root.join("Backups").to_str().unwrap()),
            409,
            "backup_folder_overlaps_library",
        ),
        (
            json!(files.0.to_str().unwrap()),
            409,
            "backup_folder_overlaps_library",
        ),
    ] {
        let (got, body) = call(
            &a.origin(),
            "PUT",
            "/api/v1/system/backup-settings",
            Some(update(folder.clone(), 1)),
        )
        .await;
        assert_eq!(
            (got, body["error"]["code"].as_str().unwrap_or("")),
            (status, code),
            "{folder}"
        );
    }
    // A path below a regular file can never be created.
    std::fs::write(files.0.join("plain-file"), b"x")?;
    let (got, body) = call(
        &a.origin(),
        "PUT",
        "/api/v1/system/backup-settings",
        Some(update(
            json!(files.0.join("plain-file/sub").to_str().unwrap()),
            1,
        )),
    )
    .await;
    assert_eq!(
        (got, body["error"]["code"].as_str().unwrap()),
        (422, "backup_folder_unwritable")
    );
    let (got, _) = call(
        &a.origin(),
        "PUT",
        "/api/v1/system/backup-settings",
        Some(json!({"revision":1,"interval_days":3,"retention_days":10})),
    )
    .await;
    assert_eq!(got, 400, "folder is required (null selects the default)");
    for (interval, retention) in [(0, 10), (8, 10), (3, 0), (3, 91)] {
        let (got, _) = call(&a.origin(), "PUT", "/api/v1/system/backup-settings", Some(json!({"revision":1,"folder":null,"interval_days":interval,"retention_days":retention}))).await;
        assert_eq!(got, 400, "{interval}/{retention}");
    }
    assert_eq!(
        scalar(&a.db, "SELECT revision FROM backup_settings").await,
        1,
        "rejections change nothing"
    );

    let custom = files.0.join("elsewhere").join("archives");
    let (got, saved) = call(
        &a.origin(),
        "PUT",
        "/api/v1/system/backup-settings",
        Some(update(json!(format!("{}/", custom.display())), 1)),
    )
    .await;
    assert_eq!(got, 200, "{saved}");
    assert_eq!(saved["revision"], 2);
    assert_eq!(saved["folder"], custom.to_str().unwrap());
    assert_eq!(saved["effective_folder"], custom.to_str().unwrap());
    assert!(saved["next_backup_at"].as_i64().unwrap() > unix_now() + 2 * 86_400);
    assert!(
        custom.is_dir() && names_in(&custom).is_empty(),
        "probe leaves nothing behind"
    );
    let (got, _) = call(
        &a.origin(),
        "PUT",
        "/api/v1/system/backup-settings",
        Some(update(Value::Null, 1)),
    )
    .await;
    assert_eq!(got, 409, "stale revision");
    let done = manual_backup(&a).await;
    assert_eq!(
        names_in(&custom.join("manual")),
        [done["backup_name"].as_str().unwrap().to_owned()]
    );
    // A library root added later under the folder makes backups refuse to write there.
    let nested = custom.join("tv-library");
    a.db.connect()
        .await?
        .execute(
            "INSERT INTO root_folders(media_type,path) VALUES('movies',?1)",
            [nested.to_str().unwrap()],
        )
        .await?;
    let failure = backup::create_backup(&a.db, BackupType::Manual, BackupLimits::command())
        .await
        .unwrap_err();
    assert_eq!(failure.0, "backup_folder_unsafe");
    a.stop().await;
    Ok(())
}

/// Every entry below `dir`, relative and sorted, without following symlinks.
fn tree(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            out.push(path.strip_prefix(dir).unwrap().display().to_string());
            if entry.file_type().unwrap().is_dir() {
                stack.push(path);
            }
        }
    }
    out.sort();
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn backup_folder_symlink_aliases_of_library_and_recycle_paths_are_refused()
-> Result<(), Error> {
    use std::os::unix::fs::symlink;
    let files = Sandbox::new();
    let a = Instance::start(&files.db(), ApiLimits::default()).await;
    // Compare against resolved locations even if the temp directory is itself a symlink.
    let base = std::fs::canonicalize(&files.0)?;
    let media = base.join("media");
    std::fs::create_dir_all(media.join("Show"))?;
    let real_movies = base.join("real-movies");
    std::fs::create_dir(&real_movies)?;
    // A root registered through a symlink: lexically unrelated to its real location.
    symlink(&real_movies, base.join("movies-link"))?;
    let bin = base.join("bin");
    std::fs::create_dir(&bin)?;
    let text = |p: &Path| p.to_str().unwrap().to_owned();
    let c = a.db.connect().await?;
    c.execute(
        "INSERT INTO root_folders(media_type,path) VALUES('tv',?1),('movies',?2)",
        [text(&media), text(&base.join("movies-link"))],
    )
    .await?;
    c.execute(
        "INSERT INTO series(id,tvdb_id,title,path,monitored) VALUES(1,4401,'Alias Show',?1,1)",
        [text(&media.join("Show"))],
    )
    .await?;
    // A series declared outside every root: only the series row protects it.
    let loose = base.join("loose/Standalone");
    std::fs::create_dir_all(&loose)?;
    c.execute(
        "INSERT INTO series(id,tvdb_id,title,path,monitored) VALUES(2,4402,'Loose Show',?1,1)",
        [text(&loose)],
    )
    .await?;
    assert_eq!(
        c.execute(
            "UPDATE recycle_bin_settings SET path=?1 WHERE media_type='movies'",
            [text(&bin)],
        )
        .await?,
        1
    );
    symlink(&media, base.join("alias-root"))?;
    symlink(media.join("Show"), base.join("alias-child"))?;
    symlink(&media, base.join("alias-parent"))?;
    std::fs::create_dir(base.join("links"))?;
    symlink(&base, base.join("links/top"))?;
    symlink(&bin, base.join("alias-bin"))?;
    symlink(media.join("future"), base.join("dangling"))?;
    symlink(&loose, base.join("alias-loose"))?;
    let protected = || vec![tree(&media), tree(&real_movies), tree(&bin), tree(&loose)];
    let before = protected();
    let update = |folder: &Path| json!({"revision":1,"folder":text(folder),"interval_days":3,"retention_days":10});
    for (folder, case) in [
        (base.join("alias-root"), "symlink to a root folder"),
        (
            base.join("alias-child"),
            "symlink to a series folder below a root",
        ),
        (
            base.join("alias-parent/new/backups"),
            "symlinked parent with a nonexistent suffix",
        ),
        (
            base.join("links/top"),
            "symlink to an ancestor of every root",
        ),
        (base.join("alias-bin"), "symlink to a recycle bin"),
        (
            base.join("real-movies/backups"),
            "real path below a root registered through a symlink",
        ),
        (base.join("dangling/x"), "dangling symlink into a root"),
        (
            base.join("alias-loose"),
            "symlink to a series folder outside every root",
        ),
    ] {
        let (got, body) = call(
            &a.origin(),
            "PUT",
            "/api/v1/system/backup-settings",
            Some(update(&folder)),
        )
        .await;
        assert_eq!(
            (got, body["error"]["code"].as_str().unwrap_or("")),
            (409, "backup_folder_overlaps_library"),
            "{case}"
        );
    }
    assert_eq!(
        protected(),
        before,
        "no probe, folder or archive was written into a protected tree"
    );
    assert!(!media.join("new").exists() && !media.join("future").exists());
    assert_eq!(
        scalar(&a.db, "SELECT revision FROM backup_settings").await,
        1,
        "rejections change nothing"
    );

    // A symlinked backup folder pointing outside every protected path remains supported.
    let external = base.join("external/archives");
    std::fs::create_dir_all(&external)?;
    let link = base.join("external-link");
    symlink(&external, &link)?;
    let (got, saved) = call(
        &a.origin(),
        "PUT",
        "/api/v1/system/backup-settings",
        Some(update(&link)),
    )
    .await;
    assert_eq!(got, 200, "{saved}");
    let done = manual_backup(&a).await;
    assert_eq!(
        names_in(&external.join("manual")),
        [done["backup_name"].as_str().unwrap().to_owned()]
    );
    // The same setting re-pointed into the library is refused before anything is created.
    std::fs::remove_file(&link)?;
    symlink(&media, &link)?;
    let failure = backup::create_backup(&a.db, BackupType::Manual, BackupLimits::command())
        .await
        .unwrap_err();
    assert_eq!(failure.0, "backup_folder_unsafe");
    assert_eq!(protected(), before);
    // The default folder (`Backups` beside the database) is checked at save time too, while
    // `null` is still what is stored.
    symlink(&media, files.0.join("Backups"))?;
    let (got, body) = call(
        &a.origin(),
        "PUT",
        "/api/v1/system/backup-settings",
        Some(json!({"revision":2,"folder":null,"interval_days":3,"retention_days":10})),
    )
    .await;
    assert_eq!(
        (got, body["error"]["code"].as_str().unwrap_or("")),
        (409, "backup_folder_overlaps_library"),
        "default folder aliasing a root"
    );
    std::fs::remove_file(files.0.join("Backups"))?;
    let (got, saved) = call(
        &a.origin(),
        "PUT",
        "/api/v1/system/backup-settings",
        Some(json!({"revision":2,"folder":null,"interval_days":3,"retention_days":10})),
    )
    .await;
    assert_eq!(got, 200, "{saved}");
    assert!(saved["folder"].is_null());
    assert!(
        !files.0.join("Backups").exists(),
        "the default is not probed at save"
    );
    assert_eq!(protected(), before);
    a.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn manifest_counts_import_list_credentials_and_refuses_a_failed_inventory()
-> Result<(), Error> {
    let files = Sandbox::new();
    let a = Instance::start(&files.db(), ApiLimits::default()).await;
    hrrdarr::quality_profiles::initialize_defaults(&a.db).await?;
    let list_root = files.0.join("list-root");
    std::fs::create_dir(&list_root)?;
    let c = a.db.connect().await?;
    c.execute(
        "INSERT INTO root_folders(media_type,path) VALUES('tv',?1)",
        [list_root.to_str().unwrap()],
    )
    .await?;
    let root = scalar(&a.db, "SELECT id FROM root_folders WHERE media_type='tv'").await;
    let profile = scalar(
        &a.db,
        "SELECT min(id) FROM quality_profiles WHERE media_type='tv'",
    )
    .await;
    let (status, created) = call(
        &a.origin(),
        "POST",
        "/api/v1/importlist",
        Some(
            json!({"name":"Backup list","implementation":"custom","media_type":"tv",
            "quality_profile_id":profile,"root_folder_id":root,
            "settings":{"url":"http://127.0.0.1:9/not-contacted.json"},
            "secrets":{"bearer_token":LIST_SECRET},"tag_ids":[]}),
        ),
    )
    .await;
    assert_eq!(status, 201, "list created");
    let list = created["id"].as_str().unwrap().to_owned();
    let sealed: Vec<u8> = c
        .query("SELECT credentials FROM import_lists WHERE id=?1", [list])
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert!(
        !contains(&sealed, LIST_SECRET.as_bytes()),
        "list secrets are sealed at the source"
    );
    assert_eq!(
        scalar(
            &a.db,
            "SELECT (SELECT count(*) FROM providers WHERE credentials IS NOT NULL)+(SELECT count(*) FROM notifications WHERE credentials IS NOT NULL)"
        )
        .await,
        0,
        "an import-list-only installation"
    );
    let archived = |done: Value| {
        let origin = a.origin();
        async move {
            let bytes = download(&origin, done["backup_id"].as_str().unwrap()).await;
            let entries = unzip(&bytes);
            let manifest: Value = serde_json::from_slice(&entries[0].1).unwrap();
            let database = entries[1].1.clone();
            (bytes, database, manifest)
        }
    };
    let (bytes, database, manifest) = archived(manual_backup(&a).await).await;
    assert_eq!(manifest["secrets"]["encrypted_credentials"], 1);
    // Reasoning: #901 deflate-compresses backup archives, so stored AEAD ciphertext is verified in
    // the extracted `database.db` while plaintext secrets and keys stay absent from both wire and DB.
    assert!(contains(&database, &sealed), "list ciphertext retained");
    assert!(!contains(&bytes, LIST_SECRET.as_bytes()));
    assert!(!contains(&database, LIST_SECRET.as_bytes()));
    assert!(!contains(&bytes, KEY_HEX.as_bytes()));
    assert!(!contains(&database, KEY_HEX.as_bytes()));
    // Mixed: a provider credential is counted alongside the list.
    let provider = add_provider(&a.origin()).await;
    let (bytes, database, manifest) = archived(manual_backup(&a).await).await;
    assert_eq!(manifest["secrets"]["encrypted_credentials"], 2);
    assert!(
        contains(&database, &sealed) && contains(&database, &ciphertext(&a.db, &provider).await)
    );
    assert!(!contains(&bytes, LIST_SECRET.as_bytes()) && !contains(&bytes, SECRET.as_bytes()));
    assert!(
        !contains(&database, LIST_SECRET.as_bytes()) && !contains(&database, SECRET.as_bytes())
    );

    // Injected inventory failure: a snapshot that passes integrity and history checks but whose
    // list credentials cannot be read must not publish a manifest claiming any count.
    let crafted = files.0.join("crafted");
    std::fs::create_dir(&crafted)?;
    let snapshot = crafted.join("database.db");
    c.execute(
        &format!(
            "VACUUM INTO '{}'",
            snapshot.to_str().unwrap().replace('\'', "''")
        ),
        (),
    )
    .await?;
    let rename = |from: &'static str, to: &'static str| {
        let snapshot = snapshot.clone();
        async move {
            let raw = libsql::Builder::new_local(&snapshot).build().await.unwrap();
            raw.connect()
                .unwrap()
                .execute(
                    &format!("ALTER TABLE import_lists RENAME COLUMN {from} TO {to}"),
                    (),
                )
                .await
                .unwrap();
        }
    };
    rename("credentials", "sealed_elsewhere").await;
    let failure = backup::publish_update(&a.db, &crafted).await.unwrap_err();
    assert_eq!(failure.0, "snapshot_invalid");
    let updates = files.0.join("Backups/update");
    assert_eq!(
        names_in(&updates),
        Vec::<String>::new(),
        "nothing published"
    );
    // Control: the same snapshot with a readable column publishes with the full count.
    rename("sealed_elsewhere", "credentials").await;
    let published = backup::publish_update(&a.db, &crafted).await.unwrap();
    assert_eq!(names_in(&updates), [published.backup.name.clone()]);
    let (_, detail) = call(
        &a.origin(),
        "GET",
        &format!("/api/v1/system/backups/{}", published.backup.id),
        None,
    )
    .await;
    assert_eq!(detail["manifest"]["secrets"]["encrypted_credentials"], 2);
    a.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_refuses_corrupt_tampered_newer_and_traversal_inputs_without_live_change()
-> Result<(), Error> {
    let files = Sandbox::new();
    let a = Instance::start(
        &files.db(),
        ApiLimits {
            max_upload_bytes: 32 * 1024 * 1024,
            ..ApiLimits::default()
        },
    )
    .await;
    seed(&a.db).await;
    add_provider(&a.origin()).await;
    let done = manual_backup(&a).await;
    let id = done["backup_id"].as_str().unwrap().to_owned();
    let good = download(&a.origin(), &id).await;
    let entries = unzip(&good);
    let manifest: Value = serde_json::from_slice(&entries[0].1).unwrap();
    let database = entries[1].1.clone();

    let edited_db = |sql: &str| {
        let sql = sql.to_owned();
        let path = files.0.join(format!("edit-{}.db", uuid::Uuid::new_v4()));
        let database = database.clone();
        async move {
            std::fs::write(&path, &database).unwrap();
            {
                let copy = libsql::Builder::new_local(&path).build().await.unwrap();
                copy.connect().unwrap().execute_batch(&sql).await.unwrap();
            }
            let bytes = std::fs::read(&path).unwrap();
            std::fs::remove_file(&path).unwrap();
            bytes
        }
    };
    let with_manifest = |db: &[u8], edit: &dyn Fn(&mut Value)| {
        let mut m = manifest.clone();
        m["files"][0]["sha256"] = json!(sha256(db));
        m["files"][0]["size"] = json!(db.len());
        edit(&mut m);
        zip(&[
            ("manifest.json", &serde_json::to_vec(&m).unwrap()),
            ("database.db", db),
        ])
    };
    // Rebuilding the untouched archive with the independent writer is accepted structurally;
    // it is used below only as a control.
    let control = with_manifest(&database, &|_| {});
    let orphan = edited_db("PRAGMA foreign_keys=OFF; INSERT INTO episodes(id,series_id,season,number,title) VALUES(99,999,1,1,'orphan');").await;
    // Exceed every supported lineage, including the longer legacy ledger.
    let future = edited_db(&format!("INSERT INTO schema_migrations(version,name,checksum,sql) VALUES({},'future','unknown','unknown');",hrrdarr::db::max_schema_version()+1)).await;
    let mut flipped = good.clone();
    let middle = good.len() / 2;
    flipped[middle] ^= 0xff;
    let mut stale_sha = manifest.clone();
    stale_sha["files"][0]["sha256"] = json!("0".repeat(64));
    let stale = zip(&[
        ("manifest.json", &serde_json::to_vec(&stale_sha).unwrap()),
        ("database.db", &database),
    ]);
    let cases: Vec<(&str, Vec<u8>, &str, u16, &str)> = vec![
        (
            "garbage",
            b"definitely not an archive".to_vec(),
            "application/zip",
            422,
            "backup_archive_invalid",
        ),
        (
            "empty",
            Vec::new(),
            "application/zip",
            422,
            "backup_archive_invalid",
        ),
        (
            "truncated",
            good[..good.len() - 100].to_vec(),
            "application/zip",
            422,
            "backup_archive_invalid",
        ),
        (
            "flipped byte",
            flipped,
            "application/zip",
            422,
            "backup_archive_invalid",
        ),
        (
            "stale manifest checksum",
            stale,
            "application/zip",
            422,
            "backup_checksum_mismatch",
        ),
        (
            "foreign key corruption",
            with_manifest(&orphan, &|_| {}),
            "application/zip",
            422,
            "backup_integrity_failed",
        ),
        (
            "newer database history",
            with_manifest(&future, &|_| {}),
            "application/zip",
            422,
            "backup_schema_unsupported",
        ),
        (
            "newer manifest schema",
            with_manifest(&database, &|m| {
                // A version above the fresh ledger may still belong to the legacy lineage.
                m["schema_version"] = json!(hrrdarr::db::max_schema_version() + 1);
                m["migrations"].as_array_mut().unwrap().push(json!({"version":hrrdarr::db::max_schema_version()+1,"name":"future","checksum":"0"}));
            }),
            "application/zip",
            422,
            "backup_schema_unsupported",
        ),
        (
            "altered migration checksum",
            with_manifest(&database, &|m| {
                m["migrations"][3]["checksum"] = json!("0".repeat(64))
            }),
            "application/zip",
            422,
            "backup_history_mismatch",
        ),
        (
            "manifest claims key material",
            with_manifest(&database, &|m| m["secrets"]["key_included"] = json!(true)),
            "application/zip",
            422,
            "backup_archive_invalid",
        ),
        (
            "traversal entry",
            zip(&[
                ("manifest.json", &entries[0].1),
                ("../escape.db", &database),
            ]),
            "application/zip",
            422,
            "backup_archive_invalid",
        ),
        (
            "extra entry",
            zip(&[
                ("manifest.json", &entries[0].1),
                ("database.db", &database),
                ("extra", b"x"),
            ]),
            "application/zip",
            422,
            "backup_archive_invalid",
        ),
        (
            "wrong media type",
            // Refused from the headers before any body byte is read; a small body keeps the
            // client from racing the early response with a broken pipe.
            b"PK".to_vec(),
            "text/plain",
            415,
            "backup_upload_unsupported",
        ),
    ];
    for (label, bytes, content_type, status, code) in cases {
        let (got, body) = upload(&a.origin(), bytes, content_type).await;
        assert_eq!(
            (got, body["error"]["code"].as_str().unwrap_or("")),
            (status, code),
            "{label}: {body}"
        );
        let (_, pending) = call(&a.origin(), "GET", "/api/v1/system/restore", None).await;
        assert_eq!(pending["pending"], Value::Null, "{label}: nothing staged");
        // The permanent lock is ownership metadata, not leaked staging data.
        let leftovers: Vec<String> = names_in(&files.0)
            .into_iter()
            .filter(|n| n.contains(".restore-") && n != ".library.db.restore-lock")
            .collect();
        assert!(
            leftovers.is_empty(),
            "{label}: staging cleaned {leftovers:?}"
        );
        assert!(
            !files.0.join("escape.db").exists() && !std::env::temp_dir().join("escape.db").exists()
        );
        assert_eq!(
            scalar(&a.db, "SELECT count(*) FROM series").await,
            1,
            "{label}: live data unchanged"
        );
    }
    // A declared length over the bound is refused before any byte is read or staged. (The
    // streamed bound for undeclared lengths is covered by the restore unit test.)
    let declared = raw_with(
        a.addr,
        "POST /api/v1/system/restore/upload HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/zip\r\nContent-Length: 34359738368\r\nConnection: close\r\n\r\n".to_owned(),
    )
    .await;
    assert_eq!(declared, 413);
    // The stable lock intentionally survives; only unpublished restore data must be cleaned.
    assert!(
        names_in(&files.0)
            .iter()
            .all(|n| !n.contains(".restore-") || n == ".library.db.restore-lock")
    );
    // The independently rebuilt archive is accepted, proving the cases above fail for the
    // tampering, not for the rebuild; it is cancelled explicitly.
    let (got, staged) = upload(&a.origin(), control, "application/zip").await;
    assert_eq!(got, 202, "{staged}");
    assert_eq!(staged["source"], "upload");
    assert_eq!(staged["restart_required"], true);
    let (got, _) = call(&a.origin(), "DELETE", "/api/v1/system/restore", None).await;
    assert_eq!(got, 204);
    let (got, _) = call(&a.origin(), "DELETE", "/api/v1/system/restore", None).await;
    assert_eq!(got, 404);

    // Path traversal and path-shaped ids never resolve outside the listed archives.
    let unknown = "0123456789abcdef0123456789abcdef";
    for (method, path, status) in [
        (
            "GET",
            "/api/v1/system/backups/..%2F..%2Flibrary.db/download".to_owned(),
            400,
        ),
        (
            "GET",
            "/api/v1/system/backups/%2e%2e/download".to_owned(),
            400,
        ),
        (
            "GET",
            "/api/v1/system/backups/..%2f..%2f..%2fetc%2fpasswd".to_owned(),
            400,
        ),
        (
            "DELETE",
            "/api/v1/system/backups/..%2Flibrary.db".to_owned(),
            400,
        ),
        (
            "POST",
            "/api/v1/system/backups/..%2F..%2Flibrary.db/restore".to_owned(),
            400,
        ),
        (
            "GET",
            format!("/api/v1/system/backups/{}/download", id.to_uppercase()),
            400,
        ),
        (
            "GET",
            format!("/api/v1/system/backups/{unknown}/download"),
            404,
        ),
        (
            "POST",
            format!("/api/v1/system/backups/{unknown}/restore"),
            404,
        ),
        ("DELETE", format!("/api/v1/system/backups/{unknown}"), 404),
    ] {
        assert_eq!(raw(a.addr, method, &path).await, status, "{method} {path}");
    }
    // A symlink planted with a backup-shaped name is neither listed nor served.
    let planted = old_name(2030, "0000dddd");
    std::os::unix::fs::symlink(files.db(), files.0.join("Backups/manual").join(&planted))?;
    let (_, page) = call(&a.origin(), "GET", "/api/v1/system/backups", None).await;
    assert_eq!(page["total"], 1, "{page}");
    assert!(!page.to_string().contains(&planted));
    assert!(files.db().exists(), "symlink target untouched");
    a.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restore_by_id_applies_on_restart_retains_original_and_resumes_or_quarantines()
-> Result<(), Error> {
    let files = Sandbox::new();
    let a = Instance::start(&files.db(), ApiLimits::default()).await;
    seed(&a.db).await;
    let id = manual_backup(&a).await["backup_id"]
        .as_str()
        .unwrap()
        .to_owned();
    a.db.connect()
        .await?
        .execute(
            "INSERT INTO series(id,title,path) VALUES(2,'After backup','/fictional/tv/After')",
            (),
        )
        .await?;
    let restore = format!("/api/v1/system/backups/{id}/restore");
    let (got, staged) = call(&a.origin(), "POST", &restore, None).await;
    assert_eq!(got, 202, "{staged}");
    assert_eq!(
        (staged["source"].as_str(), staged["backup_id"].as_str()),
        (Some("backup"), Some(id.as_str()))
    );
    assert_eq!(
        staged["schema_version"],
        hrrdarr::db::latest_schema_version()
    );
    let (got, body) = call(&a.origin(), "POST", &restore, None).await;
    assert_eq!(
        (got, body["error"]["code"].as_str().unwrap()),
        (409, "restore_already_pending")
    );
    let (_, pending) = call(&a.origin(), "GET", "/api/v1/system/restore", None).await;
    assert_eq!(pending["pending"]["backup_id"], id.as_str());
    assert_eq!(
        scalar(&a.db, "SELECT count(*) FROM series").await,
        2,
        "nothing applied while running"
    );
    a.stop().await;

    let base = ".library.db";
    let originals = |dir: &Path| -> Vec<PathBuf> {
        names_in(dir)
            .into_iter()
            .filter(|n| n.starts_with(&format!("{base}.restore-original-")))
            .map(|n| dir.join(n))
            .collect()
    };
    // Applied before open: live now matches the backup; the replaced database is retained.
    let outcome = backup::apply_pending_restore(&files.db()).await?;
    let RestoreOutcome::Applied { original } = outcome else {
        panic!("{outcome:?}")
    };
    assert_eq!(originals(&files.0), [original.clone()]);
    assert!(original.join("database.db").is_file());
    assert!(original.join("restore-applied.json").is_file());
    assert!(!files.0.join(format!("{base}.restore-pending")).exists());
    assert_eq!(
        backup::apply_pending_restore(&files.db()).await?,
        RestoreOutcome::None,
        "consumed once"
    );
    {
        let db = Database::open_local(files.db()).await?;
        assert_eq!(scalar(&db, "SELECT count(*) FROM series").await, 1);
        assert_eq!(
            scalar(&db, "SELECT count(*) FROM movies WHERE id=1").await,
            1
        );
        // This was 1 running row, which recovery then called an interrupted backup (#303). The
        // archive proves its own command succeeded, so staging the restore records that.
        assert_eq!(
            scalar(
                &db,
                "SELECT count(*) FROM backup_commands WHERE status='running'"
            )
            .await,
            0
        );
        assert_eq!(
            scalar(
                &db,
                &format!("SELECT count(*) FROM backup_commands WHERE status='succeeded' AND backup_id='{id}' AND backup_name IS NOT NULL AND size_bytes>0")
            )
            .await,
            1
        );
    }
    {
        // The retained original is a recoverable database with the post-backup change.
        let kept = libsql::Builder::new_local(original.join("database.db"))
            .build()
            .await?;
        let n: i64 = kept
            .connect()?
            .query("SELECT count(*) FROM series WHERE id=2", ())
            .await?
            .next()
            .await?
            .unwrap()
            .get(0)?;
        assert_eq!(n, 1);
    }

    // Resume: an apply interrupted after the live database was moved aside finishes using the
    // recorded original directory instead of creating another one.
    let a = Instance::start(&files.db(), ApiLimits::default()).await;
    // Was 1 while the snapshot's own command was still restored as running.
    assert_eq!(
        scalar(
            &a.db,
            "SELECT count(*) FROM backup_commands WHERE status='failed'"
        )
        .await,
        0
    );
    let (_, commands) = call(
        &a.origin(),
        "GET",
        "/api/v1/system/backup-commands?limit=1",
        None,
    )
    .await;
    assert_eq!(commands["items"][0]["status"], "succeeded", "{commands}");
    assert_eq!(commands["items"][0]["backup_id"], id.as_str());
    a.db.connect()
        .await?
        .execute(
            "INSERT INTO series(id,title,path) VALUES(3,'Second change','/fictional/tv/Second')",
            (),
        )
        .await?;
    let (got, _) = call(&a.origin(), "POST", &restore, None).await;
    assert_eq!(got, 202);
    a.stop().await;
    let pending_dir = files.0.join(format!("{base}.restore-pending"));
    let interrupted = files
        .0
        .join(format!("{base}.restore-original-19700101T000000Z-0000eeee"));
    std::fs::create_dir(&interrupted)?;
    std::fs::write(
        pending_dir.join("original"),
        interrupted.file_name().unwrap().to_str().unwrap(),
    )?;
    for suffix in ["", "-wal", "-shm"] {
        let from = files.0.join(format!("library.db{suffix}"));
        if from.exists() {
            std::fs::rename(&from, interrupted.join(format!("database.db{suffix}")))?;
        }
    }
    assert!(
        !files.db().exists(),
        "simulated crash: live database moved, candidate not installed"
    );
    assert_eq!(
        backup::apply_pending_restore(&files.db()).await?,
        RestoreOutcome::Applied {
            original: interrupted.clone()
        }
    );
    assert_eq!(
        originals(&files.0).len(),
        2,
        "no extra original created on resume"
    );
    {
        let db = Database::open_local(files.db()).await?;
        assert_eq!(scalar(&db, "SELECT count(*) FROM series").await, 1);
    }

    // Quarantine: a staged candidate that changed after validation is never applied.
    let a = Instance::start(&files.db(), ApiLimits::default()).await;
    a.db.connect()
        .await?
        .execute(
            "INSERT INTO series(id,title,path) VALUES(4,'Kept live','/fictional/tv/Kept')",
            (),
        )
        .await?;
    let (got, _) = call(&a.origin(), "POST", &restore, None).await;
    assert_eq!(got, 202);
    a.stop().await;
    std::fs::OpenOptions::new()
        .append(true)
        .open(pending_dir.join("database.db"))?
        .write_all(b"tamper")?;
    let outcome = backup::apply_pending_restore(&files.db()).await?;
    let RestoreOutcome::Rejected {
        quarantined,
        reason,
    } = outcome
    else {
        panic!("{outcome:?}")
    };
    assert_eq!(reason, "staged_checksum_mismatch");
    assert!(quarantined.join("database.db").is_file());
    assert!(!pending_dir.exists());
    let db = Database::open_local(files.db()).await?;
    assert_eq!(
        scalar(&db, "SELECT count(*) FROM series WHERE id=4").await,
        1,
        "live database unchanged"
    );
    // A live owner blocks apply; a pending directory without its database is set aside.
    std::fs::create_dir(&pending_dir)?;
    std::fs::copy(
        quarantined.join("restore.json"),
        pending_dir.join("restore.json"),
    )?;
    assert!(
        backup::apply_pending_restore(&files.db()).await.is_err(),
        "owned database is never moved"
    );
    drop(db);
    let outcome = backup::apply_pending_restore(&files.db()).await?;
    assert!(
        matches!(
            outcome,
            RestoreOutcome::Rejected {
                reason: "staged_database_missing",
                ..
            }
        ),
        "{outcome:?}"
    );
    assert!(!pending_dir.exists() && files.db().is_file());
    Ok(())
}

#[tokio::test]
async fn restored_scheduled_backup_is_recorded_as_succeeded_and_not_repeated() -> Result<(), Error>
{
    let files = Sandbox::new();
    let a = Instance::start(&files.db(), ApiLimits::default()).await;
    a.db.connect()
        .await?
        .execute("UPDATE backup_settings SET next_backup_at=1 WHERE id=1", ())
        .await?;
    assert!(a.driver.step().await.unwrap());
    let (_, listed) = call(&a.origin(), "GET", "/api/v1/system/backups", None).await;
    assert_eq!(listed["items"][0]["backup_type"], "scheduled", "{listed}");
    let id = listed["items"][0]["id"].as_str().unwrap().to_owned();
    let restore = format!("/api/v1/system/backups/{id}/restore");
    let (got, staged) = call(&a.origin(), "POST", &restore, None).await;
    assert_eq!(got, 202, "{staged}");
    a.stop().await;
    assert!(matches!(
        backup::apply_pending_restore(&files.db()).await?,
        RestoreOutcome::Applied { .. }
    ));
    {
        let db = Database::open_local(files.db()).await?;
        assert_eq!(
            scalar(
                &db,
                "SELECT count(*) FROM backup_settings WHERE next_backup_at IS NULL"
            )
            .await,
            1,
            "the next backup is dated from the restart"
        );
    }
    let before = unix_now();
    let a = Instance::start(&files.db(), ApiLimits::default()).await;
    a.driver.step().await.unwrap();
    // No duplicate alone could also mean the scheduler stopped after restore.
    let scheduled_from = scalar(
        &a.db,
        "SELECT next_backup_at - interval_days * 86400 FROM backup_settings",
    )
    .await;
    assert!((before..=unix_now()).contains(&scheduled_from));
    let (_, commands) = call(&a.origin(), "GET", "/api/v1/system/backup-commands", None).await;
    assert_eq!(commands["total"], 1, "{commands}");
    assert_eq!(commands["items"][0]["status"], "succeeded", "{commands}");
    assert_eq!(commands["items"][0]["backup_id"], id.as_str());
    a.stop().await;
    Ok(())
}

// ---- Isolated instance B: the real binary on a fresh data directory ----
struct Process {
    child: std::process::Child,
    output: PathBuf,
}
impl Process {
    fn spawn(directory: &Path, run: u32) -> Self {
        let output = directory.join(format!("output-{run}"));
        let file = std::fs::File::create(&output).unwrap();
        let child = std::process::Command::new(env!("CARGO_BIN_EXE_hrrdarr"))
            .env_clear()
            .env("SQLITE_TMPDIR", directory)
            .env("HRRDARR_DATABASE_PATH", directory.join("instance.db"))
            .env("HRRDARR_BIND", "127.0.0.1:0")
            .env("HRRDARR_PROVIDER_KEY", KEY_HEX)
            .current_dir(directory)
            .stdout(file.try_clone().unwrap())
            .stderr(file)
            .spawn()
            .unwrap();
        Self { child, output }
    }
    fn output(&self) -> String {
        std::fs::read_to_string(&self.output).unwrap_or_default()
    }
    async fn ready(&mut self) -> String {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            assert!(
                self.child.try_wait().unwrap().is_none(),
                "exited: {}",
                self.output()
            );
            if let Some(origin) = self
                .output()
                .lines()
                .find_map(|l| l.strip_prefix("hrrdarr listening on "))
                .map(str::to_owned)
            {
                if client()
                    .get(format!("{origin}/api/v1/system/backup-settings"))
                    .send()
                    .await
                    .is_ok()
                {
                    return origin;
                }
            }
            assert!(
                Instant::now() < deadline,
                "startup timeout: {}",
                self.output()
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    fn stop(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uploaded_backup_restores_into_an_isolated_binary_instance_on_restart() -> Result<(), Error>
{
    restore_uploaded_backup(false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uploaded_backup_rewrites_an_interrupted_original_marker_and_applies_once()
-> Result<(), Error> {
    restore_uploaded_backup(true).await
}

async fn stage_uploaded_backup(dir: &Path) -> (String, Vec<u8>, Value) {
    let source = Sandbox::new();
    let a = Instance::start(&source.db(), ApiLimits::default()).await;
    seed(&a.db).await;
    let provider = add_provider(&a.origin()).await;
    let sealed = ciphertext(&a.db, &provider).await;
    let id = manual_backup(&a).await["backup_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let archive = download(&a.origin(), &id).await;
    a.stop().await;

    let mut b = Process::spawn(dir, 1);
    let origin = b.ready().await;
    let (_, series) = call(&origin, "GET", "/api/v1/tv/series", None).await;
    assert_eq!(series["total"], 0, "fresh isolated instance");
    let (got, staged) = upload(&origin, archive, "application/zip").await;
    assert_eq!(got, 202, "{staged}");
    assert_eq!(staged["restart_required"], true);
    let (_, still) = call(&origin, "GET", "/api/v1/tv/series", None).await;
    assert_eq!(still["total"], 0, "restore applies only on restart");
    b.stop();
    (provider, sealed, staged)
}

fn instance_originals(dir: &Path) -> Vec<String> {
    names_in(dir)
        .into_iter()
        .filter(|n| n.starts_with(".instance.db.restore-original-"))
        .collect()
}

// A killed binary can leave committed data in the WAL, not just the main database.
fn database_digests(dir: &Path, name: &str) -> [Option<String>; 4] {
    ["", "-wal", "-shm", "-journal"].map(|suffix| {
        let path = dir.join(format!("{name}{suffix}"));
        if !suffix.is_empty() && !path.try_exists().unwrap() {
            return None;
        }
        Some(sha256(&std::fs::read(path).unwrap()))
    })
}

async fn expect_restore_refusal(dir: &Path, run: u32) -> Result<(), Error> {
    let mut b = Process::spawn(dir, run);
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(status) = b.child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline || b.output().contains("hrrdarr listening on ") {
            return Err(format!("expected startup refusal: {}", b.output()).into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let output = b.output();
    let event: Value = serde_json::from_str(output.trim())?;
    if status.success() || event["event"] != "process_failed" || event["phase"] != "backup_restore"
    {
        return Err(format!("unexpected startup outcome {status}: {output}").into());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uploaded_backup_refuses_nonregular_partial_markers_before_replacement() -> Result<(), Error>
{
    let isolated = Sandbox::new();
    let dir = &isolated.0;
    stage_uploaded_backup(dir).await;
    let pending = dir.join(".instance.db.restore-pending");
    let partial = pending.join("original.partial");
    let target = dir.join("unrelated");
    std::fs::write(&target, b"keep me")?;
    let snapshot = || {
        assert!(instance_originals(dir).is_empty());
        assert!(!pending.join("original").try_exists().unwrap());
        (
            database_digests(dir, "instance.db"),
            database_digests(&pending, "database.db"),
            std::fs::read(pending.join("restore.json")).unwrap(),
        )
    };
    let before = snapshot();
    std::os::unix::fs::symlink(&target, &partial)?;
    expect_restore_refusal(dir, 2).await?;
    assert_eq!(snapshot(), before);
    assert_eq!(std::fs::read_link(&partial)?, target);
    assert_eq!(std::fs::read(&target)?, b"keep me");

    std::fs::remove_file(&partial)?;
    std::fs::create_dir(&partial)?;
    expect_restore_refusal(dir, 3).await?;
    assert_eq!(snapshot(), before);
    assert!(std::fs::symlink_metadata(&partial)?.is_dir());
    Ok(())
}

async fn restore_uploaded_backup(interrupted: bool) -> Result<(), Error> {
    use std::os::unix::fs::PermissionsExt;

    let isolated = Sandbox::new();
    let dir = &isolated.0;
    let (provider, sealed, staged) = stage_uploaded_backup(dir).await;
    let live = database_digests(dir, "instance.db");
    let pending = dir.join(".instance.db.restore-pending");
    let mut recorded = None;
    if interrupted {
        let partial = pending.join("original.partial");
        std::fs::write(&partial, b".instance.db.restore-orig")?;
        // Leave pending writable, but stop apply at creation of the retention directory.
        // This exposes the rewritten marker before a successful startup consumes it.
        std::fs::File::create(dir.join("output-2"))?;
        let permissions = std::fs::metadata(dir)?.permissions();
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o500))?;
        // Some execution identities can still create directories at 0500. In that
        // case exercise recovery from the partial marker without claiming a second stop.
        let probe = dir.join("retention-probe");
        let created = std::fs::create_dir(&probe);
        let denied = matches!(&created, Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied);
        let refusal = if denied {
            expect_restore_refusal(dir, 2).await
        } else {
            Ok(())
        };
        std::fs::set_permissions(dir, permissions)?;
        refusal?;
        if denied {
            assert!(!partial.try_exists()?);
            let name = std::fs::read_to_string(pending.join("original"))?;
            assert!(name.starts_with(".instance.db.restore-original-"));
            recorded = Some(name);
        } else {
            created?;
            std::fs::remove_dir(probe)?;
            assert_eq!(std::fs::read(&partial)?, b".instance.db.restore-orig");
        }
        assert!(instance_originals(dir).is_empty());
        assert_eq!(database_digests(dir, "instance.db"), live);
    }

    let first = if interrupted { 3 } else { 2 };
    for run in [first, first + 1] {
        let mut b = Process::spawn(dir, run);
        let origin = b.ready().await;
        let output = b.output();
        assert_eq!(
            output.matches("event=backup_restore_applied").count(),
            usize::from(run == first),
            "{output}"
        );
        let originals = instance_originals(dir);
        assert_eq!(originals.len(), 1);
        let name = recorded.get_or_insert_with(|| originals[0].clone());
        assert_eq!(originals[0], *name, "reuse the published original");
        if run == first {
            assert!(output.contains(&format!("event=backup_restore_applied original={name}")));
        }
        let original = dir.join(&originals[0]);
        assert_eq!(database_digests(&original, "database.db"), live);
        let applied = std::fs::read(original.join("restore-applied.json"))?;
        assert_eq!(serde_json::from_slice::<Value>(&applied)?, staged);
        assert!(!pending.try_exists()?);
        assert_uploaded_library(&origin, &provider).await;
        // The archive is not listed here, so its own command is absent rather than "interrupted".
        let (_, commands) = call(&origin, "GET", "/api/v1/system/backup-commands", None).await;
        assert_eq!(commands["total"], 0, "{commands}");
        b.stop();
    }

    // Credentials arrive as the same ciphertext; the key only ever came from the environment.
    let restored = libsql::Builder::new_local(dir.join("instance.db"))
        .build()
        .await?;
    let stored: Vec<u8> = restored
        .connect()?
        .query("SELECT credentials FROM providers WHERE id=?1", [provider])
        .await?
        .next()
        .await?
        .unwrap()
        .get(0)?;
    assert!(!contains(&sealed, SECRET.as_bytes()));
    assert_eq!(stored, sealed);
    Ok(())
}

async fn assert_uploaded_library(origin: &str, provider: &str) {
    let (_, series) = call(origin, "GET", "/api/v1/tv/series", None).await;
    assert_eq!(series["total"], 1, "{series}");
    assert_eq!(series["items"][0]["title"], "Backup Harbor");
    assert_eq!(series["items"][0]["id"], 1);
    let (_, movies) = call(origin, "GET", "/api/v1/movies", None).await;
    assert_eq!(movies["total"], 1, "{movies}");
    let (status, movie) = call(origin, "GET", "/api/v1/movies/1", None).await;
    assert_eq!(status, 200, "{movie}");
    assert_eq!(
        (movie["title"].as_str(), movie["media_type"].as_str()),
        (Some("Backup Movie"), Some("movies"))
    );
    let (status, episode) = call(origin, "GET", "/api/v1/episodes/1", None).await;
    assert_eq!(status, 200, "{episode}");
    assert_eq!(episode["title"], "Backup pilot");
    for domain in ["tv", "movies"] {
        let path = format!("/api/v1/providers?media_type={domain}");
        let (_, providers) = call(origin, "GET", &path, None).await;
        assert_eq!(providers["total"], 1, "{providers}");
        assert_eq!(providers["items"][0]["id"], provider);
        assert_eq!(providers["items"][0]["has_credentials"], true);
        assert!(!providers.to_string().contains(SECRET));
    }
    let (status, pending) = call(origin, "GET", "/api/v1/system/restore", None).await;
    assert_eq!(status, 200, "{pending}");
    assert_eq!(pending, json!({"pending":null}));
}

/// Update backups: an upgrade publishes the pre-migration snapshot as a typed `update` archive;
/// restoring that older-schema archive is accepted and migrates again on the next start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upgrade_publishes_an_update_backup_that_restores_and_remigrates() -> Result<(), Error> {
    let files = Sandbox::new();
    let path = files.0.join("instance.db");
    {
        let db = Database::open_local(&path).await?;
        seed(&db).await;
        let c = db.connect().await?;
        let (version, name): (i64, String) = {
            let row = c
                .query(
                    "SELECT version,name FROM schema_migrations ORDER BY version DESC LIMIT 1",
                    (),
                )
                .await?
                .next()
                .await?
                .unwrap();
            (row.get(0)?, row.get(1)?)
        };
        // Reasoning: undoing only the latest migration reconstructs the preceding schema while
        // retaining the backup engine under test. The fixture used to hard-code the receipt
        // migration as latest, so 0092 (download_client_capacity) broke it; each new migration
        // now adds the SQL that removes its own objects here.
        let previous_bounds;
        let previous_scan_transition;
        let previous_ownership;
        let previous_identity;
        let previous_placement;
        let previous_detail_facts;
        let previous_episode_file_delete;
        let previous_retired_paths;
        let previous_health_scope;
        let previous_download_events;
        let previous_rss_triggers;
        let previous_failure_exclusions;
        let previous_reconciliation;
        let previous_tracking;
        let previous_push;
        let previous_transfer;
        let previous_owners;
        let previous_failed_receipt;
        let previous_client_edits;
        let previous_uncertain;
        let previous_grabs;
        let previous_event_subjects;
        let previous_readiness;
        let previous_rqbit;
        let previous_durability;
        let live_triggers;
        let signalr_triggers;
        let previous_manual_receipts;
        let previous_v3_companion;
        let previous_indexer_policies;
        let previous_download_client_parity;
        let undo = match name.as_str() {
            // 0296 adds two boundary indexes and recovery queues. Remove the writers
            // before their queues so the pre-update schema has no dangling triggers.
            "media_management_recovery" => {
                "DROP TRIGGER queue_cleanup_after_rename;
                 DROP TRIGGER queue_cleanup_after_delete;
                 DROP INDEX series_normalized_path;
                 DROP INDEX movies_normalized_path;
                 DROP TABLE pending_folder_cleanup;
                 DROP TABLE pending_refresh_rescans;
                 ALTER TABLE library_refresh_schedules DROP COLUMN manual_pass;"
            }
            "housekeeping_snapshots_parity" => {
                "DROP TABLE housekeeping_cursors;
                 DROP TABLE download_history;
                 DROP TABLE pending_releases;
                 DROP TABLE scene_mappings;
                 DROP TABLE imported_metadata_files;
                 DROP TABLE other_extra_files;
                 DROP TABLE subtitle_files;
                 DROP TABLE movie_translations;
                 DROP TABLE snapshot_series_translations;
                 ALTER TABLE snapshot_imports DROP COLUMN extended_snapshot_version;
                 ALTER TABLE movie_alternative_titles DROP COLUMN clean_title;
                 ALTER TABLE movie_collections DROP COLUMN clean_title;
                 ALTER TABLE movie_metadata DROP COLUMN images_json;
                 ALTER TABLE movie_metadata DROP COLUMN last_info_sync;
                 ALTER TABLE movie_metadata DROP COLUMN sort_title;
                 ALTER TABLE movie_metadata DROP COLUMN clean_title;
                 ALTER TABLE series DROP COLUMN images_json;
                 ALTER TABLE series DROP COLUMN last_info_sync;
                 ALTER TABLE series DROP COLUMN title_slug;
                 ALTER TABLE series DROP COLUMN sort_title;
                 ALTER TABLE series DROP COLUMN clean_title;
                 CREATE TABLE file_metadata_prev (
                     id INTEGER PRIMARY KEY,
                     media_type TEXT NOT NULL CHECK (media_type IN ('tv','movies')),
                     episode_file_id INTEGER UNIQUE REFERENCES episode_files(id) ON DELETE RESTRICT,
                     movie_file_id INTEGER UNIQUE REFERENCES movie_files(id) ON DELETE RESTRICT,
                     quality_id INTEGER,
                     revision_json TEXT CHECK (revision_json IS NULL OR (json_valid(revision_json) AND json_type(revision_json)='object')),
                     languages_json TEXT CHECK (languages_json IS NULL OR (json_valid(languages_json) AND json_type(languages_json)='array' AND json_array_length(languages_json)<=64)),
                     media_info_json TEXT CHECK (media_info_json IS NULL OR (length(CAST(media_info_json AS BLOB))<=65536 AND json_valid(media_info_json) AND json_type(media_info_json)='object')),
                     size INTEGER CHECK (size>=0),
                     date_added TEXT,
                     season_number INTEGER CHECK (season_number>=0),
                     original_file_path TEXT,
                     release_group TEXT,
                     indexer_flags INTEGER CHECK (indexer_flags>=0 AND indexer_flags<=CASE media_type WHEN 'tv' THEN 511 ELSE 4095 END),
                     release_type INTEGER CHECK (release_type BETWEEN 0 AND 3),
                     original_release_title TEXT CHECK(original_release_title IS NULL OR (typeof(original_release_title)='text' AND length(CAST(original_release_title AS BLOB)) BETWEEN 1 AND 4096 AND instr(original_release_title,char(0))=0)),
                     scene_name TEXT CHECK(scene_name IS NULL OR (typeof(scene_name)='text' AND length(CAST(scene_name AS BLOB)) BETWEEN 1 AND 4096 AND instr(scene_name,char(0))=0)),
                     release_hash TEXT CHECK(release_hash IS NULL OR (typeof(release_hash)='text' AND length(CAST(release_hash AS BLOB)) BETWEEN 1 AND 128 AND instr(release_hash,char(0))=0)),
                     CHECK ((media_type='tv' AND episode_file_id IS NOT NULL AND movie_file_id IS NULL AND original_file_path IS NULL) OR
                            (media_type='movies' AND movie_file_id IS NOT NULL AND episode_file_id IS NULL AND season_number IS NULL AND release_type IS NULL)),
                     FOREIGN KEY(media_type,quality_id) REFERENCES quality_definitions(media_type,quality_id)
                 );
                 INSERT INTO file_metadata_prev(id,media_type,episode_file_id,movie_file_id,quality_id,revision_json,languages_json,media_info_json,size,date_added,season_number,original_file_path,release_group,indexer_flags,release_type,original_release_title,scene_name,release_hash)
                 SELECT id,media_type,episode_file_id,movie_file_id,quality_id,revision_json,languages_json,media_info_json,size,date_added,season_number,CASE WHEN media_type='movies' THEN original_file_path ELSE NULL END,release_group,indexer_flags,release_type,original_release_title,scene_name,release_hash FROM file_metadata;
                 DROP TABLE file_metadata;
                 ALTER TABLE file_metadata_prev RENAME TO file_metadata;
                 CREATE TRIGGER notification_quality_unlink AFTER DELETE ON file_metadata
                 WHEN OLD.quality_id IS NOT NULL
                 BEGIN
                  INSERT OR REPLACE INTO notification_unlinked_quality(episode_file_id,movie_file_id,facts)
                  SELECT OLD.episode_file_id,OLD.movie_file_id,
                         json_object('quality',name,'qualityVersion',json_extract(OLD.revision_json,'$.version'))
                  FROM quality_definitions WHERE media_type=OLD.media_type AND quality_id=OLD.quality_id;
                 END;
                 CREATE TRIGGER notification_quality_replaced AFTER INSERT ON file_metadata
                 BEGIN
                  DELETE FROM notification_unlinked_quality
                  WHERE episode_file_id=NEW.episode_file_id OR movie_file_id=NEW.movie_file_id;
                 END;
                 CREATE TRIGGER live_file_metadata_insert AFTER INSERT ON file_metadata
                 BEGIN
                  INSERT INTO live_changes(scope,entity,action,resource_id)
                  VALUES(NEW.media_type,CASE NEW.media_type WHEN 'tv' THEN 'episodefile' ELSE 'moviefile' END,'updated',coalesce(NEW.episode_file_id,NEW.movie_file_id));
                 END;
                 CREATE TRIGGER live_file_metadata_update AFTER UPDATE ON file_metadata
                 BEGIN
                  INSERT INTO live_changes(scope,entity,action,resource_id)
                  VALUES(NEW.media_type,CASE NEW.media_type WHEN 'tv' THEN 'episodefile' ELSE 'moviefile' END,'updated',coalesce(NEW.episode_file_id,NEW.movie_file_id));
                 END;
                 CREATE TRIGGER live_file_metadata_delete AFTER DELETE ON file_metadata
                 WHEN (OLD.media_type='tv' AND EXISTS(SELECT 1 FROM episode_files WHERE id=OLD.episode_file_id))
                   OR (OLD.media_type='movies' AND EXISTS(SELECT 1 FROM movie_files WHERE id=OLD.movie_file_id))
                 BEGIN
                  INSERT INTO live_changes(scope,entity,action,resource_id)
                  VALUES(OLD.media_type,CASE OLD.media_type WHEN 'tv' THEN 'episodefile' ELSE 'moviefile' END,'updated',coalesce(OLD.episode_file_id,OLD.movie_file_id));
                 END;"
            }
            "v3_companion_roundtrips" => {
                let prev = include_str!("../../migrations/0262_queue_actions.sql");
                let start = prev.find("CREATE TRIGGER failed_receipt_only ").unwrap();
                let end = start + prev[start..].find("END;").unwrap() + 4;
                previous_v3_companion = format!(
                    "DROP TABLE snapshot_history_failures;
                     DROP TRIGGER failed_receipt_only;
                     {}
                     ALTER TABLE import_lists DROP COLUMN tag_existing;",
                    &prev[start..end]
                );
                &previous_v3_companion
            }
            "discovery_candidate_metadata" => {
                "ALTER TABLE movie_discovery_candidates DROP COLUMN overview;
                 ALTER TABLE movie_discovery_candidates DROP COLUMN runtime;
                 ALTER TABLE movie_discovery_candidates DROP COLUMN in_cinemas;
                 ALTER TABLE movie_discovery_candidates DROP COLUMN status;
                 ALTER TABLE movie_discovery_candidates DROP COLUMN certification;
                 ALTER TABLE movie_discovery_candidates DROP COLUMN certification_country;
                 ALTER TABLE movie_discovery_candidates DROP COLUMN studio;
                 ALTER TABLE movie_discovery_candidates DROP COLUMN genres_json;
                 ALTER TABLE movie_discovery_candidates DROP COLUMN ratings_json;"
            }
            "indexer_policies_and_rss_detection" => {
                let src = include_str!("../../migrations/0291_indexer_policies_and_rss_detection.sql");
                let end = src.find("DROP TRIGGER indexer_status_insert;").unwrap();
                let scopes_prev = src[..end]
                    .replace(
                        "implementation IN ('torznab','newznab','torrentrss','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato')",
                        "implementation IN ('torznab','newznab')",
                    )
                    .replace(
                        "implementation IN ('newznab','torznab','torrentrss','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato')",
                        "implementation IN ('newznab','torznab')",
                    )
                    .replace(
                        "implementation IN ('torznab','torrentrss','nyaa','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato')",
                        "implementation='torznab'",
                    );
                previous_indexer_policies = format!(
                    "PRAGMA foreign_keys=OFF;
                     ALTER TABLE indexer_release_options DROP COLUMN parse_seeders_in_description;
                     ALTER TABLE indexer_release_options DROP COLUMN size_element_name;
                     {scopes_prev}
                     DROP TRIGGER indexer_status_insert;
                     CREATE TRIGGER indexer_status_insert BEFORE INSERT ON indexer_status BEGIN
                      SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=NEW.provider_id AND p.implementation IN ('torznab','newznab','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato') AND p.revision=NEW.config_revision AND s.media_type=NEW.media_type) THEN RAISE(ABORT,'invalid indexer status owner') END;
                     END;
                     DROP TRIGGER indexer_status_update;
                     CREATE TRIGGER indexer_status_update BEFORE UPDATE ON indexer_status BEGIN
                      SELECT CASE WHEN NEW.provider_id IS NOT OLD.provider_id OR NEW.media_type IS NOT OLD.media_type THEN RAISE(ABORT,'indexer status identity is immutable') END;
                      SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=NEW.provider_id AND p.implementation IN ('torznab','newznab','nyaa','fanzub','iptorrents','torrentleech','broadcasthenet','filelist','hdbits','passthepopcorn','torrentpotato') AND p.revision=NEW.config_revision AND s.media_type=NEW.media_type) THEN RAISE(ABORT,'invalid indexer status owner') END;
                     END;
                     PRAGMA foreign_keys=ON;"
                );
                &previous_indexer_policies
            }
            "signalr_broadcasters" => {
                signalr_triggers = include_str!("../../migrations/0289_signalr_broadcasters.sql")
                    .lines()
                    .filter_map(|line| line.strip_prefix("CREATE TRIGGER "))
                    .map(|sql| format!("DROP TRIGGER {};", sql.split_whitespace().next().unwrap()))
                    .collect::<String>()
                    + "DROP INDEX v3_command_batch_members_command;ALTER TABLE live_changes DROP COLUMN resource_key;";
                &signalr_triggers
            }
            "oidc_session_sid" => {
                "DROP TABLE oidc_logout_jti;
                 ALTER TABLE administrator_sessions DROP COLUMN oidc_sid_digest;"
            }
            "download_client_parity" => {
                let freebox = include_str!("../../migrations/0133_freebox.sql");
                let shape_start = freebox
                    .find("DROP TRIGGER provider_scope_shape_insert;")
                    .unwrap();
                let shape_end = freebox
                    .find("DROP TRIGGER provider_scope_options_insert;")
                    .unwrap();
                let rqbit = include_str!("../../migrations/0259_rqbit_scope_options.sql");
                let durability = include_str!("../../migrations/0284_durability_closure.sql");
                let identity_start = durability.find("DROP TRIGGER rss_identity_closed;").unwrap();
                let identity_end = durability
                    .find("-- 4. Persisted resumable cursor")
                    .unwrap();
                previous_download_client_parity = format!(
                    "DROP TABLE flood_scope_tags;
                     PRAGMA legacy_alter_table=ON;
                     CREATE TABLE download_scope_options_prev (
                         provider_id TEXT NOT NULL,
                         media_type TEXT NOT NULL,
                         implementation TEXT NOT NULL,
                         imported_category TEXT CHECK(imported_category IS NULL OR (implementation IN ('deluge','flood','rtorrent','utorrent','transmission') AND length(imported_category) BETWEEN 1 AND 64)),
                         directory TEXT CHECK(directory IS NULL OR (implementation IN ('deluge','rtorrent') AND length(directory) BETWEEN 1 AND 1024)),
                         completed_directory TEXT CHECK(completed_directory IS NULL OR ((implementation='deluge' OR (implementation='utorrent' AND imported_category IS NOT NULL)) AND length(completed_directory) BETWEEN 1 AND 1024)),
                         seed_ratio_percent INTEGER CHECK(seed_ratio_percent IS NULL OR (implementation='deluge' AND typeof(seed_ratio_percent)='integer' AND seed_ratio_percent BETWEEN 1 AND 100000)),
                         utorrent_initial_state TEXT CHECK(utorrent_initial_state IS NULL OR (implementation='utorrent' AND utorrent_initial_state IN ('forced','paused'))),
                         use_inactive_seeding_time INTEGER NOT NULL DEFAULT 0 CHECK(use_inactive_seeding_time=0 OR (use_inactive_seeding_time=1 AND implementation='qbittorrent' AND media_type='tv')),
                         upload_nzb INTEGER NOT NULL DEFAULT 0 CHECK(upload_nzb=0 OR (upload_nzb=1 AND implementation IN ('sabnzbd','nzbget'))),
                         station_directory TEXT CHECK(station_directory IS NULL OR (implementation='usenetdownloadstation' AND length(station_directory) BETWEEN 1 AND 1024)),
                         PRIMARY KEY(provider_id,media_type),
                         FOREIGN KEY(provider_id,media_type) REFERENCES provider_scopes(provider_id,media_type) ON DELETE CASCADE
                     );
                     INSERT INTO download_scope_options_prev(provider_id,media_type,implementation,imported_category,directory,completed_directory,seed_ratio_percent,utorrent_initial_state,use_inactive_seeding_time,upload_nzb,station_directory)
                     SELECT provider_id,media_type,implementation,imported_category,directory,completed_directory,seed_ratio_percent,utorrent_initial_state,use_inactive_seeding_time,upload_nzb,station_directory FROM download_scope_options;
                     ALTER TABLE download_scope_options RENAME TO download_scope_options_next;
                     ALTER TABLE download_scope_options_prev RENAME TO download_scope_options;
                     DROP TABLE download_scope_options_next;
                     PRAGMA legacy_alter_table=OFF;
                     CREATE TRIGGER download_options_scope BEFORE INSERT ON download_scope_options BEGIN
                      SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM provider_scopes WHERE provider_id=NEW.provider_id AND media_type=NEW.media_type AND implementation=NEW.implementation)
                       OR EXISTS(SELECT 1 FROM provider_scopes WHERE provider_id=NEW.provider_id AND category=NEW.imported_category COLLATE NOCASE)
                       OR EXISTS(SELECT 1 FROM download_scope_options WHERE provider_id=NEW.provider_id AND imported_category=NEW.imported_category COLLATE NOCASE)
                      THEN RAISE(ABORT,'conflicting download scope') END;
                     END;
                     CREATE TRIGGER download_options_immutable BEFORE UPDATE ON download_scope_options BEGIN
                      SELECT RAISE(ABORT,'replace download scope options with the scope');
                     END;
                     ALTER TABLE blackhole_roots DROP COLUMN read_only;
                     ALTER TABLE blackhole_roots DROP COLUMN magnet_file_extension;
                     {rqbit}
                     {shape}
                     {identity}",
                    shape = &freebox[shape_start..shape_end],
                    identity = &durability[identity_start..identity_end],
                );
                &previous_download_client_parity
            }
            "manual_import_receipt_batches" => {
                let prev = include_str!("../../migrations/0283_manual_import_receipts.sql");
                let start = prev
                    .find("CREATE VIEW manual_import_complete_coverage AS")
                    .unwrap();
                previous_manual_receipts = format!(
                    "DROP TRIGGER manual_receipt_after_complete;
                     DROP TRIGGER manual_receipt_member_after_cancel;
                     DROP VIEW manual_import_complete_coverage;
                     DROP TRIGGER manual_import_receipt_member_retained;
                     DROP TRIGGER manual_import_receipt_member_transition;
                     DROP TRIGGER manual_import_receipt_member_admit;
                     DROP INDEX manual_import_receipt_members_operation;
                     DROP TABLE manual_import_receipt_members;
                     {}",
                    &prev[start..]
                );
                &previous_manual_receipts
            }
            "provider_http_and_cloudflare" => {
                "DROP TABLE provider_http_options;
                 ALTER TABLE indexer_status DROP COLUMN last_error_code;
                 PRAGMA legacy_alter_table=ON;
                 CREATE TABLE provider_tests_prev (
                     provider_id TEXT PRIMARY KEY NOT NULL REFERENCES providers(id) ON DELETE CASCADE,
                     config_revision INTEGER NOT NULL CHECK (typeof(config_revision)='integer' AND config_revision BETWEEN 1 AND 9007199254740991),
                     tested_at INTEGER NOT NULL CHECK (typeof(tested_at)='integer' AND tested_at>=0),
                     status TEXT NOT NULL CHECK (status IN ('success','failure')),
                     error_code TEXT,
                     CHECK ((status='success' AND error_code IS NULL) OR (status='failure' AND error_code IS NOT NULL AND error_code IN
                       ('invalid_request','unsupported','authentication','rate_limited','invalid_response','transport_error','timeout','response_too_large','redirect_rejected')))
                 );
                 INSERT INTO provider_tests_prev(provider_id,config_revision,tested_at,status,error_code)
                     SELECT provider_id,config_revision,tested_at,status,error_code FROM provider_tests;
                 ALTER TABLE provider_tests RENAME TO provider_tests_next;
                 ALTER TABLE provider_tests_prev RENAME TO provider_tests;
                 DROP TABLE provider_tests_next;
                 PRAGMA legacy_alter_table=OFF;
                 CREATE TRIGGER provider_test_insert_owner BEFORE INSERT ON provider_tests
                 WHEN NOT EXISTS(SELECT 1 FROM providers WHERE id=NEW.provider_id AND revision=NEW.config_revision AND implementation IN (SELECT implementation FROM provider_implementations))
                 BEGIN SELECT RAISE(ABORT,'provider test revision or implementation mismatch'); END;
                 CREATE TRIGGER provider_test_update_owner BEFORE UPDATE ON provider_tests
                 WHEN NEW.provider_id IS NOT OLD.provider_id OR NOT EXISTS(SELECT 1 FROM providers WHERE id=NEW.provider_id AND revision=NEW.config_revision AND implementation IN (SELECT implementation FROM provider_implementations))
                 BEGIN SELECT RAISE(ABORT,'provider test revision or implementation mismatch'); END;"
            }
            "live_changes" => {
                // Most 0285 triggers belong to existing tables and survive dropping live_changes.
                live_triggers = include_str!("../../migrations/0285_live_changes.sql")
                    .lines()
                    .filter_map(|line| line.strip_prefix("CREATE TRIGGER "))
                    .map(|sql| format!("DROP TRIGGER {};", sql.split_whitespace().next().unwrap()))
                    .collect::<String>() + "DROP TABLE live_changes;";
                &live_triggers
            }
            "durability_closure" => {
                let trans_src = include_str!("../../migrations/0261_search_movie_grabs.sql");
                let trans_start = trans_src
                    .find("DROP TRIGGER rss_candidate_transition;")
                    .unwrap();
                let ident_src = include_str!("../../migrations/0148_client_identity_facts.sql");
                let ident_start = ident_src
                    .find("DROP TRIGGER rss_identity_closed;")
                    .unwrap();
                let readiness_src = include_str!("../../migrations/0258_readiness_schema.sql");
                let op_start = readiness_src.find("CREATE TABLE operation_episodes (").unwrap();
                let op_end = op_start
                    + readiness_src[op_start..]
                        .find("\n-- Allow multi-episode")
                        .unwrap();
                let op_restore = readiness_src[op_start..op_end].replace(
                    "CREATE TABLE operation_episodes (",
                    "CREATE TABLE operation_episodes_prev (",
                );
                let (op_table_def, op_rest) = op_restore
                    .split_once("\nCREATE INDEX operation_episodes_episode")
                    .unwrap();
                previous_durability = format!(
                    "DROP TABLE search_fetch_pages;
                     DROP TABLE search_fetch_cursors;
                     ALTER TABLE search_command_indexers DROP COLUMN cursor_query_index;
                     ALTER TABLE search_command_indexers DROP COLUMN cursor_offset;
                     ALTER TABLE search_command_indexers DROP COLUMN cursor_done;
                     DROP TABLE library_removals;
                     {trans_trigger}
                     {ident_trigger}
                     PRAGMA legacy_alter_table=ON;
                     {op_table_def}
                     INSERT INTO operation_episodes_prev(operation_id,episode_id)
                      SELECT operation_id,episode_id FROM operation_episodes;
                     ALTER TABLE operation_episodes RENAME TO operation_episodes_next;
                     ALTER TABLE operation_episodes_prev RENAME TO operation_episodes;
                     DROP TABLE operation_episodes_next;
                     PRAGMA legacy_alter_table=OFF;
                     CREATE INDEX operation_episodes_episode{op_rest}",
                    trans_trigger = &trans_src[trans_start..],
                    ident_trigger = &ident_src[ident_start..],
                );
                previous_durability.as_str()
            }
            // 0276 only appends this preference; restore the exact 0275 table.
            "unmonitor_deleted_files" => {
                "ALTER TABLE import_policies DROP COLUMN unmonitor_deleted_files;"
            }
            "history_actions" => "DROP TRIGGER history_rename; DROP TRIGGER history_ignore_insert;
                DROP TRIGGER history_ignore_update; DROP TABLE history_actions;",
            "media_management" => "ALTER TABLE import_policies DROP COLUMN media_management_json;",
            "blocklist_release" => "ALTER TABLE rss_candidates DROP COLUMN release_quality_id;
                ALTER TABLE rss_candidates DROP COLUMN release_published_at;",
            "imported_hash_handover" => {
                "DROP TRIGGER rss_hash_retained; DROP VIEW rss_imports_without_files;"
            }
             "unstaged_imports" => {
                 "DROP TRIGGER candidate_import_retained;
                  DROP TRIGGER processing_transition;"
             }
            // 0260 only resets the untouched season_folder_naming health row; no schema objects change.
            "clear_season_folder_default_dirty" => "SELECT 1;",
            // 0259 relaxes rqbit_scope_insert/update; restore 0107's trigger definitions verbatim.
            "rqbit_scope_options" => {
                let rqbit_src = include_str!("../../migrations/0107_rqbit.sql");
                let start = rqbit_src
                    .find("CREATE TRIGGER rqbit_scope_insert ")
                    .unwrap();
                previous_rqbit = format!(
                    "DROP TRIGGER rqbit_scope_insert; DROP TRIGGER rqbit_scope_update; {}",
                    &rqbit_src[start..]
                );
                previous_rqbit.as_str()
            }
            // 0258 adds new tables, columns, widens four triggers and expands v3 batch families
            // beyond 0255's blocklist family.
            "readiness_schema" => {
                let scan_src = include_str!("../../migrations/0054_downloaded_scan.sql");
                let scan_start = scan_src
                    .find("CREATE TRIGGER scan_history_member_admit ")
                    .unwrap();
                let scan_end = scan_start + scan_src[scan_start..].find("\nEND;").unwrap() + 5;
                let tv_src = include_str!("../../migrations/0137_tv_search_groups.sql");
                let tv_start = tv_src
                    .find("CREATE TRIGGER tv_search_member_admit ")
                    .unwrap();
                let tv_end = tv_start + tv_src[tv_start..].find("END;").unwrap() + 4;
                let admit_src = include_str!("../../migrations/0149_interactive_client.sql");
                let admit_start = admit_src.find("DROP TRIGGER rss_candidate_admit;").unwrap();
                let trans_src = include_str!("../../migrations/0252_uncertain_receipts.sql");
                let trans_start = trans_src
                    .find("DROP TRIGGER rss_candidate_transition;")
                    .unwrap();
                let trans_end = trans_start + trans_src[trans_start..].find("\nEND;").unwrap() + 5;
                let batch_0255 = include_str!("../../migrations/0255_v3_blocklist_command.sql");
                let batch_start = batch_0255
                    .find("CREATE TABLE v3_command_batch_members_new ")
                    .unwrap();
                let batch_end = batch_0255
                    .find("INSERT INTO v3_command_batch_members_new ")
                    .unwrap();
                previous_readiness = format!(
                    "DROP TRIGGER scan_history_member_admit; {scan_trigger}
                     DROP TRIGGER tv_search_member_admit; {tv_trigger}
                     {admit_trigger}
                     {trans_trigger}
                     DROP TABLE series_file_delete_commands;
                     DROP TABLE operation_episodes;
                     DROP TABLE search_result_sources;
                     DROP TABLE search_command_indexers;
                     DROP TABLE tv_search_group_indexers;
                     DROP TABLE series_scene_aliases;
                     ALTER TABLE rss_candidates DROP COLUMN override_json;
                     ALTER TABLE file_metadata DROP COLUMN scene_name;
                     ALTER TABLE import_policies DROP COLUMN set_permissions_linux;
                     ALTER TABLE import_policies DROP COLUMN chmod_folder;
                     ALTER TABLE import_policies DROP COLUMN chown_group;
                     ALTER TABLE import_policies DROP COLUMN file_date;
                     ALTER TABLE import_policies DROP COLUMN media_management_json;
                     ALTER TABLE series DROP COLUMN tvmaze_id;
                     {batch_table}
                     INSERT INTO v3_command_batch_members_new(wire_id,position,family,command_id,owned)
                      SELECT wire_id,position,family,command_id,owned FROM v3_command_batch_members
                      WHERE family IN ('search','rss','downloads','rename','scan','list','backup','collections','health','pass','release','blocklist');
                     DROP TABLE v3_command_batch_members;
                     ALTER TABLE v3_command_batch_members_new RENAME TO v3_command_batch_members;",
                    scan_trigger = &scan_src[scan_start..scan_end],
                    tv_trigger = &tv_src[tv_start..tv_end],
                    admit_trigger = &admit_src[admit_start..],
                    trans_trigger = &trans_src[trans_start..trans_end],
                    batch_table = &batch_0255[batch_start..batch_end],
                );
                previous_readiness.as_str()
            }
            "rescan_unmatched_files" => "ALTER TABLE rescan_commands DROP COLUMN unmatched_files;
                ALTER TABLE rescan_commands DROP COLUMN files_unmatched;",
            // naming_defaults only fills in empty settings, which the preceding schema accepts.
            "naming_defaults" => "SELECT 1;",
            "queue_choices" => "DROP TABLE queue_choices;",
            "pending_size" => "ALTER TABLE rss_candidates DROP COLUMN size_bytes;",
            "search_movie_grabs" => {
                let source = include_str!("../../migrations/0261_search_movie_grabs.sql");
                previous_grabs = source[source.find("DROP TRIGGER").unwrap()..].replace(
                    "coalesce((SELECT json_extract(g.captured_target_json,'$.movie_id') FROM search_movie_grabs g WHERE g.result_id=o.id),c.requested_movie_id)",
                    "c.requested_movie_id",
                ) + "DROP TABLE search_movie_grabs;";
                previous_grabs.as_str()
            }
            // season_folder_defaults likewise only fills in empty settings.
            "season_folder_defaults" => "SELECT 1;",
            // 0254 owns only this column.
            "wanted_held" => "ALTER TABLE wanted_search_receipts DROP COLUMN skipped_held;",
            // 0255 replaces the member table to widen its family check.
            "v3_blocklist_command" => "CREATE TABLE v3_command_batch_members_previous (
                    wire_id INTEGER NOT NULL REFERENCES v3_command_batches(wire_id) ON DELETE CASCADE,
                    position INTEGER NOT NULL CHECK(position BETWEEN 0 AND 1023),
                    family TEXT NOT NULL CHECK(family IN ('search','rss','downloads','rename','scan','list','backup','collections','health','pass','release')),
                    command_id TEXT NOT NULL CHECK(length(command_id)=36),
                    owned INTEGER NOT NULL CHECK(owned IN (0,1)),
                    PRIMARY KEY(wire_id,position)
                ) STRICT, WITHOUT ROWID;
                INSERT INTO v3_command_batch_members_previous SELECT * FROM v3_command_batch_members;
                DROP TABLE v3_command_batch_members;
                ALTER TABLE v3_command_batch_members_previous RENAME TO v3_command_batch_members;",
            // 0280 replaces the format table to widen its stored byte bound.
            "custom_format_size" => "PRAGMA legacy_alter_table=ON;
                CREATE TABLE custom_formats_previous (
                    id INTEGER PRIMARY KEY,
                    media_type TEXT NOT NULL CHECK(media_type IN ('tv','movies')),
                    name TEXT NOT NULL CHECK(typeof(name)='text' AND length(trim(name)) BETWEEN 1 AND 100 AND instr(name,char(0))=0),
                    include_when_renaming INTEGER NOT NULL CHECK(typeof(include_when_renaming)='integer' AND include_when_renaming IN (0,1)),
                    specification_version INTEGER NOT NULL DEFAULT 1 CHECK(specification_version=1),
                    specifications_json TEXT NOT NULL CHECK(typeof(specifications_json)='text' AND length(CAST(specifications_json AS BLOB))<=65536 AND json_valid(specifications_json) AND json_type(specifications_json)='array' AND json_array_length(specifications_json) BETWEEN 1 AND 512),
                    UNIQUE(id,media_type),
                    UNIQUE(media_type,name)
                );
                INSERT INTO custom_formats_previous SELECT * FROM custom_formats;
                ALTER TABLE custom_formats RENAME TO custom_formats_next;
                ALTER TABLE custom_formats_previous RENAME TO custom_formats;
                DROP TABLE custom_formats_next;
                PRAGMA legacy_alter_table=OFF;
                CREATE TRIGGER retire_custom_formats_id AFTER DELETE ON custom_formats WHEN OLD.id > 0 BEGIN
                    INSERT INTO retired_resource_ids(resource, high_water) VALUES ('custom_formats', OLD.id)
                    ON CONFLICT(resource) DO UPDATE SET high_water = max(high_water, excluded.high_water);
                END;",
            // 0253 adds one table.
            "scan_holders" => "DROP TABLE downloaded_scan_holders;",
            // 0252 adds a column and widens four guards: put them back.
            "uncertain_receipts" => {
                let source = include_str!("../../migrations/0252_uncertain_receipts.sql");
                let guards = &source[source.find("DROP TRIGGER").unwrap()..];
                let start = guards.find("\n    OR OLD.adopt_requested=1").unwrap();
                let end = guards[start..].find("'released_by_user')))").unwrap() + start + 21;
                previous_uncertain = format!("{})){}", &guards[..start], &guards[end..]).replace(
                    " AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=r.id AND f.replacement IN ('admitted','released'))",
                    "",
                ).replace(
                    " WHEN NEW.status='reconciling' AND OLD.status='needs_attention' AND OLD.attempts=0 THEN 1",
                    "",
                ).replace(
                    "\n AND NOT EXISTS(SELECT 1 FROM rss_candidates c WHERE c.id=OLD.candidate_id AND c.client_id=OLD.client_id\n   AND c.status='cancelled' AND json_extract(c.decision_reasons_json,'$[0]') IS 'released_by_user')",
                    "",
                ) + "ALTER TABLE rss_candidates DROP COLUMN adopt_requested;";
                previous_uncertain.as_str()
            }
            // 0251 redefines the view from 0182 and the guard from 0246, and replaces one table.
            "download_client_edits" => {
                let source = include_str!("../../migrations/0182_client_tracking.sql");
                let end = source.find("-- Repair stale inherited").unwrap();
                let guards = include_str!("../../migrations/0246_failure_exclusions.sql");
                let start = guards
                    .find("CREATE TRIGGER rss_observed_remote_owner ")
                    .unwrap();
                let guard = &guards[start..start + guards[start..].find("END;").unwrap() + 4];
                previous_client_edits = format!(
                    "DROP TRIGGER rss_observed_remote_owner; {guard}
                     DROP VIEW tracked_downloads; DROP TABLE moved_clients; {}",
                    &source[..end]
                );
                &previous_client_edits
            }
            // 0250 adds one trigger and the table it writes.
            "blocked_import_notice" => {
                "DROP TRIGGER notification_event_blocked; DROP TABLE download_block_notices;"
            }
            // 0249 owns only these columns.
            "import_anyway" => "ALTER TABLE download_processing DROP COLUMN import_anyway; ALTER TABLE download_failures DROP COLUMN imported_operation;",
            // 0248 adds a table, a column and a guard, and widens the guard from 0102.
            "vanished_downloads" => {
                let source = include_str!("../../migrations/0102_download_failures.sql");
                let start = source.find("CREATE TRIGGER failed_receipt_only ").unwrap();
                let end = source[start..].find("END;").unwrap() + start + 4;
                previous_failed_receipt = format!(
                    "DROP TRIGGER failed_receipt_no_resume; DROP TRIGGER failed_receipt_only; {}
                     DROP TABLE download_absences; ALTER TABLE download_failures DROP COLUMN vanished;",
                    &source[start..end]
                );
                previous_failed_receipt.as_str()
            }
            // 0247 owns only these columns.
            "removed_downloads" => "ALTER TABLE client_controls DROP COLUMN blocklist; ALTER TABLE client_controls DROP COLUMN search;",
            // 0246 adds a column and an ownership trigger, widens a guard and relaxes a unique index.
            "failure_exclusions" => {
                let source = include_str!("../../migrations/0146_unissued_legacy_grab.sql");
                let start = source.find("CREATE TRIGGER rss_hash_retained").unwrap();
                let end = source[start..].find("END;").unwrap() + start + 4;
                previous_failure_exclusions = format!(
                    "DROP TRIGGER rss_observed_remote_owner; DROP INDEX rss_observed_remote_owned;
                     CREATE UNIQUE INDEX rss_observed_remote_owned ON rss_candidates(client_id,observed_hash) WHERE observed_hash IS NOT NULL;
                     DROP TRIGGER rss_hash_retained; {}
                     ALTER TABLE download_failures DROP COLUMN allowed_at;",
                    &source[start..end]
                );
                previous_failure_exclusions.as_str()
            }
            // 0245 also drops references from eleven tables. Dropping them again changes nothing,
            // so only the triggers have to go.
            "history_outlives_titles" => "DROP TRIGGER operations_live_target;
                DROP TRIGGER import_history_live_target;
                DROP TRIGGER import_history_episodes_live_target;
                DROP TRIGGER snapshot_history_events_live_target;
                DROP TRIGGER downloaded_scan_children_live_target;
                DROP TRIGGER downloaded_scan_children_live_target_update;
                DROP TRIGGER downloaded_scan_child_episodes_live_target;
                DROP TRIGGER downloaded_scan_coverage_live_target;
                DROP TRIGGER scan_import_replacements_live_target;
                DROP TRIGGER rss_candidates_live_target;
                DROP TRIGGER rss_candidates_live_target_update;
                DROP TRIGGER rss_candidate_episodes_live_target;
                DROP TRIGGER rss_candidate_imports_live_target;",
            "administrator_sessions" => "DROP TABLE administrator_sessions;",
            // 0242 adds four columns and has five event triggers fill them.
            "event_subjects" => {
                let restore = |name: &str, source: &str| {
                    let start = source
                        .find(&format!("CREATE TRIGGER system_event_{name} "))
                        .unwrap();
                    let end = start + source[start..].find("\nEND;").unwrap() + 5;
                    format!("DROP TRIGGER system_event_{name}; {}", &source[start..end])
                };
                let first = include_str!("../../migrations/0128_system_events.sql");
                let mut undo = ["rss", "search", "metadata", "list"]
                    .map(|name| restore(name, first))
                    .join("\n");
                undo += &restore(
                    "download",
                    include_str!("../../migrations/0177_download_refresh_events.sql"),
                );
                for column in ["command_id", "subject", "library_id", "error_code"] {
                    undo += &format!(" ALTER TABLE system_events DROP COLUMN {column};");
                }
                previous_event_subjects = undo;
                &previous_event_subjects
            }
            // This only narrows two triggers; restore 0102's.
            "failed_downloads_free_targets" => {
                let source = include_str!("../../migrations/0102_download_failures.sql");
                let start = source.find("DROP TRIGGER rss_movie_target_owned;").unwrap();
                let last = "'episode target already owned'); END;";
                previous_owners = format!(
                    "DROP TRIGGER failure_search_recorded; DROP TABLE download_failure_searches; {}",
                    &source[start..source.find(last).unwrap() + last.len()]
                );
                previous_owners.as_str()
            }
            "import_extra_files" => {
                "ALTER TABLE import_policies DROP COLUMN import_extra_files;
                 ALTER TABLE import_policies DROP COLUMN extra_file_extensions;
                 ALTER TABLE snapshot_imports DROP COLUMN extra_files_version;"
            }
            // Restore 0054's trigger, then drop the three columns.
            "import_transfer_default" => {
                let source = include_str!("../../migrations/0054_downloaded_scan.sql");
                let start = source.find("CREATE TRIGGER scan_import_facts_admit ").unwrap();
                let end = start + source[start..].find("\nEND;").unwrap() + "\nEND;".len();
                previous_transfer = format!(
                    "DROP TRIGGER scan_import_facts_admit; {}
                     ALTER TABLE downloaded_scan_commands DROP COLUMN prefer_hardlink;
                     ALTER TABLE download_processing_policies DROP COLUMN mode_override;
                     ALTER TABLE import_policies DROP COLUMN use_hardlinks;
                     ALTER TABLE snapshot_imports DROP COLUMN use_hardlinks_version;",
                    &source[start..end]
                );
                previous_transfer.as_str()
            }
            // This only widens one trigger; restore 0111's.
            "release_push_packs" => {
                let source = include_str!("../../migrations/0111_release_push.sql");
                let start = source.find("CREATE TRIGGER release_push_episode ").unwrap();
                let end = start + source[start..].find("END;").unwrap() + "END;".len();
                previous_push = format!("DROP TRIGGER release_push_episode; {}", &source[start..end]);
                previous_push.as_str()
            }
            "scan_client_files" => {
                "ALTER TABLE downloaded_scan_commands DROP COLUMN client_files_json;
                 ALTER TABLE downloaded_scan_commands DROP COLUMN mapping_json;
                 ALTER TABLE downloaded_scan_commands DROP COLUMN automatic;"
            }
            // 0221 owns only this table and its index.
            "autotagging_tested_tags" => "DROP TABLE autotagging_tested_tags;",
            "metadata_writer_sources" => "DROP TABLE episode_stills; DROP TABLE season_posters;
                ALTER TABLE movie_metadata DROP COLUMN localized_plots_json;
                ALTER TABLE movie_metadata DROP COLUMN regional_certifications_json;",
            // Merge per-library registrations; restore 0136's and 0153's rows and triggers.
            "system_health_scope" => {
                let source = include_str!("../../migrations/0153_domain_health.sql");
                let trigger = |name: &str| {
                    let start = source.find(&format!("CREATE TRIGGER {name} ")).unwrap();
                    &source[start..start + source[start..].find("\nEND;").unwrap() + 5]
                };
                previous_health_scope = format!(
                    "DROP TABLE health_valid_generations;
                    DROP TRIGGER credential_health_rotate; DROP TRIGGER reset_health_consumed;
                    INSERT INTO health_checks(scope,check_key,startup,scheduled,compatibility_type)
                     SELECT d.scope,h.check_key,h.startup,h.scheduled,h.compatibility_type FROM health_checks h
                     JOIN (SELECT 'tv' AS scope UNION ALL SELECT 'movies') d WHERE h.scope='system'
                     AND NOT (d.scope='tv' AND h.check_key IN ('sqlite_version','release_branch'))
                     AND NOT (d.scope='movies' AND h.check_key='password_reset_token');
                    DELETE FROM health_checks WHERE scope='system';
                    {} {}",
                    trigger("credential_health_rotate"),
                    trigger("reset_health_consumed"),
                );
                &previous_health_scope
            }
            // This only widens two triggers; restore 0028's and 0054's.
            "retired_files_follow_series" => {
                let trigger = |source: &'static str, name: &str| {
                    let start = source.find(&format!("CREATE TRIGGER {name} ")).unwrap();
                    let end = start + source[start..].find("END;").unwrap() + "END;".len();
                    format!("DROP TRIGGER {name};\n{}\n", &source[start..end])
                };
                previous_retired_paths = trigger(
                    include_str!("../../migrations/0028_same_path_replacements.sql"),
                    "replaced_episode_file_path",
                ) + &trigger(
                    include_str!("../../migrations/0054_downloaded_scan.sql"),
                    "scan_old_episode_path",
                );
                previous_retired_paths.as_str()
            }
            "queue_refresh_failure" => "DROP TRIGGER queue_refresh_failure;
                DROP TRIGGER queue_refresh_recovered; DROP TABLE queue_refresh_failures;",
            "member_search" => {
                let (_, original) = include_str!("../../migrations/0164_movie_discovery_feed.sql")
                    .split_once("DROP TRIGGER collection_search_requests_insert;").unwrap();
                previous_tracking = format!("DROP TRIGGER collection_search_requests_insert;
                    DROP TRIGGER collection_member_search_origin;
                    ALTER TABLE collection_search_requests DROP COLUMN single_member; {original}");
                &previous_tracking
            }
            "collection_movie_refresh" => "DROP TABLE collection_movie_refreshes;",
            // 0243 adds one table and replaces the four 0059 triggers, which are restored verbatim.
            "rss_schedule_renewal" => {
                let source = include_str!("../../migrations/0059_download_client_registry.sql");
                previous_rss_triggers = [
                    "rss_provider_changed",
                    "rss_scope_insert",
                    "rss_scope_update",
                    "rss_scope_delete",
                ]
                .map(|name| {
                    let start = source.find(&format!("CREATE TRIGGER {name} ")).unwrap();
                    let end = start + source[start..].find("\nEND;").unwrap() + 5;
                    format!("DROP TRIGGER {name}; {}", &source[start..end])
                })
                .join("\n")
                    + " DROP TABLE rss_sync_defaults;";
                &previous_rss_triggers
            }
            "indexer_seed_criteria" => "DROP TABLE indexer_seed_criteria;",
            "collection_first_refresh" => "DROP INDEX collection_first_refresh;
                ALTER TABLE movie_collections DROP COLUMN refresh_failed;
                ALTER TABLE collection_refresh_commands DROP COLUMN collection_id;",
            // 0207 owns only these two tables, an index and an admission trigger.
            "v3_command_batches" => "DROP TABLE v3_command_batch_members; DROP TABLE v3_command_batches;",
            // Restore the same four guards against the original receipt revision.
            "client_tracking" => {
                let (_, guards) = include_str!("../../migrations/0182_client_tracking.sql")
                    .split_once("DROP TRIGGER ").unwrap();
                previous_tracking = format!("DROP TRIGGER {} DROP VIEW tracked_downloads; DROP TABLE client_tag_revisions;",
                    guards.replace("tracked_downloads", "rss_candidates").replace("tracking_revision", "client_revision"));
                &previous_tracking
            }
            "season_folder_health" => "DROP TRIGGER health_season_folder_insert;
                DROP TRIGGER health_season_folder_delete;
                DROP TRIGGER health_season_folder_update;
                DROP TRIGGER health_season_folder_format;
                DELETE FROM health_checks WHERE check_key='season_folder_naming';",
            // 0180 only redefines the scan transition trigger; restore 0057's.
            "scan_multiple_owners" => {
                let source = include_str!("../../migrations/0057_scan_media.sql");
                let start = source
                    .find("DROP TRIGGER downloaded_scan_transition;")
                    .unwrap();
                let end = source.find("-- The current-byte view includes").unwrap();
                previous_scan_transition = &source[start..end];
                previous_scan_transition
            }
            // 0179 only adds the count outside the admitted Wanted batch.
            "wanted_deferred" => "ALTER TABLE wanted_search_receipts DROP COLUMN deferred;",
            // 0178 adds the dispatch journal and widens two transition guards; drop the journal
            // and restore the guards from 0146 and 0052.
            "reconciled_downloads" => {
                let candidate = include_str!("../../migrations/0146_unissued_legacy_grab.sql");
                let attempt = include_str!("../../migrations/0052_download_client_selection.sql");
                let trigger = |source: &'static str, name: &str| {
                    let start = source.find(&format!("CREATE TRIGGER {name} ")).unwrap();
                    let end = source[start..].find("\nEND;").unwrap() + start + 5;
                    format!("DROP TRIGGER {name}; {}", &source[start..end])
                };
                previous_reconciliation = format!(
                    "DROP TRIGGER rss_add_dispatch_reset; DROP TABLE rss_add_dispatches; {} {}",
                    trigger(candidate, "rss_candidate_transition"),
                    trigger(attempt, "rss_client_attempt_transition")
                );
                &previous_reconciliation
            }
            // 0177 replaces only the download trigger. Restore the original for the upgrade.
            "download_refresh_events" => {
                let source = include_str!("../../migrations/0128_system_events.sql");
                let start = source.find("CREATE TRIGGER system_event_download").unwrap();
                let end = source.find("CREATE TRIGGER system_event_rss").unwrap();
                previous_download_events = format!("DROP TRIGGER system_event_download; {}", &source[start..end]);
                &previous_download_events
            }
            // 0176 adds only the terminal size diagnostic.
            "metadata_response_size" => "ALTER TABLE metadata_refresh_commands DROP COLUMN response_too_large;",
            // 0175 adds only sparse catalog fields.
            "series_document_facts" => "ALTER TABLE series DROP COLUMN tmdb_id; ALTER TABLE series DROP COLUMN rating; ALTER TABLE series DROP COLUMN certification; ALTER TABLE series DROP COLUMN first_aired; ALTER TABLE series DROP COLUMN overview;",
            // 0174 owns only this table, its indexes and its admission trigger.
            "rss_rejected_matches" => "DROP TABLE rss_rejected_matches;",
            // 0173 adds one column to metadata_consumers.
            "metadata_consumer_options" => "ALTER TABLE metadata_consumers DROP COLUMN options_json;",
            // 0172 adds two tables and the triggers that feed them, and touches nothing else.
            "metadata_sidecars" => {
                "DROP TRIGGER metadata_files_movie_file_gone; DROP TRIGGER metadata_files_episode_file_gone; \
                 DROP TRIGGER metadata_files_sidecars_renamed; DROP TRIGGER metadata_files_movie_file_moved; \
                 DROP TRIGGER metadata_files_episode_file_moved; DROP TRIGGER metadata_files_movie_moved; \
                 DROP TRIGGER metadata_files_series_moved; \
                 DROP TRIGGER metadata_sidecars_movie_gone; DROP TRIGGER metadata_sidecars_series_gone; \
                 DROP TRIGGER metadata_write_job_refresh; DROP TRIGGER metadata_write_job_import_movie; \
                 DROP TRIGGER metadata_write_job_import_episode; DROP TABLE metadata_write_jobs; DROP TABLE metadata_files;"
            }
            // 0171 adds the unlink table with its two triggers and redefines the episode
            // file-delete trigger; drop them and restore 0125's trigger.
            "notification_episode_file_episodes" => {
                let source = include_str!("../../migrations/0125_membership_removal.sql");
                let start = source
                    .find("CREATE TRIGGER notification_event_episode_file_delete")
                    .unwrap();
                let end = source
                    .find("DROP TRIGGER notification_event_movie_file_delete")
                    .unwrap();
                previous_episode_file_delete = format!(
                    "DROP TRIGGER notification_event_episode_file_delete; DROP TRIGGER notification_episode_unlink; \
                     DROP TRIGGER notification_episode_unlink_gone; DROP TRIGGER notification_episode_unlink_file_gone; \
                     DROP TABLE notification_episode_unlinks; {}",
                    &source[start..end]
                );
                &previous_episode_file_delete
            }
            // 0170 adds one session column and widens the two implementation triggers; restore
            // 0168's Trakt-only triggers and drop the column.
            "notification_x_authorization" => {
                "DROP TRIGGER notification_oauth_connections_implementation; \
                 CREATE TRIGGER notification_oauth_connections_implementation BEFORE INSERT ON notification_oauth_connections \
                 WHEN (SELECT implementation FROM notifications WHERE id=NEW.notification_id) IS NOT 'trakt' \
                 BEGIN SELECT RAISE(ABORT,'notification implementation has no authorization flow'); END; \
                 DROP TRIGGER notification_oauth_sessions_implementation; \
                 CREATE TRIGGER notification_oauth_sessions_implementation BEFORE INSERT ON notification_oauth_sessions \
                 WHEN (SELECT implementation FROM notifications WHERE id=NEW.notification_id) IS NOT 'trakt' \
                 BEGIN SELECT RAISE(ABORT,'notification implementation has no authorization flow'); END; \
                 ALTER TABLE notification_oauth_sessions DROP COLUMN authorize_url;"
            }
            // 0169 redefines both owner-delete triggers and adds the retirement flag; restore 0063's.
            "notification_owner_deleted_files" => {
                let source = include_str!("../../migrations/0063_notifications.sql");
                let start = source
                    .find("CREATE TRIGGER notification_event_series_delete")
                    .unwrap();
                let end = source
                    .find("-- File delete. The reason is derived")
                    .unwrap();
                previous_ownership = format!(
                    "DROP TRIGGER notification_event_series_delete; DROP TRIGGER notification_event_movie_delete; ALTER TABLE list_cleanup_effects DROP COLUMN files_retiring; {}",
                    &source[start..end]
                );
                &previous_ownership
            }
            // 0168 adds two tables with their triggers and touches nothing else.
            "notification_trakt_authorization" => {
                "DROP TABLE notification_oauth_sessions; DROP TABLE notification_oauth_connections;"
            }
            // 0167 rebuilds list_cleanup_policies; restore 0126's definition and triggers, and
            // drop the effect columns and index it adds.
            "list_cleanup_file_removal" => {
                "PRAGMA legacy_alter_table=ON;
                 CREATE TABLE list_cleanup_policies_prev (
                     list_id TEXT PRIMARY KEY,
                     media_type TEXT NOT NULL,
                     revision INTEGER NOT NULL,
                     grant_id TEXT NOT NULL UNIQUE CHECK(length(grant_id)=36),
                     mode TEXT NOT NULL CHECK(mode IN ('log','unmonitor') OR (media_type='tv' AND mode='tag') OR (media_type='movies' AND mode='remove_keep_files')),
                     scope TEXT NOT NULL CHECK(scope='attributed' OR (media_type='movies' AND scope='whole_library')),
                     tag_id INTEGER,
                     CHECK((mode='tag')=(tag_id IS NOT NULL)),
                     FOREIGN KEY(list_id,media_type) REFERENCES import_lists(id,media_type) ON DELETE CASCADE,
                     FOREIGN KEY(tag_id,media_type) REFERENCES tags(id,media_type) ON DELETE CASCADE
                 ) STRICT;
                 INSERT INTO list_cleanup_policies_prev(list_id,media_type,revision,grant_id,mode,scope,tag_id)
                   SELECT list_id,media_type,revision,grant_id,mode,scope,tag_id FROM list_cleanup_policies
                   WHERE mode<>'remove_delete_files';
                 DROP TABLE list_cleanup_policies;
                 ALTER TABLE list_cleanup_policies_prev RENAME TO list_cleanup_policies;
                 PRAGMA legacy_alter_table=OFF;
                 CREATE TRIGGER list_cleanup_granted AFTER INSERT ON list_cleanup_policies
                 BEGIN
                     UPDATE list_cleanup_domains SET epoch=epoch+1,reason='consent_changed' WHERE media_type=NEW.media_type;
                 END;
                 CREATE TRIGGER list_cleanup_revoked AFTER DELETE ON list_cleanup_policies
                 BEGIN
                     UPDATE list_cleanup_domains SET epoch=epoch+1,reason='consent_changed' WHERE media_type=OLD.media_type;
                 END;
                 DROP TRIGGER list_cleanup_file_replaced;
                 DROP INDEX list_cleanup_effects_pending;
                 ALTER TABLE list_cleanup_effects DROP COLUMN grant_id;
                 ALTER TABLE list_cleanup_effects DROP COLUMN epoch;
                 ALTER TABLE list_cleanup_effects DROP COLUMN digest;
                 ALTER TABLE list_cleanup_effects DROP COLUMN file_mode;
                 ALTER TABLE list_cleanup_effects DROP COLUMN reason;
                 ALTER TABLE list_cleanup_effects DROP COLUMN claimed_files;
                 ALTER TABLE list_cleanup_effects DROP COLUMN updated_at;
                 ALTER TABLE list_cleanup_effects DROP COLUMN retry_at;
                 ALTER TABLE list_cleanup_effects DROP COLUMN deferrals;"
            }
            // 0165 adds two tables with their indexes and one index on movie_credits; its
            // backfill only writes rows into the new tables.
            "artwork_cache" => {
                "DROP INDEX movie_credits_person; DROP TABLE artwork_cache; \
                 DROP TABLE artwork_sources;"
            }
            // 0166 adds nullable fact columns and their element-shape triggers, and replaces the
            // collection revision trigger; the 0083 version is restored verbatim.
            "movie_detail_facts" => {
                let source = include_str!("../../migrations/0083_pr31_main_alignment.sql");
                let revision = &source[source
                    .find("CREATE TRIGGER collections_metadata_revision")
                    .unwrap()
                    ..source
                        .find("DROP TRIGGER IF EXISTS collections_images_insert;")
                        .unwrap()];
                previous_detail_facts = format!(
                    "DROP TRIGGER collection_translations_insert;
                     DROP TRIGGER collection_translations_update;
                     DROP TRIGGER collections_metadata_revision;
                     {revision}
                     ALTER TABLE movie_collections DROP COLUMN translations_json;
                     DROP TRIGGER movie_metadata_ratings_insert;
                     DROP TRIGGER movie_metadata_ratings_update;
                     DROP TRIGGER movie_metadata_translations_insert;
                     DROP TRIGGER movie_metadata_translations_update;
                     DROP TRIGGER collection_member_ratings_insert;
                     DROP TRIGGER collection_member_ratings_update;
                     DROP TRIGGER collection_member_translations_insert;
                     DROP TRIGGER collection_member_translations_update;
                     ALTER TABLE movie_metadata DROP COLUMN original_title;
                     ALTER TABLE movie_metadata DROP COLUMN overview;
                     ALTER TABLE movie_metadata DROP COLUMN ratings_json;
                     ALTER TABLE movie_metadata DROP COLUMN translations_json;
                     ALTER TABLE movie_collection_members DROP COLUMN original_title;
                     ALTER TABLE movie_collection_members DROP COLUMN overview;
                     ALTER TABLE movie_collection_members DROP COLUMN certification;
                     ALTER TABLE movie_collection_members DROP COLUMN ratings_json;
                     ALTER TABLE movie_collection_members DROP COLUMN translations_json;"
                );
                &previous_detail_facts
            }
            // 0164 adds discovery tables and replaces the 0093 collection search admission guard,
            // which is restored verbatim below.
            "movie_discovery_feed" => {
                "DROP TRIGGER collection_search_requests_insert; \
                 DROP TABLE movie_discovery_additions; \
                 DROP TABLE discovery_refresh_commands; \
                 DROP TABLE movie_discovery_candidates; \
                 DROP TABLE movie_discovery_feed; \
                 DROP TABLE movie_recommendations;"
            }
            // 0163 only replaces the two implementation guards; the 0096 versions are restored
            // verbatim below.
            "import_list_account_grants" => {
                "DROP TRIGGER import_list_oauth_connections_implementation; \
                 DROP TRIGGER import_list_oauth_sessions_implementation;"
            }
            // 0162 adds one column with a column CHECK and no index or trigger on it.
            "import_list_schedule_anchor" => "ALTER TABLE import_lists DROP COLUMN scheduled_sync_at;",
            "episode_file_history_indexes" => "DROP INDEX import_history_member_file; DROP INDEX import_history_file;",
            "release_check_runs" => "DROP TABLE release_check_runs;",
            "command_deadlines" => "DROP TRIGGER downloads_schedule_bind;
                DROP TRIGGER downloads_schedule_finish;
                DROP TRIGGER rss_schedule_bind;
                DROP TRIGGER rss_schedule_finish;
                DROP TRIGGER scheduled_backup_bind;
                DROP TRIGGER scheduled_backup_finish;
                DROP TRIGGER recycle_schedule_bind;
                DROP TRIGGER recycle_schedule_finish;
                DROP TRIGGER health_schedule_finish;
                DROP TABLE schedule_bindings;",
            "import_list_cycle" => "DROP TABLE import_list_cycles; DROP TABLE import_list_schedule;",
            "diagnostic_commands" => "DROP TABLE diagnostic_commands;",
            "maintenance_schedules" => concat!("DROP TRIGGER maintenance_movie_detached;
                DROP TRIGGER maintenance_movie_attached;
                DROP TABLE maintenance_retired_movies;
                DROP TABLE maintenance_schedules;
                DROP INDEX system_cleanup_runs;
                DROP INDEX system_rss_runs;
                DROP INDEX system_download_runs;
                DROP TRIGGER system_scene_removed;
                DROP TRIGGER system_scene_reset;
                DROP TRIGGER system_scene_finish;
                DROP TRIGGER system_pass_finish;
                DROP TRIGGER system_pass_start;
                DROP TABLE system_task_passes;", include_str!("../../migrations/0154_system_task_passes.sql")),
            "host_preferences" => "DROP TABLE host_preferences;",
            "system_task_passes" => "DROP INDEX system_cleanup_runs;
                DROP INDEX system_rss_runs;
                DROP INDEX system_download_runs;
                DROP TRIGGER system_scene_removed;
                DROP TRIGGER system_scene_reset;
                DROP TRIGGER system_scene_finish;
                DROP TRIGGER system_pass_finish;
                DROP TRIGGER system_pass_start;
                DROP TABLE system_task_passes;",
            "domain_health" => "DROP TRIGGER series_health_added;
                DROP TRIGGER series_health_moved;
                DROP TRIGGER series_health_deleted;
                DROP TRIGGER movies_health_added;
                DROP TRIGGER movies_health_moved;
                DROP TRIGGER movies_health_deleted;
                DROP TRIGGER notification_outage_extend;
                DROP TRIGGER import_list_outage_extend;
                DROP TRIGGER import_list_health_eligibility;
                DROP TRIGGER credential_health_rotate;
                DROP TRIGGER reset_health_consumed;
                DELETE FROM health_checks WHERE check_key IN ('api_key','download_client_automatic_removal','download_client_sorting','package_message','update','proxy','system_time','oidc','sqlite_version','release_branch','password_reset_token');",
            "retired_resource_ids" => "DROP INDEX snapshot_resource_ids;
                DROP TRIGGER retire_series_id;
                DROP TRIGGER retire_episodes_id;
                DROP TRIGGER retire_episode_files_id;
                DROP TRIGGER retire_movie_metadata_id;
                DROP TRIGGER retire_movies_id;
                DROP TRIGGER retire_movie_files_id;
                DROP TRIGGER retire_movie_credits_id;
                DROP TRIGGER retire_movie_collections_id;
                DROP TRIGGER retire_custom_formats_id;
                DROP TRIGGER retire_quality_profiles_id;
                DROP TRIGGER retire_release_profiles_id;
                DROP TRIGGER retire_delay_profiles_id;
                DROP TABLE retired_resource_ids;",
            "transport_preferences" => "DROP TABLE transport_preferences;",
            "indexer_release_options" => "DROP TABLE indexer_release_options; DROP TABLE indexer_options; ALTER TABLE series DROP COLUMN imdb_id;",
            "client_controls" => "DROP TRIGGER client_control_after_import; DROP TABLE client_controls; DROP TABLE download_scope_options;",
            "v3_refresh_batches" => "DROP TRIGGER v3_refresh_member_removed;
                DROP TRIGGER v3_refresh_member_status; DROP TABLE v3_refresh_members;",
            "interactive_client" => {
                // Restore the admission guard from before interactive client selection.
                let previous = include_str!("../../migrations/0111_release_push.sql");
                &previous[previous.find("DROP TRIGGER rss_candidate_admit;").unwrap()
                    ..previous.find("CREATE TRIGGER release_push_episode").unwrap()]
            }
            "client_identity_facts" => {
                let selection = include_str!("../../migrations/0052_download_client_selection.sql");
                let start = selection.find("CREATE TRIGGER rss_identity_closed").unwrap();
                let end = selection[start..].find(" END;").unwrap() + start + 5;
                previous_identity = format!("DROP TRIGGER rss_identity_closed; {}", &selection[start..end]);
                &previous_identity
            }
            "unissued_legacy_grab" => {
                let selection = include_str!("../../migrations/0052_download_client_selection.sql");
                let retained = &selection[selection.find("DROP TRIGGER rss_hash_retained;").unwrap()..];
                previous_ownership = format!("DROP TRIGGER rss_legacy_unissued; {} {}",
                    include_str!("../../migrations/0145_search_handoff_domains.sql"),
                    &retained[..retained.find(" END;").unwrap()+5]);
                &previous_ownership
            }
            "search_handoff_domains" => {
                let source = include_str!("../../migrations/0141_pack_membership.sql");
                &source[source.find("DROP TRIGGER rss_candidate_transition;").unwrap()..]
            }
            "rss_claim_candidate_index" => "DROP INDEX rss_hash_claims_candidate;",
            "retired_tag_ids" => "DROP TRIGGER retire_tag_id;
                DROP TABLE retired_tag_ids;",
            // Restore the exact pre-opt-in schema, including triggers owned by existing tables.
            "scene_refresh" => "DROP TRIGGER scene_refresh_removed;
                DROP TRIGGER scene_refresh_preference;
                DROP TRIGGER scene_refresh_identity;
                DROP TRIGGER scene_refresh_target;
                DROP TRIGGER scene_refresh_created;
                DROP TABLE scene_refresh_schedules;",
            "library_refresh_schedules" => "DROP TRIGGER library_refresh_settle;
                DROP TRIGGER library_refresh_owner;
                DROP TABLE library_refresh_children;
                DROP TABLE library_refresh_schedules;",
            "tv_search_groups" => "DROP TRIGGER tv_search_member_status;
                DROP TRIGGER tv_search_member_removed;
                DROP TABLE tv_search_members;
                DROP TABLE tv_search_groups;",
            "health_readiness" => "DROP TRIGGER health_movie_naming_update;
                DROP TRIGGER health_ptp_insert;
                DROP TRIGGER health_ptp_update;
                DROP TRIGGER health_ptp_delete;
                DELETE FROM health_checks WHERE check_key IN ('ptp_old_settings','movie_folder_naming','app_data_location','allowed_hosts');",
            "v3_import_list" => "DROP TRIGGER v3_import_list_report;
                ALTER TABLE system_events DROP COLUMN list_missing_count;
                DROP TABLE v3_import_list_settings;",
            "library_moves" => "DROP TRIGGER library_move_active_retained;
                 DROP TRIGGER library_move_transition;
                 DROP TRIGGER library_move_entries_immutable;
                 DROP TRIGGER library_move_stage_immutable;
                 DROP TRIGGER library_move_manual_import;
                 DROP TRIGGER library_move_catalog_identity;
                 DROP TRIGGER library_move_movie_identity;
                 DROP TRIGGER library_move_series_identity;
                 DROP TRIGGER library_move_root_update;
                 DROP TRIGGER library_move_root_insert;
                 DROP TRIGGER move_movie_removed;
                 DROP TRIGGER move_movie_added;
                 DROP TRIGGER move_series_removed;
                 DROP TRIGGER move_series_added;
                 DROP TRIGGER library_move_movie_files_delete;
                 DROP TRIGGER library_move_movie_files_update;
                 DROP TRIGGER library_move_movie_files_insert;
                 DROP TRIGGER library_move_movies_delete;
                 DROP TRIGGER library_move_movies_update;
                 DROP TRIGGER library_move_movies_insert;
                 DROP TRIGGER library_move_episode_files_delete;
                 DROP TRIGGER library_move_episode_files_update;
                 DROP TRIGGER library_move_episode_files_insert;
                 DROP TRIGGER library_move_series_delete;
                 DROP TRIGGER library_move_series_update;
                 DROP TRIGGER library_move_series_insert;
                 DROP TRIGGER library_move_rename;
                 DROP TRIGGER library_move_rescan;
                 DROP TRIGGER library_move_delete;
                 DROP TRIGGER library_move_import;
                 DROP TRIGGER library_move_root;
                 DROP TRIGGER library_moves_immutable;
                 DROP VIEW moving_paths;
                 DROP VIEW moving_owners;
                 DROP TABLE library_move_incarnations;
                 DROP TABLE library_moves;",
            "administrator" => "DROP TABLE administrator;",
            "application_credentials" => "DROP TABLE application_credentials;",
            "v3_wire_ids" => "DROP TABLE v3_wire_ids;",
            "administrator_reset" => "DROP TABLE administrator_reset;",
            // Reconstruct 0119 with its immutable triggers and all pre-existing wire IDs.
            "v3_alternate_title_ids" => concat!(
                "DROP TRIGGER v3_wire_ids_no_edit; DROP TRIGGER v3_wire_ids_no_remove;
                 ALTER TABLE v3_wire_ids RENAME TO expanded_wire_ids;",
                include_str!("../../migrations/0119_v3_wire_ids.sql"),
                "INSERT INTO v3_wire_ids SELECT id,media_type,resource,identity_hash
                 FROM expanded_wire_ids WHERE resource!='alttitle'; DROP TABLE expanded_wire_ids;"
            ),
            "queue_grab" => "ALTER TABLE rss_candidates DROP COLUMN queue_grab_requested;",
            "tv_metadata_source" => "DROP TABLE tv_series_languages; DROP TABLE tv_metadata_source;",
            "v3_settings" => "DROP TABLE ui_accessibility_settings; DROP TABLE movie_certification_settings;",
            // 0129 registers four scope-specific checks and invalidates cooldowns on edits.
            "health_outages" => "DROP TRIGGER clear_notification_outages;
                DROP TRIGGER clear_import_list_outages;
                ALTER TABLE notification_deliveries DROP COLUMN outage_revision;
                ALTER TABLE import_list_runs DROP COLUMN outage_revision;
                DROP TABLE notification_outages;
                DROP TABLE import_list_outages;
                DELETE FROM health_checks WHERE check_key IN ('notification_status','import_list_status');",
            // Remove the 0128 writers on command and health tables before removing their destinations.
            "system_events" => {
                "DROP TRIGGER system_event_list; DROP TRIGGER system_event_metadata;
                DROP TRIGGER system_event_search; DROP TRIGGER system_event_rss;
                DROP TRIGGER system_event_download; DROP TRIGGER system_event_health;
                DROP TABLE system_events; DROP TABLE system_versions;"
            }
            // 0127 adds only the two domain pairs and the movie webhook check.
            "health_discovery" => {
                "DELETE FROM health_checks WHERE check_key IN ('jackett_all','import_list_root','slack_url');"
            }
            // Undo only 0126, including its triggers on older library and configuration tables.
            "list_cleanup" => {
                "DROP TRIGGER list_cleanup_bin;
                DROP TRIGGER list_cleanup_root;
                DROP TRIGGER list_cleanup_signout;
                DROP TRIGGER list_cleanup_reset;
                DROP TRIGGER list_cleanup_import_list_tags_update;
                DROP TRIGGER list_cleanup_import_list_tags_delete;
                DROP TRIGGER list_cleanup_import_list_tags_insert;
                DROP TRIGGER list_cleanup_import_list_oauth_connections_update;
                DROP TRIGGER list_cleanup_import_list_oauth_connections_delete;
                DROP TRIGGER list_cleanup_import_list_oauth_connections_insert;
                DROP TRIGGER list_cleanup_movie_incarnation;
                DROP TRIGGER list_cleanup_tv_incarnation;
                DROP TRIGGER list_cleanup_revoked;
                DROP TRIGGER list_cleanup_granted;
                DROP TRIGGER list_cleanup_change;
                DROP TRIGGER list_cleanup_delete;
                DROP TRIGGER list_cleanup_insert;
                DROP TRIGGER list_cleanup_epoch;
                DROP TRIGGER list_cleanup_failed;
                DROP TRIGGER list_cleanup_start;
                DROP TABLE list_cleanup_effects;
                DROP TABLE list_cleanup_candidates;
                DROP TABLE list_cleanup_runs;
                DROP TABLE list_cleanup_previews;
                DROP TABLE list_cleanup_policies;
                DROP TABLE list_cleanup_domains;"
            }
            "membership_removal" => {
                // The previous schema used unguarded file-deletion notifications from 0083.
                let source = include_str!("../../migrations/0083_pr31_main_alignment.sql");
                let start = source
                    .find("CREATE TRIGGER notification_event_episode_file_delete")
                    .unwrap();
                let end = source
                    .find("DROP TRIGGER IF EXISTS notification_event_upgrade_file_delete_rss")
                    .unwrap();
                previous_ownership = format!(
                    "DROP TRIGGER notification_event_episode_file_delete;
                     DROP TABLE membership_removal_guard; {}",
                    &source[start..end]
                );
                &previous_ownership
            }
            "custom_filters" => "DROP TABLE custom_filters;",
            // 0122 replaces the allowlist and seeds six rows. Restore the exact 0121 schema and policies.
            "metadata_consumer_formats" => concat!(
                "ALTER TABLE metadata_consumers RENAME TO expanded_consumers;",
                include_str!("../../migrations/0121_metadata_consumers.sql"),
                "INSERT OR REPLACE INTO metadata_consumers SELECT * FROM expanded_consumers
                 WHERE implementation IN ('plex','mediabrowser');
                 DROP TABLE expanded_consumers;"
            ),
            "metadata_consumers" => "DROP TABLE metadata_consumers;",
            "tribler_settings" => "DROP TABLE tribler_settings;",
            "movie_certification" => "ALTER TABLE movie_metadata DROP COLUMN certification;",
            "release_push" => {
                // 0111 replaces only the RSS admission guard in 0099.
                let source = include_str!("../../migrations/0099_release_capacity.sql");
                let start = source.find("DROP TRIGGER rss_candidate_admit;").unwrap();
                let end = source.find("DROP TRIGGER search_results_admit;").unwrap();
                previous_ownership = format!(
                    "DROP TRIGGER release_push_episode;
                     {}
                     DROP TABLE release_push_receipts;",
                    &source[start..end]
                );
                &previous_ownership
            }
            // 0110 owns the scope markers and their table-local authority triggers.
            "wanted_tv_scopes" => "DROP TABLE wanted_tv_scopes;",
            "rqbit" | "nzbvortex" | "hadouken" | "blackhole" | "tribler" | "pneumatic" | "freebox" => {
                // Restore exactly the six scope guards replaced by the latest client.
                let (objects, predecessor) = if name == "freebox" {
                    ("DROP TABLE freebox_settings;",include_str!("../../migrations/0117_pneumatic.sql"))
                } else if name == "pneumatic" {
                    (
                        "DROP INDEX provider_pneumatic_folders;",
                        include_str!("../../migrations/0114_tribler.sql"),
                    )
                } else if name == "tribler" {
                    ("", include_str!("../../migrations/0112_blackhole.sql"))
                } else if name == "blackhole" {
                    (
                        "DROP INDEX provider_blackhole_folders; DROP TABLE blackhole_roots;",
                        include_str!("../../migrations/0109_hadouken.sql"),
                    )
                } else if name == "hadouken" {
                    ("", include_str!("../../migrations/0108_nzbvortex.sql"))
                } else if name == "rqbit" {
                    (
                        "DROP TRIGGER rqbit_scope_insert;
                      DROP TRIGGER rqbit_scope_update;
                      DROP INDEX provider_rqbit_labels;
                      DROP TABLE rqbit_roots;",
                        include_str!("../../migrations/0105_usenet_downloadstation.sql"),
                    )
                } else {
                    (
                        "DROP INDEX provider_vortex_groups;",
                        include_str!("../../migrations/0107_rqbit.sql")
                            .split_once("CREATE TRIGGER rqbit_scope_insert")
                            .unwrap()
                            .0,
                    )
                };
                let start = predecessor
                    .find("DROP TRIGGER provider_scope_shape_insert;")
                    .unwrap();
                // Only the synthetic downgrade may remove a registered implementation.
                let retained = include_str!("../../migrations/0059_download_client_registry.sql")
                    .lines()
                    .find(|line| {
                        line.starts_with("CREATE TRIGGER provider_implementation_retained ")
                    })
                    .unwrap();
                previous_placement = format!(
                    "{objects}
                     DROP TRIGGER provider_implementation_retained;
                     DELETE FROM provider_implementations WHERE implementation='{name}' OR ('{name}'='blackhole' AND implementation IN ('torrentblackhole','usenetblackhole'));
                     {retained}
                     {}",
                    &predecessor[start..]
                );
                &previous_placement
            }
            "usenet_downloadstation" => {
                // 0105 adds one destination index and replaces the six scope guards from 0103.
                let guards = include_str!("../../migrations/0103_vuze.sql")
                    .split_once("DROP TRIGGER provider_scope_shape_insert;")
                    .unwrap()
                    .1
                    .split_once("DROP INDEX provider_torrent_labels;")
                    .unwrap()
                    .0;
                let retained = include_str!("../../migrations/0059_download_client_registry.sql")
                    .lines()
                    .find(|line| {
                        line.starts_with("CREATE TRIGGER provider_implementation_retained ")
                    })
                    .unwrap();
                previous_placement = format!(
                    "DROP INDEX provider_nzb_destinations;
                    DROP TRIGGER provider_scope_shape_insert;
                    {guards}
                    DROP TRIGGER provider_implementation_retained;
                    DELETE FROM provider_implementations WHERE implementation='usenetdownloadstation';
                    {retained}"
                );
                &previous_placement
            }
            "vuze" => {
                // 0103 expands the scope guards and rebuilds the Transmission directory table.
                let guards = include_str!("../../migrations/0090_indexer_breadth.sql")
                    .split_once("DROP TRIGGER provider_scope_shape_insert;")
                    .unwrap()
                    .1;
                let (placement, triggers) = include_str!("../../migrations/0062_transmission.sql")
                    .split_once("CREATE UNIQUE INDEX provider_torrent_labels")
                    .unwrap()
                    .1
                    .split_once("CREATE TRIGGER provider_scope_directory_insert")
                    .unwrap();
                let retained = include_str!("../../migrations/0059_download_client_registry.sql")
                    .lines()
                    .find(|line| {
                        line.starts_with("CREATE TRIGGER provider_implementation_retained ")
                    })
                    .unwrap();
                previous_placement = format!(
                    "DROP TRIGGER provider_scope_shape_insert;
                    {guards}
                    DROP INDEX provider_torrent_labels;
                    DROP TRIGGER provider_scope_directory_category;
                    ALTER TABLE provider_scope_directories RENAME TO previous_scope_directories;
                    CREATE UNIQUE INDEX provider_torrent_labels{placement}
                    INSERT INTO provider_scope_directories SELECT * FROM previous_scope_directories;
                    DROP TABLE previous_scope_directories;
                    CREATE TRIGGER provider_scope_directory_insert{triggers}
                    DROP TRIGGER provider_implementation_retained;
                    DELETE FROM provider_implementations WHERE implementation='vuze';
                    {retained}"
                );
                &previous_placement
            }
            "download_failures" => {
                // 0102 replaces the ownership guards. Reuse their exact predecessor definitions.
                let guards = include_str!("../../migrations/0054_downloaded_scan.sql")
                    .split_once("DROP TRIGGER rss_movie_target_owned;")
                    .unwrap()
                    .1
                    .split_once("CREATE TRIGGER scan_same_path_commit")
                    .unwrap()
                    .0;
                previous_ownership = format!(
                    "DROP TRIGGER failed_receipt_no_import;
                    DROP TRIGGER rss_movie_target_owned;
                    DROP INDEX failed_release_series;
                    DROP INDEX failed_release_movie;
                    DROP TABLE download_failures;
                    DROP TABLE search_release_identities;
                    DROP TABLE download_failure_policies;
                    {guards}"
                );
                &previous_ownership
            }
            "collection_member_status" => {
                "ALTER TABLE movie_collection_members DROP COLUMN release_status;"
            }
            "library_preferences" => "DROP TABLE library_preferences;",
            "irish_language" => {
                // Replay the same lossless column and policy rebuild with the pre-Irish bounds.
                previous_bounds = include_str!("../../migrations/0101_irish_language.sql")
                    .replace("BETWEEN 0 AND 53", "BETWEEN 0 AND 52")
                    .replace("BETWEEN 0 AND 58", "BETWEEN 0 AND 57")
                    .replace("BETWEEN -2 AND 58", "BETWEEN -2 AND 57");
                previous_bounds.as_str()
            }
            "download_client_capacity" => {
                "DROP TRIGGER download_client_scope_capacity_insert; \
                 DROP TRIGGER download_client_scope_capacity_update;"
            }
            // 0094 adds columns and triggers only: drop the triggers first (they reference the
            // columns), then the columns; each CHECK is a column constraint, so DROP COLUMN works.
            "import_list_admission" => {
                "DROP TRIGGER import_list_search_requests_progress; \
                 DROP TRIGGER import_list_runs_interruptions; \
                 ALTER TABLE import_list_search_requests DROP COLUMN commands_admitted; \
                 ALTER TABLE import_list_search_requests DROP COLUMN targets_admitted; \
                 ALTER TABLE import_list_search_requests DROP COLUMN cursor_target; \
                 ALTER TABLE import_list_search_requests DROP COLUMN targets_total; \
                 ALTER TABLE import_list_search_requests DROP COLUMN capture_max_target; \
                 ALTER TABLE import_list_search_requests DROP COLUMN chunked_at; \
                 ALTER TABLE import_list_runs DROP COLUMN interruptions;"
            }
            // 0093 creates two tables with their indexes and triggers. Drop the triggers first:
            // with foreign keys on, DROP TABLE runs an implicit DELETE that the marker table's
            // delete guard would refuse. Indexes go with their tables; markers before intents.
            "collection_search" => {
                "DROP TRIGGER collection_search_commands_delete; \
                 DROP TRIGGER collection_search_commands_update; \
                 DROP TRIGGER collection_search_commands_insert; \
                 DROP TABLE collection_search_commands; \
                 DROP TRIGGER collection_search_requests_update; \
                 DROP TRIGGER collection_search_requests_insert; \
                 DROP TABLE collection_search_requests;"
            }
            // 0096 creates two tables and five triggers; no other table references them and the
            // triggers guard inserts/updates only, but they are dropped first to mirror 0093.
            "import_list_authorization" => {
                "DROP TRIGGER import_list_oauth_sessions_identity; \
                 DROP TRIGGER import_list_oauth_sessions_implementation; \
                 DROP TABLE import_list_oauth_sessions; \
                 DROP TRIGGER import_list_oauth_connections_implementation; \
                 DROP TRIGGER import_list_oauth_connections_identity; \
                 DROP TRIGGER import_list_oauth_connections_revision; \
                 DROP TABLE import_list_oauth_connections;"
            }
            // 0097 adds columns, four indexes and replaces one trigger: drop the replacement and the
            // indexes (they reference the new columns), then the columns (each CHECK is a column constraint); the 0060 trigger
            // is restored from the migration file below and its stored SQL is compared.
            "recovery_fairness" => {
                "DROP TRIGGER recycle_bin_cleanup_transition; \
                 DROP INDEX file_deletions_due; \
                 DROP INDEX upgrade_recycles_due; \
                 DROP INDEX file_deletions_ready; \
                 DROP INDEX upgrade_recycles_ready; \
                 ALTER TABLE file_deletions DROP COLUMN recovery_attempts; \
                 ALTER TABLE file_deletions DROP COLUMN recovery_next_at; \
                 ALTER TABLE upgrade_recycles DROP COLUMN recovery_attempts; \
                 ALTER TABLE upgrade_recycles DROP COLUMN recovery_next_at; \
                 ALTER TABLE recycle_bin_cleanup_commands DROP COLUMN busy_deferrals; \
                 ALTER TABLE recycle_bin_cleanup_commands DROP COLUMN waiting_since;"
            }
            "collection_refresh_outages" => {
                "ALTER TABLE collection_refresh_commands DROP COLUMN unavailable;"
            }
            "release_capacity" => {
                "DROP TRIGGER rss_candidate_admit;
                 DROP TRIGGER search_results_admit;
                 DROP VIEW release_payload_usage;
                 DROP VIEW search_offer_slots;
                 DROP VIEW rss_dispatch_slots;
                 DROP INDEX rss_dispatch_live;
                 DROP INDEX rss_payload_live;
                 DROP INDEX rss_movie_claims;
                 DROP INDEX rss_episode_claims;
                 DROP INDEX processing_recovery;
                 DROP INDEX search_unselected_expiry;"
            }
            "cleanup_generations" => {
                "DROP TRIGGER import_quarantine_generation;
                 DROP TRIGGER scan_cleanup_generations;"
            }
            "custom_format_conditions" => {
                // 0256 rebuilds both tables of 0034 and the trigger of 0152 with a higher limit.
                let tables = include_str!("../../migrations/0034_custom_formats.sql");
                let start = tables.find("CREATE TABLE custom_formats (").unwrap();
                let end = tables.find("-- Positive thresholds").unwrap();
                let triggers = include_str!("../../migrations/0152_retired_resource_ids.sql");
                let from = triggers
                    .find("CREATE TRIGGER retire_custom_formats_id ")
                    .unwrap();
                let to = from + triggers[from..].find("\nEND;").unwrap() + "\nEND;".len();
                previous_ownership = format!(
                    "DROP TABLE quality_profile_format_scores;
                     DROP TABLE custom_formats;
                     {}
                     {}",
                    &tables[start..end],
                    &triggers[from..to]
                );
                &previous_ownership
            }
            // 0283_manual_import_receipts.sql adds the manual receipt table, index, view and triggers.
            "manual_import_receipts" => {
                "DROP TRIGGER manual_receipt_after_complete;
                 DROP VIEW manual_import_complete_coverage;
                 DROP TRIGGER manual_import_receipt_retained;
                 DROP TRIGGER manual_import_receipt_immutable;
                 DROP TRIGGER manual_import_receipt_admit;
                 DROP INDEX manual_import_receipts_operation;
                 DROP TABLE manual_import_receipts;"
            }
            // 0294_metadata_parity.sql adds metadata parity tables and columns.
            "metadata_parity" => {
                "DROP TRIGGER library_refresh_movie_filter;
                 DROP TABLE library_refresh_changed_movies;
                 DROP TABLE daily_series_catalog;
                 DROP INDEX sonarr_scene_mappings_norm;
                 DROP INDEX sonarr_scene_mappings_tvdb;
                 DROP TABLE sonarr_scene_mappings;
                 DROP INDEX series_scene_coordinates_scene;
                 DROP TABLE series_scene_coordinates;
                 DROP TABLE series_translations;
                 ALTER TABLE library_refresh_schedules DROP COLUMN changed_checked_at;
                 ALTER TABLE library_refresh_schedules DROP COLUMN changed_ids_json;
                 ALTER TABLE library_refresh_schedules DROP COLUMN last_changed_sync_at;
                 ALTER TABLE movie_alternative_titles DROP COLUMN year;
                 ALTER TABLE movie_alternative_titles DROP COLUMN source_id;
                 ALTER TABLE movie_alternative_titles DROP COLUMN source_type;
                 ALTER TABLE movie_metadata DROP COLUMN popularity;
                 ALTER TABLE movie_metadata DROP COLUMN youtube_trailer_id;
                 ALTER TABLE movie_metadata DROP COLUMN website;
                 ALTER TABLE file_metadata DROP COLUMN release_hash;
                 ALTER TABLE episodes DROP COLUMN aired_before_episode_number;
                 ALTER TABLE episodes DROP COLUMN aired_before_season_number;
                 ALTER TABLE episodes DROP COLUMN aired_after_season_number;
                 ALTER TABLE seasons DROP COLUMN title;
                 ALTER TABLE series DROP COLUMN season_types_json;
                 ALTER TABLE series DROP COLUMN ratings_votes;
                 ALTER TABLE series DROP COLUMN original_title;
                 ALTER TABLE series DROP COLUMN last_aired;
                 ALTER TABLE series DROP COLUMN air_time;
                 ALTER TABLE series DROP COLUMN anilist_ids;
                 ALTER TABLE series DROP COLUMN mal_ids;
                 ALTER TABLE series DROP COLUMN tv_rage_id;
                 ALTER TABLE series DROP COLUMN season_type;"
            }
            // Restore the 0295 companion tables intact before replaying 0300.
            "tracked_companions" => {
                "DROP TRIGGER retire_movie_companions;
                 DROP TRIGGER retire_episode_companions;
                 DROP INDEX other_extra_files_movie;
                 DROP INDEX other_extra_files_episode;
                 DROP INDEX subtitle_files_movie;
                 DROP INDEX subtitle_files_episode;
                 ALTER TABLE other_extra_files DROP COLUMN locally_discovered;
                 ALTER TABLE other_extra_files DROP COLUMN size;
                 ALTER TABLE subtitle_files DROP COLUMN locally_discovered;
                 ALTER TABLE subtitle_files DROP COLUMN size;"
            }
            other => panic!(
                "latest migration {other:?} has no undo SQL in this fixture; add the statements \
                 that remove the objects it creates"
            ),
        };
        assert_eq!(version as usize, hrrdarr::db::latest_schema_version());
        c.execute_batch(undo).await?;
        if name == "imported_hash_handover" {
            let source = include_str!("../../migrations/0252_uncertain_receipts.sql");
            let start = source.find("CREATE TRIGGER rss_hash_retained ").unwrap();
            c.execute_batch(&source[start..]).await?;
        }
        if name == "unstaged_imports" {
            // Restore both pre-0273 guards, not just the trigger names needed by DROP.
            let retained = include_str!("../../migrations/0026_download_processing.sql")
                .lines()
                .find(|line| line.starts_with("CREATE TRIGGER candidate_import_retained "))
                .unwrap();
            c.execute_batch(retained).await?;
            let source = include_str!("../../migrations/0182_client_tracking.sql");
            let start = source
                .find("CREATE TRIGGER processing_transition ")
                .unwrap();
            let end = start + source[start..].find("\nEND;").unwrap() + 5;
            c.execute_batch(&source[start..end]).await?;
        }
        if name == "release_capacity" {
            // Restore both admission contracts from the actual preceding migration bodies.
            for (source, trigger) in [
                (
                    include_str!("../../migrations/0052_download_client_selection.sql"),
                    "rss_candidate_admit",
                ),
                (
                    include_str!("../../migrations/0027_targeted_search.sql"),
                    "search_results_admit",
                ),
            ] {
                let start = source.find(&format!("CREATE TRIGGER {trigger} ")).unwrap();
                let end = start + source[start..].find("\nEND;").unwrap() + 5;
                c.execute_batch(&source[start..end]).await?;
            }
        }
        if name == "movie_discovery_feed" {
            let source = include_str!("../../migrations/0093_collection_search.sql");
            let start = source
                .find("CREATE TRIGGER collection_search_requests_insert ")
                .expect("0093 defines the guard");
            let end = start + source[start..].find("\nEND;").expect("the guard ends") + 5;
            c.execute_batch(&source[start..end]).await?;
        }
        if name == "import_list_account_grants" {
            // Restore the Trakt-only guards exactly as 0096 created them (one-line bodies).
            let source = include_str!("../../migrations/0096_import_list_authorization.sql");
            for trigger in [
                "import_list_oauth_connections_implementation",
                "import_list_oauth_sessions_implementation",
            ] {
                let start = source
                    .find(&format!("CREATE TRIGGER {trigger} "))
                    .expect("0096 defines the guard");
                let end = start + source[start..].find("END;").expect("the guard ends") + 4;
                c.execute_batch(&source[start..end]).await?;
            }
        }
        if name == "recovery_fairness" {
            // The exact statement from 0060, up to the trigger's own closing line (its body holds
            // inner `CASE ... END;` lines, so the first `END;` is not the end).
            let source = include_str!("../../migrations/0060_recycle_bin.sql");
            let start = source
                .find("CREATE TRIGGER recycle_bin_cleanup_transition")
                .expect("0060 defines the cleanup transition trigger");
            let end = start
                + source[start..]
                    .find("\nEND;")
                    .expect("the trigger ends on its own END; line")
                + "\nEND".len();
            let statement = &source[start..end];
            c.execute_batch(&format!("{statement};")).await?;
            let stored: String = c
                .query(
                    "SELECT sql FROM sqlite_master WHERE type='trigger' AND name='recycle_bin_cleanup_transition'",
                    (),
                )
                .await?
                .next()
                .await?
                .expect("the restored trigger exists")
                .get(0)?;
            assert_eq!(
                stored, statement,
                "the pre-0097 trigger is restored verbatim"
            );
        }
        c.execute("DELETE FROM schema_migrations WHERE version=?1", [version])
            .await?;
    }
    let mut b = Process::spawn(&files.0, 1);
    let origin = b.ready().await;
    assert!(
        b.output().contains("event=migration_backup_created"),
        "{}",
        b.output()
    );
    assert!(
        b.output().contains("event=backup_published"),
        "{}",
        b.output()
    );
    let (_, page) = call(
        &origin,
        "GET",
        "/api/v1/system/backups?backup_type=update",
        None,
    )
    .await;
    assert_eq!(page["total"], 1, "{page}");
    let id = page["items"][0]["id"].as_str().unwrap().to_owned();
    let (_, detail) = call(
        &origin,
        "GET",
        &format!("/api/v1/system/backups/{id}"),
        None,
    )
    .await;
    let older = hrrdarr::db::latest_schema_version() - 1;
    assert_eq!(detail["manifest"]["backup_type"], "update");
    assert_eq!(detail["manifest"]["schema_version"], older);
    // The runner's own recovery directory is retained alongside the typed archive.
    assert!(
        names_in(&files.0)
            .iter()
            .any(|n| n.starts_with(".hrrdarr-migration-"))
    );
    let (got, staged) = call(
        &origin,
        "POST",
        &format!("/api/v1/system/backups/{id}/restore"),
        None,
    )
    .await;
    assert_eq!(got, 202, "{staged}");
    assert_eq!(staged["schema_version"], older);
    b.stop();
    let mut b = Process::spawn(&files.0, 2);
    let origin = b.ready().await;
    let output = b.output();
    assert!(output.contains("event=backup_restore_applied"), "{output}");
    assert!(
        output.contains("event=migration_backup_created"),
        "restored older schema migrates again: {output}"
    );
    let (_, series) = call(&origin, "GET", "/api/v1/tv/series", None).await;
    assert_eq!(series["items"][0]["title"], "Backup Harbor");
    let (_, page) = call(
        &origin,
        "GET",
        "/api/v1/system/backups?backup_type=update",
        None,
    )
    .await;
    assert_eq!(page["total"], 2);
    b.stop();
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inventory_over_one_thousand_retains_pagination_and_id_operations() -> Result<(), Error> {
    let files = Sandbox::new();
    let a = Instance::start(&files.db(), ApiLimits::default()).await;
    let published =
        backup::create_backup(&a.db, BackupType::Manual, BackupLimits::command()).await?;
    let folder = files.0.join("Backups/manual");
    let source = folder.join(&published.backup.name);
    // Hard links keep this fixture small while exercising real directory enumeration and archives.
    for n in 0..1002 {
        std::fs::hard_link(&source, folder.join(old_name(2025, &format!("{n:08x}"))))?;
        std::fs::write(folder.join(format!("foreign-{n}")), b"ignored")?;
    }
    let origin = a.origin();
    let (status, first) = call(&origin, "GET", "/api/v1/system/backups?limit=100", None).await;
    assert_eq!(status, 200, "{first}");
    assert_eq!(
        first["total"], 1003,
        "foreign files cannot hide retained archives"
    );
    assert_eq!(first["items"][0]["id"], published.backup.id);
    let (status, last) = call(
        &origin,
        "GET",
        "/api/v1/system/backups?offset=1001&limit=100",
        None,
    )
    .await;
    assert_eq!(status, 200, "{last}");
    assert_eq!(last["total"], 1003);
    assert_eq!(last["items"].as_array().unwrap().len(), 2);
    let id = last["items"][1]["id"].as_str().unwrap();
    let path = format!("/api/v1/system/backups/{id}");
    let (status, detail) = call(&origin, "GET", &path, None).await;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["backup"]["id"], id);
    assert_eq!(download(&origin, id).await, std::fs::read(&source)?);
    let (status, restore) = call(&origin, "POST", &format!("{path}/restore"), None).await;
    assert_eq!(status, 202, "{restore}");
    assert_eq!(restore["backup_id"], id);
    assert_eq!(
        call(&origin, "DELETE", "/api/v1/system/restore", None)
            .await
            .0,
        204
    );
    assert_eq!(call(&origin, "DELETE", &path, None).await.0, 204);
    assert_eq!(call(&origin, "GET", &path, None).await.0, 404);
    assert!(
        source.exists(),
        "deleting one name preserves the original backup"
    );
    a.stop().await;
    Ok(())
}
