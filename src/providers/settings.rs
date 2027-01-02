//! Unified `ProviderSettings` enum and implementation/scope projections.
use super::{
    DownloadScope, FeedScope, MovieIndexerScope, NzbgetScope, Protocol, TorrentLabelScope,
    TrackerKind, TrackerScope, TransmissionScope, TvIndexerScope, UsenetScope, blackhole,
    required_nullable, tribler,
};
use crate::api::MediaDomain;
use serde::{Deserialize, Serialize};

#[derive(Clone, Deserialize, Serialize, ts_rs::TS)]
#[serde(tag = "implementation", rename_all = "lowercase", deny_unknown_fields)]
pub enum ProviderSettings {
    TorrentBlackhole {
        handoff_folder: String,
        watch_folder: String,
        save_magnet_files: bool,
        #[serde(default = "blackhole::default_magnet_extension")]
        #[ts(as = "Option<String>", optional)]
        magnet_file_extension: String,
        #[serde(default = "blackhole::default_read_only")]
        #[ts(as = "Option<bool>", optional)]
        read_only: bool,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<UsenetScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<UsenetScope>,
    },
    UsenetBlackhole {
        handoff_folder: String,
        watch_folder: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<UsenetScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<UsenetScope>,
    },
    Pneumatic {
        handoff_folder: String,
        watch_folder: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<UsenetScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<UsenetScope>,
    },
    Torznab {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TvIndexerScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<MovieIndexerScope>,
    },
    Newznab {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TvIndexerScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<MovieIndexerScope>,
    },
    Qbittorrent {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<DownloadScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<DownloadScope>,
    },
    /// Endpoint is the SABnzbd base URL (scheme, host, port and URL base); the API is `<endpoint>/api`.
    Sabnzbd {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<UsenetScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<UsenetScope>,
    },
    /// DSM web base. Usenet categories are distinct subfolders.
    UsenetDownloadStation {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<UsenetScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<UsenetScope>,
    },
    /// NZBVortex base URL. The client appends /api.
    NzbVortex {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<UsenetScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<UsenetScope>,
    },
    /// Endpoint is the NZBGet base URL (scheme, host, port and URL base); the API is
    /// `<endpoint>/jsonrpc`.
    Nzbget {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<NzbgetScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<NzbgetScope>,
    },
    /// Endpoint is the Transmission web base: scheme (SSL), host, port and URL base (default
    /// `/transmission`); the RPC is `<endpoint>/rpc`.
    Transmission {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TransmissionScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TransmissionScope>,
    },
    /// Vuze with the Transmission-compatible RPC plugin. Placement always uses paths.
    Vuze {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TransmissionScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TransmissionScope>,
    },
    /// Endpoint is the Nyaa site base (for example `https://nyaa.si/`); the RSS feed and its search
    /// are `<endpoint>?page=rss`. Optional feed parameters (for example `c`, `f`) are write-only.
    Nyaa {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TrackerScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TrackerScope>,
    },
    /// Fanzub is a Usenet (NZB) indexer; endpoint is its RSS URL (for example `https://fanzub.com/rss`).
    /// TV only.
    Fanzub {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TrackerScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TrackerScope>,
    },
    /// Endpoint is the IPTorrents RSS path (for example `https://iptorrents.com/t.rss`); the account id,
    /// passkey and category selectors are write-only feed parameters. RSS only.
    Iptorrents {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TrackerScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TrackerScope>,
    },
    /// Endpoint is the Torrentleech RSS host (for example `https://rss.torrentleech.org`); the RSS key is
    /// the write-only API key appended as a path segment. TV only, RSS only.
    Torrentleech {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TrackerScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TrackerScope>,
    },
    /// Endpoint is the BroadcastheNet JSON-RPC URL (for example `https://api.broadcasthe.net/`). The
    /// write-only API key is the first RPC parameter. TV only.
    Broadcasthenet {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TrackerScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TrackerScope>,
    },
    /// Endpoint is the FileList API URL (for example `https://filelist.io/api.php`). The username and
    /// passkey are write-only credentials sent as HTTP basic authentication.
    Filelist {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TrackerScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TrackerScope>,
    },
    /// Endpoint is the HDBits API URL (for example `https://hdbits.org/api/torrents`). The username and
    /// passkey are write-only credentials sent in the JSON request body.
    Hdbits {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TrackerScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TrackerScope>,
    },
    /// Endpoint is the PassThePopcorn torrent search URL (for example
    /// `https://passthepopcorn.me/torrents.php`). The API user and API key are write-only credentials
    /// sent as request headers. Movies only.
    Passthepopcorn {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TrackerScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TrackerScope>,
    },
    /// Endpoint is the TorrentPotato JSON URL. The user and passkey are write-only credentials sent as
    /// query parameters. Movies only.
    Torrentpotato {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TrackerScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TrackerScope>,
    },
    /// Endpoint is the Deluge Web UI base URL (the JSON-RPC API is `<endpoint>/json`). The
    /// credential is the Web UI password. Requires the Label plugin.
    Deluge {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TorrentLabelScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TorrentLabelScope>,
    },
    /// Endpoint is the rTorrent XML-RPC URL (for example an nginx or ruTorrent `/RPC2` mount).
    /// Optional HTTP basic credentials. Torrents are labelled with `d.custom1`.
    Rtorrent {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TorrentLabelScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TorrentLabelScope>,
    },
    /// Endpoint is the uTorrent Web UI base (for example `http://host:8080/gui`). Basic
    /// credentials are required; torrents are labelled with uTorrent labels.
    Utorrent {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TorrentLabelScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TorrentLabelScope>,
    },
    /// Endpoint is the aria2 JSON-RPC URL (usually `http://host:6800/jsonrpc`). The optional RPC
    /// secret is an API-key credential. A domain is the subfolder `<default dir>/<label>`.
    Aria2 {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TorrentLabelScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TorrentLabelScope>,
    },
    /// Endpoint is the Flood base URL (for example `http://host:3000`). Optional basic credentials
    /// are the Flood user name and password; torrents are labelled with Flood tags.
    Flood {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TorrentLabelScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TorrentLabelScope>,
    },
    /// Endpoint is the Synology DSM base URL (for example `https://nas.example:5001`). Basic
    /// credentials are required; a domain is the destination folder `<default>/<label>/<hash>`.
    Downloadstation {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TorrentLabelScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TorrentLabelScope>,
    },
    /// Freebox OS API root. An explicit directory replaces category placement.
    Freebox {
        endpoint: String,
        #[serde(default)]
        directory: Option<String>,
        #[serde(default)]
        tv: Option<TorrentLabelScope>,
        #[serde(default)]
        movies: Option<TorrentLabelScope>,
    },
    /// Hadouken base URL, excluding /api.
    Hadouken {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TorrentLabelScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TorrentLabelScope>,
    },
    /// Tribler base URL, excluding /api.
    Tribler {
        endpoint: String,
        #[serde(default = "tribler::default_hops")]
        anonymity_level: i32,
        #[serde(default = "tribler::default_safe_seeding")]
        safe_seeding: bool,
        #[serde(default)]
        directory: Option<String>,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TorrentLabelScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TorrentLabelScope>,
    },
    /// RQBit API base and an optional dedicated absolute output root.
    Rqbit {
        endpoint: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        download_root: Option<String>,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<TorrentLabelScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<TorrentLabelScope>,
    },
    Torrentrss {
        endpoint: String,
        #[serde(deserialize_with = "required_nullable")]
        tv: Option<FeedScope>,
        #[serde(deserialize_with = "required_nullable")]
        movies: Option<FeedScope>,
    },
}
impl ProviderSettings {
    /// Clients whose API always signs in. The provider form mirrors this list.
    pub(crate) fn requires_credentials(&self) -> bool {
        matches!(
            self,
            Self::Deluge { .. }
                | Self::Utorrent { .. }
                | Self::Downloadstation { .. }
                | Self::UsenetDownloadStation { .. }
                | Self::Freebox { .. }
                | Self::Hadouken { .. }
                | Self::Tribler { .. }
                | Self::NzbVortex { .. }
        )
    }
    pub(crate) fn is_blackhole(&self) -> bool {
        matches!(
            self,
            Self::TorrentBlackhole { .. } | Self::UsenetBlackhole { .. } | Self::Pneumatic { .. }
        )
    }

    pub(super) fn implementation(&self) -> &'static str {
        match self {
            Self::Torznab { .. } => "torznab",
            Self::Newznab { .. } => "newznab",
            Self::Qbittorrent { .. } => "qbittorrent",
            Self::TorrentBlackhole { .. } => "torrentblackhole",
            Self::UsenetBlackhole { .. } => "usenetblackhole",
            Self::Pneumatic { .. } => "pneumatic",
            Self::NzbVortex { .. } => "nzbvortex",
            Self::UsenetDownloadStation { .. } => "usenetdownloadstation",
            Self::Sabnzbd { .. } => "sabnzbd",
            Self::Nzbget { .. } => "nzbget",
            Self::Vuze { .. } => "vuze",
            Self::Transmission { .. } => "transmission",
            Self::Nyaa { .. } => "nyaa",
            Self::Fanzub { .. } => "fanzub",
            Self::Iptorrents { .. } => "iptorrents",
            Self::Torrentleech { .. } => "torrentleech",
            Self::Broadcasthenet { .. } => "broadcasthenet",
            Self::Filelist { .. } => "filelist",
            Self::Hdbits { .. } => "hdbits",
            Self::Passthepopcorn { .. } => "passthepopcorn",
            Self::Torrentpotato { .. } => "torrentpotato",
            Self::Deluge { .. } => "deluge",
            Self::Rtorrent { .. } => "rtorrent",
            Self::Utorrent { .. } => "utorrent",
            Self::Aria2 { .. } => "aria2",
            Self::Flood { .. } => "flood",
            Self::Downloadstation { .. } => "downloadstation",
            Self::Freebox { .. } => "freebox",
            Self::Hadouken { .. } => "hadouken",
            Self::Tribler { .. } => "tribler",
            Self::Rqbit { .. } => "rqbit",
            Self::Torrentrss { .. } => "torrentrss",
        }
    }
    pub(super) fn endpoint(&self) -> &str {
        match self {
            Self::TorrentBlackhole { handoff_folder, .. }
            | Self::UsenetBlackhole { handoff_folder, .. }
            | Self::Pneumatic { handoff_folder, .. } => handoff_folder,

            Self::Torznab { endpoint, .. }
            | Self::Newznab { endpoint, .. }
            | Self::Qbittorrent { endpoint, .. }
            | Self::Sabnzbd { endpoint, .. }
            | Self::UsenetDownloadStation { endpoint, .. }
            | Self::NzbVortex { endpoint, .. }
            | Self::Nzbget { endpoint, .. }
            | Self::Transmission { endpoint, .. }
            | Self::Vuze { endpoint, .. }
            | Self::Nyaa { endpoint, .. }
            | Self::Fanzub { endpoint, .. }
            | Self::Iptorrents { endpoint, .. }
            | Self::Torrentleech { endpoint, .. }
            | Self::Broadcasthenet { endpoint, .. }
            | Self::Filelist { endpoint, .. }
            | Self::Hdbits { endpoint, .. }
            | Self::Passthepopcorn { endpoint, .. }
            | Self::Torrentpotato { endpoint, .. }
            | Self::Deluge { endpoint, .. }
            | Self::Rtorrent { endpoint, .. }
            | Self::Downloadstation { endpoint, .. }
            | Self::Freebox { endpoint, .. }
            | Self::Hadouken { endpoint, .. }
            | Self::Tribler { endpoint, .. }
            | Self::Rqbit { endpoint, .. }
            | Self::Flood { endpoint, .. }
            | Self::Aria2 { endpoint, .. }
            | Self::Utorrent { endpoint, .. }
            | Self::Torrentrss { endpoint, .. } => endpoint,
        }
    }
    pub(crate) fn protocol(&self) -> Protocol {
        match self {
            Self::Torznab { .. }
            | Self::Torrentrss { .. }
            | Self::Nyaa { .. }
            | Self::Iptorrents { .. }
            | Self::Torrentleech { .. }
            | Self::Broadcasthenet { .. }
            | Self::Filelist { .. }
            | Self::Hdbits { .. }
            | Self::Passthepopcorn { .. }
            | Self::Torrentpotato { .. }
            | Self::Qbittorrent { .. }
            | Self::Transmission { .. }
            | Self::Vuze { .. }
            | Self::Deluge { .. }
            | Self::Rtorrent { .. }
            | Self::Downloadstation { .. }
            | Self::TorrentBlackhole { .. }
            | Self::Freebox { .. }
            | Self::Hadouken { .. }
            | Self::Tribler { .. }
            | Self::Rqbit { .. }
            | Self::Flood { .. }
            | Self::Aria2 { .. }
            | Self::Utorrent { .. } => Protocol::Torrent,
            Self::Newznab { .. }
            | Self::Fanzub { .. }
            | Self::Sabnzbd { .. }
            | Self::UsenetDownloadStation { .. }
            | Self::UsenetBlackhole { .. }
            | Self::Pneumatic { .. }
            | Self::NzbVortex { .. }
            | Self::Nzbget { .. } => Protocol::Usenet,
        }
    }
    pub(crate) fn is_download_client(&self) -> bool {
        matches!(
            self,
            Self::Qbittorrent { .. }
                | Self::Sabnzbd { .. }
                | Self::UsenetDownloadStation { .. }
                | Self::NzbVortex { .. }
                | Self::Nzbget { .. }
                | Self::Transmission { .. }
                | Self::Vuze { .. }
        ) || self.is_blackhole()
            || self.is_label_torrent()
    }
    /// The tracker kind and its TV/movie scopes (one arm per tracker of the indexer-breadth family).
    pub(crate) fn tracker_parts(
        &self,
    ) -> Option<(TrackerKind, &Option<TrackerScope>, &Option<TrackerScope>)> {
        Some(match self {
            Self::Nyaa { tv, movies, .. } => (TrackerKind::Nyaa, tv, movies),
            Self::Fanzub { tv, movies, .. } => (TrackerKind::Fanzub, tv, movies),
            Self::Iptorrents { tv, movies, .. } => (TrackerKind::Iptorrents, tv, movies),
            Self::Torrentleech { tv, movies, .. } => (TrackerKind::Torrentleech, tv, movies),
            Self::Broadcasthenet { tv, movies, .. } => (TrackerKind::Broadcasthenet, tv, movies),
            Self::Filelist { tv, movies, .. } => (TrackerKind::Filelist, tv, movies),
            Self::Hdbits { tv, movies, .. } => (TrackerKind::Hdbits, tv, movies),
            Self::Passthepopcorn { tv, movies, .. } => (TrackerKind::Passthepopcorn, tv, movies),
            Self::Torrentpotato { tv, movies, .. } => (TrackerKind::Torrentpotato, tv, movies),
            _ => return None,
        })
    }
    /// A tracker by registry name.
    pub(crate) fn from_tracker_parts(
        kind: TrackerKind,
        endpoint: String,
        tv: Option<TrackerScope>,
        movies: Option<TrackerScope>,
    ) -> Self {
        match kind {
            TrackerKind::Nyaa => Self::Nyaa {
                endpoint,
                tv,
                movies,
            },
            TrackerKind::Fanzub => Self::Fanzub {
                endpoint,
                tv,
                movies,
            },
            TrackerKind::Iptorrents => Self::Iptorrents {
                endpoint,
                tv,
                movies,
            },
            TrackerKind::Torrentleech => Self::Torrentleech {
                endpoint,
                tv,
                movies,
            },
            TrackerKind::Broadcasthenet => Self::Broadcasthenet {
                endpoint,
                tv,
                movies,
            },
            TrackerKind::Filelist => Self::Filelist {
                endpoint,
                tv,
                movies,
            },
            TrackerKind::Hdbits => Self::Hdbits {
                endpoint,
                tv,
                movies,
            },
            TrackerKind::Passthepopcorn => Self::Passthepopcorn {
                endpoint,
                tv,
                movies,
            },
            TrackerKind::Torrentpotato => Self::Torrentpotato {
                endpoint,
                tv,
                movies,
            },
        }
    }
    /// A generic feed or a tracker: an indexer without a capability document.
    pub(crate) fn is_feed_like(&self) -> bool {
        matches!(self, Self::Torrentrss { .. }) || self.tracker_parts().is_some()
    }
    /// Download client bindings `(tv, movies)` for any indexer implementation.
    pub(crate) fn indexer_client_bindings(&self) -> (Option<uuid::Uuid>, Option<uuid::Uuid>) {
        match self {
            Self::Torznab { tv, movies, .. } | Self::Newznab { tv, movies, .. } => (
                tv.as_ref().and_then(|s| s.download_client_id),
                movies.as_ref().and_then(|s| s.download_client_id),
            ),
            Self::Torrentrss { tv, movies, .. } => (
                tv.as_ref().and_then(|s| s.download_client_id),
                movies.as_ref().and_then(|s| s.download_client_id),
            ),
            _ => match self.tracker_parts() {
                Some((_, tv, movies)) => (
                    tv.as_ref().and_then(|s| s.download_client_id),
                    movies.as_ref().and_then(|s| s.download_client_id),
                ),
                None => (None, None),
            },
        }
    }
    /// Configured media domains `(tv, movies)` for any indexer implementation.
    pub(crate) fn indexer_domains(&self) -> (bool, bool) {
        match self {
            Self::Torznab { tv, movies, .. } | Self::Newznab { tv, movies, .. } => {
                (tv.is_some(), movies.is_some())
            }
            Self::Torrentrss { tv, movies, .. } => (tv.is_some(), movies.is_some()),
            _ => match self.tracker_parts() {
                Some((_, tv, movies)) => (tv.is_some(), movies.is_some()),
                None => (false, false),
            },
        }
    }
    /// Apply a download-client binding to the configured scope(s) of any indexer.
    pub(crate) fn set_indexer_download_client_id(&mut self, id: Option<uuid::Uuid>) -> bool {
        match self {
            Self::Torznab { tv, movies, .. } | Self::Newznab { tv, movies, .. } => {
                if let Some(scope) = tv {
                    scope.download_client_id = id;
                }
                if let Some(scope) = movies {
                    scope.download_client_id = id;
                }
                true
            }
            Self::Torrentrss { tv, movies, .. } => {
                if let Some(scope) = tv {
                    scope.download_client_id = id;
                }
                if let Some(scope) = movies {
                    scope.download_client_id = id;
                }
                true
            }
            Self::Nyaa { tv, movies, .. }
            | Self::Fanzub { tv, movies, .. }
            | Self::Iptorrents { tv, movies, .. }
            | Self::Torrentleech { tv, movies, .. }
            | Self::Broadcasthenet { tv, movies, .. }
            | Self::Filelist { tv, movies, .. }
            | Self::Hdbits { tv, movies, .. }
            | Self::Passthepopcorn { tv, movies, .. }
            | Self::Torrentpotato { tv, movies, .. } => {
                if let Some(scope) = tv {
                    scope.download_client_id = id;
                }
                if let Some(scope) = movies {
                    scope.download_client_id = id;
                }
                true
            }
            _ => false,
        }
    }
    /// The TV and movie scopes of a label-torrent client (one arm per client of the family).
    pub(super) fn label_pair(
        &self,
    ) -> Option<(&Option<TorrentLabelScope>, &Option<TorrentLabelScope>)> {
        match self {
            Self::Deluge { tv, movies, .. }
            | Self::Rtorrent { tv, movies, .. }
            | Self::Downloadstation { tv, movies, .. }
            | Self::Freebox { tv, movies, .. }
            | Self::Hadouken { tv, movies, .. }
            | Self::Tribler { tv, movies, .. }
            | Self::Rqbit { tv, movies, .. }
            | Self::Flood { tv, movies, .. }
            | Self::Aria2 { tv, movies, .. }
            | Self::Utorrent { tv, movies, .. } => Some((tv, movies)),
            _ => None,
        }
    }
    /// A label-torrent client by registry name (one arm per client of the family).
    pub(crate) fn from_label_parts(
        implementation: &str,
        endpoint: String,
        tv: Option<TorrentLabelScope>,
        movies: Option<TorrentLabelScope>,
    ) -> Option<Self> {
        Some(match implementation {
            "deluge" => Self::Deluge {
                endpoint,
                tv,
                movies,
            },
            "rtorrent" => Self::Rtorrent {
                endpoint,
                tv,
                movies,
            },
            "utorrent" => Self::Utorrent {
                endpoint,
                tv,
                movies,
            },
            "aria2" => Self::Aria2 {
                endpoint,
                tv,
                movies,
            },
            "flood" => Self::Flood {
                endpoint,
                tv,
                movies,
            },
            "downloadstation" => Self::Downloadstation {
                endpoint,
                tv,
                movies,
            },
            "hadouken" => Self::Hadouken {
                endpoint,
                tv,
                movies,
            },
            _ => return None,
        })
    }
    /// The same client with other label scopes (one arm per client of the family).
    pub(super) fn relabelled(
        &self,
        tv: Option<TorrentLabelScope>,
        movies: Option<TorrentLabelScope>,
    ) -> Option<Self> {
        match self {
            Self::Deluge { endpoint, .. } => Some(Self::Deluge {
                endpoint: endpoint.clone(),
                tv,
                movies,
            }),
            Self::Rtorrent { endpoint, .. } => Some(Self::Rtorrent {
                endpoint: endpoint.clone(),
                tv,
                movies,
            }),
            Self::Utorrent { endpoint, .. } => Some(Self::Utorrent {
                endpoint: endpoint.clone(),
                tv,
                movies,
            }),
            Self::Aria2 { endpoint, .. } => Some(Self::Aria2 {
                endpoint: endpoint.clone(),
                tv,
                movies,
            }),
            Self::Flood { endpoint, .. } => Some(Self::Flood {
                endpoint: endpoint.clone(),
                tv,
                movies,
            }),
            Self::Rqbit {
                endpoint,
                download_root,
                ..
            } => Some(Self::Rqbit {
                endpoint: endpoint.clone(),
                download_root: download_root.clone(),
                tv,
                movies,
            }),
            Self::Downloadstation { endpoint, .. } => Some(Self::Downloadstation {
                endpoint: endpoint.clone(),
                tv,
                movies,
            }),
            Self::Freebox {
                endpoint,
                directory,
                ..
            } => Some(Self::Freebox {
                endpoint: endpoint.clone(),
                directory: directory.clone(),
                tv,
                movies,
            }),
            Self::Hadouken { endpoint, .. } => Some(Self::Hadouken {
                endpoint: endpoint.clone(),
                tv,
                movies,
            }),
            Self::Tribler {
                endpoint,
                anonymity_level,
                safe_seeding,
                directory,
                ..
            } => Some(Self::Tribler {
                endpoint: endpoint.clone(),
                anonymity_level: *anonymity_level,
                safe_seeding: *safe_seeding,
                directory: directory.clone(),
                tv,
                movies,
            }),
            _ => None,
        }
    }
    /// Whether this client uses the shared label-torrent engine.
    pub(crate) fn is_label_torrent(&self) -> bool {
        self.label_pair().is_some()
    }
    /// The label scope of one domain on a label-torrent client.
    pub(crate) fn label_scope(&self, domain: MediaDomain) -> Option<&TorrentLabelScope> {
        let (tv, movies) = self.label_pair()?;
        match domain {
            MediaDomain::Tv => tv.as_ref(),
            MediaDomain::Movies => movies.as_ref(),
        }
    }
    /// Copy without eligibility tags, which never change remote submission behaviour.
    pub(crate) fn without_label_tags(&self) -> Option<Self> {
        let (tv, movies) = self.label_pair()?;
        let strip = |scope: &Option<TorrentLabelScope>| {
            scope.clone().map(|mut s| {
                s.tags = None;
                s
            })
        };
        self.relabelled(strip(tv), strip(movies))
    }
    /// Whether a download client configures this media domain; indexers always answer false.
    pub(crate) fn client_scoped(&self, domain: MediaDomain) -> bool {
        match (self, domain) {
            (Self::Qbittorrent { tv, .. }, MediaDomain::Tv) => tv.is_some(),
            (Self::Qbittorrent { movies, .. }, MediaDomain::Movies) => movies.is_some(),
            (
                Self::Sabnzbd { tv, .. }
                | Self::TorrentBlackhole { tv, .. }
                | Self::UsenetBlackhole { tv, .. }
                | Self::Pneumatic { tv, .. }
                | Self::UsenetDownloadStation { tv, .. }
                | Self::NzbVortex { tv, .. },
                MediaDomain::Tv,
            ) => tv.is_some(),
            (
                Self::Sabnzbd { movies, .. }
                | Self::TorrentBlackhole { movies, .. }
                | Self::UsenetBlackhole { movies, .. }
                | Self::Pneumatic { movies, .. }
                | Self::UsenetDownloadStation { movies, .. }
                | Self::NzbVortex { movies, .. },
                MediaDomain::Movies,
            ) => movies.is_some(),
            (Self::Nzbget { tv, .. }, MediaDomain::Tv) => tv.is_some(),
            (Self::Nzbget { movies, .. }, MediaDomain::Movies) => movies.is_some(),
            (Self::Transmission { tv, .. } | Self::Vuze { tv, .. }, MediaDomain::Tv) => {
                tv.is_some()
            }
            (
                Self::Transmission { movies, .. } | Self::Vuze { movies, .. },
                MediaDomain::Movies,
            ) => movies.is_some(),
            _ => self.label_scope(domain).is_some(),
        }
    }
    /// Domains configured by a download client, in TV/movies order.
    pub(crate) fn client_domains(&self) -> impl Iterator<Item = MediaDomain> + '_ {
        [MediaDomain::Tv, MediaDomain::Movies]
            .into_iter()
            .filter(|domain| self.client_scoped(*domain))
    }
}
