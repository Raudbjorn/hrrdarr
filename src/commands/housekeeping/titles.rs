use super::*;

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
