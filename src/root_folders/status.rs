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
    let Json(mut status) = inventory(db, started, None).await?;
    if let (Some(_), Some(axum::Extension(mounted))) = (operator, mounted) {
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
    let roots = tokio::time::timeout(BUDGET, async {
        let c = db
            .connect()
            .await
            .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "root_storage_error"))?;
        let mut rows = c
            .query(
                "SELECT media_type,id,path FROM root_folders WHERE (?1 IS NULL OR media_type=?1) ORDER BY id LIMIT ?2",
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
        Ok::<_, Error>(roots)
    })
    .await
    .map_err(|_| timeout())??;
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
