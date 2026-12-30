//! Real HTTP + real worker coverage of downloaded-folder scan phase C: tracked receipt
//! reservation, typed coverage and the processing handback, and move-mode source-directory
//! cleanup with its explicit resume. Temporary directories and databases, 127.0.0.1:0
//! listeners; the RSS upgrade scenarios use a loopback indexer and download client.
use axum::{
    body::Bytes,
    extract::{OriginalUri, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
};
use hrrdarr::{
    commands, completed_download_handling, db::Database, health, metadata::MetadataClient,
    providers,
};
use serde_json::{Value, json};
use std::{
    os::unix::fs::MetadataExt,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use uuid::Uuid;

/// Hang detector for polling the real one-step-per-second worker, not a performance bound: one
/// scenario needs ~25 s of ticks on an idle host, so a 30 s window expired whenever the suite ran
/// its scenarios side by side (issue #38). A passing wait returns as soon as its state holds.
const WAIT: Duration = Duration::from_secs(120);

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Server(tokio::task::JoinHandle<()>);
impl Drop for Server {
    fn drop(&mut self) {
        self.0.abort();
    }
}
struct Harness {
    db: Arc<Database>,
    base: String,
    scratch: Scratch,
    _server: Server,
    worker: Option<commands::Runtime>,
}
impl Harness {
    async fn new() -> Self {
        let path = std::env::temp_dir().join(format!("hrrdarr-scan-http-{}", Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        let db = Arc::new(Database::open_local(path.join("db")).await.unwrap());
        db.connect()
            .await
            .unwrap()
            .execute_batch(SEED)
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = commands::router(db.clone())
            .merge(hrrdarr::import::router(db.clone()))
            .merge(hrrdarr::calendar::router(db.clone()))
            .merge(hrrdarr::library::router(db.clone()))
            .merge(health::router(db.clone()))
            .merge(completed_download_handling::router(db.clone()));
        let server = Server(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap()
        }));
        Self {
            db,
            base,
            scratch: Scratch(path),
            _server: server,
            worker: None,
        }
    }
    async fn start_worker(&mut self) {
        let (_, client) = providers::router_with_refresh(self.db.clone(), None);
        let metadata = Arc::new(
            MetadataClient::with_origins("http://127.0.0.1:1/", "http://127.0.0.1:1/").unwrap(),
        );
        self.worker = Some(
            commands::start_with_metadata(self.db.clone(), client, metadata)
                .await
                .unwrap(),
        );
    }
    async fn stop_worker(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.shutdown().await;
        }
    }
    /// Real library roots: series 1, movie 1 and movie 2 move under the scratch directory.
    async fn library(&self) -> (PathBuf, PathBuf) {
        let tv = self.dir("lib/tv");
        let movie = self.dir("lib/movie");
        let orbit = self.dir("lib/orbit");
        let c = self.db.connect().await.unwrap();
        c.execute(
            "UPDATE series SET path=? WHERE id=1",
            [tv.to_str().unwrap()],
        )
        .await
        .unwrap();
        c.execute(
            "UPDATE movies SET path=? WHERE id=1",
            [movie.to_str().unwrap()],
        )
        .await
        .unwrap();
        c.execute(
            "UPDATE movies SET path=? WHERE id=2",
            [orbit.to_str().unwrap()],
        )
        .await
        .unwrap();
        (tv, movie)
    }
    async fn scalar(&self, sql: &str, args: Vec<libsql::Value>) -> Option<libsql::Value> {
        let c = self.db.connect().await.unwrap();
        let mut rows = c.query(sql, args).await.unwrap();
        rows.next().await.unwrap().map(|r| r.get_value(0).unwrap())
    }
    async fn count(&self, sql: &str, args: Vec<libsql::Value>) -> i64 {
        match self.scalar(sql, args).await {
            Some(libsql::Value::Integer(n)) => n,
            other => panic!("{sql} -> {other:?}"),
        }
    }
    async fn settled(&self, domain: &str, id: Uuid) -> Value {
        self.wait(domain, id, |v| v["phase"] == "settled").await
    }
    /// Polls the children page until the predicate holds for the named child.
    async fn wait_child(
        &self,
        domain: &str,
        id: Uuid,
        relative: &str,
        done: impl Fn(&Value) -> bool,
    ) -> Value {
        tokio::time::timeout(WAIT, async {
            loop {
                let page = self.children(domain, id, "?limit=100").await;
                if let Some(child) = by_path(&page).get(relative) {
                    if done(child) {
                        return child.clone();
                    }
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("scan child did not reach the expected state")
    }
    async fn resume(&self, domain: &str, id: Uuid, child: &Value, body: Value) -> (u16, Value) {
        self.call(
            "POST",
            &format!(
                "/api/v1/{domain}/downloaded-scan-commands/{id}/children/{}/resume",
                child["id"].as_str().unwrap()
            ),
            body,
        )
        .await
    }
    fn dir(&self, name: &str) -> PathBuf {
        let path = self.scratch.0.join(name);
        std::fs::create_dir_all(&path).unwrap();
        path
    }
    async fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let mut request = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(60))
            .build()
            .unwrap()
            .request(method.parse().unwrap(), format!("{}{path}", self.base));
        if !body.is_null() {
            request = request
                .header("content-type", "application/json")
                .body(body.to_string());
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        (
            status,
            serde_json::from_str(&text).unwrap_or_else(|_| panic!("{status} {text}")),
        )
    }
    async fn admit(&self, domain: &str, id: Uuid, path: &Path, mode: &str) -> (u16, Value) {
        self.call(
            "POST",
            &format!("/api/v1/{domain}/downloaded-scan-commands"),
            json!({"id":id,"path":path,"mode":mode,"priority":"normal"}),
        )
        .await
    }
    async fn get(&self, domain: &str, id: Uuid) -> (u16, Value) {
        self.call(
            "GET",
            &format!("/api/v1/{domain}/downloaded-scan-commands/{id}"),
            Value::Null,
        )
        .await
    }
    async fn children(&self, domain: &str, id: Uuid, query: &str) -> Value {
        let (code, page) = self
            .call(
                "GET",
                &format!("/api/v1/{domain}/downloaded-scan-commands/{id}/children{query}"),
                Value::Null,
            )
            .await;
        assert_eq!(code, 200, "{page}");
        page
    }
    /// Polls the real worker until the predicate holds for the command detail.
    async fn wait(&self, domain: &str, id: Uuid, done: impl Fn(&Value) -> bool) -> Value {
        tokio::time::timeout(WAIT, async {
            loop {
                let (code, v) = self.get(domain, id).await;
                assert_eq!(code, 200, "{v}");
                if done(&v) {
                    return v;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .expect("scan command did not reach the expected state")
    }
}
// Series 1 and movie 1 deliberately share a numeric ID; movie 2 serves single-file sources.
const SEED: &str = "INSERT INTO series(id,title,path)VALUES(1,'Harbor','/fictional/tv');INSERT INTO seasons(series_id,number)VALUES(1,0),(1,1);INSERT INTO episodes(id,series_id,season,number,title,runtime,absolute_episode_number,air_date)VALUES(1,1,1,1,'Pilot',45,47,'2026-09-24'),(2,1,1,2,'Next',45,48,'2026-09-25');INSERT INTO movie_metadata(id,title,year,runtime,original_language)VALUES(1,'Harbor',2020,100,1),(2,'Orbit',2021,100,1);INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/fictional/movie'),(2,2,'/fictional/orbit');INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD');INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',3,0,0),(1,'tv',7,1,1),(2,'movies',3,0,0),(2,'movies',7,1,1);INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',0,7,100,100,100,NULL),(2,'movies',0,7,100,100,100,2);INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',1,1,'standard',0);INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)VALUES('movies',1,2,'released'),('movies',2,2,'released');";
fn wav() -> Vec<u8> {
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&16036u32.to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&8000u32.to_le_bytes());
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.resize(16044, 0);
    wav
}
fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}
fn by_path(page: &Value) -> std::collections::BTreeMap<String, Value> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["relative_path"].as_str().unwrap().to_owned(), c.clone()))
        .collect()
}

fn text(v: &str) -> libsql::Value {
    libsql::Value::Text(v.into())
}
fn payload(tag: u8) -> Vec<u8> {
    let mut bytes = wav();
    bytes.extend(std::iter::repeat_n(tag, 4096));
    bytes
}
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// One indexer and one qBittorrent client, both scoped to TV AND movies: the same provider
/// serves both domains, so only the route's domain can tell receipts apart.
struct Providers {
    indexer: String,
    client: String,
}
async fn providers(h: &Harness) -> Providers {
    providers_at(h, "http://127.0.0.1:1/").await
}
async fn providers_at(h: &Harness, endpoint: &str) -> Providers {
    let c = h.db.connect().await.unwrap();
    let (indexer, client) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    for (id, implementation) in [(&indexer, "torznab"), (&client, "qbittorrent")] {
        c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,?,?,1,1,1,1,?)", libsql::params![id.clone(), implementation, implementation, endpoint]).await.unwrap();
    }
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES(?,'torznab','tv','[5000]','[]',0,NULL)", [indexer.clone()]).await.unwrap();
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES(?,'torznab','movies','[2000]','[]',NULL,0)", [indexer.clone()]).await.unwrap();
    for media in ["tv", "movies"] {
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES(?,'qbittorrent',?,?,0,0,'started','default',0,0,0)", libsql::params![client.clone(), media, media]).await.unwrap();
        c.execute("INSERT INTO download_processing_policies(provider_id,media_type,provider_revision,revision,enabled,mode,enabled_override) VALUES(?,?,1,1,1,'copy',1)", libsql::params![client.clone(), media]).await.unwrap();
    }
    Providers { indexer, client }
}
/// An observed RSS receipt for series 1 episodes or movie 1 (numeric IDs collide on purpose).
async fn receipt(
    h: &Harness,
    p: &Providers,
    media: &str,
    title: &str,
    episodes: &[i64],
    tag: char,
) -> (String, String) {
    let c = h.db.connect().await.unwrap();
    let (command, candidate, hash) = (
        Uuid::new_v4().to_string(),
        Uuid::new_v4().to_string(),
        tag.to_string().repeat(40),
    );
    c.execute("INSERT INTO rss_commands(id,name,media_type,indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at) VALUES(?,'rss_sync',?,?,1,?,1,100,100)", libsql::params![command.clone(), media, p.indexer.clone(), p.client.clone()]).await.unwrap();
    let (series, movie) = if media == "tv" {
        (Some(1), None)
    } else {
        (None, Some(1))
    };
    c.execute("INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,movie_id,status,decision_reasons_json,created_at,updated_at) SELECT ?,id,media_type,indexer_id,indexer_revision,client_id,client_revision,?,?,?,?,?,'pending','[]',100,100 FROM rss_commands WHERE id=?", libsql::params![candidate.clone(), tag.to_string().repeat(64), title, vec![1u8; 29], series, movie, command]).await.unwrap();
    for episode in episodes {
        c.execute(
            "INSERT INTO rss_candidate_episodes VALUES(?,1,?)",
            libsql::params![candidate.clone(), *episode],
        )
        .await
        .unwrap();
    }
    let target = if media == "tv" {
        json!({"media_type":"episode","id":episodes[0]})
    } else {
        json!({"media_type":"movie","id":1})
    };
    let identity = json!({"version":1,"target":target,"hashes":[hash],"settings_fingerprint":"c".repeat(64),"payload_sha256":"d".repeat(64)}).to_string();
    c.execute(
        "UPDATE rss_candidates SET status='prepared',submission_identity_json=? WHERE id=?",
        libsql::params![identity, candidate.clone()],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO rss_hash_claims VALUES(?,?,?)",
        libsql::params![p.client.clone(), hash.clone(), candidate.clone()],
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE rss_candidates SET status='submitting',private_payload=NULL WHERE id=?",
        [candidate.clone()],
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE rss_candidates SET status='observed',observed_hash=? WHERE id=?",
        libsql::params![hash.clone(), candidate.clone()],
    )
    .await
    .unwrap();
    (candidate, hash)
}
/// A processing receipt with a measured hc021 marker: queued -> checking -> blocked. A blocked
/// receipt is not claimed by the worker, so the scan is its only possible owner.
async fn blocked_processing(h: &Harness, candidate: &str) {
    let c = h.db.connect().await.unwrap();
    c.execute("INSERT INTO download_processing(candidate_id,policy_revision,status,next_attempt_at,created_at,updated_at)VALUES(?,1,'queued',100,100,100)", [candidate]).await.unwrap();
    c.execute("UPDATE download_processing SET status='checking',preflight_attempts=1,total_preflight_attempts=1,updated_at=101 WHERE candidate_id=?", [candidate]).await.unwrap();
    c.execute("UPDATE download_processing SET status='blocked',error_code='path_mapping_missing',reasons_json='[\"hc021_mapping_missing\",\"path_mapping_missing\"]',updated_at=102 WHERE candidate_id=?", [candidate]).await.unwrap();
}
async fn processing(h: &Harness, candidate: &str) -> Value {
    let (code, v) = h
        .call(
            "GET",
            &format!("/api/v1/download-processing/{candidate}"),
            Value::Null,
        )
        .await;
    assert_eq!(code, 200, "{v}");
    v
}
async fn generation(h: &Harness, media: &str) -> i64 {
    h.count(
        "SELECT generation FROM health_checks WHERE scope=? AND check_key='remote_path_mapping'",
        vec![text(media)],
    )
    .await
}
async fn admit_tracked(
    h: &Harness,
    domain: &str,
    id: Uuid,
    path: &Path,
    mode: &str,
    p: &Providers,
    hash: &str,
) -> (u16, Value) {
    h.call(
        "POST",
        &format!("/api/v1/{domain}/downloaded-scan-commands"),
        json!({"id":id,"path":path,"mode":mode,"priority":"normal","tracked":{"provider_id":p.client,"remote_id":hash}}),
    )
    .await
}

async fn admit_successor(
    h: &Harness,
    domain: &str,
    id: Uuid,
    path: &Path,
    tracked: Option<(&str, &str)>,
    previous: Uuid,
) -> (u16, Value) {
    let mut body = json!({"id":id,"path":path,"mode":"copy","priority":"normal","supersedes_command_id":previous});
    if let Some((provider, remote)) = tracked {
        body["tracked"] = json!({"provider_id":provider,"remote_id":remote});
    }
    h.call(
        "POST",
        &format!("/api/v1/{domain}/downloaded-scan-commands"),
        body,
    )
    .await
}
fn code(response: &(u16, Value)) -> (u16, Option<&str>) {
    (response.0, response.1["error"]["code"].as_str())
}
/// Health's remote-path check is scoped to completed-download handling; enable it explicitly.
async fn enable_cdh(h: &Harness, domain: &str) {
    let route = format!("/api/v1/{domain}/completed-download-handling");
    let (status, settings) = h.call("GET", &route, Value::Null).await;
    assert_eq!(status, 200, "{settings}");
    let (status, saved) = h
        .call(
            "PUT",
            &route,
            json!({"enabled":true,"revision":settings["revision"]}),
        )
        .await;
    assert_eq!(status, 200, "{saved}");
}
/// The remote_path_mapping check and its published issue, via the real Health API.
async fn path_check(h: &Harness, domain: &str) -> Value {
    let (status, value) = h
        .call(
            "GET",
            // 0153 places remote_path_mapping and its issue on the second page in both domains.
            &format!("/api/v1/health?scope={domain}&offset=16"),
            Value::Null,
        )
        .await;
    assert_eq!(status, 200, "{value}");
    let mut check = value["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["identity"]["check_key"] == "remote_path_mapping")
        .unwrap()
        .clone();
    check["issue"] = value["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["identity"]["check_key"] == "remote_path_mapping")
        .cloned()
        .unwrap_or(Value::Null);
    check
}
/// Requests a fresh Health evaluation through the owned worker and waits for its publication.
async fn recheck(h: &Harness, domain: &str) -> Value {
    let previous = path_check(h, domain).await;
    let (status, body) = h
        .call(
            "POST",
            "/api/v1/health/commands",
            json!({"scope":domain,"priority":"high"}),
        )
        .await;
    assert_eq!(status, 202, "{body}");
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let value = path_check(h, domain).await;
            if value["evaluation"] == "current"
                && value["observed_generation"].as_i64().unwrap()
                    > previous["observed_generation"].as_i64().unwrap_or(-1)
            {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("owned Health worker must publish a fresh path observation")
}

#[tokio::test]
async fn calendar_queue_requires_a_current_claim_for_each_visible_pack_or_movie_target() {
    // Publish each observation through a successful refresh command. The schema checks
    // the client revision, media scope and item count when binding the snapshot.
    async fn observe(c: &libsql::Connection, client: &str, media: &str, title: &str, hash: &str) {
        let id = Uuid::new_v4().to_string();
        c.execute(
            "INSERT INTO commands(id,provider_id,media_type,provider_revision,next_attempt_at,created_at)
             SELECT ?,id,?,revision,100,100 FROM providers WHERE id=?",
            libsql::params![id.as_str(), media, client],
        ).await.unwrap();
        c.execute(
            "UPDATE commands SET status='running',attempts=1,started_at=100 WHERE id=?",
            [id.as_str()],
        )
        .await
        .unwrap();
        c.execute(
            "UPDATE commands SET status='succeeded',completed_at=100,items_observed=1 WHERE id=?",
            [id.as_str()],
        )
        .await
        .unwrap();
        let items = json!([{
            "domain":media, "category":media, "name":title, "hash":hash,
            "status":"downloading", "progress":0.5, "size_bytes":30, "remaining_bytes":15,
            "download_bytes_per_second":5, "upload_bytes_per_second":0, "eta_seconds":3,
            "ratio":0, "completed":false
        }]);
        let written = c.execute(
            "INSERT INTO download_refresh_snapshots(provider_id,media_type,provider_revision,observed_at,command_id,items_json)
             SELECT provider_id,media_type,provider_revision,completed_at,id,? FROM commands WHERE id=?
             ON CONFLICT(provider_id,media_type) DO UPDATE SET
             provider_revision=excluded.provider_revision,observed_at=excluded.observed_at,
             command_id=excluded.command_id,items_json=excluded.items_json",
            libsql::params![items.to_string(), id.as_str()],
        ).await.unwrap();
        assert_eq!(written, 1);
    }
    async fn check(h: &Harness, media: &str, expected: &[i64]) {
        let route =
            format!("/api/v1/{media}/calendar?start=2026-09-24&end=2026-09-26&unmonitored=true");
        let (status, page) = h.call("GET", &route, Value::Null).await;
        assert_eq!(status, 200, "{page}");
        // Both episodes or both movie release dates must be visible even in negative cases.
        assert_eq!(page["total"], 2, "{page}");
        assert_eq!(page["queued_ids"], json!(expected), "{page}");
    }

    let h = Harness::new().await;
    let p = providers(&h).await;
    let c = h.db.connect().await.unwrap();
    c.execute_batch(
        "UPDATE episodes SET air_date_utc=air_date||'T10:00:00Z';
         UPDATE movie_metadata SET in_cinemas='2026-09-24 00:00:00',digital_release='2026-09-25 00:00:00' WHERE id=1;",
    ).await.unwrap();
    let pack = "Harbor.S01E01E02.1080p.WEB-DL";
    let film = "Harbor.2020.1080p.WEB-DL";
    let (_, tv_hash) = receipt(&h, &p, "tv", pack, &[1, 2], 'a').await;
    let (_, movie_hash) = receipt(&h, &p, "movies", film, &[], 'b').await;
    let unclaimed = "c".repeat(40);

    // An identically named download without a claim must not inherit the other
    // domain's badge, even though episode 1 and movie 1 share a numeric ID.
    observe(&c, &p.client, "tv", pack, &tv_hash).await;
    observe(&c, &p.client, "movies", film, &unclaimed).await;
    check(&h, "tv", &[1, 2]).await;
    check(&h, "movies", &[]).await;
    observe(&c, &p.client, "movies", film, &movie_hash).await;
    observe(&c, &p.client, "tv", pack, &unclaimed).await;
    check(&h, "tv", &[]).await;
    check(&h, "movies", &[1]).await;

    // A provider edit clears snapshots. Reasoning: the old receipts used to lose their downloads
    // here. An edit now keeps them (#384), so the same hashes count again under the new revision.
    c.execute(
        "UPDATE providers SET revision=revision+1 WHERE id=?",
        [p.client.as_str()],
    )
    .await
    .unwrap();
    observe(&c, &p.client, "tv", pack, &tv_hash).await;
    observe(&c, &p.client, "movies", film, &movie_hash).await;
    check(&h, "tv", &[1, 2]).await;
    check(&h, "movies", &[1]).await;
}

#[tokio::test]
async fn tracked_receipts_in_both_domains_hand_back_full_coverage_and_reject_cross_domain_hashes() {
    let mut h = Harness::new().await;
    let (tv_root, movie_root) = h.library().await;
    let p = providers(&h).await;
    // Series 1 / episode 1 and movie 1 share numeric IDs; the provider serves both domains.
    let (tv_receipt, tv_hash) =
        receipt(&h, &p, "tv", "Harbor.S01E01.1080p.WEB-DL", &[1], 'a').await;
    let (movie_receipt, movie_hash) =
        receipt(&h, &p, "movies", "Harbor.2020.1080p.WEB-DL", &[], 'b').await;
    blocked_processing(&h, &tv_receipt).await;
    blocked_processing(&h, &movie_receipt).await;
    let before = (generation(&h, "tv").await, generation(&h, "movies").await);
    let tv = h.dir("dl-tv").join("Harbor.S01E01.1080p.WEB-DL");
    let episode = tv.join("Harbor.S01E01.1080p.WEB-DL.flv");
    write(&episode, &payload(1));
    let movie = h.dir("dl-movie").join("Harbor.2020.1080p.WEB-DL");
    let film = movie.join("Harbor.2020.1080p.WEB-DL.flv");
    write(&film, &payload(2));
    let (tv_id, movie_id, cross_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    assert_eq!(
        admit_tracked(&h, "tv", tv_id, &tv, "auto", &p, &tv_hash)
            .await
            .0,
        202
    );
    assert_eq!(
        admit_tracked(&h, "movies", movie_id, &movie, "auto", &p, &movie_hash)
            .await
            .0,
        202
    );
    // The TV receipt's hash under the movie route: known, but another domain's receipt.
    assert_eq!(
        admit_tracked(&h, "movies", cross_id, &movie, "auto", &p, &tv_hash)
            .await
            .0,
        202
    );
    h.start_worker().await;
    let cross = h.settled("movies", cross_id).await;
    assert_eq!(
        (
            cross["status"].as_str(),
            cross["error_code"].as_str(),
            cross["receipt_id"].as_str()
        ),
        (Some("failed"), Some("scan_tracked_receipt_domain"), None),
        "{cross}"
    );
    assert_eq!(cross["inventory_revision"], 0);
    for (domain, id, candidate) in [
        ("tv", tv_id, &tv_receipt),
        ("movies", movie_id, &movie_receipt),
    ] {
        let done = h.settled(domain, id).await;
        assert_eq!(
            (
                done["status"].as_str(),
                done["outcome"].as_str(),
                done["tracking"].as_str()
            ),
            (Some("succeeded"), Some("success"), Some("receipt")),
            "{done}"
        );
        assert_eq!(done["receipt_id"].as_str(), Some(candidate.as_str()));
        assert_eq!(done["predecessor_operation_id"], Value::Null);
        assert_eq!(
            done["coverage"],
            json!({"state":"complete","expected":1,"covered":1,"missing":0})
        );
        // Tracked auto never implies move when the client's move capability is unknown.
        assert_eq!(done["cleanup"]["state"], "not_needed", "{done}");
        let child = &h.children(domain, id, "?disposition=imported").await["items"][0];
        assert_eq!(child["resolved_mode"], "copy");
        // Handback: full typed coverage -> imported through the scan, hc021 marker cleared
        // only by that proven completion; preflight lifetime counters are preserved.
        let receipt = processing(&h, candidate).await;
        assert_eq!(
            (
                receipt["status"].as_str(),
                receipt["error_code"].as_str(),
                receipt["scan_command_id"].as_str()
            ),
            (Some("imported"), None, Some(id.to_string().as_str())),
            "{receipt}"
        );
        assert_eq!(receipt["reasons"], json!([]));
        assert_eq!(
            (
                receipt["preflight_attempts"].as_i64(),
                receipt["total_preflight_attempts"].as_i64(),
                receipt["next_attempt_at"].as_i64(),
                receipt["created_at"].as_i64()
            ),
            (Some(1), Some(1), Some(100), Some(100))
        );
        // A singleton retry cannot bypass the scan's settled proof.
        let (code, body) = h
            .call(
                "POST",
                "/api/v1/download-processing",
                json!({"provider_id":p.client,"provider_revision":1,"media_type":domain,"receipt_ids":[candidate]}),
            )
            .await;
        assert_eq!(
            (code, body["error"]["code"].as_str()),
            (409, Some("processing_reserved_by_scan")),
            "{body}"
        );
    }
    let after = (generation(&h, "tv").await, generation(&h, "movies").await);
    assert!(
        after.0 > before.0 && after.1 > before.1,
        "{before:?} {after:?}"
    );
    // Copy keeps both sources; each library received its own file.
    assert_eq!(std::fs::read(&episode).unwrap(), payload(1));
    assert_eq!(std::fs::read(&film).unwrap(), payload(2));
    assert_eq!(
        std::fs::read(tv_root.join("Harbor.S01E01.1080p.WEB-DL.flv")).unwrap(),
        payload(1)
    );
    assert_eq!(
        std::fs::read(movie_root.join("Harbor.2020.1080p.WEB-DL.flv")).unwrap(),
        payload(2)
    );
    // TV membership is paginated per child; a movie child has none.
    let tv_child = h.children("tv", tv_id, "?disposition=imported").await["items"][0].clone();
    let (code, members) = h
        .call(
            "GET",
            &format!(
                "/api/v1/tv/downloaded-scan-commands/{tv_id}/children/{}/members?limit=1",
                tv_child["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
    assert_eq!(code, 200, "{members}");
    assert_eq!(members["total"], 1);
    assert_eq!(
        members["items"][0],
        json!({"episode_id":1,"series_id":1,"season_number":1,"episode_number":1,"expected_old_episode_file_id":null})
    );
    // The same command under the other domain is unknown.
    let (code, _) = h
        .call(
            "GET",
            &format!(
                "/api/v1/movies/downloaded-scan-commands/{tv_id}/children/{}/members",
                tv_child["id"].as_str().unwrap()
            ),
            Value::Null,
        )
        .await;
    assert_eq!(code, 404);
    h.stop_worker().await;
}

#[tokio::test]
async fn partial_coverage_hands_back_blocked_and_preserves_the_hc021_marker() {
    let mut h = Harness::new().await;
    h.library().await;
    let p = providers(&h).await;
    // Receipts are singletons (0025 admits one episode per candidate). The folder holds no
    // acceptable file for the receipt's episode, so its expected coverage stays unproven.
    let (candidate, hash) = receipt(&h, &p, "tv", "Harbor.S01E01.1080p.WEB-DL", &[1], 'e').await;
    blocked_processing(&h, &candidate).await;
    let before = processing(&h, &candidate).await;
    let health = generation(&h, "tv").await;
    let folder = h.dir("dl-season").join("Harbor.S01E01.1080p.WEB-DL");
    write(&folder.join("Harbor.S01E02.1080p.WEB-DL.flv"), &payload(3));
    write(&folder.join("readme.nfo"), b"text");
    let id = Uuid::new_v4();
    assert_eq!(
        admit_tracked(&h, "tv", id, &folder, "copy", &p, &hash)
            .await
            .0,
        202
    );
    h.start_worker().await;
    let done = h.settled("tv", id).await;
    assert_eq!(
        (done["status"].as_str(), done["outcome"].as_str()),
        (Some("succeeded"), Some("unsuccessful")),
        "{done}"
    );
    assert_eq!(
        done["coverage"],
        json!({"state":"incomplete","expected":1,"covered":0,"missing":1})
    );
    // The other episode's file contradicts the receipt's release folder: a visible rejection.
    let children = by_path(&h.children("tv", id, "?limit=100").await);
    assert_eq!(
        children["Harbor.S01E02.1080p.WEB-DL.flv"]["reasons"],
        json!(["folder_target_mismatch"])
    );
    let after = processing(&h, &candidate).await;
    assert_eq!(
        (
            after["status"].as_str(),
            after["error_code"].as_str(),
            after["scan_command_id"].as_str()
        ),
        (
            Some("blocked"),
            Some("import_failed"),
            Some(id.to_string().as_str())
        ),
        "{after}"
    );
    // The retained path marker stays first; the ordinary reason says why it is still blocked.
    assert_eq!(
        after["reasons"],
        json!(["hc021_mapping_missing", "downloaded_scan_incomplete"])
    );
    for field in [
        "policy_revision",
        "preflight_attempts",
        "total_preflight_attempts",
        "next_attempt_at",
        "created_at",
    ] {
        assert_eq!(after[field], before[field], "{field}");
    }
    assert!(generation(&h, "tv").await > health);
    assert_eq!(
        h.count(
            "SELECT count(*) FROM downloaded_scan_coverage WHERE command_id=? AND credited_operation_id IS NULL AND episode_id=1",
            vec![text(&id.to_string())]
        )
        .await,
        1
    );
    // The partial proof keeps the receipt reserved: no singleton retry or cancel bypass.
    for (method, path, body) in [
        (
            "POST",
            "/api/v1/download-processing".to_string(),
            json!({"provider_id":p.client,"provider_revision":1,"media_type":"tv","receipt_ids":[candidate]}),
        ),
        (
            "POST",
            format!("/api/v1/download-processing/{candidate}/cancel"),
            Value::Null,
        ),
    ] {
        let (code, body) = h.call(method, &path, body).await;
        assert_eq!(
            (code, body["error"]["code"].as_str()),
            (409, Some("processing_reserved_by_scan")),
            "{path} {body}"
        );
    }
    h.stop_worker().await;
}

#[derive(Default)]
struct UpgradeRemote {
    feed: String,
    adds: Vec<(String, String)>,
    /// A completed download: its save path and the file names below it.
    done: Option<(PathBuf, Vec<String>)>,
}

async fn upgrade_remote(
    State(remote): State<Arc<Mutex<UpgradeRemote>>>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    body: Bytes,
) -> Response {
    let query: std::collections::HashMap<_, _> =
        url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes()).collect();
    let mut remote = remote.lock().unwrap();
    match uri.path() {
        "/api" | "/" if query.get("t").is_some_and(|t| t == "caps") => {
            r#"<caps><limits max="100" default="100"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,tmdbid"/></searching><categories><category id="5000"/><category id="2000"/></categories></caps>"#.into_response()
        }
        "/api" | "/" => remote.feed.clone().into_response(),
        "/api/v2/app/webapiVersion" => "2.8.4".into_response(),
        "/api/v2/app/preferences" => axum::Json(json!({"dht":true,"queueing_enabled":true,"save_path":"/remote","max_ratio_enabled":false,"max_ratio":-1,"max_seeding_time_enabled":false,"max_seeding_time":-1,"max_ratio_act":0})).into_response(),
        "/api/v2/torrents/categories" => axum::Json(json!({"tv":{"savePath":"/remote/tv"},"movies":{"savePath":"/remote/movies"}})).into_response(),
        "/api/v2/torrents/add" if method == Method::POST => {
            let form: std::collections::HashMap<_, _> = url::form_urlencoded::parse(&body).collect();
            let magnet = url::Url::parse(&form["urls"]).unwrap();
            let hash = magnet.query_pairs().find_map(|(k, v)| {
                (k == "xt").then(|| v.strip_prefix("urn:btih:").unwrap().to_owned())
            }).unwrap();
            remote.adds.push((form["category"].to_string(), hash));
            "Ok.".into_response()
        }
        "/api/v2/torrents/delete" => {
            let form: std::collections::HashMap<_, _> = url::form_urlencoded::parse(&body).collect();
            remote.adds.retain(|(_, hash)| form["hashes"] != hash.as_str());
            "Ok.".into_response()
        }
        "/api/v2/torrents/files" => {
            let (_, files) = remote.done.as_ref().unwrap();
            axum::Json(files.iter().enumerate().map(|(index, name)| json!({"index":index,"name":name,"size":20140,"progress":1.0,"priority":1})).collect::<Vec<_>>()).into_response()
        }
        "/api/v2/torrents/properties" => {
            let (path, _) = remote.done.as_ref().unwrap();
            axum::Json(json!({"save_path":path,"total_size":20140,"addition_date":1,"completion_date":2,"seeding_time":0})).into_response()
        }
        "/api/v2/torrents/info" => {
            let items = remote.adds.iter().filter(|(category, hash)| {
                query.get("category").is_none_or(|c| c == category.as_str())
                    && query.get("hashes").is_none_or(|q| q.split('|').any(|v| v == hash.as_str()))
            }).map(|(category, hash)| json!({"hash":hash,"infohash_v1":hash,"infohash_v2":"","category":category,"name":"Harbor","state":"downloading","progress":0.5,"size":100,"amount_left":50,"dlspeed":2,"upspeed":1,"eta":25,"ratio":0.2,"seeding_time":0,"priority":5,"force_start":false,"ratio_limit":-2.0,"seeding_time_limit":-2,"inactive_seeding_time_limit":-1,"seq_dl":false,"f_l_piece_prio":false,"auto_tmm":false,"tags":""})).map(|mut item| {
                if let Some((path, files)) = &remote.done {
                    item["state"] = json!("pausedUP");
                    item["progress"] = json!(1.0);
                    item["amount_left"] = json!(0);
                    item["save_path"] = json!(path);
                    item["content_path"] = json!(path.join(files[0].split('/').next().unwrap()));
                }
                item
            }).collect::<Vec<_>>();
            axum::Json(items).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

struct Upgrade {
    driver: commands::Driver,
    remote: Arc<Mutex<UpgradeRemote>>,
    _server: Server,
    p: Providers,
    h: Harness,
    endpoint: String,
}
impl Upgrade {
    async fn driver(db: &Arc<Database>, endpoint: &str) -> commands::Driver {
        let key = Arc::new(providers::CredentialKey::from_hex(&"11".repeat(32)).unwrap());
        let (_, client) = providers::router_with_refresh(db.clone(), Some(key));
        let metadata = Arc::new(MetadataClient::with_origins(endpoint, endpoint).unwrap());
        commands::start_driven_with_metadata(db.clone(), client, metadata)
            .await
            .unwrap()
    }
    async fn new() -> Self {
        let h = Harness::new().await;
        h.library().await;
        // The default scan fixture deliberately rejects WEB-DL for grabs. Allow it at
        // rank 0 with Bluray (7) as the cutoff at rank 1, in both domains.
        h.db.connect()
            .await
            .unwrap()
            .execute_batch(
                "UPDATE quality_definitions SET min_size=0;
             UPDATE quality_profile_items SET allowed=1 WHERE quality_id=3;
             UPDATE quality_profile_policies SET upgrade_allowed=1,min_format_score=0,
                 cutoff_format_score=0,min_upgrade_format_score=1,
                 language_id=CASE WHEN media_type='movies' THEN -1 END;
             UPDATE episodes SET air_date_utc='2020-01-01 00:00:00' WHERE id=1;
             UPDATE movie_metadata SET digital_release='2020-01-01 00:00:00' WHERE id=1;
             INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0);",
            )
            .await
            .unwrap();
        let remote = Arc::new(Mutex::new(UpgradeRemote::default()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/", listener.local_addr().unwrap());
        let app = axum::Router::new()
            .fallback(upgrade_remote)
            .with_state(remote.clone());
        let server = Server(tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap()
        }));
        let p = providers_at(&h, &endpoint).await;
        let driver = Self::driver(&h.db, &endpoint).await;
        Self {
            driver,
            remote,
            _server: server,
            p,
            h,
            endpoint,
        }
    }

    // Stop exactly at inventory publication for a cancellation without racing the next
    // child claim. RSS and scan commands otherwise run through their terminal step.
    async fn drive(&self, path: &str, stop_at_inventory: bool) -> Value {
        tokio::time::timeout(WAIT, async {
            loop {
                let (status, command) = self.h.call("GET", path, Value::Null).await;
                assert_eq!(status, 200, "{command}");
                if matches!(
                    command["status"].as_str(),
                    Some("succeeded" | "failed" | "cancelled")
                ) || (stop_at_inventory && command["inventory_revision"] == 1)
                {
                    return command;
                }
                if !self.driver.step().await.unwrap() {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("worker did not settle {path}"))
    }

    async fn rss_candidate(&self, domain: &str, title: &str, hash: &str) -> (Value, Value) {
        // Each item has its own GUID, including the duplicate-hash case: it must reach
        // submission identity checks, not merely disappear in feed deduplication.
        let guid = Uuid::new_v4();
        let cat = if domain == "tv" { 5000 } else { 2000 };
        self.remote.lock().unwrap().feed = format!(
            r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item><title>{title}</title><guid>{guid}</guid><pubDate>Mon, 01 Jan 2024 12:00:00 +0000</pubDate><link>magnet:?xt=urn:btih:{hash}</link><torznab:attr name="category" value="{cat}"/><torznab:attr name="size" value="1073741824"/></item></channel></rss>"#
        );
        let (status, accepted) = self.h.call("POST", "/api/v1/rss/commands", json!({
            "priority":"high", "target":{"media_type":domain,"indexer_id":self.p.indexer,
                "indexer_revision":1,"client_selection":{"kind":"explicit","provider_id":self.p.client,"provider_revision":1}}
        })).await;
        assert_eq!(status, 202, "{accepted}");
        let id = accepted["id"].as_str().unwrap();
        let done = self
            .drive(&format!("/api/v1/rss/commands/{id}"), false)
            .await;
        assert_eq!(done["status"], "succeeded", "{done}");
        let (status, page) = self
            .h
            .call(
                "GET",
                &format!("/api/v1/rss/candidates?command_id={id}"),
                Value::Null,
            )
            .await;
        assert_eq!(status, 200, "{page}");
        assert_eq!(page["total"], 1, "{done} {page}");
        let candidate = &page["items"][0];
        assert_eq!(
            candidate["source"]["client_id"], self.p.client,
            "{candidate}"
        );
        (done, candidate.clone())
    }

    async fn offer(&self, domain: &str, title: &str, hash: &str, conflict: Option<&str>) -> String {
        let (done, candidate) = self.rss_candidate(domain, title, hash).await;
        assert_eq!(
            candidate["target"],
            if domain == "tv" {
                json!({"media_type":"tv","series_id":1,"episode_ids":[1]})
            } else {
                json!({"media_type":"movies","movie_id":1})
            },
            "{candidate}"
        );
        // Remove each remote item after observation. No later rejection can be
        // explained by a pre-existing torrent on the loopback client.
        let adds = std::mem::take(&mut self.remote.lock().unwrap().adds);
        if let Some(error) = conflict {
            assert_eq!(candidate["error_code"], error, "{candidate}");
            assert_eq!(candidate["status"], "rejected", "{candidate}");
            assert_eq!(done["rejected"], 1, "{done}");
            assert!(adds.is_empty(), "{adds:?}");
        } else {
            assert_eq!(candidate["status"], "observed", "{candidate}");
            assert_eq!(done["observed"], 1, "{done}");
            assert_eq!(adds, [(domain.to_owned(), hash.to_owned())]);
        }
        candidate["id"].as_str().unwrap().to_owned()
    }

    async fn scan(&self, domain: &str, source: &Path, hash: &str, cancel: bool) -> Value {
        let id = Uuid::new_v4();
        let admitted = admit_tracked(&self.h, domain, id, source, "copy", &self.p, hash).await;
        assert_eq!(admitted.0, 202, "{}", admitted.1);
        let path = format!("/api/v1/{domain}/downloaded-scan-commands/{id}");
        let scan = self.drive(&path, cancel).await;
        if !cancel {
            return scan;
        }
        assert_eq!(scan["counts"]["ready"], 1, "{scan}");
        assert_eq!(scan["coverage"]["state"], "pending", "{scan}");
        let (status, stopped) = self
            .h
            .call("POST", &format!("{path}/cancel"), Value::Null)
            .await;
        assert_eq!(status, 200, "{stopped}");
        self.drive(&path, false).await
    }
}

#[tokio::test]
async fn scene_season_folders_preserve_receipt_and_shared_file_membership_after_reopen() {
    let mut f = Upgrade::new().await;
    let c = f.h.db.connect().await.unwrap();
    // Episodes 2 and 3 share one library season but belong to another scene season.
    c.execute_batch(
        "UPDATE library_settings SET use_scene_numbering=1 WHERE series_id=1;
         INSERT INTO episodes(id,series_id,season,number,title,runtime) VALUES(3,1,1,3,'Last',45);
         UPDATE episodes SET scene_season_number=CASE id WHEN 1 THEN 6 ELSE 7 END,
                             scene_episode_number=number+6,air_date_utc='2020-01-01 00:00:00';",
    )
    .await
    .unwrap();
    // The scene season has one member. The other scene season belongs to the same library season.
    let title = "Harbor.S06.1080p.WEB-DL";
    let hash = "a".repeat(40);
    let candidate = f.offer("tv", title, &hash, None).await;
    // A new member discovered after submission cannot enlarge the receipt.
    c.execute(
        "INSERT INTO episodes(id,series_id,season,number,title,runtime,scene_season_number,scene_episode_number)
         VALUES(4,1,1,4,'New',45,6,10)", (),
    ).await.unwrap();
    drop(c);
    let source = f.h.dir("tracked").join(title);
    let intended = "Harbor.S06E07.1080p.WEB-DL.flv";
    let late = "Harbor.S06E10.1080p.WEB-DL.flv";
    let unrelated = "Harbor.S07E08.1080p.WEB-DL.flv";
    write(&source.join(intended), &payload(1));
    write(&source.join(late), &payload(4));
    write(&source.join(unrelated), &payload(2));
    let scan = f.scan("tv", &source, &hash, false).await;
    assert_eq!(scan["receipt_id"], candidate, "{scan}");
    assert_eq!(
        scan["coverage"],
        json!({"state":"complete","expected":1,"covered":1,"missing":0}),
        "{scan}"
    );
    let id = Uuid::parse_str(scan["id"].as_str().unwrap()).unwrap();
    let children = by_path(&f.h.children("tv", id, "?limit=100").await);
    assert_eq!(
        children[late]["reasons"],
        json!(["release_target_mismatch"])
    );
    assert_eq!(
        children[unrelated]["reasons"],
        json!(["folder_target_mismatch"])
    );

    let title = "Harbor.S07.1080p.WEB-DL";
    // A separate, untracked scan can import both explicitly named members of one shared file.
    let source = f.h.dir("local").join(title);
    let shared = "Harbor.S07E08-E09.1080p.WEB-DL.flv";
    write(&source.join(shared), &payload(3));
    let id = Uuid::new_v4();
    assert_eq!(f.h.admit("tv", id, &source, "copy").await.0, 202);
    let scan = f
        .drive(&format!("/api/v1/tv/downloaded-scan-commands/{id}"), false)
        .await;
    assert_eq!(scan["counts"]["imported"], 1, "{scan}");
    assert!(f.remote.lock().unwrap().adds.is_empty());
    drop(f.driver);
    f.h._server.0.abort();
    let _ = (&mut f.h._server.0).await;
    drop(f.h.db);
    let db = Database::open_local(f.h.scratch.0.join("db"))
        .await
        .unwrap();
    let c = db.connect().await.unwrap();
    let mut rows = c.query("SELECT e.id,f.path FROM episodes e LEFT JOIN episode_files f ON e.episode_file_id=f.id ORDER BY e.id", ()).await.unwrap();
    for (id, name, tag) in [(1, intended, 1), (2, shared, 3), (3, shared, 3)] {
        let row = rows.next().await.unwrap().unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), id);
        let path = f.h.scratch.0.join("lib/tv").join(name);
        assert_eq!(row.get::<String>(1).unwrap(), path.to_str().unwrap());
        assert_eq!(std::fs::read(path).unwrap(), payload(tag));
    }
    let late = rows.next().await.unwrap().unwrap();
    assert_eq!(late.get::<i64>(0).unwrap(), 4);
    assert!(late.get::<Option<String>>(1).unwrap().is_none());
    assert!(rows.next().await.unwrap().is_none());
    for (table, count) in [
        ("episode_files", 2),
        ("movie_files", 0),
        ("rss_candidate_episodes", 1),
    ] {
        let row = c
            .query(&format!("SELECT count(*) FROM {table}"), ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), count, "{table}");
    }
}

#[tokio::test]
async fn better_release_can_pass_an_active_download_but_not_an_equal_one() {
    let f = Upgrade::new().await;
    for (domain, stem, original, upgrade, equal) in [
        ("tv", "Harbor.S01E01.1080p", "1", "3", "5"),
        ("movies", "Harbor.2020.1080p", "2", "4", "6"),
    ] {
        f.offer(
            domain,
            &format!("{stem}.WEB-DL"),
            &original.repeat(40),
            None,
        )
        .await;
        let better = format!("{stem}.Bluray");
        let upgrade = upgrade.repeat(40);
        let receipt = f.offer(domain, &better, &upgrade, None).await;
        f.offer(domain, &better, &equal.repeat(40), Some("target_conflict"))
            .await;
        let folder = f.h.dir(domain).join(&better);
        write(&folder.join(format!("{better}.flv")), &payload(1));
        let scan = f.scan(domain, &folder, &upgrade, false).await;
        assert_eq!(scan["receipt_id"], receipt, "{scan}");
        assert_eq!(scan["coverage"]["state"], "complete", "{scan}");
    }
}

#[tokio::test]
async fn complete_tracked_scans_allow_one_rss_upgrade_per_domain_but_keep_hash_claims() {
    let f = Upgrade::new().await;
    for (domain, stem, original, upgrade) in [
        ("tv", "Harbor.S01E01.1080p", "1", "3"),
        ("movies", "Harbor.2020.1080p", "2", "4"),
    ] {
        let web = format!("{stem}.WEB-DL");
        let bluray = format!("{stem}.Bluray");
        let original = original.repeat(40);
        let upgrade = upgrade.repeat(40);
        let first = f.offer(domain, &web, &original, None).await;
        blocked_processing(&f.h, &first).await;
        let folder = f.h.dir(domain).join(&web);
        write(&folder.join(format!("{web}.flv")), &payload(1));
        let scan = f.scan(domain, &folder, &original, false).await;
        assert_eq!(scan["status"], "succeeded", "{scan}");
        assert_eq!(scan["receipt_id"], first, "{scan}");
        assert_eq!(scan["predecessor_operation_id"], Value::Null);
        assert_eq!(
            scan["coverage"],
            json!({"state":"complete","expected":1,"covered":1,"missing":0})
        );
        assert_eq!(processing(&f.h, &first).await["status"], "imported");
        assert_eq!(
            f.h.count(
                "SELECT count(*) FROM rss_candidate_imports WHERE candidate_id=?",
                vec![text(&first)]
            )
            .await,
            0
        );
        assert_eq!(
            f.h.count(
                "SELECT quality_id FROM file_metadata WHERE media_type=?",
                vec![text(domain)]
            )
            .await,
            3
        );

        f.offer(domain, &bluray, &original, Some("hash_conflict"))
            .await;
        let second = f.offer(domain, &bluray, &upgrade, None).await;
        // The first owner's credit must not exempt the new, as-yet-unimported owner.
        f.offer(domain, &bluray, &"5".repeat(40), Some("target_conflict"))
            .await;
        for (id, hash) in [(&first, &original), (&second, &upgrade)] {
            assert_eq!(
                f.h.scalar(
                    "SELECT candidate_id FROM rss_hash_claims WHERE client_id=? AND hash=?",
                    vec![text(&f.p.client), text(hash)]
                )
                .await,
                Some(text(id))
            );
        }
    }
}

#[tokio::test]
async fn wrong_domain_unmatched_incomplete_and_cancelled_scans_keep_rss_targets_owned() {
    let f = Upgrade::new().await;
    let tv = "Harbor.S01E01.1080p.WEB-DL";
    let movie = "Harbor.2020.1080p.WEB-DL";
    let tv_hash = "a".repeat(40);
    let movie_hash = "b".repeat(40);
    let tv_id = f.offer("tv", tv, &tv_hash, None).await;
    let movie_id = f.offer("movies", movie, &movie_hash, None).await;
    blocked_processing(&f.h, &tv_id).await;
    blocked_processing(&f.h, &movie_id).await;
    let film = f.h.dir("films").join(movie);
    write(&film.join(format!("{movie}.flv")), &payload(2));
    let wrong = f.scan("movies", &film, &tv_hash, false).await;
    assert_eq!(
        wrong["error_code"], "scan_tracked_receipt_domain",
        "{wrong}"
    );
    assert_eq!(wrong["receipt_id"], Value::Null);
    f.offer(
        "tv",
        "Harbor.S01E01.1080p.Bluray",
        &"c".repeat(40),
        Some("target_conflict"),
    )
    .await;

    // Unknown hashes allow ordinary identification, but even a successful import
    // of a different movie is not evidence against the Harbor receipt.
    let orbit = f.h.dir("other").join("Orbit.2021.1080p.WEB-DL.flv");
    write(&orbit, &payload(3));
    let unknown = f.scan("movies", &orbit, &"9".repeat(40), false).await;
    assert_eq!(unknown["tracking"], "unknown_fallback", "{unknown}");
    assert_eq!(unknown["outcome"], "success", "{unknown}");
    assert_eq!(unknown["receipt_id"], Value::Null);
    f.offer(
        "movies",
        "Harbor.2020.1080p.Bluray",
        &"d".repeat(40),
        Some("target_conflict"),
    )
    .await;

    let folder = f.h.dir("episodes").join(tv);
    write(&folder.join("Harbor.S01E02.1080p.WEB-DL.flv"), &payload(4));
    let partial = f.scan("tv", &folder, &tv_hash, false).await;
    assert_eq!(partial["status"], "succeeded", "{partial}");
    assert_eq!(partial["receipt_id"], tv_id);
    let cancelled = f.scan("movies", &film, &movie_hash, true).await;
    assert_eq!(cancelled["status"], "cancelled", "{cancelled}");
    assert_eq!(cancelled["receipt_id"], movie_id);
    for scan in [&partial, &cancelled] {
        assert_eq!(
            scan["coverage"],
            json!({"state":"incomplete","expected":1,"covered":0,"missing":1}),
            "{scan}"
        );
        assert_eq!(
            processing(&f.h, scan["receipt_id"].as_str().unwrap()).await["status"],
            "blocked"
        );
    }
    f.offer(
        "tv",
        "Harbor.S01E01.1080p.Bluray",
        &"e".repeat(40),
        Some("target_conflict"),
    )
    .await;
    f.offer(
        "movies",
        "Harbor.2020.1080p.Bluray",
        &"f".repeat(40),
        Some("target_conflict"),
    )
    .await;
}

#[tokio::test]
async fn a_running_predecessor_is_waited_for_never_stolen_and_its_history_is_coverage() {
    let mut h = Harness::new().await;
    let (tv_root, _) = h.library().await;
    let p = providers(&h).await;
    let (candidate, hash) = receipt(&h, &p, "tv", "Harbor.S01E01.1080p.WEB-DL", &[1], 'f').await;
    let folder = h.dir("dl-pack").join("Harbor.S01E01.1080p.WEB-DL");
    let first = folder.join("Harbor.S01E01.1080p.WEB-DL.flv");
    let second = folder.join("Harbor.S01E02.1080p.WEB-DL.flv");
    write(&first, &payload(4));
    write(&second, &payload(5));
    // A linked singleton predecessor for episode 1 that is still unfinished (preview with a
    // measured error, so the singleton worker leaves it for its own explicit resume).
    let predecessor = Uuid::new_v4().to_string();
    let destination = tv_root.join("Harbor.S01E01.1080p.WEB-DL.flv");
    let c = h.db.connect().await.unwrap();
    c.execute("INSERT INTO operations(id,media_type,episode_id,source,mode,destination,status,message)VALUES(?,'episode',1,?,'copy',?,'preview','Owned download import')", libsql::params![predecessor.clone(), first.to_str().unwrap(), destination.to_str().unwrap()]).await.unwrap();
    c.execute("INSERT INTO import_journal(operation_id,plan_json,phase,error_code)VALUES(?,'{}','preview','import_failed')", [predecessor.clone()]).await.unwrap();
    c.execute("INSERT INTO download_processing(candidate_id,policy_revision,status,next_attempt_at,created_at,updated_at)VALUES(?,1,'queued',100,100,100)", [candidate.clone()]).await.unwrap();
    c.execute("UPDATE download_processing SET status='checking',preflight_attempts=1,total_preflight_attempts=1 WHERE candidate_id=?", [candidate.clone()]).await.unwrap();
    c.execute("INSERT INTO rss_candidate_imports(candidate_id,operation_id,quality_id,revision_json,provenance_json)VALUES(?,?,7,'{\"version\":1,\"real\":0,\"is_repack\":false}','{}')", libsql::params![candidate.clone(), predecessor.clone()]).await.unwrap();
    c.execute("UPDATE download_processing SET status='importing',error_code='import_failed',reasons_json='[\"import_failed\"]' WHERE candidate_id=?", [candidate.clone()]).await.unwrap();
    drop(c);
    let id = Uuid::new_v4();
    assert_eq!(
        admit_tracked(&h, "tv", id, &folder, "copy", &p, &hash)
            .await
            .0,
        202
    );
    h.start_worker().await;
    let waiting = h
        .wait("tv", id, |v| v["phase"] == "waiting_predecessor")
        .await;
    assert_eq!(
        (
            waiting["status"].as_str(),
            waiting["inventory_revision"].as_i64(),
            waiting["attempts"].as_i64()
        ),
        (Some("running"), Some(0), Some(1)),
        "{waiting}"
    );
    assert_eq!(
        waiting["predecessor_operation_id"].as_str(),
        Some(predecessor.as_str())
    );
    assert_eq!(waiting["receipt_id"].as_str(), Some(candidate.as_str()));
    // Several worker turns later: still waiting, no children, and the predecessor's own
    // authority (journal, link and processing lifetime) is untouched by the scan.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let still = h.get("tv", id).await.1;
    assert_eq!(
        (still["phase"].as_str(), still["attempts"].as_i64()),
        (Some("waiting_predecessor"), Some(1))
    );
    assert_eq!(
        h.count(
            "SELECT count(*) FROM downloaded_scan_children WHERE command_id=?",
            vec![text(&id.to_string())]
        )
        .await,
        0
    );
    assert_eq!(h.count("SELECT count(*) FROM import_journal WHERE operation_id=? AND phase='preview' AND error_code='import_failed'", vec![text(&predecessor)]).await, 1);
    let owner = processing(&h, &candidate).await;
    assert_eq!(
        (
            owner["status"].as_str(),
            owner["operation_id"].as_str(),
            owner["total_preflight_attempts"].as_i64()
        ),
        (Some("importing"), Some(predecessor.as_str()), Some(1)),
        "{owner}"
    );
    // The predecessor's owner finishes under its own authority (simulated by the same rows
    // its commit writes: file, association, history, complete journal, imported receipt).
    write(&destination, &payload(4));
    let c = h.db.connect().await.unwrap();
    c.execute(
        "INSERT INTO episode_files(id,series_id,path)VALUES(1,1,?)",
        [destination.to_str().unwrap()],
    )
    .await
    .unwrap();
    c.execute("UPDATE episodes SET episode_file_id=1 WHERE id=1", ())
        .await
        .unwrap();
    // The simulated predecessor must record the digest of the source it imported.
    let digest = ring::digest::digest(&ring::digest::SHA256, &payload(4));
    let sha256: String = digest.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    c.execute("INSERT INTO import_history(operation_id,media_type,episode_id,episode_file_id,source,destination,size,sha256)VALUES(?,'episode',1,1,?,?,?,?)", libsql::params![predecessor.clone(), first.to_str().unwrap(), destination.to_str().unwrap(), payload(4).len() as i64, sha256]).await.unwrap();
    c.execute("UPDATE import_journal SET phase='complete',error_code=NULL,stage_json='{}' WHERE operation_id=?", [predecessor.clone()]).await.unwrap();
    c.execute("UPDATE download_processing SET status='imported',error_code=NULL,reasons_json='[]' WHERE candidate_id=?", [candidate.clone()]).await.unwrap();
    // Wake the idle wait instead of sleeping for its poll interval.
    c.execute(
        "UPDATE downloaded_scan_commands SET next_attempt_at=0 WHERE id=?",
        [id.to_string()],
    )
    .await
    .unwrap();
    drop(c);
    let done = h.settled("tv", id).await;
    assert_eq!(
        (
            done["status"].as_str(),
            done["outcome"].as_str(),
            done["attempts"].as_i64()
        ),
        (Some("succeeded"), Some("unsuccessful"), Some(1)),
        "{done}"
    );
    // Episode 1 is the predecessor's historical coverage (its source is already imported, so
    // it is no new success of this scan); the episode-2 file contradicts the release folder.
    let children = by_path(&h.children("tv", id, "?limit=100").await);
    assert_eq!(
        children["Harbor.S01E01.1080p.WEB-DL.flv"]["disposition"],
        "already_imported"
    );
    assert_eq!(
        children["Harbor.S01E02.1080p.WEB-DL.flv"]["reasons"],
        json!(["folder_target_mismatch"])
    );
    assert_eq!(
        done["coverage"],
        json!({"state":"complete","expected":1,"covered":1,"missing":0})
    );
    assert_eq!(
        h.count("SELECT count(*) FROM downloaded_scan_coverage WHERE command_id=? AND episode_id=1 AND credited_operation_id=?", vec![text(&id.to_string()), text(&predecessor)]).await,
        1
    );
    // The predecessor owner kept processing; the scan never rewrote it.
    let owner = processing(&h, &candidate).await;
    assert_eq!(
        (owner["status"].as_str(), owner["reasons"].clone()),
        (Some("imported"), json!([]))
    );
    assert_eq!(h.count("SELECT count(*) FROM download_processing WHERE candidate_id=? AND scan_command_id IS NULL", vec![text(&candidate)]).await, 1);
    assert!(!tv_root.join("Harbor.S01E02.1080p.WEB-DL.flv").exists());
    assert_eq!(std::fs::read(&second).unwrap(), payload(5));
    h.stop_worker().await;
}

#[tokio::test]
async fn move_cleanup_removes_only_emptied_directories_and_copy_needs_none() {
    let mut h = Harness::new().await;
    h.library().await;
    let base = h.dir("dl-move");
    // Leftovers: a sample (rejected by its directory), an unknown file in its own directory,
    // and a directory that is emptied by the move.
    let mixed = base.join("Harbor.S01.1080p.WEB-DL");
    write(&mixed.join("Harbor.S01E01.1080p.WEB-DL.flv"), &payload(6));
    write(
        &mixed
            .join("Season 1")
            .join("Harbor.S01E02.1080p.WEB-DL.flv"),
        &payload(7),
    );
    write(
        &mixed.join("Sample").join("Harbor.S01E01.sample.flv"),
        &payload(8),
    );
    write(&mixed.join("Extras").join("notes.txt"), b"keep me");
    let mixed_id = Uuid::new_v4();
    assert_eq!(h.admit("tv", mixed_id, &mixed, "move").await.0, 202);
    // A movie folder whose only content is moved: the whole folder goes.
    let lone = h.dir("dl-move-movie").join("Harbor.2020.1080p.WEB-DL");
    write(&lone.join("Harbor.2020.1080p.WEB-DL.flv"), &payload(9));
    let lone_id = Uuid::new_v4();
    assert_eq!(h.admit("movies", lone_id, &lone, "auto").await.0, 202);
    // An explicit copy never cleans anything.
    let copied = h.dir("dl-copy").join("Orbit.2021.1080p.WEB-DL");
    write(&copied.join("Orbit.2021.1080p.WEB-DL.flv"), &payload(10));
    let copy_id = Uuid::new_v4();
    assert_eq!(h.admit("movies", copy_id, &copied, "copy").await.0, 202);
    h.start_worker().await;

    let done = h.settled("tv", mixed_id).await;
    assert_eq!(
        (done["status"].as_str(), done["outcome"].as_str()),
        (Some("succeeded"), Some("success")),
        "{done}"
    );
    assert_eq!(done["counts"]["imported"], 2, "{done}");
    assert_eq!(done["cleanup"]["state"], "retained", "{done}");
    assert_eq!(done["cleanup"]["phase"], "settled");
    assert_eq!(done["cleanup"]["reason"], "unimported_media");
    assert_eq!(done["cleanup"]["recovery_required"], false);
    // Season 1 and both private move directories were removed; nothing else was touched.
    assert!(done["cleanup"]["removed"].as_i64().unwrap() >= 3, "{done}");
    assert!(mixed.exists(), "a folder with leftovers is retained");
    assert_eq!(
        names(&mixed),
        vec!["Extras".to_string(), "Sample".to_string()]
    );
    assert_eq!(
        std::fs::read(mixed.join("Sample").join("Harbor.S01E01.sample.flv")).unwrap(),
        payload(8)
    );
    assert_eq!(
        std::fs::read(mixed.join("Extras").join("notes.txt")).unwrap(),
        b"keep me"
    );

    let lone_done = h.settled("movies", lone_id).await;
    assert_eq!(lone_done["counts"]["imported"], 1, "{lone_done}");
    assert_eq!(lone_done["cleanup"]["state"], "complete", "{lone_done}");
    assert_eq!(lone_done["cleanup"]["reason"], Value::Null);
    assert!(!lone.exists(), "an emptied scanned folder is removed");
    assert!(
        lone.parent().unwrap().exists(),
        "never above the scanned source"
    );

    let copy_done = h.settled("movies", copy_id).await;
    assert_eq!(copy_done["counts"]["imported"], 1, "{copy_done}");
    assert_eq!(copy_done["cleanup"]["state"], "not_needed");
    assert_eq!(
        names(&copied),
        vec!["Orbit.2021.1080p.WEB-DL.flv".to_string()]
    );
    h.stop_worker().await;
}

/// #309 / #392: a completed-downloads folder holds many releases. Each one is identified by its
/// own folder, releases of different owners import in one scan, and a move never removes the
/// container, its categories or an unrelated empty folder.
#[tokio::test]
async fn a_container_folder_imports_each_release_and_survives_a_move() {
    let mut h = Harness::new().await;
    let (tv_root, movie_root) = h.library().await;
    let downloads = h.dir("downloads");
    // Only the enclosing pack supplies quality. The nearest episode still fixes membership.
    let episode = "Harbor.S01E01";
    write(
        &downloads
            .join("Harbor.S01.1080p.WEB-DL")
            .join(episode)
            .join(format!("{episode}.flv")),
        &payload(41),
    );
    write(
        &downloads.join("Harbor.S01E02.1080p.WEB-DL.flv"),
        &payload(42),
    );
    let tv_id = Uuid::new_v4();
    assert_eq!(h.admit("tv", tv_id, &downloads, "copy").await.0, 202);

    let films = h.dir("films");
    let incomplete = h.dir("films/incomplete");
    let category = films.join("radarr");
    let harbor = category.join("Harbor.2020.1080p.WEB-DL");
    let orbit = films.join("Orbit.2021.1080p.WEB-DL");
    write(&harbor.join("Harbor.2020.1080p.WEB-DL.flv"), &payload(43));
    write(&orbit.join("Orbit.2021.1080p.WEB-DL.flv"), &payload(44));
    // A file that contradicts its own release folder is still refused.
    let wrong = films.join("Orbit.2021.720p.WEB-DL/Harbor.2020.720p.WEB-DL.flv");
    write(&wrong, &payload(45));
    let films_id = Uuid::new_v4();
    assert_eq!(h.admit("movies", films_id, &films, "move").await.0, 202);
    h.start_worker().await;

    let done = h.settled("tv", tv_id).await;
    assert_eq!(done["counts"]["imported"], 2, "{done}");
    assert_eq!(
        std::fs::read(tv_root.join(format!("{episode}.flv"))).unwrap(),
        payload(41)
    );
    assert_eq!(
        std::fs::read(tv_root.join("Harbor.S01E02.1080p.WEB-DL.flv")).unwrap(),
        payload(42)
    );

    let done = h.settled("movies", films_id).await;
    assert_eq!(done["error_code"], Value::Null, "{done}");
    assert_eq!(done["counts"]["imported"], 2, "{done}");
    assert_eq!(
        std::fs::read(movie_root.join("Harbor.2020.1080p.WEB-DL.flv")).unwrap(),
        payload(43)
    );
    assert_eq!(std::fs::read(&wrong).unwrap(), payload(45));
    assert_eq!(done["cleanup"]["state"], "retained", "{done}");
    assert_eq!(done["cleanup"]["reason"], "unimported_media", "{done}");
    assert!(!harbor.exists() && !orbit.exists(), "imported releases go");
    assert!(category.is_dir() && incomplete.is_dir() && films.is_dir());

    h.stop_worker().await;

    // With nothing left behind the cleanup is complete, and the container still stays.
    let mut h = Harness::new().await;
    h.library().await;
    let drop = h.dir("drop");
    write(
        &drop.join("Harbor.2020.1080p.WEB-DL/Harbor.2020.1080p.WEB-DL.flv"),
        &payload(46),
    );
    let id = Uuid::new_v4();
    assert_eq!(h.admit("movies", id, &drop, "move").await.0, 202);
    h.start_worker().await;
    let done = h.settled("movies", id).await;
    assert_eq!(done["counts"]["imported"], 1, "{done}");
    assert_eq!(done["cleanup"]["state"], "complete", "{done}");
    assert!(drop.is_dir() && names(&drop).is_empty(), "{done}");

    // Lending its title to a file without one does not turn a container into a release.
    let series = h.dir("Harbor");
    let unrelated = h.dir("Harbor/unrelated");
    let source = series.join("S01E01.1080p.WEB-DL.flv");
    write(&source, &payload(47));
    let id = Uuid::new_v4();
    assert_eq!(h.admit("tv", id, &series, "move").await.0, 202);
    let done = h.settled("tv", id).await;
    assert_eq!(done["counts"]["imported"], 1, "{done}");
    assert!(!source.exists(), "{done}");
    assert!(series.is_dir() && unrelated.is_dir(), "{done}");
    h.stop_worker().await;
}

/// #311: a source path is only "already imported" while its import still stands.
#[tokio::test]
async fn a_source_imports_again_once_its_library_file_is_gone_or_its_content_changed() {
    let mut h = Harness::new().await;
    let (tv_root, movie_root) = h.library().await;
    let name = "Harbor.2020.1080p.WEB-DL";
    let folder = h.dir("again").join(name);
    let source = folder.join(format!("{name}.flv"));
    let destination = movie_root.join(format!("{name}.flv"));
    write(&source, &payload(51));
    h.start_worker().await;
    let scan = async |h: &Harness| {
        let id = Uuid::new_v4();
        assert_eq!(h.admit("movies", id, &folder, "copy").await.0, 202);
        h.settled("movies", id).await["counts"].clone()
    };
    assert_eq!(scan(&h).await["imported"], 1);
    // Unchanged source, library file in place.
    let counts = scan(&h).await;
    assert_eq!(
        (&counts["imported"], &counts["already_imported"]),
        (&json!(0), &json!(1)),
        "{counts}"
    );
    // The library file was deleted, so the movie is missing it again.
    std::fs::remove_file(&destination).unwrap();
    h.db.connect()
        .await
        .unwrap()
        .execute_batch("DELETE FROM file_metadata WHERE movie_file_id IN(SELECT id FROM movie_files WHERE movie_id=1);DELETE FROM movie_files WHERE movie_id=1;")
        .await
        .unwrap();
    let counts = scan(&h).await;
    assert_eq!(counts["imported"], 1, "{counts}");
    assert_eq!(std::fs::read(&destination).unwrap(), payload(51));
    // Other content at the same path is judged like any other file instead of being dismissed by
    // its path. Equal quality may replace the file in place, as it does from a new path.
    // Preserve size and timestamp to exercise content verification.
    let modified = std::fs::metadata(&source).unwrap().modified().unwrap();
    let mut larger = payload(52);
    larger.extend([0; 512]);
    write(&source, &payload(54));
    std::fs::File::open(&source)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert_eq!(scan(&h).await["already_imported"], 0);
    assert_eq!(std::fs::read(&destination).unwrap(), payload(54));
    write(&source, &larger);
    let counts = scan(&h).await;
    assert_eq!(
        (&counts["imported"], &counts["already_imported"]),
        (&json!(1), &json!(0)),
        "{counts}"
    );
    assert_eq!(std::fs::read(&destination).unwrap(), larger);
    // A stale DB association alone cannot establish TV coverage.
    let tv = h.dir("tv-again").join("Harbor.S01E01.1080p.WEB-DL");
    let file = "Harbor.S01E01.1080p.WEB-DL.flv";
    write(&tv.join(file), &payload(53));
    let tv_scan = async |h: &Harness| {
        let id = Uuid::new_v4();
        assert_eq!(h.admit("tv", id, &tv, "copy").await.0, 202);
        h.settled("tv", id).await["counts"].clone()
    };
    assert_eq!(tv_scan(&h).await["imported"], 1);
    assert_eq!(tv_scan(&h).await["already_imported"], 1);
    std::fs::remove_file(tv_root.join(file)).unwrap();
    assert_eq!(tv_scan(&h).await["already_imported"], 0);
    h.stop_worker().await;
}

/// #453: a hardlink has no recorded digest, so the shared inode shows that it was imported.
#[tokio::test]
async fn a_hardlinked_source_is_already_imported_while_the_library_shares_its_inode() {
    let mut h = Harness::new().await;
    let (_, movie_root) = h.library().await;
    let name = "Harbor.2020.1080p.WEB-DL";
    let folder = h.dir("linked").join(name);
    let source = folder.join(format!("{name}.flv"));
    let destination = movie_root.join(format!("{name}.flv"));
    write(&source, &payload(61));
    let input = json!({"target":{"media_type":"movie","id":1},"source":source,"destination":destination,"mode":"hardlink"});
    let (code, preview) = h.call("POST", "/api/v1/imports", input).await;
    assert!(code < 300, "{code} {preview}");
    let run = format!(
        "/api/v1/imports/{}/execute",
        preview["id"].as_str().unwrap()
    );
    let (code, done) = h.call("POST", &run, Value::Null).await;
    assert!(code < 300, "{code} {done}");
    let status = format!("/api/v1/imports/{}", preview["id"].as_str().unwrap());
    for _ in 0..100 {
        if h.call("GET", &status, Value::Null).await.1["status"] == "complete" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    h.start_worker().await;
    let scan = async |h: &Harness| {
        let id = Uuid::new_v4();
        assert_eq!(h.admit("movies", id, &folder, "copy").await.0, 202);
        h.settled("movies", id).await["counts"].clone()
    };
    assert_eq!(scan(&h).await["already_imported"], 1);
    // The library now holds another file at that path.
    std::fs::remove_file(&destination).unwrap();
    write(&destination, &payload(61));
    assert_eq!(scan(&h).await["already_imported"], 0);
    h.stop_worker().await;
}

#[tokio::test]
async fn an_uncertain_cleanup_after_intent_stays_pending_until_a_generation_fenced_resume() {
    let mut h = Harness::new().await;
    h.library().await;
    let source = h.dir("dl-uncertain").join("Harbor.2020.1080p.WEB-DL");
    write(&source.join("Harbor.2020.1080p.WEB-DL.flv"), &payload(11));
    // Injected failure AFTER the removal: settling the checkpoint aborts, so the durable state
    // is an armed removal intent whose effect the worker cannot know.
    let c = h.db.connect().await.unwrap();
    c.execute_batch("CREATE TRIGGER injected_cleanup_settle BEFORE UPDATE OF cleanup_state ON downloaded_scan_commands WHEN NEW.cleanup_state IN ('complete','retained') BEGIN SELECT RAISE(ABORT,'injected cleanup settlement failure'); END;").await.unwrap();
    drop(c);
    enable_cdh(&h, "movies").await;
    let id = Uuid::new_v4();
    assert_eq!(h.admit("movies", id, &source, "move").await.0, 202);
    h.start_worker().await;
    let stuck = h
        .wait("movies", id, |v| v["cleanup"]["recovery_required"] == true)
        .await;
    // The uncertain removal intent is surfaced through the existing path-diagnostics check.
    let issue = recheck(&h, "movies").await;
    assert_eq!(
        issue["issue"]["reason"], "path_scan_cleanup_uncertain",
        "{issue}"
    );
    assert!(!issue.to_string().contains(source.to_str().unwrap()));
    assert_eq!(
        (
            stuck["status"].as_str(),
            stuck["phase"].as_str(),
            stuck["cleanup"]["state"].as_str(),
            stuck["cleanup"]["phase"].as_str()
        ),
        (
            Some("running"),
            Some("recovery_required"),
            Some("pending"),
            Some("remove_intent")
        ),
        "{stuck}"
    );
    assert_eq!(stuck["cleanup"]["resume_generation"], 0);
    assert!(
        !source.exists(),
        "the removal happened before the failed settlement"
    );
    // Cancellation cannot terminally settle an armed removal intent.
    let (code, cancelled) = h
        .call(
            "POST",
            &format!("/api/v1/movies/downloaded-scan-commands/{id}/cancel"),
            Value::Null,
        )
        .await;
    assert_eq!(
        (code, cancelled["status"].as_str()),
        (200, Some("running")),
        "{cancelled}"
    );
    let c = h.db.connect().await.unwrap();
    c.execute_batch("DROP TRIGGER injected_cleanup_settle;")
        .await
        .unwrap();
    drop(c);
    let route = format!("/api/v1/movies/downloaded-scan-commands/{id}/resume-cleanup");
    let (code, body) = h
        .call(
            "POST",
            &route,
            json!({"inventory_revision":1,"expected_cleanup_resume_generation":4}),
        )
        .await;
    assert_eq!(
        (code, body["error"]["code"].as_str()),
        (409, Some("downloaded_scan_cleanup_resume_generation")),
        "{body}"
    );
    let (code, body) = h
        .call(
            "POST",
            &route,
            json!({"inventory_revision":0,"expected_cleanup_resume_generation":0}),
        )
        .await;
    assert_eq!(
        (code, body["error"]["code"].as_str()),
        (409, Some("downloaded_scan_cleanup_resume_conflict")),
        "{body}"
    );
    let (code, body) = h
        .call(
            "POST",
            &route,
            json!({"inventory_revision":1,"expected_cleanup_resume_generation":0,"extra":1}),
        )
        .await;
    assert_eq!(code, 400, "{body}");
    let (code, wrong_domain) = h
        .call(
            "POST",
            &format!("/api/v1/tv/downloaded-scan-commands/{id}/resume-cleanup"),
            json!({"inventory_revision":1,"expected_cleanup_resume_generation":0}),
        )
        .await;
    assert_eq!(code, 404, "{wrong_domain}");
    // Stop the worker so the authorized generation is observable before it is consumed.
    h.stop_worker().await;
    let (code, body) = h
        .call(
            "POST",
            &route,
            json!({"inventory_revision":1,"expected_cleanup_resume_generation":0}),
        )
        .await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(
        (
            body["cleanup"]["resume_generation"].as_i64(),
            body["cleanup"]["resume_requested"].as_bool()
        ),
        (Some(1), Some(true))
    );
    // Exact replay after a lost response: same answer, no second authorization.
    let (code, replay) = h
        .call(
            "POST",
            &route,
            json!({"inventory_revision":1,"expected_cleanup_resume_generation":0}),
        )
        .await;
    assert_eq!(
        (code, replay["cleanup"]["resume_generation"].as_i64()),
        (200, Some(1)),
        "{replay}"
    );
    h.start_worker().await;
    let done = h.settled("movies", id).await;
    // Same parent, no replacement and the retained intent: the absent folder is our removal.
    assert_eq!(
        (
            done["status"].as_str(),
            done["cleanup"]["state"].as_str(),
            done["cleanup"]["resume_requested"].as_bool()
        ),
        (Some("cancelled"), Some("complete"), Some(false)),
        "{done}"
    );
    assert_eq!(done["counts"]["imported"], 1);
    // The settled cleanup is no longer evidence.
    assert!(recheck(&h, "movies").await["issue"].is_null());
    let (code, body) = h
        .call(
            "POST",
            &route,
            json!({"inventory_revision":1,"expected_cleanup_resume_generation":1}),
        )
        .await;
    assert_eq!(
        (code, body["error"]["code"].as_str()),
        (409, Some("downloaded_scan_cleanup_resume_conflict")),
        "{body}"
    );
    h.stop_worker().await;
}

#[tokio::test]
async fn an_incomplete_tracked_receipt_completes_only_through_one_explicit_successor() {
    let mut h = Harness::new().await;
    let (tv_root, movie_root) = h.library().await;
    let p = providers(&h).await;
    // Receipts are singletons (0025), so an incomplete predecessor carries no credit; the
    // successor must prove the member itself and no credit may be counted twice.
    let cases = [
        (
            "tv",
            "Harbor.S01E01.1080p.WEB-DL",
            vec![1i64],
            'e',
            "Harbor.S01E01.1080p.WEB-DL.flv",
            tv_root.clone(),
            "SELECT count(*) FROM import_history WHERE media_type='episode' AND episode_id=1",
        ),
        (
            "movies",
            "Harbor.2020.1080p.WEB-DL",
            vec![],
            'f',
            "Harbor.2020.1080p.WEB-DL.flv",
            movie_root.clone(),
            "SELECT count(*) FROM import_history WHERE media_type='movie' AND movie_id=1",
        ),
    ];
    let mut prepared = Vec::new();
    for (domain, title, episodes, tag, _, _, _) in &cases {
        let (candidate, hash) = receipt(&h, &p, domain, title, episodes, *tag).await;
        blocked_processing(&h, &candidate).await;
        let folder = h.dir(&format!("dl-successor-{domain}")).join(title);
        // Nothing acceptable for the receipt's member yet: the first scan proves nothing.
        write(&folder.join("readme.nfo"), b"text");
        if *domain == "tv" {
            write(&folder.join("Harbor.S01E02.1080p.WEB-DL.flv"), &payload(21));
        }
        let first = Uuid::new_v4();
        assert_eq!(
            admit_tracked(&h, domain, first, &folder, "copy", &p, &hash)
                .await
                .0,
            202
        );
        prepared.push((candidate, hash, folder, first));
    }
    h.start_worker().await;
    for ((domain, _, _, _, file, root, history), (candidate, hash, folder, first)) in
        cases.iter().zip(&prepared)
    {
        let done = h.settled(domain, *first).await;
        assert_eq!(
            done["coverage"],
            json!({"state":"incomplete","expected":1,"covered":0,"missing":1}),
            "{done}"
        );
        assert_eq!(done["successor_allowed"], true, "{done}");
        assert_eq!(done["successor_command_id"], Value::Null);
        let before = processing(&h, candidate).await;
        assert_eq!(before["status"], "blocked");
        assert_eq!(before["scan_reserved"], true, "{before}");
        // Invalid lineage: every request below is rejected and creates nothing.
        let other_domain = if *domain == "tv" { "movies" } else { "tv" };
        for (route_domain, path, tracked, previous, expected) in [
            (
                *domain,
                folder.join("other"),
                Some((p.client.as_str(), hash.as_str())),
                *first,
                "downloaded_scan_successor_invalid",
            ),
            (
                *domain,
                folder.clone(),
                None,
                *first,
                "downloaded_scan_successor_invalid",
            ),
            (
                *domain,
                folder.clone(),
                Some((p.client.as_str(), "9".repeat(40).as_str())),
                *first,
                "downloaded_scan_successor_invalid",
            ),
            (
                other_domain,
                folder.clone(),
                Some((p.client.as_str(), hash.as_str())),
                *first,
                "downloaded_scan_successor_invalid",
            ),
            (
                *domain,
                folder.clone(),
                Some((p.client.as_str(), hash.as_str())),
                Uuid::new_v4(),
                "downloaded_scan_successor_invalid",
            ),
        ] {
            let response =
                admit_successor(&h, route_domain, Uuid::new_v4(), &path, tracked, previous).await;
            assert_eq!(code(&response), (409, Some(expected)), "{}", response.1);
        }
        // The remaining file arrives; the successor is reviewed and admitted with a NEW id.
        write(&folder.join(file), &payload(22));
        h.stop_worker().await;
        let tracked = Some((p.client.as_str(), hash.as_str()));
        let successor = Uuid::new_v4();
        let admitted = admit_successor(&h, domain, successor, folder, tracked, *first).await;
        assert_eq!(admitted.0, 202, "{}", admitted.1);
        assert_eq!(admitted.1["supersedes_command_id"], first.to_string());
        assert_eq!(admitted.1["successor_allowed"], false);
        // Exact replay is the same command; the same id with other lineage is a conflict.
        let replay = admit_successor(&h, domain, successor, folder, tracked, *first).await;
        assert_eq!(replay.0, 200, "{}", replay.1);
        let different = admit_tracked(&h, domain, successor, folder, "copy", &p, hash).await;
        assert_eq!(code(&different), (409, Some("downloaded_scan_conflict")));
        // The lineage is reserved atomically: a competing successor is refused.
        let competing = admit_successor(&h, domain, Uuid::new_v4(), folder, tracked, *first).await;
        assert_eq!(
            code(&competing),
            (409, Some("downloaded_scan_successor_conflict")),
            "{}",
            competing.1
        );
        // A queued (unsettled) successor cannot itself be superseded.
        let unsettled =
            admit_successor(&h, domain, Uuid::new_v4(), folder, tracked, successor).await;
        assert_eq!(
            code(&unsettled),
            (409, Some("downloaded_scan_successor_not_settled")),
            "{}",
            unsettled.1
        );
        let (_, previous) = h.get(domain, *first).await;
        assert_eq!(
            (
                previous["successor_command_id"].as_str(),
                previous["successor_allowed"].as_bool()
            ),
            (Some(successor.to_string().as_str()), Some(false))
        );
        // The singleton path still cannot bypass the scan-owned proof.
        let (status, body) = h
            .call(
                "POST",
                "/api/v1/download-processing",
                json!({"provider_id":p.client,"provider_revision":1,"media_type":domain,"receipt_ids":[candidate]}),
            )
            .await;
        assert_eq!(
            (status, body["error"]["code"].as_str()),
            (409, Some("processing_reserved_by_scan"))
        );
        h.start_worker().await;
        let done = h.settled(domain, successor).await;
        assert_eq!(
            (
                done["status"].as_str(),
                done["outcome"].as_str(),
                done["tracking"].as_str(),
                done["receipt_id"].as_str()
            ),
            (
                Some("succeeded"),
                Some("success"),
                Some("receipt"),
                Some(candidate.as_str())
            ),
            "{done}"
        );
        assert_eq!(
            done["coverage"],
            json!({"state":"complete","expected":1,"covered":1,"missing":0})
        );
        let children = by_path(&h.children(domain, successor, "?limit=100").await);
        assert_eq!(children[*file]["disposition"], "imported", "{children:?}");
        assert_eq!(children["readme.nfo"]["disposition"], "rejected");
        assert_eq!(
            std::fs::read(root.join(file)).unwrap(),
            payload(22),
            "the remaining file reached the library"
        );
        // Full typed coverage hands the receipt back as imported through the successor;
        // the hc021 marker is cleared only by that proof and lifetime counters are preserved.
        let after = processing(&h, candidate).await;
        assert_eq!(
            (
                after["status"].as_str(),
                after["error_code"].as_str(),
                after["scan_command_id"].as_str(),
                after["scan_reserved"].as_bool()
            ),
            (
                Some("imported"),
                None,
                Some(successor.to_string().as_str()),
                Some(true)
            ),
            "{after}"
        );
        assert_eq!(after["reasons"], json!([]));
        for field in [
            "policy_revision",
            "preflight_attempts",
            "total_preflight_attempts",
            "next_attempt_at",
            "created_at",
        ] {
            assert_eq!(after[field], before[field], "{field}");
        }
        // The predecessor's proof is immutable and the member is credited exactly once.
        let (_, previous) = h.get(domain, *first).await;
        assert_eq!(
            previous["coverage"],
            json!({"state":"incomplete","expected":1,"covered":0,"missing":1})
        );
        assert_eq!(h.count(history, vec![]).await, 1);
        assert_eq!(
            h.count(
                "SELECT count(*) FROM downloaded_scan_coverage WHERE command_id IN (?,?) AND credited_operation_id IS NOT NULL",
                vec![text(&first.to_string()), text(&successor.to_string())]
            )
            .await,
            1
        );
        // Lineage is consumed: neither a complete successor nor its predecessor can be
        // superseded again.
        let again = admit_successor(&h, domain, Uuid::new_v4(), folder, tracked, successor).await;
        assert_eq!(
            code(&again),
            (409, Some("downloaded_scan_successor_not_incomplete")),
            "{}",
            again.1
        );
        let stale = admit_successor(&h, domain, Uuid::new_v4(), folder, tracked, *first).await;
        assert_eq!(
            code(&stale),
            (409, Some("downloaded_scan_successor_conflict")),
            "{}",
            stale.1
        );
    }
    h.stop_worker().await;
}

#[tokio::test]
async fn a_measured_prepare_refusal_is_health_evidence_until_its_folder_works() {
    let mut h = Harness::new().await;
    enable_cdh(&h, "tv").await;
    // The series root (/fictional/tv) does not exist: the selected child is refused at prepare
    // with a measured path cause and no operation.
    let folder = h.dir("dl-prepare").join("Harbor.S01E01.1080p.WEB-DL");
    write(&folder.join("Harbor.S01E01.1080p.WEB-DL.flv"), &payload(31));
    h.start_worker().await;
    assert!(recheck(&h, "tv").await["issue"].is_null());
    let health = generation(&h, "tv").await;
    let first = Uuid::new_v4();
    assert_eq!(h.admit("tv", first, &folder, "copy").await.0, 202);
    let done = h.settled("tv", first).await;
    assert_eq!(done["outcome"], "unsuccessful", "{done}");
    let child = &h.children("tv", first, "?disposition=failed").await["items"][0];
    assert_eq!(
        (child["error_code"].as_str(), child["operation_id"].as_str()),
        (Some("hc021_root_missing_prepare"), None)
    );
    assert!(
        generation(&h, "tv").await > health,
        "refusal invalidates Health"
    );
    let issue = recheck(&h, "tv").await;
    assert_eq!(
        issue["issue"]["reason"], "path_import_unavailable",
        "{issue}"
    );
    assert!(!issue.to_string().contains(folder.to_str().unwrap()));
    // It names the title and points at the folder, not at remote path mappings (#411).
    let message = issue["issue"]["message"].as_str().unwrap();
    assert!(message.contains("Affected: Harbor"), "{message}");
    assert_eq!(issue["issue"]["compatibility_type"], "RootFolderCheck");
    // Scanning a source that is gone finds nothing and repairs nothing.
    let moved = folder.with_extension("away");
    std::fs::rename(&folder, &moved).unwrap();
    let empty = Uuid::new_v4();
    assert_eq!(h.admit("tv", empty, &folder, "copy").await.0, 202);
    h.settled("tv", empty).await;
    std::fs::rename(&moved, &folder).unwrap();
    assert_eq!(
        recheck(&h, "tv").await["issue"]["reason"],
        "path_import_unavailable"
    );
    // This used to expect that a repaired root leaves the error up. Nothing is left to do about
    // the root then, and the user could not clear the error by fixing its cause.
    h.library().await;
    assert!(recheck(&h, "tv").await["issue"].is_null());
    // The import itself is still up to the user.
    let second = Uuid::new_v4();
    assert_eq!(h.admit("tv", second, &folder, "copy").await.0, 202);
    let done = h.settled("tv", second).await;
    assert_eq!(done["outcome"], "success", "{done}");
    assert!(recheck(&h, "tv").await["issue"].is_null());
    h.stop_worker().await;
}

/// #411: nobody can repair the folder of a title that left the library.
#[tokio::test]
async fn a_folder_error_ends_with_its_title() {
    let mut h = Harness::new().await;
    enable_cdh(&h, "tv").await;
    let folder = h.dir("dl-removed").join("Harbor.S01E01.1080p.WEB-DL");
    write(&folder.join("Harbor.S01E01.1080p.WEB-DL.flv"), &payload(31));
    h.start_worker().await;
    let scan = Uuid::new_v4();
    assert_eq!(h.admit("tv", scan, &folder, "copy").await.0, 202);
    h.settled("tv", scan).await;
    assert_eq!(
        recheck(&h, "tv").await["issue"]["reason"],
        "path_import_unavailable"
    );
    let removed = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .delete(format!("{}/api/v1/tv/series/1", h.base))
        .header("content-type", "application/json")
        .body(json!({"delete_files":false}).to_string())
        .send()
        .await
        .unwrap();
    let code = removed.status().as_u16();
    assert_eq!(code, 204, "{}", removed.text().await.unwrap());
    let health = recheck(&h, "tv").await;
    assert!(health["issue"].is_null(), "{health}");
    h.stop_worker().await;
}

/// A completed download of several episodes, asked to import. Returns the receipt.
async fn completed_pack(
    f: &Upgrade,
    title: &str,
    episodes: &[i64],
    tag: char,
    files: &[&str],
) -> String {
    let folder = f.h.dir(&format!("client-{tag}"));
    for (i, name) in files.iter().enumerate() {
        write(&folder.join(name), &payload(i as u8 + 1));
    }
    let (candidate, hash) = receipt(&f.h, &f.p, "tv", title, episodes, tag).await;
    {
        let mut remote = f.remote.lock().unwrap();
        remote.adds = vec![("tv".into(), hash)];
        remote.done = Some((folder, files.iter().map(|n| (*n).to_owned()).collect()));
    }
    let (status, queued) = f
        .h
        .call(
            "POST",
            "/api/v1/download-processing",
            json!({"provider_id":f.p.client,"provider_revision":1,"media_type":"tv","receipt_ids":[candidate]}),
        )
        .await;
    assert_eq!(status, 202, "{queued}");
    candidate
}
async fn until(f: &Upgrade, candidate: &str, done: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(WAIT, async {
        loop {
            let row = processing(&f.h, candidate).await;
            if done(&row) {
                return row;
            }
            if !f.driver.step().await.unwrap() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("import of {candidate} did not settle"))
}
fn finished(row: &Value) -> bool {
    matches!(row["status"].as_str(), Some("imported" | "blocked"))
}
async fn episode_paths(f: &Upgrade) -> Vec<Option<String>> {
    let c = f.h.db.connect().await.unwrap();
    let mut rows = c.query("SELECT p.path FROM episodes e LEFT JOIN episode_files p ON p.id=e.episode_file_id ORDER BY e.id", ()).await.unwrap();
    let mut paths = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        paths.push(
            row.get::<Option<String>>(0)
                .unwrap()
                .map(|p| p.rsplit('/').next().unwrap().to_owned()),
        );
    }
    paths
}
async fn third_episode(f: &Upgrade) {
    f.h.db.connect().await.unwrap().execute_batch(
        "INSERT INTO episodes(id,series_id,season,number,title,runtime) VALUES(3,1,1,3,'Last',45);
         UPDATE episodes SET air_date_utc='2020-01-01 00:00:00';",
    ).await.unwrap();
}

/// #434: every episode of a pack is imported from its own file, also across a restart.
#[tokio::test]
async fn a_completed_pack_imports_every_episode_and_survives_a_restart() {
    let mut f = Upgrade::new().await;
    third_episode(&f).await;
    let title = "Harbor.S01.1080p.WEB-DL";
    let names: Vec<String> = (1..=3)
        .map(|n| format!("Harbor.S01E0{n}.1080p.WEB-DL.flv"))
        .collect();
    let sample = format!("{title}/Sample/harbor.s01e01.sample.flv");
    let files: Vec<String> = names.iter().map(|n| format!("{title}/{n}")).collect();
    let mut all: Vec<&str> = files.iter().map(String::as_str).collect();
    all.push(&sample);
    let candidate = completed_pack(&f, title, &[1, 2, 3], 'a', &all).await;
    // A better file of another download in the same folder is not this download's to import.
    let foreign = "Harbor.S01E02.PROPER.1080p.WEB-DL.flv";
    let foreign_path = f.h.dir("client-a").join(title).join(foreign);
    write(&foreign_path, &payload(9));

    // Stop after the first file. The receipt is not imported while episodes are missing.
    let partial = tokio::time::timeout(WAIT, async {
        while f
            .h
            .count("SELECT count(*) FROM episode_files", vec![])
            .await
            == 0
        {
            f.driver.step().await.unwrap();
        }
        processing(&f.h, &candidate).await
    })
    .await
    .unwrap();
    assert_ne!(partial["status"], "imported", "{partial}");
    let (db, endpoint) = (f.h.db.clone(), f.endpoint.clone());
    drop(f.driver);
    f.driver = Upgrade::driver(&db, &endpoint).await;

    let row = until(&f, &candidate, finished).await;
    assert_eq!(row["status"], "imported", "{row}");
    assert_eq!(row["reasons"], json!([]), "{row}");
    let id = Uuid::parse_str(row["scan_command_id"].as_str().unwrap()).unwrap();
    let (_, scan) = f.h.get("tv", id).await;
    assert_eq!(
        scan["coverage"],
        json!({"state":"complete","expected":3,"covered":3,"missing":0}),
        "{scan}"
    );
    let expected: Vec<_> = names.into_iter().map(Some).collect();
    assert_eq!(episode_paths(&f).await, expected);
    let children = by_path(&f.h.children("tv", id, "?limit=100").await);
    assert_eq!(children[foreign]["reasons"], json!(["not_in_download"]));
    assert!(foreign_path.is_file());
    // One history event for each file, and the client's own files stay where they are.
    assert_eq!(
        f.h.count("SELECT count(*) FROM import_history", vec![])
            .await,
        3
    );
    let folder = f.h.dir("client-a");
    assert!(files.iter().all(|n| folder.join(n).is_file()));
    // #454: a torrent's files are linked, which the scan shows once each file has its operation.
    for file in &files {
        let name = file.rsplit('/').next().unwrap();
        assert_eq!(children[name]["resolved_mode"], "hardlink", "{children:?}");
        assert_eq!(std::fs::metadata(folder.join(file)).unwrap().nlink(), 2);
    }
}

/// The fixture has torrent providers; what matters to a transfer is only their protocol.
async fn usenet(c: &libsql::Connection) {
    c.execute_batch("DROP TRIGGER provider_implementation_immutable; UPDATE provider_implementations SET protocol='usenet' WHERE implementation IN ('qbittorrent','torznab');").await.unwrap();
}

/// The folder a Usenet client makes for the job of the receipt tagged `a`.
fn job_folder(title: &str) -> String {
    format!("{title}.hrrdarr-{}", "a".repeat(40))
}

/// #454: the client reports its folder, so a pack outside a job folder hrrdarr named is copied.
#[tokio::test]
async fn a_usenet_pack_in_an_unknown_folder_is_copied() {
    let f = Upgrade::new().await;
    third_episode(&f).await;
    let c = f.h.db.connect().await.unwrap();
    usenet(&c).await;
    let title = "Harbor.S01.1080p.WEB-DL";
    // The token of another job in the path does not make it this one's folder.
    let folder = format!("{title}.hrrdarr-{}/{title}", "b".repeat(40));
    let files = [1, 2, 3].map(|n| format!("{folder}/Harbor.S01E0{n}.1080p.WEB-DL.flv"));
    let listed: Vec<&str> = files.iter().map(String::as_str).collect();
    let candidate = completed_pack(&f, title, &[1, 2, 3], 'a', &listed).await;
    let row = until(&f, &candidate, finished).await;
    assert_eq!(row["status"], "imported", "{row}");
    let folder = f.h.dir("client-a");
    assert!(files.iter().all(|n| folder.join(n).is_file()));
}

/// #454: a Usenet pack is moved, and only its own files leave the download folder.
#[tokio::test]
async fn a_completed_usenet_pack_is_moved() {
    let f = Upgrade::new().await;
    third_episode(&f).await;
    let c = f.h.db.connect().await.unwrap();
    usenet(&c).await;
    let title = &job_folder("Harbor.S01.1080p.WEB-DL");
    let files = [1, 2, 3].map(|n| format!("{title}/Harbor.S01E0{n}.1080p.WEB-DL.flv"));
    let listed: Vec<&str> = files.iter().map(String::as_str).collect();
    let candidate = completed_pack(&f, "Harbor.S01.1080p.WEB-DL", &[1, 2, 3], 'a', &listed).await;
    let folder = f.h.dir("client-a");
    let foreign = folder
        .join(title)
        .join("Harbor.S01E02.PROPER.1080p.WEB-DL.flv");
    write(&foreign, &payload(9));
    // #372: each episode takes its own subtitle along. One that names no episode stays behind.
    c.execute(
        "UPDATE import_policies SET import_extra_files=1,revision=revision+1 WHERE media_type='tv'",
        (),
    )
    .await
    .unwrap();
    let subtitle = |n: i32| {
        folder
            .join(title)
            .join(format!("Harbor.S01E0{n}.1080p.WEB-DL.en.srt"))
    };
    for n in 1..=3 {
        write(&subtitle(n), format!("subtitle {n}").as_bytes());
    }
    let loose = folder.join(title).join("Subs/English.srt");
    std::fs::create_dir(loose.parent().unwrap()).unwrap();
    write(&loose, b"whose?");
    let row = until(&f, &candidate, finished).await;
    assert_eq!(row["status"], "imported", "{row}");
    let id = Uuid::parse_str(row["scan_command_id"].as_str().unwrap()).unwrap();
    assert_eq!(f.h.get("tv", id).await.1["mode"], "move");
    let mut rows = c
        .query("SELECT path FROM episode_files ORDER BY id", ())
        .await
        .unwrap();
    let mut imported = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        let video = std::path::PathBuf::from(row.get::<String>(0).unwrap());
        imported.extend(std::fs::read_to_string(video.with_extension("en.srt")));
    }
    imported.sort();
    assert_eq!(imported, ["subtitle 1", "subtitle 2", "subtitle 3"]);
    assert!((1..=3).all(|n| !subtitle(n).exists()));
    assert!(loose.is_file());
    assert!(files.iter().all(|n| !folder.join(n).exists()));
    assert!(foreign.is_file());
}

/// #454: a file that cannot be removed from its own folder is copied; the others are still moved.
#[tokio::test]
async fn a_usenet_pack_copies_only_the_files_it_cannot_remove() {
    use std::os::unix::fs::PermissionsExt;
    let f = Upgrade::new().await;
    third_episode(&f).await;
    let c = f.h.db.connect().await.unwrap();
    usenet(&c).await;
    let title = &job_folder("Harbor.S01.1080p.WEB-DL");
    let files = [
        format!("{title}/Harbor.S01E01.1080p.WEB-DL.flv"),
        format!("{title}/Harbor.S01E02.1080p.WEB-DL.flv"),
        format!("{title}/locked/Harbor.S01E03.1080p.WEB-DL.flv"),
    ];
    let listed: Vec<&str> = files.iter().map(String::as_str).collect();
    let candidate = completed_pack(&f, "Harbor.S01.1080p.WEB-DL", &[1, 2, 3], 'a', &listed).await;
    let folder = f.h.dir("client-a");
    let locked = folder.join(title).join("locked");
    let mode = |mode| std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode));
    mode(0o555).unwrap();
    let row = until(&f, &candidate, finished).await;
    mode(0o755).unwrap();
    assert_eq!(row["status"], "imported", "{row}");
    let kept: Vec<bool> = files.iter().map(|n| folder.join(n).exists()).collect();
    assert_eq!(kept, [false, false, true]);
}

/// #454: a scan of the remaining files repeats the automatic move, and copies where that one would.
#[tokio::test]
async fn a_continued_usenet_pack_keeps_the_copy_fallback() {
    use std::os::unix::fs::PermissionsExt;
    let f = Upgrade::new().await;
    third_episode(&f).await;
    let c = f.h.db.connect().await.unwrap();
    usenet(&c).await;
    let title = &job_folder("Harbor.S01.1080p.WEB-DL");
    let late = format!("{title}/locked/Harbor.S01E03.1080p.WEB-DL.flv");
    let files = [
        format!("{title}/Harbor.S01E01.1080p.WEB-DL.flv"),
        format!("{title}/Harbor.S01E02.1080p.WEB-DL.flv"),
        late.clone(),
    ];
    let listed: Vec<&str> = files.iter().map(String::as_str).collect();
    let candidate = completed_pack(&f, "Harbor.S01.1080p.WEB-DL", &[1, 2, 3], 'a', &listed).await;
    let late = f.h.dir("client-a").join(late);
    std::fs::remove_file(&late).unwrap();
    let row = until(&f, &candidate, finished).await;
    assert_eq!(row["status"], "blocked", "{row}");
    let first = Uuid::parse_str(row["scan_command_id"].as_str().unwrap()).unwrap();
    let (_, scan) = f.h.get("tv", first).await;
    assert_eq!(scan["mode"], "move", "{scan}");

    write(&late, &payload(3));
    let locked = late.parent().unwrap();
    let mode = |mode| std::fs::set_permissions(locked, std::fs::Permissions::from_mode(mode));
    mode(0o555).unwrap();
    let (status, next) = f
        .h
        .call(
            "POST",
            "/api/v1/tv/downloaded-scan-commands",
            json!({"id":Uuid::new_v4(),"path":scan["path"],"mode":"move","priority":"normal","supersedes_command_id":first,
                "tracked":{"provider_id":f.p.client,"remote_id":"a".repeat(40)}}),
        )
        .await;
    assert_eq!(status, 202, "{next}");
    let row = until(&f, &candidate, |row| row["status"] == "imported").await;
    mode(0o755).unwrap();
    assert_eq!(row["reasons"], json!([]), "{row}");
    assert!(late.is_file());
}

/// #434: a pack scan does not read a folder that the client's path no longer leads to.
#[tokio::test]
async fn a_changed_path_mapping_stops_an_automatic_pack_scan() {
    // No mapping at first, an edit of the one in use, and an earlier one that takes over.
    for case in ["new", "edited", "earlier"] {
        let f = Upgrade::new().await;
        third_episode(&f).await;
        let c = f.h.db.connect().await.unwrap();
        let folder = f.h.dir("client-a").to_str().unwrap().to_owned();
        let add = "INSERT INTO remote_path_mappings(media_type,host,remote_path,remote_kind,remote_key,local_path) VALUES('tv','127.0.0.1',?1,'posix',?1,?1)";
        if case == "earlier" {
            c.execute(add, ["/elsewhere"]).await.unwrap();
        }
        if case != "new" {
            c.execute(add, [folder.clone()]).await.unwrap();
        }
        let title = "Harbor.S01.1080p.WEB-DL";
        let files = [1, 2, 3].map(|n| format!("{title}/Harbor.S01E0{n}.1080p.WEB-DL.flv"));
        let listed: Vec<&str> = files.iter().map(String::as_str).collect();
        let candidate = completed_pack(&f, title, &[1, 2, 3], 'a', &listed).await;
        let count = |sql: &'static str| f.h.count(sql, vec![]);
        tokio::time::timeout(WAIT, async {
            while count("SELECT count(*) FROM downloaded_scan_commands").await == 0 {
                f.driver.step().await.unwrap();
            }
        })
        .await
        .unwrap();
        if case == "new" {
            c.execute(add, [folder]).await.unwrap();
        } else {
            let parent = Path::new(&folder).parent().unwrap().to_str().unwrap();
            let covers = if case == "edited" { &folder } else { parent };
            c.execute(
                "UPDATE remote_path_mappings SET remote_path=?1,remote_key=?1,revision=revision+1 WHERE id=(SELECT min(id) FROM remote_path_mappings)",
                [covers],
            )
            .await
            .unwrap();
        }
        let row = until(&f, &candidate, finished).await;
        assert_eq!(row["status"], "blocked", "{row}");
        assert_eq!(count("SELECT count(*) FROM import_history").await, 0);
        assert_eq!(
            count("SELECT count(*) FROM downloaded_scan_commands WHERE status='cancelled'").await,
            1
        );
    }
}

/// #434: a pack stops importing once completed-download handling is turned off, between two files
/// as well as before the first.
#[tokio::test]
async fn turning_imports_off_stops_an_automatic_pack_scan() {
    for imported in [0, 1] {
        let f = Upgrade::new().await;
        third_episode(&f).await;
        let title = "Harbor.S01.1080p.WEB-DL";
        let files = [1, 2, 3].map(|n| format!("{title}/Harbor.S01E0{n}.1080p.WEB-DL.flv"));
        let listed: Vec<&str> = files.iter().map(String::as_str).collect();
        let candidate = completed_pack(&f, title, &[1, 2, 3], 'a', &listed).await;
        let ready = if imported == 0 {
            "SELECT count(*) FROM downloaded_scan_commands"
        } else {
            "SELECT count(*) FROM import_history"
        };
        tokio::time::timeout(WAIT, async {
            while f.h.count(ready, vec![]).await == 0 {
                f.driver.step().await.unwrap();
            }
        })
        .await
        .unwrap();
        let path = "/api/v1/tv/completed-download-handling";
        let (_, setting) = f.h.call("GET", path, Value::Null).await;
        let input = json!({"enabled":false,"revision":setting["revision"]});
        let (code, saved) = f.h.call("PUT", path, input).await;
        assert_eq!(code, 200, "{saved}");
        let row = until(&f, &candidate, finished).await;
        assert_eq!(row["status"], "blocked", "{row}");
        let count = |sql: &'static str| f.h.count(sql, vec![]);
        assert_eq!(count("SELECT count(*) FROM import_history").await, imported);
        assert_eq!(
            count("SELECT count(*) FROM downloaded_scan_commands WHERE status='cancelled'").await,
            1
        );
    }
}

/// #434: scanning the remaining files keeps to the files of this download too.
#[tokio::test]
async fn a_successor_scan_does_not_import_a_file_of_another_download() {
    let f = Upgrade::new().await;
    third_episode(&f).await;
    let title = "Harbor.S01.1080p.WEB-DL";
    let files = [1, 2].map(|n| format!("{title}/Harbor.S01E0{n}.1080p.WEB-DL.flv"));
    let listed: Vec<&str> = files.iter().map(String::as_str).collect();
    let candidate = completed_pack(&f, title, &[1, 2, 3], 'a', &listed).await;
    let foreign = "Harbor.S01E03.1080p.WEB-DL.flv";
    write(&f.h.dir("client-a").join(title).join(foreign), &payload(9));

    let row = until(&f, &candidate, finished).await;
    assert_eq!(row["status"], "blocked", "{row}");
    let first = Uuid::parse_str(row["scan_command_id"].as_str().unwrap()).unwrap();
    let (_, scan) = f.h.get("tv", first).await;
    assert_eq!(scan["successor_allowed"], true, "{scan}");
    let c = f.h.db.connect().await.unwrap();
    let request = c
        .query(
            "SELECT source_path,requested_remote_id FROM downloaded_scan_commands WHERE id=?",
            [first.to_string()],
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap();
    let (path, remote): (String, String) = (request.get(0).unwrap(), request.get(1).unwrap());
    let next = Uuid::new_v4();
    let tracked = Some((f.p.client.as_str(), remote.as_str()));
    let admitted = admit_successor(&f.h, "tv", next, Path::new(&path), tracked, first).await;
    assert_eq!(admitted.0, 202, "{}", admitted.1);
    let done = tokio::time::timeout(WAIT, async {
        loop {
            let (_, scan) = f.h.get("tv", next).await;
            if !scan["completed_at"].is_null() {
                return scan;
            }
            if !f.driver.step().await.unwrap() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(done["coverage"]["missing"], 1, "{done}");
    let children = by_path(&f.h.children("tv", next, "?limit=100").await);
    assert_eq!(children[foreign]["reasons"], json!(["not_in_download"]));
    assert_eq!(episode_paths(&f).await[2], None);
}

/// #434: what cannot be imported is named, and does not stop the other episodes.
#[tokio::test]
async fn a_pack_with_a_bad_file_and_an_owned_episode_imports_the_rest_and_stays_blocked() {
    let f = Upgrade::new().await;
    third_episode(&f).await;
    let owned = f.h.dir("lib/tv").join("Harbor.S01E01.1080p.Bluray.flv");
    write(&owned, &payload(9));
    let c = f.h.db.connect().await.unwrap();
    c.execute(
        "INSERT INTO episode_files(id,series_id,path) VALUES(1,1,?)",
        [owned.to_str().unwrap()],
    )
    .await
    .unwrap();
    c.execute_batch("UPDATE episodes SET episode_file_id=1 WHERE id=1; INSERT INTO file_metadata(media_type,episode_file_id,quality_id) VALUES('tv',1,7);").await.unwrap();
    let title = "Harbor.S01.1080p.WEB-DL";
    let bad = format!("{title}/Harbor.S01E02.480p.HDTV.flv");
    let candidate = completed_pack(
        &f,
        title,
        &[1, 2, 3],
        'b',
        &[
            &format!("{title}/Harbor.S01E01.1080p.WEB-DL.flv"),
            &bad,
            &format!("{title}/Harbor.S01E03.1080p.WEB-DL.flv"),
        ],
    )
    .await;
    let row = until(&f, &candidate, finished).await;
    assert_eq!(row["status"], "blocked", "{row}");
    assert_eq!(row["error_code"], "import_failed", "{row}");
    assert!(
        row["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("downloaded_scan_incomplete")),
        "{row}"
    );
    assert_eq!(
        episode_paths(&f).await,
        [
            Some("Harbor.S01E01.1080p.Bluray.flv".into()),
            None,
            Some("Harbor.S01E03.1080p.WEB-DL.flv".into())
        ]
    );
    let id = Uuid::parse_str(row["scan_command_id"].as_str().unwrap()).unwrap();
    let (_, scan) = f.h.get("tv", id).await;
    assert_eq!(scan["coverage"]["missing"], 2, "{scan}");
    for (name, child) in by_path(&f.h.children("tv", id, "?limit=100").await) {
        assert_eq!(
            child["disposition"] == "imported",
            name.contains("S01E03"),
            "{child}"
        );
        assert!(
            child["disposition"] == "imported" || !child["reasons"].as_array().unwrap().is_empty(),
            "{child}"
        );
    }
}

impl Upgrade {
    /// Refreshes the client once and returns its row for `hash`, if it still lists the job.
    async fn refresh(&self, hash: &str) -> Option<Value> {
        let target = json!({"provider_id":self.p.client,"media_type":"tv"});
        let (code, queued) = self
            .h
            .call(
                "POST",
                "/api/v1/commands",
                json!({"name":"refresh_downloads","target":target,"provider_revision":1,"priority":"high"}),
            )
            .await;
        assert_eq!(code, 202, "{queued}");
        let path = format!("/api/v1/commands/{}", queued["id"].as_str().unwrap());
        let done = self.drive(&path, false).await;
        assert_eq!(done["status"], "succeeded", "{done}");
        let queue = self.queue().await;
        let items = queue["items"].as_array().unwrap();
        items
            .iter()
            .find(|item| item["download"]["hash"] == hash)
            .cloned()
    }
    async fn queue(&self) -> Value {
        let path = format!("/api/v1/queue?provider_id={}&media_type=tv", self.p.client);
        let (code, queue) = self.h.call("GET", &path, Value::Null).await;
        assert_eq!(code, 200, "{queue}");
        queue
    }
    /// One housekeeping pass.
    async fn sweep(&self) {
        commands::housekeeping::prune(
            &self.h.db,
            &commands::housekeeping::Policy::default(),
            1_800_000_000,
        )
        .await
        .unwrap();
    }
    /// How many downloads hold one of the three episodes.
    async fn held(&self) -> i64 {
        self.h.count("SELECT count(*) FROM rss_candidates r WHERE r.status='observed' AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=r.id)", vec![]).await
    }
}

/// #463: a pack that was not fully imported does not hold its other episodes for good.
#[tokio::test]
async fn a_blocked_pack_can_be_removed_and_is_released_when_its_client_loses_it() {
    let title = "Harbor.S01.1080p.WEB-DL";
    let low = |n: u8| format!("{title}/Harbor.S01E0{n}.480p.HDTV.flv");
    let good = format!("{title}/Harbor.S01E01.1080p.WEB-DL.flv");
    for (imported, ending) in [
        (true, "vanish"),
        (false, "vanish"),
        (true, "remove"),
        (false, "remove"),
        (true, "delete"),
        (true, "by hand"),
    ] {
        let f = Upgrade::new().await;
        third_episode(&f).await;
        let first = if imported { good.clone() } else { low(1) };
        let candidate =
            completed_pack(&f, title, &[1, 2, 3], 'e', &[&first, &low(2), &low(3)]).await;
        let row = until(&f, &candidate, finished).await;
        assert_eq!(row["status"], "blocked", "{row}");
        assert!(!row["scan_command_id"].is_null(), "{row}");
        let mut paths: [Option<String>; 3] = [
            imported.then(|| "Harbor.S01E01.1080p.WEB-DL.flv".into()),
            None,
            None,
        ];
        assert_eq!(episode_paths(&f).await, paths);
        assert_eq!(f.held().await, 1);
        let hash = "e".repeat(40);
        let c = f.h.db.connect().await.unwrap();
        match ending {
            "vanish" => {
                f.remote.lock().unwrap().adds.clear();
                for _ in 0..3 {
                    assert!(f.refresh(&hash).await.is_none());
                }
                assert_eq!(f.held().await, 1, "too early");
                c.execute(
                    "UPDATE download_absences SET missing_since=missing_since-600",
                    (),
                )
                .await
                .unwrap();
                f.refresh(&hash).await;
            }
            "remove" => {
                let item = f.refresh(&hash).await.unwrap();
                assert_eq!(
                    item["client_actions"],
                    json!(["remove_keep", "remove_delete"]),
                    "{item}"
                );
                let queue = f.queue().await;
                let (code, sent) =
                    f.h.call(
                        "POST",
                        &format!("/api/v1/queue/{candidate}/control"),
                        json!({
                            "target":queue["target"],"provider_revision":queue["provider_revision"],
                            "command_id":queue["command_id"],"action":"remove_keep","search":true
                        }),
                    )
                    .await;
                assert_eq!(code, 200, "{sent}");
                for _ in 0..32 {
                    if f.held().await == 0 {
                        break;
                    }
                    f.driver.step().await.unwrap();
                }
                assert!(f.remote.lock().unwrap().adds.is_empty());
                // One search for each episode that is still missing.
                let searches =
                    f.h.count("SELECT count(*) FROM download_failure_searches", vec![])
                        .await;
                assert_eq!(searches, if imported { 2 } else { 3 });
            }
            "by hand" => {
                for (episode, n) in [(2, 7_u8), (3, 8)] {
                    let name = format!("Harbor.S01E0{episode}.1080p.WEB-DL.flv");
                    let source = f.h.dir("by-hand").join(title).join(&name);
                    write(&source, &payload(n));
                    let (code, preview) =
                        f.h.call(
                            "POST",
                            "/api/v1/imports",
                            json!({
                                "target":{"media_type":"episode","id":episode},"source":source,
                                "destination":f.h.dir("lib/tv").join(&name),"mode":"copy"
                            }),
                        )
                        .await;
                    assert_eq!(code, 202, "{preview}");
                    let id = preview["id"].as_str().unwrap();
                    let (code, started) =
                        f.h.call("POST", &format!("/api/v1/imports/{id}/execute"), json!({}))
                            .await;
                    assert_eq!(code, 200, "{started}");
                    for _ in 0..100 {
                        if f.h
                            .count(
                                "SELECT count(*) FROM import_history WHERE operation_id=?",
                                vec![id.into()],
                            )
                            .await
                            == 1
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    paths[episode - 1] = Some(name);
                }
                let item = f.refresh(&hash).await.unwrap();
                assert_eq!(item["processing"], "imported", "{item}");
            }
            // The client went away while the import still owned the download, so its removal could not
            // release it. Housekeeping does.
            _ => {
                c.execute("DELETE FROM providers WHERE id=?", [f.p.client.clone()])
                    .await
                    .unwrap();
                f.sweep().await;
            }
        }
        assert_eq!(f.held().await, 0, "{imported} {ending}");
        // What was imported stays, and a new grab can take the other episodes.
        assert_eq!(episode_paths(&f).await, paths);
        let vanished =
            f.h.count("SELECT vanished FROM download_failures", vec![])
                .await;
        assert_eq!(vanished, i64::from(matches!(ending, "vanish" | "delete")));
        assert_eq!(processing(&f.h, &candidate).await["status"], "blocked");
    }
}

/// #380: a failed pack holds nothing, so the scan of the next one is not refused, also when nobody
/// asked for a replacement.
#[tokio::test]
async fn a_pack_imports_after_an_earlier_one_failed_without_a_replacement() {
    let f = Upgrade::new().await;
    third_episode(&f).await;
    let old = "Harbor.S01.1080p.WEB-DL.OLD";
    let (failed, _) = receipt(&f.h, &f.p, "tv", old, &[1, 2, 3], 'a').await;
    let c = f.h.db.connect().await.unwrap();
    // The sync that grabbed it is over. Only one can be active for an indexer and client.
    c.execute(
        "UPDATE rss_commands SET status='cancelled',completed_at=100",
        (),
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO download_failures(candidate_id,failed_at,manual,blocklisted,replacement) VALUES(?,100,1,0,'disabled')",
        [failed],
    )
    .await
    .unwrap();
    let title = "Harbor.S01.1080p.WEB-DL";
    let files = [1, 2, 3].map(|n| format!("{title}/Harbor.S01E0{n}.1080p.WEB-DL.flv"));
    let names = files.each_ref().map(String::as_str);
    let candidate = completed_pack(&f, title, &[1, 2, 3], 'f', &names).await;
    let row = until(&f, &candidate, finished).await;
    assert_eq!(row["status"], "imported", "{row}");
}

/// #434: one file with two episodes is imported once, for both, even without a folder.
#[tokio::test]
async fn a_double_episode_is_one_file_for_both_episodes_and_loose_files_are_not_scanned() {
    let f = Upgrade::new().await;
    third_episode(&f).await;
    // Loose files share the client's folder, where another download also lies.
    let loose = completed_pack(
        &f,
        "Harbor.S01.1080p.WEB-DL",
        &[1, 2, 3],
        'c',
        &[
            "Harbor.S01E01.1080p.WEB-DL.flv",
            "Harbor.S01E02.1080p.WEB-DL.flv",
        ],
    )
    .await;
    let row = until(&f, &loose, finished).await;
    assert_eq!(row["error_code"], "unsupported_download", "{row}");
    assert!(
        row["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("download_without_folder")),
        "{row}"
    );
    assert_eq!(episode_paths(&f).await, [None, None, None]);
    drop(f);

    let f = Upgrade::new().await;
    let name = "Harbor.S01E01E02.1080p.WEB-DL.flv";
    let candidate =
        completed_pack(&f, "Harbor.S01E01E02.1080p.WEB-DL", &[1, 2], 'd', &[name]).await;
    let row = until(&f, &candidate, finished).await;
    assert_eq!(row["status"], "imported", "{row}");
    assert_eq!(
        episode_paths(&f).await,
        [Some(name.to_owned()), Some(name.to_owned())]
    );
    assert_eq!(
        f.h.count("SELECT count(*) FROM episode_files", vec![])
            .await,
        1
    );
}

#[tokio::test]
#[ignore = "requires ffmpeg and ffprobe"]
async fn scan_commits_retained_media_and_maps_audio_languages() {
    let mut h = Harness::new().await;
    h.library().await;
    // The names mention what the scan measured (#361).
    h.db.connect().await.unwrap().execute_batch("UPDATE naming_settings SET rename_enabled=1,revision=revision+1,
        standard_episode_format=CASE domain WHEN 'tv' THEN 'S{season:00}E{episode:00}{[MediaInfo VideoCodec]}{MediaInfo AudioLanguagesAll}' END,
        standard_movie_format=CASE domain WHEN 'movies' THEN '{Movie Title}{[MediaInfo VideoCodec]}{MediaInfo AudioLanguagesAll}' END;").await.unwrap();
    h.start_worker().await;
    for (domain, name) in [
        ("tv", "Harbor.S01E01.1080p.WEB-DL"),
        ("movies", "Harbor.2020.1080p.WEB-DL"),
    ] {
        let folder = h.dir("probe").join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join(format!("{name}.mkv"));
        assert!(
            std::process::Command::new("ffmpeg")
                .args([
                    "-loglevel",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=size=1920x1080:rate=1/60",
                    "-f",
                    "lavfi",
                    "-i",
                    "anullsrc=r=8000:cl=mono",
                    // Untagged commentary must not hide the known English track.
                    "-map",
                    "0:v",
                    "-map",
                    "1:a",
                    "-map",
                    "1:a",
                    "-t",
                    "620", // Longer than the ten-minute sample cutoff.
                    "-threads",
                    "1",
                    "-c:v",
                    "libx264",
                    "-c:a",
                    "aac",
                    "-metadata:s:a:0",
                    "language=eng"
                ])
                .arg(file)
                .status()
                .unwrap()
                .success()
        );
        let id = Uuid::new_v4();
        assert_eq!(h.admit(domain, id, &folder, "copy").await.0, 202);
        let result = h.settled(domain, id).await;
        assert_eq!(
            result["counts"]["imported"],
            1,
            "{}",
            h.children(domain, id, "?limit=10").await
        );
        assert_eq!(h.count("SELECT count(*) FROM file_metadata f JOIN downloaded_scan_media_observations o ON o.command_id=? AND o.media_info_json=f.media_info_json WHERE f.media_type=? AND f.languages_json='[1]' AND json_extract(f.media_info_json,'$.resolution')='1920x1080'", vec![text(&id.to_string()),text(domain)]).await,1);
        let files = if domain == "tv" {
            "episode_files"
        } else {
            "movie_files"
        };
        assert_eq!(
            h.count(
                &format!("SELECT count(*) FROM {files} WHERE path LIKE '%[h264][EN].mkv'"),
                vec![]
            )
            .await,
            1,
            "{domain}"
        );
    }
    h.stop_worker().await;
}

#[tokio::test]
async fn native_usenet_scan_ids_resolve_to_the_client_receipt_identity() {
    let h = Harness::new().await;
    let c = h.db.connect().await.unwrap();
    let route = "/api/v1/downloaded-scan-tracking";
    for (implementation, native, expected, invalid) in [
        (
            "sabnzbd",
            "SABnzbd_nzo_hhh1",
            providers::sabnzbd::remote_id("SABnzbd_nzo_hhh1"),
            "bad id",
        ),
        (
            "nzbget",
            "123",
            providers::nzbget::remote_id(123),
            "2147483648",
        ),
    ] {
        let id = Uuid::new_v4().to_string();
        c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,?,?,1,1,1,1,'http://127.0.0.1:1/')",libsql::params![id.clone(),implementation,implementation]).await.unwrap();
        let tracked = |remote: &str| json!({"provider_id":id,"remote_id":remote});
        assert_eq!(
            h.call("POST", route, tracked(native)).await,
            (200, tracked(&expected))
        );
        assert_eq!(h.call("POST", route, tracked(invalid)).await.0, 400);
    }
}

/// #380: a scan that is refused for another download says which one, until its receipt is gone.
#[tokio::test]
async fn a_scan_refused_for_another_download_names_its_receipt() {
    let mut h = Harness::new().await;
    h.library().await;
    let p = providers(&h).await;
    h.start_worker().await;
    // The numeric IDs of the episode and the movie are the same.
    for (domain, media, title, file, episodes, tag) in [
        (
            "tv",
            "tv",
            "Harbor.S01E01.720p.HDTV",
            "Harbor.S01E01.1080p.WEB-DL.flv",
            &[1][..],
            'a',
        ),
        (
            "movies",
            "movies",
            "Harbor.2020.720p.HDTV",
            "Harbor.2020.1080p.WEB-DL.flv",
            &[][..],
            'b',
        ),
    ] {
        let (holder, _) = receipt(&h, &p, media, title, episodes, tag).await;
        let source = h.dir(&format!("loose-{media}"));
        write(&source.join(file), &payload(1));
        let id = Uuid::new_v4();
        let (code, admitted) = h.admit(domain, id, &source, "copy").await;
        assert_eq!(code, 202, "{admitted}");
        assert_eq!(admitted["held_by"], Value::Null);
        let done = h.settled(domain, id).await;
        assert_eq!(done["status"], "failed", "{done}");
        assert_eq!(done["error_code"], "scan_target_held_by_download", "{done}");
        assert_eq!(done["attempts"], 1, "waiting cannot help: {done}");
        assert_eq!(done["held_by"], json!({"receipt_id":holder,"title":title}));
        assert_eq!(done["counts"]["entries"], 0, "{done}");
    }
}
