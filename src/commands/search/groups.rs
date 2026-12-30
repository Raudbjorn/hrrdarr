//! Group admission and cancellation use the same writer as ordinary searches.
//! Each child retains the standard worker's source, target and submission fences.
use super::*;
use crate::wanted::{TvScope, WantedKind};

const MAX_GROUPS: i64 = 256;
const MAX_MEMBERS: usize = 256;
const MAX_SOURCES: i64 = 128;
const REUSE_SECONDS: i64 = 120;

#[derive(Deserialize, ts_rs::TS)]
#[ts(rename = "TvSearchGroupInput")]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    request_id: Uuid,
    series_id: i64,
    #[serde(default, deserialize_with = "super::super::present")]
    #[ts(optional)]
    season: Option<u16>,
}

#[derive(Serialize, ts_rs::TS)]
#[ts(rename = "TvSearchGroup")]
pub(crate) struct Group {
    pub id: Uuid,
    request_id: Option<Uuid>,
    pub series_id: i64,
    pub season: Option<i64>,
    indexer_id: Uuid,
    indexer_revision: i64,
    pub created_at: i64,
    #[serde(skip)]
    #[ts(skip)]
    pub started_at: Option<i64>,
    #[serde(skip)]
    #[ts(skip)]
    pub completed_at: Option<i64>,
    pub status: CommandStatus,
    pub total: u32,
    pub completed: u32,
    pub failed: u32,
    pub cancelled: u32,
    commands: Vec<Member>,
    skipped_sources: Vec<Skipped>,
}
#[derive(Serialize, ts_rs::TS)]
#[ts(rename = "TvSearchGroupMember")]
pub(crate) struct Member {
    command_id: Uuid,
    episode_id: i64,
    status: CommandStatus,
    error_code: Option<String>,
}

/// A configured automatic-search indexer a group could not use, and why.
#[derive(Deserialize, Serialize, ts_rs::TS)]
#[ts(rename = "TvSearchGroupSkippedSource")]
#[serde(deny_unknown_fields)]
pub(crate) struct Skipped {
    indexer_id: Uuid,
    reason: String,
}

/// Closed vocabulary of reasons an indexer was not used by a group.
const SKIP_REASONS: [&str; 7] = [
    "provider_changed",
    "indexer_backoff",
    "tag_mismatch",
    "download_client_unavailable",
    "provider_unavailable",
    "protocol_mismatch",
    "unsupported_target",
];
/// Reasons that clear without a configuration change. An admission that lost only these
/// is an outage to retry, never a series that nothing can search.
fn transient(reason: &str) -> bool {
    matches!(
        reason,
        "indexer_backoff" | "download_client_unavailable" | "provider_unavailable"
    )
}
fn skipped(json: &str) -> Result<Vec<Skipped>> {
    let skipped: Vec<Skipped> = serde_json::from_str(json).map_err(|_| bad())?;
    if skipped.len() > MAX_SOURCES as usize
        || skipped
            .iter()
            .any(|s| !SKIP_REASONS.contains(&s.reason.as_str()))
    {
        return Err(bad());
    }
    Ok(skipped)
}

pub(crate) async fn summaries(c: &Connection, id: Option<Uuid>) -> Result<Vec<Group>> {
    let mut rows=c.query("SELECT g.id,g.series_id,g.season,g.indexer_id,g.indexer_revision,g.created_at,
        count(*),sum(m.status='succeeded'),sum(m.status='failed'),sum(m.status='cancelled'),sum(m.status='running'),g.request_id,g.skipped_json,
        min(c.started_at),CASE WHEN count(c.completed_at)=count(*) THEN max(c.completed_at) END
        FROM tv_search_groups g JOIN tv_search_members m ON g.id=m.group_id
        LEFT JOIN search_commands c ON c.id=m.command_id AND c.media_type='tv'
        WHERE ?1 IS NULL OR g.id=?1 GROUP BY g.id ORDER BY g.created_at DESC,g.id LIMIT ?2",
        params![id.map(|v|v.to_string()),MAX_GROUPS+1]).await?;
    let mut result = Vec::new();
    while let Some(r) = rows.next().await? {
        let [total, completed, failed, cancelled, running] =
            [6, 7, 8, 9, 10].map(|i| r.get::<i64>(i));
        let (total, completed, failed, cancelled) = (
            total? as u32,
            completed? as u32,
            failed? as u32,
            cancelled? as u32,
        );
        let settled = completed + failed + cancelled;
        let status = if settled < total {
            if running? > 0 || settled > 0 {
                CommandStatus::Running
            } else {
                CommandStatus::Queued
            }
        } else if failed > 0 {
            CommandStatus::Failed
        } else if cancelled > 0 {
            CommandStatus::Cancelled
        } else {
            CommandStatus::Succeeded
        };
        result.push(Group {
            id: uuid(r.get(0)?)?,
            request_id: r.get::<Option<String>>(11)?.map(uuid).transpose()?,
            series_id: r.get(1)?,
            season: r.get(2)?,
            indexer_id: uuid(r.get(3)?)?,
            indexer_revision: r.get(4)?,
            created_at: r.get(5)?,
            started_at: r.get(13)?,
            completed_at: r.get(14)?,
            status,
            total,
            completed,
            failed,
            cancelled,
            commands: vec![],
            skipped_sources: skipped(&r.get::<String>(12)?)?,
        });
    }
    if result.len() > MAX_GROUPS as usize {
        return Err(bad());
    }
    Ok(result)
}

pub(crate) async fn read_group(c: &Connection, id: Uuid) -> Result<Group> {
    let mut group = summaries(c, Some(id))
        .await?
        .pop()
        .ok_or(Error(StatusCode::NOT_FOUND, "search_group_not_found"))?;
    let mut rows=c.query("SELECT command_id,episode_id,status,error_code FROM tv_search_members WHERE group_id=? ORDER BY rowid LIMIT ?",params![id.to_string(),MAX_MEMBERS as i64+1]).await?;
    while let Some(row) = rows.next().await? {
        group.commands.push(Member {
            command_id: uuid(row.get(0)?)?,
            episode_id: row.get(1)?,
            status: CommandStatus::parse(&row.get::<String>(2)?)?,
            error_code: row.get(3)?,
        });
    }
    if group.commands.len() != group.total as usize || group.commands.len() > MAX_MEMBERS {
        return Err(bad());
    }
    Ok(group)
}

// Select every compatible source for the whole title (ordered by priority) and record
// every configured indexer that could not serve it. Client eligibility depends on the
// title's tags and protocol, never on an individual episode number.
async fn sources(
    c: &Connection,
    client: &RefreshClient,
    owner: i64,
    target: &MediaTarget,
    now: i64,
) -> Result<(Vec<rss::RssTarget>, Vec<Skipped>)> {
    let (media, _, _) = target_parts(target);
    let all = list_sources(c, media, MAX_SOURCES + 1).await?;
    if all.len() > MAX_SOURCES as usize {
        return Err(Error(StatusCode::PAYLOAD_TOO_LARGE, "search_source_limit"));
    }
    let mut usable = Vec::new();
    let mut skipped = Vec::new();
    for source in all {
        let indexer = source.indexer_id;
        let skip = |reason: &str| Skipped {
            indexer_id: indexer,
            reason: reason.to_owned(),
        };
        if !rss::valid_target(c, source, SearchMode::Automatic.operation()).await? {
            skipped.push(skip("provider_changed"));
            continue;
        }
        if c.query(
            "SELECT 1 FROM indexer_status WHERE provider_id=?1 AND media_type=?4
            AND config_revision=?2 AND disabled_until>?3",
            params![
                indexer.to_string(),
                source.indexer_revision,
                now,
                domain(media)
            ],
        )
        .await?
        .next()
        .await?
        .is_some()
        {
            skipped.push(skip("indexer_backoff"));
            continue;
        }
        if !crate::providers::indexer_matches_owner(c, indexer, media, owner).await? {
            skipped.push(skip("tag_mismatch"));
            continue;
        }
        match client
            .selection_plan(
                c,
                source.indexer_id,
                target,
                crate::providers::ClientSelection::Default {},
                true,
                now,
            )
            .await
        {
            Ok(plan) if !plan.is_empty() => {
                preflight(c, client, source, SearchMode::Automatic).await?;
                usable.push(source);
            }
            Ok(_) => skipped.push(skip("download_client_unavailable")),
            Err(e)
                if matches!(
                    e.code,
                    "download_client_unavailable"
                        | "provider_changed"
                        | "provider_unavailable"
                        | "protocol_mismatch"
                        | "unsupported_target"
                ) =>
            {
                skipped.push(skip(e.code));
            }
            Err(e) => return Err(Error(StatusCode::SERVICE_UNAVAILABLE, e.code)),
        }
    }
    if !usable.is_empty() {
        return Ok((usable, skipped));
    }
    // Every configured indexer was refused. A reason that clears on its own makes this an
    // outage to retry; permanent reasons cannot serve this title at all.
    if skipped.iter().any(|s| transient(&s.reason)) {
        return Err(Error(
            StatusCode::SERVICE_UNAVAILABLE,
            "search_source_outage",
        ));
    }
    Err(Error(StatusCode::CONFLICT, "search_source_unavailable"))
}

/// Queue one automatic search for a title with the source selection series searches use.
/// `background` applies the rules of a search nobody asked for by hand: an unmonitored or not yet
/// available movie is skipped. Returns the active search when there already is one.
pub(crate) async fn admit_title(
    c: &Connection,
    client: &RefreshClient,
    target: &MediaTarget,
    background: bool,
) -> Result<Option<Uuid>> {
    let id = target_id(target);
    if !(1..=MAX_REVISION).contains(&id) {
        return Err(bad());
    }
    let timestamp = now()?;
    let (media, column, sql) = match target {
        MediaTarget::Episode(_) => (
            "tv",
            "requested_episode_id",
            "SELECT series_id,1,NULL,NULL,NULL,NULL FROM episodes WHERE id=?",
        ),
        MediaTarget::Movie(_) => (
            "movies",
            "requested_movie_id",
            "SELECT m.id,m.monitored,l.minimum_availability,d.in_cinemas,d.digital_release,d.physical_release
             FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id
             LEFT JOIN library_settings l ON l.movie_id=m.id WHERE m.id=?",
        ),
    };
    let row = c
        .query(sql, [id])
        .await?
        .next()
        .await?
        .ok_or(Error(StatusCode::NOT_FOUND, "search_target_not_found"))?;
    let owner = row.get::<i64>(0)?;
    if background {
        let text = |i| row.get::<Option<String>>(i);
        let (minimum, cinema, digital, physical) = (text(2)?, text(3)?, text(4)?, text(5)?);
        let facts = crate::search::MovieReleaseFacts {
            minimum: minimum.as_deref(),
            cinema: cinema.as_deref(),
            digital: digital.as_deref(),
            physical: physical.as_deref(),
        };
        let delay = crate::search::movie_availability_delay(c)
            .await
            .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "storage_error"))?;
        let movie = matches!(target, MediaTarget::Movie(_));
        if row.get::<i64>(1)? != 1
            || (movie && !crate::search::movie_available(&facts, timestamp, delay))
        {
            return Ok(None);
        }
    }
    drop(row);
    if let Some(active) = c
        .query(
            &format!(
                "SELECT id FROM search_commands WHERE media_type=? AND {column}=? AND mode='automatic'
             AND status IN ('queued','running','retry_wait') ORDER BY created_at LIMIT 1"
            ),
            params![media, id],
        )
        .await?
        .next()
        .await?
    {
        return Ok(Some(uuid(active.get(0)?)?));
    }
    let (usable, _) = sources(c, client, owner, target, timestamp).await?;
    let primary = usable[0];
    if command_capacity(c).await? >= MAX_COMMANDS {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
    }
    let id = Uuid::new_v4();
    let captured = identity(c, target).await?;
    insert(
        c,
        id,
        SearchMode::Automatic,
        target,
        &captured,
        primary,
        CommandPriority::Normal,
        timestamp,
        None,
    )
    .await?;
    multi::insert_command_indexers(c, id, &usable).await?;
    Ok(Some(id))
}

pub(crate) async fn admit(
    c: &Connection,
    client: &RefreshClient,
    request: Option<Uuid>,
    series: i64,
    season: Option<i64>,
) -> Result<Group> {
    if !(1..=MAX_REVISION).contains(&series)
        || season.is_some_and(|s| !(0..=65535).contains(&s))
        || request.is_some_and(|id| id.is_nil())
    {
        return Err(bad());
    }
    let timestamp = now()?;
    // V3 has no required request identifier. Coalesce only the exact active
    // scope or a recent duplicate. Explicit keys are bound to one immutable body.
    let existing = if let Some(id) = request {
        c.query(
            "SELECT id FROM tv_search_groups WHERE request_id=?",
            [id.to_string()],
        )
        .await?
        .next()
        .await?
    } else {
        c.query("SELECT id FROM tv_search_groups g WHERE g.request_id IS NULL AND g.series_id=? AND g.season IS ?
          AND (g.created_at>? OR EXISTS(SELECT 1 FROM tv_search_members m WHERE m.group_id=g.id AND m.status IN ('queued','running','retry_wait')))
          ORDER BY created_at DESC LIMIT 1",params![series,season,timestamp-REUSE_SECONDS]).await?.next().await?
    };
    if let Some(r) = existing {
        let group = read_group(c, uuid(r.get(0)?)?).await?;
        if group.series_id != series || group.season != season {
            return Err(conflict());
        }
        return Ok(group);
    }
    let first=c.query("SELECT id FROM episodes WHERE series_id=?1 AND (?2 IS NULL OR season=?2) ORDER BY id LIMIT 1",params![series,season]).await?.next().await?.ok_or(Error(StatusCode::NOT_FOUND,"search_target_not_found"))?.get::<i64>(0)?;
    let (usable, skipped) =
        sources(c, client, series, &MediaTarget::Episode(first), timestamp).await?;
    let primary = usable[0];
    let mut active = std::collections::BTreeSet::new();
    let mut rows=c.query("SELECT requested_episode_id FROM search_commands WHERE media_type='tv' AND status IN ('queued','running','retry_wait') LIMIT ?",[MAX_COMMANDS+1]).await?;
    while let Some(r) = rows.next().await? {
        active.insert(r.get::<i64>(0)?);
    }
    drop(rows);
    let mut targets = vec![];
    for (kind, label) in [
        (WantedKind::Missing, "missing"),
        (WantedKind::Cutoff, "cutoff"),
    ] {
        let scope = TvScope {
            series_id: series,
            season,
            kind,
        };
        let ids = crate::wanted::group_targets(c, scope, primary.indexer_id, timestamp)
            .await?
            .ids;
        if ids.len() > MAX_WANTED_TARGETS {
            return Err(Error(StatusCode::PAYLOAD_TOO_LARGE, "search_group_limit"));
        }
        targets.extend(
            ids.into_iter()
                .filter(|id| !active.contains(id))
                .map(|id| (id, label)),
        );
    }
    if targets.is_empty() {
        return Err(Error(StatusCode::CONFLICT, "no_eligible_episodes"));
    }
    if targets.len() > MAX_MEMBERS {
        return Err(Error(StatusCode::PAYLOAD_TOO_LARGE, "search_group_limit"));
    }
    if command_capacity(c).await? + targets.len() as i64 > MAX_COMMANDS {
        return Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"));
    }
    c.execute("DELETE FROM tv_search_groups WHERE id IN (
        SELECT g.id FROM tv_search_groups g WHERE g.created_at<=? AND NOT EXISTS(
         SELECT 1 FROM tv_search_members m WHERE m.group_id=g.id AND m.status IN ('queued','running','retry_wait'))
        ORDER BY g.created_at LIMIT 8)",[timestamp-WANTED_RECEIPT_SECONDS]).await?;
    if c.query("SELECT count(*) FROM tv_search_groups", ())
        .await?
        .next()
        .await?
        .ok_or_else(bad)?
        .get::<i64>(0)?
        >= MAX_GROUPS
    {
        return Err(Error(
            StatusCode::TOO_MANY_REQUESTS,
            "search_group_capacity",
        ));
    }
    let id = Uuid::new_v4();
    c.execute("INSERT INTO tv_search_groups(id,series_id,season,request_id,indexer_id,indexer_revision,created_at,skipped_json) VALUES(?,?,?,?,?,?,?,?)",params![id.to_string(),series,season,request.map(|v|v.to_string()),primary.indexer_id.to_string(),primary.indexer_revision,timestamp,serde_json::to_string(&skipped).map_err(|_| bad())?]).await?;
    for (position, src) in usable.iter().enumerate() {
        c.execute(
            "INSERT INTO tv_search_group_indexers(group_id,position,indexer_id,indexer_revision) VALUES(?,?,?,?)",
            params![
                id.to_string(),
                position as i64,
                src.indexer_id.to_string(),
                src.indexer_revision
            ],
        )
        .await?;
    }
    for (episode, label) in targets {
        let command = Uuid::new_v4();
        let target = MediaTarget::Episode(episode);
        let captured = identity(c, &target).await?;
        insert(
            c,
            command,
            SearchMode::Automatic,
            &target,
            &captured,
            primary,
            CommandPriority::Normal,
            timestamp,
            None,
        )
        .await?;
        multi::insert_command_indexers(c, command, &usable).await?;
        c.execute(
            "INSERT INTO wanted_tv_scopes(command_id,series_id,season,kind) VALUES(?,?,?,?)",
            params![command.to_string(), series, season, label],
        )
        .await?;
        c.execute("INSERT INTO tv_search_members(group_id,episode_id,command_id,status) VALUES(?,?,?,'queued')",params![id.to_string(),episode,command.to_string()]).await?;
    }
    read_group(c, id).await
}

pub(crate) async fn cancel_in(c: &Connection, id: Uuid) -> Result<Group> {
    let group = read_group(c, id).await?;
    if !matches!(group.status, CommandStatus::Queued | CommandStatus::Running) {
        return Err(conflict());
    }
    c.execute("UPDATE search_commands SET status='cancelled',completed_at=?,error_code=NULL
        WHERE status IN ('queued','running','retry_wait') AND id IN
        (SELECT command_id FROM tv_search_members WHERE group_id=? AND status IN ('queued','running','retry_wait'))",params![now()?,id.to_string()]).await?;
    read_group(c, id).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Filter {
    series_id: i64,
}
pub(super) async fn list(
    State(ctx): State<Context>,
    query: std::result::Result<Query<Filter>, QueryRejection>,
) -> Result<Json<Vec<Group>>> {
    let id = query.map_err(|_| bad())?.series_id;
    if !(1..=MAX_REVISION).contains(&id) {
        return Err(bad());
    }
    let c = connection(&ctx.db).await?;
    let mut groups = summaries(&c, None).await?;
    groups.retain(|g| g.series_id == id);
    bounded(groups)
}

pub(super) async fn create(
    State(ctx): State<Context>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
    body: std::result::Result<Json<Input>, JsonRejection>,
) -> Result<(StatusCode, Json<Group>)> {
    q.map_err(|_| bad())?;
    let input = body.map_err(|_| bad())?.0;
    let c = connection(&ctx.db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = admit(
        &tx,
        &ctx.client,
        Some(input.request_id),
        input.series_id,
        input.season.map(i64::from),
    )
    .await
    .and_then(bounded);
    Ok((StatusCode::ACCEPTED, finish(tx, outcome).await?))
}
pub(super) async fn detail(
    State(ctx): State<Context>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<Group>> {
    q.map_err(|_| bad())?;
    let c = connection(&ctx.db).await?;
    let tx = c.transaction().await?;
    let outcome = read_group(&tx, uuid(id)?).await.and_then(bounded);
    finish(tx, outcome).await
}
pub(super) async fn cancel(
    State(ctx): State<Context>,
    Path(id): Path<String>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<Group>> {
    q.map_err(|_| bad())?;
    let c = connection(&ctx.db).await?;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let outcome = cancel_in(&tx, uuid(id)?).await.and_then(bounded);
    finish(tx, outcome).await
}
