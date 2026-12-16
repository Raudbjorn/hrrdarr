use super::*;

async fn commit(c: &Connection, batch: &str, p: &Plan) -> Result<()> {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result=async{
        // Naming configuration may legitimately change after publication.
        // Bind the commit to the admitted incarnation, owner path and file set.
        if tx.execute("UPDATE library_moves SET phase='complete',error_code=NULL WHERE batch_id=? AND media_type=? AND owner_id=? AND phase='moving'",params![batch,p.media.name(),p.owner]).await?!=1{return Err(changed());}
        let table=p.media.table();
        let files=file_table(p.media);
        let column=p.media.target();
        if tx.execute(&format!("UPDATE {table} SET path=?1 WHERE id=?2 AND path=?3 AND EXISTS(SELECT 1 FROM library_move_incarnations WHERE media_type=?4 AND owner_id=?2 AND id=?5)"),params![p.destination.as_str(),p.owner,p.source.as_str(),p.media.name(),p.incarnation]).await?!=1{return Err(changed());}
        let changed_count=tx.execute(&format!("UPDATE {files} SET path=?1||substr(path,length(?2)+1) WHERE {column}=?3 AND substr(path,1,length(?2)+1)=?2||'/'"),params![p.destination.as_str(),p.source.as_str(),p.owner]).await?;
        if changed_count!=p.files.len() as u64{return Err(changed());}
        tx.execute("INSERT INTO rename_events(id,kind,media_type,series_id,movie_id,command_id,old_path,new_path) VALUES(?,'folder',?,?,?,?,?,?)",params![Uuid::new_v4().to_string(),p.media.name(),(p.media==Domain::Tv).then_some(p.owner),(p.media==Domain::Movies).then_some(p.owner),batch,p.source.as_str(),p.destination.as_str()]).await?;
        Ok(())
    }.await;
    match result {
        Ok(()) => {
            tx.commit().await?;
            Ok(())
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}

async fn run(
    c: &Connection,
    guard: &import::DeletionGuard,
    batch: &str,
    p: Plan,
    stored: Option<String>,
    entries: Option<String>,
) -> Result<()> {
    let mut stage = stored
        .map(|s| serde_json::from_str::<disk::Id>(&s).map_err(|_| changed()))
        .transpose()?;
    if p.proof.cross() && stage.is_none() {
        let item = p.clone();
        let id = guard
            .run_blocking(move || disk::stage(&item))
            .await
            .map_err(|_| changed())??;
        if c.execute("UPDATE library_moves SET stage_json=? WHERE batch_id=? AND owner_id=? AND phase='moving' AND stage_json IS NULL",params![serde_json::to_string(&id).map_err(|_|changed())?,batch,p.owner]).await?!=1{return Err(changed());}
        stage = Some(id);
    }
    let stage = match (stage, entries) {
        (None, None) => None,
        (None, Some(_)) => return Err(changed()),
        (Some(id), Some(saved)) => Some((id, serde_json::from_str(&saved).map_err(|_| changed())?)),
        (Some(id), None) => {
            let item = p.clone();
            let entries = guard
                .run_blocking(move || disk::copy(&item, id))
                .await
                .map_err(|_| changed())??;
            let saved = serde_json::to_string(&entries).map_err(|_| changed())?;
            if c.execute("UPDATE library_moves SET stage_entries_json=? WHERE batch_id=? AND owner_id=? AND phase='moving' AND stage_entries_json IS NULL",params![saved,batch,p.owner]).await?!=1{return Err(changed());}
            Some((id, entries))
        }
    };
    let item = p.clone();
    guard
        .run_blocking(move || disk::execute(&item, stage))
        .await
        .map_err(|_| changed())??;
    commit(c, batch, &p).await
}

pub(crate) async fn step(db: &Arc<Database>) -> std::result::Result<bool, commands::Error> {
    let c = commands::connection(db).await?;
    let Some(row)=c.query("SELECT batch_id,owner_id,plan_json,phase,stage_json,stage_entries_json FROM library_moves WHERE phase IN ('queued','moving') ORDER BY phase,created_at,batch_id,owner_id LIMIT 1",()).await?.next().await? else{return Ok(false)};
    let Ok(guard) = import::acquire_deletion_guard(db, "library-move") else {
        return Ok(false);
    };
    let batch: String = row.get(0)?;
    let owner: i64 = row.get(1)?;
    let p = decode(row.get(2)?)
        .map_err(|_| commands::Error(StatusCode::INTERNAL_SERVER_ERROR, "invalid_move_plan"))?;
    if row.get::<String>(3)? == "queued" {
        // Until this transition a stale preview can be cancelled without
        // leaving an unresolved disk effect or a permanent reservation.
        let item = p.clone();
        let ready = recheck(&c, &p).await.is_ok()
            && matches!(guard.run_blocking(move||disk::inspect(&item.source,&item.destination)).await,Ok(Ok(v)) if v==p.proof);
        if !ready {
            c.execute("UPDATE library_moves SET phase='cancelled',error_code='preview_changed' WHERE batch_id=? AND owner_id=? AND phase='queued'",params![batch,owner]).await?;
            return Ok(true);
        }
        if c.execute("UPDATE library_moves SET phase='moving' WHERE batch_id=? AND owner_id=? AND phase='queued'",params![batch.as_str(),owner]).await?==0{return Ok(false);}
    }
    if let Err(error) = run(&c, &guard, &batch, p, row.get(4)?, row.get(5)?).await {
        eprintln!(
            "event=library_move_attention batch_id={batch} owner_id={owner} code={}",
            error.1
        );
        c.execute("UPDATE library_moves SET phase='attention',error_code=? WHERE batch_id=? AND owner_id=? AND phase='moving'",params![error.1,batch,owner]).await?;
    }
    Ok(true)
}
