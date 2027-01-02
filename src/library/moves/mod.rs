//! Confirmed, typed folder moves. The preview stores the exact plan. Admission
//! is all-or-none, then each owner has an independently recoverable journal.
use super::*;
use crate::{commands, import};
use axum::routing::post;
use libsql::TransactionBehavior;
use uuid::Uuid;
mod disk;
mod worker;
pub(crate) use worker::step;

// Reserve room for two full editor previews, but only one full active queue.
const MAX_PREVIEW_ROWS: usize = 2 * MAX_IDS;
const PREVIEW_TTL: i64 = 900;

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct MovePreview {
    pub owner_ids: Vec<i64>,
    pub destination_root_id: i64,
    pub apply_naming: bool,
    #[ts(optional)]
    pub folder_name: Option<String>,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct MoveConfirmation {
    pub preview_id: Uuid,
    pub confirm: bool,
}
#[derive(Serialize, ts_rs::TS)]
pub struct MoveBatch {
    pub id: Uuid,
    pub media_type: Domain,
    pub items: Vec<MoveItem>,
}
#[derive(Serialize, ts_rs::TS)]
pub struct MoveItem {
    pub owner_id: i64,
    pub source: String,
    pub destination: String,
    pub recovery: Option<String>,
    pub file_count: u32,
    pub bytes: u64,
    pub phase: String,
    pub error_code: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Plan {
    media: Domain,
    owner: i64,
    root: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    folder_name: Option<String>,
    source: String,
    destination: String,
    incarnation: i64,
    external: Option<i64>,
    naming_revision: Option<i64>,
    files: Vec<(i64, String)>,
    stage: String,
    recovery: Option<String>,
    proof: disk::Proof,
}
impl Plan {
    fn item(&self, phase: String, error_code: Option<String>) -> Result<MoveItem> {
        Ok(MoveItem {
            owner_id: self.owner,
            source: self.source.clone(),
            destination: self.destination.clone(),
            recovery: self.recovery.clone(),
            file_count: self.proof.count() as u32,
            bytes: self.proof.bytes()?,
            phase,
            error_code,
        })
    }
}
fn changed() -> Error {
    Error(
        StatusCode::CONFLICT,
        "library_move_conflict",
        "Folder identity, contents, destination or pending file work conflicts with this move",
    )
}
fn now() -> Result<i64> {
    commands::now().map_err(|_| changed())
}
async fn local(db: &Arc<Database>) -> Result<crate::db::PooledConnection> {
    commands::connection(db).await.map_err(|_| {
        Error(
            StatusCode::SERVICE_UNAVAILABLE,
            "move_unavailable",
            "Local writable storage is required",
        )
    })
}

pub(super) fn routes(media: Domain) -> Router<Context> {
    let base = format!("/api/v1/{}/library-moves", media.name());
    Router::new()
        .route(&base, get(list).post(admit))
        .route(&format!("{base}/preview"), post(preview))
        .route(&format!("{base}/{{id}}"), get(detail))
        .route(&format!("{base}/{{id}}/cancel"), post(cancel))
        .route(&format!("{base}/{{id}}/retry"), post(retry))
}
fn file_table(media: Domain) -> &'static str {
    if media == Domain::Tv {
        "episode_files"
    } else {
        "movie_files"
    }
}

#[derive(PartialEq)]
struct Facts {
    source: String,
    destination: String,
    incarnation: i64,
    external: Option<i64>,
    naming_revision: Option<i64>,
    files: Vec<(i64, String)>,
}
async fn facts(
    c: &Connection,
    media: Domain,
    id: i64,
    root: i64,
    naming: bool,
    folder_name: Option<&str>,
) -> Result<Facts> {
    let domain = media.name();
    let table = media.table();
    let external = if media == Domain::Tv {
        "o.tvdb_id"
    } else {
        "(SELECT tmdb_id FROM movie_metadata WHERE id=o.metadata_id)"
    };
    let row=c.query(&format!("SELECT o.path,r.path,i.id,{external} FROM {table} o JOIN library_move_incarnations i ON i.owner_id=o.id AND i.media_type=?1 JOIN root_folders r ON r.media_type=?1 AND r.id=?2 WHERE o.id=?3"),params![domain,root,id]).await?.next().await?.ok_or_else(missing)?;
    let source: String = row.get(0)?;
    let base: String = row.get(1)?;
    if path(&source)? != source || path(&base)? != base {
        return Err(changed());
    }
    // A library path declaration alone cannot confer authority to relocate
    // an arbitrary directory. Both roots must be configured for this domain.
    if c.query("SELECT 1 FROM root_folders WHERE media_type=?1 AND substr(?2,1,length(path)+1)=path||'/' LIMIT 1",params![domain,source.as_str()]).await?.next().await?.is_none(){return Err(changed());}
    let (naming_revision, rendered) = if naming {
        let mut result = crate::naming::plan::render_folder(c, media, &[id])
            .await
            .map_err(|_| changed())?;
        let f = result.folders.pop().ok_or_else(changed)?;
        let name = if f.unchanged || result.format.is_none() {
            f.old_abs
        } else {
            f.new_abs.ok_or_else(changed)?
        };
        (Some(result.revision), name)
    } else {
        (None, source.clone())
    };
    let leaf = folder_name.unwrap_or(rendered.rsplit_once('/').ok_or_else(changed)?.1);
    let destination = format!("{base}/{leaf}");
    if leaf.starts_with('.') || leaf.contains('/') || path(&destination)? != destination {
        return Err(changed());
    }
    let mut files = Vec::new();
    let mut rows = c
        .query(
            &format!(
                "SELECT id,path FROM {} WHERE {}=? ORDER BY id LIMIT 1025",
                file_table(media),
                media.target()
            ),
            [id],
        )
        .await?;
    while let Some(r) = rows.next().await? {
        let file: String = r.get(1)?;
        if files.len() >= 1024
            || !file.starts_with(&format!("{source}/"))
            || path(&file)? != file
            || destination.len() + file.len() - source.len() > 4096
        {
            return Err(changed());
        }
        files.push((r.get(0)?, file));
    }
    Ok(Facts {
        source,
        destination,
        incarnation: row.get(2)?,
        external: row.get(3)?,
        naming_revision,
        files,
    })
}

// Existing filesystem claims are rejected before admission. The migration
// fences later writes until the matching path update and outbox commit.
async fn available(c: &Connection, media: Domain, id: i64, source: &str, dest: &str) -> Result<()> {
    let key = media.target();
    let active = "('queued','running','retry_wait')";
    let busy=format!("SELECT 1 FROM rescan_commands WHERE {key}=?1 AND status IN {active}
      UNION ALL SELECT 1 FROM rename_command_targets t JOIN rename_commands r ON r.id=t.command_id WHERE t.{key}=?1 AND r.status IN {active}
      UNION ALL SELECT 1 FROM rename_items WHERE {key}=?1 AND state='planned'
      UNION ALL SELECT 1 FROM file_deletions WHERE media_type=?2 AND owner_id=?1 AND phase NOT IN ('complete','aborted')
      UNION ALL SELECT 1 FROM upgrade_recycles WHERE media_type=?2 AND owner_id=?1 AND phase IN ('admitted','copied')
      UNION ALL SELECT 1 FROM import_journal j JOIN operations o ON o.id=j.operation_id WHERE (j.phase NOT IN ('preview','complete') OR EXISTS(SELECT 1 FROM manual_import_commands cmd WHERE cmd.operation_id=o.id AND cmd.status IN {active}))
        AND (substr(o.destination,1,length(?3)+1)=?3||'/' OR substr(o.source,1,length(?3)+1)=?3||'/'
          OR substr(o.destination,1,length(?4)+1)=?4||'/' OR substr(o.source,1,length(?4)+1)=?4||'/')
      UNION ALL SELECT 1 FROM root_folders WHERE substr(path||'/',1,length(?3)+1)=?3||'/' OR substr(path||'/',1,length(?4)+1)=?4||'/'
      UNION ALL SELECT 1 FROM (SELECT path FROM series WHERE ?2!='tv' OR id!=?1 UNION ALL SELECT path FROM movies WHERE ?2!='movies' OR id!=?1
        UNION ALL SELECT path FROM episode_files WHERE ?2!='tv' OR series_id!=?1 UNION ALL SELECT path FROM movie_files WHERE ?2!='movies' OR movie_id!=?1)
        WHERE substr(path||'/',1,length(?3)+1)=?3||'/' OR substr(?3||'/',1,length(path)+1)=path||'/'
          OR substr(path||'/',1,length(?4)+1)=?4||'/' OR substr(?4||'/',1,length(path)+1)=path||'/' LIMIT 1");
    if c.query(&busy, params![id, media.name(), source, dest])
        .await?
        .next()
        .await?
        .is_some()
    {
        return Err(changed());
    }
    Ok(())
}
async fn recheck(c: &Connection, p: &Plan) -> Result<()> {
    let fresh = facts(
        c,
        p.media,
        p.owner,
        p.root,
        p.naming_revision.is_some(),
        p.folder_name.as_deref(),
    )
    .await?;
    if fresh.source == fresh.destination
        || fresh.incarnation != p.incarnation
        || fresh.external != p.external
        || fresh.source != p.source
        || fresh.destination != p.destination
        || fresh.files != p.files
        || fresh.naming_revision != p.naming_revision
    {
        return Err(changed());
    }
    available(c, p.media, p.owner, &p.source, &p.destination).await
}
fn protect_state(state_path: &std::path::Path, source: &str, destination: &str) -> Result<()> {
    let state = state_path.canonicalize().map_err(|_| changed())?;
    if state.starts_with(source) || state.starts_with(destination) {
        return Err(changed());
    }
    Ok(())
}

async fn prepare(
    c: &Connection,
    guard: &import::DeletionGuard,
    state_path: &std::path::Path,
    media: Domain,
    id: i64,
    req: &MovePreview,
) -> Result<Plan> {
    let f = facts(
        c,
        media,
        id,
        req.destination_root_id,
        req.apply_naming,
        req.folder_name.as_deref(),
    )
    .await?;
    if f.source == f.destination {
        return Err(changed());
    }
    available(c, media, id, &f.source, &f.destination).await?;
    let state_path = state_path.to_owned();
    let src = f.source.clone();
    let dst = f.destination.clone();
    let proof = guard
        .run_blocking(move || {
            protect_state(&state_path, &src, &dst)?;
            disk::inspect(&src, &dst)
        })
        .await
        .map_err(|_| changed())??;
    if f.files
        .iter()
        .any(|(_, path)| !proof.contains(&path[f.source.len() + 1..]))
    {
        return Err(changed());
    }
    let suffix = Uuid::new_v4();
    let old_parent = f.source.rsplit_once('/').ok_or_else(changed)?.0;
    let recovery = proof
        .cross()
        .then(|| format!("{old_parent}/.hrrdarr-recovery-{suffix}"));
    Ok(Plan {
        media,
        owner: id,
        root: req.destination_root_id,
        folder_name: req.folder_name.clone(),
        source: f.source,
        destination: f.destination,
        incarnation: f.incarnation,
        external: f.external,
        naming_revision: f.naming_revision,
        files: f.files,
        stage: format!(".hrrdarr-stage-{suffix}"),
        recovery,
        proof,
    })
}
fn validate(req: &MovePreview) -> Result<()> {
    if req.owner_ids.is_empty()
        || req.owner_ids.len() > MAX_IDS
        || req.owner_ids.iter().any(|v| *v <= 0)
        || req.owner_ids.iter().collect::<BTreeSet<_>>().len() != req.owner_ids.len()
        || req.destination_root_id <= 0
    {
        return Err(bad(
            "Choose 1 to 200 distinct owners and a destination root",
        ));
    }
    if let Some(name) = &req.folder_name
        && (req.owner_ids.len() != 1
            || req.apply_naming
            || name.is_empty()
            || name.len() > 255
            || name.trim() != name
            || name.starts_with('.')
            || name.contains(['/', '\\'])
            || name.chars().any(char::is_control))
    {
        return Err(bad(
            "Choose one title and a single folder name without separators, a leading dot or surrounding spaces",
        ));
    }
    Ok(())
}

async fn update_paths(
    tx: &Connection,
    media: Domain,
    owner: i64,
    incarnation: i64,
    source: &str,
    destination: &str,
    count: usize,
) -> Result<()> {
    let table = media.table();
    let files = file_table(media);
    let column = media.target();
    if tx.execute(&format!("UPDATE {table} SET path=?1 WHERE id=?2 AND path=?3 AND EXISTS(SELECT 1 FROM library_move_incarnations WHERE media_type=?4 AND owner_id=?2 AND id=?5)"),params![destination,owner,source,media.name(),incarnation]).await?!=1{return Err(changed());}
    let changed_count=tx.execute(&format!("UPDATE {files} SET path=?1||substr(path,length(?2)+1) WHERE {column}=?3 AND substr(path,1,length(?2)+1)=?2||'/'"),params![destination,source,owner]).await?;
    if changed_count != count as u64 {
        return Err(changed());
    }
    Ok(())
}

pub(crate) async fn change_folder(
    db: Arc<Database>,
    domain: Domain,
    owner_ids: Vec<i64>,
    root: &str,
    folder_name: Option<String>,
    move_files: bool,
    settings: Option<Patch>,
) -> Result<()> {
    let c = local(&db).await?;
    let root_id = c
        .query(
            "SELECT id FROM root_folders WHERE media_type=? AND path=?",
            params![domain.name(), root],
        )
        .await?
        .next()
        .await?
        .ok_or_else(|| bad("Choose a configured root for this library"))?
        .get(0)?;
    let req = MovePreview {
        owner_ids,
        destination_root_id: root_id,
        apply_naming: false,
        folder_name,
    };
    if move_files {
        let ctx = Context { db, domain };
        let _ = prepare_batch(ctx, req, Some((root, settings.as_ref()))).await?;
        return Ok(());
    }
    validate(&req)?;
    let guard = import::acquire_deletion_guard(&db, "repoint").map_err(|_| changed())?;
    let mut checked = Vec::new();
    let mut paths = BTreeSet::new();
    for &owner in &req.owner_ids {
        let f = facts(
            &c,
            domain,
            owner,
            root_id,
            false,
            req.folder_name.as_deref(),
        )
        .await?;
        if f.destination.rsplit_once('/').map(|v| v.0) != Some(root)
            || !paths.insert(f.destination.to_lowercase())
        {
            return Err(changed());
        }
        if f.source != f.destination {
            let destination = f.destination.clone();
            guard
                .run_blocking(move || disk::check_destination(&destination))
                .await
                .map_err(|_| changed())??;
        }
        checked.push((owner, f));
    }
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        for (owner, f) in checked {
            if facts(
                &tx,
                domain,
                owner,
                root_id,
                false,
                req.folder_name.as_deref(),
            )
            .await?
                != f
            {
                return Err(changed());
            }
            if let Some(settings) = &settings {
                apply_update(&tx, domain, owner, settings, None).await?;
            }
            if f.source == f.destination {
                continue;
            }
            available(&tx, domain, owner, &f.source, &f.destination).await?;
            update_paths(
                &tx,
                domain,
                owner,
                f.incarnation,
                &f.source,
                &f.destination,
                f.files.len(),
            )
            .await?;
        }
        Ok(())
    }
    .await;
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

async fn preview(
    State(ctx): State<Context>,
    q: RawQuery,
    input: std::result::Result<Json<MovePreview>, JsonRejection>,
) -> Result<Json<MoveBatch>> {
    no_query(q)?;
    prepare_batch(ctx, body(input)?, None).await
}

// V3 confirms immediately. Never publish a separately confirmable preview if settings fail.
async fn prepare_batch(
    ctx: Context,
    req: MovePreview,
    immediate: Option<(&str, Option<&Patch>)>,
) -> Result<Json<MoveBatch>> {
    validate(&req)?;
    let c = local(&ctx.db).await?;
    let guard = import::acquire_deletion_guard(&ctx.db, "move-preview").map_err(|_| changed())?;
    let mut batch = MoveBatch {
        id: Uuid::new_v4(),
        media_type: ctx.domain,
        items: vec![],
    };
    // Owned remote workers anchor local state at their locked identity file.
    // Protect it from relocation just like a local database, failing closed if absent.
    let state_path = ctx.db.backup_path().ok_or_else(changed)?;
    let mut plans = vec![];
    let mut paths = BTreeSet::new();
    for &owner in &req.owner_ids {
        match prepare(&c, &guard, state_path, ctx.domain, owner, &req).await {
            Ok(p) if paths.insert(p.destination.to_lowercase()) => {
                batch.items.push(p.item("preview".into(), None)?);
                let data = serde_json::to_string(&p).map_err(|_| changed())?;
                if data.len() > 262144 {
                    return Err(changed());
                }
                plans.push(data);
            }
            Err(e) if e.0.is_server_error() => return Err(e),
            _ => {
                let f = facts(
                    &c,
                    ctx.domain,
                    owner,
                    req.destination_root_id,
                    req.apply_naming,
                    req.folder_name.as_deref(),
                )
                .await
                .ok();
                let reason = if f.as_ref().is_some_and(|v| v.source == v.destination) {
                    "already_in_folder"
                } else {
                    "source_destination_or_activity_conflict"
                };
                batch.items.push(MoveItem {
                    owner_id: owner,
                    source: f.as_ref().map(|v| v.source.clone()).unwrap_or_default(),
                    destination: f.map(|v| v.destination).unwrap_or_default(),
                    recovery: None,
                    file_count: 0,
                    bytes: 0,
                    phase: "blocked".into(),
                    error_code: Some(reason.into()),
                });
            }
        }
    }
    if let Some((root, _)) = immediate
        && batch.items.iter().any(|item| {
            item.phase != "preview" || item.destination.rsplit_once('/').map(|v| v.0) != Some(root)
        })
    {
        return Err(changed());
    }
    if plans.len() != batch.items.len() {
        return Ok(Json(batch));
    }
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let timestamp = now()?;
    tx.execute(
        "DELETE FROM library_moves WHERE phase='preview' AND created_at<?",
        [timestamp - PREVIEW_TTL],
    )
    .await?;
    if tx
        .query(
            "SELECT count(*) FROM library_moves WHERE phase='preview'",
            (),
        )
        .await?
        .next()
        .await?
        .ok_or_else(changed)?
        .get::<i64>(0)?
        + plans.len() as i64
        > MAX_PREVIEW_ROWS as i64
    {
        return Err(changed());
    }
    for (item, data) in batch.items.iter().zip(plans) {
        tx.execute("INSERT INTO library_moves(batch_id,media_type,owner_id,root_id,old_path,new_path,plan_json,created_at,phase) VALUES(?,?,?,?,?,?,?,?,'preview')",params![batch.id.to_string(),ctx.domain.name(),item.owner_id,req.destination_root_id,item.source.as_str(),item.destination.as_str(),data,timestamp]).await?;
    }
    if let Some((_, settings)) = immediate {
        if let Some(settings) = settings {
            for &owner in &req.owner_ids {
                apply_update(&tx, ctx.domain, owner, settings, None).await?;
            }
        }
        queue(&tx, ctx.domain, batch.id).await?;
    }
    tx.commit().await?;
    Ok(Json(batch))
}

fn decode(data: String) -> Result<Plan> {
    serde_json::from_str(&data).map_err(|_| changed())
}
async fn read(c: &Connection, media: Domain, id: Uuid) -> Result<Json<MoveBatch>> {
    let mut rows=c.query("SELECT plan_json,phase,error_code FROM library_moves WHERE batch_id=? AND media_type=? ORDER BY owner_id LIMIT ?",params![id.to_string(),media.name(),(MAX_IDS + 1) as i64]).await?;
    let mut items = Vec::new();
    while let Some(row) = rows.next().await? {
        items.push(decode(row.get(0)?)?.item(row.get(1)?, row.get(2)?)?);
    }
    if items.is_empty() {
        return Err(missing());
    }
    if items.len() > MAX_IDS {
        return Err(changed());
    }
    Ok(Json(MoveBatch {
        id,
        media_type: media,
        items,
    }))
}
async fn detail(
    State(ctx): State<Context>,
    q: RawQuery,
    Path(id): Path<Uuid>,
) -> Result<Json<MoveBatch>> {
    no_query(q)?;
    read(&*local(&ctx.db).await?, ctx.domain, id).await
}
async fn list(State(ctx): State<Context>, q: RawQuery) -> Result<Json<Vec<Uuid>>> {
    no_query(q)?;
    let c = local(&ctx.db).await?;
    let mut rows=c.query("SELECT batch_id FROM library_moves WHERE media_type=? AND phase!='preview' GROUP BY batch_id ORDER BY max(phase IN ('queued','moving','attention')) DESC,max(created_at) DESC,batch_id LIMIT 100",[ctx.domain.name()]).await?;
    let mut ids = vec![];
    while let Some(r) = rows.next().await? {
        ids.push(r.get::<String>(0)?.parse().map_err(|_| changed())?);
    }
    Ok(Json(ids))
}
async fn admit(
    State(ctx): State<Context>,
    q: RawQuery,
    input: std::result::Result<Json<MoveConfirmation>, JsonRejection>,
) -> Result<(StatusCode, Json<MoveBatch>)> {
    no_query(q)?;
    let req = body(input)?;
    if !req.confirm {
        return Err(bad("Explicit confirmation of this preview is required"));
    }
    let id = req.preview_id;
    let c = local(&ctx.db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        queue(&tx, ctx.domain, id).await?;
        read(&tx, ctx.domain, id).await
    }
    .await;
    match result {
        Ok(batch) => {
            tx.commit().await?;
            Ok((StatusCode::ACCEPTED, batch))
        }
        Err(e) => {
            tx.rollback().await?;
            Err(e)
        }
    }
}

async fn queue(tx: &Connection, domain: Domain, id: Uuid) -> Result<()> {
    let mut rows=tx.query("SELECT plan_json,created_at FROM library_moves WHERE batch_id=? AND media_type=? AND phase='preview' ORDER BY owner_id LIMIT ?",params![id.to_string(),domain.name(),(MAX_IDS + 1) as i64]).await?;
    let mut plans = vec![];
    while let Some(r) = rows.next().await? {
        if r.get::<i64>(1)? < now()? - PREVIEW_TTL || plans.len() >= MAX_IDS {
            return Err(changed());
        }
        plans.push(decode(r.get(0)?)?);
    }
    drop(rows);
    if !plans.is_empty() {
        let count = tx
            .query("SELECT count(*) FROM moving_owners", ())
            .await?
            .next()
            .await?
            .ok_or_else(changed)?
            .get::<i64>(0)?;
        if count + plans.len() as i64 > MAX_IDS as i64 {
            return Err(changed());
        }
    }
    for p in &plans {
        recheck(tx, p).await?;
        if tx.query("SELECT 1 FROM moving_paths WHERE substr(path||'/',1,length(?1)+1)=?1||'/' OR substr(?1||'/',1,length(path)+1)=path||'/' OR substr(path||'/',1,length(?2)+1)=?2||'/' OR substr(?2||'/',1,length(path)+1)=path||'/' LIMIT 1",params![p.source.as_str(),p.destination.as_str()]).await?.next().await?.is_some(){return Err(changed());}
        tx.execute("UPDATE library_moves SET phase='queued' WHERE batch_id=? AND owner_id=? AND phase='preview'",params![id.to_string(),p.owner]).await?;
    }
    Ok(())
}
async fn cancel(
    State(ctx): State<Context>,
    q: RawQuery,
    Path(id): Path<Uuid>,
) -> Result<Json<MoveBatch>> {
    no_query(q)?;
    let c = local(&ctx.db).await?;
    if c.execute("UPDATE library_moves SET phase='cancelled' WHERE batch_id=? AND media_type=? AND phase='queued'",params![id.to_string(),ctx.domain.name()]).await?==0{return Err(changed());}
    read(&c, ctx.domain, id).await
}
async fn retry(
    State(ctx): State<Context>,
    q: RawQuery,
    Path(id): Path<Uuid>,
) -> Result<Json<MoveBatch>> {
    no_query(q)?;
    let c = local(&ctx.db).await?;
    if c.execute("UPDATE library_moves SET phase='moving',error_code=NULL WHERE batch_id=? AND media_type=? AND phase='attention'",params![id.to_string(),ctx.domain.name()]).await?==0{return Err(changed());}
    read(&c, ctx.domain, id).await
}

#[test]
fn move_state_guard_excludes_both_paths_and_requires_a_resolvable_anchor() {
    let state = std::env::current_exe().unwrap().canonicalize().unwrap();
    let parent = state.parent().unwrap().to_str().unwrap();
    let sibling = format!("{parent}-media");
    assert!(protect_state(&state, parent, &sibling).is_err());
    assert!(protect_state(&state, &sibling, parent).is_err());
    assert!(protect_state(&state, &sibling, &format!("{sibling}-new")).is_ok());
    assert!(protect_state(&state.join("missing"), &sibling, &format!("{sibling}-new")).is_err());
}
