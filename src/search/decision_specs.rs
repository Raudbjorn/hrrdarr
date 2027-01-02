//! Additional Download Decision Engine specifications shared across TV and Movie evaluation:
//! `BlockedIndexerSpecification`, `SameEpisodesGrabSpecification`, `AlreadyImportedSpecification`,
//! and the 12-hour RSS `HistorySpecification` re-grab guard.
use super::{
    ReleaseDecision, ReleaseTarget, Result, SearchContext, SearchError, domain, parser, revision,
};
use crate::{api::MediaDomain, providers::indexer::Release};
use libsql::{Connection, params};
use std::collections::BTreeSet;

/// 12-hour RSS re-grab guard window matching Sonarr/Radarr `HistorySpecification`.
pub(crate) const HISTORY_WINDOW_SECONDS: i64 = 12 * 3600;

async fn completed_download_handling_enabled(c: &Connection, media: MediaDomain) -> Result<bool> {
    let row = c
        .query(
            "SELECT enabled FROM completed_download_handling_settings WHERE media_type=?1",
            [domain(media)],
        )
        .await?
        .next()
        .await?;
    Ok(row.map(|r| r.get::<i64>(0)).transpose()?.unwrap_or(1) == 1)
}

/// `BlockedIndexerSpecification`: rejects releases from an indexer currently in active
/// revision-fenced backoff for this domain at `now`.
pub(super) async fn apply_blocked_indexer(
    c: &Connection,
    media: MediaDomain,
    indexer: uuid::Uuid,
    now: i64,
    result: &mut ReleaseDecision,
) -> Result<()> {
    if crate::providers::indexer_is_blocked(c, indexer, media, now).await? {
        result.deny("indexer_blocked");
    }
    Ok(())
}

/// `SameEpisodesGrabSpecification` (TV): rejects a release whose target episodes overlap an
/// existing multi-episode file on disk that also covers episodes outside this release.
pub(super) async fn apply_same_episodes_grab(
    c: &Connection,
    target: &ReleaseTarget,
    files: &[Option<i64>],
    result: &mut ReleaseDecision,
) -> Result<()> {
    let ReleaseTarget::Tv { episode_ids, .. } = target else {
        return Ok(());
    };
    if super::downloaded_specs::has_more_episodes_on_disk(c, files, episode_ids).await? {
        result.deny("episode_file_contains_more_episodes");
    }
    Ok(())
}

fn stable_release_digest(release: &Release) -> String {
    crate::api::sha256_hex(
        release
            .guid
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&release.download_url)
            .as_bytes(),
    )
}

/// Latest native completed import for a movie or episode, paired with its originating grab
/// receipt when that import came from a tracked download, downloaded-folder scan, or manual
/// import receipt.
async fn latest_native_imported_grab(
    c: &Connection,
    media: MediaDomain,
    target_id: i64,
) -> Result<Option<(i64, Option<(String, String, String)>)>> {
    let sql = match media {
        MediaDomain::Movies => {
            "SELECT h.operation_id, h.imported_at
             FROM import_history h
             JOIN import_journal j ON j.operation_id=h.operation_id
             WHERE h.media_type='movie' AND h.movie_id=?1 AND j.phase='complete'
             ORDER BY h.imported_at DESC, h.rowid DESC
             LIMIT 1"
        }
        MediaDomain::Tv => {
            "SELECT operation_id, imported_at FROM (
                 SELECT h.operation_id, h.imported_at, h.rowid AS ord
                 FROM import_history h
                 JOIN import_journal j ON j.operation_id=h.operation_id
                 WHERE h.media_type='episode' AND h.episode_id=?1 AND j.phase='complete'
                 UNION ALL
                 SELECT h.operation_id, h.imported_at, h.rowid AS ord
                 FROM import_history_episodes x
                 JOIN import_history h ON h.operation_id=x.operation_id
                 JOIN import_journal j ON j.operation_id=h.operation_id
                 WHERE x.episode_id=?1 AND h.media_type='episode' AND j.phase='complete'
             )
             ORDER BY imported_at DESC, ord DESC
             LIMIT 1"
        }
    };
    let Some(row) = c.query(sql, [target_id]).await?.next().await? else {
        return Ok(None);
    };
    let operation_id: String = row.get(0)?;
    let imported_at = super::timestamp(&row.get::<String>(1)?).unwrap_or(0);
    let grab = c
        .query(
            "SELECT r.title, r.indexer_id, coalesce(i.digest, r.fingerprint)
             FROM rss_candidates r
             LEFT JOIN search_release_identities i ON i.candidate_id=r.id
             WHERE r.id IN (
                 SELECT candidate_id FROM rss_candidate_imports WHERE operation_id=?1
                 UNION ALL
                 SELECT dsc.candidate_id
                 FROM downloaded_scan_coverage dcov
                 JOIN downloaded_scan_commands dsc ON dsc.id=dcov.command_id
                 WHERE dcov.credited_operation_id=?1 AND dsc.candidate_id IS NOT NULL
                 UNION ALL
                 SELECT dsc.candidate_id
                 FROM downloaded_scan_children ch
                 JOIN downloaded_scan_commands dsc ON dsc.id=ch.command_id
                 WHERE ch.operation_id=?1 AND dsc.candidate_id IS NOT NULL
                 UNION ALL
                 SELECT candidate_id FROM manual_import_receipt_members WHERE operation_id=?1
             )
             LIMIT 1",
            [operation_id],
        )
        .await?
        .next()
        .await?;
    let linked = match grab {
        Some(r) => Some((r.get(0)?, r.get(1)?, r.get(2)?)),
        None => None,
    };
    Ok(Some((imported_at, linked)))
}

/// Latest imported grab from imported Sonarr/Radarr snapshot history for a movie or episode.
/// Returns `Some((imported_ts, Some(source_title)))` only when the latest snapshot import carries
/// a `download_id` that matches a `grabbed` event within the same `(application, fingerprint)`
/// snapshot provenance; returns `Some((imported_ts, None))` when the latest snapshot import is
/// unlinked so its timestamp still supersedes older native imports.
async fn latest_snapshot_imported_grab(
    c: &Connection,
    media: MediaDomain,
    target_id: i64,
) -> Result<Option<(i64, Option<String>)>> {
    let (column, import_events) = match media {
        MediaDomain::Movies => (
            "movie_id",
            "('download_folder_imported','movie_folder_imported')",
        ),
        MediaDomain::Tv => (
            "episode_id",
            "('download_folder_imported','series_folder_imported')",
        ),
    };
    let Some(row) = c
        .query(
            &format!(
                "SELECT application, fingerprint, occurred_at, download_id
                 FROM snapshot_history_events
                 WHERE {column}=?1 AND event_type IN {import_events}
                 ORDER BY occurred_at DESC, source_id DESC
                 LIMIT 1"
            ),
            [target_id],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(None);
    };
    let application: String = row.get(0)?;
    let fingerprint: String = row.get(1)?;
    let occurred_at: String = row.get(2)?;
    let download_id: Option<String> = row.get(3)?;
    let imported_ts = super::timestamp(&occurred_at).unwrap_or(0);
    let Some(dl_id) = download_id else {
        return Ok(Some((imported_ts, None)));
    };
    let grabbed = c
        .query(
            &format!(
                "SELECT source_title FROM snapshot_history_events
                 WHERE application=?1 AND fingerprint=?2 AND {column}=?3
                   AND event_type='grabbed' AND download_id=?4
                   AND source_title IS NOT NULL
                 ORDER BY occurred_at DESC, source_id DESC
                 LIMIT 1"
            ),
            params![application, fingerprint, target_id, dl_id],
        )
        .await?
        .next()
        .await?;
    let linked = grabbed.map(|r| r.get::<String>(0)).transpose()?;
    Ok(Some((imported_ts, linked)))
}

async fn target_was_already_imported(
    c: &Connection,
    media: MediaDomain,
    target_id: i64,
    indexer: &str,
    title: &str,
    digest: &str,
) -> Result<bool> {
    let native = latest_native_imported_grab(c, media, target_id).await?;
    let snapshot = latest_snapshot_imported_grab(c, media, target_id).await?;
    let matches_native = |linked: Option<(String, String, String)>| {
        linked.is_some_and(|(g_title, g_indexer, g_digest)| {
            g_title.eq_ignore_ascii_case(title) || (g_indexer == indexer && g_digest == digest)
        })
    };
    let matches_snapshot =
        |linked: Option<String>| linked.is_some_and(|g_title| g_title.eq_ignore_ascii_case(title));
    match (native, snapshot) {
        (Some((nts, n_linked)), Some((sts, s_linked))) => Ok(if nts >= sts {
            matches_native(n_linked)
        } else {
            matches_snapshot(s_linked)
        }),
        (Some((_, n_linked)), None) => Ok(matches_native(n_linked)),
        (None, Some((_, s_linked))) => Ok(matches_snapshot(s_linked)),
        (None, None) => Ok(false),
    }
}

/// `AlreadyImportedSpecification` (Both): prevents re-grabbing a release that was already
/// grabbed and imported while the target still has a file on disk (for example when the
/// imported file's on-disk quality or custom-format score is lower than the release title).
pub(super) async fn apply_already_imported(
    c: &Connection,
    media: MediaDomain,
    target: &ReleaseTarget,
    files: &[Option<i64>],
    indexer: uuid::Uuid,
    release: &Release,
    result: &mut ReleaseDecision,
) -> Result<()> {
    if !completed_download_handling_enabled(c, media).await? {
        return Ok(());
    }
    if files.iter().all(Option::is_none) {
        return Ok(());
    }
    let title = release.metadata.title.as_deref().unwrap_or("");
    if title.is_empty() {
        return Ok(());
    }
    let digest = stable_release_digest(release);
    let indexer_str = indexer.to_string();
    match target {
        ReleaseTarget::Movies { movie_id } => {
            if files.first().is_some_and(Option::is_some)
                && target_was_already_imported(c, media, *movie_id, &indexer_str, title, &digest)
                    .await?
            {
                result.deny("already_imported");
            }
        }
        ReleaseTarget::Tv { episode_ids, .. } => {
            for (&episode_id, file_id) in episode_ids.iter().zip(files.iter()) {
                if file_id.is_some()
                    && target_was_already_imported(
                        c,
                        media,
                        episode_id,
                        &indexer_str,
                        title,
                        &digest,
                    )
                    .await?
                {
                    result.deny("already_imported");
                    break;
                }
            }
        }
    }
    Ok(())
}

struct GrabHistoryEntry {
    grabbed_at: i64,
    title: String,
    quality_id: Option<i64>,
    revision: Option<crate::media_files::FileRevision>,
    evidence: Option<crate::custom_formats::Evidence>,
    languages: Option<Vec<i32>>,
}

async fn latest_native_unsettled_grab(
    c: &Connection,
    media: MediaDomain,
    target_id: i64,
) -> Result<Option<GrabHistoryEntry>> {
    let sql = match media {
        MediaDomain::Movies => {
            "SELECT r.updated_at, r.title, r.release_quality_id, r.comparison_facts_json
             FROM rss_candidates r
             WHERE r.media_type='movies' AND r.movie_id=?1 AND r.status='observed'
               AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=r.id)
               AND NOT EXISTS(SELECT 1 FROM history_actions ha WHERE ha.candidate_id=r.id)
               AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i JOIN import_journal j ON j.operation_id=i.operation_id
                   JOIN import_history h ON h.operation_id=j.operation_id WHERE i.candidate_id=r.id AND j.phase='complete')
               AND NOT EXISTS(SELECT 1 FROM downloaded_scan_complete_coverage v WHERE v.candidate_id=r.id)
               AND NOT EXISTS(SELECT 1 FROM manual_import_complete_coverage v WHERE v.candidate_id=r.id)
             ORDER BY r.updated_at DESC, r.rowid DESC
             LIMIT 1"
        }
        MediaDomain::Tv => {
            "SELECT r.updated_at, r.title, r.release_quality_id, r.comparison_facts_json
             FROM rss_candidate_episodes e
             JOIN rss_candidates r ON r.id=e.candidate_id
             WHERE r.media_type='tv' AND e.episode_id=?1 AND r.status='observed'
               AND NOT EXISTS(SELECT 1 FROM download_failures f WHERE f.candidate_id=r.id)
               AND NOT EXISTS(SELECT 1 FROM history_actions ha WHERE ha.candidate_id=r.id)
               AND NOT EXISTS(SELECT 1 FROM rss_candidate_imports i JOIN import_journal j ON j.operation_id=i.operation_id
                   JOIN import_history h ON h.operation_id=j.operation_id WHERE i.candidate_id=r.id AND j.phase='complete')
               AND NOT EXISTS(SELECT 1 FROM downloaded_scan_complete_coverage v WHERE v.candidate_id=r.id)
               AND NOT EXISTS(SELECT 1 FROM manual_import_complete_coverage v WHERE v.candidate_id=r.id)
             ORDER BY r.updated_at DESC, r.rowid DESC
             LIMIT 1"
        }
    };
    let Some(row) = c.query(sql, [target_id]).await?.next().await? else {
        return Ok(None);
    };
    let evidence = row
        .get::<Option<String>>(3)?
        .and_then(|raw| serde_json::from_str::<crate::custom_formats::Evidence>(&raw).ok());
    Ok(Some(GrabHistoryEntry {
        grabbed_at: row.get(0)?,
        title: row.get(1)?,
        quality_id: row.get(2)?,
        revision: evidence
            .as_ref()
            .and_then(|e| e.revision.as_ref().map(|r| r.value.clone())),
        languages: evidence.as_ref().and_then(|e| e.languages.clone()),
        evidence,
    }))
}

enum SnapshotEvent {
    Grab(Box<GrabHistoryEntry>),
    Settled(i64),
}

async fn latest_snapshot_history_event(
    c: &Connection,
    media: MediaDomain,
    target_id: i64,
) -> Result<Option<SnapshotEvent>> {
    let snap_col = match media {
        MediaDomain::Movies => "movie_id",
        MediaDomain::Tv => "episode_id",
    };
    let Some(row) = c
        .query(
            &format!(
                "SELECT event_type, occurred_at, source_title, quality_id, quality_revision_json, languages_json
                 FROM snapshot_history_events
                 WHERE {snap_col}=?1
                 ORDER BY occurred_at DESC, source_id DESC
                 LIMIT 1"
            ),
            [target_id],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(None);
    };
    let event_type: String = row.get(0)?;
    let ts = super::timestamp(&row.get::<String>(1)?).unwrap_or(0);
    if event_type != "grabbed" {
        return Ok(Some(SnapshotEvent::Settled(ts)));
    }
    let revision = row
        .get::<Option<String>>(4)?
        .and_then(|s| serde_json::from_str::<crate::media_files::FileRevision>(&s).ok())
        .filter(|r| r.validate().is_ok());
    let languages = row
        .get::<Option<String>>(5)?
        .and_then(|s| serde_json::from_str::<Vec<i64>>(&s).ok())
        .map(|v| {
            v.into_iter()
                .filter_map(|x| i32::try_from(x).ok())
                .collect()
        });
    Ok(Some(SnapshotEvent::Grab(Box::new(GrabHistoryEntry {
        grabbed_at: ts,
        title: row.get::<Option<String>>(2)?.unwrap_or_default(),
        quality_id: row.get(3)?,
        revision,
        evidence: None,
        languages,
    }))))
}

async fn latest_native_settle_timestamp(
    c: &Connection,
    media: MediaDomain,
    target_id: i64,
) -> Result<Option<i64>> {
    let sql = match media {
        MediaDomain::Movies => {
            "SELECT max(ts) FROM (
                 SELECT unixepoch(h.imported_at) AS ts FROM import_history h
                 JOIN import_journal j ON j.operation_id=h.operation_id
                 WHERE h.media_type='movie' AND h.movie_id=?1 AND j.phase='complete'
                 UNION ALL
                 SELECT f.failed_at AS ts FROM download_failures f
                 JOIN rss_candidates r ON r.id=f.candidate_id
                 WHERE r.media_type='movies' AND r.movie_id=?1
                 UNION ALL
                 SELECT unixepoch(d.deleted_at) AS ts FROM file_deletion_history d
                 WHERE d.media_type='movie' AND d.movie_id=?1
                 UNION ALL
                 SELECT unixepoch(a.occurred_at) AS ts FROM history_actions a
                 WHERE a.media_type='movie' AND a.movie_id=?1 AND a.candidate_id IS NOT NULL
             )"
        }
        MediaDomain::Tv => {
            "SELECT max(ts) FROM (
                 SELECT ts FROM (
                     SELECT unixepoch(h.imported_at) AS ts FROM import_history h
                     JOIN import_journal j ON j.operation_id=h.operation_id
                     WHERE h.media_type='episode' AND h.episode_id=?1 AND j.phase='complete'
                     ORDER BY h.imported_at DESC LIMIT 1
                 )
                 UNION ALL
                 SELECT ts FROM (
                     SELECT unixepoch(h.imported_at) AS ts FROM import_history_episodes x
                     JOIN import_history h ON h.operation_id=x.operation_id
                     JOIN import_journal j ON j.operation_id=h.operation_id
                     WHERE x.episode_id=?1 AND h.media_type='episode' AND j.phase='complete'
                     ORDER BY h.imported_at DESC LIMIT 1
                 )
                 UNION ALL
                 SELECT f.failed_at AS ts FROM download_failures f
                 JOIN rss_candidate_episodes e ON e.candidate_id=f.candidate_id
                 WHERE e.episode_id=?1
                 UNION ALL
                 SELECT unixepoch(d.deleted_at) AS ts FROM file_deletion_history d
                 WHERE d.media_type='episode' AND d.episode_id=?1
                 UNION ALL
                 SELECT unixepoch(a.occurred_at) AS ts FROM history_actions a
                 WHERE a.media_type='episode' AND a.episode_id=?1 AND a.candidate_id IS NOT NULL
             )"
        }
    };
    Ok(c.query(sql, [target_id])
        .await?
        .next()
        .await?
        .and_then(|r| r.get::<Option<i64>>(0).ok())
        .flatten())
}

/// Returns the single most recent history event for one movie or episode ONLY if that most
/// recent event is an unsettled `Grabbed` event (neither imported, failed, deleted, nor ignored).
async fn most_recent_grab_event(
    c: &Connection,
    media: MediaDomain,
    target_id: i64,
) -> Result<Option<GrabHistoryEntry>> {
    let mut best_grab = latest_native_unsettled_grab(c, media, target_id).await?;
    let mut latest_non_grab: Option<i64> = None;
    if let Some(snap) = latest_snapshot_history_event(c, media, target_id).await? {
        match snap {
            SnapshotEvent::Grab(candidate) => {
                if best_grab
                    .as_ref()
                    .is_none_or(|g| candidate.grabbed_at > g.grabbed_at)
                {
                    best_grab = Some(*candidate);
                }
            }
            SnapshotEvent::Settled(ts) => {
                latest_non_grab = Some(ts);
            }
        }
    }
    let Some(grab) = best_grab else {
        return Ok(None);
    };
    if latest_non_grab.is_some_and(|settled| settled >= grab.grabbed_at) {
        return Ok(None);
    }
    if latest_native_settle_timestamp(c, media, target_id)
        .await?
        .is_some_and(|settled| settled >= grab.grabbed_at)
    {
        return Ok(None);
    }
    Ok(Some(grab))
}

pub(super) type RankedQuality = (i64, usize, bool, Option<f64>, Option<f64>);

pub(super) struct HistoryCheck<'a> {
    pub media: MediaDomain,
    pub target: &'a ReleaseTarget,
    pub title: &'a str,
    pub context: SearchContext,
    pub now: i64,
    pub pack: bool,
    pub disk_blocked_episodes: &'a BTreeSet<i64>,
    pub ranked: &'a [RankedQuality],
    pub formats: &'a [crate::custom_formats::Format],
    pub format_items: &'a [crate::db::custom_formats::FormatScore],
    pub original_language: Option<i64>,
    pub incoming: &'a revision::Facts<'a>,
    pub comparison_policy: &'a revision::Profile,
    pub rev_context: &'a revision::Context,
}

async fn grab_blocks_candidate(
    c: &Connection,
    ctx: &HistoryCheck<'_>,
    grab: &GrabHistoryEntry,
    cdh_enabled: bool,
) -> Result<bool> {
    if cdh_enabled && grab.grabbed_at.saturating_add(HISTORY_WINDOW_SECONDS) <= ctx.now {
        return Ok(false);
    }
    let tv = ctx.media == MediaDomain::Tv;
    let parsed_grab = parser::parse(&grab.title, tv).ok();
    let mut old_evidence = match &grab.evidence {
        Some(ev) => ev.clone(),
        None => {
            let mut ev = match &parsed_grab {
                Some(p) => crate::custom_formats::parsed(&grab.title, p, tv, None),
                None => crate::custom_formats::Evidence {
                    version: 1,
                    revision: None,
                    title: grab.title.clone(),
                    filename: None,
                    languages: grab.languages.clone(),
                    release_group: parser::release_group(&grab.title, tv).map(str::to_owned),
                    indexer_flags: None,
                    release_type: None,
                    size: None,
                    year: None,
                    edition: None,
                    source: 0,
                    resolution: 0,
                    modifier: 0,
                },
            };
            if ev.languages.is_none() && grab.languages.is_some() {
                ev.languages.clone_from(&grab.languages);
            }
            ev
        }
    };
    let old_quality_id = match grab.quality_id {
        Some(id) => Some(id),
        None => match parsed_grab.as_ref().and_then(|p| p.quality_name.as_deref()) {
            Some(name) => c
                .query(
                    "SELECT quality_id FROM quality_definitions WHERE media_type=?1 AND name=?2",
                    params![domain(ctx.media), name],
                )
                .await?
                .next()
                .await?
                .map(|r| r.get::<i64>(0))
                .transpose()?,
            None => None,
        },
    };
    if let Some(name) = parsed_grab.as_ref().and_then(|p| p.quality_name.as_deref()) {
        crate::custom_formats::populate_quality(c, &mut old_evidence, Some(name), tv).await?;
    }
    let (old_id, old_rank) = old_quality_id
        .and_then(|id| ctx.ranked.iter().find(|(known, ..)| *known == id))
        .map_or((None, None), |(id, rank, ..)| (Some(*id), Some(*rank)));
    if old_rank.is_none() {
        return Ok(!grab.title.is_empty() && grab.title.eq_ignore_ascii_case(ctx.title));
    }
    let old_revision = grab
        .revision
        .as_ref()
        .or_else(|| parsed_grab.as_ref().and_then(|p| p.revision.as_ref()));
    let old_score = crate::custom_formats::score(
        ctx.formats,
        ctx.media,
        old_evidence.clone(),
        ctx.original_language,
        ctx.format_items.to_vec(),
        !c.is_autocommit(),
    )
    .await?
    .score;
    let current = revision::Facts {
        quality_id: old_id,
        rank: old_rank,
        revision: old_revision,
        score: old_score,
        group: old_evidence.release_group.as_deref(),
        date_added: Some(grab.grabbed_at),
    };
    let comparison = revision::compare(
        ctx.incoming,
        &current,
        ctx.comparison_policy,
        &revision::Context {
            queued: false,
            ..*ctx.rev_context
        },
    );
    Ok(!comparison.allowed())
}

/// `HistorySpecification` (Both, RSS only): prevents RSS from re-grabbing an equal or lower
/// release when the most recent history event for the movie or episode is an unsettled `Grabbed`
/// event within the last 12 hours (or any age when Completed Download Handling is disabled).
/// Explicit user-invoked searches bypass this specification.
pub(super) async fn apply_history_guard(
    c: &Connection,
    ctx: &HistoryCheck<'_>,
    result: &mut ReleaseDecision,
) -> Result<()> {
    if ctx.context != SearchContext::Rss {
        return Ok(());
    }
    let cdh_enabled = completed_download_handling_enabled(c, ctx.media).await?;
    let ids: Vec<i64> = match ctx.target {
        ReleaseTarget::Movies { movie_id } => vec![*movie_id],
        ReleaseTarget::Tv { episode_ids, .. } => episode_ids
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
    };
    let mut history_blocked = BTreeSet::new();
    for &target_id in &ids {
        let Some(grab) = most_recent_grab_event(c, ctx.media, target_id).await? else {
            continue;
        };
        if grab_blocks_candidate(c, ctx, &grab, cdh_enabled).await? {
            if !ctx.pack {
                result.deny("grabbed_recently");
                return Ok(());
            }
            history_blocked.insert(target_id);
        }
    }
    if !history_blocked.is_empty() {
        let joint_blocked = ctx.disk_blocked_episodes.union(&history_blocked).count();
        if !crate::import_policy::read(c, ctx.media)
            .await
            .map_err(|_| SearchError("release_storage_error"))?
            .media_management
            .accepts_pack(ids.len().saturating_sub(joint_blocked), ids.len())
        {
            result.deny("grabbed_recently");
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "decision_specs_tests.rs"]
mod tests;
