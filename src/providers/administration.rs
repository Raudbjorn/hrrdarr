//! Native filters select whole providers. Mounted V3 clients own only their domain.
use super::*;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::LazyLock,
    time::Duration,
};
use tokio::{sync::Semaphore, task::JoinSet, time::Instant};

const MAX_BULK: usize = 100;
const MAX_TESTS: usize = 32;
const TEST_CONCURRENCY: usize = 4;
const BATCH_SECONDS: u64 = 120;
const PREFLIGHT_SECONDS: u64 = 5;
// ponytail: One process-wide batch avoids queued fan-out; replace with the durable command scheduler when it owns provider testing.
static BATCH_GATE: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(1)));

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Indexer,
    DownloadClient,
}
impl ProviderKind {
    fn matches(self, settings: &ProviderSettings) -> bool {
        if settings.tracker_parts().is_some() {
            return self == Self::Indexer;
        }
        matches!(
            (self, settings),
            (
                Self::DownloadClient,
                ProviderSettings::Qbittorrent { .. }
                    | ProviderSettings::Sabnzbd { .. }
                    | ProviderSettings::UsenetDownloadStation { .. }
                    | ProviderSettings::TorrentBlackhole { .. }
                    | ProviderSettings::UsenetBlackhole { .. }
                    | ProviderSettings::Pneumatic { .. }
                    | ProviderSettings::NzbVortex { .. }
                    | ProviderSettings::Nzbget { .. }
                    | ProviderSettings::Transmission { .. }
                    | ProviderSettings::Vuze { .. }
                    | ProviderSettings::Deluge { .. }
                    | ProviderSettings::Rtorrent { .. }
                    | ProviderSettings::Downloadstation { .. }
                    | ProviderSettings::Rqbit { .. }
                    | ProviderSettings::Freebox { .. }
                    | ProviderSettings::Hadouken { .. }
                    | ProviderSettings::Tribler { .. }
                    | ProviderSettings::Flood { .. }
                    | ProviderSettings::Aria2 { .. }
                    | ProviderSettings::Utorrent { .. }
            ) | (
                Self::Indexer,
                ProviderSettings::Torznab { .. }
                    | ProviderSettings::Newznab { .. }
                    | ProviderSettings::Torrentrss { .. }
            )
        )
    }
    pub(crate) fn database(self) -> &'static str {
        match self {
            Self::Indexer => "indexer",
            Self::DownloadClient => "download_client",
        }
    }
}
#[derive(Clone, Copy, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ProviderFilter {
    pub media_type: MediaDomain,
    pub kind: ProviderKind,
}
impl ProviderFilter {
    fn matches(self, provider: &Provider) -> bool {
        let media = match (&provider.settings, self.media_type) {
            (
                ProviderSettings::Torznab { tv, .. } | ProviderSettings::Newznab { tv, .. },
                MediaDomain::Tv,
            ) => tv.is_some(),
            (
                ProviderSettings::Torznab { movies, .. } | ProviderSettings::Newznab { movies, .. },
                MediaDomain::Movies,
            ) => movies.is_some(),
            (ProviderSettings::Torrentrss { tv, .. }, MediaDomain::Tv) => tv.is_some(),
            (ProviderSettings::Torrentrss { movies, .. }, MediaDomain::Movies) => movies.is_some(),
            (
                settings @ (ProviderSettings::Nyaa { .. }
                | ProviderSettings::Fanzub { .. }
                | ProviderSettings::Iptorrents { .. }
                | ProviderSettings::Torrentleech { .. }
                | ProviderSettings::Broadcasthenet { .. }
                | ProviderSettings::Filelist { .. }
                | ProviderSettings::Hdbits { .. }
                | ProviderSettings::Passthepopcorn { .. }
                | ProviderSettings::Torrentpotato { .. }),
                media,
            ) => match (settings.tracker_parts(), media) {
                (Some((_, tv, _)), MediaDomain::Tv) => tv.is_some(),
                (Some((_, _, movies)), MediaDomain::Movies) => movies.is_some(),
                _ => false,
            },
            (
                settings @ (ProviderSettings::Qbittorrent { .. }
                | ProviderSettings::Sabnzbd { .. }
                | ProviderSettings::UsenetDownloadStation { .. }
                | ProviderSettings::TorrentBlackhole { .. }
                | ProviderSettings::UsenetBlackhole { .. }
                | ProviderSettings::Pneumatic { .. }
                | ProviderSettings::NzbVortex { .. }
                | ProviderSettings::Nzbget { .. }
                | ProviderSettings::Transmission { .. }
                | ProviderSettings::Vuze { .. }
                | ProviderSettings::Deluge { .. }
                | ProviderSettings::Rtorrent { .. }
                | ProviderSettings::Downloadstation { .. }
                | ProviderSettings::Rqbit { .. }
                | ProviderSettings::Freebox { .. }
                | ProviderSettings::Hadouken { .. }
                | ProviderSettings::Tribler { .. }
                | ProviderSettings::Flood { .. }
                | ProviderSettings::Aria2 { .. }
                | ProviderSettings::Utorrent { .. }),
                media,
            ) => settings.client_scoped(media),
        };
        media && self.kind.matches(&provider.settings)
    }
    pub(super) fn media(self) -> &'static str {
        match self.media_type {
            MediaDomain::Tv => "tv",
            MediaDomain::Movies => "movies",
        }
    }
}
#[derive(Serialize, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProviderDefaults {
    Indexer {
        tv: TvIndexerScope,
        movies: MovieIndexerScope,
    },
    Feed {
        tv: FeedScope,
        movies: FeedScope,
    },
    /// A tracker of the indexer-breadth family with the suggested endpoint shape.
    Tracker {
        tv: TrackerScope,
        movies: TrackerScope,
        endpoint_hint: String,
    },
    DownloadClient {
        imported_category: Option<String>,
        recent_priority: i8,
        older_priority: i8,
        initial_state: DownloadInitialState,
        content_layout: DownloadContentLayout,
        sequential_order: bool,
        first_last_first: bool,
        add_tags: bool,
        tags: Vec<i64>,
    },
    WatchFolder {
        read_only: bool,
        save_magnet_files: bool,
        grace_seconds: u32,
    },
    UsenetClient {
        recent_priority: UsenetPriority,
        older_priority: UsenetPriority,
        tags: Vec<i64>,
    },
    NzbgetClient {
        recent_priority: NzbgetPriority,
        older_priority: NzbgetPriority,
        add_paused: bool,
        tags: Vec<i64>,
        // Suggested endpoint shape; the API path `/jsonrpc` is appended to it.
        endpoint_hint: String,
    },
    TransmissionClient {
        recent_priority: TorrentQueuePriority,
        older_priority: TorrentQueuePriority,
        add_paused: bool,
        tags: Vec<i64>,
        // Suggested endpoint shape; the RPC path `/rpc` is appended to it.
        endpoint_hint: String,
    },
    LabelTorrentClient {
        recent_priority: TorrentQueuePriority,
        older_priority: TorrentQueuePriority,
        add_paused: bool,
        tags: Vec<i64>,
        endpoint_hint: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        tv_category: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        movie_category: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        anonymity_level: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        safe_seeding: Option<bool>,
    },
}
#[derive(Serialize, ts_rs::TS)]
#[serde(rename_all = "lowercase")]
pub enum ProviderImplementation {
    Newznab,
    Nzbget,
    Qbittorrent,
    Sabnzbd,
    UsenetDownloadStation,
    NzbVortex,
    TorrentBlackhole,
    UsenetBlackhole,
    Pneumatic,
    Torrentrss,
    Nyaa,
    Fanzub,
    Iptorrents,
    Torrentleech,
    Broadcasthenet,
    Filelist,
    Hdbits,
    Passthepopcorn,
    Torrentpotato,
    Torznab,
    Transmission,
    Vuze,
    Deluge,
    Rtorrent,
    Utorrent,
    Aria2,
    Flood,
    Downloadstation,
    Rqbit,
    Freebox,
    Hadouken,
    Tribler,
}
#[derive(Serialize, ts_rs::TS)]
#[serde(tag = "media_type", rename_all = "snake_case")]
pub enum PresetScope {
    Tv { settings: TvIndexerScope },
    Movies { settings: MovieIndexerScope },
}
#[derive(Serialize, ts_rs::TS)]
pub struct ProviderPreset {
    pub key: String,
    pub name: String,
    pub implementation: ProviderImplementation,
    pub enabled: bool,
    pub endpoint: Option<String>,
    pub endpoint_hint: Option<String>,
    pub defaults: PresetScope,
}
fn preset_scope(media: MediaDomain, finder: bool) -> PresetScope {
    match media {
        MediaDomain::Tv => PresetScope::Tv {
            settings: TvIndexerScope {
                multi_languages: vec![],
                fail_downloads: vec![],
                reject_blocklisted_hashes: false,
                reject_blocked_extensions: false,
                enable_rss: true,
                enable_automatic_search: true,
                enable_interactive_search: true,
                download_client_id: None,
                categories: if finder {
                    vec![5030, 5040, 5045]
                } else {
                    vec![5030, 5040]
                },
                anime_categories: vec![],
                anime_standard_format_search: false,
                minimum_seeders: None,
            },
        },
        MediaDomain::Movies => PresetScope::Movies {
            settings: MovieIndexerScope {
                multi_languages: vec![],
                fail_downloads: vec![],
                reject_blocklisted_hashes: false,
                enable_rss: true,
                enable_automatic_search: true,
                enable_interactive_search: true,
                download_client_id: None,
                categories: if finder {
                    vec![2030, 2040, 2045, 2050, 2060, 2070]
                } else {
                    vec![2000, 2010, 2020, 2030, 2040, 2045, 2050, 2060]
                },
                remove_year: false,
                minimum_seeders: None,
                required_flags: vec![],
            },
        },
    }
}
fn tracker_template(kind: TrackerKind) -> ProviderTemplate {
    let implementation = match kind {
        TrackerKind::Nyaa => ProviderImplementation::Nyaa,
        TrackerKind::Fanzub => ProviderImplementation::Fanzub,
        TrackerKind::Iptorrents => ProviderImplementation::Iptorrents,
        TrackerKind::Torrentleech => ProviderImplementation::Torrentleech,
        TrackerKind::Broadcasthenet => ProviderImplementation::Broadcasthenet,
        TrackerKind::Filelist => ProviderImplementation::Filelist,
        TrackerKind::Hdbits => ProviderImplementation::Hdbits,
        TrackerKind::Passthepopcorn => ProviderImplementation::Passthepopcorn,
        TrackerKind::Torrentpotato => ProviderImplementation::Torrentpotato,
    };
    let (tv, movies) = kind.domains();
    let scope = |media: MediaDomain| TrackerScope {
        enable_rss: true,
        enable_automatic_search: Some(kind.searchable()),
        enable_interactive_search: Some(kind.searchable()),
        download_client_id: None,
        minimum_seeders: None,
        required_flags: vec![],
        anime_categories: vec![],
        anime_standard_format_search: false,
        codecs: vec![],
        mediums: vec![],
        multi_languages: vec![],
        fail_downloads: vec![],
        reject_blocklisted_hashes: false,
        reject_blocked_extensions: false,
        categories: match (kind, media) {
            (TrackerKind::Filelist, MediaDomain::Tv) => vec![21, 23, 27],
            (TrackerKind::Filelist, MediaDomain::Movies) => vec![1, 4, 6, 19],
            (TrackerKind::Hdbits, MediaDomain::Tv) => vec![2, 3],
            (TrackerKind::Hdbits, MediaDomain::Movies) => vec![1],
            _ => vec![],
        },
    };
    let endpoint_hint = match kind {
        TrackerKind::Nyaa => "https://nyaa.si/",
        TrackerKind::Fanzub => "https://fanzub.com/rss",
        TrackerKind::Iptorrents => "https://iptorrents.com/t.rss",
        TrackerKind::Torrentleech => "https://rss.torrentleech.org",
        TrackerKind::Broadcasthenet => "https://api.broadcasthe.net/",
        TrackerKind::Filelist => "https://filelist.io/api.php",
        TrackerKind::Hdbits => "https://hdbits.org/api/torrents",
        TrackerKind::Passthepopcorn => "https://passthepopcorn.me/torrents.php",
        TrackerKind::Torrentpotato => "https://tracker.example/potato",
    };
    ProviderTemplate {
        implementation,
        presets: vec![],
        supported_media: [(MediaDomain::Tv, tv), (MediaDomain::Movies, movies)]
            .into_iter()
            .filter_map(|(media, served)| served.then_some(media))
            .collect(),
        enabled: false,
        priority: 1,
        defaults: ProviderDefaults::Tracker {
            tv: scope(MediaDomain::Tv),
            movies: scope(MediaDomain::Movies),
            endpoint_hint: endpoint_hint.into(),
        },
    }
}
fn label_template(implementation: ProviderImplementation, endpoint_hint: &str) -> ProviderTemplate {
    let tv_only = matches!(implementation, ProviderImplementation::Tribler);
    let hadouken = matches!(implementation, ProviderImplementation::Hadouken);
    ProviderTemplate {
        implementation,
        presets: vec![],
        supported_media: if tv_only {
            vec![MediaDomain::Tv]
        } else {
            vec![MediaDomain::Tv, MediaDomain::Movies]
        },
        enabled: false,
        priority: 1,
        defaults: ProviderDefaults::LabelTorrentClient {
            recent_priority: TorrentQueuePriority::Last,
            older_priority: TorrentQueuePriority::Last,
            add_paused: false,
            tags: vec![],
            endpoint_hint: endpoint_hint.into(),
            tv_category: hadouken.then(|| "sonarr-tv".into()),
            movie_category: hadouken.then(|| "radarr".into()),
            anonymity_level: tv_only.then(tribler::default_hops),
            safe_seeding: tv_only.then(tribler::default_safe_seeding),
        },
    }
}
// Historical catalog metadata from both pinned references. No endpoint is contacted here.
fn presets(implementation: &ProviderImplementation, media: MediaDomain) -> Vec<ProviderPreset> {
    match implementation {
        ProviderImplementation::Qbittorrent
        | ProviderImplementation::Sabnzbd
        | ProviderImplementation::UsenetDownloadStation
        | ProviderImplementation::TorrentBlackhole
        | ProviderImplementation::UsenetBlackhole
        | ProviderImplementation::Pneumatic
        | ProviderImplementation::NzbVortex
        | ProviderImplementation::Nzbget
        | ProviderImplementation::Transmission
        | ProviderImplementation::Vuze
        | ProviderImplementation::Nyaa
        | ProviderImplementation::Fanzub
        | ProviderImplementation::Iptorrents
        | ProviderImplementation::Torrentleech
        | ProviderImplementation::Broadcasthenet
        | ProviderImplementation::Filelist
        | ProviderImplementation::Hdbits
        | ProviderImplementation::Passthepopcorn
        | ProviderImplementation::Torrentpotato
        | ProviderImplementation::Deluge
        | ProviderImplementation::Rtorrent
        | ProviderImplementation::Downloadstation
        | ProviderImplementation::Rqbit
        | ProviderImplementation::Freebox
        | ProviderImplementation::Hadouken
        | ProviderImplementation::Tribler
        | ProviderImplementation::Flood
        | ProviderImplementation::Aria2
        | ProviderImplementation::Utorrent
        | ProviderImplementation::Torrentrss => vec![],
        ProviderImplementation::Torznab => {
            if media == MediaDomain::Movies {
                vec![ProviderPreset {
            key: "torznab-jackett".into(), name: "Jackett".into(), implementation: ProviderImplementation::Torznab,
            enabled: false, endpoint: None,
            endpoint_hint: Some("Enter your Jackett host and indexer-specific Torznab endpoint; replace YOURINDEXER in /api/v2.0/indexers/YOURINDEXER/results/torznab/.".into()),
            defaults: preset_scope(media,false),
        }]
            } else {
                vec![]
            }
        }
        ProviderImplementation::Newznab => [
            ("dognzb", "DOGnzb", "https://api.dognzb.cr/api", None),
            (
                "drunkenslug",
                "DrunkenSlug",
                "https://drunkenslug.com/api",
                None,
            ),
            (
                "nzb-life",
                "Nzb.life",
                "https://api.nzb.life/api",
                Some(MediaDomain::Tv),
            ),
            (
                "nzb-su",
                "Nzb.su",
                "https://api.nzb.su/api",
                Some(MediaDomain::Movies),
            ),
            ("nzbcat", "NZBCat", "https://nzb.cat/api", None),
            (
                "nzbfinder",
                "NZBFinder.ws",
                "https://nzbfinder.ws/api",
                None,
            ),
            ("nzbgeek", "NZBgeek", "https://api.nzbgeek.info/api", None),
            (
                "nzbplanet",
                "nzbplanet.net",
                "https://api.nzbplanet.net/api",
                None,
            ),
            (
                "simplynzbs",
                "SimplyNZBs",
                "https://simplynzbs.com/api",
                None,
            ),
            (
                "tabula-rasa",
                "Tabula Rasa",
                "https://www.tabula-rasa.pw/api/v1/api",
                None,
            ),
            (
                "usenet-crawler",
                "Usenet Crawler",
                "https://www.usenet-crawler.com/api",
                Some(MediaDomain::Movies),
            ),
        ]
        .into_iter()
        .filter(|(_, _, _, listed)| listed.is_none_or(|domain| domain == media))
        .map(|(key, name, endpoint, _)| ProviderPreset {
            key: format!("newznab-{key}"),
            name: name.into(),
            implementation: ProviderImplementation::Newznab,
            enabled: false,
            endpoint: Some(endpoint.into()),
            endpoint_hint: None,
            defaults: preset_scope(media, key == "nzbfinder"),
        })
        .collect(),
    }
}
#[derive(Serialize, ts_rs::TS)]
pub struct ProviderTemplate {
    pub implementation: ProviderImplementation,
    pub supported_media: Vec<MediaDomain>,
    pub enabled: bool,
    pub priority: u8,
    pub defaults: ProviderDefaults,
    pub presets: Vec<ProviderPreset>,
}
#[derive(Serialize, ts_rs::TS)]
pub struct ProviderSchema {
    pub templates: Vec<ProviderTemplate>,
}
pub(crate) async fn schema(
    query: std::result::Result<Query<ProviderFilter>, QueryRejection>,
) -> Result<Json<ProviderSchema>> {
    let filter = query.map_err(|_| bad())?.0;
    let templates = match filter.kind {
        ProviderKind::Indexer => [
            ProviderImplementation::Newznab,
            ProviderImplementation::Torznab,
        ]
        .into_iter()
        .map(|implementation| ProviderTemplate {
            presets: presets(&implementation, filter.media_type),
            implementation,
            supported_media: vec![MediaDomain::Tv, MediaDomain::Movies],
            enabled: false,
            priority: 1,
            defaults: ProviderDefaults::Indexer {
                tv: TvIndexerScope {
                    multi_languages: vec![],
                    fail_downloads: vec![],
                    reject_blocklisted_hashes: false,
                    reject_blocked_extensions: false,
                    enable_rss: true,
                    enable_automatic_search: true,
                    enable_interactive_search: true,
                    download_client_id: None,
                    categories: vec![],
                    anime_categories: vec![],
                    anime_standard_format_search: false,
                    minimum_seeders: None,
                },
                movies: MovieIndexerScope {
                    multi_languages: vec![],
                    fail_downloads: vec![],
                    reject_blocklisted_hashes: false,
                    enable_rss: true,
                    enable_automatic_search: true,
                    enable_interactive_search: true,
                    download_client_id: None,
                    categories: vec![],
                    remove_year: false,
                    minimum_seeders: None,
                    required_flags: vec![],
                },
            },
        })
        .chain(std::iter::once(ProviderTemplate {
            implementation: ProviderImplementation::Torrentrss,
            presets: vec![],
            supported_media: vec![MediaDomain::Tv, MediaDomain::Movies],
            enabled: false,
            priority: 1,
            defaults: ProviderDefaults::Feed {
                tv: FeedScope {
                    enable_rss: true,
                    download_client_id: None,
                    minimum_seeders: None,
                    allow_zero_size: false,
                    parse_seeders_in_description: false,
                    size_element_name: None,
                    required_flags: vec![],
                    multi_languages: vec![],
                    fail_downloads: vec![],
                    reject_blocklisted_hashes: false,
                    reject_blocked_extensions: false,
                },
                movies: FeedScope {
                    enable_rss: true,
                    download_client_id: None,
                    minimum_seeders: None,
                    allow_zero_size: false,
                    parse_seeders_in_description: false,
                    size_element_name: None,
                    required_flags: vec![],
                    multi_languages: vec![],
                    fail_downloads: vec![],
                    reject_blocklisted_hashes: false,
                    reject_blocked_extensions: false,
                },
            },
        }))
        .chain(TrackerKind::ALL.into_iter().map(tracker_template))
        .collect(),
        ProviderKind::DownloadClient => vec![
            ProviderTemplate {
                implementation: ProviderImplementation::Qbittorrent,
                presets: vec![],
                supported_media: vec![MediaDomain::Tv, MediaDomain::Movies],
                enabled: false,
                priority: 1,
                defaults: ProviderDefaults::DownloadClient {
                    imported_category: None,
                    recent_priority: 0,
                    older_priority: 0,
                    initial_state: DownloadInitialState::default(),
                    content_layout: DownloadContentLayout::default(),
                    sequential_order: false,
                    first_last_first: false,
                    add_tags: false,
                    tags: vec![],
                },
            },
            // Domain categories have no safe default; the user names an existing SABnzbd category.
            ProviderTemplate {
                implementation: ProviderImplementation::Sabnzbd,
                presets: vec![],
                supported_media: vec![MediaDomain::Tv, MediaDomain::Movies],
                enabled: false,
                priority: 1,
                defaults: ProviderDefaults::UsenetClient {
                    recent_priority: UsenetPriority::Default,
                    older_priority: UsenetPriority::Default,
                    tags: vec![],
                },
            },
            ProviderTemplate {
                implementation: ProviderImplementation::UsenetDownloadStation,
                presets: vec![],
                supported_media: vec![MediaDomain::Tv, MediaDomain::Movies],
                enabled: false,
                priority: 1,
                defaults: ProviderDefaults::UsenetClient {
                    recent_priority: UsenetPriority::Default,
                    older_priority: UsenetPriority::Default,
                    tags: vec![],
                },
            },
            ProviderTemplate {
                implementation: ProviderImplementation::NzbVortex,
                presets: vec![],
                supported_media: vec![MediaDomain::Tv, MediaDomain::Movies],
                enabled: false,
                priority: 1,
                defaults: ProviderDefaults::UsenetClient {
                    recent_priority: UsenetPriority::Normal,
                    older_priority: UsenetPriority::Normal,
                    tags: vec![],
                },
            },
            // Categories have no safe default; the user names an existing NZBGet category.
            ProviderTemplate {
                implementation: ProviderImplementation::Nzbget,
                presets: vec![],
                supported_media: vec![MediaDomain::Tv, MediaDomain::Movies],
                enabled: false,
                priority: 1,
                defaults: ProviderDefaults::NzbgetClient {
                    recent_priority: NzbgetPriority::Normal,
                    older_priority: NzbgetPriority::Normal,
                    add_paused: false,
                    tags: vec![],
                    endpoint_hint: "http://nzbget.example:6789".into(),
                },
            },
            // Placement has no safe default on a shared client; the user names each domain's
            // category or directory.
            ProviderTemplate {
                implementation: ProviderImplementation::Transmission,
                presets: vec![],
                supported_media: vec![MediaDomain::Tv, MediaDomain::Movies],
                enabled: false,
                priority: 1,
                defaults: ProviderDefaults::TransmissionClient {
                    recent_priority: TorrentQueuePriority::Last,
                    older_priority: TorrentQueuePriority::Last,
                    add_paused: false,
                    tags: vec![],
                    endpoint_hint: "http://transmission.example:9091/transmission".into(),
                },
            },
            ProviderTemplate {
                implementation: ProviderImplementation::Vuze,
                presets: vec![],
                supported_media: vec![MediaDomain::Tv, MediaDomain::Movies],
                enabled: false,
                priority: 1,
                defaults: ProviderDefaults::TransmissionClient {
                    recent_priority: TorrentQueuePriority::Last,
                    older_priority: TorrentQueuePriority::Last,
                    add_paused: false,
                    tags: vec![],
                    endpoint_hint: "http://vuze.example:9091/transmission".into(),
                },
            },
            label_template(ProviderImplementation::Deluge, "http://deluge.example:8112"),
            label_template(
                ProviderImplementation::Rtorrent,
                "http://rtorrent.example/RPC2",
            ),
            label_template(
                ProviderImplementation::Utorrent,
                "http://utorrent.example:8080/gui",
            ),
            label_template(
                ProviderImplementation::Aria2,
                "http://aria2.example:6800/jsonrpc",
            ),
            label_template(ProviderImplementation::Flood, "http://flood.example:3000"),
            label_template(
                ProviderImplementation::Downloadstation,
                "https://nas.example:5001",
            ),
            label_template(ProviderImplementation::Rqbit, "http://rqbit.example:3030"),
            label_template(
                ProviderImplementation::Freebox,
                "https://mafreebox.freebox.fr:443/api/v1",
            ),
            label_template(
                ProviderImplementation::Hadouken,
                "http://hadouken.example:7070",
            ),
            label_template(
                ProviderImplementation::Tribler,
                "http://tribler.example:20100",
            ),
            ProviderTemplate {
                implementation: ProviderImplementation::TorrentBlackhole,
                presets: vec![],
                supported_media: vec![MediaDomain::Tv, MediaDomain::Movies],
                enabled: false,
                priority: 1,
                defaults: ProviderDefaults::WatchFolder {
                    read_only: true,
                    save_magnet_files: false,
                    grace_seconds: blackhole::GRACE_SECONDS,
                },
            },
            ProviderTemplate {
                implementation: ProviderImplementation::UsenetBlackhole,
                presets: vec![],
                supported_media: vec![MediaDomain::Tv, MediaDomain::Movies],
                enabled: false,
                priority: 1,
                defaults: ProviderDefaults::WatchFolder {
                    read_only: true,
                    save_magnet_files: false,
                    grace_seconds: blackhole::GRACE_SECONDS,
                },
            },
            ProviderTemplate {
                implementation: ProviderImplementation::Pneumatic,
                presets: vec![],
                supported_media: vec![MediaDomain::Tv, MediaDomain::Movies],
                enabled: false,
                priority: 1,
                defaults: ProviderDefaults::WatchFolder {
                    read_only: false,
                    save_magnet_files: false,
                    grace_seconds: 0,
                },
            },
        ]
        .into_iter()
        .filter(|template| template.supported_media.contains(&filter.media_type))
        .collect(),
    };
    bounded(ProviderSchema { templates })
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ProviderSelectionItem {
    pub id: Uuid,
    pub revision: i64,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ProviderSelection {
    pub media_type: MediaDomain,
    pub kind: ProviderKind,
    pub items: Vec<ProviderSelectionItem>,
}
impl ProviderSelection {
    fn validate(&self) -> Result<()> {
        let mut ids = BTreeSet::new();
        if self.items.is_empty()
            || self.items.len() > MAX_BULK
            || self
                .items
                .iter()
                .any(|i| !(1..=9007199254740991).contains(&i.revision) || !ids.insert(i.id))
        {
            return Err(bad());
        }
        Ok(())
    }
    fn filter(&self) -> ProviderFilter {
        ProviderFilter {
            media_type: self.media_type,
            kind: self.kind,
        }
    }
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ProviderChanges {
    #[ts(optional=nullable)]
    pub enabled: Option<bool>,
    #[ts(optional=nullable)]
    pub priority: Option<u8>,
    #[ts(optional=nullable)]
    pub tags: Option<crate::tags::Assignment>,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct ProviderBulkUpdate {
    #[serde(flatten)]
    pub selection: ProviderSelection,
    pub changes: ProviderChanges,
}
#[derive(Serialize, ts_rs::TS)]
pub struct ProviderBulkResult {
    pub items: Vec<Provider>,
}

impl Context {
    fn has_sibling(&self, provider: &Provider) -> bool {
        let media_type = match self.mounted_domain {
            None => return false,
            Some(MediaDomain::Tv) => MediaDomain::Movies,
            Some(MediaDomain::Movies) => MediaDomain::Tv,
        };
        let kind = if provider.settings.is_download_client() {
            ProviderKind::DownloadClient
        } else {
            ProviderKind::Indexer
        };
        ProviderFilter { media_type, kind }.matches(provider)
    }

    fn guard_mounted_bulk(&self, provider: &Provider, changes: &ProviderChanges) -> Result<()> {
        if self.has_sibling(provider)
            && (changes.enabled.is_some_and(|v| v != provider.enabled)
                || changes.priority.is_some_and(|v| v != provider.priority))
        {
            return Err(conflict());
        }
        Ok(())
    }
}

async fn selected(
    context: &Context,
    tx: &Connection,
    selection: &ProviderSelection,
    delete: bool,
) -> Result<Vec<Provider>> {
    if context
        .mounted_domain
        .is_some_and(|d| d != selection.media_type)
    {
        return Err(conflict());
    }
    let mut providers = Vec::with_capacity(selection.items.len());
    for entry in &selection.items {
        let (provider, secret) = read(tx, &entry.id.to_string()).await?;
        if provider.revision != entry.revision {
            return Err(conflict());
        }
        if !selection.filter().matches(&provider) {
            return Err(bad());
        }
        context
            .guard_mounted_write(tx, &entry.id.to_string(), delete)
            .await?;
        credentials(
            context,
            &entry.id.to_string(),
            provider.settings.implementation(),
            secret,
            &if delete && !context.has_sibling(&provider) {
                Change::Null
            } else {
                Change::Missing
            },
        )?;
        providers.push(provider);
    }
    Ok(providers)
}
/// The storage trigger bounds indexer scope tags at 64 per provider and domain; a bulk edit
/// rejects the overflow itself so a client mistake never surfaces as a failed transaction.
pub(crate) const MAX_SCOPE_TAGS: usize = 64;
/// Tag modes apply to the selection's own domain and kind: indexers keep `provider_scope_tags`
/// and download clients keep `download_client_tags`. Both tables forbid updates, so every
/// accepted mode rewrites the provider's rows for that one domain.
pub(super) async fn apply_tags(
    tx: &Connection,
    filter: ProviderFilter,
    id: &str,
    assignment: &crate::tags::Assignment,
) -> Result<()> {
    let (media, table) = match filter.kind {
        ProviderKind::Indexer => (filter.media(), "provider_scope_tags"),
        ProviderKind::DownloadClient => (filter.media(), "download_client_tags"),
    };
    let mut rows = tx
        .query(
            &format!(
                "SELECT tag_id FROM {table} WHERE provider_id=? AND media_type=? ORDER BY tag_id"
            ),
            params![id, media],
        )
        .await?;
    let mut before = BTreeSet::new();
    while let Some(row) = rows.next().await? {
        before.insert(row.get::<i64>(0)?);
    }
    drop(rows);
    // A requested tag from another domain is refused, never silently ignored.
    selection::validate_tags(tx, media, &assignment.ids).await?;
    let mut next = before.clone();
    match &assignment.mode {
        crate::tags::Mode::Replace => next = assignment.ids.iter().copied().collect(),
        crate::tags::Mode::Add => next.extend(assignment.ids.iter().copied()),
        crate::tags::Mode::Remove => {
            for tag in &assignment.ids {
                next.remove(tag);
            }
        }
    }
    if next == before {
        return Ok(());
    }
    let next = next.into_iter().collect::<Vec<_>>();
    selection::validate_tags(tx, media, &next).await?;
    if filter.kind == ProviderKind::Indexer && next.len() > MAX_SCOPE_TAGS {
        return Err(bad());
    }
    tx.execute(
        &format!("DELETE FROM {table} WHERE provider_id=? AND media_type=?"),
        params![id, media],
    )
    .await?;
    for tag in next {
        tx.execute(
            &format!("INSERT INTO {table}(provider_id,media_type,tag_id)VALUES(?,?,?)"),
            params![id, media, tag],
        )
        .await?;
    }
    Ok(())
}
pub(crate) async fn update(
    State(context): State<Context>,
    input: std::result::Result<Json<ProviderBulkUpdate>, JsonRejection>,
) -> Result<Json<ProviderBulkResult>> {
    update_selected(
        context,
        input.map_err(|_| bad())?.0,
        IndexerFlags::default(),
        TransportPreferences::default(),
    )
    .await
}

#[derive(Default)]
pub(crate) struct IndexerFlags {
    pub rss: Option<bool>,
    pub automatic: Option<bool>,
    pub interactive: Option<bool>,
}
impl IndexerFlags {
    pub fn is_empty(&self) -> bool {
        self.rss.is_none() && self.automatic.is_none() && self.interactive.is_none()
    }

    async fn apply(
        &self,
        tx: &Connection,
        filter: ProviderFilter,
        provider: &Provider,
        shared: bool,
    ) -> Result<bool> {
        let current = |op| indexer_operation_enabled(provider, filter.media_type, op);
        let rss = self.rss.unwrap_or_else(|| current(IndexerOperation::Rss));
        let automatic = self
            .automatic
            .unwrap_or_else(|| current(IndexerOperation::Automatic));
        let interactive = self
            .interactive
            .unwrap_or_else(|| current(IndexerOperation::Interactive));
        if filter.kind != ProviderKind::Indexer
            || ((automatic || interactive)
                && (matches!(provider.settings, ProviderSettings::Torrentrss { .. })
                    || provider
                        .settings
                        .tracker_parts()
                        .is_some_and(|(k, _, _)| !k.searchable())))
        {
            return Err(bad());
        }
        let id = provider.id.to_string();
        let enabled = rss || automatic || interactive;
        if shared && enabled && !provider.enabled {
            return Err(conflict());
        }
        if tx.execute(
            "UPDATE provider_scopes SET enable_rss=?,enable_automatic_search=?,enable_interactive_search=? WHERE provider_id=? AND media_type=?",
            params![i64::from(rss),i64::from(automatic),i64::from(interactive),id,filter.media()],
        ).await? != 1 {
            return Err(conflict());
        }
        Ok(if shared { provider.enabled } else { enabled })
    }
}

pub(crate) async fn update_selected(
    context: Context,
    input: ProviderBulkUpdate,
    flags: IndexerFlags,
    preferences: TransportPreferences,
) -> Result<Json<ProviderBulkResult>> {
    input.selection.validate()?;
    if input
        .selection
        .items
        .iter()
        .any(|item| item.revision == 9007199254740991)
    {
        return Err(bad());
    }
    if (input.changes.enabled.is_none()
        && input.changes.priority.is_none()
        && input.changes.tags.is_none()
        && flags.is_empty()
        && preferences == TransportPreferences::default())
        || input
            .changes
            .priority
            .is_some_and(|p| !(1..=100).contains(&p))
    {
        return Err(bad());
    }
    if let Some(assignment) = &input.changes.tags {
        crate::tags::validate(assignment).map_err(|_| bad())?;
    }
    let conn = context.db.connect().await?;
    let tx = conn
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome=async {
        let providers=selected(&context,&tx,&input.selection,false).await?;
        let mut changes = HealthConfigurationChanges::default();
        for provider in &providers { changes.capture(&tx, &provider.id.to_string(), Some(&provider.settings), None).await?; }
        let mut items=Vec::with_capacity(providers.len());
        for provider in providers {
            context.guard_mounted_bulk(&provider, &input.changes)?;
            let id = provider.id.to_string();
            let filter = input.selection.filter();
            if let Some(assignment) = &input.changes.tags {
                apply_tags(&tx, filter, &id, assignment).await?;
            }
            let enabled = if flags.is_empty() {
                input.changes.enabled.unwrap_or(provider.enabled)
            } else {
                flags.apply(&tx, filter, &provider, context.has_sibling(&provider)).await?
            };
            if tx.execute("UPDATE providers SET enabled=?,priority=?,revision=revision+1 WHERE id=? AND revision=?",params![i64::from(enabled),i64::from(input.changes.priority.unwrap_or(provider.priority)),id.as_str(),provider.revision]).await?!=1 {return Err(conflict());}
            preferences.store(&tx,&id,filter.media()).await?;
            keep_test(&tx,&id,&provider).await?;
            backoff::reconcile(&tx,&id).await?;
            if provider.settings.is_download_client() {
                crate::completed_download_handling::reconcile(&tx,Some(&id),None).await.map_err(|e| Error::Plain(e.0,e.1,"Completed download handling reconciliation failed"))?;
            }
            items.push(read(&tx,&id).await?.0);
        }
        changes.mark(&tx).await?;
        bounded(ProviderBulkResult{items})
    }.await;
    finish(tx, outcome).await
}
pub(crate) async fn delete(
    State(context): State<Context>,
    input: std::result::Result<Json<ProviderSelection>, JsonRejection>,
) -> Result<StatusCode> {
    let input = input.map_err(|_| bad())?.0;
    input.validate()?;
    let conn = context.db.connect().await?;
    let tx = conn
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        let providers = selected(&context, &tx, &input, true).await?;
        let mut changes = HealthConfigurationChanges::default();
        for provider in &providers {
            changes
                .capture(
                    &tx,
                    &provider.id.to_string(),
                    Some(&provider.settings),
                    None,
                )
                .await?;
        }
        for provider in providers {
            if context.has_sibling(&provider) {
                delete_scope(&tx, &provider, input.filter().media()).await?;
                continue;
            }
            release_downloads(&tx, &provider.id.to_string(), None).await?;
            if tx
                .execute(
                    "DELETE FROM providers WHERE id=? AND revision=?",
                    params![provider.id.to_string(), provider.revision],
                )
                .await?
                != 1
            {
                return Err(conflict());
            }
        }
        changes.mark(&tx).await?;
        Ok(StatusCode::NO_CONTENT)
    }
    .await;
    finish(tx, outcome).await
}

/// Mirror provider deletion for rows owned by this domain without deleting the
/// sibling's credentials, scoped tags, release profiles or download bindings.
async fn delete_scope(tx: &Connection, provider: &Provider, media: &str) -> Result<()> {
    let id = provider.id.to_string();
    release_downloads(tx, &id, Some(media)).await?;
    if provider.revision == 9007199254740991
        || tx
            .execute(
                "UPDATE providers SET revision=revision+1 WHERE id=? AND revision=?",
                params![id.as_str(), provider.revision],
            )
            .await?
            != 1
    {
        return Err(conflict());
    }
    // These references belong to the provider, not to the scope's cascading FK.
    for sql in [
        "DELETE FROM rss_schedules WHERE (indexer_id=?1 OR client_id=?1) AND media_type=?2",
        "DELETE FROM download_refresh_schedules WHERE provider_id=?1 AND media_type=?2",
        "DELETE FROM download_processing_policies WHERE provider_id=?1 AND media_type=?2",
        "DELETE FROM download_failure_policies WHERE provider_id=?1 AND media_type=?2",
    ] {
        tx.execute(sql, params![id.as_str(), media]).await?;
    }
    if tx
        .execute(
            "DELETE FROM provider_scopes WHERE provider_id=? AND media_type=?",
            params![id.as_str(), media],
        )
        .await?
        != 1
    {
        return Err(conflict());
    }
    backoff::reconcile(tx, &id).await?;
    crate::completed_download_handling::reconcile(tx, Some(&id), None)
        .await
        .map_err(|e| {
            Error::Plain(
                e.0,
                e.1,
                "Completed download handling reconciliation failed",
            )
        })
}

#[derive(Serialize, ts_rs::TS)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ProviderBatchOutcome {
    Success {
        tested_at: i64,
    },
    Failure {
        code: String,
        message: String,
        retry_after_seconds: Option<u32>,
    },
    Changed,
    Timeout,
}
#[derive(Serialize, ts_rs::TS)]
pub struct ProviderBatchItem {
    pub provider_id: Uuid,
    pub revision: i64,
    pub outcome: ProviderBatchOutcome,
}
#[derive(Serialize, ts_rs::TS)]
pub struct ProviderBatchResult {
    pub items: Vec<ProviderBatchItem>,
}
fn failure(error: Error) -> ProviderBatchOutcome {
    match error {
        Error::Plain(StatusCode::CONFLICT, _, _) => ProviderBatchOutcome::Changed,
        Error::Plain(_, code, message) => ProviderBatchOutcome::Failure {
            code: code.into(),
            message: message.into(),
            retry_after_seconds: None,
        },
        Error::RateLimited(seconds) => ProviderBatchOutcome::Failure {
            code: "rate_limited".into(),
            message: "Provider is rate limited".into(),
            retry_after_seconds: Some(seconds),
        },
    }
}
struct Candidate {
    id: Uuid,
    revision: i64,
    snapshot: Result<(Provider, Option<Credentials>)>,
}
async fn snapshots(context: &Context, filter: ProviderFilter) -> Result<Vec<Candidate>> {
    let conn = context.db.connect().await?;
    let tx = conn.transaction().await?;
    // A shared native indexer may be enabled exclusively on the other mount.
    let mounted_indexer = context.mounted_domain.is_some() && filter.kind == ProviderKind::Indexer;
    let mut rows = tx
        .query(
            "SELECT p.id,p.revision FROM providers p
         JOIN provider_implementations i ON i.implementation=p.implementation
         JOIN provider_scopes s ON s.provider_id=p.id
         WHERE p.enabled=1 AND i.kind=? AND s.media_type=?
           AND (?=0 OR s.enable_rss OR s.enable_automatic_search OR s.enable_interactive_search)
         ORDER BY p.priority,p.name,p.id LIMIT ?",
            params![
                filter.kind.database(),
                filter.media(),
                i64::from(mounted_indexer),
                (MAX_TESTS + 1) as i64
            ],
        )
        .await?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().await? {
        ids.push((row.get::<String>(0)?, row.get::<i64>(1)?));
    }
    if ids.len() > MAX_TESTS {
        tx.rollback().await?;
        return Err(Error::Plain(
            StatusCode::BAD_REQUEST,
            "provider_batch_too_large",
            "At most 32 enabled providers can be tested in one filtered batch",
        ));
    }
    let mut output = Vec::new();
    for (id, revision) in ids {
        let snapshot = match read(&tx, &id).await {
            Ok((provider, bytes)) => {
                unlock(context, &provider, bytes).map(|credentials| (provider, credentials))
            }
            Err(error) => Err(error),
        };
        output.push(Candidate {
            id: Uuid::parse_str(&id).map_err(|_| corrupt())?,
            revision,
            snapshot,
        });
    }
    tx.commit().await?;
    Ok(output)
}
pub(crate) async fn test_all(
    State(context): State<Context>,
    input: std::result::Result<Json<ProviderFilter>, JsonRejection>,
) -> Result<Json<ProviderBatchResult>> {
    let filter = input.map_err(|_| bad())?.0;
    execute_batch(context, filter, Duration::from_secs(BATCH_SECONDS)).await
}
async fn execute_batch(
    context: Context,
    filter: ProviderFilter,
    budget: Duration,
) -> Result<Json<ProviderBatchResult>> {
    let permit = Arc::new(
        BATCH_GATE
            .clone()
            .try_acquire_owned()
            .map_err(|_| http_error(http::HttpError::Busy).0)?,
    );
    let deadline = Instant::now() + budget;
    let candidates = tokio::time::timeout(
        Duration::from_secs(PREFLIGHT_SECONDS),
        snapshots(&context, filter),
    )
    .await
    .map_err(|_| http_error(http::HttpError::Timeout).0)??;
    let mut items = Vec::new();
    let mut pending = VecDeque::new();
    for candidate in candidates {
        let index = items.len();
        let outcome = match candidate.snapshot {
            Ok(snapshot) => {
                pending.push_back((index, snapshot));
                ProviderBatchOutcome::Timeout
            }
            Err(error) => failure(error),
        };
        items.push(ProviderBatchItem {
            provider_id: candidate.id,
            revision: candidate.revision,
            outcome,
        });
    }
    let mut jobs = JoinSet::new();
    let mut indices = BTreeMap::new();
    loop {
        while jobs.len() < TEST_CONCURRENCY && Instant::now() < deadline {
            let Some((index, (provider, credentials))) = pending.pop_front() else {
                break;
            };
            let context = context.clone();
            let permit = permit.clone();
            let task = jobs.spawn(async move {
                let _permit = permit;
                current_revision(&context.db, &provider).await?;
                run_test(&context, provider, credentials).await
            });
            indices.insert(task.id(), index);
        }
        if jobs.is_empty() {
            break;
        }
        match tokio::time::timeout_at(deadline, jobs.join_next_with_id()).await {
            Ok(Some(Ok((id, result)))) => {
                let index = indices.remove(&id).ok_or_else(corrupt)?;
                items[index].outcome = match result {
                    Ok(result)
                        if context.mounted_domain.is_some() && result.0.result.has_warnings() =>
                    {
                        ProviderBatchOutcome::Failure {
                            code: "provider_test_warning".into(),
                            message: "Check the client settings".into(),
                            retry_after_seconds: None,
                        }
                    }
                    Ok(result) => ProviderBatchOutcome::Success {
                        tested_at: result.0.tested_at,
                    },
                    Err(error) => failure(error),
                };
            }
            Ok(Some(Err(error))) => {
                if let Some(index) = indices.remove(&error.id()) {
                    items[index].outcome = failure(corrupt());
                }
            }
            Ok(None) => break,
            Err(_) => {
                jobs.abort_all();
                break;
            }
        }
    }
    // Dropping the set aborts all unfinished work. Each child retains the batch permit until it drops.
    bounded(ProviderBatchResult { items })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exhausted_revision_remains_deletable_and_requests_are_closed() {
        let selection:ProviderSelection=serde_json::from_value(serde_json::json!({"media_type":"tv","kind":"download_client","items":[{"id":Uuid::new_v4(),"revision":9007199254740991_i64}]})).unwrap();
        // Final safe revision cannot be incremented but must remain removable.
        selection.validate().unwrap();
        let malformed = serde_json::json!({"media_type":"tv","kind":"indexer","items":[],"changes":{"enabled":true},"unknown":true});
        assert!(serde_json::from_value::<ProviderBulkUpdate>(malformed).is_err());
    }
    #[tokio::test]
    async fn batch_deadline_and_cancellation_release_children_without_false_observations() {
        let path = std::env::temp_dir().join(format!("hrrdarr-admin-cancel-{}", Uuid::new_v4()));
        std::fs::create_dir(&path).unwrap();
        let db = Arc::new(Database::open_local(path.join("db")).await.unwrap());
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(Semaphore::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback({
            let started = started.clone();
            let release = release.clone();
            move || {
                let started = started.clone();
                let release = release.clone();
                async move {
                    started.notify_one();
                    let permit = release.acquire().await.unwrap();
                    permit.forget();
                    "2.8.3"
                }
            }
        });
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let context = Context {
            mounted_domain: None,
            backoff_started: std::time::Instant::now(),
            selection_cursor: Arc::new(std::sync::Mutex::new([None, None])),
            db: db.clone(),
            key: None,
            transport: Arc::new(http::HttpClient::new()),
            push_host_policy: Arc::new(http::PushHostPolicy::default()),
        };
        let config:ProviderInput=serde_json::from_value(serde_json::json!({"name":"deadline","enabled":true,"priority":1,"settings":{"implementation":"qbittorrent","endpoint":endpoint,"tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":null}})).unwrap();
        let _ = create(State(context.clone()), Ok(Json(config)))
            .await
            .unwrap();
        let filter = ProviderFilter {
            media_type: MediaDomain::Tv,
            kind: ProviderKind::DownloadClient,
        };
        let batch = execute_batch(context.clone(), filter, Duration::from_millis(200))
            .await
            .unwrap();
        assert!(matches!(
            batch.0.items[0].outcome,
            ProviderBatchOutcome::Timeout
        ));
        async fn available() {
            tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if BATCH_GATE.available_permits() == 1 {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
        available().await;
        // Drain the first request notification before proving a second, cancelled batch actually starts.
        let _ = tokio::time::timeout(Duration::from_millis(1), started.notified()).await;
        let task = tokio::spawn(execute_batch(
            context.clone(),
            filter,
            Duration::from_secs(60),
        ));
        tokio::time::timeout(Duration::from_secs(2), started.notified())
            .await
            .unwrap();
        assert!(matches!(
            execute_batch(context.clone(), filter, Duration::from_secs(1)).await,
            Err(Error::Plain(StatusCode::TOO_MANY_REQUESTS, _, _))
        ));
        task.abort();
        assert!(matches!(task.await, Err(error) if error.is_cancelled()));
        available().await;
        let conn = db.connect().await.unwrap();
        assert_eq!(
            conn.query("SELECT count(*) FROM provider_tests", ())
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<i64>(0)
                .unwrap(),
            0
        );
        release.add_permits(8);
        server.abort();
        let _ = server.await;
        drop(conn);
        drop(context);
        drop(db);
        std::fs::remove_dir_all(path).unwrap();
    }
}
