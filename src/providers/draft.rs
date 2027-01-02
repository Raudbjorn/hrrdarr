//! Test proposed settings without saving configuration or observations.
use super::*;
use std::{sync::LazyLock, time::Duration};
use tokio::sync::Semaphore;

// ponytail: Fixed admission bounds drafts until the command scheduler owns interactive test work.
pub(super) static DRAFT_GATE: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(4));
#[cfg(test)]
pub(super) static DRAFT_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
pub(super) const PREFLIGHT_TIMEOUT: Duration = Duration::from_secs(5);
#[derive(Clone, Copy, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ProviderDraftSource {
    pub id: Uuid,
    pub revision: i64,
}
#[derive(Clone, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ProviderDraftInput {
    #[serde(deserialize_with = "required_nullable")]
    pub source: Option<ProviderDraftSource>,
    pub config: ProviderInput,
}
#[derive(Serialize, ts_rs::TS)]
pub struct ProviderDraftResult {
    pub unresolved_folders: Vec<(MediaDomain, Option<String>)>,
    pub source: Option<ProviderDraftSource>,
    pub tested_at: i64,
    pub result: ProviderTestOutcome,
}
pub(super) struct Prepared {
    pub(super) source: Option<Provider>,
    pub(super) credentials: Option<Credentials>,
}
async fn prepare(context: &Context, input: &mut ProviderDraftInput) -> Result<Prepared> {
    validate(&input.config)?;
    context.limit_probe(&mut input.config.settings)?;
    let settings = &input.config.settings;
    if let ProviderSettings::Torznab { tv, movies, .. }
    | ProviderSettings::Newznab { tv, movies, .. } = settings
        && (tv.as_ref().is_some_and(|s| s.download_client_id.is_some())
            || movies
                .as_ref()
                .is_some_and(|s| s.download_client_id.is_some()))
    {
        let conn = context.db.connect().await?;
        validate_client_bindings(&conn, settings).await?;
    }
    resolve(
        context,
        input.source,
        settings.implementation(),
        settings.endpoint(),
        &mut input.config.credentials,
    )
    .await
}
pub(super) async fn load_source(
    context: &Context,
    binding: Option<ProviderDraftSource>,
    implementation: &str,
) -> Result<Option<(Provider, Option<Vec<u8>>)>> {
    if let Some(binding) = binding {
        if !(1..=9007199254740991).contains(&binding.revision) {
            return Err(bad());
        }
        let conn = context.db.connect().await?;
        let tx = conn.transaction().await?;
        let result = read(&tx, &binding.id.to_string()).await;
        let (provider, bytes) = finish(tx, result).await?;
        if provider.revision != binding.revision
            || provider.settings.implementation() != implementation
        {
            return Err(conflict());
        }
        Ok(Some((provider, bytes)))
    } else {
        Ok(None)
    }
}
pub(super) async fn resolve(
    context: &Context,
    binding: Option<ProviderDraftSource>,
    implementation: &str,
    endpoint: &str,
    change: &mut Change<Credentials>,
) -> Result<Prepared> {
    let source = load_source(context, binding, implementation).await?;
    let credentials = match std::mem::replace(change, Change::Missing) {
        Change::Missing => match &source {
            Some((provider, bytes)) => {
                // Bind the entire inherited bundle to the exact destination, including its path.
                if bytes.is_some() && provider.settings.endpoint() != endpoint {
                    return Err(Error::Plain(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "provider_credential_binding",
                        "Supply explicit draft credentials when changing the endpoint",
                    ));
                }
                unlock(context, provider, bytes.clone())?
            }
            None => None,
        },
        Change::Value(credentials) => Some(credentials),
        Change::Null => None,
    };
    Ok(Prepared {
        source: source.map(|(provider, _)| provider),
        credentials,
    })
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DraftQuery {}
pub(super) async fn test(
    State(context): State<Context>,
    query: std::result::Result<Query<DraftQuery>, QueryRejection>,
    input: std::result::Result<Json<ProviderDraftInput>, JsonRejection>,
) -> Result<Json<ProviderDraftResult>> {
    query.map_err(|_| bad())?;
    let input = input.map_err(|_| bad())?.0;
    execute(context, input).await
}
pub(crate) async fn execute(
    context: Context,
    input: ProviderDraftInput,
) -> Result<Json<ProviderDraftResult>> {
    let inherited_timeout = match (&input.config.http_timeout_seconds, &input.source) {
        (Change::Missing, Some(src)) => tokio::time::timeout(PREFLIGHT_TIMEOUT, async {
            let conn = context.db.connect().await.ok()?;
            let row = conn
                .query(
                    "SELECT timeout_seconds FROM provider_http_options WHERE provider_id=?",
                    [src.id.to_string()],
                )
                .await
                .ok()?
                .next()
                .await
                .ok()??;
            row.get::<i64>(0).ok().and_then(|v| u16::try_from(v).ok())
        })
        .await
        .ok()
        .flatten(),
        _ => None,
    };
    // Includes preflight and the operation deadline; expands when a provider sets a longer HTTP timeout.
    let budget = input
        .config
        .resolved_http_timeout_seconds(inherited_timeout)
        .map(|s| Duration::from_secs(u64::from(s).saturating_mul(2) + 15))
        .unwrap_or_else(|| Duration::from_secs(35));
    execute_for(context, input, budget).await
}
async fn execute_for(
    context: Context,
    input: ProviderDraftInput,
    budget: Duration,
) -> Result<Json<ProviderDraftResult>> {
    tokio::time::timeout(budget, execute_inner(context, input))
        .await
        .map_err(|_| http_error(http::HttpError::Timeout).0)?
}
async fn execute_inner(
    context: Context,
    mut input: ProviderDraftInput,
) -> Result<Json<ProviderDraftResult>> {
    let _permit = DRAFT_GATE
        .try_acquire()
        .map_err(|_| http_error(http::HttpError::Busy).0)?;
    let prepared = tokio::time::timeout(PREFLIGHT_TIMEOUT, prepare(&context, &mut input))
        .await
        .map_err(|_| http_error(http::HttpError::Timeout).0)??;
    let transport = context
        .transport
        .as_ref()
        .as_ref()
        .map_err(|e| http_error(*e).0)?;
    // The source lane retains saved-provider concurrency/cooldown. New drafts use internal IDs only and remain globally bounded.
    let existing_timeout = prepared
        .source
        .as_ref()
        .and_then(|provider| provider.http_timeout_seconds);
    let mut operation = transport
        .operation(
            prepared
                .source
                .as_ref()
                .map_or_else(Uuid::new_v4, |provider| provider.id),
        )
        .map_err(|e| http_error(e).0)?
        .with_timeout(input.config.http_timeout(existing_timeout));
    // A multi-request probe may outlive its source. Fence the next send, not just the result.
    if let Some(provider) = &prepared.source {
        operation.guard_revision(&context.db, provider, None);
    }
    let work = async {
        let result = probe(&operation, &input.config.settings, &prepared.credentials).await;
        // Revision checks apply to completed protocol failures as well as successes; no observation is written.
        if let Some(provider) = &prepared.source {
            current_revision(&context.db, provider).await?;
        }
        operation.ensure_active().map_err(|e| http_error(e).0)?;
        let result = result.map_err(|(error, _)| error)?;
        let tested_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| corrupt())?
            .as_secs()
            .try_into()
            .map_err(|_| corrupt())?;
        bounded(ProviderDraftResult {
            unresolved_folders: unresolved_folders(&context.db, &input.config.settings, &result)
                .await?,
            source: input.source,
            tested_at,
            result,
        })
    };
    tokio::time::timeout_at(operation.deadline(), work)
        .await
        .map_err(|_| http_error(http::HttpError::Timeout).0)?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn cancelled_and_timed_out_drafts_release_admission_without_writes() {
        let _isolation = DRAFT_TEST_LOCK.lock().await;
        let path = std::env::temp_dir().join(format!("hrrdarr-draft-cancel-{}", Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        let db = Arc::new(Database::open_local(path.join("db")).await.unwrap());
        let started = Arc::new(Semaphore::new(0));
        let release = Arc::new(Semaphore::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback({
            let started = started.clone();
            let release = release.clone();
            move || {
                let started = started.clone();
                let release = release.clone();
                async move {
                    started.add_permits(1);
                    let permit = release.acquire().await.unwrap();
                    permit.forget();
                    "2.8.3"
                }
            }
        });
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let context = Context {
            mounted_domain: None,
            backoff_started: std::time::Instant::now(),
            selection_cursor: Arc::new(std::sync::Mutex::new([None, None])),
            db: db.clone(),
            key: None,
            transport: Arc::new(http::HttpClient::new()),
            push_host_policy: Arc::new(http::PushHostPolicy::default()),
        };
        let input = || {
            serde_json::from_value::<ProviderDraftInput>(serde_json::json!({"source":null,"config":{"name":"draft","enabled":false,"priority":1,"settings":{"implementation":"qbittorrent","endpoint":endpoint,"tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":null}}})).unwrap()
        };
        let mut tasks = Vec::new();
        for _ in 0..4 {
            tasks.push(tokio::spawn(execute(context.clone(), input())));
        }
        let permits = tokio::time::timeout(Duration::from_secs(3), started.acquire_many(4))
            .await
            .unwrap()
            .unwrap();
        permits.forget();
        assert!(matches!(
            execute(context.clone(), input()).await,
            Err(Error::Plain(StatusCode::TOO_MANY_REQUESTS, _, _))
        ));
        for task in tasks {
            task.abort();
            assert!(matches!(task.await,Err(error) if error.is_cancelled()));
        }
        assert_eq!(DRAFT_GATE.available_permits(), 4);
        let result = execute_for(context.clone(), input(), Duration::from_millis(200)).await;
        assert!(matches!(
            result,
            Err(Error::Plain(StatusCode::GATEWAY_TIMEOUT, _, _))
        ));
        assert_eq!(DRAFT_GATE.available_permits(), 4);
        let conn = db.connect().await.unwrap();
        for table in ["providers", "provider_tests"] {
            assert_eq!(
                conn.query(&format!("SELECT count(*) FROM {table}"), ())
                    .await
                    .unwrap()
                    .next()
                    .await
                    .unwrap()
                    .unwrap()
                    .get::<i64>(0)
                    .unwrap(),
                0
            );
        }
        release.add_permits(16);
        server.abort();
        let _ = server.await;
        drop(conn);
        drop(context);
        drop(db);
        std::fs::remove_dir_all(path).unwrap();
    }
}
