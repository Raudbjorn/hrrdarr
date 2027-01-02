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
use std::collections::BTreeSet;
use tokio::time::{Instant, timeout};
use uuid::Uuid;

const IO: Duration = Duration::from_secs(5);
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
    let mut ping = Instant::now();
    let mut last_client = Instant::now();
    loop {
        tokio::select! {
            message=socket.recv()=>match message {
                Some(Ok(Message::Text(value))) => {
                    for frame in value.strip_suffix('\x1e').ok_or("missing frame separator")?.split('\x1e') {
                        if serde_json::from_str::<Value>(frame)?["type"] != 6 {
                            return Ok(());
                        }
                    }
                    last_client = Instant::now();
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_)))=>last_client=Instant::now(),
                _=>return Ok(())
            },
            _=poll.tick()=>{
                if last_client.elapsed()>Duration::from_secs(60){return Ok(());}
                if ping.elapsed()>=Duration::from_secs(12){
                    send(socket,json!({"type":6})).await?;
                    ping=Instant::now();
                }
                let batch=timeout(IO,changes(app,auth,cursor)).await??;
                if let Some(last)=batch.last() {
                    cursor=last.sequence;
                    dispatch_batch(app,socket,batch).await?;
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
    match auth {
        HubAuth::ApiKey(key) => {
            let valid = c
                .query(
                    "SELECT 1 FROM application_credentials WHERE application=? AND revision=? AND key_digest IS NOT NULL AND EXISTS(SELECT 1 FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL)",
                    libsql::params![app.application_path().trim_start_matches('/'), key.0],
                )
                .await?
                .next()
                .await?;
            if valid.is_none() {
                return Err("key no longer active".into());
            }
        }
        HubAuth::AdminSession { auth, token_digest } => {
            if !auth.session_active(token_digest).await {
                return Err("session no longer active".into());
            }
        }
    }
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

async fn dispatch_batch(
    app: &Application,
    socket: &mut WebSocket,
    batch: Vec<Change>,
) -> HubResult<()> {
    let mut sync = BatchSync::default();
    let mut resolved = Vec::with_capacity(batch.len());
    for change in batch {
        match change.entity.as_str() {
            "queue" => {
                sync.queue = true;
                sync.queue_details = true;
                sync.queue_status = true;
                continue;
            }
            "queue/details" => {
                sync.queue_details = true;
                continue;
            }
            "queue/status" => {
                sync.queue_status = true;
                continue;
            }
            "health" => {
                sync.health = true;
                continue;
            }
            "system/task" => {
                sync.system_task = true;
                continue;
            }
            "calendar" => {
                sync.calendar = true;
                continue;
            }
            "wanted/missing" => {
                sync.wanted_missing = true;
                continue;
            }
            "wanted/cutoff" => {
                sync.wanted_cutoff = true;
                continue;
            }
            "command" if change.action == "sync" => {
                sync.command_sync = true;
                continue;
            }
            "episode" | "episodefile" | "movie" | "moviefile" => {
                sync.calendar = true;
                sync.wanted_missing = true;
                sync.wanted_cutoff = true;
            }
            _ => {}
        }
        let id = match (change.resource_id, change.resource_key.as_deref()) {
            (Some(id), _) => Some(id),
            (None, Some(key)) => {
                match timeout(IO, resolve_key(app, &change.entity, &change.action, key)).await? {
                    Ok(Some(id)) => Some(id),
                    Ok(None) if change.action == "deleted" => {
                        sync.fallback_sync.insert(change.entity);
                        continue;
                    }
                    _ => continue,
                }
            }
            (None, None) => None,
        };
        resolved.push((change.entity, change.action, id));
    }
    let deleted: BTreeSet<(String, i32)> = resolved
        .iter()
        .filter_map(|(entity, action, id)| {
            (action == "deleted").then_some((entity.clone(), (*id)?))
        })
        .collect();
    let mut seen = BTreeSet::new();
    for (entity, action, id) in resolved {
        if action != "deleted"
            && let Some(id) = id
            && deleted.contains(&(entity.clone(), id))
        {
            continue;
        }
        if !seen.insert((entity.clone(), action.clone(), id)) {
            continue;
        }
        let mut body = json!({"action": action});
        if let Some(id) = id {
            let value = if action == "deleted" {
                json!({"id": id})
            } else {
                let Ok(Json(value)) = timeout(IO, resource(app, &entity, id)).await? else {
                    continue;
                };
                value
            };
            body["resource"] = value;
        }
        if entity == "command" && action == "updated" {
            sync.command_updated = true;
        }
        send(socket, invocation(&entity, body)).await?;
    }
    emit_sync(app, socket, sync).await
}

async fn emit_sync(app: &Application, socket: &mut WebSocket, sync: BatchSync) -> HubResult<()> {
    for entity in sync.fallback_sync {
        send(socket, invocation(&entity, json!({"action": "sync"}))).await?;
    }
    if sync.command_sync && !sync.command_updated {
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

async fn resolve_key(
    app: &Application,
    entity: &str,
    action: &str,
    key: &str,
) -> Result<Option<i32>> {
    match entity {
        "indexer" | "downloadclient" => {
            let uuid = Uuid::parse_str(key).map_err(|_| missing())?;
            let hash = ids::digest(&uuid)?;
            if action == "deleted" {
                return ids::find_one(app, Resource::Provider, &hash).await;
            }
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
            if !live {
                return Ok(None);
            }
            Ok(ids::resolve(app, Resource::Provider, &[hash]).await?.pop())
        }
        "importlist" => {
            let hash = ids::digest(&("importlist", key))?;
            if action == "deleted" {
                return ids::find_one(app, Resource::Provider, &hash).await;
            }
            let c = app.db.connect().await?;
            let Some(row) = c
                .query(
                    "SELECT implementation FROM import_lists WHERE id=?1 AND media_type=?2",
                    libsql::params![key, app.media()],
                )
                .await?
                .next()
                .await?
            else {
                return Ok(None);
            };
            let implementation: String = row.get(0)?;
            if !providers::mounted_list(app.is_tv(), &implementation) {
                return Ok(None);
            }
            Ok(ids::resolve(app, Resource::Provider, &[hash]).await?.pop())
        }
        "notification" => {
            let hash = ids::digest(&("notification", key))?;
            if action == "deleted" {
                return ids::find_one(app, Resource::Provider, &hash).await;
            }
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
            if !live {
                return Ok(None);
            }
            Ok(ids::resolve(app, Resource::Provider, &[hash]).await?.pop())
        }
        "metadata" => {
            let hash = ids::digest(&("metadata", key))?;
            if action == "deleted" {
                return ids::find_one(app, Resource::Provider, &hash).await;
            }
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
            if !live {
                return Ok(None);
            }
            Ok(ids::resolve(app, Resource::Provider, &[hash]).await?.pop())
        }
        "command" => resolve_command_key(app, key).await,
        _ => Ok(None),
    }
}

async fn resolve_command_key(app: &Application, key: &str) -> Result<Option<i32>> {
    let c = app.db.connect().await?;
    if let Some(raw) = key.strip_prefix("metadata_refresh:") {
        if let Some(row) = c
            .query(
                "SELECT m.wire_id FROM v3_refresh_members m JOIN v3_wire_ids i ON i.id=m.wire_id WHERE m.command_id=?1 AND i.media_type=?2 LIMIT 1",
                libsql::params![raw, app.media()],
            )
            .await?
            .next()
            .await?
        {
            return Ok(Some(wire_id(row.get(0)?)?));
        }
        let live = c
            .query(
                "SELECT 1 FROM metadata_refresh_commands WHERE id=?1 AND media_type=?2",
                libsql::params![raw, app.media()],
            )
            .await?
            .next()
            .await?
            .is_some();
        if !live {
            return Ok(None);
        }
        let uuid = Uuid::parse_str(raw).map_err(|_| missing())?;
        return Ok(ids::resolve(app, Resource::Command, &[ids::digest(&uuid)?])
            .await?
            .pop());
    }
    if let Some(raw) = key.strip_prefix("rescan:") {
        if let Some(row) = c
            .query(
                "SELECT b.wire_id FROM v3_command_batches b, json_each(json_extract(b.body_json,'$.__rescanMembers')) j WHERE b.media_type=?1 AND json_extract(j.value,'$[0]')=(SELECT rowid FROM rescan_commands WHERE id=?2) LIMIT 1",
                libsql::params![app.media(), raw],
            )
            .await?
            .next()
            .await?
        {
            return Ok(Some(wire_id(row.get(0)?)?));
        }
        let live = c
            .query(
                "SELECT 1 FROM rescan_commands WHERE id=?1 AND media_type=?2",
                libsql::params![raw, app.media()],
            )
            .await?
            .next()
            .await?
            .is_some();
        if !live {
            return Ok(None);
        }
        let uuid = Uuid::parse_str(raw).map_err(|_| missing())?;
        return Ok(
            ids::resolve(app, Resource::Command, &[ids::digest(&("rescan", uuid))?])
                .await?
                .pop(),
        );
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
            return Ok(None);
        }
        let uuid = Uuid::parse_str(raw).map_err(|_| missing())?;
        return Ok(ids::resolve(
            app,
            Resource::Command,
            &[ids::digest(&("tv-search", uuid))?],
        )
        .await?
        .pop());
    }
    Ok(None)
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
