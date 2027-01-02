//! Provider API DTOs and settings validation.
use super::error::{
    bad_category, bad_endpoint, bad_label, bad_tags, invalid, no_scope, same_category,
};
use super::{
    Credentials, MAX_MINIMUM_SEEDERS, Protocol, ProviderSettings, Result, SeedCriteria,
    TorrentPlacement, TorrentQueuePriority, TrackerKind, UsenetPriority, bad, blackhole, freebox,
    indexer, indexer_options, label_client, nzbget, nzbvortex, qbittorrent, rqbit, sabnzbd,
    transmission, valid_remote_directory, valid_selection, valid_size_element_name,
    valid_torrent_category, valid_torrent_label,
};
use crate::api::{Change, MediaDomain, change};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use uuid::Uuid;

impl ProviderSettings {
    pub(crate) fn validate(&self) -> Result<()> {
        if self.is_blackhole() {
            blackhole::validate(self).map_err(|_| {
                invalid(
                    "Folders: enter two separate absolute paths for the handoff and watch folders; neither may contain the other",
                )
            })?;
        } else {
            validate_endpoint(self.endpoint())?;
        }
        let categories = |c: &[u32]| {
            c.len() <= 64
                && c.iter().all(|n| (1..=i32::MAX as u32).contains(n))
                && c.iter().collect::<BTreeSet<_>>().len() == c.len()
        };
        use indexer_options::valid_movie_flags as valid_flags;
        match self {
            Self::Torznab { tv, movies, .. } | Self::Newznab { tv, movies, .. } => {
                let torrent = matches!(self, Self::Torznab { .. });
                let bad_minimum = |n: u32| !torrent || n > MAX_MINIMUM_SEEDERS;
                if tv.as_ref().is_some_and(|s| {
                    !valid_selection(&s.multi_languages, true, true)
                        || !valid_selection(&s.fail_downloads, true, false)
                        || (!torrent
                            && (s.reject_blocklisted_hashes || s.reject_blocked_extensions))
                }) || movies.as_ref().is_some_and(|s| {
                    !valid_selection(&s.multi_languages, false, true)
                        || !valid_selection(&s.fail_downloads, false, false)
                        || (!torrent && s.reject_blocklisted_hashes)
                }) {
                    return Err(bad());
                }
                if tv
                    .as_ref()
                    .and_then(|s| s.minimum_seeders)
                    .is_some_and(bad_minimum)
                    || movies.as_ref().is_some_and(|s| {
                        s.minimum_seeders.is_some_and(bad_minimum)
                            || !valid_flags(&s.required_flags)
                            || (!torrent && !s.required_flags.is_empty())
                    })
                {
                    return Err(bad());
                }
                if tv.is_none() && movies.is_none() {
                    return Err(no_scope());
                }
                if tv.as_ref().is_some_and(|s| {
                    !categories(&s.categories)
                        || !categories(&s.anime_categories)
                        || (s.categories.is_empty() && s.anime_categories.is_empty())
                }) || movies
                    .as_ref()
                    .is_some_and(|s| s.categories.is_empty() || !categories(&s.categories))
                {
                    return Err(bad());
                }
            }
            Self::Torrentrss { tv, movies, .. } => {
                if tv.is_none() && movies.is_none() {
                    return Err(no_scope());
                }
                if tv.as_ref().is_some_and(|s| {
                    !s.required_flags.is_empty()
                        || !valid_selection(&s.multi_languages, true, true)
                        || !valid_selection(&s.fail_downloads, true, false)
                        || s.size_element_name
                            .as_deref()
                            .is_some_and(|name| !valid_size_element_name(name))
                }) || movies.as_ref().is_some_and(|s| {
                    !valid_flags(&s.required_flags)
                        || !valid_selection(&s.multi_languages, false, true)
                        || !valid_selection(&s.fail_downloads, false, false)
                        || s.reject_blocked_extensions
                        || s.size_element_name
                            .as_deref()
                            .is_some_and(|name| !valid_size_element_name(name))
                }) || tv
                    .iter()
                    .chain(movies.iter())
                    .any(|s| s.minimum_seeders.is_some_and(|n| n > MAX_MINIMUM_SEEDERS))
                {
                    return Err(bad());
                }
            }
            Self::Nyaa { .. }
            | Self::Fanzub { .. }
            | Self::Iptorrents { .. }
            | Self::Torrentleech { .. }
            | Self::Broadcasthenet { .. }
            | Self::Filelist { .. }
            | Self::Hdbits { .. }
            | Self::Passthepopcorn { .. }
            | Self::Torrentpotato { .. } => {
                let (kind, tv, movies) = self.tracker_parts().ok_or_else(bad)?;
                let torrent = self.protocol() == Protocol::Torrent;
                let (serves_tv, serves_movies) = kind.domains();
                if (tv.is_none() && movies.is_none())
                    || (tv.is_some() && !serves_tv)
                    || (movies.is_some() && !serves_movies)
                {
                    return Err(bad());
                }
                if tv.as_ref().is_some_and(|s| {
                    !s.required_flags.is_empty()
                        || !valid_selection(&s.multi_languages, true, true)
                        || !valid_selection(&s.fail_downloads, true, false)
                        || (!torrent
                            && (s.reject_blocklisted_hashes || s.reject_blocked_extensions))
                        || (s.anime_standard_format_search
                            && !matches!(kind, TrackerKind::Nyaa | TrackerKind::Fanzub))
                        || (!s.anime_categories.is_empty() && kind != TrackerKind::Filelist)
                }) || movies.as_ref().is_some_and(|s| {
                    !valid_flags(&s.required_flags)
                        || !valid_selection(&s.multi_languages, false, true)
                        || !valid_selection(&s.fail_downloads, false, false)
                        || s.reject_blocked_extensions
                        || (!torrent && s.reject_blocklisted_hashes)
                        || s.anime_standard_format_search
                        || !s.anime_categories.is_empty()
                }) {
                    return Err(bad());
                }
                for s in tv.iter().chain(movies.iter()) {
                    let ids = |v: &[u32]| categories(v) && v.iter().all(|&n| n <= 1_000_000);
                    if s.minimum_seeders.is_some_and(|n| n > MAX_MINIMUM_SEEDERS)
                        || !ids(&s.categories)
                        || !ids(&s.anime_categories)
                        || (kind != TrackerKind::Hdbits
                            && (!s.codecs.is_empty() || !s.mediums.is_empty()))
                        || !categories(&s.codecs)
                        || s.codecs.iter().any(|&n| n > 5)
                        || !categories(&s.mediums)
                        || s.mediums.iter().any(|n| !matches!(n, 1 | 3..=6))
                        || (!s.categories.is_empty() && !kind.categorised())
                        || (!kind.searchable()
                            && (s.enable_automatic_search == Some(true)
                                || s.enable_interactive_search == Some(true)))
                    {
                        return Err(bad());
                    }
                }
            }
            Self::Qbittorrent { tv, movies, .. } => {
                if tv.is_none() && movies.is_none() {
                    return Err(no_scope());
                }
                if movies
                    .as_ref()
                    .is_some_and(|scope| scope.add_tags || scope.use_inactive_seeding_time)
                {
                    return Err(bad());
                }
                let overlaps = |a: &str, b: &str| {
                    a == b
                        || a.strip_prefix(b).is_some_and(|s| s.starts_with('/'))
                        || b.strip_prefix(a).is_some_and(|s| s.starts_with('/'))
                };
                let category = |c: &str| {
                    !c.trim().is_empty()
                        && c.len() <= 64
                        && !c.chars().any(char::is_control)
                        && !c.contains('\\')
                        && !c.contains("//")
                        && !c.starts_with('/')
                        && !c.ends_with('/')
                };
                for s in tv.iter().chain(movies.iter()) {
                    if let Some(ids) = &s.tags {
                        crate::tags::validate(&crate::tags::Assignment {
                            mode: crate::tags::Mode::Replace,
                            ids: ids.clone(),
                        })
                        .map_err(|_| bad_tags())?;
                    }
                    if !category(&s.category)
                        || s.imported_category
                            .as_ref()
                            .is_some_and(|c| !category(c) || overlaps(c, &s.category))
                        || !(0..=1).contains(&s.recent_priority)
                        || !(0..=1).contains(&s.older_priority)
                    {
                        return Err(bad());
                    }
                }
                if let (Some(tv), Some(movies)) = (tv, movies) {
                    let tvcats = std::iter::once(&tv.category).chain(tv.imported_category.iter());
                    let mcats: Vec<_> = std::iter::once(&movies.category)
                        .chain(movies.imported_category.iter())
                        .collect();
                    if tvcats
                        .into_iter()
                        .any(|c| mcats.iter().any(|m| overlaps(c, m)))
                    {
                        return Err(bad());
                    }
                }
            }
            Self::Sabnzbd { tv, movies, .. }
            | Self::TorrentBlackhole { tv, movies, .. }
            | Self::UsenetBlackhole { tv, movies, .. }
            | Self::Pneumatic { tv, movies, .. }
            | Self::UsenetDownloadStation { tv, movies, .. }
            | Self::NzbVortex { tv, movies, .. } => {
                if tv.is_none() && movies.is_none() {
                    return Err(no_scope());
                }
                if !matches!(self, Self::Sabnzbd { .. })
                    && tv.iter().chain(movies).any(|s| s.upload_nzb)
                {
                    return Err(invalid("NZB upload: this client does not offer it"));
                }
                if let Self::NzbVortex { endpoint, .. } = self {
                    nzbvortex::validate_config(endpoint, tv, movies)?;
                }
                // A comma separates SABnzbd category filters and `*` selects the Default
                // category; neither can identify one isolated domain.
                let category = |c: &str| {
                    !c.is_empty()
                        && c.trim() == c
                        && c.len() <= 64
                        && c != "*"
                        && !c.chars().any(|ch| {
                            ch.is_control() || matches!(ch, ',' | '*' | '/' | '\\' | '{' | '}')
                        })
                };
                for s in tv.iter().chain(movies.iter()) {
                    if let Some(ids) = &s.tags {
                        crate::tags::validate(&crate::tags::Assignment {
                            mode: crate::tags::Mode::Replace,
                            ids: ids.clone(),
                        })
                        .map_err(|_| bad_tags())?;
                    }
                    if let Some(path) = &s.directory
                        && (!matches!(self, Self::UsenetDownloadStation { .. })
                            || path.len() > 1024
                            || !path
                                .strip_prefix('/')
                                .unwrap_or(path)
                                .split('/')
                                .all(|part| {
                                    part.trim() == part
                                        && label_client::downloadstation::safe_segment(part)
                                }))
                    {
                        return Err(invalid(
                            "Directory: enter a shared folder path without empty or relative segments",
                        ));
                    }
                    let is_tv = tv.as_ref().is_some_and(|tv| std::ptr::eq(tv, s));
                    let folder_client = matches!(
                        self,
                        Self::UsenetDownloadStation { .. }
                            | Self::TorrentBlackhole { .. }
                            | Self::UsenetBlackhole { .. }
                            | Self::Pneumatic { .. }
                    );
                    if folder_client
                        && (!valid_torrent_label(&s.category)
                            || matches!(s.category.as_str(), "." | ".."))
                    {
                        return Err(bad_label(is_tv));
                    }
                    if !category(&s.category) {
                        return Err(bad_category(is_tv));
                    }
                    if folder_client
                        && (s.recent_priority != UsenetPriority::Default
                            || s.older_priority != UsenetPriority::Default)
                    {
                        return Err(invalid(
                            "Priority: this client cannot set one; keep the default",
                        ));
                    }
                }
                if let (Some(a), Some(b)) = (
                    tv.as_ref().and_then(|s| s.directory.as_deref()),
                    movies.as_ref().and_then(|s| s.directory.as_deref()),
                ) && super::usenet_downloadstation::overlap(a, b)
                {
                    return Err(invalid("Directory: TV and movie folders must not overlap"));
                }
                if let (Some(tv), Some(movies)) = (tv, movies)
                    && tv.category.to_lowercase() == movies.category.to_lowercase()
                {
                    return Err(same_category());
                }
            }
            Self::Nzbget { tv, movies, .. } => {
                if tv.is_none() && movies.is_none() {
                    return Err(no_scope());
                }
                // Category names are free text in NZBGet, but a comma or path separator cannot
                // identify one isolated domain and braces/stars are option syntax.
                let category = |c: &str| {
                    !c.is_empty()
                        && c.trim() == c
                        && c.len() <= 64
                        && !c.chars().any(|ch| {
                            ch.is_control() || matches!(ch, ',' | '*' | '/' | '\\' | '{' | '}')
                        })
                };
                for s in tv.iter().chain(movies.iter()) {
                    if let Some(ids) = &s.tags {
                        crate::tags::validate(&crate::tags::Assignment {
                            mode: crate::tags::Mode::Replace,
                            ids: ids.clone(),
                        })
                        .map_err(|_| bad_tags())?;
                    }
                    if !category(&s.category) {
                        return Err(bad_category(
                            tv.as_ref().is_some_and(|tv| std::ptr::eq(tv, s)),
                        ));
                    }
                }
                if let (Some(tv), Some(movies)) = (tv, movies) {
                    if tv.category.to_lowercase() == movies.category.to_lowercase() {
                        return Err(same_category());
                    }
                }
            }
            Self::Deluge { tv, movies, .. }
            | Self::Rtorrent { tv, movies, .. }
            | Self::Downloadstation { tv, movies, .. }
            | Self::Freebox { tv, movies, .. }
            | Self::Hadouken { tv, movies, .. }
            | Self::Tribler { tv, movies, .. }
            | Self::Rqbit { tv, movies, .. }
            | Self::Flood { tv, movies, .. }
            | Self::Aria2 { tv, movies, .. }
            | Self::Utorrent { tv, movies, .. } => {
                if tv.is_none() && movies.is_none() {
                    return Err(no_scope());
                }
                super::client_options::validate_labels(self, tv.as_ref(), movies.as_ref())?;
                for s in tv.iter().chain(movies.iter()) {
                    if let Some(ids) = &s.tags {
                        crate::tags::validate(&crate::tags::Assignment {
                            mode: crate::tags::Mode::Replace,
                            ids: ids.clone(),
                        })
                        .map_err(|_| bad_tags())?;
                    }
                    if let Self::Freebox {
                        endpoint,
                        directory,
                        ..
                    } = self
                        && (!freebox::valid_endpoint(endpoint)
                            || !freebox::valid_category(&s.category)
                            || directory.as_ref().is_some_and(|path| {
                                !rqbit::valid_root(path)
                                    || s.category != "freebox"
                                    || (tv.is_some() && movies.is_some())
                            }))
                    {
                        return Err(bad());
                    }
                    if let Self::Tribler {
                        anonymity_level,
                        directory,
                        ..
                    } = self
                        && (*anonymity_level < 0
                            || directory
                                .as_ref()
                                .is_some_and(|d| !rqbit::valid_root(d) || s.category != "tribler")
                            || movies.is_some()
                            || s.add_paused
                            || s.recent_priority != TorrentQueuePriority::Last
                            || s.older_priority != TorrentQueuePriority::Last
                            || matches!(s.category.as_str(), "." | ".."))
                    {
                        return Err(bad());
                    }
                    if let Self::Rqbit { download_root, .. } = self
                        && !rqbit::valid_root(download_root)
                    {
                        return Err(bad());
                    }
                    if !valid_torrent_label(&s.category)
                        || (matches!(
                            self,
                            Self::Aria2 { .. } | Self::Downloadstation { .. } | Self::Rqbit { .. }
                        ) && matches!(s.category.as_str(), "." | ".."))
                    {
                        return Err(bad_label(tv.as_ref().is_some_and(|tv| std::ptr::eq(tv, s))));
                    }
                }
                if let (Some(tv), Some(movies)) = (tv, movies) {
                    if tv.category == movies.category {
                        return Err(same_category());
                    }
                }
            }
            Self::Transmission { tv, movies, .. } | Self::Vuze { tv, movies, .. } => {
                if tv.is_none() && movies.is_none() {
                    return Err(no_scope());
                }
                super::client_options::validate_transmission(self, tv.as_ref(), movies.as_ref())?;
                for s in tv.iter().chain(movies.iter()) {
                    if let Some(ids) = &s.tags {
                        crate::tags::validate(&crate::tags::Assignment {
                            mode: crate::tags::Mode::Replace,
                            ids: ids.clone(),
                        })
                        .map_err(|_| bad_tags())?;
                    }
                    let valid = match &s.placement {
                        TorrentPlacement::Category { category } => valid_torrent_category(category),
                        TorrentPlacement::Directory { directory } => {
                            valid_remote_directory(directory)
                        }
                    };
                    if !valid {
                        return Err(bad());
                    }
                }
                // Labels compare case-insensitively and directories nest; neither may be shared.
                if let (Some(tv), Some(movies)) = (tv, movies) {
                    let conflict = match (&tv.placement, &movies.placement) {
                        (
                            TorrentPlacement::Category { category: a },
                            TorrentPlacement::Category { category: b },
                        ) => a.eq_ignore_ascii_case(b),
                        (
                            TorrentPlacement::Directory { directory: a },
                            TorrentPlacement::Directory { directory: b },
                        ) => {
                            // Case-insensitive, like the storage trigger: conservative on POSIX.
                            let (a, b) = (a.to_lowercase(), b.to_lowercase());
                            transmission::within(&a, &b) || transmission::within(&b, &a)
                        }
                        // Category directories depend on the client's download directory; Test
                        // and every operation check the effective locations.
                        _ => false,
                    };
                    if conflict {
                        return Err(bad());
                    }
                }
            }
        }
        Ok(())
    }
}

pub(super) fn validate_endpoint(endpoint: &str) -> Result<()> {
    let url = url::Url::parse(endpoint).map_err(|_| bad_endpoint())?;
    if endpoint.trim() != endpoint
        || endpoint.contains('\\')
        || endpoint.len() > 2048
        || endpoint.chars().any(char::is_control)
        || !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(bad_endpoint());
    }
    Ok(())
}
#[derive(Clone, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ProviderInput {
    pub name: String,
    pub enabled: bool,
    pub priority: u8,
    #[serde(default, deserialize_with = "change")]
    #[ts(as = "Option<u16>", optional = nullable)]
    pub http_timeout_seconds: Change<u16>,
    #[serde(default, alias = "removeCompletedDownloads")]
    #[ts(optional = nullable)]
    pub remove_completed_downloads: Option<bool>,
    #[serde(default, alias = "removeFailedDownloads")]
    #[ts(optional = nullable)]
    pub remove_failed_downloads: Option<bool>,
    #[serde(default, alias = "seasonSearchMaximumSingleEpisodeAge")]
    #[ts(optional = nullable)]
    pub season_search_maximum_single_episode_age: Option<i32>,
    #[serde(default, deserialize_with = "change", alias = "seedCriteria")]
    #[ts(as = "Option<SeedCriteria>", optional = nullable)]
    pub seed_criteria: Change<SeedCriteria>,
    pub settings: ProviderSettings,
    #[serde(default, deserialize_with = "change")]
    #[ts(as="Option<Credentials>",optional=nullable)]
    pub credentials: Change<Credentials>,
}
impl ProviderInput {
    pub(crate) fn validate_transport_preferences(&self) -> Result<()> {
        let is_client = self.settings.is_download_client();
        if !is_client
            && (self.remove_completed_downloads.is_some() || self.remove_failed_downloads.is_some())
        {
            return Err(bad());
        }
        let (serves_tv, _) = self.settings.indexer_domains();
        if let Some(age) = self.season_search_maximum_single_episode_age
            && (is_client || !serves_tv || age < 0)
        {
            return Err(bad());
        }
        let torrent_indexer = !is_client && self.settings.protocol() == Protocol::Torrent;
        match self.seed_criteria {
            Change::Missing => {}
            Change::Null => {
                if !torrent_indexer {
                    return Err(bad());
                }
            }
            Change::Value(seed) => {
                if !torrent_indexer {
                    return Err(bad());
                }
                seed.validate(serves_tv)?;
            }
        }
        Ok(())
    }

    pub(crate) fn resolved_http_timeout_seconds(&self, existing: Option<u16>) -> Option<u16> {
        match self.http_timeout_seconds {
            Change::Missing => existing,
            Change::Null => None,
            Change::Value(seconds) => Some(seconds),
        }
    }

    pub(crate) fn http_timeout(&self, existing: Option<u16>) -> Option<std::time::Duration> {
        self.resolved_http_timeout_seconds(existing)
            .map(|seconds| std::time::Duration::from_secs(u64::from(seconds)))
    }
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ProviderUpdate {
    pub revision: i64,
    #[serde(flatten)]
    pub config: ProviderInput,
}
#[derive(Serialize, ts_rs::TS)]
pub struct Provider {
    pub id: Uuid,
    pub revision: i64,
    pub name: String,
    pub enabled: bool,
    pub priority: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub http_timeout_seconds: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub remove_completed_downloads: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub remove_failed_downloads: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub season_search_maximum_single_episode_age: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub seed_criteria: Option<SeedCriteria>,
    pub settings: ProviderSettings,
    pub has_credentials: bool,
    pub test_supported: bool,
    pub test_status: TestStatus,
    pub last_test: Option<ProviderTestObservation>,
}
impl Provider {
    pub(crate) fn http_timeout(&self) -> Option<std::time::Duration> {
        self.http_timeout_seconds
            .map(|seconds| std::time::Duration::from_secs(u64::from(seconds)))
    }
}
#[derive(Clone, Copy, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum TestStatus {
    NeverTested,
    Success,
    Failure,
}
#[derive(Serialize, ts_rs::TS)]
pub struct ProviderTestObservation {
    pub revision: i64,
    pub tested_at: i64,
    pub status: TestStatus,
    pub error_code: Option<String>,
}
#[derive(Serialize, ts_rs::TS)]
pub struct ProviderTestResult {
    pub unresolved_folders: Vec<(MediaDomain, Option<String>)>,
    pub provider_id: Uuid,
    pub revision: i64,
    pub tested_at: i64,
    pub result: ProviderTestOutcome,
}
#[derive(Serialize, ts_rs::TS)]
#[serde(untagged)]
pub enum ProviderTestOutcome {
    Indexer(indexer::IndexerTest),
    Feed(indexer::FeedTest),
    DownloadClient(qbittorrent::ClientTest),
    UsenetClient(sabnzbd::SabnzbdTest),
    NzbVortexClient(nzbvortex::VortexTest),
    NzbgetClient(nzbget::NzbgetTest),
    TorrentClient(transmission::TransmissionTest),
    LabelClient(label_client::LabelClientTest),
    WatchFolder(blackhole::FolderTest),
}

impl ProviderTestOutcome {
    pub(crate) fn has_warnings(&self) -> bool {
        match self {
            Self::UsenetClient(v) => !v.warnings.is_empty(),
            Self::NzbgetClient(v) => !v.warnings.is_empty(),
            Self::TorrentClient(v) => !v.warnings.is_empty(),
            Self::LabelClient(v) => !v.warnings.is_empty(),
            _ => false,
        }
    }
}
#[derive(Serialize, ts_rs::TS)]
pub struct ProviderDownloadResult {
    pub provider_id: Uuid,
    pub revision: i64,
    pub page: qbittorrent::DownloadPage,
}
#[derive(Serialize, ts_rs::TS)]
pub struct ProviderFilesResult {
    pub provider_id: Uuid,
    pub revision: i64,
    pub result: qbittorrent::DownloadFiles,
}
#[derive(Serialize, ts_rs::TS)]
pub struct ProviderSearchResult {
    pub provider_id: Uuid,
    pub revision: i64,
    pub page: indexer::IndexerPage,
}

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ProviderQuery {
    /// Episode (tv) or movie ID for indexer tag filtering.
    #[ts(optional)]
    pub search_target_id: Option<i64>,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub enabled_clients: bool,
    #[serde(default = "default_limit")]
    #[ts(as = "Option<u16>", optional)]
    pub limit: u16,
    #[serde(default)]
    #[ts(as = "Option<u32>", optional)]
    pub offset: u32,
    #[ts(optional)]
    pub media_type: Option<MediaDomain>,
}
pub(super) fn required_nullable<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> std::result::Result<Option<T>, D::Error> {
    Option::<T>::deserialize(deserializer)
}
pub(super) fn default_limit() -> u16 {
    50
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ProviderRevision {
    pub revision: i64,
}
