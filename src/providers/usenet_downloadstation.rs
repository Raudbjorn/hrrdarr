//! Download Station NZB jobs. The DSM session and File Station destination
//! protocol are shared with torrents. NZBs have no info hash. The upload
//! filename and private destination both carry the journal's stable marker.
use super::{
    Credentials, ProviderSettings,
    http::{HttpError, HttpOperation},
    label_client::{
        LabelClientTest, LabelTestFailure, Wire, WireInfo,
        downloadstation::{
            DownloadStationWire, VISIBLE_ATTEMPTS, VISIBLE_INTERVAL, bytes, safe_segment,
        },
    },
    qbittorrent::{
        AddOutcome, ClientStatus, ClientStatusSnapshot, DownloadDiagnostic, DownloadItem,
        DownloadPage, DownloadQuery, DownloadStatus, QbitError, Reconciliation, RootSource,
        SubmissionIdentity, digest_hex, endpoint_locality, target_domain, validate_remote_path,
    },
    sabnzbd::{self, PreparedNzb, UsenetJob},
};
use crate::{api::MediaDomain, db::MediaTarget};
use std::collections::BTreeSet;
type Result<T> = std::result::Result<T, QbitError>;
const MAX_ITEMS: usize = 1000;
const MAX_FILENAME_BYTES: usize = 128;
const MAX_NZB_NODES: u32 = 50_000;
const MARKER: &str = ".hrrdarr-";

fn wire<'o, 'a>(
    op: &'o HttpOperation<'a>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
) -> Result<DownloadStationWire<'o, 'a>> {
    if !matches!(settings, ProviderSettings::UsenetDownloadStation { .. }) {
        return Err(QbitError::InvalidRequest);
    }
    settings.validate().map_err(|_| QbitError::InvalidRequest)?;
    DownloadStationWire::new(op, settings.endpoint(), credentials)
}

fn root(info: &WireInfo, category: &str) -> Result<String> {
    let base = info
        .default_dir
        .strip_prefix('/')
        .ok_or(QbitError::InvalidResponse)?;
    if !base.split('/').all(safe_segment) || !safe_segment(category) {
        return Err(QbitError::InvalidResponse);
    }
    let path = format!("{}/{category}", info.default_dir);
    validate_remote_path(&path)?;
    Ok(path)
}

fn filename(job: &str, token: &str) -> String {
    let suffix = format!("{MARKER}{token}.nzb");
    let title = job.rsplit_once(MARKER).map_or(job, |(title, _)| title);
    let mut prefix = title.to_owned();
    while prefix.len() + suffix.len() > MAX_FILENAME_BYTES {
        prefix.pop();
    }
    format!("{prefix}{suffix}")
}

fn validate_nzb(data: &[u8]) -> Result<()> {
    let xml = std::str::from_utf8(data).map_err(|_| QbitError::InvalidRequest)?;
    let doc = roxmltree::Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            nodes_limit: MAX_NZB_NODES,
            ..Default::default()
        },
    )
    .map_err(|_| QbitError::InvalidRequest)?;
    let nzb = doc.root_element();
    if nzb.tag_name().name() != "nzb"
        || !nzb.children().any(|file| {
            file.is_element()
                && file.tag_name().name() == "file"
                && file.descendants().any(|n| {
                    n.is_element()
                        && n.tag_name().name() == "segment"
                        && n.text().is_some_and(|v| !v.trim().is_empty())
                })
        })
    {
        return Err(QbitError::InvalidRequest);
    }
    Ok(())
}

// Only a matching filename AND an exact destination establish ownership.
// A moved task must prevent a second add and cannot be imported by its new domain.
async fn jobs(
    wire: &mut DownloadStationWire<'_, '_>,
    info: &WireInfo,
    settings: &ProviderSettings,
    domain: MediaDomain,
    expected: Option<&str>,
) -> Result<Vec<UsenetJob>> {
    let configured = sabnzbd::scope(settings, domain)?;
    let directory = root(info, &configured.category)?;
    let mut seen = BTreeSet::new();
    let mut results = Vec::new();
    for row in wire.task_rows(true).await? {
        if !row["type"]
            .as_str()
            .is_some_and(|v| v.eq_ignore_ascii_case("nzb"))
        {
            continue;
        }
        let detail = &row["additional"]["detail"];
        let destination = detail["destination"]
            .as_str()
            .ok_or(QbitError::InvalidResponse)?;
        let destination = destination.strip_prefix('/').unwrap_or(destination);
        let uri = detail["uri"].as_str().ok_or(QbitError::InvalidResponse)?;
        let marker = uri
            .strip_suffix(".nzb")
            .and_then(|v| v.rsplit_once(MARKER))
            .map(|(_, v)| v)
            .filter(|v| sabnzbd::hex_token(v));
        if let Some(token) = expected {
            if marker != Some(token) {
                if destination.rsplit('/').next() == Some(token) {
                    return Err(QbitError::ScopeConflict);
                }
                continue;
            }
        }
        let Some(token) = marker else { continue };
        if !seen.insert(token.to_owned()) {
            return Err(QbitError::ScopeConflict);
        }
        if format!("/{destination}") != format!("{directory}/{token}") {
            if expected.is_some() {
                return Err(QbitError::ScopeConflict);
            }
            continue;
        }
        let id = row["id"]
            .as_str()
            .filter(|s| safe_segment(s))
            .ok_or(QbitError::InvalidResponse)?;
        let title = row["title"]
            .as_str()
            .filter(|s| safe_segment(s))
            .ok_or(QbitError::InvalidResponse)?;
        let size = bytes(row.get("size"))?;
        let transfer = &row["additional"]["transfer"];
        let done = bytes(transfer.get("size_downloaded"))?.min(size);
        let status = match row["status"].as_str().ok_or(QbitError::InvalidResponse)? {
            "finished" => DownloadStatus::Completed,
            "error" => DownloadStatus::Failed,
            "paused" => DownloadStatus::Paused,
            "waiting" | "preparing" => DownloadStatus::Queued,
            "downloading" | "finishing" | "extracting" | "verifying" => DownloadStatus::Downloading,
            _ => DownloadStatus::Unknown,
        };
        let completed = status == DownloadStatus::Completed;
        let storage = if completed {
            let path = format!("/{destination}/{title}");
            validate_remote_path(&path)?;
            Some(path)
        } else {
            None
        };
        let hash = digest_hex(
            &ring::digest::SHA1_FOR_LEGACY_USE_ONLY,
            format!("dsm-nzb:{id}:{token}").as_bytes(),
        );
        let item = DownloadItem {
            hash,
            domain,
            name: wire.redact(
                title
                    .rsplit_once(MARKER)
                    .filter(|(_, suffix)| *suffix == token)
                    .map_or(title, |(title, _)| title)
                    .to_owned(),
            ),
            category: configured.category.clone(),
            diagnostic: (status == DownloadStatus::Failed).then_some(DownloadDiagnostic::Error),
            status,
            progress: if completed {
                1.0
            } else {
                done as f64 / size.max(1) as f64
            },
            size_bytes: size,
            remaining_bytes: Some(if completed { 0 } else { size - done }),
            download_bytes_per_second: bytes(transfer.get("speed_download"))?,
            upload_bytes_per_second: 0,
            eta_seconds: None,
            ratio: 0.0,
            seeding_seconds: None,
            completed,
        };
        results.push(UsenetJob { item, storage });
        if results.len() > MAX_ITEMS {
            return Err(HttpError::ResponseTooLarge.into());
        }
    }
    Ok(results)
}

pub async fn test_connection(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
) -> std::result::Result<LabelClientTest, LabelTestFailure> {
    let mut wire = wire(op, settings, credentials)?;
    let result: Result<_> = async {
        let info = wire.open_session().await?;
        let ProviderSettings::UsenetDownloadStation { tv, movies, .. } = settings else {
            return Err(QbitError::InvalidRequest);
        };
        let mut domains = Vec::new();
        for (domain, scope) in [(MediaDomain::Tv, tv), (MediaDomain::Movies, movies)] {
            if scope.is_some() {
                jobs(&mut wire, &info, settings, domain, None).await?;
                domains.push(domain);
            }
        }
        Ok(LabelClientTest {
            client_version: wire.redact(info.version),
            domains,
            warnings: vec![],
        })
    }
    .await;
    wire.finish().await;
    result.map_err(Into::into)
}

pub(crate) async fn client_status_snapshot(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    domain: MediaDomain,
) -> Result<ClientStatusSnapshot> {
    let category = &sabnzbd::scope(settings, domain)?.category;
    let mut wire = wire(op, settings, credentials)?;
    let info = wire.open_session().await;
    wire.finish().await;
    Ok(ClientStatusSnapshot::Status(ClientStatus {
        domain,
        remote_root: root(&info?, category)?,
        root_source: RootSource::Category,
        locality: endpoint_locality(settings.endpoint())?,
        removes_completed_downloads: false,
    }))
}

async fn observe(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    domain: MediaDomain,
    token: Option<&str>,
) -> Result<Vec<UsenetJob>> {
    sabnzbd::scope(settings, domain)?;
    let mut wire = wire(op, settings, credentials)?;
    let result = async {
        let info = wire.open_session().await?;
        jobs(&mut wire, &info, settings, domain, token).await
    }
    .await;
    wire.finish().await;
    result
}

pub async fn refresh_pages(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    domain: MediaDomain,
) -> Result<Vec<DownloadItem>> {
    let mut items: Vec<_> = observe(op, settings, credentials, domain, None)
        .await?
        .into_iter()
        .map(|job| job.item)
        .collect();
    items.sort_by(|a, b| a.hash.cmp(&b.hash));
    Ok(items)
}

pub async fn query(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    request: &DownloadQuery,
) -> Result<DownloadPage> {
    if !(1..=500).contains(&request.limit) || request.offset > i32::MAX as u32 {
        return Err(QbitError::InvalidRequest);
    }
    if request.imported {
        return Err(QbitError::ScopeConflict);
    }
    let all = refresh_pages(op, settings, credentials, request.domain).await?;
    let end = request.offset + request.limit;
    Ok(DownloadPage {
        domain: request.domain,
        offset: request.offset,
        limit: request.limit,
        next_offset: ((end as usize) < all.len()).then_some(end),
        items: all
            .into_iter()
            .skip(request.offset as usize)
            .take(request.limit as usize)
            .collect(),
    })
}

pub async fn job(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    target: &MediaTarget,
    remote: &str,
) -> Result<UsenetJob> {
    if !sabnzbd::hex_token(remote) {
        return Err(QbitError::InvalidRequest);
    }
    observe(op, settings, credentials, target_domain(target)?, None)
        .await?
        .into_iter()
        .find(|job| job.item.hash == remote)
        .ok_or(QbitError::NotFound)
}

pub async fn reconcile(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    identity: &SubmissionIdentity,
) -> Result<Reconciliation> {
    let (domain, token) = sabnzbd::validate_identity(identity, settings)?;
    Ok(
        match observe(op, settings, credentials, domain, Some(&token))
            .await?
            .pop()
        {
            Some(job) => Reconciliation::Observed {
                hash: job.item.hash,
            },
            None => Reconciliation::NotObserved,
        },
    )
}

pub(super) async fn submit_inner(
    op: &HttpOperation<'_>,
    settings: &ProviderSettings,
    credentials: Option<&Credentials>,
    prepared: PreparedNzb,
    add_started: &mut bool,
) -> Result<AddOutcome> {
    let (domain, token) = sabnzbd::validate_identity(prepared.identity(), settings)?;
    let configured = sabnzbd::scope(settings, domain)?;
    let mut wire = wire(op, settings, credentials)?;
    let result = async {
        let info = wire.open_session().await?;
        if let Some(job) = jobs(&mut wire, &info, settings, domain, Some(&token))
            .await?
            .pop()
        {
            return Ok(AddOutcome::AlreadyPresent {
                hash: job.item.hash,
            });
        }
        // The bounded transport accepts query-free endpoints. Keep Newznab's
        // locator parameters on the indexer GET only, never on the DSM upload.
        let mut locator = url::Url::parse(&prepared.url).map_err(|_| QbitError::InvalidRequest)?;
        let query = locator
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect::<Vec<_>>();
        locator.set_query(None);
        let bytes = op.get(locator.as_str(), &query).await?;
        validate_nzb(&bytes)?;
        wire.prepare_destination(&configured.category, &token)
            .await?;
        let destination = format!(
            "{}/{token}",
            root(&info, &configured.category)?.trim_start_matches('/')
        );
        op.ensure_active()?;
        *add_started = true;
        wire.upload(destination, filename(&prepared.job_name, &token), bytes)
            .await
            .map_err(|_| QbitError::MutationUnknown)?;
        // DSM can acknowledge the upload before publishing the task. Retry only the listing.
        for attempt in 0..VISIBLE_ATTEMPTS {
            if attempt > 0 {
                if tokio::time::Instant::now() + VISIBLE_INTERVAL >= op.deadline() {
                    break;
                }
                tokio::time::sleep(VISIBLE_INTERVAL).await;
            }
            if let Some(job) = jobs(&mut wire, &info, settings, domain, Some(&token))
                .await
                .map_err(|_| QbitError::MutationUnknown)?
                .pop()
            {
                return Ok(AddOutcome::Observed {
                    hash: job.item.hash,
                });
            }
        }
        Err(QbitError::MutationUnknown)
    }
    .await;
    wire.finish().await;
    result
}
