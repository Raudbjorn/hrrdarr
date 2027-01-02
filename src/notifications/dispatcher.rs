//! Outbox fan-out and delivery. At-least-once: a delivery is claimed with a lease, resolved after
//! the send, and re-claimable if the process dies in between. Retries back off per delivery; a
//! permanent failure or exhausted attempts parks it as `failed` and never blocks other targets.
//! A multi-request delivery records each acknowledged request, so a retry re-sends only the rest.
//! Deliveries of a disabled notification are held, not failed, and resume when it is re-enabled.
//! Likewise a custom-script delivery whose path this process's allowlist does not list is held,
//! not failed: a process started with the path listed delivers it.
mod library_queue;
use super::{
    authorization,
    catalog::{self, Build, Config},
    events::{self, EventKind, EventRow, Message, Scope},
    model::{DomainTestResult, Notification, TestStatus},
    script,
    store::{Runtime, Store},
    transport::{SendError, Transport},
};
use crate::{api::MediaDomain, db::Database, providers::CredentialKey};
use libsql::{Connection, params};
use serde_json::Value;
use std::{collections::BTreeSet, sync::Arc, time::Duration};
use tokio::sync::{Notify, Semaphore};
use tokio::time::Instant;

pub const POLL_INTERVAL: Duration = Duration::from_secs(2);
const FAN_OUT_BATCH: i64 = 64;
const DELIVERY_BATCH: i64 = 16;
const LEASE_SECONDS: i64 = 120;
const LEASE_RENEW_INTERVAL: Duration = Duration::from_secs(30);
const LEASE_RENEW_TIMEOUT: Duration = Duration::from_secs(10);
pub const MAX_ATTEMPTS: i64 = 5;
const BACKOFF_BASE_SECONDS: i64 = 30;
const BACKOFF_CAP_SECONDS: i64 = 6 * 60 * 60;
const MAX_CONCURRENT_DELIVERIES: usize = 4;
const MAX_CONCURRENT_SCRIPTS: usize = 2;
/// Notification tests running at once across every test endpoint.
const MAX_CONCURRENT_TESTS: usize = 4;
/// One domain's synthetic send: the 30 s script timeout plus spawn and permit slack.
const TEST_DOMAIN_TIMEOUT: Duration = Duration::from_secs(40);
/// One notification's test, both domains concurrently, including the wait for a test slot. Kept
/// below the client's 60 s timeout for single and draft tests.
pub const TEST_DEADLINE: Duration = Duration::from_secs(45);
/// `/testall` as a whole. Kept below the client's 120 s timeout.
pub const TEST_ALL_DEADLINE: Duration = Duration::from_secs(90);

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}
/// 30s, 2m, 8m, 32m, ... capped at 6h; a server-supplied Retry-After may lengthen it.
pub fn backoff_seconds(attempts: i64) -> i64 {
    let exp = u32::try_from(attempts.saturating_sub(1))
        .unwrap_or(0)
        .min(10);
    BACKOFF_BASE_SECONDS
        .saturating_mul(4i64.saturating_pow(exp))
        .min(BACKOFF_CAP_SECONDS)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliveryError {
    pub code: &'static str,
    pub retryable: bool,
    pub retry_after: Option<u32>,
}
impl From<SendError> for DeliveryError {
    fn from(e: SendError) -> Self {
        Self {
            code: e.code(),
            retryable: e.retryable(),
            retry_after: e.retry_after_seconds(),
        }
    }
}
impl From<script::ScriptError> for DeliveryError {
    fn from(e: script::ScriptError) -> Self {
        Self {
            code: e.code(),
            retryable: false,
            retry_after: None,
        }
    }
}
/// `rt` with its access/auth token replaced by an account connection's.
fn with_token(rt: &Runtime, token: &str) -> Runtime {
    let mut secrets = rt.secrets.clone();
    let key = if rt.notification.implementation == "plex" {
        "auth_token"
    } else {
        "access_token"
    };
    secrets.insert(key.into(), token.to_owned());
    Runtime {
        notification: rt.notification.clone(),
        secrets,
    }
}
fn permanent(code: &'static str) -> DeliveryError {
    DeliveryError {
        code,
        retryable: false,
        retry_after: None,
    }
}

#[derive(Clone)]
pub struct Dispatcher {
    pub store: Arc<Store>,
    pub transport: Arc<Transport>,
    updates: Arc<library_queue::MediaServerUpdateQueue>,
    scripts: Arc<Semaphore>,
    tests: Arc<Semaphore>,
    script_allowlist: Arc<Vec<String>>,
}

/// What an attempt did with a claimed delivery.
enum Outcome {
    /// Sent, or nothing to send.
    Done,
    /// The notification is disabled; the delivery stays pending without spending an attempt.
    Held,
    /// The custom-script path is not in this process's allowlist. The delivery stays pending
    /// without spending an attempt and is marked `script_not_allowed`, which `deliver_due` skips
    /// unless the path is listed: the allowlist only changes on restart, so retrying here would
    /// only spin.
    ScriptNotAllowed,
}

/// The acknowledged requests of the delivery being attempted.
struct Progress<'a> {
    c: &'a Connection,
    claim: &'a Claim,
    sent: BTreeSet<String>,
}

struct Claim {
    id: i64,
    sequence: i64,
    notification: String,
    attempts: i64,
    owner: String,
    revision: i64,
}
impl Claim {
    async fn acquire(
        c: &Connection,
        id: i64,
        sequence: i64,
        notification: String,
        attempts: i64,
    ) -> Result<Option<Self>, libsql::Error> {
        let owner = uuid::Uuid::new_v4().to_string();
        let t = now();
        let Some(row) = c
            .query(
                "SELECT revision FROM notifications WHERE id=?",
                [notification.as_str()],
            )
            .await?
            .next()
            .await?
        else {
            return Ok(None);
        };
        let revision = row.get::<i64>(0)?;
        let changed = c.execute(
            "UPDATE notification_deliveries SET lease_until=?1,lease_owner=?2 WHERE id=?3 AND state='pending' AND next_attempt_at<=?4 AND lease_until<=?4 AND attempts=?5 AND EXISTS(SELECT 1 FROM notifications n WHERE n.id=notification_id AND n.revision=?6 AND n.enabled=1) AND NOT EXISTS(SELECT 1 FROM notification_outages o WHERE o.notification_id=notification_deliveries.notification_id AND o.media_type=notification_deliveries.media_type AND o.disabled_until>?4)",
            params![t + LEASE_SECONDS, owner.clone(), id, t, attempts,revision],
        ).await?;
        Ok((changed == 1).then_some(Self {
            id,
            sequence,
            notification,
            attempts,
            owner,
            revision,
        }))
    }

    async fn renew(&self, c: &Connection) -> Result<bool, libsql::Error> {
        let t = now();
        Ok(c.execute(
            "UPDATE notification_deliveries SET lease_until=?1 WHERE id=?2 AND lease_owner=?3 AND state='pending' AND lease_until>?4",
            params![t + LEASE_SECONDS, self.id, self.owner.clone(), t],
        ).await? == 1)
    }
}

impl Progress<'_> {
    async fn record(&mut self, part: String) -> Result<(), DeliveryError> {
        let changed = self.c.execute(
            "UPDATE notification_deliveries SET sent_parts=json_insert(sent_parts,'$[#]',?1) WHERE id=?2 AND lease_owner=?3 AND state='pending' AND lease_until>?4",
            params![part.clone(), self.claim.id, self.claim.owner.clone(), now()],
        ).await.map_err(|_| DeliveryError { code: "storage", retryable: true, retry_after: None })?;
        if changed != 1 {
            return Err(permanent("lease_lost"));
        }
        self.sent.insert(part);
        Ok(())
    }
}

impl Dispatcher {
    /// No custom script may run: the fail-closed default. The server passes the allowlist it read
    /// at startup to [`Self::new_with_script_allowlist`].
    pub fn new(db: Arc<Database>, key: Option<Arc<CredentialKey>>, transport: Transport) -> Self {
        Self::new_with_script_allowlist(db, key, transport, Vec::new())
    }

    pub fn new_with_script_allowlist(
        db: Arc<Database>,
        key: Option<Arc<CredentialKey>>,
        transport: Transport,
        script_allowlist: Vec<String>,
    ) -> Self {
        Self {
            store: Arc::new(Store { db, key }),
            transport: Arc::new(transport),
            updates: Arc::default(),
            scripts: Arc::new(Semaphore::new(MAX_CONCURRENT_SCRIPTS)),
            tests: Arc::new(Semaphore::new(MAX_CONCURRENT_TESTS)),
            script_allowlist: Arc::new(script_allowlist),
        }
    }

    pub fn script_allowlist(&self) -> &[String] {
        &self.script_allowlist
    }

    /// Whether `rt` is a custom script this process may not run. Only an unlisted path holds; an
    /// invalid path still fails, as it would on any process.
    fn script_refused(&self, rt: &Runtime) -> bool {
        let is_script = catalog::find(&rt.notification.implementation)
            .is_some_and(|implementation| matches!(implementation.build, Build::Script));
        let config = Config {
            settings: &rt.notification.settings,
            secrets: &rt.secrets,
        };
        is_script
            && script::check_allowed(config.text("path"), &self.script_allowlist)
                == Err(script::ScriptError::NotAllowed)
    }

    pub(super) async fn describe_script(&self, mut n: Notification) -> Notification {
        if n.implementation == "custom_script" {
            let path = match n.settings.get("path") {
                Some(super::model::SettingValue::Text(path)) => path.as_str(),
                _ => "",
            };
            // Never probe a caller-supplied filesystem path outside the operator's list.
            if script::check_allowed(path, &self.script_allowlist).is_err() {
                n.script_warning = Some("script_not_allowed".into());
            } else {
                let path = path.to_owned();
                let executable = tokio::task::spawn_blocking(move || {
                    use rustix::fs::{Access, AtFlags, CWD, accessat};
                    std::path::Path::new(&path).is_file()
                        && accessat(CWD, path.as_str(), Access::EXEC_OK, AtFlags::EACCESS).is_ok()
                })
                .await;
                if !matches!(executable, Ok(true)) {
                    n.script_warning = Some("script_unavailable".into());
                }
            }
        }
        n
    }

    /// Performs the I/O for one message. `Ok(false)` means the implementation had nothing to send.
    pub async fn send(&self, rt: &Runtime, msg: &Message) -> Result<bool, DeliveryError> {
        self.send_tracked(rt, msg, None).await
    }

    /// Like `send`; with `progress`, HTTP requests already acknowledged for this delivery are
    /// skipped and each newly acknowledged one is recorded before the next is sent. A request
    /// that timed out may still have arrived, so this narrows duplicates; it cannot remove them.
    ///
    /// A saved notification with an account connection sends with the connection's token, never
    /// its static one, refreshing first when due. When the service rejects a token that is not
    /// brand new, the token is refreshed once more and the unacknowledged requests are sent once
    /// again. A token that cannot be obtained fails as a stable class such as
    /// `reconnect_required`.
    async fn send_tracked(
        &self,
        rt: &Runtime,
        msg: &Message,
        mut progress: Option<Progress<'_>>,
    ) -> Result<bool, DeliveryError> {
        if !authorization::supported(&rt.notification.implementation) || rt.notification.id.is_nil()
        {
            return self.send_with(rt, msg, &mut progress).await;
        }
        // An event the destination ignores needs no token, so a connection awaiting
        // reconnection cannot fail it.
        if catalog::sends_nothing(&rt.notification.implementation, msg) {
            return Ok(false);
        }
        let id = rt.notification.id.to_string();
        let storage = |_| DeliveryError {
            code: "storage",
            retryable: true,
            retry_after: None,
        };
        let access = authorization::access(&self.store, &self.transport, &id, None)
            .await
            .map_err(storage)?;
        let Some(current) = access? else {
            return self.send_with(rt, msg, &mut progress).await;
        };
        let first = self
            .send_with(&with_token(rt, &current.token), msg, &mut progress)
            .await;
        if !matches!(
            first,
            Err(DeliveryError {
                code: "authentication",
                ..
            })
        ) {
            return first;
        }
        match authorization::access(&self.store, &self.transport, &id, Some(current.revision))
            .await
            .map_err(storage)?
        {
            Ok(Some(fresh)) if fresh.revision != current.revision => {
                self.send_with(&with_token(rt, &fresh.token), msg, &mut progress)
                    .await
            }
            Ok(_) => first,
            Err(error) => Err(error),
        }
    }

    async fn send_with(
        &self,
        rt: &Runtime,
        msg: &Message,
        progress: &mut Option<Progress<'_>>,
    ) -> Result<bool, DeliveryError> {
        let config = Config {
            settings: &rt.notification.settings,
            secrets: &rt.secrets,
        };
        enum Plan {
            Http(Vec<super::transport::Outgoing>, Option<catalog::HttpAck>),
            Plex,
            Kodi,
            Email,
            Local {
                path: String,
                args: Vec<String>,
                env: Vec<(String, String)>,
                index_update: bool,
            },
        }
        // Resolved synchronously so no fn-pointer type is held across an await point.
        let plan = {
            let implementation = catalog::find(&rt.notification.implementation)
                .ok_or_else(|| permanent("unknown_implementation"))?;
            match implementation.build {
                Build::Http(build) => Plan::Http(build(&config, msg).map_err(permanent)?, None),
                Build::CheckedHttp(build, ack) => {
                    Plan::Http(build(&config, msg).map_err(permanent)?, Some(ack))
                }
                Build::Email => Plan::Email,
                Build::Plex => Plan::Plex,
                Build::Kodi => Plan::Kodi,
                Build::Script => {
                    let path = config.text("path");
                    script::check_allowed(path, &self.script_allowlist)?;
                    Plan::Local {
                        path: path.to_owned(),
                        args: script::split_arguments(config.text("arguments"))?,
                        env: msg.env.clone(),
                        index_update: false,
                    }
                }
                Build::Synology => {
                    let Some(args) =
                        catalog::synology::arguments(&config, msg).map_err(permanent)?
                    else {
                        return Ok(false);
                    };
                    if !cfg!(target_os = "linux") {
                        return Err(permanent("unsupported_platform"));
                    }
                    let path = catalog::synology::EXECUTABLE;
                    script::check_allowed(path, &self.script_allowlist)?;
                    Plan::Local {
                        path: path.to_owned(),
                        args,
                        env: Vec::new(),
                        index_update: msg.kind != EventKind::Test,
                    }
                }
            }
        };
        let (requests, ack) = match plan {
            Plan::Http(requests, ack) => (requests, ack),
            Plan::Kodi => (
                catalog::library::kodi(&self.transport, &config, msg).await?,
                Some(catalog::library::kodi_receipt as catalog::HttpAck),
            ),
            // Rediscover sections on retry, then skip already accepted refreshes
            // using the delivery's persisted request identities below.
            Plan::Plex => {
                if config.opt("auth_token").is_none() {
                    return Err(permanent("missing_credentials"));
                }
                let requests = catalog::plex(&self.transport, &config, msg).await?;
                if msg.kind == EventKind::Test {
                    return Ok(!requests.is_empty());
                }
                (requests, None)
            }
            Plan::Email => return catalog::email::send(&config, msg).await,
            Plan::Local {
                path,
                args,
                env,
                index_update,
            } => {
                // Authorization precedes the semaphore. The worker checks the
                // same allowance again before touching the filesystem.
                let allowlist = self.script_allowlist.clone();
                let permit = self
                    .scripts
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(|_| permanent("script_unavailable"))?;
                // The permit moves into the blocking task: a caller's timeout drops this future
                // but cannot stop the script, so the slot stays taken until the script exits.
                let output = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    script::run_argv(&path, &args, &env, &allowlist)
                })
                .await
                .map_err(|_| permanent("script_failed"))?
                .map_err(DeliveryError::from)?;
                // DSM can report failures as text even when it exits zero.
                if index_update && (!output.stderr.is_empty() || !output.stdout.is_empty()) {
                    return Err(permanent("script_failed"));
                }
                return Ok(true);
            }
        };
        if requests.is_empty() {
            return Ok(false);
        }
        for request in &requests {
            let part = progress
                .as_ref()
                .map(|_| request.part_id(self.store.key.as_deref()));
            if let (Some(progress), Some(part)) = (&progress, &part)
                && progress.sent.contains(part)
            {
                continue;
            }
            self.updates
                .dispatch(rt, msg, request, self.store.key.as_deref(), async {
                    if let Some(accepted) = ack {
                        // Use strict overflow rejection for receipts. Generic status-only
                        // responses can be discarded once their smaller limit is reached.
                        const MAX_RECEIPT_BYTES: usize = 128 * 1024;
                        let response = self
                            .transport
                            .send_limited(request, MAX_RECEIPT_BYTES)
                            .await?;
                        let body = serde_json::from_slice(&response.body)
                            .map_err(|_| permanent("invalid_receipt"))?;
                        accepted(&config, msg, request, &body).map_err(permanent)?;
                    } else {
                        self.transport.send(request).await?;
                    }
                    Ok(())
                })
                .await?;
            if let (Some(progress), Some(part)) = (progress.as_mut(), part) {
                progress.record(part).await?;
            }
        }
        Ok(true)
    }

    /// Sends a synthetic Test event for every configured domain of a runtime definition, within
    /// `TEST_DEADLINE`.
    pub async fn test(&self, rt: &Runtime) -> Vec<DomainTestResult> {
        self.test_until(rt, Instant::now() + TEST_DEADLINE).await
    }

    /// Tests both configured domains concurrently once a test slot is free. Anything unfinished at
    /// `deadline` reports `timeout`; a send cut off there may still have been delivered.
    pub async fn test_until(&self, rt: &Runtime, deadline: Instant) -> Vec<DomainTestResult> {
        let domains = configured_domains(&rt.notification);
        let run = async {
            let _permit = self.tests.acquire().await.ok()?;
            let domain = |on: bool, domain| async move {
                if on {
                    Some(self.test_domain(rt, domain).await)
                } else {
                    None
                }
            };
            let (tv, movies) = tokio::join!(
                domain(domains.contains(&MediaDomain::Tv), MediaDomain::Tv),
                domain(domains.contains(&MediaDomain::Movies), MediaDomain::Movies),
            );
            Some(tv.into_iter().chain(movies).collect::<Vec<_>>())
        };
        match tokio::time::timeout_at(deadline, run).await {
            Ok(Some(results)) => results,
            Ok(None) => failed_tests(&domains, "test_unavailable"),
            Err(_) => failed_tests(&domains, "timeout"),
        }
    }

    async fn test_domain(&self, rt: &Runtime, domain: MediaDomain) -> DomainTestResult {
        let msg = events::test_message(domain);
        let (status, error) =
            match tokio::time::timeout(TEST_DOMAIN_TIMEOUT, self.send(rt, &msg)).await {
                Ok(Ok(true)) => (TestStatus::Delivered, None),
                Ok(Ok(false)) => (TestStatus::Skipped, None),
                Ok(Err(e)) => (TestStatus::Failed, Some(e.code.to_owned())),
                Err(_) => (TestStatus::Failed, Some("timeout".into())),
            };
        DomainTestResult {
            media_type: domain,
            status,
            error,
        }
    }

    /// Turns unprocessed events into per-notification delivery rows.
    pub async fn fan_out(&self) -> Result<usize, libsql::Error> {
        let c = self.store.db.connect().await?;
        let mut pending = Vec::new();
        {
            let mut rows = c
                .query(
                    &format!("SELECT sequence,{},scope,subject_id,payload_json,tag_ids_json FROM notification_events e WHERE fanned_out=0 ORDER BY sequence LIMIT ?",events::completion::EVENT_KIND_SQL),
                    [FAN_OUT_BATCH],
                )
                .await?;
            while let Some(r) = rows.next().await? {
                let kind = EventKind::parse(&r.get::<String>(1)?);
                let scope = Scope::parse(&r.get::<String>(2)?);
                let payload: Option<Value> = serde_json::from_str(&r.get::<String>(4)?).ok();
                let tags: Option<Vec<i64>> = r
                    .get::<Option<String>>(5)?
                    .and_then(|t| serde_json::from_str(&t).ok());
                pending.push((
                    r.get::<i64>(0)?,
                    kind.zip(scope)
                        .zip(payload)
                        .map(|((kind, scope), payload)| EventRow {
                            sequence: 0,
                            kind,
                            scope,
                            subject_id: r.get::<Option<i64>>(3).ok().flatten(),
                            payload,
                            tag_ids: tags,
                        }),
                ));
            }
        }
        let mut created = 0;
        for (sequence, event) in pending {
            let targets = match event {
                Some(mut event) => {
                    event.sequence = sequence;
                    matching(&c, &event).await?
                }
                None => Vec::new(), // unreadable row: mark processed rather than loop on it
            };
            let tx = c
                .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
                .await?;
            let t = now();
            for (id, domain) in &targets {
                created += tx
                    .execute(
                        "INSERT OR IGNORE INTO notification_deliveries(event_sequence,notification_id,media_type,next_attempt_at,created_at) VALUES(?,?,?,?,?)",
                        params![sequence, id.clone(), Scope::Domain(*domain).as_str(), t, t],
                    )
                    .await? as usize;
            }
            tx.execute(
                "UPDATE notification_events SET fanned_out=1 WHERE sequence=?",
                [sequence],
            )
            .await?;
            tx.commit().await?;
        }
        if created > 0 {
            tracing::debug!(
                target: "hrrdarr::notifications",
                method = "fan_out",
                deliveries_created = created as u64,
                "notification deliveries fanned out"
            );
        }
        Ok(created)
    }

    /// Claims and attempts due deliveries; returns how many were resolved or rescheduled.
    pub async fn deliver_due(&self) -> Result<usize, libsql::Error> {
        let c = self.store.db.connect().await?;
        let t = now();
        // Held script deliveries are skipped, as disabled notifications are, unless this process
        // lists the path; so they neither spin nor fill the batch ahead of other deliveries.
        // `IS`, not `=`: with a NULL last_error, `NOT (NULL AND ...)` would skip every row.
        // Trakt writes are collection adds and removals, and Synology index updates add, remove
        // and rescan folders, so for both one notification's deliveries in a domain go out in
        // event order: a later one waits while an earlier one (including its retries) is
        // pending, so a retried add never lands after the removal that followed it (or a retried
        // folder removal after a later re-index of that folder).
        let allowlist =
            serde_json::to_string(&*self.script_allowlist).expect("a list of strings serializes");
        let mut claimed = Vec::new();
        {
            let mut rows = c
                .query(
                    "SELECT d.id,d.event_sequence,d.notification_id,d.attempts FROM notification_deliveries d JOIN notifications n ON n.id=d.notification_id WHERE d.state='pending' AND d.next_attempt_at<=?1 AND d.lease_until<=?1 AND n.enabled=1 AND NOT EXISTS(SELECT 1 FROM notification_outages o WHERE o.notification_id=d.notification_id AND o.media_type=d.media_type AND o.disabled_until>?1) AND NOT (d.last_error IS 'script_not_allowed' AND CASE WHEN n.implementation='synology_indexer' THEN ?4 ELSE coalesce(json_extract(n.settings_json,'$.path'),'') END NOT IN (SELECT value FROM json_each(?3))) AND NOT (n.implementation IN ('trakt','synology_indexer') AND EXISTS(SELECT 1 FROM notification_deliveries p WHERE p.notification_id=d.notification_id AND p.media_type=d.media_type AND p.state='pending' AND p.event_sequence<d.event_sequence)) ORDER BY d.next_attempt_at,d.id LIMIT ?2",
                    params![t, DELIVERY_BATCH, allowlist,catalog::synology::EXECUTABLE],
                )
                .await?;
            while let Some(r) = rows.next().await? {
                claimed.push((
                    r.get::<i64>(0)?,
                    r.get::<i64>(1)?,
                    r.get::<String>(2)?,
                    r.get::<i64>(3)?,
                ));
            }
        }
        let gate = Arc::new(Semaphore::new(MAX_CONCURRENT_DELIVERIES));
        let mut tasks = tokio::task::JoinSet::new();
        for (id, sequence, notification, attempts) in claimed {
            let Some(claim) = Claim::acquire(&c, id, sequence, notification, attempts).await?
            else {
                continue;
            };
            let this = self.clone();
            let gate = gate.clone();
            tasks.spawn(async move { this.attempt(&claim, &gate, LEASE_RENEW_INTERVAL).await });
        }
        let mut done = 0;
        while let Some(result) = tasks.join_next().await {
            match result {
                Ok(Ok(true)) => done += 1,
                Ok(Err(e)) => eprintln!(
                    "event=notification_attempt_error kind={:?}",
                    std::mem::discriminant(&e)
                ),
                Err(_) => eprintln!("event=notification_attempt_error kind=task_failed"),
                Ok(Ok(false)) => (),
            }
        }
        Ok(done)
    }

    async fn attempt(
        &self,
        claim: &Claim,
        gate: &Semaphore,
        renew_every: Duration,
    ) -> Result<bool, libsql::Error> {
        let c = self.store.db.connect().await?;
        let work = async {
            let _permit = gate
                .acquire()
                .await
                .map_err(|_| permanent("delivery_unavailable"))?;
            self.prepare_and_send(&c, claim).await
        };
        tokio::pin!(work);
        let mut heartbeat = tokio::time::interval(renew_every);
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let outcome = loop {
            tokio::select! {
                biased;
                // The immediate first tick checks ownership before waiting for a delivery slot.
                _ = heartbeat.tick() => {
                    match tokio::time::timeout(LEASE_RENEW_TIMEOUT, claim.renew(&c)).await {
                        Ok(Ok(true)) => (),
                        Ok(Err(e)) => return Err(e),
                        result => {
                            let reason = if result.is_err() { "renewal_timeout" } else { "lease_lost" };
                            eprintln!("event=notification_attempt_stopped delivery={} reason={reason}", claim.id);
                            return Ok(false);
                        }
                    }
                }
                outcome = &mut work => break outcome,
            }
        };
        self.settle(&c, claim, outcome).await
    }

    async fn settle(
        &self,
        c: &Connection,
        claim: &Claim,
        outcome: Result<Outcome, DeliveryError>,
    ) -> Result<bool, libsql::Error> {
        // A stale lease or a destination edited during I/O cannot change provider health.
        // Never hold a transaction across the send, including heartbeats.
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await?;
        let c = &tx;
        let attempts = claim.attempts + 1;
        let retry_after = outcome
            .as_ref()
            .err()
            .and_then(|e| e.retry_after)
            .unwrap_or_default();
        let t = now();
        let guard = "WHERE id=?1 AND lease_owner=?2 AND state='pending' AND lease_until>?3";
        let (changed, event, error) = match outcome {
            Ok(Outcome::Held) => (
                c.execute(
                    &format!("UPDATE notification_deliveries SET lease_until=0,lease_owner=NULL {guard}"),
                    params![claim.id, claim.owner.clone(), t],
                ).await?,
                "held",
                "notification_disabled",
            ),
            Ok(Outcome::ScriptNotAllowed) => (
                c.execute(
                    &format!("UPDATE notification_deliveries SET lease_until=0,lease_owner=NULL,last_error='script_not_allowed' {guard}"),
                    params![claim.id, claim.owner.clone(), t],
                ).await?,
                "held",
                "script_not_allowed",
            ),
            Ok(Outcome::Done) => (
                c.execute(
                    &format!("UPDATE notification_deliveries SET state='delivered',attempts=?4,completed_at=?3,lease_until=0,lease_owner=NULL,last_error=NULL {guard}"),
                    params![claim.id, claim.owner.clone(), t, attempts],
                ).await?,
                "delivered",
                "none",
            ),
            Err(e) if e.retryable && attempts < MAX_ATTEMPTS => {
                let delay = backoff_seconds(attempts).max(i64::from(e.retry_after.unwrap_or(0)));
                let revision = crate::health::transport_failure(e.code).then_some(claim.revision);
                (
                    c.execute(
                        &format!("UPDATE notification_deliveries SET attempts=?4,next_attempt_at=?5,lease_until=0,lease_owner=NULL,last_error=?6,
                         outage_revision=CASE WHEN attempts=0 OR outage_revision=?7 THEN ?7 END {guard}"),
                        params![claim.id, claim.owner.clone(), t, attempts, t + delay, e.code, revision],
                    ).await?,
                    "retry",
                    e.code,
                )
            }
            Err(e) => (
                c.execute(
                    &format!("UPDATE notification_deliveries SET state='failed',attempts=?4,completed_at=?3,lease_until=0,lease_owner=NULL,last_error=?5 {guard}"),
                    params![claim.id, claim.owner.clone(), t, attempts, e.code],
                ).await?,
                "failed",
                e.code,
            ),
        };
        if changed == 1 && event == "delivered" {
            c.execute("DELETE FROM notification_outages WHERE (notification_id,media_type) IN (SELECT d.notification_id,d.media_type FROM notification_deliveries d JOIN notifications n ON n.id=d.notification_id WHERE d.id=? AND n.revision=?)",params![claim.id,claim.revision]).await?;
        } else if changed == 1
            && event == "failed"
            && attempts >= MAX_ATTEMPTS
            && crate::health::transport_failure(error)
        {
            // Health notifications must never cause their own provider outage loop.
            let until = t + backoff_seconds(attempts).max(i64::from(retry_after));
            c.execute("INSERT INTO notification_outages(notification_id,media_type,disabled_until) SELECT d.notification_id,d.media_type,? FROM notification_deliveries d JOIN notifications n ON n.id=d.notification_id JOIN notification_events e ON e.sequence=d.event_sequence JOIN notification_scopes s ON s.notification_id=n.id AND s.media_type=d.media_type WHERE d.id=? AND n.revision=? AND d.outage_revision=n.revision AND e.kind NOT IN ('health_issue','health_restored') ON CONFLICT(notification_id,media_type) DO UPDATE SET disabled_until=max(disabled_until,excluded.disabled_until)",params![until,claim.id,claim.revision]).await?;
        }
        tx.commit().await?;
        if changed == 1 {
            let count = if event == "held" {
                claim.attempts
            } else {
                attempts
            };
            eprintln!(
                "event=notification_{event} delivery={} attempts={} class={error}",
                claim.id, count
            );
            match event {
                "delivered" => tracing::info!(
                    target: "hrrdarr::notifications",
                    method = "deliver",
                    delivery_id = claim.id,
                    attempts = count,
                    "notification delivered"
                ),
                "retry" => tracing::warn!(
                    target: "hrrdarr::notifications",
                    method = "deliver",
                    delivery_id = claim.id,
                    attempts = count,
                    error_code = error,
                    "notification delivery scheduled for retry"
                ),
                "failed" => tracing::error!(
                    target: "hrrdarr::notifications",
                    method = "deliver",
                    delivery_id = claim.id,
                    attempts = count,
                    error_code = error,
                    exception = error,
                    "notification delivery failed"
                ),
                _ => tracing::debug!(
                    target: "hrrdarr::notifications",
                    method = "deliver",
                    delivery_id = claim.id,
                    reason = error,
                    "notification delivery held"
                ),
            }
        } else {
            eprintln!(
                "event=notification_attempt_stopped delivery={} reason=lease_lost",
                claim.id
            );
        }
        Ok(changed == 1)
    }

    async fn prepare_and_send(
        &self,
        c: &Connection,
        claim: &Claim,
    ) -> Result<Outcome, DeliveryError> {
        let storage = || DeliveryError {
            code: "storage",
            retryable: true,
            retry_after: None,
        };
        let rt = match self.store.runtime(c, &claim.notification).await {
            Ok(Some(rt)) => rt,
            Ok(None) => return Err(permanent("notification_removed")),
            Err(e) if e.status.is_server_error() && e.code == "notification_storage_error" => {
                return Err(storage());
            }
            Err(_) => return Err(permanent("credentials_unavailable")),
        };
        if !rt.notification.enabled {
            // Disabled after this delivery was claimed. Unclaimed ones are not selected at all.
            return Ok(Outcome::Held);
        }
        if self.script_refused(&rt) {
            return Ok(Outcome::ScriptNotAllowed);
        }
        let (domain, sent) = {
            let mut rows = c
                .query(
                    "SELECT media_type,sent_parts FROM notification_deliveries WHERE id=?1 AND lease_owner=?2 AND state='pending' AND lease_until>?3",
                    params![claim.id, claim.owner.clone(), now()],
                )
                .await
                .map_err(|_| storage())?;
            let r = rows
                .next()
                .await
                .map_err(|_| storage())?
                .ok_or_else(|| permanent("delivery_removed"))?;
            let domain = MediaDomain::parse(&r.get::<String>(0).map_err(|_| storage())?)
                .map_err(|_| permanent("delivery_invalid"))?;
            let sent: BTreeSet<String> =
                serde_json::from_str(&r.get::<String>(1).map_err(|_| storage())?)
                    .map_err(|_| permanent("delivery_invalid"))?;
            (domain, sent)
        };
        // Scoped so the cursor (and its read transaction) is closed before any network I/O: an
        // open snapshot would make the progress write below fail with SQLITE_BUSY_SNAPSHOT once
        // another delivery commits.
        let event = {
            let mut rows = c
                .query(
                    &format!("SELECT {},scope,subject_id,payload_json,tag_ids_json FROM notification_events e WHERE sequence=?",events::completion::EVENT_KIND_SQL),
                    [claim.sequence],
                )
                .await
                .map_err(|_| storage())?;
            let r = rows
                .next()
                .await
                .map_err(|_| storage())?
                .ok_or_else(|| permanent("event_discarded"))?;
            let tag_ids = r
                .get::<Option<String>>(4)
                .map_err(|_| storage())?
                .and_then(|json| serde_json::from_str(&json).ok());
            EventRow {
                sequence: claim.sequence,
                kind: EventKind::parse(&r.get::<String>(0).map_err(|_| storage())?)
                    .ok_or_else(|| permanent("event_invalid"))?,
                scope: Scope::parse(&r.get::<String>(1).map_err(|_| storage())?)
                    .ok_or_else(|| permanent("event_invalid"))?,
                subject_id: r.get(2).map_err(|_| storage())?,
                payload: serde_json::from_str(&r.get::<String>(3).map_err(|_| storage())?)
                    .map_err(|_| permanent("event_invalid"))?,
                tag_ids,
            }
        };
        // A domain event matched its own domain; a system event matched the recorded scope.
        let domain = match event.scope {
            Scope::Domain(d) => d,
            Scope::System => domain,
        };
        let mut message = events::build(c, &event, domain)
            .await
            .map_err(|_| storage())?;
        let implementation = rt.notification.implementation.as_str();
        if implementation == "discord"
            || (matches!(implementation, "telegram" | "gotify" | "pushcut")
                && matches!(
                    rt.notification.settings.get("include_tvmaze"),
                    Some(super::model::SettingValue::Bool(true))
                ))
        {
            events::enrich_push(c, &event, &mut message, implementation == "discord")
                .await
                .map_err(|_| storage())?;
        }
        if rt.notification.implementation == "synology_indexer"
            && domain == MediaDomain::Tv
            && event.kind == EventKind::Add
        {
            // The public SeriesAdd webhook intentionally omits the local folder.
            // Only this local adapter needs the path captured at insertion.
            message.paths = event.payload["path"]
                .as_str()
                .map(str::to_owned)
                .into_iter()
                .collect();
        }
        let progress = Progress { c, claim, sent };
        match self.send_tracked(&rt, &message, Some(progress)).await {
            Err(error) if error.code == "script_not_allowed" => {
                return Ok(Outcome::ScriptNotAllowed);
            }
            result => {
                result?;
            }
        }
        Ok(Outcome::Done)
    }

    /// One poll cycle.
    pub async fn tick(&self) {
        if let Err(e) = self.fan_out().await {
            eprintln!(
                "event=notification_fan_out_error kind={:?}",
                std::mem::discriminant(&e)
            );
        }
        if let Err(e) = self.deliver_due().await {
            eprintln!(
                "event=notification_deliver_error kind={:?}",
                std::mem::discriminant(&e)
            );
        }
    }
}

/// The only library whose connections hear about a System health check, or `None` for both.
/// These three were registered for one library before they moved to System (#466). Telling the
/// connections of the other one would announce an old problem as new after an upgrade.
fn health_audience(event: &EventRow) -> Option<MediaDomain> {
    if event.scope != Scope::System
        || !matches!(
            event.kind,
            EventKind::HealthIssue | EventKind::HealthRestored
        )
    {
        return None;
    }
    match event.payload.get("check_key").and_then(Value::as_str) {
        Some("release_branch" | "sqlite_version") => Some(MediaDomain::Movies),
        Some("password_reset_token") => Some(MediaDomain::Tv),
        _ => None,
    }
}

/// Notifications that should receive this event, each with the scope that matched: enabled,
/// scoped to the event domain, trigger flag set, tag scope satisfied. One entry per notification;
/// when both scopes of a system event match, TV wins.
pub async fn matching(
    c: &Connection,
    event: &EventRow,
) -> Result<Vec<(String, MediaDomain)>, libsql::Error> {
    let flag = match event.kind {
        EventKind::Grab => "on_grab",
        EventKind::Import => "on_import",
        EventKind::ImportComplete => "on_import_complete",
        EventKind::Rename => "on_rename",
        EventKind::Add => "on_add",
        EventKind::Delete => "on_delete",
        EventKind::FileDelete => "on_file_delete",
        EventKind::HealthIssue => "on_health_issue",
        EventKind::HealthRestored => "on_health_restored",
        EventKind::ApplicationUpdate => "on_application_update",
        EventKind::ManualInteraction => "on_manual_interaction",
        EventKind::Test => return Ok(Vec::new()),
    };
    let upgrade = event.payload.get("is_upgrade").and_then(Value::as_i64) == Some(1);
    let delete_for_upgrade = event.payload.get("reason").and_then(Value::as_str) == Some("Upgrade");
    // A restored transition carries the severity of the issue it clears, so both directions are
    // gated alike: a warning that was never announced is not announced as restored either.
    let warning_only = matches!(
        event.kind,
        EventKind::HealthIssue | EventKind::HealthRestored
    ) && event
        .payload
        .get("severity")
        .and_then(Value::as_i64)
        .unwrap_or(3)
        < 3;
    // `flag` comes from the closed list above.
    let sql = format!(
        "SELECT n.id,s.media_type,s.on_upgrade,s.on_file_delete_for_upgrade,s.include_health_warnings,n.implementation FROM notifications n JOIN notification_scopes s ON s.notification_id=n.id WHERE n.enabled=1 AND (?1='system' OR s.media_type=?1) AND s.{flag}=1 ORDER BY n.id,s.media_type DESC"
    );
    let mut rows = c.query(&sql, params![event.scope.as_str()]).await?;
    let mut candidates = Vec::new();
    while let Some(r) = rows.next().await? {
        candidates.push((
            r.get::<String>(0)?,
            r.get::<String>(1)?,
            r.get::<i64>(2)? == 1,
            r.get::<i64>(3)? == 1,
            r.get::<i64>(4)? == 1,
            r.get::<String>(5)?,
        ));
    }
    let live_tags: Option<BTreeSet<i64>> =
        match (event.tag_ids.as_ref(), event.scope, event.subject_id) {
            (Some(t), _, _) => Some(t.iter().copied().collect()),
            (None, Scope::Domain(domain), Some(subject)) => {
                let sql = match domain {
                    MediaDomain::Tv => "SELECT tag_id FROM series_tags WHERE series_id=?",
                    MediaDomain::Movies => "SELECT tag_id FROM movie_tags WHERE movie_id=?",
                };
                let mut set = BTreeSet::new();
                let mut rows = c.query(sql, [subject]).await?;
                while let Some(r) = rows.next().await? {
                    set.insert(r.get::<i64>(0)?);
                }
                Some(set)
            }
            _ => None,
        };
    let audience = health_audience(event);
    let mut out: Vec<(String, MediaDomain)> = Vec::new();
    for (id, media, on_upgrade, on_delete_upgrade, warnings, implementation) in candidates {
        if out.iter().any(|(seen, _)| *seen == id) {
            continue;
        }
        let domain = MediaDomain::parse(&media).map_err(|_| libsql::Error::InvalidColumnType)?;
        if audience.is_some_and(|only| only != domain) {
            continue;
        }
        // A trigger saved before the event table existed must not deliver an event the
        // implementation drops; another scope of the same notification may still match.
        if !super::catalog::supports(&implementation, domain, event.kind) {
            continue;
        }
        if upgrade && !on_upgrade {
            continue;
        }
        if delete_for_upgrade && event.kind == EventKind::FileDelete && !on_delete_upgrade {
            continue;
        }
        if warning_only && !warnings {
            continue;
        }
        if let (Some(tags), Some(_)) = (&live_tags, event.subject_id) {
            let mut rows = c
                .query(
                    "SELECT tag_id FROM notification_tags WHERE notification_id=? AND media_type=?",
                    params![id.clone(), media.clone()],
                )
                .await?;
            let mut wanted = BTreeSet::new();
            while let Some(r) = rows.next().await? {
                wanted.insert(r.get::<i64>(0)?);
            }
            if !wanted.is_empty() && wanted.is_disjoint(tags) {
                continue;
            }
        }
        out.push((id, domain));
    }
    Ok(out)
}

fn configured_domains(n: &Notification) -> Vec<MediaDomain> {
    let mut out = Vec::new();
    if n.tv.is_some() {
        out.push(MediaDomain::Tv);
    }
    if n.movies.is_some() {
        out.push(MediaDomain::Movies);
    }
    out
}

/// Every configured domain reported as failed with `code`.
fn failed_tests(domains: &[MediaDomain], code: &str) -> Vec<DomainTestResult> {
    domains
        .iter()
        .map(|&media_type| DomainTestResult {
            media_type,
            status: TestStatus::Failed,
            error: Some(code.to_owned()),
        })
        .collect()
}

/// Every configured domain of a notification reported as failed with `code`.
pub fn failed_notification_tests(n: &Notification, code: &str) -> Vec<DomainTestResult> {
    failed_tests(&configured_domains(n), code)
}

pub struct Handle {
    stop: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}
impl Handle {
    pub async fn shutdown(self) {
        self.stop.notify_waiters();
        self.stop.notify_one();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.task).await;
    }
}

/// Starts the polling worker. Several processes may share one database: fan-out is idempotent and
/// a delivery is claimed under a lease.
pub fn start(dispatcher: Dispatcher) -> Handle {
    let stop = Arc::new(Notify::new());
    let signal = stop.clone();
    let task = tokio::spawn(async move {
        loop {
            dispatcher.tick().await;
            tokio::select! {
                _ = tokio::time::sleep(POLL_INTERVAL) => {}
                _ = signal.notified() => break,
            }
        }
    });
    Handle { stop, task }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, extract::State, routing::post};
    use serde_json::json;
    use tokio::sync::{mpsc, oneshot};

    struct Fixture {
        dir: std::path::PathBuf,
        dispatcher: Dispatcher,
        requests: mpsc::Receiver<oneshot::Sender<()>>,
        server: tokio::task::JoinHandle<()>,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.server.abort();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
    async fn blocked_request(
        State(sender): State<mpsc::Sender<oneshot::Sender<()>>>,
    ) -> &'static str {
        let (release, wait) = oneshot::channel();
        sender.send(release).await.unwrap();
        let _ = wait.await;
        "ok"
    }
    impl Fixture {
        async fn new(domain: MediaDomain) -> Self {
            let dir =
                std::env::temp_dir().join(format!("notification-lease-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&dir).unwrap();
            let db = Arc::new(Database::open_local(dir.join("db")).await.unwrap());
            let dispatcher = Dispatcher::new(db, None, Transport::new().unwrap());
            let (sender, requests) = mpsc::channel(4);
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                axum::serve(
                    listener,
                    Router::new()
                        .route("/", post(blocked_request))
                        .with_state(sender),
                )
                .await
                .unwrap();
            });
            let mut input = json!({"name":"Lease regression", "implementation":"ntfy", "enabled":true,
                "settings":{"server_url":url,"topics":"alpha,beta,gamma"},"secrets":{}});
            match domain {
                MediaDomain::Tv => input["tv"] = json!({"triggers":{"on_series_add":true}}),
                MediaDomain::Movies => {
                    input["movies"] = json!({"triggers":{"on_movie_added":true}})
                }
            }
            dispatcher
                .store
                .create(&serde_json::from_value(input).unwrap())
                .await
                .unwrap();
            events::emit(
                &dispatcher.store.db.connect().await.unwrap(),
                EventKind::Add,
                Scope::Domain(domain),
                Some(1),
                &json!({"title":"Fixture"}),
            )
            .await
            .unwrap();
            assert_eq!(dispatcher.fan_out().await.unwrap(), 1);
            Self {
                dir,
                dispatcher,
                requests,
                server,
            }
        }

        async fn claim(&self) -> Claim {
            let c = self.dispatcher.store.db.connect().await.unwrap();
            let (id, sequence, notification, attempts) = {
                let mut rows = c.query("SELECT id,event_sequence,notification_id,attempts FROM notification_deliveries WHERE state='pending'", ()).await.unwrap();
                let row = rows.next().await.unwrap().unwrap();
                (
                    row.get(0).unwrap(),
                    row.get(1).unwrap(),
                    row.get(2).unwrap(),
                    row.get(3).unwrap(),
                )
            };
            Claim::acquire(&c, id, sequence, notification, attempts)
                .await
                .unwrap()
                .unwrap()
        }
    }
    async fn scalar(c: &Connection, sql: &str) -> i64 {
        c.query(sql, ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap()
    }
    async fn wait_renewed(c: &Connection, previous: i64) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while scalar(c, "SELECT lease_until FROM notification_deliveries").await <= previous {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("lease heartbeat must run while work is blocked");
    }

    #[tokio::test]
    async fn heartbeat_covers_queued_and_multi_request_work_and_lost_owner_stops_sending() {
        for domain in [MediaDomain::Tv, MediaDomain::Movies] {
            let mut fixture = Fixture::new(domain).await;
            let claim = fixture.claim().await;
            let c = fixture.dispatcher.store.db.connect().await.unwrap();
            // Renewal is tested before expiry; a one-second lease races wall-clock rounding.
            let shortened_lease = now() + LEASE_SECONDS / 2;
            c.execute(
                "UPDATE notification_deliveries SET lease_until=?",
                [shortened_lease],
            )
            .await
            .unwrap();
            let gate = Semaphore::new(0);
            let competing = Dispatcher::new(
                fixture.dispatcher.store.db.clone(),
                None,
                Transport::new().unwrap(),
            );
            let work = fixture
                .dispatcher
                .attempt(&claim, &gate, Duration::from_millis(10));
            let exercise = async {
                wait_renewed(&c, shortened_lease).await;
                assert!(
                    fixture.requests.try_recv().is_err(),
                    "queued delivery has not sent yet"
                );
                assert_eq!(
                    competing.deliver_due().await.unwrap(),
                    0,
                    "queued lease remains owned"
                );
                gate.add_permits(1);
                let first = fixture.requests.recv().await.unwrap();
                let shortened_lease = now() + LEASE_SECONDS / 2;
                c.execute(
                    "UPDATE notification_deliveries SET lease_until=?",
                    [shortened_lease],
                )
                .await
                .unwrap();
                wait_renewed(&c, shortened_lease).await;
                assert_eq!(
                    competing.deliver_due().await.unwrap(),
                    0,
                    "running multi-request lease remains owned"
                );
                first.send(()).unwrap();
                let second = fixture.requests.recv().await.unwrap();
                assert_eq!(
                    scalar(
                        &c,
                        "SELECT json_array_length(sent_parts) FROM notification_deliveries"
                    )
                    .await,
                    1
                );
                // Simulate an expired owner being replaced while its HTTP response is in flight.
                c.execute(
                    "UPDATE notification_deliveries SET lease_owner='replacement',lease_until=?",
                    [now() + LEASE_SECONDS],
                )
                .await
                .unwrap();
                let _ = second.send(());
            };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(work, exercise)
            })
            .await
            .unwrap();
            assert!(
                !result.unwrap(),
                "stale attempt cannot settle the replacement owner's work"
            );
            assert!(
                fixture.requests.try_recv().is_err(),
                "third request is not sent after ownership loss"
            );
            assert_eq!(scalar(&c, "SELECT state='pending' AND attempts=0 AND lease_owner='replacement' AND json_array_length(sent_parts)=1 FROM notification_deliveries").await, 1);
        }
    }

    #[tokio::test]
    async fn expired_or_replaced_claims_cannot_renew_record_or_settle() {
        let fixture = Fixture::new(MediaDomain::Movies).await;
        let claim = fixture.claim().await;
        let c = fixture.dispatcher.store.db.connect().await.unwrap();
        assert!(
            Claim::acquire(&c, claim.id, claim.sequence, claim.notification.clone(), 0)
                .await
                .unwrap()
                .is_none()
        );
        // Expiration alone invalidates the old owner, even before a replacement claims the row.
        c.execute("UPDATE notification_deliveries SET lease_until=0", ())
            .await
            .unwrap();
        for replacement in [false, true] {
            if replacement {
                let next = fixture.claim().await;
                assert_ne!(claim.owner, next.owner);
            }
            assert!(!claim.renew(&c).await.unwrap());
            let mut progress = Progress {
                c: &c,
                claim: &claim,
                sent: BTreeSet::new(),
            };
            assert_eq!(
                progress.record("stale-part".into()).await.unwrap_err().code,
                "lease_lost"
            );
            for outcome in [
                Ok(Outcome::Held),
                Ok(Outcome::ScriptNotAllowed),
                Ok(Outcome::Done),
                Err(DeliveryError {
                    code: "storage",
                    retryable: true,
                    retry_after: None,
                }),
                Err(permanent("invalid_url")),
            ] {
                assert!(
                    !fixture
                        .dispatcher
                        .settle(&c, &claim, outcome)
                        .await
                        .unwrap()
                );
            }
            assert_eq!(scalar(&c, "SELECT state='pending' AND attempts=0 AND json_array_length(sent_parts)=0 AND completed_at IS NULL AND last_error IS NULL FROM notification_deliveries").await, 1);
        }
    }

    #[tokio::test]
    async fn edited_destination_does_not_inherit_outage_failures() {
        let fixture = Fixture::new(MediaDomain::Tv).await;
        let c = fixture.dispatcher.store.db.connect().await.unwrap();
        for attempt in 1..=MAX_ATTEMPTS {
            if attempt == MAX_ATTEMPTS {
                c.execute("UPDATE notifications SET revision=revision+1", ())
                    .await
                    .unwrap();
            }
            let claim = fixture.claim().await;
            assert!(
                fixture
                    .dispatcher
                    .settle(&c, &claim, Err(SendError::Timeout.into()))
                    .await
                    .unwrap()
            );
            c.execute("UPDATE notification_deliveries SET next_attempt_at=0", ())
                .await
                .unwrap();
        }
        assert_eq!(
            scalar(
                &c,
                "SELECT attempts FROM notification_deliveries WHERE state='failed'"
            )
            .await,
            MAX_ATTEMPTS
        );
        assert_eq!(
            scalar(&c, "SELECT count(*) FROM notification_outages").await,
            0
        );
    }

    #[tokio::test]
    async fn exhausted_transport_blocks_only_its_scope_until_expiry() {
        for domain in [MediaDomain::Tv, MediaDomain::Movies] {
            let fixture = Fixture::new(domain).await;
            let c = fixture.dispatcher.store.db.connect().await.unwrap();
            // Exercise the full retry history. A counter alone gives no revision evidence.
            for attempt in 1..=MAX_ATTEMPTS {
                let claim = fixture.claim().await;
                assert!(
                    fixture
                        .dispatcher
                        .settle(&c, &claim, Err(SendError::Timeout.into()))
                        .await
                        .unwrap()
                );
                assert_eq!(
                    scalar(&c, "SELECT count(*) FROM notification_outages").await,
                    i64::from(attempt == MAX_ATTEMPTS)
                );
                c.execute("UPDATE notification_deliveries SET next_attempt_at=0", ())
                    .await
                    .unwrap();
            }
            events::emit(
                &c,
                EventKind::Add,
                Scope::Domain(domain),
                Some(2),
                &json!({"title":"Next"}),
            )
            .await
            .unwrap();
            assert_eq!(fixture.dispatcher.fan_out().await.unwrap(), 1);
            assert_eq!(fixture.dispatcher.deliver_due().await.unwrap(), 0);
            assert_eq!(scalar(&c,"SELECT count(*) FROM notification_deliveries WHERE state='pending' AND attempts=0").await,1);
            c.execute("UPDATE notification_outages SET disabled_until=1", ())
                .await
                .unwrap();
            let second = fixture.claim().await;
            assert!(
                fixture
                    .dispatcher
                    .settle(&c, &second, Ok(Outcome::Done))
                    .await
                    .unwrap()
            );
            assert_eq!(
                scalar(&c, "SELECT count(*) FROM notification_outages").await,
                0
            );
        }
    }
}
