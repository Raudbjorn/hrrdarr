//! Direct TVDB v4 and TMDB v3 metadata adapters used as operator-configured fallback
//! (or direct mode) when SkyHook / Radarr proxy origins are unavailable or bypassed.
mod tmdb;
mod tvdb;

use tokio::sync::Mutex;

pub(super) use tmdb::{tmdb_changed_movies, tmdb_find_imdb, tmdb_movie, tmdb_search};
pub(super) use tvdb::{tvdb_remote_lookup, tvdb_search, tvdb_series};

#[derive(Default)]
pub(super) struct DirectState {
    pub(super) tvdb_token: Mutex<Option<String>>,
}
