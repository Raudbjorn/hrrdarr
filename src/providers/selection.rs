//! Default client selection uses scoped owner tags and volatile per-domain cursors. Only clients
//! sharing the indexer's release protocol are eligible; an explicit mismatch is rejected visibly.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ClientSelection {
    Default {},
    Explicit {
        provider_id: Uuid,
        provider_revision: i64,
    },
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClientRef {
    pub client_id: String,
    pub client_revision: i64,
}
struct Eligible {
    client: ClientRef,
    priority: i64,
    tagged: bool,
    matching: bool,
    blocked: bool,
}
pub(super) fn tags_input<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<Vec<i64>>, D::Error> {
    Vec::<i64>::deserialize(d).map(Some)
}
pub(super) async fn read_tags(c: &Connection, id: &str, media: &str) -> Result<Vec<i64>> {
    let mut rows = c.query("SELECT tag_id FROM download_client_tags WHERE provider_id=? AND media_type=? ORDER BY tag_id LIMIT 201",params![id,media]).await?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().await? {
        ids.push(row.get(0)?);
    }
    if ids.len() > crate::tags::MAX_ASSIGNMENTS {
        return Err(corrupt());
    }
    Ok(ids)
}
pub(super) async fn validate_tags(c: &Connection, media: &str, ids: &[i64]) -> Result<()> {
    crate::tags::validate(&crate::tags::Assignment {
        mode: crate::tags::Mode::Replace,
        ids: ids.to_vec(),
    })
    .map_err(|_| bad())?;
    for id in ids {
        if c.query(
            "SELECT 1 FROM tags WHERE id=? AND media_type=?",
            params![*id, media],
        )
        .await?
        .next()
        .await?
        .is_none()
        {
            return Err(bad());
        }
    }
    Ok(())
}
fn unavailable() -> Error {
    Error::Plain(
        StatusCode::CONFLICT,
        "download_client_unavailable",
        "No eligible download client is available",
    )
}
fn protocol_mismatch() -> Error {
    Error::Plain(
        StatusCode::CONFLICT,
        "protocol_mismatch",
        "The selected download client does not accept this release protocol",
    )
}
fn domain(target: &crate::db::MediaTarget) -> (&'static str, usize, i64) {
    match target {
        crate::db::MediaTarget::Episode(id) => ("tv", 0, *id),
        crate::db::MediaTarget::Movie(id) => ("movies", 1, *id),
    }
}
fn filter(mut clients: Vec<Eligible>, binding: Option<&str>, strict: bool) -> Vec<Eligible> {
    let matching = clients.iter().any(|c| c.matching);
    clients.retain(|c| if matching { c.matching } else { !c.tagged });
    if let Some(binding) = binding {
        clients.retain(|c| c.client.client_id == binding);
    }
    if strict || clients.iter().any(|c| !c.blocked) {
        clients.retain(|c| !c.blocked);
    }
    clients.sort_by(|a, b| {
        a.priority
            .cmp(&b.priority)
            .then_with(|| a.client.client_id.cmp(&b.client.client_id))
    });
    clients
}
fn order(mut clients: Vec<Eligible>, last: Option<&str>, movies: bool) -> Vec<ClientRef> {
    if movies && let Some(first) = clients.first() {
        let priority = first.priority;
        clients.retain(|c| c.priority == priority);
        let next = last
            .and_then(|last| {
                clients
                    .iter()
                    .position(|c| c.client.client_id.as_str() > last)
            })
            .unwrap_or(0);
        return vec![clients.remove(next).client];
    }
    let mut start = 0;
    while start < clients.len() {
        let count = clients[start..]
            .iter()
            .take_while(|c| c.priority == clients[start].priority)
            .count();
        let group = &mut clients[start..start + count];
        if let Some(position) = group
            .iter()
            .position(|c| Some(c.client.client_id.as_str()) == last)
        {
            group.rotate_left((position + 1) % count);
        }
        start += count;
    }
    clients.into_iter().map(|c| c.client).collect()
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelectionSource {
    Indexer(Uuid),
    UnconfiguredPush(Protocol),
}
impl From<Uuid> for SelectionSource {
    fn from(id: Uuid) -> Self {
        Self::Indexer(id)
    }
}

async fn eligible(
    c: &Connection,
    source: SelectionSource,
    target: &crate::db::MediaTarget,
    intent: ClientSelection,
    strict: bool,
    now: i64,
) -> Result<Vec<Eligible>> {
    if c.is_autocommit() {
        return Err(corrupt());
    }
    let (media, _, target_id) = domain(target);
    let (protocol, binding): (String, Option<String>) = match source {
        SelectionSource::UnconfiguredPush(proto) => (
            match proto {
                Protocol::Torrent => "torrent".to_owned(),
                Protocol::Usenet => "usenet".to_owned(),
            },
            None,
        ),
        SelectionSource::Indexer(indexer) => {
            let source=c.query("SELECT r.protocol,s.download_client_id FROM providers p JOIN provider_implementations r ON r.implementation=p.implementation JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=? AND p.enabled=1 AND r.kind='indexer' AND s.media_type=?",params![indexer.to_string(),media]).await?.next().await?.ok_or_else(unavailable)?;
            (source.get(0)?, source.get(1)?)
        }
    };
    if !matches!(protocol.as_str(), "torrent" | "usenet") {
        return Err(Error::Plain(
            StatusCode::CONFLICT,
            "unsupported_target",
            "No client implements this release protocol",
        ));
    }
    // A stored binding predating protocol validation cannot silently select nothing. It governs
    // the default selection only: an explicit client is validated against the indexer's protocol
    // on its own below, so an unrelated stored preference cannot veto a valid override.
    if matches!(&intent, ClientSelection::Default { .. }) {
        if let Some(bound) = &binding {
            if let Some(row) = c.query("SELECT r.protocol FROM providers p JOIN provider_implementations r ON r.implementation=p.implementation WHERE p.id=? AND r.kind='download_client'",[bound.clone()]).await?.next().await? {
                if row.get::<String>(0)? != protocol {
                    return Err(protocol_mismatch());
                }
            }
        }
    }
    let owner = match target {
        crate::db::MediaTarget::Episode(_) => c
            .query("SELECT series_id FROM episodes WHERE id=?", [target_id])
            .await?
            .next()
            .await?
            .ok_or_else(unavailable)?
            .get::<i64>(0)?,
        crate::db::MediaTarget::Movie(_) => c
            .query("SELECT id FROM movies WHERE id=?", [target_id])
            .await?
            .next()
            .await?
            .ok_or_else(unavailable)?
            .get::<i64>(0)?,
    };
    if let ClientSelection::Explicit {
        provider_id,
        provider_revision,
    } = intent
    {
        let row = c.query("SELECT p.id,p.revision,p.priority,r.protocol FROM providers p JOIN provider_implementations r ON r.implementation=p.implementation JOIN provider_scopes s ON s.provider_id=p.id WHERE p.id=? AND p.revision=? AND p.enabled=1 AND r.kind='download_client' AND s.media_type=?",params![provider_id.to_string(),provider_revision,media]).await?.next().await?.ok_or_else(unavailable)?;
        if row.get::<String>(3)? != protocol {
            return Err(protocol_mismatch());
        }
        return Ok(vec![Eligible {
            client: ClientRef {
                client_id: row.get(0)?,
                client_revision: row.get(1)?,
            },
            priority: row.get(2)?,
            tagged: false,
            matching: false,
            blocked: false,
        }]);
    }
    let (table, column) = if media == "tv" {
        ("series_tags", "series_id")
    } else {
        ("movie_tags", "movie_id")
    };
    let mut rows=c.query(&format!("SELECT p.id,p.revision,p.priority,EXISTS(SELECT 1 FROM download_client_tags t WHERE t.provider_id=p.id AND t.media_type=s.media_type),EXISTS(SELECT 1 FROM download_client_tags t JOIN {table} o ON o.tag_id=t.tag_id WHERE t.provider_id=p.id AND t.media_type=s.media_type AND o.{column}=?),COALESCE(b.disabled_until>?,0) FROM providers p JOIN provider_scopes s ON s.provider_id=p.id LEFT JOIN download_client_status b ON b.provider_id=p.id AND b.media_type=s.media_type AND b.config_revision=p.revision WHERE p.enabled=1 AND p.implementation IN (SELECT implementation FROM provider_implementations WHERE kind='download_client' AND protocol=?) AND s.media_type=? ORDER BY p.id LIMIT ?"),params![owner,now,protocol.clone(),media,(MAX_DOMAIN_CLIENTS+1) as i64]).await?;
    let mut clients = Vec::new();
    while let Some(row) = rows.next().await? {
        clients.push(Eligible {
            client: ClientRef {
                client_id: row.get(0)?,
                client_revision: row.get(1)?,
            },
            priority: row.get(2)?,
            tagged: row.get::<i64>(3)? == 1,
            matching: row.get::<i64>(4)? == 1,
            blocked: row.get::<i64>(5)? == 1,
        });
    }
    if clients.len() > MAX_DOMAIN_CLIENTS {
        return Err(Error::Plain(
            StatusCode::CONFLICT,
            "refresh_limit",
            "Client selection exceeds its bound",
        ));
    }
    clients = filter(clients, binding.as_deref(), strict);
    if clients.is_empty() {
        return Err(unavailable());
    }
    Ok(clients)
}
impl RefreshClient {
    pub(crate) async fn selection_plan(
        &self,
        c: &Connection,
        source: impl Into<SelectionSource>,
        target: &crate::db::MediaTarget,
        intent: ClientSelection,
        strict: bool,
        now: i64,
    ) -> std::result::Result<Vec<ClientRef>, AutomationError> {
        let clients = eligible(c, source.into(), target, intent, strict, now)
            .await
            .map_err(refresh_error)?;
        let (_, index, _) = domain(target);
        let cursor = self
            .0
            .selection_cursor
            .lock()
            .map_err(|_| RefreshError::new("provider_unavailable", false))?;
        Ok(order(clients, cursor[index].as_deref(), index == 1))
    }
    pub(crate) async fn revalidate_selection(
        &self,
        c: &Connection,
        source: impl Into<SelectionSource>,
        target: &crate::db::MediaTarget,
        intent: ClientSelection,
        strict: bool,
        now: i64,
        selected: &ClientRef,
    ) -> std::result::Result<(), AutomationError> {
        if eligible(c, source.into(), target, intent, strict, now)
            .await
            .map_err(refresh_error)?
            .iter()
            .any(|c| &c.client == selected)
        {
            Ok(())
        } else {
            Err(RefreshError::new("download_client_unavailable", false))
        }
    }
    pub(crate) fn selection_committed(&self, domain: MediaDomain, client_id: &str) {
        if matches!(domain, MediaDomain::Movies)
            && let Ok(mut cursor) = self.0.selection_cursor.lock()
        {
            cursor[1] = Some(client_id.into());
        }
    }
    pub(crate) fn selection_succeeded(&self, domain: MediaDomain, client_id: &str) {
        if matches!(domain, MediaDomain::Tv)
            && let Ok(mut cursor) = self.0.selection_cursor.lock()
        {
            cursor[0] = Some(client_id.into());
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn client(id: &str, priority: i64, tagged: bool, matching: bool, blocked: bool) -> Eligible {
        Eligible {
            client: ClientRef {
                client_id: id.into(),
                client_revision: 1,
            },
            priority,
            tagged,
            matching,
            blocked,
        }
    }
    #[test]
    fn tags_displace_untagged_then_binding_and_backoff_apply() {
        assert_eq!(
            filter(
                vec![
                    client("a", 1, false, false, false),
                    client("b", 2, true, true, false)
                ],
                None,
                false
            )[0]
            .client
            .client_id,
            "b"
        );
        assert!(
            filter(
                vec![
                    client("a", 1, false, false, false),
                    client("b", 2, true, true, false)
                ],
                Some("a"),
                false
            )
            .is_empty()
        );
        assert_eq!(
            filter(
                vec![
                    client("a", 1, false, false, true),
                    client("b", 2, false, false, false)
                ],
                None,
                false
            )[0]
            .client
            .client_id,
            "b"
        );
        assert_eq!(
            filter(vec![client("a", 1, false, false, true)], None, false).len(),
            1
        );
        assert!(filter(vec![client("a", 1, false, false, true)], None, true).is_empty());
        assert!(filter(vec![client("a", 1, true, false, false)], None, false).is_empty());
    }
    #[test]
    fn domain_rotation_and_priority_groups_are_distinct() {
        let clients = || {
            vec![
                client("a", 1, false, false, false),
                client("b", 1, false, false, false),
                client("c", 2, false, false, false),
            ]
        };
        assert_eq!(
            order(clients(), Some("a"), false)
                .iter()
                .map(|c| c.client_id.as_str())
                .collect::<Vec<_>>(),
            vec!["b", "a", "c"]
        );
        assert_eq!(
            order(clients(), Some("a"), true)
                .iter()
                .map(|c| c.client_id.as_str())
                .collect::<Vec<_>>(),
            vec!["b"]
        );
        assert_eq!(order(clients(), Some("b"), true)[0].client_id, "a");
        assert_eq!(order(clients(), Some("aa"), true)[0].client_id, "b");
    }
    #[tokio::test]
    async fn transactional_selection_resolves_each_domain_and_explicit_override() {
        let root = std::env::temp_dir().join(format!("hrrdarr-selection-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let db = Arc::new(Database::open_local(root.join("db")).await.unwrap());
        let (_, client) = router_with_refresh(db.clone(), None);
        let c = db.connect().await.unwrap();
        c.execute_batch("INSERT INTO series(id,title,path)VALUES(1,'TV','/tv/1'); INSERT INTO seasons(series_id,number)VALUES(1,1); INSERT INTO episodes(id,series_id,season,number,title)VALUES(1,1,1,1,'Episode'); INSERT INTO movie_metadata(id,title)VALUES(1,'Movie'); INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/movies/1'); INSERT INTO tags(id,media_type,label)VALUES(1,'tv','tv-tag'),(2,'movies','movie-tag'); INSERT INTO series_tags(series_id,tag_id)VALUES(1,1); INSERT INTO movie_tags(movie_id,tag_id)VALUES(1,2);").await.unwrap();
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await
            .unwrap();
        let indexer = Uuid::new_v4();
        let untagged = Uuid::new_v4();
        let tagged = Uuid::new_v4();
        for (id, implementation) in [
            (indexer, "torznab"),
            (untagged, "qbittorrent"),
            (tagged, "qbittorrent"),
        ] {
            tx.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,?,?,1,1,1,1,'http://127.0.0.1:1')",params![id.to_string(),implementation,id.to_string()]).await.unwrap();
            let settings: ProviderSettings = if implementation == "torznab" {
                serde_json::from_value(serde_json::json!({"implementation":"torznab","endpoint":"http://127.0.0.1:1","tv":{"categories":[5000],"anime_categories":[]},"movies":{"categories":[2000]}})).unwrap()
            } else {
                serde_json::from_value(serde_json::json!({"implementation":"qbittorrent","endpoint":"http://127.0.0.1:1","tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0,"tags":if id==tagged {vec![1]}else{vec![]}},"movies":{"category":"movies","imported_category":null,"recent_priority":0,"older_priority":0,"tags":if id==tagged {vec![2]}else{vec![]}}})).unwrap()
            };
            write_scopes(&tx, &id.to_string(), &settings).await.unwrap();
        }
        for target in [
            crate::db::MediaTarget::Episode(1),
            crate::db::MediaTarget::Movie(1),
        ] {
            let plan = client
                .selection_plan(
                    &tx,
                    indexer,
                    &target,
                    ClientSelection::Default {},
                    false,
                    1000,
                )
                .await
                .unwrap();
            assert_eq!(
                plan,
                vec![ClientRef {
                    client_id: tagged.to_string(),
                    client_revision: 1
                }]
            );
            let explicit = ClientSelection::Explicit {
                provider_id: untagged,
                provider_revision: 1,
            };
            assert_eq!(
                client
                    .selection_plan(&tx, indexer, &target, explicit, true, 1000)
                    .await
                    .unwrap()[0]
                    .client_id,
                untagged.to_string()
            );
            let media = domain(&target).0;
            tx.execute("UPDATE provider_scopes SET download_client_id=? WHERE provider_id=? AND media_type=?",params![untagged.to_string(),indexer.to_string(),media]).await.unwrap();
            assert_eq!(
                client
                    .selection_plan(
                        &tx,
                        indexer,
                        &target,
                        ClientSelection::Default {},
                        false,
                        1000
                    )
                    .await
                    .unwrap_err()
                    .code,
                "download_client_unavailable"
            );
            assert!(
                client
                    .revalidate_selection(
                        &tx,
                        indexer,
                        &target,
                        explicit,
                        true,
                        1000,
                        &ClientRef {
                            client_id: untagged.to_string(),
                            client_revision: 1
                        }
                    )
                    .await
                    .is_ok()
            );
            assert!(
                client
                    .selection_plan(
                        &tx,
                        indexer,
                        &target,
                        ClientSelection::Explicit {
                            provider_id: untagged,
                            provider_revision: 2
                        },
                        false,
                        1000
                    )
                    .await
                    .is_err()
            );
        }
        // Fill up to 127 and then 128 clients (including mixed torrent implementations); every
        // accepted configuration up to MAX_DOMAIN_CLIENTS remains selectable without refresh_limit.
        let settings = read(&tx, &untagged.to_string()).await.unwrap().0.settings;
        let deluge_settings: ProviderSettings = serde_json::from_value(serde_json::json!({
            "implementation": "deluge",
            "endpoint": "http://127.0.0.1:1/json",
            "tv": {"category": "tv", "recent_priority": "last", "older_priority": "last", "add_paused": false, "tags": []},
            "movies": {"category": "movies", "recent_priority": "last", "older_priority": "last", "add_paused": false, "tags": []}
        }))
        .unwrap();
        // 2 already exist (`tagged` and `untagged`); add 125 more to reach 127.
        for _ in 0..125 {
            let id = Uuid::new_v4().to_string();
            tx.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,'qbittorrent',?,1,1,1,1,'http://127.0.0.1:1')",params![id.clone(),id.clone()]).await.unwrap();
            write_scopes(&tx, &id, &settings).await.unwrap();
        }
        // Check 127 clients, then add the 128th (a Deluge client) and check 128 clients.
        for step in 0..2 {
            if step == 1 {
                let id = Uuid::new_v4().to_string();
                tx.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,'deluge',?,1,1,1,1,'http://127.0.0.1:1/json')",params![id.clone(),id.clone()]).await.unwrap();
                write_scopes(&tx, &id, &deluge_settings).await.unwrap();
            }
            for target in [
                crate::db::MediaTarget::Episode(1),
                crate::db::MediaTarget::Movie(1),
            ] {
                let media = domain(&target).0;
                // Unbound: the owner-tag match narrows 127/128 eligible clients to `tagged` alone.
                tx.execute("UPDATE provider_scopes SET download_client_id=NULL WHERE provider_id=? AND media_type=?",params![indexer.to_string(),media]).await.unwrap();
                assert_eq!(
                    client
                        .selection_plan(
                            &tx,
                            indexer,
                            &target,
                            ClientSelection::Default {},
                            false,
                            1000
                        )
                        .await
                        .unwrap(),
                    vec![ClientRef {
                        client_id: tagged.to_string(),
                        client_revision: 1
                    }]
                );
                // Bound to untagged while `tagged` matches owner tag: tag preference still wins
                // over binding (`download_client_unavailable`, NOT `refresh_limit`).
                tx.execute("UPDATE provider_scopes SET download_client_id=? WHERE provider_id=? AND media_type=?",params![untagged.to_string(),indexer.to_string(),media]).await.unwrap();
                // Reasoning: write capacity now caps domains at 128 clients (Issue #34), so
                // 127- and 128-client configurations evaluate tag preference and binding rather
                // than failing with `refresh_limit`.
                assert_eq!(
                    client
                        .selection_plan(
                            &tx,
                            indexer,
                            &target,
                            ClientSelection::Default {},
                            false,
                            1000
                        )
                        .await
                        .unwrap_err()
                        .code,
                    "download_client_unavailable"
                );
                // Bound to `tagged` succeeds at both 127 and 128 clients.
                tx.execute("UPDATE provider_scopes SET download_client_id=? WHERE provider_id=? AND media_type=?",params![tagged.to_string(),indexer.to_string(),media]).await.unwrap();
                assert_eq!(
                    client
                        .selection_plan(
                            &tx,
                            indexer,
                            &target,
                            ClientSelection::Default {},
                            false,
                            1000
                        )
                        .await
                        .unwrap(),
                    vec![ClientRef {
                        client_id: tagged.to_string(),
                        client_revision: 1
                    }]
                );
                // Backoff on `tagged` still blocks strict selection and allows non-strict fallback.
                tx.execute("INSERT OR REPLACE INTO download_client_status(provider_id,media_type,config_revision,escalation_level,initial_failure_at,last_failure_at,disabled_until,next_health_at)VALUES(?,?,1,1,900,950,2000,NULL)",params![tagged.to_string(),media]).await.unwrap();
                assert_eq!(
                    client
                        .selection_plan(
                            &tx,
                            indexer,
                            &target,
                            ClientSelection::Default {},
                            true,
                            1000
                        )
                        .await
                        .unwrap_err()
                        .code,
                    "download_client_unavailable"
                );
                assert_eq!(
                    client
                        .selection_plan(
                            &tx,
                            indexer,
                            &target,
                            ClientSelection::Default {},
                            false,
                            1000
                        )
                        .await
                        .unwrap(),
                    vec![ClientRef {
                        client_id: tagged.to_string(),
                        client_revision: 1
                    }]
                );
                tx.execute(
                    "DELETE FROM download_client_status WHERE provider_id=? AND media_type=?",
                    params![tagged.to_string(), media],
                )
                .await
                .unwrap();
                // Explicit selection remains independent and succeeds at 127/128 clients.
                let explicit = ClientSelection::Explicit {
                    provider_id: untagged,
                    provider_revision: 1,
                };
                let selected = ClientRef {
                    client_id: untagged.to_string(),
                    client_revision: 1,
                };
                assert_eq!(
                    client
                        .selection_plan(&tx, indexer, &target, explicit, true, 1000)
                        .await
                        .unwrap(),
                    vec![selected.clone()]
                );
                client
                    .revalidate_selection(&tx, indexer, &target, explicit, true, 1000, &selected)
                    .await
                    .unwrap();
            }
        }
        // A 129th download client is rejected by write capacity before it can exceed selection bounds.
        let overflow_id = Uuid::new_v4().to_string();
        tx.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,'qbittorrent',?,1,1,1,1,'http://127.0.0.1:1')",params![overflow_id.clone(),overflow_id.clone()]).await.unwrap();
        let err = write_scopes(&tx, &overflow_id, &settings)
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            Error::Plain(StatusCode::TOO_MANY_REQUESTS, "download_client_capacity", _)
        ));
        tx.rollback().await.unwrap();
        drop(c);
        drop(client);
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[tokio::test]
    async fn cursor_reads_rollback_commit_success_and_new_runtime_are_distinct() {
        async fn choices(client: &RefreshClient, c: &Connection, indexer: Uuid) -> [String; 2] {
            let mut selected = Vec::new();
            for target in [
                crate::db::MediaTarget::Episode(1),
                crate::db::MediaTarget::Movie(1),
            ] {
                let plan = client
                    .selection_plan(
                        c,
                        indexer,
                        &target,
                        ClientSelection::Default {},
                        false,
                        1000,
                    )
                    .await
                    .unwrap();
                client
                    .revalidate_selection(
                        c,
                        indexer,
                        &target,
                        ClientSelection::Default {},
                        false,
                        1000,
                        &plan[0],
                    )
                    .await
                    .unwrap();
                selected.push(plan[0].client_id.clone());
            }
            selected.try_into().unwrap()
        }
        let root = std::env::temp_dir().join(format!("hrrdarr-cursor-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let db = Arc::new(Database::open_local(root.join("db")).await.unwrap());
        let (_, client) = router_with_refresh(db.clone(), None);
        let c = db.connect().await.unwrap();
        c.execute_batch("INSERT INTO series(id,title,path)VALUES(1,'TV','/tv/1'); INSERT INTO seasons(series_id,number)VALUES(1,1); INSERT INTO episodes(id,series_id,season,number,title)VALUES(1,1,1,1,'Episode'); INSERT INTO movie_metadata(id,title)VALUES(1,'Movie'); INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/movies/1');").await.unwrap();
        let indexer = Uuid::new_v4();
        let mut ids = [Uuid::new_v4().to_string(), Uuid::new_v4().to_string()];
        ids.sort();
        let tx = c
            .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
            .await
            .unwrap();
        for (id, implementation) in [
            (indexer.to_string(), "torznab"),
            (ids[0].clone(), "qbittorrent"),
            (ids[1].clone(), "qbittorrent"),
        ] {
            tx.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,?,?,1,1,1,1,'http://127.0.0.1:1')",params![id.clone(),implementation,id.clone()]).await.unwrap();
            let settings: ProviderSettings = if implementation == "torznab" {
                serde_json::from_value(serde_json::json!({"implementation":"torznab","endpoint":"http://127.0.0.1:1","tv":{"categories":[5000],"anime_categories":[]},"movies":{"categories":[2000]}})).unwrap()
            } else {
                serde_json::from_value(serde_json::json!({"implementation":"qbittorrent","endpoint":"http://127.0.0.1:1","tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":{"category":"movies","imported_category":null,"recent_priority":0,"older_priority":0}})).unwrap()
            };
            write_scopes(&tx, &id, &settings).await.unwrap();
        }
        tx.commit().await.unwrap();
        let tx = c.transaction().await.unwrap();
        assert_eq!(
            choices(&client, &tx, indexer).await,
            [ids[0].clone(), ids[0].clone()]
        );
        assert_eq!(
            choices(&client, &tx, indexer).await,
            [ids[0].clone(), ids[0].clone()]
        );
        tx.rollback().await.unwrap();
        let tx = c.transaction().await.unwrap();
        assert_eq!(
            choices(&client, &tx, indexer).await,
            [ids[0].clone(), ids[0].clone()]
        );
        tx.commit().await.unwrap();
        // The serial worker publishes a movie choice only after its transaction commits.
        client.selection_committed(MediaDomain::Movies, &ids[0]);
        client.selection_committed(MediaDomain::Tv, &ids[0]);
        client.selection_succeeded(MediaDomain::Movies, &ids[1]);
        let tx = c.transaction().await.unwrap();
        assert_eq!(
            choices(&client, &tx, indexer).await,
            [ids[0].clone(), ids[1].clone()]
        );
        tx.commit().await.unwrap();
        client.selection_succeeded(MediaDomain::Tv, &ids[0]);
        let tx = c.transaction().await.unwrap();
        assert_eq!(
            choices(&client, &tx, indexer).await,
            [ids[1].clone(), ids[1].clone()]
        );
        let explicit = ClientSelection::Explicit {
            provider_id: Uuid::parse_str(&ids[0]).unwrap(),
            provider_revision: 1,
        };
        client
            .selection_plan(
                &tx,
                indexer,
                &crate::db::MediaTarget::Movie(1),
                explicit,
                false,
                1000,
            )
            .await
            .unwrap();
        assert_eq!(
            choices(&client, &tx, indexer).await,
            [ids[1].clone(), ids[1].clone()]
        );
        let (_, fresh) = router_with_refresh(db.clone(), None);
        assert_eq!(
            choices(&fresh, &tx, indexer).await,
            [ids[0].clone(), ids[0].clone()]
        );
        tx.rollback().await.unwrap();
        drop(c);
        drop(client);
        drop(fresh);
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn selection_is_closed_and_tags_distinguish_omission() {
        assert_eq!(
            serde_json::from_value::<ClientSelection>(serde_json::json!({"kind":"default"}))
                .unwrap(),
            ClientSelection::Default {}
        );
        assert_eq!(
            serde_json::to_value(ClientSelection::Default {}).unwrap(),
            serde_json::json!({"kind":"default"})
        );
        assert!(serde_json::from_value::<ClientSelection>(serde_json::json!({"kind":"explicit","provider_id":Uuid::nil(),"provider_revision":1,"extra":true})).is_err());
        assert!(
            serde_json::from_value::<ClientSelection>(
                serde_json::json!({"kind":"default","provider_revision":1})
            )
            .is_err()
        );
        let scope = serde_json::json!({"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0});
        assert!(
            serde_json::from_value::<DownloadScope>(scope.clone())
                .unwrap()
                .tags
                .is_none()
        );
        let mut empty = scope.clone();
        empty["tags"] = serde_json::json!([]);
        assert_eq!(
            serde_json::from_value::<DownloadScope>(empty).unwrap().tags,
            Some(vec![])
        );
        let mut null = scope;
        null["tags"] = serde_json::Value::Null;
        assert!(serde_json::from_value::<DownloadScope>(null).is_err());
    }
    #[tokio::test]
    async fn pre_upgrade_over_limit_clients_preserve_rows_and_recover_after_delete() {
        let root = std::env::temp_dir().join(format!("hrrdarr-overlimit-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("db");
        let raw = libsql::Builder::new_local(&path).build().await.unwrap();
        let c = raw.connect().unwrap();
        c.execute("PRAGMA foreign_keys=OFF", ()).await.unwrap();
        c.execute(
            "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, name TEXT NOT NULL, checksum TEXT NOT NULL, sql TEXT NOT NULL, applied_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP)",
            (),
        )
        .await
        .unwrap();
        let history = crate::db::test_migration_histories()[0];
        // Apply all migrations prior to 0092_download_client_capacity (stable if more are appended).
        for (i, (name, sql)) in history
            .iter()
            .take_while(|(name, _)| *name != "download_client_capacity")
            .enumerate()
        {
            c.execute_batch(sql).await.unwrap();
            c.execute(
                "INSERT INTO schema_migrations(version,name,checksum,sql) VALUES(?,?,?,?)",
                params![
                    i as i64 + 1,
                    *name,
                    crate::db::sha256_hex(sql.as_bytes()),
                    *sql
                ],
            )
            .await
            .unwrap();
        }
        c.execute("PRAGMA foreign_keys=ON", ()).await.unwrap();
        c.execute_batch("INSERT INTO series(id,title,path)VALUES(1,'TV','/tv/1'); INSERT INTO seasons(series_id,number)VALUES(1,1); INSERT INTO episodes(id,series_id,season,number,title)VALUES(1,1,1,1,'Episode');").await.unwrap();
        let indexer = Uuid::new_v4();
        c.execute(
            "INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,'torznab','idx',1,1,1,1,'http://127.0.0.1:1')",
            [indexer.to_string()],
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,enable_rss,enable_automatic_search,enable_interactive_search)VALUES(?,'torznab','tv','[5000]','[]',0,1,1,1)",
            [indexer.to_string()],
        )
        .await
        .unwrap();
        let mut ids = Vec::new();
        for n in 0..129usize {
            let id = Uuid::new_v4();
            ids.push(id);
            c.execute(
                "INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,'qbittorrent',?,1,1,1,1,'http://127.0.0.1:1')",
                params![id.to_string(), format!("c-{n}")],
            )
            .await
            .unwrap();
            c.execute(
                "INSERT INTO provider_scopes(provider_id,implementation,media_type,category,imported_category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)VALUES(?,'qbittorrent','tv','tv',NULL,0,0,'started','default',0,0,0)",
                [id.to_string()],
            )
            .await
            .unwrap();
        }
        drop(c);
        drop(raw);

        // Upgrade non-destructively to the latest schema including 0092_download_client_capacity.
        let db = Arc::new(Database::open_local(&path).await.unwrap());
        let (_, client) = router_with_refresh(db.clone(), None);
        let c = db.connect().await.unwrap();
        let count: i64 = c
            .query(
                "SELECT count(*) FROM provider_scopes WHERE media_type='tv' AND implementation='qbittorrent'",
                (),
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(count, 129, "upgrade preserves existing over-limit clients");

        let target = crate::db::MediaTarget::Episode(1);
        let tx = c.transaction().await.unwrap();
        // Default selection refuses silent truncation on the pre-upgrade over-limit state.
        assert_eq!(
            client
                .selection_plan(
                    &tx,
                    indexer,
                    &target,
                    ClientSelection::Default {},
                    false,
                    1000
                )
                .await
                .unwrap_err()
                .code,
            "refresh_limit"
        );
        // Explicit selection still works while over-limit.
        let explicit = ClientSelection::Explicit {
            provider_id: ids[0],
            provider_revision: 1,
        };
        assert_eq!(
            client
                .selection_plan(&tx, indexer, &target, explicit, true, 1000)
                .await
                .unwrap(),
            vec![ClientRef {
                client_id: ids[0].to_string(),
                client_revision: 1
            }]
        );
        tx.rollback().await.unwrap();
        // Deleting one excess client reconciles the domain back to 128 and restores default selection.
        c.execute("DELETE FROM providers WHERE id=?", [ids[128].to_string()])
            .await
            .unwrap();
        let tx = c.transaction().await.unwrap();
        let plan = client
            .selection_plan(
                &tx,
                indexer,
                &target,
                ClientSelection::Default {},
                false,
                1000,
            )
            .await
            .unwrap();
        assert_eq!(plan.len(), 128);
        tx.rollback().await.unwrap();
        drop(c);
        drop(client);
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
}
