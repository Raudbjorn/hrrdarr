//! Bounded database housekeeping cleaners covering unused tags, orphaned records,
//! custom-format/profile consistency, clean-title recomputation, expired auth/OIDC
//! records, and extended command/log retention.
use super::*;

/// One hour grace after OAuth device-flow expiry before housekeeping removes it.
const OAUTH_EXPIRY_GRACE_SECONDS: i64 = 3600;

/// Deletes up to `limit` unused tags in `media` (the `retire_tag_id` trigger preserves
/// high-water retirement automatically). Never deletes any tag referenced by any domain owner,
/// profile, client, indexer, list, notification, autotagging rule, collection, or cleanup policy.
pub(super) async fn unused_tags(c: &Connection, media: &str, limit: i64) -> Result<u64> {
    Ok(c.execute(
        "DELETE FROM tags WHERE id IN (
            SELECT t.id FROM tags t
            WHERE t.media_type=?1
              AND NOT EXISTS (SELECT 1 FROM series_tags WHERE tag_id=t.id)
              AND NOT EXISTS (SELECT 1 FROM movie_tags WHERE tag_id=t.id)
              AND NOT EXISTS (SELECT 1 FROM delay_profile_tags WHERE tag_id=t.id)
              AND NOT EXISTS (SELECT 1 FROM release_profile_tags WHERE tag_id=t.id)
              AND NOT EXISTS (SELECT 1 FROM download_client_tags WHERE tag_id=t.id)
              AND NOT EXISTS (SELECT 1 FROM provider_scope_tags WHERE tag_id=t.id)
              AND NOT EXISTS (SELECT 1 FROM import_list_tags WHERE tag_id=t.id)
              AND NOT EXISTS (SELECT 1 FROM notification_tags WHERE tag_id=t.id)
              AND NOT EXISTS (SELECT 1 FROM autotagging_rule_tags WHERE tag_id=t.id)
              AND NOT EXISTS (SELECT 1 FROM autotagging_tested_tags WHERE tag_id=t.id)
              AND NOT EXISTS (SELECT 1 FROM movie_collection_tags WHERE tag_id=t.id)
              AND NOT EXISTS (SELECT 1 FROM list_cleanup_policies WHERE tag_id=t.id)
              AND NOT EXISTS (SELECT 1 FROM v3_import_list_settings WHERE tag_id=t.id)
            ORDER BY t.id LIMIT ?2
        )",
        params![media, limit],
    )
    .await?)
}

/// Cleans orphaned download history and history action records whose target title was removed.
/// Immutable audit tables (`import_history`, `snapshot_history_events`, `rename_events`,
/// `file_deletion_history`, `upgrade_recycle_history`) retain their schema-enforced immutability.
pub(super) async fn orphaned_history(c: &Connection, media: &str, limit: i64) -> Result<u64> {
    let mut removed = if media == "tv" {
        c.execute(
            "DELETE FROM download_history WHERE id IN (
                SELECT id FROM download_history
                WHERE media_type='tv' AND NOT EXISTS (SELECT 1 FROM series WHERE id=series_id)
                ORDER BY id LIMIT ?1
            )",
            [limit],
        )
        .await?
    } else {
        c.execute(
            "DELETE FROM download_history WHERE id IN (
                SELECT id FROM download_history
                WHERE media_type='movies' AND NOT EXISTS (SELECT 1 FROM movies WHERE id=movie_id)
                ORDER BY id LIMIT ?1
            )",
            [limit],
        )
        .await?
    };
    let remaining = limit.saturating_sub(removed as i64);
    if remaining > 0 {
        removed += if media == "tv" {
            c.execute(
                "DELETE FROM history_actions WHERE id IN (
                    SELECT id FROM history_actions
                    WHERE media_type='episode' AND NOT EXISTS (SELECT 1 FROM episodes WHERE id=episode_id)
                    ORDER BY id LIMIT ?1
                )",
                [remaining],
            )
            .await?
        } else {
            c.execute(
                "DELETE FROM history_actions WHERE id IN (
                    SELECT id FROM history_actions
                    WHERE media_type='movie' AND NOT EXISTS (SELECT 1 FROM movies WHERE id=movie_id)
                    ORDER BY id LIMIT ?1
                )",
                [remaining],
            )
            .await?
        };
    }
    Ok(removed)
}

/// Cleans orphaned blocklist entries:
/// - snapshot `blocklist_entries` whose target series/movie is gone, or TV entries that still
///   reference a missing episode (intentionally empty TV episode sets remain intact);
/// - active native `download_failures` (`allowed_at IS NULL`) whose candidate target title was
///   removed, released by setting `allowed_at` rather than breaking audit retention.
pub(super) async fn orphaned_blocklist(
    c: &Connection,
    media: &str,
    at: i64,
    limit: i64,
) -> Result<u64> {
    let sql = if media == "tv" {
        "DELETE FROM blocklist_entries WHERE rowid IN (
            SELECT b.rowid FROM blocklist_entries b
            WHERE b.media_type='tv' AND (
                NOT EXISTS (SELECT 1 FROM series WHERE id=b.series_id)
                OR EXISTS (
                    SELECT 1 FROM blocklist_episodes be
                    WHERE be.application=b.application
                      AND be.fingerprint=b.fingerprint
                      AND be.source_id=b.source_id
                      AND NOT EXISTS (
                          SELECT 1 FROM episodes e
                          WHERE e.id=be.episode_id AND e.series_id=be.series_id
                      )
                )
            )
            ORDER BY b.rowid LIMIT ?1
        )"
    } else {
        "DELETE FROM blocklist_entries WHERE rowid IN (
            SELECT b.rowid FROM blocklist_entries b
            WHERE b.media_type='movies' AND NOT EXISTS (SELECT 1 FROM movies WHERE id=b.movie_id)
            ORDER BY b.rowid LIMIT ?1
        )"
    };
    let mut cleaned = c.execute(sql, [limit]).await?;
    let remaining = limit.saturating_sub(cleaned as i64);
    if remaining > 0 {
        let missing_owner = if media == "tv" {
            "(r.series_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM series WHERE id=r.series_id))"
        } else {
            "(r.movie_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM movies WHERE id=r.movie_id))"
        };
        cleaned += c
            .execute(
                &format!(
                    "UPDATE download_failures SET allowed_at=?1
                     WHERE allowed_at IS NULL AND candidate_id IN (
                        SELECT f.candidate_id FROM download_failures f
                        JOIN rss_candidates r ON r.id=f.candidate_id
                        WHERE r.media_type=?2 AND {missing_owner}
                        ORDER BY f.failed_at, f.candidate_id LIMIT ?3
                     )"
                ),
                params![at, media, remaining],
            )
            .await?;
    }
    Ok(cleaned)
}

/// Cleans orphaned `pending_releases` rows whose target title was removed, plus unreferenced
/// terminal (`rejected`/`cancelled`) `rss_candidates` past retention.
pub(super) async fn orphaned_pending(
    c: &Connection,
    media: &str,
    policy: &Policy,
    at: i64,
    limit: i64,
) -> Result<u64> {
    let mut removed = if media == "tv" {
        c.execute(
            "DELETE FROM pending_releases WHERE id IN (
                SELECT id FROM pending_releases
                WHERE media_type='tv' AND NOT EXISTS (SELECT 1 FROM series WHERE id=series_id)
                ORDER BY id LIMIT ?1
            )",
            [limit],
        )
        .await?
    } else {
        c.execute(
            "DELETE FROM pending_releases WHERE id IN (
                SELECT id FROM pending_releases
                WHERE media_type='movies' AND NOT EXISTS (SELECT 1 FROM movies WHERE id=movie_id)
                ORDER BY id LIMIT ?1
            )",
            [limit],
        )
        .await?
    };
    let remaining = limit.saturating_sub(removed as i64);
    if remaining > 0 {
        let cutoff = at.saturating_sub(policy.retention_seconds);
        let owner_missing = if media == "tv" {
            "(r.series_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM series WHERE id=r.series_id))"
        } else {
            "(r.movie_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM movies WHERE id=r.movie_id))"
        };
        removed += c
            .execute(
                &format!(
                    "DELETE FROM rss_candidates WHERE id IN (
                        SELECT r.id FROM rss_candidates r
                        WHERE r.media_type=?1
                          AND r.status IN ('rejected','cancelled')
                          AND (r.updated_at<?2 OR {owner_missing})
                          AND NOT EXISTS (SELECT 1 FROM download_processing WHERE candidate_id=r.id)
                          AND NOT EXISTS (SELECT 1 FROM rss_hash_claims WHERE candidate_id=r.id)
                          AND NOT EXISTS (SELECT 1 FROM rss_candidate_imports WHERE candidate_id=r.id)
                          AND NOT EXISTS (SELECT 1 FROM rss_client_attempts WHERE candidate_id=r.id)
                          AND NOT EXISTS (SELECT 1 FROM search_results WHERE selected_candidate_id=r.id)
                          AND NOT EXISTS (SELECT 1 FROM release_push_receipts WHERE candidate_id=r.id)
                          AND NOT EXISTS (SELECT 1 FROM download_failures WHERE candidate_id=r.id AND allowed_at IS NULL)
                          AND NOT EXISTS (SELECT 1 FROM manual_import_receipts WHERE candidate_id=r.id)
                          AND NOT EXISTS (SELECT 1 FROM manual_import_receipt_members WHERE candidate_id=r.id)
                          AND NOT EXISTS (SELECT 1 FROM downloaded_scan_commands WHERE candidate_id=r.id)
                        ORDER BY r.updated_at, r.id LIMIT ?3
                    )"
                ),
                params![media, cutoff, remaining],
            )
            .await?;
    }
    Ok(removed)
}

/// Cleans orphaned alternative titles, translations, and orphaned credits whose metadata owner
/// no longer exists, as well as blank translation records.
pub(super) async fn orphaned_metadata_aux(c: &Connection, media: &str, limit: i64) -> Result<u64> {
    if media == "tv" {
        let mut removed = c
            .execute(
                "DELETE FROM snapshot_series_translations WHERE id IN (
                    SELECT id FROM snapshot_series_translations
                    WHERE NOT EXISTS (SELECT 1 FROM series WHERE id=series_id)
                       OR (COALESCE(trim(title),'')='' AND COALESCE(trim(overview),'')='')
                    ORDER BY id LIMIT ?1
                )",
                [limit],
            )
            .await?;
        // Catalog language codes and snapshot language IDs have independent ownership.
        let remaining = limit.saturating_sub(removed as i64);
        if remaining > 0 {
            removed += c
                .execute(
                    "DELETE FROM series_translations WHERE rowid IN (
                    SELECT t.rowid FROM series_translations t
                    WHERE NOT EXISTS (SELECT 1 FROM series s WHERE s.id=t.series_id)
                    ORDER BY t.rowid LIMIT ?1
                )",
                    [remaining],
                )
                .await?;
        }
        let remaining = limit.saturating_sub(removed as i64);
        if remaining > 0 {
            removed += c
                .execute(
                    "DELETE FROM season_posters WHERE rowid IN (
                        SELECT p.rowid FROM season_posters p
                        WHERE NOT EXISTS (
                            SELECT 1 FROM seasons s WHERE s.series_id=p.series_id AND s.number=p.season
                        )
                        ORDER BY p.rowid LIMIT ?1
                    )",
                    [remaining],
                )
                .await?;
        }
        let remaining = limit.saturating_sub(removed as i64);
        if remaining > 0 {
            removed += c
                .execute(
                    "DELETE FROM episode_stills WHERE episode_id IN (
                        SELECT e.episode_id FROM episode_stills e
                        WHERE NOT EXISTS (SELECT 1 FROM episodes WHERE id=e.episode_id)
                        ORDER BY e.episode_id LIMIT ?1
                    )",
                    [remaining],
                )
                .await?;
        }
        Ok(removed)
    } else {
        let mut removed = c
            .execute(
                "DELETE FROM movie_translations WHERE id IN (
                    SELECT id FROM movie_translations
                    WHERE NOT EXISTS (SELECT 1 FROM movie_metadata WHERE id=metadata_id)
                       OR (COALESCE(trim(title),'')='' AND COALESCE(trim(overview),'')='')
                    ORDER BY id LIMIT ?1
                )",
                [limit],
            )
            .await?;
        let remaining = limit.saturating_sub(removed as i64);
        if remaining > 0 {
            removed += c
                .execute(
                    "DELETE FROM movie_alternative_titles WHERE rowid IN (
                        SELECT a.rowid FROM movie_alternative_titles a
                        WHERE NOT EXISTS (SELECT 1 FROM movie_metadata WHERE id=a.metadata_id)
                           OR trim(a.title)=''
                        ORDER BY a.rowid LIMIT ?1
                    )",
                    [remaining],
                )
                .await?;
        }
        let remaining = limit.saturating_sub(removed as i64);
        if remaining > 0 {
            removed += c
                .execute(
                    "DELETE FROM movie_credits WHERE id IN (
                        SELECT mc.id FROM movie_credits mc
                        WHERE NOT EXISTS (SELECT 1 FROM movie_metadata WHERE id=mc.metadata_id)
                        ORDER BY mc.id LIMIT ?1
                    )",
                    [remaining],
                )
                .await?;
        }
        let remaining = limit.saturating_sub(removed as i64);
        if remaining > 0 {
            removed += c
                .execute(
                    "DELETE FROM movie_collection_members WHERE rowid IN (
                        SELECT m.rowid FROM movie_collection_members m
                        WHERE NOT EXISTS (SELECT 1 FROM movie_collections WHERE id=m.collection_id)
                           OR NOT EXISTS (SELECT 1 FROM movie_metadata WHERE id=m.metadata_id)
                        ORDER BY m.rowid LIMIT ?1
                    )",
                    [remaining],
                )
                .await?;
        }
        Ok(removed)
    }
}

/// Cleans orphaned sidecar rows (`subtitle_files`, `other_extra_files`, `imported_metadata_files`,
/// and unreferenced `file_metadata` rows) when their owning title/file no longer exists.
pub(super) async fn orphaned_sidecars(c: &Connection, media: &str, limit: i64) -> Result<u64> {
    let mut removed = 0u64;
    let owner_check = if media == "tv" {
        "NOT EXISTS (SELECT 1 FROM series WHERE id=series_id)"
    } else {
        "NOT EXISTS (SELECT 1 FROM movies WHERE id=movie_id)"
    };
    for table in [
        "subtitle_files",
        "other_extra_files",
        "imported_metadata_files",
    ] {
        let remaining = limit.saturating_sub(removed as i64);
        if remaining <= 0 {
            break;
        }
        removed += c
            .execute(
                &format!(
                    "DELETE FROM {table} WHERE id IN (
                        SELECT id FROM {table}
                        WHERE media_type=?1 AND {owner_check}
                        ORDER BY id LIMIT ?2
                    )"
                ),
                params![media, remaining],
            )
            .await?;
    }
    let remaining = limit.saturating_sub(removed as i64);
    if remaining > 0 {
        let file_check = if media == "tv" {
            "NOT EXISTS (SELECT 1 FROM episode_files WHERE id=episode_file_id)"
        } else {
            "NOT EXISTS (SELECT 1 FROM movie_files WHERE id=movie_file_id)"
        };
        removed += c
            .execute(
                &format!(
                    "DELETE FROM file_metadata WHERE id IN (
                        SELECT id FROM file_metadata
                        WHERE media_type=?1 AND {file_check}
                        ORDER BY id LIMIT ?2
                    )"
                ),
                params![media, remaining],
            )
            .await?;
    }
    Ok(removed)
}

/// Enforces Custom-Format and Quality-Profile consistency:
/// - removes orphaned or cross-domain `quality_profile_format_scores` rows;
/// - removes redundant zero-score entries when they duplicate the implicit zero default;
/// - removes empty `quality_profile_groups` that own no items and are not a policy cutoff.
pub(super) async fn cf_profile_consistency(c: &Connection, media: &str, limit: i64) -> Result<u64> {
    let mut affected = c
        .execute(
            "DELETE FROM quality_profile_format_scores WHERE rowid IN (
                SELECT s.rowid FROM quality_profile_format_scores s
                WHERE s.media_type=?1 AND (
                    NOT EXISTS (SELECT 1 FROM quality_profiles p WHERE p.id=s.profile_id AND p.media_type=s.media_type)
                    OR NOT EXISTS (SELECT 1 FROM custom_formats f WHERE f.id=s.format_id AND f.media_type=s.media_type)
                    OR s.score=0
                )
                ORDER BY s.rowid LIMIT ?2
            )",
            params![media, limit],
        )
        .await?;
    let remaining = limit.saturating_sub(affected as i64);
    if remaining > 0 {
        affected += c
            .execute(
                "DELETE FROM quality_profile_groups WHERE id IN (
                    SELECT g.id FROM quality_profile_groups g
                    JOIN quality_profiles p ON p.id=g.profile_id
                    WHERE p.media_type=?1
                      AND NOT EXISTS (SELECT 1 FROM quality_profile_items i WHERE i.group_id=g.id AND i.profile_id=g.profile_id)
                      AND NOT EXISTS (SELECT 1 FROM quality_profile_policies pol WHERE pol.cutoff_group_id=g.id AND pol.profile_id=g.profile_id)
                    ORDER BY g.id LIMIT ?2
                )",
                params![media, remaining],
            )
            .await?;
    }
    Ok(affected)
}

pub(super) struct CleanTitlesOutcome {
    pub(super) updated: u64,
    pub(super) more: bool,
}

async fn read_cursor(c: &Connection, scope: &str) -> Result<i64> {
    let row = c
        .query(
            "SELECT last_id FROM housekeeping_cursors WHERE scope=?1",
            [scope],
        )
        .await?
        .next()
        .await?;
    Ok(match row {
        Some(r) => r.get(0)?,
        None => 0,
    })
}

async fn write_cursor(c: &Connection, scope: &str, last_id: i64) -> Result<()> {
    c.execute(
        "INSERT INTO housekeeping_cursors(scope, last_id) VALUES(?1, ?2)
         ON CONFLICT(scope) DO UPDATE SET last_id=excluded.last_id",
        params![scope, last_id],
    )
    .await?;
    Ok(())
}

/// Recomputes stale or NULL `clean_title` values (and `series_scene_aliases.normalized_alias`)
/// using the canonical title cleaner. Strictly bounds inspected rows per transaction via
/// persisted keyset cursors in `housekeeping_cursors`, making steady progress across batches
/// and passes without full-table scans.
pub(super) async fn recompute_clean_titles(
    c: &Connection,
    media: &str,
    limit: i64,
) -> Result<CleanTitlesOutcome> {
    let mut remaining = limit;
    let mut updated = 0u64;
    let mut scopes_done = Vec::new();
    let specs: &[(&str, &str, &str, &str, &str)] = if media == "tv" {
        &[
            ("tv:series", "series", "id", "title", "clean_title"),
            (
                "tv:snapshot_series_translations",
                "snapshot_series_translations",
                "id",
                "title",
                "clean_title",
            ),
        ]
    } else {
        &[
            (
                "movies:movie_metadata",
                "movie_metadata",
                "id",
                "title",
                "clean_title",
            ),
            (
                "movies:movie_collections",
                "movie_collections",
                "id",
                "title",
                "clean_title",
            ),
            (
                "movies:movie_alternative_titles",
                "movie_alternative_titles",
                "rowid",
                "title",
                "clean_title",
            ),
            (
                "movies:movie_translations",
                "movie_translations",
                "id",
                "title",
                "clean_title",
            ),
        ]
    };

    for &(scope, table, key_col, src_col, dst_col) in specs {
        scopes_done.push(scope);
        let cursor = read_cursor(c, scope).await?;
        if cursor == i64::MAX {
            continue;
        }
        let (table_updated, inspected, last_id) =
            recompute_table_clean_title(c, table, key_col, src_col, dst_col, cursor, remaining)
                .await?;
        updated += table_updated;
        if inspected >= remaining {
            write_cursor(c, scope, last_id).await?;
            return Ok(CleanTitlesOutcome {
                updated,
                more: true,
            });
        }
        write_cursor(c, scope, i64::MAX).await?;
        remaining = remaining.saturating_sub(inspected);
        if remaining <= 0 {
            return Ok(CleanTitlesOutcome {
                updated,
                more: true,
            });
        }
    }

    if media == "tv" {
        let scope = "tv:series_scene_aliases";
        scopes_done.push(scope);
        let cursor = read_cursor(c, scope).await?;
        if cursor != i64::MAX {
            let (alias_updated, inspected, last_id) =
                recompute_scene_aliases(c, cursor, remaining).await?;
            updated += alias_updated;
            if inspected >= remaining {
                write_cursor(c, scope, last_id).await?;
                return Ok(CleanTitlesOutcome {
                    updated,
                    more: true,
                });
            }
        }
    }

    for scope in scopes_done {
        write_cursor(c, scope, 0).await?;
    }
    Ok(CleanTitlesOutcome {
        updated,
        more: false,
    })
}

async fn recompute_table_clean_title(
    c: &Connection,
    table: &str,
    key_col: &str,
    src_col: &str,
    dst_col: &str,
    after_id: i64,
    limit: i64,
) -> Result<(u64, i64, i64)> {
    let mut rows = c
        .query(
            &format!(
                "SELECT {key_col},{src_col},{dst_col} FROM {table}
                 WHERE {src_col} IS NOT NULL AND trim({src_col})!='' AND {key_col}>?1
                 ORDER BY {key_col} LIMIT ?2"
            ),
            params![after_id, limit],
        )
        .await?;
    let mut fixes = Vec::new();
    let mut inspected = 0i64;
    let mut last_id = after_id;
    while let Some(row) = rows.next().await? {
        inspected += 1;
        let id: i64 = row.get(0)?;
        last_id = id;
        let raw: String = row.get(1)?;
        let current: Option<String> = row.get(2)?;
        let expected = crate::text::clean_title(&raw);
        if expected.is_empty() {
            continue;
        }
        if current.as_deref() != Some(expected.as_str()) {
            fixes.push((id, expected));
        }
    }
    drop(rows);
    let mut updated = 0u64;
    for (id, expected) in fixes {
        updated += c
            .execute(
                &format!("UPDATE {table} SET {dst_col}=?1 WHERE {key_col}=?2"),
                params![expected, id],
            )
            .await?;
    }
    Ok((updated, inspected, last_id))
}

async fn recompute_scene_aliases(
    c: &Connection,
    after_id: i64,
    limit: i64,
) -> Result<(u64, i64, i64)> {
    let mut rows = c
        .query(
            "SELECT id,alias,normalized_alias FROM series_scene_aliases
             WHERE id>?1 ORDER BY id LIMIT ?2",
            params![after_id, limit],
        )
        .await?;
    let mut fixes = Vec::new();
    let mut inspected = 0i64;
    let mut last_id = after_id;
    while let Some(row) = rows.next().await? {
        inspected += 1;
        let id: i64 = row.get(0)?;
        last_id = id;
        let raw: String = row.get(1)?;
        let current: String = row.get(2)?;
        let Some(expected) = crate::metadata::scene::normalize_alias(&raw) else {
            continue;
        };
        if current != expected {
            fixes.push((id, expected));
        }
    }
    drop(rows);
    let mut updated = 0u64;
    for (id, expected) in fixes {
        updated += c
            .execute(
                "UPDATE series_scene_aliases SET normalized_alias=?1 WHERE id=?2",
                params![expected, id],
            )
            .await?;
    }
    Ok((updated, inspected, last_id))
}

/// Cleans expired administrator sessions, expired password-reset tokens, expired OIDC logout
/// JTI replay-protection rows, and stale expired/terminal OAuth device-flow sessions.
pub(super) async fn expired_auth_records(
    c: &Connection,
    policy: &Policy,
    at: i64,
    limit: i64,
) -> Result<u64> {
    let idle_cutoff = at.saturating_sub(crate::host::auth::KEPT_SESSION_IDLE_SECONDS);
    let max_cutoff = at.saturating_sub(crate::host::auth::KEPT_SESSION_MAX_SECONDS);
    let mut removed = c
        .execute(
            "DELETE FROM administrator_sessions WHERE token_digest IN (
                SELECT token_digest FROM administrator_sessions
                WHERE used_at<=?1 OR created_at<=?2
                   OR NOT EXISTS (SELECT 1 FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL)
                ORDER BY used_at, token_digest LIMIT ?3
            )",
            params![idle_cutoff, max_cutoff, limit],
        )
        .await?;
    let remaining = limit.saturating_sub(removed as i64);
    if remaining > 0 {
        removed += c
            .execute("DELETE FROM administrator_reset WHERE expires_at<=?1", [at])
            .await?;
    }
    let remaining = limit.saturating_sub(removed as i64);
    if remaining > 0 {
        removed += c
            .execute(
                "DELETE FROM oidc_logout_jti WHERE jti_digest IN (
                    SELECT jti_digest FROM oidc_logout_jti WHERE expires_at<=?1
                    ORDER BY expires_at, jti_digest LIMIT ?2
                )",
                params![at, remaining],
            )
            .await?;
    }
    let oauth_grace = at.saturating_sub(OAUTH_EXPIRY_GRACE_SECONDS);
    let oauth_ret = at.saturating_sub(policy.retention_seconds);
    for (table, key) in [
        ("import_list_oauth_sessions", "list_id"),
        ("notification_oauth_sessions", "notification_id"),
    ] {
        let remaining = limit.saturating_sub(removed as i64);
        if remaining <= 0 {
            break;
        }
        removed += c
            .execute(
                &format!(
                    "DELETE FROM {table} WHERE {key} IN (
                        SELECT {key} FROM {table}
                        WHERE (status='pending' AND expires_at<=?1)
                           OR (status IN ('expired','denied','failed') AND updated_at<=?2)
                        ORDER BY updated_at, {key} LIMIT ?3
                    )"
                ),
                params![oauth_grace, oauth_ret, remaining],
            )
            .await?;
    }
    Ok(removed)
}

/// Prunes aged terminal command/run history tables not covered by the 5-minute `trim-commands`
/// pass, plus aged `system_events` rows past retention while preserving `policy.min_keep` newest.
pub(super) async fn extended_command_and_event_retention(
    c: &Connection,
    policy: &Policy,
    at: i64,
    limit: i64,
) -> Result<u64> {
    let cutoff = at.saturating_sub(policy.retention_seconds);
    let mut removed = 0u64;
    let command_specs: [(&str, &str, &str); 9] = [
        (
            "backup_commands",
            "('succeeded','failed','cancelled')",
            "created_at",
        ),
        (
            "collection_refresh_commands",
            "('succeeded','failed','cancelled')",
            "created_at",
        ),
        (
            "discovery_refresh_commands",
            "('succeeded','failed')",
            "created_at",
        ),
        (
            "series_file_delete_commands",
            "('succeeded','failed','cancelled')",
            "created_at",
        ),
        (
            "health_commands",
            "('succeeded','failed','cancelled')",
            "created_at",
        ),
        (
            "diagnostic_commands",
            "('succeeded','failed','cancelled')",
            "created_at",
        ),
        ("import_list_runs", "('succeeded','failed')", "created_at"),
        ("import_list_cycles", "('succeeded')", "started_at"),
        ("release_check_runs", "('succeeded','failed')", "started_at"),
    ];
    for (table, terminal, order_col) in command_specs {
        let remaining = limit.saturating_sub(removed as i64);
        if remaining <= 0 {
            break;
        }
        removed += c
            .execute(
                &format!(
                    "DELETE FROM {table} WHERE id IN (
                        SELECT id FROM (
                            SELECT id, completed_at,
                                   row_number() OVER (ORDER BY {order_col} DESC, id DESC) AS rn
                            FROM {table}
                            WHERE status IN {terminal} AND completed_at IS NOT NULL
                        )
                        WHERE rn>?1 AND completed_at<?2
                        ORDER BY completed_at, id LIMIT ?3
                    )"
                ),
                params![policy.min_keep, cutoff, remaining],
            )
            .await?;
    }
    let remaining = limit.saturating_sub(removed as i64);
    if remaining > 0 {
        removed += c
            .execute(
                "DELETE FROM system_task_passes WHERE id IN (
                    SELECT id FROM (
                        SELECT id, completed_at,
                               row_number() OVER (PARTITION BY task ORDER BY completed_at DESC, id DESC) AS rn
                        FROM system_task_passes
                        WHERE status IN ('succeeded','failed','cancelled') AND completed_at IS NOT NULL
                    )
                    WHERE rn>?1 AND completed_at<?2
                    ORDER BY completed_at, id LIMIT ?3
                )",
                params![policy.min_keep, cutoff, remaining],
            )
            .await?;
    }
    let remaining = limit.saturating_sub(removed as i64);
    if remaining > 0 {
        removed += c
            .execute(
                "DELETE FROM system_events WHERE id IN (
                    SELECT id FROM (
                        SELECT id, recorded_at,
                               row_number() OVER (ORDER BY id DESC) AS rn
                        FROM system_events
                    )
                    WHERE rn>?1 AND recorded_at<?2
                    ORDER BY id LIMIT ?3
                )",
                params![policy.min_keep, cutoff, remaining],
            )
            .await?;
    }
    Ok(removed)
}

#[tokio::test]
async fn clean_title_cursor_counts_unchanged_rows_and_resumes() {
    let db = libsql::Builder::new_local(":memory:")
        .build()
        .await
        .unwrap();
    let c = db.connect().unwrap();
    c.execute_batch(
        "CREATE TABLE series(id INTEGER PRIMARY KEY, title TEXT, clean_title TEXT);
         CREATE TABLE housekeeping_cursors(scope TEXT PRIMARY KEY, last_id INTEGER);
         INSERT INTO series VALUES(1,'Pilot','pilot'),(2,'Harbor',NULL);",
    )
    .await
    .unwrap();
    let first = recompute_clean_titles(&c, "tv", 1).await.unwrap();
    assert!(first.more && first.updated == 0);
    assert_eq!(read_cursor(&c, "tv:series").await.unwrap(), 1);
    let second = recompute_clean_titles(&c, "tv", 1).await.unwrap();
    assert!(second.more && second.updated == 1);
    assert_eq!(read_cursor(&c, "tv:series").await.unwrap(), 2);
}
