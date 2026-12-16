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
    let row = db
        .connect()
        .await?
        .query(
            "SELECT sqlite_version(),max(version) FROM schema_migrations",
            (),
        )
        .await?
        .next()
        .await?
        .ok_or(Failure(StatusCode::SERVICE_UNAVAILABLE))?;
    Ok((row.get(0)?, wire_id(row.get(1)?)?))
}
pub(super) async fn ping(State(app): State<Application>) -> (StatusCode, Json<Value>) {
    match database_status(&app.db).await {
        Ok(_) => (StatusCode::OK, Json(json!({"status":"OK"}))),
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"status":"Error"})),
        ),
    }
}
pub(super) async fn status(State(app): State<Application>) -> Result {
    let (sqlite, version) = database_status(&app.db).await?;
    let mut response = json!({
        "appName":if app.is_tv(){"Sonarr"}else{"Radarr"},
        "instanceName":"hrrdarr",
        "version":env!("CARGO_PKG_VERSION"),
        "packageVersion":env!("CARGO_PKG_VERSION"),
        "isDebug":cfg!(debug_assertions),
        "isProduction":!cfg!(debug_assertions),
        "isAdmin":rustix::process::geteuid().as_raw()==0,
        "osName":std::env::consts::OS,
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
    if app.is_tv() {
        response["sqliteVersion"] = Value::String(sqlite);
    }
    Ok(Json(response))
}

pub(super) async fn routes(State(app): State<Application>) -> String {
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
    graph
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
    let mut rows = app
        .db
        .connect()
        .await?
        .query(
            "SELECT rowid,compatibility_type,severity,message,wiki_url FROM health_checks
         WHERE scope IN ('system',?) AND severity>0 ORDER BY scope,check_key LIMIT 128",
            [app.media()],
        )
        .await?;
    let mut issues = Vec::new();
    while let Some(row) = rows.next().await? {
        let severity = match row.get::<i64>(2)? {
            1 => "notice",
            2 => "warning",
            3 => "error",
            _ => return Err(Failure(StatusCode::SERVICE_UNAVAILABLE)),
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
        .map_err(Failure)?;
    Ok(Json(Value::Array(entries.into_iter().map(|disk|json!({
        "id":0,"path":disk.path,"label":null,"freeSpace":disk.free,"totalSpace":disk.total,
    })).collect())))
}
fn root_item(root: RootFolder) -> Result<Value> {
    let accessible = root
        .accessible
        .ok_or(Failure(StatusCode::SERVICE_UNAVAILABLE))?;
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
        .map_err(Failure)?;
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
        .map_err(Failure)?;
    Ok(Json(root_item(rows.pop().ok_or_else(missing)?)?))
}
