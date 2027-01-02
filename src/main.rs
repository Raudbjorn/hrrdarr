use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequest, Query, State},
    http::StatusCode,
    response::IntoResponse,
    routing::post,
};
use hrrdarr::{db::Database, snapshots};
use std::{env, sync::Arc};
#[cfg(test)]
use uuid::Uuid;

#[derive(Clone)]
struct AppState {
    metadata: Arc<hrrdarr::metadata::MetadataClient>,
    db: Arc<Database>,
    provider_key: Option<Arc<hrrdarr::providers::CredentialKey>>,
    recovery_key: Option<Arc<hrrdarr::backup::RecoveryKeyMaterial>>,
    /// Exact executables custom-script notifications may run; empty refuses all.
    script_allowlist: Vec<String>,
}

use hrrdarr::api::{LegacyError, SnapshotOptions};

#[tokio::main]
async fn main() -> std::process::ExitCode {
    // Explicit offline maintenance command; it never starts the server or migrates.
    // Preserve byte-named operands for the pre-merge converter dispatched by run().
    let arguments: Vec<_> = env::args_os().skip(1).collect();
    if arguments.first().is_some_and(|arg| {
        arg == hrrdarr::db::collection_policy_recovery::COMMAND
            || arg == hrrdarr::db::draft_conversion::COMMAND
    }) {
        let Ok(arguments) = arguments
            .into_iter()
            .map(|arg| arg.into_string())
            .collect::<Result<Vec<_>, _>>()
        else {
            eprintln!("maintenance command arguments must be UTF-8");
            return std::process::ExitCode::FAILURE;
        };
        if arguments[0] == hrrdarr::db::collection_policy_recovery::COMMAND {
            return hrrdarr::db::collection_policy_recovery::run_cli(&arguments[1..]).await;
        }
        return hrrdarr::db::draft_conversion::run_cli(&arguments[1..]).await;
    }
    match run().await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!(
                "{}",
                serde_json::json!({"level":"ERROR","event":"process_failed",
                "phase":error.phase,"error_class":error.class,"storage":error.storage})
            );
            std::process::ExitCode::FAILURE
        }
    }
}

struct ProcessFailure {
    phase: &'static str,
    class: String,
    storage: Option<serde_json::Value>,
}
impl ProcessFailure {
    fn at(phase: &'static str, error: impl Into<hrrdarr::db::Error>) -> Self {
        let error = error.into();
        // Only type information crosses this boundary, never Display/Debug/source chains.
        let class = if let Some(error) = error.downcast_ref::<std::io::Error>() {
            format!("io_{:?}", error.kind())
        } else if let Some(error) = error.downcast_ref::<libsql::Error>() {
            match error {
                libsql::Error::ConnectionFailed(_) => "database_connection",
                libsql::Error::Hrana(_) => "remote_database_protocol",
                libsql::Error::SqliteFailure(_, _)
                | libsql::Error::RemoteSqliteFailure(_, _, _) => "database_sql",
                _ => "database_operation",
            }
            .into()
        } else if error.is::<hrrdarr::db::PendingImportUpgrade>() {
            "pending_import_upgrade".into()
        } else if error.is::<hrrdarr::db::StorageCompatibilityError>() {
            "storage_compatibility".into()
        } else if let Some(error) =
            error.downcast_ref::<hrrdarr::notifications::script::AllowlistError>()
        {
            // A fixed code naming why the list was refused; it never contains the value.
            error.code().into()
        } else {
            "configuration_or_operation".into()
        };
        let storage = error
            .downcast_ref::<hrrdarr::db::StorageCompatibilityError>()
            .map(|e| {
                serde_json::json!({"capability":e.capability,
                "sqlite_version":e.engine.as_ref().map(|engine| &engine.sqlite_version),
                "sqlite_source_id":e.engine.as_ref().map(|engine| &engine.sqlite_source_id)})
            });
        Self {
            phase,
            class,
            storage,
        }
    }
}

/// `hrrdarr convert-premerge-pr32 <source> <destination>`: explicit offline conversion (#47).
async fn convert_command(args: &[std::ffi::OsString]) -> Result<(), ProcessFailure> {
    let [source, destination] = args else {
        eprintln!("usage: hrrdarr convert-premerge-pr32 <stopped-source.db> <new-destination.db>");
        return Err(ProcessFailure::at(
            "conversion_arguments",
            "expected a source and a destination path",
        ));
    };
    match hrrdarr::db::convert_premerge_pr32(source.as_ref(), destination.as_ref()).await {
        Ok(report) => {
            println!(
                "{}",
                serde_json::json!({"level":"INFO","event":"premerge_pr32_converted","source":source.to_string_lossy(),"destination":destination.to_string_lossy(),"report":report})
            );
            Ok(())
        }
        Err(error) => {
            // Operator-run and offline: the message names the unsupported state; it holds no secrets.
            eprintln!(
                "{}",
                serde_json::json!({"level":"ERROR","event":"premerge_pr32_conversion_failed","source":source.to_string_lossy(),"error":error.to_string()})
            );
            Err(ProcessFailure::at("conversion", error))
        }
    }
}

async fn run() -> Result<(), ProcessFailure> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if args
        .first()
        .is_some_and(|arg| arg == "convert-premerge-pr32")
    {
        return convert_command(&args[1..]).await;
    }
    if args.as_slice() == ["--supervise"] {
        return hrrdarr::lifecycle::supervise().map_err(|e| ProcessFailure::at("supervisor", e));
    }
    if args.first().is_some_and(|arg| arg == "export-provider-key") {
        hrrdarr::backup::recovery_kit::run_export_cli(&args[1..])
            .await
            .map_err(|e| ProcessFailure::at("provider_key_export", e))?;
        return Ok(());
    }
    if args
        .first()
        .is_some_and(|arg| arg == "recover-provider-key")
    {
        hrrdarr::backup::recovery_kit::run_recover_cli(&args[1..])
            .await
            .map_err(|e| ProcessFailure::at("provider_key_recovery", e))?;
        return Ok(());
    }
    if args.first().is_some_and(|arg| arg == "issue-admin-reset") {
        let [_, path] = args.as_slice() else {
            return Err(ProcessFailure::at(
                "administrator_reset",
                "expected a local database path or --managed",
            ));
        };
        if path == "--managed" {
            let (Some(worker), Ok(url), Ok(token)) = (
                env::var_os("HRRDARR_REMOTE_WORKER_FILE"),
                env::var("TURSO_DATABASE_URL"),
                env::var("TURSO_AUTH_TOKEN"),
            ) else {
                return Err(ProcessFailure::at(
                    "administrator_reset",
                    "managed reset requires worker identity and both Turso settings",
                ));
            };
            hrrdarr::host::auth::issue_managed_reset(std::path::Path::new(&worker), url, token)
                .await
        } else {
            hrrdarr::host::auth::issue_reset(std::path::Path::new(path)).await
        }
        .map_err(|e| ProcessFailure::at("administrator_reset", e))?;
        println!("event=administrator_reset_issued");
        return Ok(());
    }
    // Validate host inputs before database migration or worker side effects.
    let mut host = hrrdarr::host::HostConfig::from_env()
        .map_err(|e| ProcessFailure::at("host_configuration", e))?;
    let (control, stop) =
        hrrdarr::lifecycle::channel(&args, host.bind_address().ip().is_loopback())
            .map_err(|e| ProcessFailure::at("supervisor", e))?;
    // Installed-process tests need a local catalog and must never fall back to live lookups.
    use hrrdarr::metadata::MetadataClient;
    let metadata_origin = match env::var("HRRDARR_TEST_METADATA_ORIGIN") {
        Err(env::VarError::NotPresent) => None,
        Ok(origin)
            if cfg!(debug_assertions)
                && host.bind_address().ip().is_loopback()
                && env::var("HRRDARR_DATABASE_PATH")
                    .is_ok_and(|path| std::path::Path::new(&path).is_absolute())
                && env::var_os("TURSO_DATABASE_URL").is_none()
                && env::var_os("TURSO_AUTH_TOKEN").is_none() =>
        {
            Some(origin)
        }
        _ => {
            return Err(ProcessFailure::at(
                "metadata_client",
                "invalid fixture configuration",
            ));
        }
    };
    // Read once: a refused or partial list must stop startup rather than silently allow a
    // different file. The value itself is never echoed.
    let scripts_configured =
        env::var_os(hrrdarr::notifications::script::ALLOWED_SCRIPT_PATHS_ENV).is_some();
    let script_allowlist = hrrdarr::notifications::script::allowlist_from_env()
        .map_err(|e| ProcessFailure::at("script_configuration", e))?;
    let (provider_key, recovery_key) = match env::var("HRRDARR_PROVIDER_KEY") {
        Ok(value) => (
            Some(Arc::new(
                hrrdarr::providers::CredentialKey::from_hex(&value)
                    .map_err(|e| ProcessFailure::at("provider_key", e))?,
            )),
            Some(Arc::new(
                hrrdarr::backup::RecoveryKeyMaterial::from_hex(&value)
                    .map_err(|e| ProcessFailure::at("provider_key", e))?,
            )),
        ),
        Err(env::VarError::NotPresent) => (None, None),
        Err(_) => {
            return Err(ProcessFailure::at(
                "provider_key",
                "invalid environment value",
            ));
        }
    };
    if env::var_os("HRRDARR_REMOTE_WORKER_FILE").is_some()
        && (env::var("TURSO_DATABASE_URL").is_err() || env::var("TURSO_AUTH_TOKEN").is_err())
    {
        return Err(ProcessFailure::at(
            "database_open",
            "managed remote storage requires both Turso settings",
        ));
    }
    let db = if let (Ok(url), Ok(token)) =
        (env::var("TURSO_DATABASE_URL"), env::var("TURSO_AUTH_TOKEN"))
    {
        if let Some(identity) = env::var_os("HRRDARR_REMOTE_WORKER_FILE") {
            Database::open_managed_remote(url, token, identity.into()).await
        } else {
            Database::open_remote(url, token).await
        }
        .map_err(|error| ProcessFailure::at("database_open", error))?
    } else {
        let path = env::var("HRRDARR_DATABASE_PATH").unwrap_or_else(|_| "hrrdarr.db".into());
        // A validated pending restore replaces the database before it is opened; the replaced
        // database is retained beside it.
        if !control.trial() {
            match hrrdarr::backup::apply_pending_restore(std::path::Path::new(&path))
                .await
                .map_err(|e| ProcessFailure::at("backup_restore", e))?
            {
                hrrdarr::backup::RestoreOutcome::None => {}
                hrrdarr::backup::RestoreOutcome::Applied { original } => println!(
                    "event=backup_restore_applied original={}",
                    original.file_name().and_then(|n| n.to_str()).unwrap_or("")
                ),
                hrrdarr::backup::RestoreOutcome::Rejected {
                    quarantined,
                    reason,
                } => eprintln!(
                    "event=backup_restore_rejected code={reason} quarantined={}",
                    quarantined
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                ),
            }
        }
        Database::open_local(path)
            .await
            .map_err(|e| ProcessFailure::at("database_open", e))?
    };
    hrrdarr::quality_profiles::initialize_defaults(&db)
        .await
        .map_err(|e| ProcessFailure::at("quality_profile_defaults", e))?;
    host.load_preferences(&db)
        .await
        .map_err(|_| ProcessFailure::at("host_configuration", "invalid_host_preferences"))?;
    if let Some(store) = host
        .init_log_store(&db)
        .await
        .map_err(|e| ProcessFailure::at("host_configuration", e))?
    {
        let emit_stderr = host.log_level() != hrrdarr::logging::LogLevel::Off;
        hrrdarr::logging::install_global(store, emit_stderr);
    }
    host.install_outbound_proxy()
        .map_err(|e| ProcessFailure::at("host_configuration", e))?;
    let metadata = match metadata_origin {
        None => MetadataClient::from_env(),
        Some(origin) => MetadataClient::with_origins(&origin, &origin)
            .inspect(|_| println!("event=metadata_fixture_enabled")),
    }
    .map_err(|e| ProcessFailure::at("metadata_client", e))?;
    let metadata = Arc::new(metadata);
    let db = Arc::new(db);
    if !control.trial()
        && let Some(snapshot) = db.migration_backup()
    {
        println!("event=migration_backup_created");
        // The recovery directory stays; this also publishes it as a typed `update` backup.
        // Failure is logged by the engine and does not block startup.
        let _ = hrrdarr::backup::publish_update(&db, snapshot).await;
    }
    let state = Arc::new(AppState {
        db,
        provider_key,
        recovery_key,
        metadata,
        script_allowlist,
    });
    if hrrdarr::diagnostics::record_startup(&state.db)
        .await
        .is_err()
    {
        eprintln!("event=diagnostics_startup_record_failed");
    }
    let dispatcher = notification_dispatcher(&state)?;
    // One artwork service for native and V3 routes, so they share single-flight downloads.
    let artwork = hrrdarr::artwork::Service::new(state.db.clone())
        .map_err(|e| ProcessFailure::at("artwork_transport", e))?;
    let (app, refresh) = router_parts(
        state.clone(),
        dispatcher.clone(),
        artwork.clone(),
        host.certificate_validation(),
    );
    let listener = tokio::net::TcpListener::bind(host.bind_address())
        .await
        .map_err(|e| ProcessFailure::at("listener_bind", e))?;
    let bound = listener
        .local_addr()
        .map_err(|e| ProcessFailure::at("listener_bind", e))?;
    let app = {
        let web = env::current_exe()
            .map_err(|e| ProcessFailure::at("web_ui", e))?
            .with_file_name("web");
        match tokio::fs::symlink_metadata(&web).await {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("event=web_ui_absent mode=api_only");
                app
            }
            Err(e) => return Err(ProcessFailure::at("web_ui", e)),
            Ok(_) => {
                host = host.for_installed_ui();
                let base = host.url_base().to_owned();
                tokio::task::spawn_blocking(move || {
                    hrrdarr::diagnostics::releases::with_web_ui(app, &web, &base)
                })
                .await
                .map_err(|e| ProcessFailure::at("web_ui", e))?
                .map_err(|e| ProcessFailure::at("web_ui", e))?
            }
        }
    };
    let trial_host = host.clone();
    let tls_acceptor = host.tls_acceptor();
    let app = host
        .apply_with_identity(app, bound, state.db.clone())
        .await
        .map_err(|e| ProcessFailure::at("identity", e))?
        .layer(axum::Extension(control.clone()))
        .layer(axum::Extension(state.metadata.clone()))
        // Both V3 release mounts share the native provider client and operation limits.
        .layer(axum::Extension(refresh.clone()))
        .layer(axum::Extension(artwork))
        .layer(axum::Extension(dispatcher));
    control
        .ready(&state.db, &app, bound, &trial_host)
        .await
        .map_err(|e| ProcessFailure::at("trial_readiness", e))?;
    let app = hrrdarr::v3::any_case(app, trial_host.url_base());
    let scheme = if tls_acceptor.is_some() {
        "https"
    } else {
        "http"
    };
    println!("hrrdarr listening on {scheme}://{bound}");
    if state.db.permits_local_imports() {
        hrrdarr::import::log_probe_capability().await;
    }
    let runtime = if state.db.permits_local_imports() {
        Some(
            hrrdarr::commands::start_with_metadata(
                state.db.clone(),
                refresh,
                state.metadata.clone(),
            )
            .await
            .map_err(|e| ProcessFailure::at("command_worker", e))?,
        )
    } else {
        eprintln!("event=command_worker_disabled code=local_ownership_required");
        None
    };
    // The notification dispatcher owns no library file, so it runs in every server process: fan-out
    // is idempotent (one delivery row per event and notification) and a delivery is claimed under
    // a lease, so several processes over one remote database do not duplicate a send. The command
    // worker stays gated on local ownership because it moves media files.
    let notifier = hrrdarr::notifications::start(
        state.db.clone(),
        state.provider_key.clone(),
        state.script_allowlist.clone(),
    );
    println!(
        "{}",
        hrrdarr::notifications::script::allowlist_record(
            scripts_configured,
            &state.script_allowlist
        )
    );
    let list_sync = state.db.permits_local_imports().then(|| {
        hrrdarr::import_lists::start(
            state.db.clone(),
            state.provider_key.clone(),
            hrrdarr::import_lists::Deps::production(state.metadata.clone()),
        )
    });
    let (drain, stopping) = tokio::sync::oneshot::channel();
    let make_service = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
    let shutdown = async move {
        let _ = drain.send(stop.await);
    };
    let server = async move {
        if let Some(tls) = tls_acceptor {
            axum::serve(
                hrrdarr::host::tls::TlsListener::new(listener, tls).into_serve_listener(),
                make_service,
            )
            .with_graceful_shutdown(shutdown)
            .await
        } else {
            axum::serve(listener, make_service)
                .with_graceful_shutdown(shutdown)
                .await
        }
    };
    let workers = async move {
        let upgrade = stopping.await.ok().flatten();
        tokio::join!(
            notifier.shutdown(),
            async {
                if let Some(sync) = list_sync {
                    sync.shutdown().await;
                }
            },
            async {
                if let Some(runtime) = runtime {
                    runtime.drain().await;
                }
            }
        );
        upgrade
    };
    let (result, upgrade) = tokio::join!(server, workers);
    result.map_err(|e| ProcessFailure::at("http_server", e))?;
    if let Some(upgrade) = upgrade {
        upgrade
            .prepare(&state.db)
            .await
            .map_err(|e| ProcessFailure::at("update_preparation", e))?;
    }
    // Pooled connections keep the log between operations. A copy of the database file alone must
    // be complete after a stop.
    match state.db.connect().await {
        Ok(c) => {
            // The first column is 1 when a reader or writer kept the checkpoint from finishing.
            let folded = async {
                let mut rows = c.query("PRAGMA wal_checkpoint(TRUNCATE)", ()).await?;
                let row = rows.next().await?;
                row.map_or(Ok(0), |row| row.get::<i64>(0))
            };
            match folded.await {
                Ok(0) => {}
                Ok(_) => eprintln!("event=final_checkpoint_failed error=busy"),
                Err(e) => eprintln!("event=final_checkpoint_failed error={e}"),
            }
        }
        Err(e) => eprintln!("event=final_checkpoint_failed error={e}"),
    }
    Ok(())
}

#[cfg(test)]
fn router(state: Arc<AppState>) -> Router {
    let dispatcher = notification_dispatcher(&state).unwrap_or_else(|_| panic!("test transport"));
    let artwork = hrrdarr::artwork::Service::new(state.db.clone())
        .unwrap_or_else(|_| panic!("test artwork transport"));
    router_parts(state, dispatcher, artwork, Default::default()).0
}

fn notification_dispatcher(
    state: &AppState,
) -> Result<Arc<hrrdarr::notifications::dispatcher::Dispatcher>, ProcessFailure> {
    let transport = hrrdarr::notifications::transport::Transport::new().map_err(|_| {
        ProcessFailure::at(
            "notification_transport",
            std::io::Error::other("HTTP transport initialization failed"),
        )
    })?;
    Ok(Arc::new(
        hrrdarr::notifications::dispatcher::Dispatcher::new_with_script_allowlist(
            state.db.clone(),
            state.provider_key.clone(),
            transport,
            state.script_allowlist.clone(),
        ),
    ))
}

fn router_parts(
    state: Arc<AppState>,
    dispatcher: Arc<hrrdarr::notifications::dispatcher::Dispatcher>,
    artwork: Arc<hrrdarr::artwork::Service>,
    policy: hrrdarr::providers::http::CertificateValidation,
) -> (Router, hrrdarr::providers::RefreshClient) {
    let (providers, refresh) = hrrdarr::providers::router_with_validation(
        state.db.clone(),
        state.provider_key.clone(),
        policy,
    );
    let app = Router::new()
        .route(
            "/api/v1/migrations",
            post(migrate).layer(DefaultBodyLimit::max(snapshots::MAX_SNAPSHOT_BYTES)),
        )
        .with_state(state.clone())
        .merge(hrrdarr::search::router(state.db.clone(), refresh.clone()))
        .merge(hrrdarr::wanted::router(state.db.clone(), refresh.clone()))
        .merge(hrrdarr::calendar::router(state.db.clone()))
        .merge(hrrdarr::qualities::router(state.db.clone()))
        .merge(hrrdarr::quality_profiles::router(state.db.clone()))
        .merge(hrrdarr::custom_formats::router(state.db.clone()))
        .merge(hrrdarr::tags::router(state.db.clone()))
        .merge(hrrdarr::autotagging::router(state.db.clone()))
        .merge(hrrdarr::collections::router(state.db.clone()))
        .merge(hrrdarr::revision_policy::router(state.db.clone()))
        .merge(hrrdarr::import_policy::router(state.db.clone()))
        .merge(hrrdarr::recycle_bin::router(state.db.clone()))
        .merge(hrrdarr::completed_download_handling::router(
            state.db.clone(),
        ))
        .merge(hrrdarr::delay_profiles::router(state.db.clone()))
        .merge(hrrdarr::release_profiles::router(state.db.clone()))
        .merge(hrrdarr::episodes::router(state.db.clone()))
        .merge(hrrdarr::media_files::router(state.db.clone()))
        .merge(hrrdarr::metadata_consumers::router(state.db.clone()))
        .merge(hrrdarr::credits::router(state.db.clone()))
        .merge(hrrdarr::artwork::router(artwork))
        .merge(hrrdarr::movie_facts::router(state.db.clone()))
        .merge(hrrdarr::library::router(state.db.clone()))
        .merge(hrrdarr::library::metadata_router(
            state.db.clone(),
            state.metadata.clone(),
        ))
        .merge(hrrdarr::root_folders::router(state.db.clone()))
        .merge(hrrdarr::filesystem::router())
        .merge(hrrdarr::remote_paths::router(state.db.clone()))
        .merge(hrrdarr::import::router(state.db.clone()))
        .merge(providers)
        .merge(hrrdarr::notifications::api::router(dispatcher))
        .merge(hrrdarr::import_lists::router(
            state.db.clone(),
            state.provider_key.clone(),
            hrrdarr::import_lists::Deps::production(state.metadata.clone()),
        ))
        .merge(hrrdarr::commands::router(state.db.clone()))
        .merge(hrrdarr::metadata::tv_source::router(state.db.clone()))
        .merge(hrrdarr::diagnostics::router(state.db.clone()))
        .merge(hrrdarr::backup::router_with_recovery_key(
            state.db.clone(),
            state.recovery_key.clone(),
        ))
        .merge(hrrdarr::health::router(state.db.clone()))
        .merge(hrrdarr::history::router(state.db.clone()))
        .merge(hrrdarr::blocklist::router(state.db.clone()))
        .merge(hrrdarr::naming::router(state.db.clone()))
        .merge(hrrdarr::parse::router(state.db.clone()));
    (app, refresh)
}

async fn migrate(
    State(state): State<Arc<AppState>>,
    Query(options): Query<SnapshotOptions>,
    request: axum::extract::Request,
) -> Result<Json<snapshots::Report>, ApiError> {
    if options.allow_unmapped_providers && !options.import_providers {
        return Err(ApiError {
            status: StatusCode::BAD_REQUEST,
            message: "allow_unmapped_providers requires import_providers".into(),
        });
    }
    // Admit before buffering the body: while an import runs, concurrent uploads are
    // rejected without each retaining a full snapshot in memory. The body limit layer
    // still bounds extraction (413 on oversize); the guard releases if extraction fails.
    let Some(admission) = snapshots::try_admit() else {
        return Err(ApiError {
            status: StatusCode::CONFLICT,
            message: "another snapshot import is active; retry after it completes".into(),
        });
    };
    let bytes = axum::body::Bytes::from_request(request, &())
        .await
        .map_err(|rejection| ApiError {
            status: rejection.into_response().status(),
            message: "invalid snapshot upload body".into(),
        })?;
    let provider_options = options
        .import_providers
        .then(|| snapshots::ProviderOptions {
            key: state.provider_key.as_deref(),
            allow_unmapped: options.allow_unmapped_providers,
        });
    let result = snapshots::import_admitted(
        &state.db,
        options.application,
        Vec::from(bytes),
        options.dry_run,
        provider_options,
        admission,
    )
    .await;
    result.map(Json).map_err(ApiError::from)
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
}
impl From<snapshots::ImportError> for ApiError {
    fn from(error: snapshots::ImportError) -> Self {
        Self {
            status: if error.retryable() {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::BAD_REQUEST
            },
            message: error.to_string(),
        }
    }
}
impl From<libsql::Error> for ApiError {
    fn from(e: libsql::Error) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: e.to_string(),
        }
    }
}
impl IntoResponse for ApiError {
    fn into_response(self) -> axum::response::Response {
        (
            self.status,
            Json(LegacyError {
                error: self.message,
            }),
        )
            .into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_handler_error_mapping_preserves_matcher_retryability() {
        // Exact migrate conversion; this does not simulate runtime saturation.
        for code in [
            "release_term_busy",
            "release_term_timeout",
            "release_term_worker_failed",
            "release_term_state_changed",
        ] {
            assert_eq!(
                ApiError::from(snapshots::ImportError(code))
                    .into_response()
                    .status(),
                StatusCode::SERVICE_UNAVAILABLE
            );
        }
        for code in [
            "release_term_invalid_syntax",
            "release_term_unsupported_dialect",
            "release_term_limit_exceeded",
            "invalid snapshot",
        ] {
            assert_eq!(
                ApiError::from(snapshots::ImportError(code))
                    .into_response()
                    .status(),
                StatusCode::BAD_REQUEST
            );
        }
    }

    #[tokio::test]
    async fn snapshot_handler_previews_then_applies_uploaded_core_library() {
        let directory = std::env::temp_dir().join(format!("hrrdarr-upload-{}", Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let source_path = directory.join("backup.db");
        let source = libsql::Builder::new_local(&source_path)
            .build()
            .await
            .unwrap();
        source.connect().unwrap().execute_batch(r#"
            CREATE TABLE VersionInfo(Version INTEGER); INSERT INTO VersionInfo VALUES(233);
            CREATE TABLE Series(Id INTEGER,TvdbId INTEGER,Title TEXT,Year INTEGER,Path TEXT,Monitored INTEGER,Seasons TEXT);
            INSERT INTO Series VALUES(1,100,'Upload',2024,'/tv/Upload',1,'[]');
            CREATE TABLE Episodes(Id INTEGER,SeriesId INTEGER,SeasonNumber INTEGER,EpisodeNumber INTEGER,Title TEXT,Monitored INTEGER,EpisodeFileId INTEGER);
            CREATE TABLE EpisodeFiles(Id INTEGER,SeriesId INTEGER,RelativePath TEXT);
            CREATE TABLE Indexers(Id INTEGER,Name TEXT,Implementation TEXT,ConfigContract TEXT,Settings TEXT,Priority INTEGER,EnableRss INTEGER);
            INSERT INTO Indexers VALUES(1,'Imported indexer','Torznab','TorznabSettings','{"baseUrl":"https://indexer.example","apiPath":"/api","apiKey":"SNAPSHOT_SECRET","categories":[5000],"animeCategories":[],"animeStandardFormatSearch":false}',1,1);
        "#).await.unwrap();
        drop(source);
        let bytes = std::fs::read(&source_path).unwrap();
        let db = Database::open_local(directory.join("destination.db"))
            .await
            .unwrap();
        let state = Arc::new(AppState {
            metadata: Arc::new(hrrdarr::metadata::MetadataClient::new().unwrap()),
            db: Arc::new(db),
            provider_key: None,
            recovery_key: None,
            script_allowlist: Vec::new(),
        });
        // While an import holds admission, a concurrent upload is refused before its body
        // is buffered, and the slot releases afterwards.
        let held = snapshots::try_admit().expect("admission");
        assert_eq!(
            migrate(
                State(state.clone()),
                Query(SnapshotOptions {
                    application: snapshots::Application::Sonarr,
                    dry_run: true,
                    import_providers: false,
                    allow_unmapped_providers: false,
                }),
                axum::extract::Request::builder()
                    .body(axum::body::Body::from(axum::body::Bytes::from_static(
                        b"not a database",
                    )))
                    .unwrap()
            )
            .await
            .unwrap_err()
            .status,
            StatusCode::CONFLICT
        );
        drop(held);
        // Retain malformed snapshot rejection independently of the replaced import503 check.
        assert_eq!(
            migrate(
                State(state.clone()),
                Query(SnapshotOptions {
                    application: snapshots::Application::Sonarr,
                    dry_run: true,
                    import_providers: false,
                    allow_unmapped_providers: false,
                }),
                axum::extract::Request::builder()
                    .body(axum::body::Body::from(axum::body::Bytes::from_static(
                        b"not a database",
                    )))
                    .unwrap()
            )
            .await
            .unwrap_err()
            .status,
            StatusCode::BAD_REQUEST
        );
        // The opt-in only qualifies provider reconstruction; alone it is a malformed request.
        assert_eq!(
            migrate(
                State(state.clone()),
                Query(SnapshotOptions {
                    application: snapshots::Application::Sonarr,
                    dry_run: true,
                    import_providers: false,
                    allow_unmapped_providers: true,
                }),
                axum::extract::Request::builder()
                    .body(axum::body::Body::from(bytes.clone()))
                    .unwrap(),
            )
            .await
            .unwrap_err()
            .status,
            StatusCode::BAD_REQUEST
        );
        for dry_run in [true, false] {
            let response = migrate(
                State(state.clone()),
                Query(SnapshotOptions {
                    application: snapshots::Application::Sonarr,
                    dry_run,
                    import_providers: false,
                    allow_unmapped_providers: false,
                }),
                axum::extract::Request::builder()
                    .body(axum::body::Body::from(bytes.clone()))
                    .unwrap(),
            )
            .await
            .unwrap()
            .0;
            assert_eq!(response.applied, !dry_run);
            assert_eq!(response.mapped, 2); // The series and its optional settings sidecar map independently.
            // The legacy series route is exercised over HTTP in tests/library_api.rs.
            let count = state
                .db
                .connect()
                .await
                .unwrap()
                .query("SELECT count(*) FROM series", ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap();
            assert_eq!(count, i64::from(!dry_run));
        }
        let missing_key = migrate(
            State(state.clone()),
            Query(SnapshotOptions {
                application: snapshots::Application::Sonarr,
                dry_run: false,
                import_providers: true,
                allow_unmapped_providers: false,
            }),
            axum::extract::Request::builder()
                .body(axum::body::Body::from(bytes.clone()))
                .unwrap(),
        )
        .await
        .unwrap_err();
        assert_eq!(missing_key.status, StatusCode::BAD_REQUEST);
        assert!(!missing_key.message.contains("SNAPSHOT_SECRET"));
        let keyed_state = Arc::new(AppState {
            metadata: Arc::new(hrrdarr::metadata::MetadataClient::new().unwrap()),
            db: state.db.clone(),
            provider_key: Some(Arc::new(
                hrrdarr::providers::CredentialKey::from_hex(&"ab".repeat(32)).unwrap(),
            )),
            recovery_key: Some(Arc::new(
                hrrdarr::backup::RecoveryKeyMaterial::from_hex(&"ab".repeat(32)).unwrap(),
            )),
            script_allowlist: Vec::new(),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = router(keyed_state);
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap();
        for (query, expected_status, expected_providers) in [
            ("application=sonarr&dry_run=false", 200, 0),
            ("application=sonarr&import_providers=invalid", 400, 0),
            ("application=sonarr&import_providers=true", 200, 0),
            (
                "application=sonarr&import_providers=true&dry_run=false",
                200,
                1,
            ),
            (
                "application=sonarr&import_providers=true&dry_run=false",
                200,
                1,
            ),
        ] {
            let response = client
                .post(format!("http://{address}/api/v1/migrations?{query}"))
                .header("Content-Type", "application/octet-stream")
                .body(bytes.clone())
                .send()
                .await
                .unwrap();
            assert_eq!(response.status().as_u16(), expected_status, "{query}");
            assert!(!response.text().await.unwrap().contains("SNAPSHOT_SECRET"));
            let conn = state.db.connect().await.unwrap();
            let row = conn
                .query(
                    "SELECT count(*), coalesce(sum(enabled),0) FROM providers",
                    (),
                )
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.get::<i64>(0).unwrap(), expected_providers);
            assert_eq!(row.get::<i64>(1).unwrap(), 0);
        }
        server.abort();
        let _ = server.await;
        assert_eq!(bytes, std::fs::read(source_path).unwrap());
        drop(state);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn production_router_merges_import_routes() {
        // Execution is now covered through real scratch-media HTTP tests in import_api.rs,
        // replacing the former assertion that every execute request returns 503.
        let directory = std::env::temp_dir().join(format!("hrrdarr-routes-{}", Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let state = Arc::new(AppState {
            metadata: Arc::new(hrrdarr::metadata::MetadataClient::new().unwrap()),
            db: Arc::new(Database::open_local(directory.join("db")).await.unwrap()),
            provider_key: None,
            recovery_key: None,
            script_allowlist: Vec::new(),
        });
        let _routes = router(state.clone());
        drop(_routes);
        drop(state);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
