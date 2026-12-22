//! Remove library membership and its owned records only. There is no disk
//! operation, metadata purge, command cancellation or exclusion creation here.
use super::*;

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct MembershipRemoval {
    pub delete_files: bool,
    #[ts(optional)]
    pub ids: Option<Vec<i64>>,
}

pub(super) async fn handle(
    State(ctx): State<Context>,
    path: Option<Path<String>>,
    query: RawQuery,
    b: std::result::Result<Json<MembershipRemoval>, JsonRejection>,
) -> Result<StatusCode> {
    no_query(query)?;
    let request = body(b)?;
    if request.delete_files {
        return Err(bad("Membership removal requires delete_files=false"));
    }
    let selected = match (path, request.ids) {
        (Some(Path(id)), None) => vec![id.parse().map_err(|_| bad("Invalid library id"))?],
        (None, Some(ids)) => ids,
        _ => return Err(bad("Supply either one path ID or a bulk list of IDs")),
    };
    remove_memberships(&ctx.db, ctx.domain, selected).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn dependency() -> Error {
    Error(
        StatusCode::CONFLICT,
        "library_in_use",
        "A command, journal, provenance or retained history still references this membership",
    )
}

fn storage(error: libsql::Error) -> Error {
    // Primary SQLITE_CONSTRAINT includes extended FK and trigger constraints.
    const CONSTRAINT: i32 = 19;
    match error {
        libsql::Error::SqliteFailure(code, _) if code & 0xff == CONSTRAINT => dependency(),
        libsql::Error::RemoteSqliteFailure(code, _, _) if code & 0xff == CONSTRAINT => dependency(),
        other => other.into(),
    }
}

pub(crate) async fn remove_memberships(
    db: &Database,
    domain: Domain,
    selected: Vec<i64>,
) -> Result<()> {
    let selected = ids(selected)?;
    let c = db.connect().await?;
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = remove(&tx, domain, &selected).await;
    match outcome {
        Ok(()) => tx.commit().await.map_err(storage),
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}

async fn remove(c: &Connection, d: Domain, selected: &[i64]) -> Result<()> {
    let enabled = c
        .query("PRAGMA foreign_keys", ())
        .await?
        .next()
        .await?
        .ok_or_else(dependency)?;
    if enabled.get::<i64>(0)? != 1 {
        return Err(dependency());
    }
    // Even a DB modified by a foreign-key-disabled writer cannot broaden
    // the selection with stale guard rows.
    if c.query("SELECT 1 FROM membership_removal_guard LIMIT 1", ())
        .await?
        .next()
        .await?
        .is_some()
    {
        return Err(dependency());
    }
    let media = d.name();
    let owner = d.target();
    let table = d.table();
    let (files, ref_column) = if d == Domain::Tv {
        ("episode_files", "episode_file_id")
    } else {
        ("movie_files", "movie_file_id")
    };
    let json = serde_json::to_string(selected).map_err(|_| bad("Invalid membership selection"))?;
    let count=c.execute(&format!("INSERT INTO membership_removal_guard(media_type,owner_id) SELECT ?,id FROM {table} WHERE id IN (SELECT value FROM json_each(?))"),params![media,json]).await?;
    if count != selected.len() as u64 {
        return Err(missing());
    }
    let owners = "SELECT owner_id FROM membership_removal_guard";
    let search = if d == Domain::Tv {
        "s.requested_episode_id IN (SELECT id FROM episodes WHERE series_id IN (SELECT owner_id FROM membership_removal_guard)) OR s.id IN (SELECT command_id FROM wanted_tv_scopes WHERE series_id IN (SELECT owner_id FROM membership_removal_guard))"
    } else {
        "s.requested_movie_id IN (SELECT owner_id FROM membership_removal_guard)"
    };
    let extra = if d == Domain::Tv {
        "SELECT 1 FROM snapshot_mappings WHERE destination_table='episodes' AND destination_id IN (SELECT id FROM episodes WHERE series_id IN (SELECT owner_id FROM membership_removal_guard))"
    } else {
        "SELECT 1 FROM collection_search_requests WHERE movie_id IN (SELECT owner_id FROM membership_removal_guard)"
    };
    // Commands can outlive their native target and have no FK. Also protect
    // historical records whose owner FK would otherwise cascade silently.
    let active = "('queued','running','retry_wait')";
    let dependencies=format!("SELECT 1 FROM metadata_refresh_commands WHERE {owner} IN ({owners}) AND status IN {active}
      UNION ALL SELECT 1 FROM rescan_commands WHERE {owner} IN ({owners}) AND status IN {active}
      UNION ALL SELECT 1 FROM rename_command_targets t JOIN rename_commands r ON r.id=t.command_id WHERE t.{owner} IN ({owners}) AND r.status IN {active}
      UNION ALL SELECT 1 FROM rename_items WHERE {owner} IN ({owners}) AND state='planned'
      UNION ALL SELECT 1 FROM search_commands s WHERE s.media_type=?1 AND s.status IN {active} AND ({search})
      UNION ALL SELECT 1 FROM file_deletions WHERE media_type=?1 AND owner_id IN ({owners}) AND phase NOT IN ('complete','aborted')
      UNION ALL SELECT 1 FROM upgrade_recycles WHERE media_type=?1 AND owner_id IN ({owners}) AND phase IN ('admitted','copied')
      UNION ALL SELECT 1 FROM blocklist_entries WHERE {owner} IN ({owners})
      UNION ALL SELECT 1 FROM import_list_additions WHERE {owner} IN ({owners})
      UNION ALL SELECT 1 FROM snapshot_mappings WHERE (destination_table='{table}' AND destination_id IN ({owners}))
         OR (destination_table='{files}' AND destination_id IN (SELECT id FROM {files} WHERE {owner} IN ({owners})))
      UNION ALL {extra} LIMIT 1");
    if c.query(&dependencies, [media])
        .await?
        .next()
        .await?
        .is_some()
    {
        return Err(dependency());
    }
    let mut steps = vec![
        format!("DELETE FROM library_settings WHERE {owner} IN ({owners})"),
        format!(
            "DELETE FROM file_metadata WHERE {ref_column} IN (SELECT id FROM {files} WHERE {owner} IN ({owners}))"
        ),
    ];
    if d == Domain::Tv {
        steps.push(format!(
            "DELETE FROM episodes WHERE series_id IN ({owners})"
        ));
        steps.push(format!("DELETE FROM seasons WHERE series_id IN ({owners})"));
    }
    steps.push(format!("DELETE FROM {files} WHERE {owner} IN ({owners})"));
    steps.push(format!("DELETE FROM {table} WHERE id IN ({owners})"));
    for step in steps {
        c.execute(&step, ()).await.map_err(storage)?;
    }
    c.execute(
        "DELETE FROM membership_removal_guard WHERE media_type=?",
        [media],
    )
    .await?;
    Ok(())
}

/// Called inside the generation's immediate transaction and owner savepoint for keep-files
/// removal, or by the cleanup worker once a claimed file removal has deleted every file.
/// Preserve addition evidence outside the membership cascade. A search
/// receipt is never discarded, even after its command was admitted.
pub(crate) async fn retire_list_movie(c: &Connection, id: i64, generation: i64) -> Result<()> {
    let copied=c.execute("UPDATE list_cleanup_effects SET provenance_json=(
        SELECT json_object('id',a.id,'list_id',a.list_id,'list_name',a.list_name,'run_id',a.run_id,'external_id',a.external_id,'added_at',a.added_at,'search_requested',a.search_requested)
        FROM import_list_additions a WHERE a.movie_id=?1)
        WHERE media_type='movies' AND generation=?2 AND owner_id=?1
          AND ((result='claimed' AND mode='remove_keep_files') OR (result='running' AND mode='remove_delete_files'))",params![id,generation]).await?;
    if copied != 1 {
        return Err(dependency());
    }
    c.execute("DELETE FROM import_list_additions WHERE movie_id=? AND search_requested=0 AND NOT EXISTS(SELECT 1 FROM import_list_search_requests r WHERE r.addition_id=import_list_additions.id)",[id]).await?;
    // A file-removing retirement runs only after every claimed file was deleted. The flag tells
    // the movie-delete notification trigger (migration 0169) that this removal deleted the
    // files; it is raised only around this delete, so a manual removal while the effect is
    // still running is not mistaken for one.
    let flag = |on: i64| {
        c.execute(
            "UPDATE list_cleanup_effects SET files_retiring=?3 WHERE media_type='movies' AND generation=?2 AND owner_id=?1 AND result='running' AND mode='remove_delete_files'",
            params![id, generation, on],
        )
    };
    flag(1).await?;
    let removed = remove(c, Domain::Movies, &[id]).await;
    flag(0).await?;
    removed
}
