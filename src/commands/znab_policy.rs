//! Check the resolved torrent before client submission and client file names before import.
use super::*;
use crate::providers::{download::PreparedSubmission, qbittorrent};

pub(super) struct Policy {
    reject_hashes: bool,
    reject_files: bool,
    groups: Vec<u32>,
    extensions: String,
}

impl Policy {
    pub(super) async fn read(c: &Connection, receipt: Uuid) -> Result<Option<Self>> {
        let Some(row) = c.query(
            "SELECT s.reject_blocklisted_hashes,s.reject_blocked_extensions,s.fail_downloads,e.extensions
             FROM rss_candidates r JOIN provider_scopes s ON s.provider_id=r.indexer_id AND s.media_type=r.media_type
             CROSS JOIN tv_rejected_extensions e WHERE r.id=? AND (s.reject_blocklisted_hashes OR s.fail_downloads<>'[]')",
            [receipt.to_string()],
        ).await?.next().await? else { return Ok(None) };
        Ok(Some(Self {
            reject_hashes: row.get::<i64>(0)? != 0,
            reject_files: row.get::<i64>(1)? != 0,
            groups: serde_json::from_str(&row.get::<String>(2)?).map_err(|_| bad())?,
            extensions: row.get(3)?,
        }))
    }

    pub(super) fn blocked(&self, name: &[u8]) -> bool {
        let Some(dot) = name.iter().rposition(|&b| b == b'.') else {
            return false;
        };
        let ext = &name[dot + 1..];
        if ext.is_empty() {
            return false;
        }
        let matches = |s: &str| ext.eq_ignore_ascii_case(s.as_bytes());
        (self.groups.contains(&0) && ["bat", "cmd", "exe", "sh"].into_iter().any(matches))
            || (self.groups.contains(&1)
                && ["arj", "lnk", "lzh", "ps1", "scr", "vbs", "zipx"]
                    .into_iter()
                    .any(matches))
            || (self.groups.contains(&2)
                && self
                    .extensions
                    .split(',')
                    .any(|s| matches(s.trim().trim_start_matches('.'))))
    }

    pub(super) async fn rejects(
        &self,
        c: &Connection,
        prepared: &PreparedSubmission,
        series: Option<i64>,
        movie: Option<i64>,
    ) -> Result<bool> {
        if self.reject_files
            && !self.groups.is_empty()
            && let Some(bytes) = prepared.metainfo()
            && qbittorrent::torrent_has_blocked_file(bytes, |name| self.blocked(name))
                .unwrap_or(true)
        {
            return Ok(true);
        }
        if self.reject_hashes {
            for hash in prepared.identity().hashes() {
                if hash_blocked(c, series, movie, hash).await? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

async fn hash_blocked(
    c: &Connection,
    series: Option<i64>,
    movie: Option<i64>,
    hash: &str,
) -> Result<bool> {
    Ok(c.query(
        "SELECT 1 FROM rss_candidates r JOIN download_failures f ON f.candidate_id=r.id
         WHERE (r.series_id=?1 OR r.movie_id=?2) AND f.blocklisted=1 AND f.allowed_at IS NULL
           AND (r.observed_hash=?3 COLLATE NOCASE OR EXISTS(
               SELECT 1 FROM json_each(r.submission_identity_json,'$.hashes') WHERE value=?3 COLLATE NOCASE)) LIMIT 1",
        params![series, movie, hash],
    ).await?.next().await?.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn znab_policy_checks_file_names_not_arbitrary_torrent_strings() {
        let policy = Policy {
            reject_hashes: false,
            reject_files: true,
            groups: vec![0, 2],
            extensions: ".iso, foo".into(),
        };
        let check = |bytes: &[u8]| {
            qbittorrent::torrent_has_blocked_file(bytes, |name| policy.blocked(name)).unwrap()
        };
        assert!(check(b"d4:infod4:name5:x.EXEee"));
        assert!(check(b"d4:infod5:filesld4:pathl3:dir5:x.fooeeeee"));
        assert!(check(b"d4:infod9:file treed5:x.isod0:deeeeee"));
        assert!(!check(b"d4:infod4:name5:x.mkv6:pieces5:x.exeee"));
        assert!(!policy.blocked(b"x.scr"));
    }

    #[tokio::test]
    async fn znab_policy_hash_follows_target_and_allow_action() {
        let db = libsql::Builder::new_local(":memory:")
            .build()
            .await
            .unwrap();
        let c = db.connect().unwrap();
        c.execute_batch("CREATE TABLE rss_candidates(id,series_id,movie_id,observed_hash,submission_identity_json);
            CREATE TABLE download_failures(candidate_id,blocklisted,allowed_at);
            INSERT INTO rss_candidates VALUES(1,7,NULL,'abc','{\"hashes\":[\"abc\",\"def\"]}');
            INSERT INTO download_failures VALUES(1,1,NULL);").await.unwrap();
        assert!(hash_blocked(&c, Some(7), None, "DEF").await.unwrap());
        assert!(!hash_blocked(&c, None, Some(7), "abc").await.unwrap());
        c.execute("UPDATE download_failures SET allowed_at=1", ())
            .await
            .unwrap();
        assert!(!hash_blocked(&c, Some(7), None, "abc").await.unwrap());
    }
}
