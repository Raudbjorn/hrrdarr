//! Persistent integer IDs are issued once for each application/resource/key.
//! Native integer catalogs keep their own IDs and never use this table.
use super::*;
use libsql::{Connection, params};

#[derive(Clone, Copy)]
pub(super) enum Resource {
    AltTitle(i64),
    History,
    Queue,
    Blocklist,
    Provider,
    Command,
}
impl Resource {
    fn name(self) -> &'static str {
        match self {
            Self::AltTitle(_) => "alttitle",
            Self::History => "history",
            Self::Queue => "queue",
            Self::Blocklist => "blocklist",
            Self::Provider => "provider",
            Self::Command => "command",
        }
    }
}
pub(super) fn digest(key: &impl serde::Serialize) -> Result<String> {
    let bytes =
        serde_json::to_vec(key).map_err(|_| Failure::new(StatusCode::INTERNAL_SERVER_ERROR))?;
    Ok(ring::digest::digest(&ring::digest::SHA256, &bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

async fn lookup(c: &Connection, media: &str, resource: Resource, keys: &str) -> Result<Vec<i32>> {
    let mut rows=c.query("SELECT i.id FROM json_each(?1) j JOIN v3_wire_ids i ON i.media_type=?2 AND i.resource=?3 AND i.identity_hash=j.value ORDER BY j.key",params![keys,media,resource.name()]).await?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().await? {
        ids.push(wire_id(row.get(0)?)?);
    }
    Ok(ids)
}
pub(super) async fn find_one(
    app: &Application,
    resource: Resource,
    hash: &str,
) -> Result<Option<i32>> {
    let c = app.db.connect().await?;
    let row = c
        .query(
            "SELECT id FROM v3_wire_ids WHERE media_type=?1 AND resource=?2 AND identity_hash=?3",
            params![app.media(), resource.name(), hash],
        )
        .await?
        .next()
        .await?;
    row.map(|r| wire_id(r.get(0)?)).transpose()
}
pub(super) async fn resolve(
    app: &Application,
    resource: Resource,
    hashes: &[String],
) -> Result<Vec<i32>> {
    if hashes.is_empty() {
        return Ok(Vec::new());
    }
    if hashes.len() > 1000 {
        return Err(Failure::new(StatusCode::SERVICE_UNAVAILABLE));
    }
    let keys = serde_json::to_string(hashes)
        .map_err(|_| Failure::new(StatusCode::INTERNAL_SERVER_ERROR))?;
    let c = app.db.connect().await?;
    let ids = lookup(&c, app.media(), resource, &keys).await?;
    if ids.len() == hashes.len() {
        return Ok(ids);
    }
    // Recheck under the writer lock. INSERT OR IGNORE would advance the
    // AUTOINCREMENT counter on every lookup, eventually exhausting i32 IDs.
    let tx = app.db.begin_write(&c).await?;
    let ids = resolve_in(&tx, app, resource, hashes).await?;
    tx.commit().await?;
    Ok(ids)
}

/// Callers admitting a command must hold the same immediate transaction
/// through the native insert and creation of its public identifier.
pub(super) async fn resolve_in(
    c: &Connection,
    app: &Application,
    resource: Resource,
    hashes: &[String],
) -> Result<Vec<i32>> {
    if hashes.len() > 1000 || hashes.iter().any(|key| key.len() != 64) {
        return Err(Failure::new(StatusCode::SERVICE_UNAVAILABLE));
    }
    let keys = serde_json::to_string(hashes)
        .map_err(|_| Failure::new(StatusCode::INTERNAL_SERVER_ERROR))?;
    let metadata = match resource {
        Resource::AltTitle(id) => Some(id),
        _ => None,
    };
    c.execute("INSERT INTO v3_wire_ids(media_type,resource,identity_hash,metadata_id)
        SELECT DISTINCT ?1,?2,j.value,?4 FROM json_each(?3) j
        WHERE NOT EXISTS (SELECT 1 FROM v3_wire_ids WHERE media_type=?1 AND resource=?2 AND identity_hash=j.value)",
        params![app.media(),resource.name(),keys.clone(),metadata]).await?;
    let ids = lookup(c, app.media(), resource, &keys).await?;
    if ids.len() != hashes.len() {
        return Err(Failure::new(StatusCode::SERVICE_UNAVAILABLE));
    }

    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    #[tokio::test]
    async fn v3_identity_retains_domain_and_kind_across_restart() {
        let root = Scratch(std::env::temp_dir().join(format!("v3-ids-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir(&root.0).unwrap();
        let open = |db: Database, domain| Application {
            db: Arc::new(db),
            domain,
            paths: Arc::new(vec![]),
            started: chrono::Utc::now(),
        };
        let file = root.0.join("library.db");
        let mut app = open(Database::open_local(&file).await.unwrap(), MediaDomain::Tv);
        let key = digest(&"same-native-key").unwrap();
        let requests = [key.clone(), digest(&"second-key").unwrap(), key.clone()];
        let first = resolve(&app, Resource::Queue, &requests).await.unwrap();
        assert_eq!(first[0], first[2]);
        assert_ne!(first[0], first[1]);
        assert_ne!(
            resolve(&app, Resource::History, &requests).await.unwrap()[0],
            first[0]
        );
        app.domain = MediaDomain::Movies;
        assert_ne!(
            resolve(&app, Resource::Queue, &requests).await.unwrap()[0],
            first[0]
        );
        drop(app);
        let app = open(Database::open_local(&file).await.unwrap(), MediaDomain::Tv);
        assert_eq!(
            resolve(&app, Resource::Queue, &requests).await.unwrap(),
            first
        );
        let conn = app.db.connect().await.unwrap();
        assert!(conn.execute("DELETE FROM v3_wire_ids", ()).await.is_err());
        assert!(
            conn.execute("UPDATE v3_wire_ids SET resource='provider'", ())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn movie_provider_identity_survives_alternative_title_upgrade() {
        let root = Scratch(std::env::temp_dir().join(format!("v3-title-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir(&root.0).unwrap();
        let file = root.0.join("library.db");
        let history = crate::db::test_migration_histories()[0];
        let count = history
            .iter()
            .position(|(name, _)| *name == "v3_alternate_title_ids")
            .unwrap();
        let (raw, c) = crate::db::published_prefix_tests::seed_lineage(&file, history, count)
            .await
            .unwrap();
        let provider = digest(&"movie-provider").unwrap();
        c.execute("INSERT INTO v3_wire_ids(id,media_type,resource,identity_hash) VALUES(77,'movies','provider',?)",[provider.clone()]).await.unwrap();
        drop(c);
        drop(raw);
        let app = Application {
            db: Arc::new(Database::open_local(&file).await.unwrap()),
            domain: MediaDomain::Movies,
            paths: Arc::new(vec![]),
            started: chrono::Utc::now(),
        };
        let title = digest(&(81, "Also known as")).unwrap();
        let ids = resolve(&app, Resource::AltTitle(81), std::slice::from_ref(&title))
            .await
            .unwrap();
        assert!(ids[0] > 77);
        assert_eq!(
            resolve(&app, Resource::AltTitle(81), &[title])
                .await
                .unwrap(),
            ids
        );
        assert_eq!(
            resolve(&app, Resource::Provider, &[provider])
                .await
                .unwrap(),
            vec![77]
        );
        let c = app.db.connect().await.unwrap();
        assert!(c.execute("INSERT INTO v3_wire_ids(media_type,resource,identity_hash,metadata_id) VALUES('tv','alttitle',?,81)",[digest(&"wrong-scope").unwrap()]).await.is_err());
    }
}
