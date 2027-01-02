//! Keep cache, command and orphan ownership disjoint. Search payloads and
//! list previews expire independently of the admission receipt horizon.
use super::*;

enum Work {
    History(&'static Table),
    Receipts,
    Offers,
    Previews,
    EpisodeFiles,
    MovieCatalog,
    Collections,
    UnusedTags,
    OrphanedHistory,
    OrphanedBlocklist,
    OrphanedPending,
    OrphanedMetadataAux,
    OrphanedSidecars,
    CfProfileConsistency,
    CleanTitles,
    ExpiredAuth,
    ExtendedRetention,
    Artwork,
}

struct Group {
    name: &'static str,
    media: &'static str,
    work: Work,
}

fn groups(task: &str) -> Result<Vec<Group>> {
    let mut groups = Vec::new();
    match task {
        "trim-commands" => {
            for t in &TABLES {
                for media in DOMAINS {
                    groups.push(Group {
                        name: t.name,
                        media,
                        work: Work::History(t),
                    });
                }
            }
            for media in DOMAINS {
                groups.push(Group {
                    name: "wanted_search_receipts",
                    media,
                    work: Work::Receipts,
                });
            }
        }
        "clear-cache" => {
            for media in DOMAINS {
                groups.push(Group {
                    name: "search_results",
                    media,
                    work: Work::Offers,
                });
                groups.push(Group {
                    name: "list_cleanup_previews",
                    media,
                    work: Work::Previews,
                });
            }
        }
        "housekeeping" => {
            groups.push(Group {
                name: "episode_files",
                media: "tv",
                work: Work::EpisodeFiles,
            });
            groups.push(Group {
                name: "movie_metadata",
                media: "movies",
                work: Work::MovieCatalog,
            });
            groups.push(Group {
                name: "movie_collections",
                media: "movies",
                work: Work::Collections,
            });
            for media in DOMAINS {
                groups.push(Group {
                    name: "tags",
                    media,
                    work: Work::UnusedTags,
                });
                groups.push(Group {
                    name: "orphaned_history",
                    media,
                    work: Work::OrphanedHistory,
                });
                groups.push(Group {
                    name: "blocklist_entries",
                    media,
                    work: Work::OrphanedBlocklist,
                });
                groups.push(Group {
                    name: "pending_releases",
                    media,
                    work: Work::OrphanedPending,
                });
                groups.push(Group {
                    name: "metadata_aux",
                    media,
                    work: Work::OrphanedMetadataAux,
                });
                groups.push(Group {
                    name: "sidecar_files",
                    media,
                    work: Work::OrphanedSidecars,
                });
                groups.push(Group {
                    name: "cf_profile_consistency",
                    media,
                    work: Work::CfProfileConsistency,
                });
                groups.push(Group {
                    name: "clean_titles",
                    media,
                    work: Work::CleanTitles,
                });
            }
            groups.push(Group {
                name: "auth_records",
                media: "system",
                work: Work::ExpiredAuth,
            });
            groups.push(Group {
                name: "command_and_event_retention",
                media: "system",
                work: Work::ExtendedRetention,
            });
            // After the catalog groups, so sources of rows removed above become orphans. The
            // retention window keeps them for a while; files go in `purge_retired` afterwards.
            groups.push(Group {
                name: "artwork_sources",
                media: "movies",
                work: Work::Artwork,
            });
        }
        _ => return Err(bad()),
    }
    Ok(groups)
}

struct BatchOutcome {
    affected: u64,
    more: bool,
}

impl Group {
    fn limit(&self, policy: &Policy) -> i64 {
        // A metadata row cascades at most 500 credits and 64 alternate
        // titles. Keep fanout and collection invalidations small per write.
        match self.work {
            Work::MovieCatalog | Work::Collections => policy.batch_rows.min(4),
            _ => policy.batch_rows,
        }
    }

    async fn apply(&self, c: &Connection, policy: &Policy, at: i64) -> Result<BatchOutcome> {
        let limit = self.limit(policy);
        if matches!(self.work, Work::CleanTitles) {
            let outcome = cleaners::recompute_clean_titles(c, self.media, limit).await?;
            return Ok(BatchOutcome {
                affected: outcome.updated,
                more: outcome.more,
            });
        }
        let affected = match self.work {
            Work::History(table) => command_batch(c, table, self.media, policy, at).await?,
            Work::Receipts => {
                c.execute(
                    "DELETE FROM wanted_search_receipts WHERE request_id IN (
                SELECT request_id FROM wanted_search_receipts WHERE media_type=? AND expires_at<=?
                ORDER BY expires_at,request_id LIMIT ?)",
                    params![self.media, at, limit],
                )
                .await?
            }
            Work::Offers => {
                super::super::search::expire_offers(c, at, Some(self.media), limit).await?
            }
            Work::Previews => {
                c.execute(
                    "DELETE FROM list_cleanup_previews WHERE list_id IN (
                SELECT p.list_id FROM list_cleanup_previews p JOIN import_lists l ON l.id=p.list_id
                WHERE p.expires_at<=? AND l.media_type=? ORDER BY p.expires_at,p.list_id LIMIT ?)",
                    params![at, self.media, limit],
                )
                .await?
            }
            Work::MovieCatalog => {
                c.execute(include_str!("movie_catalog.sql"), [limit])
                    .await?
            }
            Work::UnusedTags => cleaners::unused_tags(c, self.media, limit).await?,
            Work::OrphanedHistory => cleaners::orphaned_history(c, self.media, limit).await?,
            Work::OrphanedBlocklist => {
                cleaners::orphaned_blocklist(c, self.media, at, limit).await?
            }
            Work::OrphanedPending => {
                cleaners::orphaned_pending(c, self.media, policy, at, limit).await?
            }
            Work::OrphanedMetadataAux => {
                cleaners::orphaned_metadata_aux(c, self.media, limit).await?
            }
            Work::OrphanedSidecars => cleaners::orphaned_sidecars(c, self.media, limit).await?,
            Work::CfProfileConsistency => {
                cleaners::cf_profile_consistency(c, self.media, limit).await?
            }
            Work::CleanTitles => unreachable!(),
            Work::ExpiredAuth => cleaners::expired_auth_records(c, policy, at, limit).await?,
            Work::ExtendedRetention => {
                cleaners::extended_command_and_event_retention(c, policy, at, limit).await?
            }
            Work::Artwork => crate::artwork::retire_orphans(c, at, limit).await?,
            Work::EpisodeFiles | Work::Collections => {
                let sql = match self.work {
                    Work::EpisodeFiles => include_str!("episode_files.sql"),
                    _ => include_str!("collections.sql"),
                };
                let mut rows = c.query(sql, [limit]).await?;
                let mut ids = Vec::new();
                while let Some(row) = rows.next().await? {
                    ids.push(row.get::<i64>(0)?);
                }
                drop(rows);
                let mut count = 0;
                for id in ids {
                    if matches!(self.work, Work::EpisodeFiles) {
                        c.execute(
                            "DELETE FROM file_metadata WHERE media_type='tv' AND episode_file_id=?",
                            [id],
                        )
                        .await?;
                        count += c
                            .execute("DELETE FROM episode_files WHERE id=?", [id])
                            .await?;
                    } else if crate::collections::repository::cleanup_without_library(c, id)
                        .await
                        .map_err(|_| {
                            Error(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "collection_cleanup_failed",
                            )
                        })?
                    {
                        count += 1;
                    }
                }
                count
            }
        };
        Ok(BatchOutcome {
            affected,
            more: affected >= limit as u64,
        })
    }

    async fn batch(
        &self,
        c: &Connection,
        policy: &Policy,
        at: i64,
        receipt: Option<&str>,
        previous: u64,
    ) -> Result<Option<BatchOutcome>> {
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await?;
        let result = async {
            if let Some(id) = receipt
                && tx
                    .query(
                        "SELECT 1 FROM system_task_passes WHERE id=? AND status='running'",
                        [id],
                    )
                    .await?
                    .next()
                    .await?
                    .is_none()
            {
                return Ok(None);
            }
            let outcome = self.apply(&tx, policy, at).await?;
            if let Some(id) = receipt
                && outcome.affected > 0
            {
                let summary = format!(
                    "{} rows processed. Last batch used {} ({}).",
                    previous + outcome.affected,
                    self.name,
                    self.media
                );
                tx.execute(
                    "UPDATE system_task_passes SET detail=? WHERE id=? AND status='running'",
                    params![summary, id],
                )
                .await?;
            }
            Ok(Some(outcome))
        }
        .await;
        finish(tx, result).await
    }
}

pub(super) async fn run(
    c: &Connection,
    task: &str,
    receipt: Option<&str>,
    policy: &Policy,
    at: i64,
) -> Result<Report> {
    // A negative SQLite LIMIT disables the bound entirely.
    if policy.batch_rows <= 0
        || policy.max_batches == 0
        || policy.min_keep < 0
        || policy.retention_seconds < 0
    {
        return Err(Error(
            StatusCode::BAD_REQUEST,
            "invalid_housekeeping_policy",
        ));
    }
    let started = Instant::now();
    let mut report = Report::default();
    for group in groups(task)? {
        let mut current = GroupReport {
            table: group.name,
            media_type: group.media,
            deleted: 0,
            failed: false,
        };
        let mut full = false;
        for _ in 0..policy.max_batches {
            if started.elapsed() >= policy.budget {
                report.more_pending = true;
                break;
            }
            match group
                .batch(c, policy, at, receipt, report.deleted() + current.deleted)
                .await
            {
                Ok(Some(outcome)) => {
                    current.deleted += outcome.affected;
                    full = outcome.more;
                    if !full {
                        break;
                    }
                }
                Ok(None) => return Ok(report),
                Err(_) => {
                    current.failed = true;
                    report.failed_groups += 1;
                    full = false;
                    eprintln!(
                        "event=housekeeping_error table={} media_type={} code=storage_error",
                        group.name, group.media
                    );
                    break;
                }
            }
        }
        report.more_pending |= full;
        if current.deleted > 0 {
            eprintln!(
                "event=housekeeping_pruned table={} media_type={} rows={}",
                group.name, group.media, current.deleted
            );
        }
        report.groups.push(current);
    }
    Ok(report)
}
