//! Explicit title removal. Membership and exclusions commit together after journaled file work.
use super::*;
use crate::{
    import_lists::{exclusions, model::ExclusionInput},
    recycle_bin::deletion,
};

#[derive(Clone, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct RemovalOwner {
    pub id: i64,
    pub path: String,
    pub external_id: Option<i64>,
    pub file_count: i64,
}

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct MembershipRemoval {
    pub delete_files: bool,
    #[ts(optional)]
    pub ids: Option<Vec<i64>>,
    #[ts(optional)]
    pub mode: Option<deletion::Mode>,
    #[ts(optional)]
    pub exclude: Option<bool>,
    #[ts(optional)]
    pub owners: Option<Vec<RemovalOwner>>,
}

pub(super) async fn handle(
    State(ctx): State<Context>,
    path: Option<Path<String>>,
    query: RawQuery,
    b: std::result::Result<Json<MembershipRemoval>, JsonRejection>,
) -> Result<StatusCode> {
    no_query(query)?;
    let request = body(b)?;
    if request.delete_files != request.mode.is_some() {
        return Err(bad("Explicit file deletion requires a matching mode"));
    }
    let selected = match (path, request.ids) {
        (Some(Path(id)), None) => vec![id.parse().map_err(|_| bad("Invalid library id"))?],
        (None, Some(ids)) => ids,
        _ => return Err(bad("Supply either one path ID or a bulk list of IDs")),
    };
    let exclude = request.exclude.unwrap_or(false);
    let Some(owners) = request.owners else {
        if request.delete_files || exclude {
            return Err(bad("Confirm the selected library titles"));
        }
        remove_memberships(&ctx.db, ctx.domain, selected).await?;
        return Ok(StatusCode::NO_CONTENT);
    };
    let selected = ids(selected)?;
    if !owners.iter().map(|o| o.id).eq(selected.iter().copied()) {
        return Err(bad("Confirm each selected title once"));
    }
    let d = ctx.domain;
    let c = ctx.db.connect().await?;
    if let Some(mode) = request.mode {
        // Exercise every membership and exclusion constraint before irreversible file work.
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await?;
        let files = owned_files(&tx, d, &selected).await?;
        let check = confirmed_remove(&tx, d, &selected, &owners, exclude).await;
        tx.rollback().await?;
        check?;
        if files.is_empty() {
            return Err(bad("No files to delete. Choose keep files."));
        }
        let file_ids = files.iter().map(|f| f.0).collect();
        let scope = selected.clone();
        let guard: deletion::Precondition = Box::new(move |c| {
            Box::pin(async move {
                let current = owned_files(c, d, &scope)
                    .await
                    .map_err(|e| crate::recycle_bin::Error(e.0, e.1, e.2))?;
                Ok((current != files).then_some("library_files_changed"))
            })
        });
        deletion::delete_files_if(ctx.db.clone(), d, file_ids, mode, Some(guard))
            .await
            .map_err(|e| Error(e.0, e.1, e.2))?;
    }
    let mut deleted = Vec::new();
    let mut remaining = owners;
    if request.delete_files {
        for owner in &mut remaining {
            if owner.file_count > 0 {
                deleted.push(owner.id);
                owner.file_count = 0;
            }
        }
    }
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    // Only adjust new owner events from this write transaction, never prior uses of the same ID.
    let watermark = if deleted.is_empty() {
        None
    } else {
        Some(
            tx.query(
                "SELECT coalesce(max(sequence),0) FROM notification_events",
                (),
            )
            .await?
            .next()
            .await?
            .ok_or_else(dependency)?
            .get::<i64>(0)?,
        )
    };
    if let Err(e) = confirmed_remove(&tx, d, &selected, &remaining, exclude).await {
        tx.rollback().await?;
        return Err(e);
    }
    if let Some(after) = watermark {
        tx.execute("UPDATE notification_events SET payload_json=json_set(payload_json,'$.deleted_files',1)
            WHERE sequence>? AND kind='delete' AND scope=? AND subject_id IN (SELECT value FROM json_each(?))",
            params![after,d.name(),serde_json::to_string(&deleted).map_err(|_|bad("Invalid library selection"))?]).await?;
    }
    tx.commit().await.map_err(storage)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn owned_files(
    c: &Connection,
    d: Domain,
    selected: &[i64],
) -> Result<Vec<(i64, i64, String)>> {
    let table = if d == Domain::Tv {
        "episode_files"
    } else {
        "movie_files"
    };
    let owner = d.target();
    let mut rows = c
        .query(
            &format!(
                "SELECT f.id,f.{owner},f.path FROM {table} f WHERE f.{owner} IN ({}) AND {} ORDER BY f.id LIMIT {}",
                placeholders(selected.len()),
                crate::media_files::active_file_sql(d.name()),
                deletion::MAX_DELETE_IDS + 1
            ),
            libsql::params_from_iter(selected.iter().copied()),
        )
        .await?;
    let mut files = Vec::new();
    while let Some(row) = rows.next().await? {
        if files.len() == deletion::MAX_DELETE_IDS {
            return Err(bad("Delete at most 50 files at once"));
        }
        files.push((row.get(0)?, row.get(1)?, row.get(2)?));
    }
    Ok(files)
}

async fn confirmed_remove(
    c: &Connection,
    d: Domain,
    selected: &[i64],
    owners: &[RemovalOwner],
    exclude: bool,
) -> Result<()> {
    let items = fetch(
        c,
        d,
        &format!("r.id IN ({})", placeholders(selected.len())),
        selected.iter().copied().map(Value::Integer).collect(),
        "r.id",
        MAX_IDS as i64,
        0,
        false,
    )
    .await?;
    if items.len() != owners.len() {
        return Err(missing());
    }
    for item in items {
        let external_id = item.tvdb_id.or(item.tmdb_id);
        if !owners.iter().any(|o| {
            o.id == item.id
                && o.path == item.path
                && o.external_id == external_id
                && o.file_count == item.statistics.file_count
        }) {
            return Err(Error(
                StatusCode::CONFLICT,
                "library_changed",
                "The library changed. Reload and confirm again.",
            ));
        }
        if exclude {
            let input = ExclusionInput {
                media_type: d,
                external_id: external_id
                    .ok_or_else(|| bad("Cannot exclude a title without an external ID"))?,
                title: item.title,
                year: item.year,
            };
            exclusions::add_in(c, &input)
                .await
                .map_err(|e| Error(e.status, e.code, "Could not save the import-list exclusion"))?;
        }
    }
    remove(c, d, selected).await
}

fn dependency() -> Error {
    in_use("Something in the library still depends on this title. Reload and try again.")
}

fn in_use(message: &'static str) -> Error {
    Error(StatusCode::CONFLICT, "library_in_use", message)
}

/// The first work still running for a guarded title, as the reason shown to the user.
fn busy(kind: &str) -> Error {
    in_use(match kind {
        "refresh" => "This title is being refreshed. Wait for it to finish, then remove it.",
        "rescan" => {
            "The files of this title are being rescanned. Wait for it to finish, then remove it."
        }
        "rename" => {
            "The files of this title are being renamed. Wait for it to finish, then remove it."
        }
        "move" => {
            "The folder of this title is being moved. Wait for the move to finish or settle it, then remove the title."
        }
        "search" => {
            "A search for this title is still running. Wait for it to finish or cancel it, then remove the title."
        }
        "delete" => {
            "A file of this title is still being deleted. Wait for it to finish, then remove the title."
        }
        "grab" => {
            "A release for this title is being sent to a download client. Wait for it to finish, then remove the title."
        }
        "import" => {
            "An import for this title has not finished. Wait for it, or retry it if it stopped with an error, then remove the title."
        }
        _ => return dependency(),
    })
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
    let import_target = if d == Domain::Tv {
        "o.episode_id IN (SELECT id FROM episodes WHERE series_id IN (SELECT owner_id FROM membership_removal_guard))"
    } else {
        "o.movie_id IN (SELECT owner_id FROM membership_removal_guard)"
    };
    // Records of finished work keep the IDs of what they were about and never hold a title.
    // Only work that still needs the live rows does, and none of it is tied by a foreign key.
    let active = "('queued','running','retry_wait')";
    let dependencies = format!(
        "SELECT 'refresh' FROM metadata_refresh_commands WHERE {owner} IN ({owners}) AND status IN {active}
      UNION ALL SELECT 'move' FROM moving_owners WHERE media_type=?1 AND owner_id IN ({owners})
      UNION ALL SELECT 'rescan' FROM rescan_commands WHERE {owner} IN ({owners}) AND status IN {active}
      UNION ALL SELECT 'rename' FROM rename_command_targets t JOIN rename_commands r ON r.id=t.command_id WHERE t.{owner} IN ({owners}) AND r.status IN {active}
      UNION ALL SELECT 'rename' FROM rename_items WHERE {owner} IN ({owners}) AND state='planned'
      UNION ALL SELECT 'search' FROM search_commands s WHERE s.media_type=?1 AND s.status IN {active} AND ({search})
      UNION ALL SELECT 'delete' FROM file_deletions WHERE media_type=?1 AND owner_id IN ({owners}) AND phase NOT IN ('complete','aborted')
      UNION ALL SELECT 'delete' FROM upgrade_recycles WHERE media_type=?1 AND owner_id IN ({owners}) AND phase IN ('admitted','copied')
      UNION ALL SELECT 'grab' FROM rss_candidates WHERE media_type=?1 AND {owner} IN ({owners}) AND status IN ('prepared','submitting','reconciling')
      UNION ALL SELECT 'import' FROM download_processing p JOIN rss_candidates r ON r.id=p.candidate_id WHERE r.media_type=?1 AND r.{owner} IN ({owners}) AND p.status IN ('checking','importing')
      UNION ALL SELECT 'import' FROM downloaded_scan_reserved_children WHERE {owner} IN ({owners})
      UNION ALL SELECT 'import' FROM operations o JOIN import_journal j ON j.operation_id=o.id WHERE j.phase NOT IN ('preview','complete') AND {import_target}
      UNION ALL SELECT 'import' FROM operations o JOIN manual_import_commands m ON m.operation_id=o.id WHERE m.status IN {active} AND {import_target}
      LIMIT 1"
    );
    if let Some(row) = c.query(&dependencies, [media]).await?.next().await? {
        return Err(busy(&row.get::<String>(0)?));
    }
    // A release waiting for its delay has not been sent anywhere. It goes with the title.
    c.execute(
        &format!("UPDATE rss_candidates SET status='cancelled',private_payload=NULL,not_before=NULL,error_code=NULL,updated_at=max(updated_at,unixepoch())
          WHERE media_type=? AND status='pending' AND {owner} IN ({owners})"),
        [media],
    )
    .await
    .map_err(storage)?;
    let mut steps = vec![
        format!("DELETE FROM blocklist_entries WHERE {owner} IN ({owners})"),
        // Their failed releases leave the blocklist too. The history of the downloads stays.
        format!(
            "UPDATE download_failures SET allowed_at=unixepoch() WHERE allowed_at IS NULL AND candidate_id IN (SELECT id FROM rss_candidates WHERE {owner} IN ({owners}))"
        ),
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
    // Unlike a removal the user asked for, an automatic one must not discard what is left.
    if c.query("SELECT 1 FROM import_list_additions WHERE movie_id=?1 UNION ALL SELECT 1 FROM blocklist_entries WHERE movie_id=?1 LIMIT 1",[id]).await?.next().await?.is_some() {
        return Err(dependency());
    }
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
