//! SignalR JSON hub over WebSockets. Application or admin-session authentication runs before both endpoints.
use super::*;
use crate::{host::auth::HubAuth, providers::administration::ProviderKind as Kind};
use axum::{
    Extension,
    extract::{
        Path, Query, RawQuery, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
};
use ids::Resource;
use std::collections::{BTreeMap, BTreeSet};
use tokio::time::{Instant, timeout};
use uuid::Uuid;

const IO: Duration = Duration::from_secs(5);
const DRAIN_LIMIT: usize = 16;
static CONNECTIONS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(32);

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Options {
    #[serde(default)]
    negotiate_version: u32,
    id: Option<Uuid>,
}

pub(super) async fn negotiate(
    State(app): State<Application>,
    Extension(auth): Extension<HubAuth>,
    Query(opts): Query<Options>,
) -> Json<Value> {
    let connection_id = Uuid::new_v4();
    let mut reply = json!({
        "connectionId": connection_id,
        "negotiateVersion": opts.negotiate_version.min(1),
        "availableTransports": [{"transport": "WebSockets", "transferFormats": ["Text"]}],
    });
    let ticket = if opts.negotiate_version > 0 {
        let token = Uuid::new_v4();
        reply["connectionToken"] = json!(token);
        token
    } else {
        connection_id
    };
    if let HubAuth::AdminSession { auth, token_digest } = auth {
        auth.register_signalr_ticket(
            ticket,
            app.application_path().trim_start_matches('/'),
            token_digest,
        )
        .await;
    }
    Json(reply)
}

pub(super) async fn connect(
    State(app): State<Application>,
    Extension(auth): Extension<HubAuth>,
    Query(opts): Query<Options>,
    ws: WebSocketUpgrade,
) -> Response {
    let Ok(permit) = CONNECTIONS.try_acquire() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    // Direct connections and negotiated upgrades are both authenticated before reaching connect.
    let _ = opts.id;
    ws.max_frame_size(8192)
        .max_message_size(8192)
        .on_upgrade(move |mut socket| async move {
            let _permit = permit;
            let _ = serve(&app, &auth, &mut socket).await;
            let _ = timeout(IO, socket.send(Message::Close(None))).await;
        })
}

type HubResult<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
async fn send(socket: &mut WebSocket, body: Value) -> HubResult<()> {
    let text = format!("{body}\x1e");
    if text.len() > 1024 * 1024 {
        return Err("hub response too large".into());
    }
    timeout(IO, socket.send(Message::Text(text.into()))).await??;
    Ok(())
}

fn invocation(name: &str, body: Value) -> Value {
    json!({"type":1,"target":"receiveMessage","arguments":[{"name":name,"body":body}]})
}

struct HubSession {
    ping: Instant,
    last_client: Instant,
    last_auth: Instant,
}

fn handle_client_frame(
    message: Option<std::result::Result<Message, axum::Error>>,
    last_client: &mut Instant,
) -> HubResult<bool> {
    match message {
        Some(Ok(Message::Text(value))) => {
            for frame in value
                .strip_suffix('\x1e')
                .ok_or("missing frame separator")?
                .split('\x1e')
            {
                if serde_json::from_str::<Value>(frame)?["type"] != 6 {
                    return Ok(false);
                }
            }
            *last_client = Instant::now();
            Ok(true)
        }
        Some(Ok(Message::Ping(_) | Message::Pong(_))) => {
            *last_client = Instant::now();
            Ok(true)
        }
        _ => Ok(false),
    }
}

async fn verify_auth(c: &libsql::Connection, app: &Application, auth: &HubAuth) -> HubResult<()> {
    match auth {
        HubAuth::ApiKey(key) => match key.source {
            crate::host::credentials::KeySource::Environment => {}
            crate::host::credentials::KeySource::Database { require_admin } => {
                let sql = if require_admin {
                    "SELECT 1 FROM application_credentials WHERE application=? AND revision=? AND key_digest IS NOT NULL AND EXISTS(SELECT 1 FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL)"
                } else {
                    "SELECT 1 FROM application_credentials WHERE application=? AND revision=? AND key_digest IS NOT NULL"
                };
                let valid = c
                    .query(
                        sql,
                        libsql::params![
                            app.application_path().trim_start_matches('/'),
                            key.revision
                        ],
                    )
                    .await?
                    .next()
                    .await?;
                if valid.is_none() {
                    return Err("key no longer active".into());
                }
            }
        },
        HubAuth::AdminSession { auth, token_digest } => {
            if !auth.session_active(token_digest).await {
                return Err("session no longer active".into());
            }
        }
    }
    Ok(())
}

async fn service_session(
    app: &Application,
    auth: &HubAuth,
    socket: &mut WebSocket,
    session: &mut HubSession,
    check_auth: bool,
) -> HubResult<bool> {
    for _ in 0..DRAIN_LIMIT {
        let ready = tokio::select! {
            biased;
            message = socket.recv() => Some(message),
            _ = std::future::ready(()) => None,
        };
        let Some(message) = ready else {
            break;
        };
        if !handle_client_frame(message, &mut session.last_client)? {
            return Ok(false);
        }
    }
    if session.last_client.elapsed() > Duration::from_secs(60) {
        return Ok(false);
    }
    if session.ping.elapsed() >= Duration::from_secs(12) {
        send(socket, json!({"type": 6})).await?;
        session.ping = Instant::now();
    }
    if check_auth && session.last_auth.elapsed() >= Duration::from_secs(1) {
        let c = timeout(IO, app.db.connect()).await??;
        timeout(IO, verify_auth(&c, app, auth)).await??;
        session.last_auth = Instant::now();
    }
    Ok(true)
}

async fn serve(app: &Application, auth: &HubAuth, socket: &mut WebSocket) -> HubResult<()> {
    let Some(Ok(Message::Text(hello))) = timeout(IO, socket.recv()).await? else {
        return Ok(());
    };
    let handshake: Value = serde_json::from_str(
        hello
            .strip_suffix('\x1e')
            .ok_or("missing frame separator")?,
    )?;
    if handshake["protocol"] != "json" || handshake["version"] != 1 {
        return send(
            socket,
            json!({"error":"Only JSON hub protocol version 1 is supported"}),
        )
        .await;
    }
    let mut cursor = app
        .db
        .connect()
        .await?
        .query("SELECT coalesce(max(sequence),0) FROM live_changes", ())
        .await?
        .next()
        .await?
        .ok_or("missing cursor")?
        .get::<i64>(0)?;
    send(socket, json!({})).await?;
    send(
        socket,
        invocation("version", json!({"version":reported_version(app.domain)})),
    )
    .await?;
    let mut poll = tokio::time::interval(Duration::from_secs(1));
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let now = Instant::now();
    let mut session = HubSession {
        ping: now,
        last_client: now,
        last_auth: now,
    };
    loop {
        tokio::select! {
            message = socket.recv() => {
                if !handle_client_frame(message, &mut session.last_client)? {
                    return Ok(());
                }
            }
            _ = poll.tick() => {
                if !service_session(app, auth, socket, &mut session, false).await? {
                    return Ok(());
                }
                let batch = timeout(IO, changes(app, auth, cursor)).await??;
                session.last_auth = Instant::now();
                if let Some(last) = batch.last() {
                    let next_cursor = last.sequence;
                    if !dispatch_batch(app, auth, socket, &mut session, batch).await? {
                        return Ok(());
                    }
                    cursor = next_cursor;
                }
            }
        }
    }
}

struct Change {
    sequence: i64,
    entity: String,
    action: String,
    resource_id: Option<i32>,
    resource_key: Option<String>,
}

async fn changes(app: &Application, auth: &HubAuth, cursor: i64) -> HubResult<Vec<Change>> {
    let c = app.db.connect().await?;
    verify_auth(&c, app, auth).await?;
    let mut rows = c
        .query(
            "SELECT sequence,entity,action,resource_id,resource_key FROM live_changes WHERE sequence>? AND scope IN (?, 'system') ORDER BY sequence LIMIT 128",
            libsql::params![cursor, app.media()],
        )
        .await?;
    let mut result = Vec::new();
    while let Some(row) = rows.next().await? {
        result.push(Change {
            sequence: row.get(0)?,
            entity: row.get(1)?,
            action: row.get(2)?,
            resource_id: row.get::<Option<i64>>(3)?.map(i32::try_from).transpose()?,
            resource_key: row.get(4)?,
        });
    }
    Ok(result)
}

#[derive(Default)]
struct BatchSync {
    command_updated: bool,
    command_sync: bool,
    queue: bool,
    queue_details: bool,
    queue_status: bool,
    health: bool,
    system_task: bool,
    calendar: bool,
    wanted_missing: bool,
    wanted_cutoff: bool,
    fallback_sync: BTreeSet<String>,
}

enum KeyMatch {
    Emit(&'static str, Vec<i32>),
    FallbackSync,
    Skip,
}

fn record_sync(sync: &mut BatchSync, entity: &str, action: &str) -> bool {
    match entity {
        "queue" => {
            sync.queue = true;
            sync.queue_details = true;
            sync.queue_status = true;
            true
        }
        "queue/details" => {
            sync.queue_details = true;
            true
        }
        "queue/status" => {
            sync.queue_status = true;
            true
        }
        "health" => {
            sync.health = true;
            true
        }
        "system/task" => {
            sync.system_task = true;
            true
        }
        "calendar" => {
            sync.calendar = true;
            true
        }
        "wanted/missing" => {
            sync.wanted_missing = true;
            true
        }
        "wanted/cutoff" => {
            sync.wanted_cutoff = true;
            true
        }
        "command" if action == "sync" => {
            sync.command_sync = true;
            true
        }
        "episode" | "episodefile" | "movie" | "moviefile" => {
            sync.calendar = true;
            sync.wanted_missing = true;
            sync.wanted_cutoff = true;
            false
        }
        _ => false,
    }
}

async fn dispatch_batch(
    app: &Application,
    auth: &HubAuth,
    socket: &mut WebSocket,
    session: &mut HubSession,
    batch: Vec<Change>,
) -> HubResult<bool> {
    let mut sync = BatchSync::default();
    let mut final_states: BTreeMap<(String, Option<i32>), (usize, String)> = BTreeMap::new();
    let mut order = 0usize;
    let mut upsert = |entity: String, id: Option<i32>, action: String| {
        let idx = order;
        order += 1;
        final_states
            .entry((entity, id))
            .and_modify(|entry| entry.1 = action.clone())
            .or_insert((idx, action));
    };
    for change in batch {
        if record_sync(&mut sync, &change.entity, &change.action) {
            continue;
        }
        match (change.resource_id, change.resource_key.as_deref()) {
            (Some(id), _) => upsert(change.entity, Some(id), change.action),
            (None, Some(key)) => {
                if !service_session(app, auth, socket, session, true).await? {
                    return Ok(false);
                }
                match timeout(IO, resolve_key(app, &change.entity, &change.action, key)).await? {
                    Ok(KeyMatch::Emit(action, ids)) => {
                        for id in ids {
                            upsert(change.entity.clone(), Some(id), action.to_owned());
                        }
                    }
                    Ok(KeyMatch::FallbackSync) => {
                        sync.fallback_sync.insert(change.entity);
                    }
                    Ok(KeyMatch::Skip) => {}
                    Err(err) => record_resolution_error(&mut sync, change.entity, &err),
                }
            }
            (None, None) => upsert(change.entity, None, change.action),
        }
    }
    let mut items: Vec<_> = final_states
        .into_iter()
        .map(|((entity, id), (idx, action))| (idx, entity, action, id))
        .collect();
    items.sort_by_key(|(idx, ..)| *idx);
    for (_, entity, action, id) in items {
        if !service_session(app, auth, socket, session, true).await? {
            return Ok(false);
        }
        let mut body = json!({"action": action});
        if let Some(id) = id {
            let value = if action == "deleted" {
                json!({"id": id})
            } else {
                match timeout(IO, resource(app, &entity, id)).await? {
                    Ok(Json(value)) => value,
                    Err(err) => {
                        record_resolution_error(&mut sync, entity, &err);
                        continue;
                    }
                }
            };
            body["resource"] = value;
        }
        if entity == "command" && action == "updated" {
            sync.command_updated = true;
        }
        send(socket, invocation(&entity, body)).await?;
    }
    if !service_session(app, auth, socket, session, true).await? {
        return Ok(false);
    }
    emit_sync(app, socket, sync).await?;
    Ok(true)
}

fn record_resolution_error(sync: &mut BatchSync, entity: String, err: &Failure) {
    if err.status() != StatusCode::NOT_FOUND {
        sync.fallback_sync.insert(entity);
    }
}

async fn emit_sync(app: &Application, socket: &mut WebSocket, sync: BatchSync) -> HubResult<()> {
    for entity in &sync.fallback_sync {
        send(socket, invocation(entity, json!({"action": "sync"}))).await?;
    }
    if sync.command_sync && !sync.command_updated && !sync.fallback_sync.contains("command") {
        send(socket, invocation("command", json!({"action": "sync"}))).await?;
    }
    if sync.queue {
        send(socket, invocation("queue", json!({"action": "sync"}))).await?;
    }
    if sync.queue_details {
        send(
            socket,
            invocation("queue/details", json!({"action": "sync"})),
        )
        .await?;
    }
    if sync.queue_status {
        let body = match timeout(IO, activity::queue_status(app)).await? {
            Ok(Json(status)) => json!({"action": "updated", "resource": status}),
            Err(_) => json!({"action": "sync"}),
        };
        send(socket, invocation("queue/status", body)).await?;
    }
    for (enabled, name) in [
        (sync.health, "health"),
        (sync.system_task, "system/task"),
        (sync.calendar, "calendar"),
        (sync.wanted_missing, "wanted/missing"),
        (sync.wanted_cutoff, "wanted/cutoff"),
    ] {
        if enabled {
            send(socket, invocation(name, json!({"action": "sync"}))).await?;
        }
    }
    Ok(())
}

async fn resolve_scoped_provider(
    app: &Application,
    hash: String,
    action: &str,
    live: bool,
) -> Result<KeyMatch> {
    if live {
        return Ok(KeyMatch::Emit(
            "updated",
            ids::resolve(app, Resource::Provider, &[hash]).await?,
        ));
    }
    if action == "deleted" {
        return Ok(match ids::find_one(app, Resource::Provider, &hash).await? {
            Some(id) => KeyMatch::Emit("deleted", vec![id]),
            None => KeyMatch::FallbackSync,
        });
    }
    Ok(KeyMatch::Skip)
}

async fn resolve_key(app: &Application, entity: &str, action: &str, key: &str) -> Result<KeyMatch> {
    match entity {
        "indexer" | "downloadclient" => {
            let uuid = Uuid::parse_str(key).map_err(|_| missing())?;
            let hash = ids::digest(&uuid)?;
            let kind = if entity == "downloadclient" {
                "download_client"
            } else {
                "indexer"
            };
            let c = app.db.connect().await?;
            let live = c
                .query(
                    "SELECT 1 FROM provider_scopes s JOIN provider_implementations i ON i.implementation=s.implementation WHERE s.provider_id=?1 AND s.media_type=?2 AND i.kind=?3",
                    libsql::params![key, app.media(), kind],
                )
                .await?
                .next()
                .await?
                .is_some();
            resolve_scoped_provider(app, hash, action, live).await
        }
        "importlist" => {
            let hash = ids::digest(&("importlist", key))?;
            let c = app.db.connect().await?;
            let live = match c
                .query(
                    "SELECT implementation FROM import_lists WHERE id=?1 AND media_type=?2",
                    libsql::params![key, app.media()],
                )
                .await?
                .next()
                .await?
            {
                Some(row) => providers::mounted_list(app.is_tv(), &row.get::<String>(0)?),
                None => false,
            };
            resolve_scoped_provider(app, hash, action, live).await
        }
        "notification" => {
            let hash = ids::digest(&("notification", key))?;
            let c = app.db.connect().await?;
            let live = c
                .query(
                    "SELECT 1 FROM notification_scopes WHERE notification_id=?1 AND media_type=?2",
                    libsql::params![key, app.media()],
                )
                .await?
                .next()
                .await?
                .is_some();
            resolve_scoped_provider(app, hash, action, live).await
        }
        "metadata" => {
            let hash = ids::digest(&("metadata", key))?;
            let c = app.db.connect().await?;
            let live = c
                .query(
                    "SELECT 1 FROM metadata_consumers WHERE implementation=?1 AND media_type=?2",
                    libsql::params![key, app.media()],
                )
                .await?
                .next()
                .await?
                .is_some();
            resolve_scoped_provider(app, hash, action, live).await
        }
        "command" => {
            let ids = resolve_command_key(app, key).await?;
            Ok(if ids.is_empty() {
                KeyMatch::Skip
            } else {
                KeyMatch::Emit("updated", ids)
            })
        }
        _ => Ok(KeyMatch::Skip),
    }
}

async fn resolve_command_key(app: &Application, key: &str) -> Result<Vec<i32>> {
    let c = app.db.connect().await?;
    if let Some(raw) = key.strip_prefix("metadata_refresh:") {
        let mut ids = BTreeSet::new();
        let mut rows = c
            .query(
                "SELECT DISTINCT m.wire_id FROM v3_refresh_members m JOIN v3_wire_ids i ON i.id=m.wire_id WHERE m.command_id=?1 AND i.media_type=?2 ORDER BY m.wire_id",
                libsql::params![raw, app.media()],
            )
            .await?;
        while let Some(row) = rows.next().await? {
            ids.insert(wire_id(row.get(0)?)?);
        }
        drop(rows);
        let live = c
            .query(
                "SELECT 1 FROM metadata_refresh_commands WHERE id=?1 AND media_type=?2",
                libsql::params![raw, app.media()],
            )
            .await?
            .next()
            .await?
            .is_some();
        if live {
            let uuid = Uuid::parse_str(raw).map_err(|_| missing())?;
            let hash = ids::digest(&uuid)?;
            if ids.is_empty() {
                ids.extend(ids::resolve(app, Resource::Command, &[hash]).await?);
            } else if let Some(id) = ids::find_one(app, Resource::Command, &hash).await? {
                ids.insert(id);
            }
        }
        return Ok(ids.into_iter().collect());
    }
    if let Some(raw) = key.strip_prefix("rescan:") {
        let mut ids = BTreeSet::new();
        let mut rows = c
            .query(
                "SELECT DISTINCT b.wire_id FROM v3_command_batches b, json_each(json_extract(b.body_json,'$.__rescanMembers')) j WHERE b.media_type=?1 AND json_extract(j.value,'$[0]')=(SELECT rowid FROM rescan_commands WHERE id=?2) ORDER BY b.wire_id",
                libsql::params![app.media(), raw],
            )
            .await?;
        while let Some(row) = rows.next().await? {
            ids.insert(wire_id(row.get(0)?)?);
        }
        drop(rows);
        let live = c
            .query(
                "SELECT 1 FROM rescan_commands WHERE id=?1 AND media_type=?2",
                libsql::params![raw, app.media()],
            )
            .await?
            .next()
            .await?
            .is_some();
        if live {
            let uuid = Uuid::parse_str(raw).map_err(|_| missing())?;
            let hash = ids::digest(&("rescan", uuid))?;
            if ids.is_empty() {
                ids.extend(ids::resolve(app, Resource::Command, &[hash]).await?);
            } else if let Some(id) = ids::find_one(app, Resource::Command, &hash).await? {
                ids.insert(id);
            }
        }
        return Ok(ids.into_iter().collect());
    }
    if let Some(raw) = key.strip_prefix("tv-search:")
        && app.is_tv()
    {
        let live = c
            .query("SELECT 1 FROM tv_search_groups WHERE id=?1", [raw])
            .await?
            .next()
            .await?
            .is_some();
        if !live {
            return Ok(Vec::new());
        }
        let uuid = Uuid::parse_str(raw).map_err(|_| missing())?;
        return ids::resolve(
            app,
            Resource::Command,
            &[ids::digest(&("tv-search", uuid))?],
        )
        .await;
    }
    Ok(Vec::new())
}

async fn resource(app: &Application, entity: &str, id: i32) -> Result {
    let raw = id.to_string();
    match entity {
        "episode" if app.is_tv() => {
            library::episode(State(app.clone()), Some(Path(raw)), RawQuery(None)).await
        }
        "episodefile" if app.is_tv() => {
            let Json(mut rows) = library::file_rows(app, vec![id.into()]).await?;
            Ok(Json(
                rows.as_array_mut().and_then(Vec::pop).ok_or_else(missing)?,
            ))
        }
        "moviefile" if !app.is_tv() => {
            let Json(mut rows) = library::file_rows(app, vec![id.into()]).await?;
            Ok(Json(
                rows.as_array_mut().and_then(Vec::pop).ok_or_else(missing)?,
            ))
        }
        "series" if app.is_tv() => {
            library::membership_output(app, library::select("r.id", vec![id.into()]), Some(id))
                .await
        }
        "movie" if !app.is_tv() => {
            library::membership_output(app, library::select("r.id", vec![id.into()]), Some(id))
                .await
        }
        "collection" if !app.is_tv() => {
            let (_, body) =
                library::collections::read(State(app.clone()), Some(Path(raw)), RawQuery(None))
                    .await?;
            Ok(body)
        }
        "command" => library::command::one(State(app.clone()), Path(raw), RawQuery(None)).await,
        "tag" => {
            let (_, body) = catalog::tag(State(app.clone()), Path(raw)).await?;
            Ok(body)
        }
        "qualitydefinition" => catalog::quality(State(app.clone()), Path(raw)).await,
        "rootfolder" => system::root(State(app.clone()), Path(raw)).await,
        "indexer" => {
            let (_, body) = providers::records(app, Kind::Indexer, Some(Path(raw))).await?;
            Ok(body)
        }
        "downloadclient" => {
            let (_, body) = providers::records(app, Kind::DownloadClient, Some(Path(raw))).await?;
            Ok(body)
        }
        "importlist" => {
            providers::import_lists(State(app.clone()), Some(Path(raw)), RawQuery(None)).await
        }
        "notification" => {
            providers::notifications(State(app.clone()), Some(Path(raw)), RawQuery(None)).await
        }
        "metadata" => {
            providers::metadata_consumers(State(app.clone()), Some(Path(raw)), RawQuery(None)).await
        }
        _ => Err(missing()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolution_error_records_fallback_sync_only_for_non_404_failures() {
        let mut sync = BatchSync::default();
        record_resolution_error(&mut sync, "indexer".into(), &missing());
        assert!(sync.fallback_sync.is_empty());

        record_resolution_error(
            &mut sync,
            "indexer".into(),
            &Failure::new(StatusCode::SERVICE_UNAVAILABLE),
        );
        record_resolution_error(
            &mut sync,
            "command".into(),
            &Failure::new(StatusCode::INTERNAL_SERVER_ERROR),
        );
        assert!(sync.fallback_sync.contains("indexer"));
        assert!(sync.fallback_sync.contains("command"));
    }
}
