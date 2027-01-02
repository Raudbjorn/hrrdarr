//! SignalR JSON hub over WebSockets. Application authentication runs before both endpoints.
use super::*;
use crate::host::credentials::KeyRevision;
use axum::{
    Extension,
    extract::{
        Path, Query, RawQuery, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
};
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
    Extension(_): Extension<KeyRevision>,
    Query(opts): Query<Options>,
) -> Json<Value> {
    let mut reply = json!({"connectionId":Uuid::new_v4(),"negotiateVersion":opts.negotiate_version.min(1),
        "availableTransports":[{"transport":"WebSockets","transferFormats":["Text"]}]});
    if opts.negotiate_version > 0 {
        reply["connectionToken"] = json!(Uuid::new_v4());
    }
    Json(reply)
}

pub(super) async fn connect(
    State(app): State<Application>,
    Extension(key): Extension<KeyRevision>,
    Query(opts): Query<Options>,
    ws: WebSocketUpgrade,
) -> Response {
    let Ok(permit) = CONNECTIONS.try_acquire() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    // The transport ID is informational. Direct connections and negotiated upgrades both need the scoped key.
    let _ = opts.id;
    ws.max_frame_size(8192)
        .max_message_size(8192)
        .on_upgrade(move |mut socket| async move {
            let _permit = permit;
            let _ = serve(&app, key, &mut socket).await;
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

async fn serve(app: &Application, key: KeyRevision, socket: &mut WebSocket) -> HubResult<()> {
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
                let changes=timeout(IO,changes(app,key,cursor)).await??;
                for (seq,entity,action,id) in changes {
                    cursor=seq;
                    let mut body=json!({"action":action});
                    if let Some(id)=id {
                        let value=if action=="deleted" {json!({"id":id})} else {
                            let Ok(Json(value))=timeout(IO,resource(app,&entity,id)).await? else {continue};
                            value
                        };
                        body["resource"]=value;
                    }
                    send(socket,invocation(&entity,body)).await?;
                }
            }
        }
    }
}

type Change = (i64, String, String, Option<i32>);
async fn changes(app: &Application, key: KeyRevision, cursor: i64) -> HubResult<Vec<Change>> {
    let c = app.db.connect().await?;
    match key.source {
        crate::host::credentials::KeySource::Environment => {}
        crate::host::credentials::KeySource::Database { require_admin } => {
            let sql = if require_admin {
                "SELECT 1 FROM application_credentials WHERE application=? AND revision=? AND key_digest IS NOT NULL AND EXISTS(SELECT 1 FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL)"
            } else {
                "SELECT 1 FROM application_credentials WHERE application=? AND revision=? AND key_digest IS NOT NULL AND NOT EXISTS(SELECT 1 FROM administrator WHERE singleton=1 AND setup_digest IS NOT NULL)"
            };
            let valid = c
                .query(
                    sql,
                    libsql::params![app.application_path().trim_start_matches('/'), key.revision],
                )
                .await?
                .next()
                .await?;
            if valid.is_none() {
                return Err("key no longer active".into());
            }
        }
    }
    let mut rows=c.query("SELECT sequence,entity,action,resource_id FROM live_changes WHERE sequence>? AND scope IN (?, 'system') ORDER BY sequence LIMIT 32",libsql::params![cursor,app.media()]).await?;
    let mut result = Vec::new();
    while let Some(row) = rows.next().await? {
        result.push((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get::<Option<i64>>(3)?.map(i32::try_from).transpose()?,
        ));
    }
    Ok(result)
}
async fn resource(app: &Application, entity: &str, id: i32) -> Result {
    match entity {
        "episode" if app.is_tv() => {
            library::episode(
                State(app.clone()),
                Some(Path(id.to_string())),
                RawQuery(None),
            )
            .await
        }
        "episodefile" | "moviefile" => {
            let Json(mut rows) = library::file_rows(app, vec![id.into()]).await?;
            Ok(Json(
                rows.as_array_mut().and_then(Vec::pop).ok_or_else(missing)?,
            ))
        }
        "series" | "movie" => {
            library::membership_output(app, library::select("r.id", vec![id.into()]), Some(id))
                .await
        }
        _ => Err(missing()),
    }
}
