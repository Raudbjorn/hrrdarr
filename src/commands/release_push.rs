//! External releases are background evidence. An expected target constrains a
//! decision, never grants a manual-search availability or monitoring exception.
use super::*;
use crate::providers::Protocol;

/// Longer than any real season, and short enough to keep the receipt small.
pub(crate) const MAX_PUSH_EPISODES: usize = 500;
const MAX_PUSH_RECEIPTS: i64 = 4096;

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReleasePushInput {
    pub(crate) request_id: Uuid,
    pub(crate) source: RssTargetInput,
    pub(crate) target: ReleaseTarget,
    pub(crate) release: PushRelease,
}

#[derive(Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub(crate) struct PushRelease {
    pub(crate) guid: String,
    pub(crate) title: String,
    pub(crate) published_at: String,
    /// Leave it out when the size is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub(crate) size_bytes: Option<u64>,
    pub(crate) category: u32,
    pub(crate) download_url: String,
    #[ts(optional)]
    pub(crate) seeders: Option<u32>,
    #[serde(default)]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub(crate) languages: Vec<String>,
}

pub(crate) fn router(db: Arc<Database>, client: RefreshClient) -> Router {
    Router::new()
        .route("/api/v1/release-push", post(push))
        .route("/api/v1/release-push/{id}", get(receipt))
        .layer(DefaultBodyLimit::max(8192))
        .layer(axum::middleware::from_fn(deadline))
        .with_state((db, client))
}

fn text_ok(value: &str, limit: usize) -> bool {
    !value.is_empty()
        && value.trim() == value
        && value.len() <= limit
        && !value.chars().any(char::is_control)
}

pub(crate) struct WirePush {
    pub(crate) digest: String,
    pub(crate) protocol: Protocol,
    pub(crate) source_namespace: Option<String>,
}

const MAX_MAGNET_TRACKERS: usize = 32;

// Preserve safe cross-origin tracker URLs while stripping web seeds, userinfo,
// fragments, and SSRF-denied/non-public hosts (including DNS-rebinding targets)
// outside the explicit host policy.
async fn wire_magnet(
    url: &url::Url,
    endpoint: Option<&url::Url>,
    host_policy: &crate::providers::http::PushHostPolicy,
) -> Result<String> {
    let mut magnet = url::Url::parse("magnet:").map_err(|_| bad())?;
    let mut trackers = 0usize;
    for (key, value) in url.query_pairs() {
        if key == "xt" {
            magnet.query_pairs_mut().append_pair(&key, &value);
        } else if key == "tr"
            && trackers < MAX_MAGNET_TRACKERS
            && let Ok(tracker) = url::Url::parse(&value)
            && host_policy.verify_magnet_tracker(&tracker, endpoint).await
        {
            magnet.query_pairs_mut().append_pair(&key, &value);
            trackers += 1;
        }
    }
    let rendered: String = magnet.into();
    if rendered.len() > 4096 {
        return Err(bad());
    }
    Ok(rendered)
}

#[tokio::test]
async fn wire_magnets_preserve_safe_cross_origin_trackers_and_strip_ssrf_and_web_seeds() {
    use std::net::{IpAddr, Ipv4Addr};
    let endpoint = url::Url::parse("https://a.example/api").unwrap();
    let policy = crate::providers::http::PushHostPolicy::default().with_test_dns(&[
        (
            "tracker.other.example",
            &[IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
        ),
        (
            "tracker.opentrackr.org",
            &[IpAddr::V4(Ipv4Addr::new(93, 184, 216, 35))],
        ),
        (
            "rebind-private.example",
            &[IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))],
        ),
        (
            "rebind-meta.example",
            &[IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))],
        ),
    ]);
    let input = url::Url::parse(
        "magnet:?dn=A+B&xt=urn:btih:00&tr=https://a.example/announce&tr=https://tracker.other.example/announce&tr=udp://tracker.opentrackr.org:1337/announce&tr=https://rebind-private.example/announce&tr=https://rebind-meta.example/announce&tr=http://127.0.0.1/announce&tr=http://169.254.169.254/announce&tr=http://10.0.0.1/announce&tr=https://user@a.example/announce&ws=https://a.example",
    )
    .unwrap();
    // Reasoning: #891 preserves SSRF-safe cross-origin http/https/udp &tr= trackers on pushed
    // magnets while stripping web seeds, userinfo, loopback, private, link-local, and DNS-rebinding tracker URLs.
    assert_eq!(
        wire_magnet(&input, Some(&endpoint), &policy).await.unwrap(),
        "magnet:?xt=urn%3Abtih%3A00&tr=https%3A%2F%2Fa.example%2Fannounce&tr=https%3A%2F%2Ftracker.other.example%2Fannounce&tr=udp%3A%2F%2Ftracker.opentrackr.org%3A1337%2Fannounce"
    );
}

impl PushRelease {
    async fn into_release(
        mut self,
        from_wire: bool,
        media: MediaDomain,
        protocol: Protocol,
        endpoint: Option<&str>,
        host_policy: &crate::providers::http::PushHostPolicy,
    ) -> Result<indexer::Release> {
        if !text_ok(&self.guid, 2048)
            || !text_ok(&self.title, 1024)
            || self.title.contains("://")
            || self.title.contains('?')
            || self.title.contains('=')
            || self
                .size_bytes
                .is_some_and(|size| !(1..=MAX_REVISION as u64).contains(&size))
            || self.languages.len() > 16
            || self.languages.iter().any(|s| {
                !text_ok(s, 40)
                    // Regional catalog names can contain parentheses.
                    || (crate::languages::language_id(media, s).is_none()
                        && !s.chars().all(|ch| ch.is_alphabetic() || matches!(ch, ' ' | '-')))
            })
            || !text_ok(&self.download_url, 4096)
        {
            return Err(bad());
        }
        let date = chrono::DateTime::parse_from_rfc3339(&self.published_at).map_err(|_| bad())?;
        if !(0..=now()?).contains(&date.timestamp()) {
            return Err(bad());
        }
        let url = url::Url::parse(&self.download_url).map_err(|_| bad())?;
        let endpoint_url = endpoint
            .map(url::Url::parse)
            .transpose()
            .map_err(|_| bad())?;
        let torrent = protocol == Protocol::Torrent;
        let magnet_url = if torrent && url.scheme() == "magnet" {
            if from_wire {
                self.download_url = wire_magnet(&url, endpoint_url.as_ref(), host_policy).await?;
            } else if url.query_pairs().any(|(k, _)| k != "xt") {
                return Err(bad());
            }
            qbittorrent::magnet_hashes(&self.download_url).map_err(|_| bad())?;
            Some(self.download_url.clone())
        } else {
            if !torrent && self.seeders.is_some() {
                return Err(bad());
            }
            if from_wire {
                if !host_policy
                    .verify_download(&url, endpoint_url.as_ref())
                    .await
                {
                    return Err(bad());
                }
            } else {
                let origin = endpoint_url.ok_or_else(bad)?.origin();
                if !matches!(url.scheme(), "http" | "https")
                    || url.origin() != origin
                    || !url.username().is_empty()
                    || url.password().is_some()
                    || url.fragment().is_some()
                {
                    return Err(bad());
                }
            }
            None
        };
        let identifiers = match media {
            MediaDomain::Tv => indexer::ReleaseIdentifiers::Tv {
                tvdb_id: None,
                tvmaze_id: None,
                tvrage_id: None,
                tmdb_id: None,
                imdb_id: None,
            },
            MediaDomain::Movies => indexer::ReleaseIdentifiers::Movie {
                tmdb_id: None,
                imdb_id: None,
            },
        };
        Ok(indexer::Release {
            metadata: indexer::ReleaseMetadata {
                title: Some(self.title),
                size_bytes: self.size_bytes,
                published_at: date
                    .with_timezone(&chrono::Utc)
                    .to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                categories: vec![self.category],
                seeders: self.seeders,
                leechers: None,
                peers: None,
                languages: self.languages,
            },
            guid: Some(self.guid),
            download_url: self.download_url,
            attributes: Default::default(),
            facts: indexer::ReleaseFacts {
                identifiers,
                scene: None,
                nuked: None,
                subtitles: vec![],
                has_subtitles: None,
                comments_url: None,
                info_url: None,
                torrent: torrent.then_some(indexer::TorrentFacts {
                    info_hash: None,
                    magnet_url,
                    download_volume_factor: None,
                    upload_volume_factor: None,
                    minimum_ratio: None,
                    minimum_seed_seconds: None,
                    internal: None,
                }),
            },
        })
    }
}

async fn receipt(
    State((db, _)): State<(Arc<Database>, RefreshClient)>,
    Path(id): Path<Uuid>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
) -> Result<Json<RssCandidate>> {
    q.map_err(|_| bad())?;
    let c = db.connect().await?;
    let row = c
        .query(
            "SELECT candidate_id FROM release_push_receipts WHERE request_id=?",
            [id.to_string()],
        )
        .await?
        .next()
        .await?
        .ok_or(Error(StatusCode::NOT_FOUND, "release_push_not_found"))?;
    let candidate = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?;
    bounded(public_candidate(&c, candidate).await?)
}

async fn push(
    State((db, client)): State<(Arc<Database>, RefreshClient)>,
    q: std::result::Result<Query<Empty>, QueryRejection>,
    input: std::result::Result<Json<ReleasePushInput>, JsonRejection>,
) -> Result<(StatusCode, Json<RssCandidate>)> {
    q.map_err(|_| bad())?;
    submit(db, client, input.map_err(|_| bad())?.0, None).await
}

pub(crate) async fn submit(
    db: Arc<Database>,
    client: RefreshClient,
    input: ReleasePushInput,
    wire: Option<WirePush>,
) -> Result<(StatusCode, Json<RssCandidate>)> {
    let ReleasePushInput {
        request_id,
        source,
        mut target,
        mut release,
    } = input;
    let source = source.normalize()?;
    let valid = match &target {
        ReleaseTarget::Tv {
            series_id,
            episode_ids,
        } => {
            source.media_type == MediaDomain::Tv
                && *series_id > 0
                && (1..=MAX_PUSH_EPISODES).contains(&episode_ids.len())
                && episode_ids.iter().all(|id| *id > 0)
                && episode_ids
                    .iter()
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
                    == episode_ids.len()
        }
        ReleaseTarget::Movies { movie_id } => {
            source.media_type == MediaDomain::Movies && *movie_id > 0
        }
    };
    if !valid || request_id.is_nil() {
        return Err(bad());
    }
    let from_wire = wire.is_some();
    let (hash, wire_protocol, wire_namespace) = if let Some(wire) = wire {
        (wire.digest, Some(wire.protocol), wire.source_namespace)
    } else {
        let mut bytes = serde_json::to_vec(&(source, &target, &release)).map_err(|_| bad())?;
        let hash = digest(&bytes);
        bytes.fill(0);
        (hash, None, None)
    };
    // Decisions list the episodes in this order. The digest above keeps the caller's.
    if let ReleaseTarget::Tv { episode_ids, .. } = &mut target {
        episode_ids.sort_unstable();
    }
    let c = connection(&db).await?;
    if let Some(receipt) = replay(&c, request_id, &hash).await? {
        return Ok((StatusCode::OK, bounded(receipt)?));
    }

    // Prepare potentially expensive matching evidence before taking the writer.
    // The writer rechecks the source revision, ownership and current policy.
    let (endpoint, protocol, languages): (Option<String>, Protocol, Vec<u32>) = if from_wire
        && source.indexer_id.is_nil()
    {
        if source.indexer_revision != 1 {
            return Err(bad());
        }
        (None, wire_protocol.ok_or_else(bad)?, Vec::new())
    } else {
        let config = c
                .query(
                    "SELECT p.endpoint,s.multi_languages FROM providers p JOIN provider_scopes s ON s.provider_id=p.id
                 WHERE p.id=? AND p.revision=? AND s.media_type=? AND (
                     (? AND (s.categories IS NULL OR s.categories='[]')) OR
                     EXISTS(SELECT 1 FROM json_each(s.categories) WHERE value=?) OR
                     EXISTS(SELECT 1 FROM json_each(s.anime_categories) WHERE value=?))",
                    params![
                        source.indexer_id.to_string(),
                        source.indexer_revision,
                        domain(source.media_type),
                        i64::from(from_wire),
                        i64::from(release.category),
                        i64::from(release.category)
                    ],
                )
                .await?
                .next()
                .await?
                .ok_or(Error(StatusCode::CONFLICT, "release_category_mismatch"))?;
        let protocol = indexer_protocol(&c, source.indexer_id)
            .await?
            .ok_or_else(bad)?;
        let endpoint = config.get::<String>(0)?;
        let languages: Vec<u32> =
            serde_json::from_str(&config.get::<String>(1)?).map_err(|_| bad())?;
        // A live libsql row pins the read snapshot. Drop before acquiring the writer.
        drop(config);
        (Some(endpoint), protocol, languages)
    };
    let fingerprint = match (wire_namespace.as_deref(), source.indexer_id.is_nil()) {
        (Some(namespace), true) => {
            digest(format!("v3-unconfigured:{namespace}:{}", release.guid).as_bytes())
        }
        _ => digest(release.guid.as_bytes()),
    };
    release.title = crate::text::show_direction_controls(&release.title).into_owned();
    let title = release.title.clone();
    let mut release = release
        .into_release(
            from_wire,
            source.media_type,
            protocol,
            endpoint.as_deref(),
            client.push_host_policy(),
        )
        .await?;
    if !languages.is_empty() {
        indexer::apply_multi_languages(
            &mut release.metadata,
            &languages,
            &crate::languages::language_choices(source.media_type),
            matches!(source.media_type, crate::api::MediaDomain::Tv),
        );
    }
    let mut operation = crate::search::operation_evidence(&db)
        .map_err(|e| Error(StatusCode::SERVICE_UNAVAILABLE, e.0))?;
    crate::search::evaluate_with_evidence(
        &c,
        source.media_type,
        source.indexer_id,
        &release,
        SearchContext::Rss,
        now()?,
        &mut operation,
    )
    .await
    .map_err(|e| Error(StatusCode::INTERNAL_SERVER_ERROR, e.0))?;

    let tx = db.begin_write(&c).await?;
    let outcome = async {
        // A V3 name may have changed owners since the initial digest lookup.
        if from_wire && let Some(receipt) = replay_wire(&tx, &hash).await? {
            return Ok((StatusCode::OK, bounded(receipt)?));
        }
        if let Some(receipt) = replay(&tx, request_id, &hash).await? {
            return Ok((StatusCode::OK, bounded(receipt)?));
        }
        if push_protocol_mismatch(&tx, source, protocol).await? {
            return Err(protocol_rejection());
        }
        if !valid_push_target(&tx, source, Some(protocol)).await? {
            return Err(Error(StatusCode::CONFLICT, "provider_changed"));
        }
        let identity = super::super::search::push_identity(&tx, &target).await?;
        let id = Uuid::new_v4();
        super::super::search::expire_payloads(&tx).await?;
        #[derive(Serialize)]
        struct StoredPushSource {
            #[serde(flatten)]
            target: RssTarget,
            protocol: &'static str,
        }
        let source_json = serde_json::to_string(&StoredPushSource {
            target: source,
            protocol: match protocol {
                Protocol::Torrent => "torrent",
                Protocol::Usenet => "usenet",
            },
        })
        .map_err(|_| bad())?;
        // Rejections have no payload or dispatch slot but still retain their replay identity.
        let admitted = tx.execute(
            "INSERT INTO release_push_receipts(request_id,request_digest,candidate_id,captured_target_json,source_json,fingerprint)
             SELECT ?,?,?,?,?,? WHERE (SELECT count(*) FROM release_push_receipts) < ?",
            params![request_id.to_string(),hash,id.to_string(),identity,source_json,fingerprint.clone(),MAX_PUSH_RECEIPTS]
        ).await?;
        if admitted == 0 {
            return Err(Error(StatusCode::TOO_MANY_REQUESTS, "release_push_receipt_capacity"));
        }
        insert_captured(
            &tx, &client, CaptureSource::Push(source, &target),
            CapturedRelease {id, fingerprint, title, release},
            now()?, &mut operation
        ).await?;
        Ok((StatusCode::ACCEPTED, bounded(public_candidate(&tx,id).await?)?))
    }.await;
    finish(tx, outcome).await
}

async fn push_protocol_mismatch(c: &Connection, t: RssTarget, protocol: Protocol) -> Result<bool> {
    if !t.indexer_id.is_nil() {
        return protocol_mismatch(c, t).await;
    }
    let Some(client) = t.client_id else {
        return Ok(false);
    };
    let expected = match protocol {
        Protocol::Torrent => "torrent",
        Protocol::Usenet => "usenet",
    };
    let row = c
        .query(
            "SELECT k.protocol FROM providers b JOIN provider_implementations k ON k.implementation=b.implementation WHERE b.id=? AND k.kind='download_client'",
            [client.to_string()],
        )
        .await?
        .next()
        .await?;
    Ok(match row {
        Some(row) => row.get::<String>(0)? != expected,
        None => false,
    })
}

pub(crate) async fn replay_wire(c: &Connection, hash: &str) -> Result<Option<RssCandidate>> {
    let mut rows = c
        .query(
            "SELECT candidate_id FROM release_push_receipts WHERE request_digest=? LIMIT 2",
            [hash],
        )
        .await?;
    let Some(row) = rows.next().await? else {
        return Ok(None);
    };
    let id = Uuid::parse_str(&row.get::<String>(0)?).map_err(|_| bad())?;
    if rows.next().await?.is_some() {
        return Err(Error(StatusCode::CONFLICT, "release_push_conflict"));
    }
    Ok(Some(public_candidate(c, id).await?))
}

pub(crate) async fn replay(
    c: &Connection,
    request_id: Uuid,
    hash: &str,
) -> Result<Option<RssCandidate>> {
    let Some(row) = c
        .query(
            "SELECT request_digest,candidate_id FROM release_push_receipts WHERE request_id=?",
            [request_id.to_string()],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(None);
    };
    if row.get::<String>(0)? != hash {
        return Err(Error(StatusCode::CONFLICT, "release_push_conflict"));
    }
    let id = Uuid::parse_str(&row.get::<String>(1)?).map_err(|_| bad())?;
    Ok(Some(public_candidate(c, id).await?))
}
