//! A bulk refresh is one V3 command over an immutable list of native jobs.
use super::*;

pub(super) struct Batch {
    pub id: i32,
    owners: Vec<i32>,
    pub created: i64,
    started: Option<i64>,
    ended: Option<i64>,
    pub status: CommandStatus,
    error: Option<String>,
}

impl Batch {
    pub fn resource(&self, app: &Application) -> Result<Value> {
        let mut row = refresh(
            app,
            self.id,
            &self.owners,
            self.status,
            CommandPriority::Normal,
            self.created,
        )?;
        progress(&mut row, self.started, self.ended, self.error.as_deref())?;
        Ok(row)
    }
}

pub(super) async fn read(c: &Connection, app: &Application, id: Option<i32>) -> Result<Vec<Batch>> {
    let mut rows = c
        .query(
            "SELECT wire_id,json_group_array(owner_id),min(created_at),min(started_at),
            CASE WHEN count(completed_at)=count(*) THEN max(completed_at) END,
            CASE WHEN count(completed_at)<count(*) THEN
                     CASE WHEN count(started_at)>0 THEN 'running' ELSE 'queued' END
                 WHEN sum(status='failed')>0 THEN 'failed'
                 WHEN sum(status='cancelled')>0 THEN 'cancelled'
                 ELSE 'succeeded' END,
            min(CASE WHEN status='failed' THEN error_code END)
         FROM (SELECT m.* FROM v3_refresh_members m JOIN v3_wire_ids i ON i.id=m.wire_id
               WHERE i.media_type=?1 AND i.resource='command' AND (?2 IS NULL OR m.wire_id=?2)
               ORDER BY m.wire_id,m.position)
         GROUP BY wire_id
         ORDER BY count(completed_at)<count(*) DESC,max(completed_at) DESC,wire_id DESC LIMIT ?3",
            params![app.media(), id.map(i64::from), commands::V3_COMMAND_WINDOW],
        )
        .await?;
    let mut result = Vec::new();
    while let Some(row) = rows.next().await? {
        result.push(Batch {
            id: wire_id(row.get(0)?)?,
            owners: serde_json::from_str(&row.get::<String>(1)?).map_err(|_| unavailable())?,
            created: row.get(2)?,
            started: row.get(3)?,
            ended: row.get(4)?,
            status: CommandStatus::parse(&row.get::<String>(5)?).map_err(failure)?,
            error: row.get(6)?,
        });
    }
    Ok(result)
}

pub(super) async fn admit(
    tx: &Connection,
    app: &Application,
    owners: &[i64],
) -> Result<(i32, Value)> {
    let selected = serde_json::to_string(owners).map_err(|_| invalid())?;
    // Replaying a partially completed batch must not requeue the finished owners.
    let existing = tx.query(
        &format!("SELECT m.wire_id, EXISTS (
               SELECT 1 FROM metadata_refresh_commands
               WHERE id IN (SELECT command_id FROM v3_refresh_members WHERE wire_id=m.wire_id)
                 AND NOT {current})
         FROM v3_refresh_members m JOIN v3_wire_ids i ON i.id=m.wire_id
         WHERE i.media_type=? AND m.owner_id IN (SELECT value FROM json_each(?))
           AND EXISTS (SELECT 1 FROM v3_refresh_members a WHERE a.wire_id=m.wire_id AND a.completed_at IS NULL)
         LIMIT 1", current=metadata::CURRENT), params![app.media(),selected.clone()],
    ).await?.next().await?;
    if let Some(row) = existing {
        if row.get::<i64>(1)? != 0 {
            return Err(Failure::conflict(
                "An earlier refresh of these titles is partly finished; wait for it to end",
            ));
        }
        let id = wire_id(row.get(0)?)?;
        let batch = read(tx, app, Some(id))
            .await?
            .pop()
            .ok_or_else(unavailable)?;
        if !batch
            .owners
            .iter()
            .copied()
            .map(i64::from)
            .eq(owners.iter().copied())
        {
            return Err(Failure::conflict(
                "A different refresh already includes some of these titles; wait for it to end",
            ));
        }
        return Ok((id, batch.resource(app)?));
    }
    let now = commands::now().map_err(failure)?;
    if let [owner] = owners {
        let cmd = enqueue(tx, app, *owner, now).await?;
        let id = assign(tx, app, ids::digest(&cmd.id)?).await?;
        return Ok((id, resource(app, id, &cmd)?));
    }
    // Cancellation of a new batch must never take over an unrelated active job.
    if tx
        .query(
            "SELECT 1 FROM metadata_refresh_commands WHERE media_type=? AND completed_at IS NULL
           AND coalesce(series_id,movie_id) IN (SELECT value FROM json_each(?)) LIMIT 1",
            params![app.media(), selected],
        )
        .await?
        .next()
        .await?
        .is_some()
    {
        return Err(Failure::conflict(
            "Some of these titles are already being refreshed; wait for that to end",
        ));
    }
    let id = assign(
        tx,
        app,
        ids::digest(&("refresh-batch", uuid::Uuid::new_v4()))?,
    )
    .await?;
    for (position, owner) in owners.iter().copied().enumerate() {
        let cmd = enqueue(tx, app, owner, now).await?;
        tx.execute(
            "INSERT INTO v3_refresh_members(wire_id,position,owner_id,command_id,created_at) VALUES(?,?,?,?,?)",
            params![id,position as i64,owner,cmd.id.to_string(),now],
        ).await?;
    }
    let batch = read(tx, app, Some(id))
        .await?
        .pop()
        .ok_or_else(unavailable)?;
    Ok((id, batch.resource(app)?))
}

async fn assign(tx: &Connection, app: &Application, key: String) -> Result<i32> {
    ids::resolve_in(tx, app, Resource::Command, &[key])
        .await?
        .pop()
        .ok_or_else(unavailable)
}

async fn enqueue(
    tx: &Connection,
    app: &Application,
    owner: i64,
    now: i64,
) -> Result<MetadataCommand> {
    let target = if app.is_tv() {
        Target::Tv { series_id: owner }
    } else {
        Target::Movies { movie_id: owner }
    };
    metadata::enqueue(tx, target, CommandPriority::Normal, now)
        .await
        .map_err(failure)
}
