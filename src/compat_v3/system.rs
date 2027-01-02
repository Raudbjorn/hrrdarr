//! Read projections use the scoped native catalogs. No filesystem paths from
//! the host, database, or another application are part of system status.
use super::*;
use crate::root_folders::{self, RootFolder};
use axum::extract::{Path, State};
use std::collections::BTreeMap;

pub(super) async fn discovery() -> Json<Value> {
    // Advertise only implemented wire versions. The pinned Sonarr ships a
    // separate V5 interface, which this server intentionally does not serve.
    Json(json!({"current":"v3","deprecated":[]}))
}
async fn database_status(db: &Database) -> Result<(String, i32)> {
    let c = db.connect().await?;
    let row = c
        .query(
            "SELECT sqlite_version(),max(version) FROM schema_migrations",
            (),
        )
        .await?
        .next()
        .await?
        .ok_or(Failure::new(StatusCode::SERVICE_UNAVAILABLE))?;
    Ok((row.get(0)?, wire_id(row.get(1)?)?))
}
pub(super) async fn ping(State(app): State<Application>) -> (StatusCode, Json<Value>) {
    liveness(&app.db).await
}
async fn liveness(db: &Database) -> (StatusCode, Json<Value>) {
    match database_status(db).await {
        Ok(_) => (StatusCode::OK, Json(json!({"status":"OK"}))),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status":"Error"})),
        ),
    }
}
/// The application version whose V3 contract is offered. Clients refuse or downgrade to an older
/// API below their minimum, so hrrdarr's own version is `packageVersion` instead.
pub(crate) fn reported_version(domain: MediaDomain) -> &'static str {
    match domain {
        MediaDomain::Tv => "4.0.16.0",
        MediaDomain::Movies => "6.0.4.0",
    }
}
/// `/ping` outside both applications.
pub(crate) async fn instance_ping(State(db): State<Arc<Database>>) -> (StatusCode, Json<Value>) {
    liveness(&db).await
}
pub(super) async fn status(
    State(app): State<Application>,
    operator: Option<axum::Extension<crate::import_lists::cleanup::AuthenticatedOperator>>,
) -> Result {
    let (sqlite, version) = database_status(&app.db).await?;
    let built = std::env::var("HRRDARR_BUILD_TIMESTAMP")
        .unwrap_or_else(|_| env!("HRRDARR_BUILD_EPOCH").to_owned());
    let branch = std::env::var("HRRDARR_RELEASE_BRANCH")
        .ok()
        .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
        .unwrap_or_else(|| "local".to_owned());
    let os = std::fs::read_to_string("/proc/sys/kernel/osrelease")
        .unwrap_or_else(|_| std::env::consts::OS.to_owned());
    let mut response = json!({
        "appName":if app.is_tv(){"Sonarr"}else{"Radarr"},
        "instanceName":"hrrdarr",
        "version":reported_version(app.domain),
        "packageVersion":env!("CARGO_PKG_VERSION"),
        "isDebug":cfg!(debug_assertions),
        "isProduction":!cfg!(debug_assertions),
        "isAdmin":rustix::process::geteuid().as_raw()==0,
        "osName":std::env::consts::OS,
        "osVersion":os.trim(),
        "runtimeVersion":env!("HRRDARR_RUST_VERSION"),
        "isDocker":std::path::Path::new("/.dockerenv").exists() || std::path::Path::new("/run/.containerenv").exists(),
        "mode":"console",
        "branch":branch,
        "buildTime":instant(built.parse().map_err(|_| unavailable())?)?,
        "isNetCore":false,
        "isLinux":cfg!(target_os="linux"),
        "isOsx":cfg!(target_os="macos"),
        "isWindows":cfg!(target_os="windows"),
        "authentication":"external",
        "databaseType":"sqLite",
        "databaseVersion":sqlite,
        "migrationVersion":version,
        "urlBase":app.prefix(),
        "runtimeName":"Rust",
        "packageUpdateMechanism":"external",
        "startTime":app.started.to_rfc3339(),
    });
    if operator.is_some() {
        response["appData"] = json!(app.db.local_path().and_then(std::path::Path::parent));
        response["startupPath"] = json!(
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(std::path::Path::to_owned))
        );
    }
    if let Some(host) = app.db.v3_host.get() {
        response["authentication"] = host["authenticationMethod"].clone();
        response["instanceName"] = host["instanceName"].as_str().unwrap_or("hrrdarr").into();
        if let Some(channel) = host["branch"].as_str().filter(|s| !s.is_empty()) {
            response["branch"] = json!(channel);
        }
    }
    if app.is_tv() {
        response["sqliteVersion"] = Value::String(sqlite);
    }
    Ok(Json(response))
}

pub(super) async fn initialize(State(app): State<Application>) -> Json<Value> {
    Json(
        json!({"urlBase":app.prefix(),"appName":if app.is_tv(){"Sonarr"}else{"Radarr"},"version":reported_version(app.domain),"apiVersion":"v3"}),
    )
}

// Derive the discovery document from the same method inventory as system/routes.
pub(super) async fn openapi(State(app): State<Application>) -> Json<Value> {
    let mut paths = json!({});
    for &(method, path) in app.paths.iter() {
        let Some(path) = path.strip_prefix("/api/v3") else {
            continue;
        };
        let parameters = path
            .split('/')
            .filter_map(|s| s.strip_prefix('{')?.strip_suffix('}'))
            .map(|name| json!({"name":name,"in":"path","required":true,"schema":{"type":"string"}}))
            .collect::<Vec<_>>();
        paths[if path.is_empty() { "/" } else { path }][method.to_ascii_lowercase()] = json!({"parameters":parameters,"responses":{"default":{"description":"Application response"}}});
    }
    Json(
        json!({"openapi":"3.0.3","info":{"title":if app.is_tv(){"Sonarr"}else{"Radarr"},"version":reported_version(app.domain)},
        "servers":[{"url":format!("{}/api/v3",app.prefix())}],"paths":paths,
        "components":{"securitySchemes":{"apiKey":{"type":"apiKey","in":"header","name":"X-Api-Key"}}},"security":[{"apiKey":[]}]}),
    )
}

pub(super) async fn routes(
    State(app): State<Application>,
    headers: axum::http::HeaderMap,
) -> Response {
    if headers
        .get("accept")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.split(',').any(|v| v.trim() == "application/json"))
    {
        return Json(app.paths.iter().map(|(method,path)|json!({"method":method,"path":format!("{}{path}",app.prefix())})).collect::<Vec<_>>()).into_response();
    }
    let mut graph = String::from("digraph routes {\n");
    for (method, path) in app.paths.iter() {
        graph.push_str(&format!(
            "  \"{}\" -> \"{method} {}{}\";\n",
            app.prefix(),
            app.prefix(),
            path
        ));
    }
    graph.push_str("}\n");
    graph.into_response()
}
pub(super) async fn duplicates(
    State(app): State<Application>,
) -> Json<BTreeMap<String, Vec<String>>> {
    let mut groups = BTreeMap::new();
    for (method, path) in app.paths.iter() {
        let key = format!("{method} {}{}", app.prefix(), path);
        groups.entry(key.clone()).or_insert_with(Vec::new).push(key);
    }
    groups.retain(|_, entries| entries.len() > 1);
    Json(groups)
}

pub(super) async fn health(State(app): State<Application>) -> Result {
    // Project just the last recorded non-OK observations. No command bodies,
    // provider settings or other-domain issues are returned.
    let c = app.db.connect().await?;
    let mut rows = c
        .query(
            "SELECT rowid,compatibility_type,severity,message,wiki_url FROM health_checks
         WHERE scope IN ('system',?1) AND severity>0
           AND NOT (?1='tv' AND check_key IN ('release_branch','sqlite_version'))
           AND NOT (?1='movies' AND check_key='password_reset_token')
         ORDER BY scope,check_key LIMIT 128",
            [app.media()],
        )
        .await?;
    let mut issues = Vec::new();
    while let Some(row) = rows.next().await? {
        let severity = match row.get::<i64>(2)? {
            1 => "notice",
            2 => "warning",
            3 => "error",
            _ => return Err(Failure::new(StatusCode::SERVICE_UNAVAILABLE)),
        };
        issues.push(
            json!({"id":wire_id(row.get(0)?)?,"source":row.get::<String>(1)?,"type":severity,
            "message":row.get::<String>(3)?,"wikiUrl":row.get::<String>(4)?}),
        );
    }
    Ok(Json(Value::Array(issues)))
}
pub(super) async fn disks(State(app): State<Application>) -> Result {
    let entries = root_folders::domain_disks(app.db, app.domain)
        .await
        .map_err(Failure::native)?;
    Ok(Json(Value::Array(entries.into_iter().enumerate().map(|(i,disk)|json!({
        "id":i+1,"path":disk.path,"label":std::path::Path::new(&disk.path).file_name().and_then(|s|s.to_str()).unwrap_or(&disk.path),"freeSpace":disk.free,"totalSpace":disk.total,
    })).collect())))
}
pub(super) fn root_item(root: RootFolder) -> Result<Value> {
    // V3 has no unknown state. Keep the declaration and leave unobserved data null.
    let accessible = root.accessible.unwrap_or(false);
    let unmapped = root.unmapped_folders.map(|folders| {
        folders
            .into_iter()
            .map(|folder| {
                json!({
                    "name":folder.name,"path":folder.path,"relativePath":folder.relative_path,
                })
            })
            .collect::<Vec<_>>()
    });
    let mut item = json!({"id":wire_id(root.id)?,"path":root.path,"accessible":accessible,
        "freeSpace":root.free_space,"unmappedFolders":unmapped});
    if root.media_type == MediaDomain::Tv {
        item["totalSpace"] = json!(root.total_space);
    }
    Ok(item)
}
pub(super) async fn roots(State(app): State<Application>) -> Result {
    let rows = root_folders::observed_roots(app.db, app.domain, None)
        .await
        .map_err(Failure::native)?;
    Ok(Json(Value::Array(
        rows.into_iter()
            .map(root_item)
            .collect::<Result<Vec<_>>>()?,
    )))
}
pub(super) async fn root(State(app): State<Application>, Path(raw): Path<String>) -> Result {
    let id = parse_id(&raw)?;
    let mut rows = root_folders::observed_roots(app.db, app.domain, Some(id))
        .await
        .map_err(Failure::native)?;
    Ok(Json(root_item(rows.pop().ok_or_else(missing)?)?))
}

use axum::extract::RawQuery;

// The wire arrays are unpaged. Fail explicitly if the native inventory
// exceeds the existing per-response identity allocation bound.
const MAX_SYSTEM_ROWS: usize = 1000;
fn unavailable() -> Failure {
    Failure::new(StatusCode::SERVICE_UNAVAILABLE)
}
fn instant(seconds: i64) -> Result<String> {
    chrono::DateTime::from_timestamp(seconds, 0)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .ok_or_else(unavailable)
}

async fn inventory(app: &Application) -> Result<Vec<crate::backup::BackupFile>> {
    crate::backup::list_all(&app.db, MAX_SYSTEM_ROWS)
        .await
        .map_err(|_| unavailable())
}

fn archive_key(f: &crate::backup::BackupFile) -> Result<String> {
    ids::digest(&("system/backup", &f.id))
}

pub(super) async fn backups(State(app): State<Application>, query: RawQuery) -> Result {
    config::no_arguments(query)?;
    let files = inventory(&app).await?;
    // Backups cover the whole database. Never expose the host path, native
    // handle, manifest or a link to the separate administrative download.
    let keys = files.iter().map(archive_key).collect::<Result<Vec<_>>>()?;
    let mapped = ids::resolve(&app, ids::Resource::Command, &keys).await?;
    let mut items = vec![];
    for (f, id) in files.into_iter().zip(mapped) {
        let kind = f.backup_type.dir();
        let path = format!("/backup/{kind}/{}", f.name);
        items.push(json!({"id":id,"name":f.name,"path":path,"type":kind,"size":f.size_bytes,"time":instant(f.created_at)?}));
    }
    Ok(Json(Value::Array(items)))
}

use crate::{backup, host::auth::ConfirmedBackupOperation};
use axum::{
    Extension,
    extract::{FromRequest, Multipart},
    http::{HeaderMap, header::IF_MATCH},
};

// Bound the entire form, including parser buffering of metadata. Raw ZIP
// uploads retain the native streaming limit.
pub(super) const FORM_LIMIT: usize = 64 * 1024 * 1024;
pub(super) type Confirmation = Option<Extension<ConfirmedBackupOperation>>;

async fn archive(app: &Application, raw: &str, headers: &HeaderMap) -> Result<Path<String>> {
    let wanted = parse_id(raw)?;
    if wanted <= 0 || wanted.to_string() != raw {
        return Err(missing());
    }
    // A restore rewinds the ID registry independently of the backup folder.
    // Never issue IDs on writes, and verify the selected archive even after a relist.
    let key = app.db.connect().await?.query(
        "SELECT identity_hash FROM v3_wire_ids WHERE media_type=? AND resource='command' AND id=?",
        libsql::params![app.media(), wanted],
    ).await?.next().await?.ok_or_else(missing)?.get::<String>(0)?;
    for file in inventory(app).await? {
        if archive_key(&file)? != key {
            continue;
        }
        let mut tags = headers.get_all(IF_MATCH).iter();
        if let Some(tag) = tags.next() {
            let expected = format!(r#""{}/{}""#, file.backup_type.dir(), file.name);
            if tags.next().is_some() || tag.as_bytes() != expected.as_bytes() {
                return Err(Failure::new(StatusCode::PRECONDITION_FAILED));
            }
        }
        return Ok(Path(file.id));
    }
    Err(missing())
}

pub(super) fn backup_state(
    app: &Application,
    operator: Confirmation,
    query: RawQuery,
) -> Result<State<backup::ApiState>> {
    if operator.is_none() {
        return Err(Failure::new(StatusCode::FORBIDDEN));
    }
    config::no_arguments(query)?;
    Ok(State(backup::ApiState {
        db: app.db.clone(),
        limits: backup::ApiLimits::default(),
        recovery_key: None,
    }))
}

pub(super) async fn download_archive(
    State(app): State<Application>,
    operator: Confirmation,
    Path((kind, name)): Path<(String, String)>,
    query: RawQuery,
) -> Result<Response> {
    let state = backup_state(&app, operator, query)?;
    if !matches!(kind.as_str(), "scheduled" | "manual" | "update") {
        return Err(missing());
    }
    for file in inventory(&app).await? {
        if file.backup_type.dir() == kind && file.name == name {
            return backup::download(state, Path(file.id))
                .await
                .map_err(Failure::native);
        }
    }
    Err(missing())
}

pub(super) async fn delete_archive(
    State(app): State<Application>,
    operator: Confirmation,
    Path(raw): Path<String>,
    query: RawQuery,
    headers: HeaderMap,
) -> Result {
    let state = backup_state(&app, operator, query)?;
    backup::delete_one(state, archive(&app, &raw, &headers).await?)
        .await
        .map_err(Failure::native)?;
    Ok(Json(json!({})))
}

pub(super) async fn restore_archive(
    State(app): State<Application>,
    operator: Confirmation,
    Path(raw): Path<String>,
    query: RawQuery,
    headers: HeaderMap,
) -> Result {
    let state = backup_state(&app, operator, query)?;
    let (_, Json(staged)) = backup::restore_backup(state, archive(&app, &raw, &headers).await?)
        .await
        .map_err(Failure::native)?;
    Ok(Json(json!({"restartRequired":staged.restart_required})))
}

pub(super) async fn restore_upload(
    State(app): State<Application>,
    operator: Confirmation,
    query: RawQuery,
    request: Request,
) -> Result {
    use axum::http::header::{CONTENT_LENGTH, CONTENT_TYPE};
    let state = backup_state(&app, operator, query)?;
    let headers = request.headers();
    let mut types = headers.get_all(CONTENT_TYPE).iter();
    let media = types
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .unwrap_or("")
        .trim();
    if types.next().is_some() {
        return Err(Failure::new(StatusCode::BAD_REQUEST));
    }
    let staged = if media.eq_ignore_ascii_case("multipart/form-data") {
        if headers
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .is_some_and(|n| n > FORM_LIMIT as u64)
        {
            return Err(Failure::new(StatusCode::PAYLOAD_TOO_LARGE));
        }
        let form = Multipart::from_request(request, &())
            .await
            .map_err(|_| Failure::new(StatusCode::BAD_REQUEST))?;
        backup::restore_form(state, form)
            .await
            .map_err(Failure::native)?
    } else {
        let (parts, body) = request.into_parts();
        let (_, Json(staged)) = backup::restore_upload(state, parts.headers, body)
            .await
            .map_err(Failure::native)?;
        staged
    };
    Ok(Json(json!({"restartRequired":staged.restart_required})))
}

/// Reports each import list's cadence as the scheduler applies it: the stored interval raised
/// to the provider minimum for the list's settings, from its recurring clock (which a targeted
/// manual sync does not move). A row without a known next slot keeps none.
async fn import_list_cadence(
    c: &libsql::Connection,
    items: &mut [Value],
    lists: &[Option<String>],
) -> Result<()> {
    for (item, id) in items.iter_mut().zip(lists) {
        let Some(id) = id else { continue };
        let mut rows = c
            .query(
                "SELECT implementation,settings_json,interval_minutes,coalesce(scheduled_sync_at,last_sync_at),media_type FROM import_lists WHERE id=?",
                [id.as_str()],
            )
            .await?;
        let Some(r) = rows.next().await? else {
            continue;
        };
        let Ok(media) = crate::api::MediaDomain::parse(&r.get::<String>(4)?) else {
            continue;
        };
        let seconds = crate::import_lists::sync::due_after(
            &r.get::<String>(0)?,
            media,
            &r.get::<String>(1)?,
            r.get::<i64>(2)?,
            false,
        );
        item["interval"] = json!(wire_id((seconds + 59) / 60)?);
        if item.get("nextExecution").is_some()
            && let Some(anchor) = r.get::<Option<i64>>(3)?
        {
            item["nextExecution"] = json!(instant(anchor.saturating_add(seconds))?);
        }
    }
    Ok(())
}

const COLLECTION_REFRESH_INTERVAL_SECONDS: i64 = 24 * 60 * 60;

pub(super) async fn tasks(
    State(app): State<Application>,
    path: Option<Path<String>>,
    query: RawQuery,
) -> Result {
    config::no_arguments(query)?;
    let selected = path.map(|Path(raw)| parse_id(&raw)).transpose()?;
    let c = app.db.connect().await?;
    // A scheduler admission timestamp is not a completion timestamp. Report
    // only known next slots and real completion timestamps. List retries
    // and in-flight runs do not have a guaranteed next execution time.
    let schedules = "SELECT CASE ?1 WHEN 'tv' THEN 'ApplicationUpdateCheck' ELSE 'ApplicationCheckUpdate' END AS task,
            'global' AS identity,?7 AS seconds,
            (SELECT next_run_at FROM release_check_runs ORDER BY rowid DESC LIMIT 1),
            (SELECT started_at FROM release_check_runs
             WHERE completed_at IS NOT NULL ORDER BY completed_at DESC,rowid DESC LIMIT 1),
            (SELECT completed_at FROM release_check_runs
             WHERE completed_at IS NOT NULL ORDER BY completed_at DESC,rowid DESC LIMIT 1)
        WHERE ?2
        UNION ALL SELECT 'Backup','global',interval_days*86400,next_backup_at,
           (SELECT started_at FROM backup_commands
            WHERE backup_type='scheduled' AND completed_at IS NOT NULL AND started_at IS NOT NULL
            ORDER BY completed_at DESC,id DESC LIMIT 1),
           (SELECT max(completed_at) FROM backup_commands
            WHERE backup_type='scheduled' AND started_at IS NOT NULL)
        FROM backup_settings WHERE id=1 AND ?2
        UNION ALL SELECT 'CheckHealth','global',?8,nullif(next_scheduled_at,0),
            (SELECT started_at FROM health_commands
             WHERE completed_at IS NOT NULL AND started_at IS NOT NULL
             ORDER BY completed_at DESC,id DESC LIMIT 1),
            coalesce(
                (SELECT completed_at FROM health_commands
                 WHERE completed_at IS NOT NULL AND started_at IS NOT NULL
                 ORDER BY completed_at DESC,id DESC LIMIT 1),
                last_batch_completed_at
            )
        FROM health_lifecycle WHERE id=1 AND ?2
        UNION ALL SELECT CASE m.task
                WHEN 'housekeeping' THEN 'Housekeeping'
                WHEN 'trim-commands' THEN 'MessagingCleanup'
                ELSE 'ClearExpiredCache' END,
            'global',
            CASE m.task WHEN 'housekeeping' THEN ?9 ELSE ?10 END,
            CASE WHEN NOT EXISTS(SELECT 1 FROM system_task_passes p WHERE p.task=m.task AND p.completed_at IS NULL)
                 THEN m.next_run_at END,
            coalesce(
                (SELECT p.started_at FROM system_task_passes p
                 WHERE p.task=m.task AND p.completed_at IS NOT NULL AND p.started_at IS NOT NULL
                 ORDER BY p.completed_at DESC,p.rowid DESC LIMIT 1),
                m.last_run_at
            ),
            (SELECT p.completed_at FROM system_task_passes p
             WHERE p.task=m.task AND p.completed_at IS NOT NULL AND p.started_at IS NOT NULL
             ORDER BY p.completed_at DESC,p.rowid DESC LIMIT 1)
        FROM maintenance_schedules m WHERE ?2
        UNION ALL SELECT 'RefreshCollections','movies',?11,
            CASE WHEN NOT EXISTS(SELECT 1 FROM collection_refresh_commands WHERE status IN ('queued','running','retry_wait'))
                  AND EXISTS(SELECT 1 FROM movie_collections WHERE tmdb_id IS NOT NULL)
                 THEN (SELECT max(completed_at)+?11 FROM collection_refresh_commands
                       WHERE collection_id IS NULL AND started_at IS NOT NULL AND completed_at IS NOT NULL) END,
            (SELECT started_at FROM collection_refresh_commands
             WHERE collection_id IS NULL AND started_at IS NOT NULL AND completed_at IS NOT NULL
             ORDER BY completed_at DESC,id DESC LIMIT 1),
            (SELECT completed_at FROM collection_refresh_commands
             WHERE collection_id IS NULL AND started_at IS NOT NULL AND completed_at IS NOT NULL
             ORDER BY completed_at DESC,id DESC LIMIT 1)
        WHERE ?1='movies' AND ?2
        UNION ALL SELECT CASE media_type WHEN 'tv' THEN 'RefreshSeries' ELSE 'RefreshMovie' END,
            media_type,interval_seconds,CASE WHEN upper_id IS NULL THEN next_run_at END,started_at,completed_at
            FROM library_refresh_schedules WHERE media_type=?1 AND ?2
        UNION ALL SELECT 'UpdateSceneMapping','tv',?6,min(CASE WHEN running=0 THEN next_run_at END),
            max(started_at),max(completed_at) FROM scene_refresh_schedules WHERE ?1='tv' AND ?2 AND next_run_at IS NOT NULL HAVING count(*)>0
        UNION ALL SELECT 'RssSync',media_type,min(interval_seconds),min(next_run_at),
            (SELECT started_at FROM rss_commands WHERE media_type=?1 AND completed_at IS NOT NULL AND started_at IS NOT NULL AND priority=0 ORDER BY completed_at DESC,id DESC LIMIT 1),
            (SELECT max(completed_at) FROM rss_commands WHERE media_type=?1 AND started_at IS NOT NULL AND priority=0)
            FROM rss_schedules WHERE media_type=?1 AND enabled=1 GROUP BY media_type
        UNION ALL SELECT 'RefreshMonitoredDownloads',media_type,min(interval_seconds),min(next_run_at),
            (SELECT started_at FROM commands WHERE media_type=?1 AND completed_at IS NOT NULL AND started_at IS NOT NULL AND origin='automatic' ORDER BY completed_at DESC,id DESC LIMIT 1),
            (SELECT max(completed_at) FROM commands WHERE media_type=?1 AND started_at IS NOT NULL AND origin='automatic')
            FROM download_refresh_schedules WHERE media_type=?1 AND enabled=1 GROUP BY media_type
        UNION ALL SELECT 'CleanUpRecycleBin',media_type,?4,next_cleanup_at,
            (SELECT started_at FROM recycle_bin_cleanup_commands
             WHERE media_type=?1 AND completed_at IS NOT NULL AND started_at IS NOT NULL
             ORDER BY completed_at DESC,id DESC LIMIT 1),
            (SELECT completed_at FROM recycle_bin_cleanup_commands
             WHERE media_type=?1 AND completed_at IS NOT NULL AND started_at IS NOT NULL
             ORDER BY completed_at DESC,id DESC LIMIT 1)
            FROM recycle_bin_settings WHERE media_type=?1 AND path IS NOT NULL AND cleanup_days>0 AND ?2
        UNION ALL SELECT 'ImportListSync',l.id,l.interval_minutes*60,
            CASE WHEN l.last_error IS NULL AND NOT EXISTS(SELECT 1 FROM import_list_runs r WHERE r.list_id=l.id AND r.status IN ('queued','running'))
                THEN coalesce(l.scheduled_sync_at,l.last_sync_at)+l.interval_minutes*60 END,NULL,l.last_sync_at
            FROM import_lists l WHERE l.media_type=?1 AND l.enabled=1 AND coalesce(l.last_error,'')!=?5
        ORDER BY 1,2 LIMIT ?3";
    let mut rows = c
        .query(
            schedules,
            libsql::params![
                app.media(),
                i64::from(app.db.permits_local_imports()),
                MAX_SYSTEM_ROWS as i64 + 1,
                crate::recycle_bin::CLEANUP_INTERVAL_SECONDS,
                crate::import_lists::sync::INTERRUPTED,
                crate::commands::scene_refresh::INTERVAL_SECONDS,
                crate::diagnostics::releases::INTERVAL.as_secs() as i64,
                crate::health::INTERVAL_SECONDS,
                crate::commands::housekeeping::DAILY_INTERVAL_SECONDS,
                crate::commands::housekeeping::RUN_INTERVAL_SECONDS,
                COLLECTION_REFRESH_INTERVAL_SECONDS,
            ],
        )
        .await?;
    let mut items = vec![];
    let mut keys = vec![];
    let mut lists = vec![];
    while let Some(r) = rows.next().await? {
        if items.len() >= MAX_SYSTEM_ROWS {
            return Err(unavailable());
        }
        let task: String = r.get(0)?;
        let key: String = r.get(1)?;
        keys.push(ids::digest(&("system/task", &task, &key))?);
        lists.push((task == "ImportListSync").then_some(key));
        let label = match task.as_str() {
            "ApplicationUpdateCheck" => "Application Update Check",
            "ApplicationCheckUpdate" => "Application Check Update",
            "Backup" => "Backup",
            "CheckHealth" => "Check Health",
            "CleanUpRecycleBin" => "Clean Up Recycle Bin",
            "ClearExpiredCache" => "Clear Expired Cache",
            "Housekeeping" => "Housekeeping",
            "ImportListSync" => "Import List Sync",
            "MessagingCleanup" => "Messaging Cleanup",
            "RefreshCollections" => "Refresh Collections",
            "RefreshMonitoredDownloads" => "Refresh Monitored Downloads",
            "RefreshMovie" => "Refresh Movie",
            "RefreshSeries" => "Refresh Series",
            "RssSync" => "RSS Sync",
            "UpdateSceneMapping" => "Update Scene Mapping",
            _ => return Err(unavailable()),
        };
        // V3 exposes integer minutes. Round sub-minute remainders up to
        // avoid advertising a faster cadence than the native schedule.
        let mut item =
            json!({"name":label,"taskName":task,"interval":wire_id((r.get::<i64>(2)?+59)/60)?});
        for (column, field) in [
            (3, "nextExecution"),
            (4, "lastStartTime"),
            (5, "lastExecution"),
        ] {
            if let Some(at) = r.get::<Option<i64>>(column)? {
                item[field] = json!(instant(at)?);
            }
        }
        let elapsed = match (r.get::<Option<i64>>(4)?, r.get::<Option<i64>>(5)?) {
            (Some(start), Some(end)) if end >= start => end - start,
            _ => 0,
        };
        let clock = format!(
            "{:02}:{:02}:{:02}",
            elapsed / 3600 % 24,
            elapsed / 60 % 60,
            elapsed % 60
        );
        item["lastDuration"] = json!(if elapsed >= 86400 {
            format!("{}.{clock}", elapsed / 86400)
        } else {
            clock
        });
        items.push(item);
    }
    drop(rows);
    import_list_cadence(&c, &mut items, &lists).await?;
    let mapped = ids::resolve(&app, ids::Resource::Command, &keys).await?;
    for (item, id) in items.iter_mut().zip(mapped) {
        item["id"] = json!(id);
        if selected == Some(id) {
            return Ok(Json(item.clone()));
        }
    }
    if selected.is_some() {
        return Err(missing());
    }
    Ok(Json(Value::Array(items)))
}
