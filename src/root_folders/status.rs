//! Read-only system information and a bounded inventory of declared library storage.
use super::{BUDGET, Error, OBSERVERS, Result, space};
use crate::{api::MediaDomain, db::Database};
use axum::{Json, extract::State, http::StatusCode};
use serde::Serialize;
use std::{collections::BTreeMap, os::unix::fs::MetadataExt, path::Path, sync::Arc, time::Instant};
use ts_rs::TS;

const MAX_ROOTS: usize = 256;

#[derive(Serialize, TS)]
struct SystemRoot {
    media_type: MediaDomain,
    id: i64,
    path: String,
}

#[derive(Serialize, TS)]
struct SystemDisk {
    roots: Vec<SystemRoot>,
    free_bytes: Option<u64>,
    total_bytes: Option<u64>,
}

#[derive(Serialize, TS)]
pub struct SystemStatus {
    version: &'static str,
    os: &'static str,
    architecture: &'static str,
    uptime_seconds: u64,
    #[ts(type = "'local' | 'remote'")]
    database: &'static str,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    runtime_name: Option<&'static str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    runtime_version: Option<&'static str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    database_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    migration_version: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    is_docker: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    app_data: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    startup_path: Option<String>,
    disks: Vec<SystemDisk>,
    unavailable: Vec<SystemRoot>,
    truncated: bool,
    routes: Option<super::routes::SystemRoutes>,
}

pub(super) async fn read(
    State((db, started)): State<(Arc<Database>, Instant)>,
    operator: Option<axum::Extension<crate::import_lists::cleanup::AuthenticatedOperator>>,
    mounted: Option<axum::Extension<super::routes::MountedRoutes>>,
) -> Result<Json<SystemStatus>> {
    let is_operator = operator.is_some();
    let app_data = if is_operator {
        db.local_path()
            .and_then(Path::parent)
            .map(|p| p.to_string_lossy().into_owned())
    } else {
        None
    };
    let startup_path = if is_operator {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_string_lossy().into_owned()))
    } else {
        None
    };
    let Json(mut status) = inventory(db, started, None).await?;
    status.app_data = app_data;
    status.startup_path = startup_path;
    if let (true, Some(axum::Extension(mounted))) = (is_operator, mounted) {
        status.routes = Some(mounted.report().await);
    }
    Ok(Json(status))
}

pub(crate) struct DomainDisk {
    pub path: String,
    pub free: u64,
    pub total: u64,
}

/// Restrict roots before opening directories or deduplicating devices. A
/// shared volume must never reveal another application's configured path.
pub(crate) async fn domain_disks(
    db: Arc<Database>,
    domain: MediaDomain,
) -> std::result::Result<Vec<DomainDisk>, axum::response::Response> {
    let Json(status) = inventory(db, Instant::now(), Some(domain))
        .await
        .map_err(axum::response::IntoResponse::into_response)?;
    if status.truncated {
        return Err(axum::response::IntoResponse::into_response(
            StatusCode::SERVICE_UNAVAILABLE,
        ));
    }
    Ok(status
        .disks
        .into_iter()
        .filter_map(|disk| {
            Some(DomainDisk {
                path: disk.roots.into_iter().next()?.path,
                free: disk.free_bytes?,
                total: disk.total_bytes?,
            })
        })
        .collect())
}
async fn inventory(
    db: Arc<Database>,
    started: Instant,
    domain: Option<MediaDomain>,
) -> Result<Json<SystemStatus>> {
    let timeout = || Error(StatusCode::SERVICE_UNAVAILABLE, "system_status_timeout");
    let deadline = Instant::now() + BUDGET;
    let permit = OBSERVERS
        .try_acquire()
        .map_err(|_| Error(StatusCode::SERVICE_UNAVAILABLE, "system_status_busy"))?;
    let database = if db.local_path().is_some() {
        "local"
    } else {
        "remote"
    };
    let (roots, database_version, migration_version) = tokio::time::timeout(BUDGET, async {
        let c = db
            .connect()
            .await
            .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "root_storage_error"))?;
        let db_meta = c
            .query(
                "SELECT sqlite_version(), max(version) FROM schema_migrations",
                (),
            )
            .await
            .ok();
        let (database_version, migration_version) = if let Some(mut rows) = db_meta {
            if let Ok(Some(row)) = rows.next().await {
                (row.get::<String>(0).ok(), row.get::<i64>(1).ok())
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };
        let mut rows = c
            .query(
                "SELECT media_type,id,path FROM (
                   SELECT media_type,id,path,0 AS staging FROM root_folders WHERE (?1 IS NULL OR media_type=?1)
                   UNION ALL SELECT media_type,id,local_path,1 FROM remote_path_mappings WHERE media_type=?1
                 ) ORDER BY staging,id LIMIT ?2",
                libsql::params![domain.map(|d|super::domain_name(d).to_owned()), (MAX_ROOTS + 1) as i64],
            )
            .await?;
        let mut roots = Vec::new();
        while let Some(row) = rows.next().await? {
            let media_type = MediaDomain::parse(&row.get::<String>(0)?)
                .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "root_storage_error"))?;
            roots.push(SystemRoot {
                media_type,
                id: row.get(1)?,
                path: row.get(2)?,
            });
        }
        Ok::<_, Error>((roots, database_version, migration_version))
    })
    .await
    .map_err(|_| timeout())??;
    let branch = std::env::var("HRRDARR_RELEASE_BRANCH")
        .ok()
        .filter(|s| !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control))
        .unwrap_or_else(|| "local".to_owned());
    let is_docker = Path::new("/.dockerenv").exists();
    // Keep ownership in the worker if a mount stalls beyond the HTTP deadline.
    let worker = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let truncated = roots.len() > MAX_ROOTS;
        let mut disks = BTreeMap::new();
        let mut unavailable = Vec::new();
        for root in roots.into_iter().take(MAX_ROOTS) {
            if Instant::now() >= deadline {
                return Err(timeout());
            }
            let Some((fd, dev)) = crate::import::root_directory(Path::new(&root.path))
                .and_then(|fd| fd.metadata().ok().map(|meta| (fd, meta.dev())))
            else {
                unavailable.push(root);
                continue;
            };
            disks
                .entry(dev)
                .or_insert_with(|| {
                    let (free_bytes, total_bytes) = space(&fd);
                    SystemDisk {
                        roots: Vec::new(),
                        free_bytes,
                        total_bytes,
                    }
                })
                .roots
                .push(root);
        }
        Ok(Json(SystemStatus {
            version: env!("CARGO_PKG_VERSION"),
            os: std::env::consts::OS,
            architecture: std::env::consts::ARCH,
            uptime_seconds: started.elapsed().as_secs(),
            database,
            branch: Some(branch),
            runtime_name: Some("Rust"),
            runtime_version: Some(env!("HRRDARR_RUST_VERSION")),
            database_version,
            migration_version,
            is_docker: Some(is_docker),
            app_data: None,
            startup_path: None,
            disks: disks.into_values().collect(),
            unavailable,
            truncated,
            routes: None,
        }))
    });
    tokio::time::timeout_at(deadline.into(), worker)
        .await
        .map_err(|_| timeout())?
        .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "system_status_error"))?
}
