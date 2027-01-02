//! Provider domain scope types, priorities, protocols, and validation helpers.
use super::{Provider, ProviderSettings, Result, corrupt, indexer, required_nullable, selection};
use crate::api::MediaDomain;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub(super) fn enabled_by_default() -> bool {
    true
}

/// Server-owned intent: request payloads cannot select automatic authorization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IndexerOperation {
    Rss,
    Automatic,
    Interactive,
}

pub(crate) fn indexer_operation_enabled(
    provider: &Provider,
    domain: MediaDomain,
    operation: IndexerOperation,
) -> bool {
    if !provider.enabled {
        return false;
    }
    let flags = match (&provider.settings, domain) {
        (
            ProviderSettings::Torznab {
                tv: Some(scope), ..
            }
            | ProviderSettings::Newznab {
                tv: Some(scope), ..
            },
            MediaDomain::Tv,
        ) => (
            scope.enable_rss,
            scope.enable_automatic_search,
            scope.enable_interactive_search,
        ),
        (
            ProviderSettings::Torznab {
                movies: Some(scope),
                ..
            }
            | ProviderSettings::Newznab {
                movies: Some(scope),
                ..
            },
            MediaDomain::Movies,
        ) => (
            scope.enable_rss,
            scope.enable_automatic_search,
            scope.enable_interactive_search,
        ),
        // A plain feed has no search API: only RSS can ever be enabled, whatever else is stored.
        (
            ProviderSettings::Torrentrss {
                tv: Some(scope), ..
            },
            MediaDomain::Tv,
        )
        | (
            ProviderSettings::Torrentrss {
                movies: Some(scope),
                ..
            },
            MediaDomain::Movies,
        ) => (scope.enable_rss, false, false),
        // Tracker scopes carry resolved flags; RSS-only trackers store both search flags as false.
        _ => match (provider.settings.tracker_parts(), domain) {
            (Some((_, Some(scope), _)), MediaDomain::Tv)
            | (Some((_, _, Some(scope))), MediaDomain::Movies) => (
                scope.enable_rss,
                scope.enable_automatic_search.unwrap_or(false),
                scope.enable_interactive_search.unwrap_or(false),
            ),
            _ => return false,
        },
    };
    match operation {
        IndexerOperation::Rss => flags.0,
        IndexerOperation::Automatic => flags.1,
        IndexerOperation::Interactive => flags.2,
    }
}

pub(super) fn request_policy(
    provider: &Provider,
    operation: IndexerOperation,
    request: &indexer::IndexerSearch,
) -> bool {
    let (domain, rss) = match request {
        indexer::IndexerSearch::Rss { media_type, .. } => (*media_type, true),
        indexer::IndexerSearch::Tv { .. } => (MediaDomain::Tv, false),
        indexer::IndexerSearch::Movie { .. } => (MediaDomain::Movies, false),
    };
    rss == (operation == IndexerOperation::Rss)
        && indexer_operation_enabled(provider, domain, operation)
}

#[derive(Clone, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct TvIndexerScope {
    #[serde(default = "enabled_by_default")]
    #[ts(as = "Option<bool>", optional)]
    pub enable_rss: bool,
    #[serde(default = "enabled_by_default")]
    #[ts(as = "Option<bool>", optional)]
    pub enable_automatic_search: bool,
    #[serde(default = "enabled_by_default")]
    #[ts(as = "Option<bool>", optional)]
    pub enable_interactive_search: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub download_client_id: Option<Uuid>,
    pub categories: Vec<u32>,
    pub anime_categories: Vec<u32>,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub anime_standard_format_search: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub minimum_seeders: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub multi_languages: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub fail_downloads: Vec<u32>,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub reject_blocklisted_hashes: bool,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub reject_blocked_extensions: bool,
}
#[derive(Clone, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct MovieIndexerScope {
    #[serde(default = "enabled_by_default")]
    #[ts(as = "Option<bool>", optional)]
    pub enable_rss: bool,
    #[serde(default = "enabled_by_default")]
    #[ts(as = "Option<bool>", optional)]
    pub enable_automatic_search: bool,
    #[serde(default = "enabled_by_default")]
    #[ts(as = "Option<bool>", optional)]
    pub enable_interactive_search: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub download_client_id: Option<Uuid>,
    pub categories: Vec<u32>,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub remove_year: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub minimum_seeders: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub required_flags: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub multi_languages: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub fail_downloads: Vec<u32>,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub reject_blocklisted_hashes: bool,
}
// A generic feed scope. Feeds carry no capability list, so scope presence is the domain opt-in.
// There are deliberately no search flags: sending one is rejected as an unknown field.
#[derive(Clone, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct FeedScope {
    #[serde(default = "enabled_by_default")]
    #[ts(as = "Option<bool>", optional)]
    pub enable_rss: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub download_client_id: Option<Uuid>,
    // Releases that report fewer seeders are skipped; releases that report none are kept.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub minimum_seeders: Option<u32>,
    // Older callers and already stored feeds accepted unknown sizes.
    #[serde(default = "enabled_by_default")]
    #[ts(as = "Option<bool>", optional)]
    pub allow_zero_size: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub parse_seeders_in_description: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub size_element_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub required_flags: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub multi_languages: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub fail_downloads: Vec<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub reject_blocklisted_hashes: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub reject_blocked_extensions: bool,
}
impl FeedScope {
    pub fn valid_size_element_name(value: &str) -> bool {
        valid_size_element_name(value)
    }
}
pub(super) fn valid_size_element_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}
pub(crate) const MAX_MINIMUM_SEEDERS: u32 = 1_000_000;
/// A tracker scope (`nyaa`, `fanzub`, `iptorrents`, `torrentleech`, `broadcasthenet`, `filelist`,
/// `hdbits`, `passthepopcorn`, `torrentpotato`). Scope presence is the domain opt-in. Search flags
/// default to the tracker's capability (searchable trackers: on; RSS-only trackers: off) and an RSS-only
/// tracker rejects an explicit `true`. Responses always carry the resolved booleans.
#[derive(Clone, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct TrackerScope {
    #[serde(default = "enabled_by_default")]
    #[ts(as = "Option<bool>", optional)]
    pub enable_rss: bool,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub enable_automatic_search: Option<bool>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub enable_interactive_search: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub download_client_id: Option<Uuid>,
    // Releases that report fewer seeders are skipped; releases that report none are kept.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub minimum_seeders: Option<u32>,
    // Tracker-native categories. Defaults apply when both lists are empty;
    // FileList TV with only anime categories explicitly omits standard episodes.
    #[serde(default)]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub categories: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub anime_categories: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub codecs: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub mediums: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub required_flags: Vec<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub anime_standard_format_search: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub multi_languages: Vec<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u32>>", optional)]
    pub fail_downloads: Vec<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub reject_blocklisted_hashes: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub reject_blocked_extensions: bool,
}
/// The tracker implementations of the indexer-breadth family, in registry order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrackerKind {
    Nyaa,
    Fanzub,
    Iptorrents,
    Torrentleech,
    Broadcasthenet,
    Filelist,
    Hdbits,
    Passthepopcorn,
    Torrentpotato,
}
impl TrackerKind {
    pub(crate) const ALL: [Self; 9] = [
        Self::Nyaa,
        Self::Fanzub,
        Self::Iptorrents,
        Self::Torrentleech,
        Self::Broadcasthenet,
        Self::Filelist,
        Self::Hdbits,
        Self::Passthepopcorn,
        Self::Torrentpotato,
    ];
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Nyaa => "nyaa",
            Self::Fanzub => "fanzub",
            Self::Iptorrents => "iptorrents",
            Self::Torrentleech => "torrentleech",
            Self::Broadcasthenet => "broadcasthenet",
            Self::Filelist => "filelist",
            Self::Hdbits => "hdbits",
            Self::Passthepopcorn => "passthepopcorn",
            Self::Torrentpotato => "torrentpotato",
        }
    }
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }
    /// Whether the tracker answers tvsearch/movie searches (an RSS-only feed does not).
    pub(crate) fn searchable(self) -> bool {
        !matches!(self, Self::Iptorrents | Self::Torrentleech)
    }
    /// Domains the tracker serves: (TV, movies).
    pub(crate) fn domains(self) -> (bool, bool) {
        match self {
            Self::Fanzub | Self::Torrentleech | Self::Broadcasthenet => (true, false),
            Self::Passthepopcorn | Self::Torrentpotato => (false, true),
            _ => (true, true),
        }
    }
    /// Whether scopes may select tracker-native category ids.
    pub(crate) fn categorised(self) -> bool {
        matches!(self, Self::Filelist | Self::Hdbits)
    }
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum DownloadInitialState {
    #[default]
    Started,
    Stopped,
    Forced,
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum DownloadContentLayout {
    #[default]
    Default,
    Original,
    Subfolder,
}
#[derive(Clone, Default, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct DownloadScope {
    pub category: String,
    #[serde(deserialize_with = "required_nullable")]
    pub imported_category: Option<String>,
    pub recent_priority: i8,
    pub older_priority: i8,
    #[serde(default)]
    #[ts(as = "Option<DownloadInitialState>", optional)]
    pub initial_state: DownloadInitialState,
    #[serde(default)]
    #[ts(as = "Option<DownloadContentLayout>", optional)]
    pub content_layout: DownloadContentLayout,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub sequential_order: bool,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub first_last_first: bool,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub add_tags: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub use_inactive_seeding_time: bool,
    #[serde(
        default,
        deserialize_with = "selection::tags_input",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional, as = "Option<Vec<i64>>")]
    pub tags: Option<Vec<i64>>,
}
/// SABnzbd job priority. Wire values are the documented `priority` API parameter integers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum UsenetPriority {
    /// The category's configured priority (wire -100).
    #[default]
    Default,
    Paused,
    Low,
    Normal,
    High,
    Force,
}
impl UsenetPriority {
    pub(crate) fn wire(self) -> i64 {
        match self {
            Self::Default => -100,
            Self::Paused => -2,
            Self::Low => -1,
            Self::Normal => 0,
            Self::High => 1,
            Self::Force => 2,
        }
    }
    pub(super) fn stored(value: i64) -> Result<Self> {
        Ok(match value {
            -100 => Self::Default,
            -2 => Self::Paused,
            -1 => Self::Low,
            0 => Self::Normal,
            1 => Self::High,
            2 => Self::Force,
            _ => return Err(corrupt()),
        })
    }
}
/// One media domain of a usenet client. The category isolates TV from movies on a shared client.
#[derive(Clone, Default, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct UsenetScope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub directory: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub upload_nzb: bool,
    pub category: String,
    #[serde(default)]
    #[ts(as = "Option<UsenetPriority>", optional)]
    pub recent_priority: UsenetPriority,
    #[serde(default)]
    #[ts(as = "Option<UsenetPriority>", optional)]
    pub older_priority: UsenetPriority,
    #[serde(
        default,
        deserialize_with = "selection::tags_input",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional, as = "Option<Vec<i64>>")]
    pub tags: Option<Vec<i64>>,
}
/// NZBGet job priority. Wire values are NZBGet's own integer priorities.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum NzbgetPriority {
    VeryLow,
    Low,
    #[default]
    Normal,
    High,
    VeryHigh,
    Force,
}
impl NzbgetPriority {
    pub(crate) fn wire(self) -> i64 {
        match self {
            Self::VeryLow => -100,
            Self::Low => -50,
            Self::Normal => 0,
            Self::High => 50,
            Self::VeryHigh => 100,
            Self::Force => 900,
        }
    }
    /// Storage code: the scope table's priority CHECK predates NZBGet (see migration 0064).
    pub(super) fn code(self) -> i64 {
        match self {
            Self::VeryLow => -100,
            Self::Low => -1,
            Self::Normal => 0,
            Self::High => 1,
            Self::VeryHigh => 2,
            Self::Force => -2,
        }
    }
    pub(super) fn stored(value: i64) -> Result<Self> {
        Ok(match value {
            -100 => Self::VeryLow,
            -1 => Self::Low,
            0 => Self::Normal,
            1 => Self::High,
            2 => Self::VeryHigh,
            -2 => Self::Force,
            _ => return Err(corrupt()),
        })
    }
}
/// One media domain of an NZBGet client. The category isolates TV from movies on a shared client.
#[derive(Clone, Default, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct NzbgetScope {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub upload_nzb: bool,
    pub category: String,
    #[serde(default)]
    #[ts(as = "Option<NzbgetPriority>", optional)]
    pub recent_priority: NzbgetPriority,
    #[serde(default)]
    #[ts(as = "Option<NzbgetPriority>", optional)]
    pub older_priority: NzbgetPriority,
    /// The job is added paused and must be resumed in NZBGet.
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub add_paused: bool,
    #[serde(
        default,
        deserialize_with = "selection::tags_input",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional, as = "Option<Vec<i64>>")]
    pub tags: Option<Vec<i64>>,
}
/// Queue placement or rTorrent priority for a new torrent; `first` moves it to the top of the queue
/// (or sets High priority in rTorrent). `very_low` and `low` are valid only for rTorrent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum TorrentQueuePriority {
    #[default]
    Last,
    First,
    VeryLow,
    Low,
}
impl TorrentQueuePriority {
    pub(crate) fn wire(self) -> i64 {
        match self {
            Self::Last => 0,
            Self::First => 1,
            Self::VeryLow => -2,
            Self::Low => -1,
        }
    }
    pub(super) fn stored(value: i64) -> Result<Self> {
        match value {
            0 => Ok(Self::Last),
            1 => Ok(Self::First),
            -2 => Ok(Self::VeryLow),
            -1 => Ok(Self::Low),
            _ => Err(corrupt()),
        }
    }
}
/// One media domain of a label-isolated torrent client (Deluge and similar). The label isolates
/// TV from movies on a shared client; labels compare case-insensitively.
#[derive(Clone, Default, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct TorrentLabelScope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub imported_category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub completed_directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub utorrent_initial_state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub seed_ratio_percent: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub extra_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub extra_imported_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<u8>>", optional)]
    pub additional_tags: Vec<u8>,
    pub category: String,
    #[serde(default)]
    #[ts(as = "Option<TorrentQueuePriority>", optional)]
    pub recent_priority: TorrentQueuePriority,
    #[serde(default)]
    #[ts(as = "Option<TorrentQueuePriority>", optional)]
    pub older_priority: TorrentQueuePriority,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub add_paused: bool,
    #[serde(
        default,
        deserialize_with = "selection::tags_input",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional, as = "Option<Vec<i64>>")]
    pub tags: Option<Vec<i64>>,
}
/// Label rules shared by the label clients: lowercase letters, digits and `_ . -` (Deluge's
/// Label plugin rejects anything else), so one name works across the family.
pub(super) fn valid_torrent_label(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}
/// Where one domain's torrents are placed on a shared Transmission client and how they are
/// recognised again.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
#[serde(tag = "strategy", rename_all = "snake_case", deny_unknown_fields)]
pub enum TorrentPlacement {
    /// A subfolder of the client's download directory, also applied as a torrent label when the
    /// server supports labels (Transmission 4.0+).
    Category { category: String },
    /// An absolute remote download directory; ownership is by directory only.
    Directory { directory: String },
}
/// One media domain of a Transmission client.
#[derive(Clone, Deserialize, Serialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct TransmissionScope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub imported_category: Option<String>,
    pub placement: TorrentPlacement,
    #[serde(default)]
    #[ts(as = "Option<TorrentQueuePriority>", optional)]
    pub recent_priority: TorrentQueuePriority,
    #[serde(default)]
    #[ts(as = "Option<TorrentQueuePriority>", optional)]
    pub older_priority: TorrentQueuePriority,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub add_paused: bool,
    #[serde(
        default,
        deserialize_with = "selection::tags_input",
        skip_serializing_if = "Option::is_none"
    )]
    #[ts(optional, as = "Option<Vec<i64>>")]
    pub tags: Option<Vec<i64>>,
}
/// Transmission category: a single path segment that is also a label (no separators or commas).
pub(super) fn valid_torrent_category(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}
/// Absolute remote directory in canonical form: POSIX `/...` or drive `X:/...`/`X:\...`, with no
/// empty, `.` or `..` segments and no trailing separator. A bare root is rejected.
pub(super) fn valid_remote_directory(value: &str) -> bool {
    let bytes = value.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\');
    let rest = if drive {
        &value[3..]
    } else if let Some(rest) = value.strip_prefix('/') {
        rest
    } else {
        return false;
    };
    value.len() <= 1024
        && !rest.is_empty()
        && !value.chars().any(char::is_control)
        && !rest.contains(':')
        && rest
            .split(['/', '\\'])
            .all(|part| !part.is_empty() && part != "." && part != "..")
}
/// Release transport shared by an indexer and the clients that may receive its releases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Protocol {
    Torrent,
    Usenet,
}
/// Implementations on the shared label-torrent engine, in registry order.
pub(crate) const LABEL_IMPLEMENTATIONS: [&str; 10] = [
    "deluge",
    "rtorrent",
    "utorrent",
    "aria2",
    "flood",
    "downloadstation",
    "rqbit",
    "freebox",
    "hadouken",
    "tribler",
];
impl Protocol {
    pub(crate) fn of_implementation(implementation: &str) -> Option<Self> {
        match implementation {
            "torrentblackhole" | "torznab" | "torrentrss" | "qbittorrent" | "transmission"
            | "vuze" => Some(Self::Torrent),
            label if LABEL_IMPLEMENTATIONS.contains(&label) => Some(Self::Torrent),
            "usenetblackhole"
            | "pneumatic"
            | "newznab"
            | "sabnzbd"
            | "nzbvortex"
            | "usenetdownloadstation"
            | "nzbget"
            | "fanzub" => Some(Self::Usenet),
            tracker if TrackerKind::from_name(tracker).is_some() => Some(Self::Torrent),
            _ => None,
        }
    }
}
