//! Source registry and cache rows. Everything here runs on a caller's connection and performs
//! no network or filesystem work, so it composes with refresh and housekeeping transactions.
use super::{ArtworkDomain, ArtworkOwner, CoverType, fetch};
use libsql::{Connection, params};
use std::collections::BTreeMap;

/// An unreferenced owner's sources outlive its last observation by this long, so a short-lived
/// gap (a title removed and re-added) keeps its cache while a permanently removed title,
/// collection or discovery candidate is eventually cleaned up.
pub const ORPHAN_RETENTION_SECONDS: i64 = 7 * 24 * 60 * 60;
/// A served entry older than this is revalidated with the provider even without a refresh.
pub(super) const REVALIDATE_AFTER_SECONDS: i64 = 30 * 24 * 60 * 60;

/// The series graph is already reconciled and validated. Only explicitly supplied keys
/// replace or clear artwork. Resolve the provider episode ID inside this same write transaction.
pub(crate) async fn record_tv_sources(
    c: &Connection,
    series_id: i64,
    detail: &crate::metadata::SeriesDetails,
) -> libsql::Result<()> {
    let posters = &detail.season_posters;
    let stills = &detail.episode_stills;
    if !detail.season_banners.is_empty() {
        c.execute("UPDATE seasons SET banner_url=j.value FROM json_each(?1) j WHERE series_id=?2 AND number=CAST(j.key AS INTEGER)",params![serde_json::json!(detail.season_banners).to_string(),series_id]).await?;
    }
    if !detail.episode_credits.is_empty() {
        c.execute(
            "UPDATE episodes SET credits_json=json_patch(coalesce(credits_json,'{}'),j.value)
            FROM json_each(?1) j WHERE series_id=?2 AND tvdb_id=CAST(j.key AS INTEGER)
            AND credits_json IS NOT json_patch(coalesce(credits_json,'{}'),j.value)",
            params![
                serde_json::json!(detail.episode_credits).to_string(),
                series_id
            ],
        )
        .await?;
    }
    if !posters.is_empty() {
        let sources = serde_json::json!(posters).to_string();
        c.execute("DELETE FROM season_posters WHERE series_id=? AND season IN (SELECT CAST(key AS INTEGER) FROM json_each(?) WHERE value IS NULL)", params![series_id,sources.as_str()]).await?;
        c.execute(
            "INSERT INTO season_posters(series_id,season,url)
            SELECT ?,CAST(key AS INTEGER),value FROM json_each(?) WHERE value IS NOT NULL
            ON CONFLICT(series_id,season) DO UPDATE SET url=excluded.url WHERE url<>excluded.url",
            params![series_id, sources],
        )
        .await?;
    }
    if !stills.is_empty() {
        let sources = serde_json::json!(stills).to_string();
        c.execute(
            "DELETE FROM episode_stills WHERE episode_id IN (
            SELECT e.id FROM json_each(?) j CROSS JOIN episodes e ON e.tvdb_id=CAST(j.key AS INTEGER)
            WHERE e.series_id=? AND j.value IS NULL)",
            params![sources.as_str(), series_id],
        )
        .await?;
        c.execute("INSERT INTO episode_stills(episode_id,url)
            SELECT e.id,j.value FROM json_each(?) j CROSS JOIN episodes e ON e.tvdb_id=CAST(j.key AS INTEGER)
            WHERE e.series_id=? AND j.value IS NOT NULL
            ON CONFLICT(episode_id) DO UPDATE SET url=excluded.url WHERE url<>excluded.url",params![sources,series_id]).await?;
    }
    Ok(())
}

/// Replaces `owner`'s complete source set inside the caller's transaction.
///
/// Each `(cover, url)` must name a cover the owner's domain supports and an admitted URL
/// ([`fetch::admit`]); anything else is dropped and logged, and the first entry per cover wins.
/// A cover whose URL changed or disappeared retires its cached bytes (the file is removed after
/// commit by [`super::purge_retired`]); an unchanged URL marks the cache stale so the next serve
/// revalidates it conditionally. Returns whether the stored URL set changed.
///
/// An empty `images` slice clears the owner's sources: pass it only when the provider document
/// explicitly carries an empty image list, not when the list is absent.
pub async fn record_sources(
    c: &Connection,
    owner: ArtworkOwner,
    images: &[(CoverType, String)],
) -> libsql::Result<bool> {
    let mut desired = BTreeMap::new();
    let mut refused = 0usize;
    for (cover, url) in images {
        match fetch::admit(url) {
            // Vector logos are never served (the fetcher accepts raster types only), so recording
            // one would only cost a futile download and a cooldown.
            Some(url) if fetch::is_svg(&url) => refused += 1,
            Some(url) if cover.allowed_for(owner.domain()) => {
                desired.entry(*cover).or_insert_with(|| String::from(url));
            }
            _ => refused += 1,
        }
    }
    if refused > 0 {
        eprintln!(
            "event=artwork_sources_refused domain={} owner={} count={refused}",
            owner.domain().as_str(),
            owner.id()
        );
    }
    let (domain, id) = (owner.domain().as_str(), owner.id());
    let mut rows = c
        .query(
            "SELECT cover_type,remote_url FROM artwork_sources WHERE domain=?1 AND owner_id=?2",
            params![domain, id],
        )
        .await?;
    let mut current = Vec::new();
    while let Some(row) = rows.next().await? {
        current.push((row.get::<String>(0)?, row.get::<String>(1)?));
    }
    drop(rows);
    let mut changed = false;
    for (cover, url) in &current {
        let wanted = CoverType::parse(cover).and_then(|cover| desired.remove(&cover));
        match wanted {
            Some(next) if next == *url => {
                c.execute(
                    // The revision counts observations, not URL changes: a fetch that started
                    // before this refresh must not discharge the revalidation it requests.
                    "UPDATE artwork_sources SET revision=revision+1,observed_at=unixepoch() WHERE domain=?1 AND owner_id=?2 AND cover_type=?3",
                    params![domain, id, cover.as_str()],
                )
                .await?;
                c.execute(
                    "UPDATE artwork_cache SET stale=1 WHERE domain=?1 AND owner_id=?2 AND cover_type=?3 AND retired=0",
                    params![domain, id, cover.as_str()],
                )
                .await?;
            }
            Some(next) => {
                c.execute(
                    "UPDATE artwork_sources SET remote_url=?4,revision=revision+1,observed_at=unixepoch() WHERE domain=?1 AND owner_id=?2 AND cover_type=?3",
                    params![domain, id, cover.as_str(), next],
                )
                .await?;
                retire(c, domain, id, cover).await?;
                changed = true;
            }
            None => {
                c.execute(
                    "DELETE FROM artwork_sources WHERE domain=?1 AND owner_id=?2 AND cover_type=?3",
                    params![domain, id, cover.as_str()],
                )
                .await?;
                retire(c, domain, id, cover).await?;
                changed = true;
            }
        }
    }
    for (cover, url) in desired {
        c.execute(
            "INSERT INTO artwork_sources(domain,owner_id,cover_type,remote_url,observed_at) VALUES(?1,?2,?3,?4,unixepoch())",
            params![domain, id, cover.as_str(), url],
        )
        .await?;
        changed = true;
    }
    Ok(changed)
}

async fn retire(c: &Connection, domain: &str, id: i64, cover: &str) -> libsql::Result<()> {
    c.execute(
        "UPDATE artwork_cache SET retired=1 WHERE domain=?1 AND owner_id=?2 AND cover_type=?3 AND retired=0",
        params![domain, id, cover],
    )
    .await?;
    Ok(())
}

/// Housekeeping, inside the caller's transaction: deletes at most `limit` sources whose owner no
/// catalog table references and that were last observed before `at - ORPHAN_RETENTION_SECONDS`,
/// and retires cache rows that no longer match a source. Returns rows affected.
pub async fn retire_orphans(c: &Connection, at: i64, limit: i64) -> libsql::Result<u64> {
    let mut rows = c
        .query(
            "SELECT s.id,s.domain,s.owner_id,s.cover_type FROM artwork_sources s
             WHERE s.observed_at<=?1 AND NOT CASE s.domain
              WHEN 'movie' THEN EXISTS(SELECT 1 FROM movie_metadata WHERE tmdb_id=s.owner_id)
               OR EXISTS(SELECT 1 FROM movie_discovery_candidates WHERE tmdb_id=s.owner_id)
              WHEN 'series' THEN EXISTS(SELECT 1 FROM series WHERE tvdb_id=s.owner_id)
              WHEN 'collection' THEN EXISTS(SELECT 1 FROM movie_collections WHERE tmdb_id=s.owner_id)
              ELSE EXISTS(SELECT 1 FROM movie_credits WHERE person_tmdb_id=s.owner_id) END
             ORDER BY s.observed_at,s.id LIMIT ?2",
            params![at.saturating_sub(ORPHAN_RETENTION_SECONDS), limit],
        )
        .await?;
    let mut orphans = Vec::new();
    while let Some(row) = rows.next().await? {
        orphans.push((
            row.get::<i64>(0)?,
            row.get::<String>(1)?,
            row.get::<i64>(2)?,
            row.get::<String>(3)?,
        ));
    }
    drop(rows);
    let mut affected = 0;
    for (source, domain, owner, cover) in orphans {
        retire(c, &domain, owner, &cover).await?;
        affected += c
            .execute("DELETE FROM artwork_sources WHERE id=?", [source])
            .await?;
    }
    affected += c
        .execute(
            "UPDATE artwork_cache SET retired=1 WHERE id IN (SELECT c.id FROM artwork_cache c WHERE c.retired=0 AND NOT EXISTS(SELECT 1 FROM artwork_sources s WHERE s.domain=c.domain AND s.owner_id=c.owner_id AND s.cover_type=c.cover_type AND s.remote_url=c.source_url) ORDER BY c.id LIMIT ?1)",
            [limit],
        )
        .await?;
    Ok(affected)
}

/// The live cache row for one key, only while it still matches the current source URL.
pub(super) struct Entry {
    pub(super) id: i64,
    pub(super) file_name: String,
    pub(super) sha256: String,
    pub(super) length: u64,
    pub(super) mime: String,
    pub(super) validators: fetch::Validators,
    pub(super) revalidate: bool,
}

pub(super) async fn entry(
    c: &Connection,
    owner: ArtworkOwner,
    cover: CoverType,
) -> libsql::Result<Option<Entry>> {
    let row = c
        .query(
            "SELECT c.id,c.file_name,c.content_sha256,c.byte_length,c.mime,c.etag,c.last_modified,
              c.stale=1 OR c.validated_at<=unixepoch()-?4 OR c.validated_at>unixepoch()
             FROM artwork_cache c JOIN artwork_sources s ON s.domain=c.domain AND s.owner_id=c.owner_id
              AND s.cover_type=c.cover_type AND s.remote_url=c.source_url
             WHERE c.domain=?1 AND c.owner_id=?2 AND c.cover_type=?3 AND c.retired=0",
            params![
                owner.domain().as_str(),
                owner.id(),
                cover.as_str(),
                REVALIDATE_AFTER_SECONDS
            ],
        )
        .await?
        .next()
        .await?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some(Entry {
        id: row.get(0)?,
        file_name: row.get(1)?,
        sha256: row.get(2)?,
        length: u64::try_from(row.get::<i64>(3)?).unwrap_or(0),
        mime: row.get(4)?,
        validators: fetch::Validators {
            etag: row.get(5)?,
            last_modified: row.get(6)?,
        },
        revalidate: row.get::<i64>(7)? != 0,
    }))
}

/// The owner's current source URL and its revision. A fetch captures the revision before it
/// starts so its completion only clears staleness recorded before that point.
pub(super) async fn source(
    c: &Connection,
    owner: ArtworkOwner,
    cover: CoverType,
) -> libsql::Result<Option<(String, i64)>> {
    c.query(
        "SELECT remote_url,revision FROM artwork_sources WHERE domain=?1 AND owner_id=?2 AND cover_type=?3",
        params![owner.domain().as_str(), owner.id(), cover.as_str()],
    )
    .await?
    .next()
    .await?
    .map(|row| Ok((row.get::<String>(0)?, row.get::<i64>(1)?)))
    .transpose()
}

pub(super) async fn retire_entry(c: &Connection, id: i64) -> libsql::Result<()> {
    c.execute("UPDATE artwork_cache SET retired=1 WHERE id=?", [id])
        .await?;
    Ok(())
}

/// Records a completed revalidation of entry `id`, but only while its source is still at
/// `revision`: a refresh that re-observed the source after the fetch began keeps it stale.
pub(super) async fn mark_validated(c: &Connection, id: i64, revision: i64) -> libsql::Result<()> {
    c.execute(
        "UPDATE artwork_cache SET stale=0,validated_at=unixepoch() WHERE id=?1 AND retired=0
          AND EXISTS(SELECT 1 FROM artwork_sources s WHERE s.domain=artwork_cache.domain AND s.owner_id=artwork_cache.owner_id
                     AND s.cover_type=artwork_cache.cover_type AND s.remote_url=artwork_cache.source_url AND s.revision=?2)",
        params![id, revision],
    )
    .await?;
    Ok(())
}

pub(super) struct NewEntry<'a> {
    pub(super) url: &'a str,
    /// The source revision captured before the download began.
    pub(super) revision: i64,
    pub(super) file_name: &'a str,
    pub(super) sha256: &'a str,
    pub(super) length: usize,
    pub(super) mime: &'static str,
    pub(super) validators: &'a fetch::Validators,
}

/// Publishes a downloaded file as the live entry, retiring the previous one, but only while
/// `url` is still the owner's source. Returns false (nothing written) when a refresh replaced
/// or removed the source during the download.
pub(super) async fn publish(
    c: &Connection,
    owner: ArtworkOwner,
    cover: CoverType,
    new: NewEntry<'_>,
) -> libsql::Result<bool> {
    let tx = c
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let result = async {
        let (domain, id) = (owner.domain().as_str(), owner.id());
        let current = tx
            .query(
                "SELECT revision FROM artwork_sources WHERE domain=?1 AND owner_id=?2 AND cover_type=?3 AND remote_url=?4",
                params![domain, id, cover.as_str(), new.url],
            )
            .await?
            .next()
            .await?
            .map(|row| row.get::<i64>(0))
            .transpose()?;
        let Some(current) = current else {
            return Ok(false);
        };
        // A refresh that re-observed the same URL during the download asked for revalidation
        // after these bytes were requested, so the new entry starts stale.
        let stale = i64::from(current != new.revision);
        retire(&tx, domain, id, cover.as_str()).await?;
        tx.execute(
            "INSERT INTO artwork_cache(domain,owner_id,cover_type,source_url,file_name,content_sha256,byte_length,mime,fetched_at,validated_at,etag,last_modified,stale)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,unixepoch(),unixepoch(),?9,?10,?11)",
            params![
                domain,
                id,
                cover.as_str(),
                new.url,
                new.file_name,
                new.sha256,
                new.length as i64,
                new.mime,
                new.validators.etag.clone(),
                new.validators.last_modified.clone(),
                stale
            ],
        )
        .await?;
        Ok(true)
    }
    .await;
    match result {
        Ok(published) => {
            tx.commit().await?;
            Ok(published)
        }
        Err(error) => {
            let _ = tx.rollback().await;
            Err(error)
        }
    }
}

pub(super) async fn retired(c: &Connection, limit: i64) -> libsql::Result<Vec<(i64, String)>> {
    let mut rows = c
        .query(
            "SELECT id,file_name FROM artwork_cache WHERE retired=1 ORDER BY id LIMIT ?",
            [limit],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push((row.get(0)?, row.get(1)?));
    }
    Ok(out)
}

pub(super) struct LiveCacheEntry {
    pub(super) id: i64,
    pub(super) file_name: String,
    pub(super) length: u64,
    pub(super) sha256: String,
    pub(super) mime: String,
}

/// Returns up to `limit` live (`retired=0`) cache entries ordered after `after_id` for integrity auditing.
pub(super) async fn live_batch(
    c: &Connection,
    after_id: i64,
    limit: i64,
) -> libsql::Result<Vec<LiveCacheEntry>> {
    let mut rows = c
        .query(
            "SELECT id,file_name,byte_length,content_sha256,mime FROM artwork_cache
             WHERE retired=0 AND id>?1 ORDER BY id LIMIT ?2",
            params![after_id, limit],
        )
        .await?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().await? {
        out.push(LiveCacheEntry {
            id: row.get(0)?,
            file_name: row.get(1)?,
            length: u64::try_from(row.get::<i64>(2)?).unwrap_or(0),
            sha256: row.get(3)?,
            mime: row.get(4)?,
        });
    }
    Ok(out)
}

pub(super) async fn forget(c: &Connection, id: i64) -> libsql::Result<()> {
    c.execute("DELETE FROM artwork_cache WHERE id=? AND retired=1", [id])
        .await?;
    Ok(())
}

/// Names among `names` that any cache row (live or retired) still owns.
pub(super) async fn known_files(
    c: &Connection,
    names: &[String],
) -> libsql::Result<std::collections::BTreeSet<String>> {
    let mut known = std::collections::BTreeSet::new();
    for chunk in names.chunks(200) {
        let sql = format!(
            "SELECT file_name FROM artwork_cache WHERE file_name IN ({})",
            vec!["?"; chunk.len()].join(",")
        );
        let mut rows = c
            .query(
                &sql,
                chunk
                    .iter()
                    .map(|n| libsql::Value::Text(n.clone()))
                    .collect::<Vec<_>>(),
            )
            .await?;
        while let Some(row) = rows.next().await? {
            known.insert(row.get::<String>(0)?);
        }
    }
    Ok(known)
}

impl ArtworkDomain {
    /// The library title (domain, row id) whose folder may hold local artwork for this owner.
    pub(super) fn library_sql(self) -> Option<&'static str> {
        match self {
            Self::Movie => Some(
                "SELECT m.id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=? ORDER BY m.id LIMIT 1",
            ),
            Self::Series => Some("SELECT id FROM series WHERE tvdb_id=? ORDER BY id LIMIT 1"),
            Self::Collection | Self::Person => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn stale(c: &Connection) -> libsql::Result<Vec<i64>> {
        let mut rows = c
            .query(
                "SELECT stale FROM artwork_cache WHERE retired=0 ORDER BY id",
                (),
            )
            .await?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await? {
            out.push(row.get(0)?);
        }
        Ok(out)
    }

    #[tokio::test]
    async fn a_refresh_during_a_fetch_keeps_its_revalidation_pending()
    -> Result<(), crate::db::Error> {
        let dir =
            std::env::temp_dir().join(format!("hrrdarr-artwork-revision-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir)?;
        let db = crate::db::Database::open_local(dir.join("db")).await?;
        let c = db.connect().await?;
        let owner = ArtworkOwner::movie(603).expect("valid owner");
        let url = "https://image.tmdb.org/t/p/original/poster.jpg";
        let images = [(CoverType::Poster, url.to_owned())];
        record_sources(&c, owner, &images).await?;
        let validators = fetch::Validators::default();
        let new = |file_name, revision| NewEntry {
            url,
            revision,
            file_name,
            sha256: "b".repeat(64).leak(),
            length: 10,
            mime: "image/jpeg",
            validators: &validators,
        };
        let (_, first) = source(&c, owner, CoverType::Poster).await?.expect("source");
        assert!(
            publish(
                &c,
                owner,
                CoverType::Poster,
                new("a".repeat(32).leak(), first)
            )
            .await?
        );
        assert_eq!(stale(&c).await?, [0]);

        // A refresh re-observes the URL, and a revalidation starts (capturing that revision).
        record_sources(&c, owner, &images).await?;
        let (_, started) = source(&c, owner, CoverType::Poster).await?.expect("source");
        assert_eq!(stale(&c).await?, [1]);
        // Another refresh lands before the fetch completes: completing the older fetch must not
        // discharge it.
        record_sources(&c, owner, &images).await?;
        let id = entry(&c, owner, CoverType::Poster)
            .await?
            .expect("entry")
            .id;
        mark_validated(&c, id, started).await?;
        assert_eq!(stale(&c).await?, [1]);
        let (_, latest) = source(&c, owner, CoverType::Poster).await?.expect("source");
        mark_validated(&c, id, latest).await?;
        assert_eq!(stale(&c).await?, [0]);

        // A download that began before a same-URL refresh publishes, but stays stale.
        record_sources(&c, owner, &images).await?;
        assert!(
            publish(
                &c,
                owner,
                CoverType::Poster,
                new("c".repeat(32).leak(), latest)
            )
            .await?
        );
        assert_eq!(stale(&c).await?, [1]);
        Ok(())
    }
}
