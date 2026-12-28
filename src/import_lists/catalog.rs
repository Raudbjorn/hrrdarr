//! Registry of implementations and the single fetch dispatch.
use super::{
    model::{DomainMinimum, ImplementationSchema, MAX_ITEMS},
    providers::{self, FetchError, Fetched, Implementation, ListRuntime},
};
use crate::{api::MediaDomain, notifications::transport::Transport};
use std::time::Duration;

/// Wall-clock bound on one whole fetch (all pages), on top of the transport's per-request limits.
pub const FETCH_DEADLINE: Duration = Duration::from_secs(90);

/// Every implementation, available or not.
fn registry() -> Vec<Implementation> {
    let mut implementations = vec![
        providers::custom::implementation(),
        providers::couchpotato::implementation(),
        providers::rss::implementation(),
        providers::rss::plex_watchlist(),
        providers::trakt::implementation(),
        providers::tmdb::implementation(),
        providers::imdb::implementation(),
        providers::hosted::imdb(),
        providers::hosted::stevenlu(),
        providers::stevenlu::implementation(),
        providers::plex::implementation(),
        providers::mal::implementation(),
        providers::anilist::implementation(),
        providers::simkl::implementation(),
        providers::arr::sonarr(),
        providers::arr::radarr(),
        providers::custom::radarr(),
    ];
    implementations.extend(providers::tmdb_scoped::implementations());
    implementations
}

/// Provider minimums that differ by the list's domain: one RSS implementation serves Sonarr
/// (`RssImportBase`, 6 h) and Radarr (`RSSImport`, 12 h), so the movie side polls less often.
const DOMAIN_MINIMUMS: &[(&str, MediaDomain, i64)] = &[("rss", MediaDomain::Movies, 720)];

/// The minimum interval `name` imposes on a list in `media`, above its domain-free minimum.
pub(crate) fn domain_minimum(name: &str, media: MediaDomain) -> Option<i64> {
    DOMAIN_MINIMUMS
        .iter()
        .find(|(n, m, _)| *n == name && *m == media)
        .map(|(_, _, minutes)| *minutes)
}

pub fn all() -> Vec<Implementation> {
    registry().into_iter().filter(|i| i.available).collect()
}
pub fn find(name: &str) -> Option<Implementation> {
    all().into_iter().find(|i| i.name == name)
}
pub fn schemas() -> Vec<ImplementationSchema> {
    all()
        .into_iter()
        .map(|i| ImplementationSchema {
            implementation: i.name,
            label: i.label,
            description: i.description,
            domains: i.domains.to_vec(),
            default_interval_minutes: i.default_interval_minutes,
            min_interval_minutes: i.min_interval_minutes,
            domain_min_interval_minutes: DOMAIN_MINIMUMS
                .iter()
                .filter(|(n, _, _)| *n == i.name)
                .map(|(_, media_type, minutes)| DomainMinimum {
                    media_type: *media_type,
                    minutes: *minutes,
                })
                .collect(),
            fields: (i.fields)(),
            authorization: super::authorization::method(i.name),
        })
        .collect()
}

/// Fetches the complete list. The result is never longer than [`MAX_ITEMS`] and never partial.
pub async fn fetch(transport: &Transport, list: &ListRuntime) -> Fetched {
    let supported = find(&list.implementation).is_some_and(|i| i.domains.contains(&list.media));
    if !supported {
        return Err(FetchError::Unsupported);
    }
    let work = async {
        match list.implementation.as_str() {
            "custom" | "radarr_custom" => providers::custom::fetch(transport, list).await,
            "rss" => providers::rss::fetch(transport, list).await,
            "plex_rss" => providers::rss::fetch_plex(transport, list).await,
            "trakt" => providers::trakt::fetch(transport, list).await,
            providers::tmdb_scoped::TV_ACCOUNT
            | providers::tmdb_scoped::MOVIE_USER
            | providers::tmdb_scoped::TV_LIST
            | providers::tmdb_scoped::TV_DISCOVER
            | providers::tmdb_scoped::TV_PERSON
            | providers::tmdb_scoped::MOVIE_PERSON => {
                providers::tmdb_scoped::fetch(transport, list).await
            }
            "tmdb" => providers::tmdb::fetch(transport, list).await,
            "couchpotato" => providers::couchpotato::fetch(transport, list).await,
            "imdb_hosted" | "stevenlu_hosted" => providers::hosted::fetch(transport, list).await,
            "imdb" => providers::imdb::fetch(transport, list).await,
            "stevenlu" => providers::stevenlu::fetch(transport, list).await,
            "plex" => providers::plex::fetch(transport, list).await,
            "mal" => providers::mal::fetch(transport, list).await,
            "anilist" => providers::anilist::fetch(transport, list).await,
            "simkl" => providers::simkl::fetch(transport, list).await,
            "sonarr" | "radarr" => providers::arr::fetch(transport, list).await,
            _ => Err(FetchError::Unsupported),
        }
    };
    let items = tokio::time::timeout(FETCH_DEADLINE, work)
        .await
        .map_err(|_| FetchError::Timeout)??;
    if items.len() > MAX_ITEMS {
        return Err(FetchError::ResourceLimit);
    }
    Ok(items)
}

pub fn supports(name: &str, media: MediaDomain) -> bool {
    find(name).is_some_and(|i| i.domains.contains(&media))
}

#[test]
fn every_list_choice_has_a_label() {
    for implementation in registry() {
        for field in (implementation.fields)() {
            if field.kind == super::model::FieldKind::Select {
                assert!(!field.options.is_empty());
            }
            assert_eq!(field.options.len(), field.option_labels.len());
            for value in field.options {
                assert!(
                    !field.option_labels[value].trim().is_empty(),
                    "{}.{} {value}",
                    implementation.name,
                    field.name
                );
            }
        }
    }
}
