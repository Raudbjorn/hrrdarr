use super::*;
use crate::{
    providers::indexer::{Release, ReleaseIdentifiers},
    quality_profiles::{Cutoff, ProfileItem},
};
use libsql::{Connection, params};

// Settings readers distinguish SQL availability from invalid persisted policy.
// Only the former can retry without permanently discarding a pending receipt.
fn settings_error(error: crate::qualities::Error, invalid: &'static str) -> SearchError {
    SearchError(if error.1 == "database_error" {
        "release_storage_error"
    } else {
        invalid
    })
}

struct Candidate {
    target: ReleaseTarget,
    profile: Option<i64>,
    runtime: Option<i64>,
    minimum: Option<String>,
    status: Option<String>,
    cinema: Option<String>,
    digital: Option<String>,
    physical: Option<String>,
    language: Option<i64>,
    monitored: bool,
    files: Vec<Option<i64>>,
    air_dates: Vec<Option<chrono::DateTime<chrono::Utc>>>,
}
fn id_agrees(actual: Option<i64>, supplied: Option<u32>) -> bool {
    supplied.is_none_or(|id| actual == Some(i64::from(id)))
}

pub(super) struct TvTitle {
    exact: String,
    alternate: Option<String>,
    year: Option<i64>,
}

impl TvTitle {
    pub(super) fn new(title: &str) -> Self {
        let exact = parser::normalize(title);
        let mut base = title.trim_end_matches([' ', ')', ']']);
        let mut year = None;
        if let Some((name, suffix)) = base.rsplit_once([' ', '(', '['])
            && suffix.len() == 4
            && let Ok(value @ 1900..=2099) = suffix.parse::<i64>()
            && name.chars().any(char::is_alphanumeric)
        {
            base = name.trim_end();
            year = Some(value);
        }
        let alternate = if base.contains('&') {
            Some(parser::normalize(&base.replace('&', "and")))
        } else {
            year.map(|_| parser::normalize(base))
        };
        Self {
            exact,
            alternate,
            year,
        }
    }

    pub(super) fn matches(&self, library: &str, year: Option<i64>) -> bool {
        let stored = Self::new(library);
        if self.exact == stored.exact {
            return true;
        }
        let release = self.alternate.as_deref().unwrap_or(&self.exact);
        let name = stored.alternate.as_deref().unwrap_or(&stored.exact);
        if release.is_empty() || self.year.is_some() && self.year != stored.year.or(year) {
            return false;
        }
        release == name
            || library.split_once(' ').is_some_and(|(first, _)| {
                ["the", "a", "an"].iter().any(|article| {
                    first.eq_ignore_ascii_case(article)
                        && name.strip_prefix(article) == Some(release)
                })
            })
    }
}

#[test]
fn tv_release_titles_allow_omissions_but_not_conflicting_years() {
    let matches = |name: &str, library: &str| {
        let parsed = parser::parse(&format!("{name}.S01E01.1080p.WEB-DL"), true).unwrap();
        TvTitle::new(&parsed.title).matches(library, Some(2020))
    };
    assert!(matches("Law.and.Order", "Law & Order"));
    assert!(matches("Law.&.Order", "Law and Order"));
    assert!(matches("Law.Order", "Law & Order"));
    assert!(matches("River", "The River"));
    assert!(matches("River", "River (2020)"));
    assert!(matches("Law.and.Order", "The Law & Order (2020)"));
    assert!(matches("River.2020", "River"));
    assert!(!matches("River.2021", "River (2020)"));
    assert!(!matches("River.2021", "River"));
    assert!(!matches("Rapist", "Therapist"));
    assert!(!matches("River", "River City"));
}

/// IDs from here on belong to one tracker and say nothing about the library.
const TRACKER_CATEGORIES: u32 = 100_000;
/// Whether the categories of a release allow it in this library. Trackers without separate sections
/// file every item under both Movies and TV, so the other library's category alone never refuses a
/// release that also carries one of its own.
async fn in_library_category(
    c: &Connection,
    media: MediaDomain,
    indexer: uuid::Uuid,
    categories: &[u32],
) -> Result<bool> {
    let (own, library) = match media {
        MediaDomain::Tv => (5000..6000, "tv"),
        MediaDomain::Movies => (2000..3000, "movies"),
    };
    if categories.iter().any(|id| own.contains(id))
        || categories.iter().all(|id| *id >= TRACKER_CATEGORIES)
    {
        return Ok(true);
    }
    // The operator can assign any other category to this library in the indexer settings.
    let mut rows = c
        .query(
            "SELECT j.value FROM provider_scopes s,json_each(s.categories) j WHERE s.provider_id=?1 AND s.media_type=?2
             UNION SELECT j.value FROM provider_scopes s,json_each(s.anime_categories) j WHERE s.provider_id=?1 AND s.media_type=?2",
            params![indexer.to_string(), library],
        )
        .await?;
    while let Some(row) = rows.next().await? {
        if u32::try_from(row.get::<i64>(0)?).is_ok_and(|id| categories.contains(&id)) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn unsupported_download(title: &str, bytes: Option<u64>) -> Option<&'static str> {
    const SAMPLE_LIMIT_BYTES: u64 = 70 * 1024 * 1024;
    let title = title.to_ascii_lowercase();
    if bytes.is_some_and(|n| n < SAMPLE_LIMIT_BYTES) && title.contains("sample") {
        return Some("sample_release");
    }
    let words = title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>();
    let disc = words.iter().any(|w| {
        matches!(
            *w,
            "bdmv" | "bd25" | "bd50" | "bd66" | "bd100" | "dvd5" | "dvd9"
        ) || w.split_once('x').is_some_and(|(count, kind)| {
            matches!(kind, "dvd5" | "dvd9")
                && !count.is_empty()
                && count.bytes().all(|c| c.is_ascii_digit())
        })
    });
    let bluray = words.contains(&"bluray") || words.windows(2).any(|w| w == ["blu", "ray"]);
    let whole = words.contains(&"full")
        || words
            .windows(2)
            .any(|w| matches!(w[0], "disc" | "disk") && w[1].bytes().all(|c| c.is_ascii_digit()));
    (disc || (bluray && whole && !words.contains(&"remux"))).then_some("raw_disk")
}

#[test]
fn samples_and_disc_images_are_distinct_from_encodes() {
    assert_eq!(
        unsupported_download("Harbor.S01E01.Sample", Some(69 << 20)),
        Some("sample_release")
    );
    assert_eq!(
        unsupported_download("Sample.2008.1080p", Some(70 << 20)),
        None
    );
    for title in [
        "Harbor.S02.Disc.1.Blu-Ray",
        "Harbor.2008.FULL.BLURAY",
        "Harbor.S01.3xDVD9",
    ] {
        assert_eq!(unsupported_download(title, None), Some("raw_disk"));
    }
    for title in [
        "Harbor.S01.DVDRip",
        "Harbor.2008.BluRay.REMUX",
        "Harbor.2008.1080p.BluRay",
    ] {
        assert_eq!(unsupported_download(title, None), None);
    }
}

/// Evaluates current library facts, never supplied numeric targets or client categories alone.
/// One release with its own evidence. Servers use `evaluate_with_evidence` under a database's
/// operation permit; matcher CPU admission applies to both.
pub async fn evaluate(
    c: &Connection,
    media: MediaDomain,
    indexer: uuid::Uuid,
    release: &Release,
    context: SearchContext,
    now: i64,
) -> Result<ReleaseDecision> {
    let mut operation = crate::release_profile_terms::OperationEvidence::default();
    evaluate_with_evidence(c, media, indexer, release, context, now, &mut operation).await
}
pub(crate) async fn evaluate_with_evidence(
    c: &Connection,
    media: MediaDomain,
    indexer: uuid::Uuid,
    release: &Release,
    context: SearchContext,
    now: i64,
    operation: &mut crate::release_profile_terms::OperationEvidence,
) -> Result<ReleaseDecision> {
    let result =
        evaluate_with_pending(c, media, indexer, release, context, now, None, operation).await;
    let scope = match media {
        MediaDomain::Tv => "tv",
        MediaDomain::Movies => "movies",
    };
    match &result {
        Ok(decision) if matches!(decision.disposition, Disposition::Accept) => tracing::debug!(
            target: "hrrdarr::search",
            scope,
            method = "evaluate_release",
            indexer_id = %indexer,
            disposition = "accept",
            "release decision accepted"
        ),
        Ok(decision) if matches!(decision.disposition, Disposition::Delay) => tracing::debug!(
            target: "hrrdarr::search",
            scope,
            method = "evaluate_release",
            indexer_id = %indexer,
            disposition = "delay",
            reasons = decision.reasons.join(","),
            "release decision delayed"
        ),
        Ok(decision) => tracing::trace!(
            target: "hrrdarr::search",
            scope,
            method = "evaluate_release",
            indexer_id = %indexer,
            disposition = "reject",
            reasons = decision.reasons.join(","),
            "release decision rejected"
        ),
        Err(err) => tracing::warn!(
            target: "hrrdarr::search",
            scope,
            method = "evaluate_release",
            indexer_id = %indexer,
            error_code = err.0,
            "release decision evaluation failed"
        ),
    }
    result
}
pub(crate) async fn evaluate_with_pending(
    c: &Connection,
    media: MediaDomain,
    indexer: uuid::Uuid,
    release: &Release,
    context: SearchContext,
    now: i64,
    oldest_pending_publication: Option<i64>,
    operation: &mut crate::release_profile_terms::OperationEvidence,
) -> Result<ReleaseDecision> {
    if let SearchContext::InteractiveOverride(candidate_id) = context {
        let Some(row) = c
            .query(
                "SELECT override_json FROM rss_candidates WHERE id=?",
                [candidate_id.to_string()],
            )
            .await?
            .next()
            .await?
        else {
            return Ok(ReleaseDecision::reject("no_library_match"));
        };
        let Some(raw) = row.get::<Option<String>>(0)? else {
            return Box::pin(evaluate_with_pending(
                c,
                media,
                indexer,
                release,
                SearchContext::UserSearch,
                now,
                oldest_pending_publication,
                operation,
            ))
            .await;
        };
        let spec: InteractiveGrabOverride =
            serde_json::from_str(&raw).map_err(|_| SearchError("invalid_stored_target"))?;
        if spec.is_empty() {
            return Box::pin(evaluate_with_pending(
                c,
                media,
                indexer,
                release,
                SearchContext::UserSearch,
                now,
                oldest_pending_publication,
                operation,
            ))
            .await;
        }
        return Box::pin(evaluate_with_override(
            c, media, indexer, release, &spec, now, operation,
        ))
        .await;
    }
    let tv = matches!(media, MediaDomain::Tv);
    let title = release.metadata.title.as_deref().unwrap_or("");
    if let Some(reason) = unsupported_download(title, release.metadata.size_bytes) {
        return Ok(ReleaseDecision::reject(reason));
    }
    let mut parsed = match parser::parse(title, tv) {
        Ok(v) => v,
        Err(code) => return Ok(ReleaseDecision::reject(code)),
    };
    if !in_library_category(c, media, indexer, &release.metadata.categories).await? {
        return Ok(ReleaseDecision::reject("wrong_media_category"));
    }
    if !matches!(
        (&release.facts.identifiers, tv),
        (ReleaseIdentifiers::Tv { .. }, true) | (ReleaseIdentifiers::Movie { .. }, false)
    ) {
        return Ok(ReleaseDecision::reject("wrong_media_identifiers"));
    }
    // ponytail: serial scans stop at 10000 rows; index normalized identities when measured libraries need more.
    // ponytail: serial matching caps each scan at 10,000 rows; index normalized
    // identities and batch evaluation when larger-library throughput requires it.
    let mut candidates = Vec::new();
    let mut scene_refusal = None;
    if tv {
        match parsed.numbering.as_ref() {
            Some(parser::Numbering::MultiSeason { .. }) => {
                let mut decision = ReleaseDecision::reject("multi_season_pack");
                decision.parsed = Some(parsed);
                return Ok(decision);
            }
            Some(parser::Numbering::PartialSeason { .. }) => {
                let mut decision = ReleaseDecision::reject("partial_season_pack");
                decision.parsed = Some(parsed);
                return Ok(decision);
            }
            Some(parser::Numbering::SplitEpisode { .. }) => {
                let mut decision = ReleaseDecision::reject("split_episode");
                decision.parsed = Some(parsed);
                return Ok(decision);
            }
            Some(parser::Numbering::Absolute {
                episodes,
                special_episode,
            }) if episodes.is_empty() && special_episode.is_some() => {
                let mut decision = ReleaseDecision::reject("unsupported_numbering");
                decision.parsed = Some(parsed);
                return Ok(decision);
            }
            _ => {}
        }
        let ReleaseIdentifiers::Tv {
            tvdb_id,
            tvmaze_id: _,
            tvrage_id: _,
            tmdb_id,
            imdb_id,
        } = &release.facts.identifiers
        else {
            unreachable!()
        };
        let release_season = match parsed.numbering.as_ref() {
            Some(
                parser::Numbering::Episodes { season, .. } | parser::Numbering::Season { season },
            ) => Some(*season),
            _ => None,
        };
        let alias_series_ids = if tvdb_id.is_none() {
            crate::metadata::scene::lookup_series_ids_by_alias(c, &parsed.title, release_season)
                .await?
        } else {
            Vec::new()
        };
        let mut scanned = 0;
        let release_title = tvdb_id.is_none().then(|| TvTitle::new(&parsed.title));
        let mut rows=c.query("SELECT s.id,s.title,s.tvdb_id,s.monitored,l.quality_profile_id,l.series_type,l.use_scene_numbering,s.original_language,s.tmdb_id,s.year FROM series s LEFT JOIN library_settings l ON l.series_id=s.id WHERE (?1 IS NULL OR s.imdb_id=?1) ORDER BY s.id LIMIT 10001",[imdb_id.as_deref()]).await?;
        while let Some(r) = rows.next().await? {
            scanned += 1;
            if scanned > 10000 {
                return Err(SearchError("library_match_limit"));
            }
            let id = r.get::<i64>(0)?;
            // TVDB is the primary identity; extra TVmaze/TVRage/TMDB ids on the item never
            // block it. Without a TVDB id, a stored TMDB id matches on its own, and the
            // title (or a TV scene alias) remains a matching path, as in the reference.
            if let Some(title) = &release_title {
                let series_tmdb: Option<i64> = r.get(8)?;
                let tmdb_agrees = tmdb_id.is_some_and(|tmdb| series_tmdb == Some(i64::from(tmdb)));
                if !tmdb_agrees
                    && !title.matches(&r.get::<String>(1)?, r.get(9)?)
                    && !alias_series_ids.contains(&id)
                {
                    continue;
                }
            } else if !id_agrees(r.get(2)?, *tvdb_id) {
                continue;
            }
            let scene = r.get::<Option<i64>>(6)? == Some(1);
            let Some(series_type) = r.get::<Option<String>>(5)? else {
                return Ok(ReleaseDecision::reject("series_type_unconfigured"));
            };
            // A release and its eventual downloaded file must select the same unique episode(s).
            // Daily-on-anime and ordinary absolute numbering are admitted by source policy;
            // query-family construction remains independently driven by the configured type.
            let (resolved, expected_resolved) = match parsed.numbering.as_ref().unwrap() {
                parser::Numbering::Daily { date, .. } if series_type != "standard" => (
                    Some(downloaded::daily_candidates(c, id, date).await?),
                    1usize,
                ),
                parser::Numbering::Daily { .. } => continue,
                parser::Numbering::Absolute { episodes, .. } => {
                    let by_ep =
                        downloaded::absolute_range_candidates(c, id, scene, episodes).await?;
                    let mut all_ids = Vec::with_capacity(episodes.len());
                    let mut ok = true;
                    for ep in episodes {
                        let Some(hits) = by_ep.get(ep) else {
                            ok = false;
                            break;
                        };
                        if hits.unverified_scene {
                            scene_refusal.get_or_insert("scene_mapping_unverified");
                            ok = false;
                            break;
                        }
                        if hits.ids.len() != 1 || all_ids.contains(&hits.ids[0]) {
                            ok = false;
                            break;
                        }
                        all_ids.push(hits.ids[0]);
                    }
                    if !ok {
                        continue;
                    }
                    (Some(all_ids), episodes.len())
                }
                _ => (None, 0),
            };
            if resolved
                .as_ref()
                .is_some_and(|ids| ids.len() != expected_resolved)
            {
                continue;
            }
            let mut ids = Vec::new();
            let mut matched_numbers = std::collections::BTreeSet::new();
            let mut air_dates = Vec::new();
            let mut files = Vec::new();
            let mut runtime = Some(0i64);
            let series_monitored = r.get::<i64>(3)? == 1;
            let mut monitored = series_monitored;
            let mut unverified = false;
            let mut incomplete_scene = false;
            let mut matched_via_scene = scene;
            // Load persisted scene coordinates (`scene` + `scene_2`) once per candidate series
            // when scene numbering is active so release decisions share the same coordinate model
            // as `/parse` and downloaded-file scanning.
            let scene_coords = if scene {
                crate::metadata::scene_cloud::series_scene_coordinate_map(c, id).await?
            } else {
                std::collections::BTreeMap::new()
            };
            // Scene coordinates are authoritative. Only when nothing matches by scene does
            // an unmapped episode fall back to its ordinary numbers, as in the reference;
            // an ordinary collision must never invalidate a unique scene match.
            let fallback = scene && resolved.is_none();
            for pass in 0..(if fallback { 2 } else { 1 }) {
                let pass_scene = scene && pass == 0;
                if pass == 1 {
                    ids.clear();
                    matched_numbers.clear();
                    air_dates.clear();
                    files.clear();
                    runtime = Some(0);
                    monitored = series_monitored;
                    unverified = false;
                    incomplete_scene = false;
                }
                let mut eps=c.query("SELECT e.id,e.season,e.number,e.absolute_episode_number,e.air_date,e.monitored,e.runtime,e.episode_file_id,e.scene_season_number,e.scene_episode_number,e.scene_absolute_episode_number,e.air_date_utc,e.unverified_scene_numbering FROM episodes e WHERE e.series_id=? ORDER BY e.id LIMIT 10001",[id]).await?;
                let mut scanned_episodes = 0;
                while let Some(e) = eps.next().await? {
                    let episode_id = e.get::<i64>(0)?;
                    scanned_episodes += 1;
                    if scanned_episodes > 10000 {
                        return Err(SearchError("episode_match_limit"));
                    }
                    let tvdb_season = e.get::<i64>(1)?;
                    let tvdb_number = e.get::<i64>(2)?;
                    let primary_scene_season = e.get::<Option<i64>>(8)?;
                    let primary_scene_number = e.get::<Option<i64>>(9)?;
                    let alt_coords = scene_coords
                        .get(&(tvdb_season, tvdb_number))
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let has_any_scene = primary_scene_season.is_some()
                        || primary_scene_number.is_some()
                        || !alt_coords.is_empty();
                    if !pass_scene && scene && has_any_scene {
                        // The fallback pass admits only episodes without any scene mapping.
                        continue;
                    }
                    let mut matched_ep_numbers: Vec<i64> = Vec::new();
                    let matches = match parsed.numbering.as_ref().unwrap() {
                        parser::Numbering::Episodes {
                            season: s,
                            episodes,
                        } => {
                            if pass_scene {
                                if primary_scene_season == Some(*s)
                                    && let Some(n) = primary_scene_number
                                    && episodes.contains(&n)
                                {
                                    matched_ep_numbers.push(n);
                                }
                                for &(cs, ce) in alt_coords {
                                    if cs == *s
                                        && episodes.contains(&ce)
                                        && !matched_ep_numbers.contains(&ce)
                                    {
                                        matched_ep_numbers.push(ce);
                                    }
                                }
                                !matched_ep_numbers.is_empty()
                            } else if tvdb_season == *s && episodes.contains(&tvdb_number) {
                                matched_ep_numbers.push(tvdb_number);
                                true
                            } else {
                                false
                            }
                        }
                        parser::Numbering::Season { season: s } => {
                            if pass_scene {
                                if primary_scene_season == Some(*s) {
                                    if let Some(n) = primary_scene_number {
                                        matched_ep_numbers.push(n);
                                    }
                                    true
                                } else {
                                    for &(cs, ce) in alt_coords {
                                        if cs == *s && !matched_ep_numbers.contains(&ce) {
                                            matched_ep_numbers.push(ce);
                                        }
                                    }
                                    !matched_ep_numbers.is_empty()
                                }
                            } else if tvdb_season == *s {
                                matched_ep_numbers.push(tvdb_number);
                                true
                            } else {
                                false
                            }
                        }
                        parser::Numbering::Daily { .. } | parser::Numbering::Absolute { .. } => {
                            resolved
                                .as_ref()
                                .is_some_and(|ids| ids.contains(&episode_id))
                        }
                        parser::Numbering::SplitEpisode { .. }
                        | parser::Numbering::PartialSeason { .. }
                        | parser::Numbering::MultiSeason { .. } => false,
                    };
                    if matches {
                        if pass_scene && resolved.is_none() {
                            unverified |= e.get::<Option<i64>>(12)? == Some(1);
                            // A scene season alone cannot establish episode membership.
                            incomplete_scene |= matched_ep_numbers.is_empty();
                        }
                        ids.push(e.get(0)?);
                        for n in matched_ep_numbers {
                            matched_numbers.insert(n);
                        }
                        air_dates.push(
                            e.get::<Option<String>>(11)?
                                .as_deref()
                                .and_then(super::restrictions::stored_instant),
                        );
                        files.push(e.get(7)?);
                        // Season settings seed new episodes. An individual choice can override them.
                        monitored &= e.get::<i64>(5)? == 1;
                        runtime = runtime
                            .zip(e.get::<Option<i64>>(6)?.filter(|v| *v > 0))
                            .and_then(|(a, b)| a.checked_add(b));
                    }
                }
                if !ids.is_empty() {
                    matched_via_scene = pass_scene;
                    break;
                }
            }
            if ids.len() > 10000 {
                return Err(SearchError("episode_match_limit"));
            }
            let complete = match parsed.numbering.as_ref().unwrap() {
                parser::Numbering::Episodes { episodes, .. } => {
                    // Check uniqueness before trust, just like a single-file receipt.
                    if matched_via_scene
                        && matched_numbers.len() == episodes.len()
                        && ids.len() > episodes.len()
                    {
                        scene_refusal.get_or_insert("ambiguous_scene_number");
                        continue;
                    }
                    episodes.len() == ids.len()
                        && episodes.iter().all(|n| matched_numbers.contains(n))
                }
                parser::Numbering::Daily { .. } => ids.len() == 1,
                parser::Numbering::Absolute { episodes, .. } => ids.len() == episodes.len(),
                parser::Numbering::Season { .. } => {
                    if matched_via_scene && !incomplete_scene && matched_numbers.len() < ids.len() {
                        scene_refusal.get_or_insert("ambiguous_scene_number");
                        continue;
                    }
                    !ids.is_empty()
                }
                parser::Numbering::SplitEpisode { .. }
                | parser::Numbering::PartialSeason { .. }
                | parser::Numbering::MultiSeason { .. } => false,
            };
            if !complete {
                continue;
            }
            if incomplete_scene || unverified {
                scene_refusal.get_or_insert(if incomplete_scene {
                    "scene_mapping_incomplete"
                } else {
                    "scene_mapping_unverified"
                });
                continue;
            }
            candidates.push(Candidate {
                target: ReleaseTarget::Tv {
                    series_id: id,
                    episode_ids: ids,
                },
                profile: r.get(4)?,
                runtime,
                minimum: None,
                status: None,
                cinema: None,
                digital: None,
                physical: None,
                language: r.get(7)?,
                monitored,
                files,
                air_dates,
            });
        }
    } else {
        let ReleaseIdentifiers::Movie { tmdb_id, imdb_id } = &release.facts.identifiers else {
            unreachable!()
        };
        if let (Some(a), Some(b)) = (*tmdb_id, parsed.tmdb_id)
            && a != b
        {
            return Ok(ReleaseDecision::reject("no_library_match"));
        }
        if let (Some(a), Some(b)) = (imdb_id.as_deref(), parsed.imdb_id.as_deref())
            && !a.eq_ignore_ascii_case(b)
        {
            return Ok(ReleaseDecision::reject("no_library_match"));
        }
        let indexer_identified = tmdb_id.is_some() || imdb_id.is_some();
        let parsed_tmdb = parsed.tmdb_id;
        let parsed_imdb = parsed.imdb_id.as_deref();
        let titles = parser::TitleChoices::new(title, Some(&parsed));
        let mut best = 0;
        let mut id_candidates: Vec<(usize, bool, bool, Candidate)> = Vec::new();
        let mut parsed_tmdb_known = false;
        let mut parsed_imdb_known = false;
        let mut rows=c.query("SELECT m.id,d.id,d.title,d.year,d.secondary_year,d.tmdb_id,d.imdb_id,m.monitored,l.quality_profile_id,l.minimum_availability,d.runtime,d.status,d.in_cinemas,d.digital_release,d.physical_release,d.original_language,f.id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id LEFT JOIN library_settings l ON l.movie_id=m.id LEFT JOIN movie_files f ON f.movie_id=m.id ORDER BY m.id LIMIT 10001",()).await?;
        let mut scanned = 0;
        while let Some(r) = rows.next().await? {
            scanned += 1;
            if scanned > 10000 {
                return Err(SearchError("library_match_limit"));
            }
            let stored_tmdb = r.get::<Option<i64>>(5)?;
            let stored_imdb = r.get::<Option<String>>(6)?;
            // Track whether a title-parsed ID belongs to any movie in the library so an ID
            // owned by another movie never falls back to an ID-less movie by title.
            let parsed_tmdb_hit = parsed_tmdb.is_some_and(|t| stored_tmdb == Some(i64::from(t)));
            let parsed_imdb_hit = parsed_imdb.is_some_and(|v| {
                stored_imdb
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(v))
            });
            parsed_tmdb_known |= parsed_tmdb_hit;
            parsed_imdb_known |= parsed_imdb_hit;
            // Indexer-supplied IDs stay strict; title-parsed IDs treat missing stored IDs as
            // unknown and only reject an explicit stored conflict.
            if !id_agrees(stored_tmdb, *tmdb_id)
                || imdb_id.as_deref().is_some_and(|v| {
                    stored_imdb
                        .as_deref()
                        .is_none_or(|s| !s.eq_ignore_ascii_case(v))
                })
                || parsed_tmdb.is_some_and(|t| stored_tmdb.is_some_and(|s| s != i64::from(t)))
                || parsed_imdb.is_some_and(|v| {
                    stored_imdb
                        .as_deref()
                        .is_some_and(|s| !s.eq_ignore_ascii_case(v))
                })
            {
                continue;
            }
            if let Some(y) = parsed.year
                && Some(y) != r.get::<Option<i64>>(3)?
                && Some(y) != r.get::<Option<i64>>(4)?
            {
                continue;
            }
            let row_identified = indexer_identified || parsed_tmdb_hit || parsed_imdb_hit;
            let mut rank = titles.rank(&r.get::<String>(2)?);
            if !row_identified || (titles.full_rank() > 0 && rank != Some(titles.full_rank())) {
                let mut aliases = c
                    .query(
                        "SELECT title FROM movie_alternative_titles WHERE metadata_id=? LIMIT 65",
                        [r.get::<i64>(1)?],
                    )
                    .await?;
                let mut count = 0;
                while let Some(a) = aliases.next().await? {
                    count += 1;
                    if count > 64 {
                        // The extra row detects overflow. An external ID still
                        // identifies the movie without relying on more aliases.
                        if row_identified {
                            break;
                        }
                        return Err(SearchError("movie_alias_limit"));
                    }
                    rank = rank.max(titles.rank(&a.get::<String>(0)?));
                }
            }
            let Some(rank) = rank.or(row_identified.then_some(0)) else {
                continue;
            };
            let entry = Candidate {
                target: ReleaseTarget::Movies {
                    movie_id: r.get(0)?,
                },
                profile: r.get(8)?,
                runtime: r.get(10)?,
                minimum: r.get(9)?,
                status: r.get(11)?,
                cinema: r.get(12)?,
                digital: r.get(13)?,
                physical: r.get(14)?,
                language: r.get(15)?,
                monitored: r.get::<i64>(7)? == 1,
                files: vec![r.get(16)?],
                air_dates: Vec::new(),
            };
            if row_identified {
                id_candidates.push((rank, parsed_tmdb_hit, parsed_imdb_hit, entry));
            } else {
                if rank < best {
                    continue;
                }
                if rank > best {
                    candidates.clear();
                }
                best = rank;
                candidates.push(entry);
            }
        }
        if indexer_identified || parsed_tmdb_known || parsed_imdb_known {
            candidates = id_candidates
                .into_iter()
                .filter(|&(_, th, ih, _)| (!parsed_tmdb_known || th) && (!parsed_imdb_known || ih))
                .map(|(rank, _, _, candidate)| {
                    best = rank;
                    candidate
                })
                .collect();
        }
        titles.apply(best, &mut parsed);
    }
    // A second plausible identity with unresolved scene data cannot safely
    // disambiguate a same-title series. An explicit TVDb ID filters it above.
    if candidates.len() != 1 || scene_refusal.is_some() {
        return Ok(ReleaseDecision::reject(if candidates.is_empty() {
            scene_refusal.unwrap_or("no_library_match")
        } else {
            "ambiguous_library_match"
        }));
    }
    let candidate = candidates.remove(0);
    let safe = |id: &i64| (1..=9_007_199_254_740_991).contains(id);
    if !match &candidate.target {
        ReleaseTarget::Tv {
            series_id,
            episode_ids,
        } => safe(series_id) && episode_ids.iter().all(safe),
        ReleaseTarget::Movies { movie_id } => safe(movie_id),
    } {
        return Err(SearchError("invalid_stored_target"));
    }
    let mut result = ReleaseDecision {
        target: Some(candidate.target.clone()),
        disposition: Disposition::Accept,
        reasons: Vec::new(),
        not_before: None,
        quality_id: None,
        parsed: Some(parsed.clone()),
        indexer_flags: None,
        preference: None,
        custom_formats: None,
        held_by: None,
        upgrades: Vec::new(),
    };
    if candidate.status.as_deref() == Some("deleted") {
        result.deny("movie_deleted")
    }
    super::decision_specs::apply_blocked_indexer(c, media, indexer, now, &mut result).await?;
    super::decision_specs::apply_same_episodes_grab(
        c,
        &candidate.target,
        &candidate.files,
        &mut result,
    )
    .await?;
    super::decision_specs::apply_already_imported(
        c,
        media,
        &candidate.target,
        &candidate.files,
        indexer,
        release,
        &mut result,
    )
    .await?;
    // Publication/grace and full-season rules replace the former blanket now-based
    // veto: negative grace and the explicit 24-hour pack window must remain usable.
    super::restrictions::apply(
        c,
        media,
        indexer,
        release,
        &candidate.target,
        &candidate.air_dates,
        matches!(parsed.numbering, Some(parser::Numbering::Season { .. })),
        now,
        &mut result,
        operation,
    )
    .await?;
    if context == SearchContext::Rss {
        if !candidate.monitored {
            result.deny("not_monitored")
        } else if missing_library_file(c, media, &candidate.files).await? {
            result.deny("file_missing_on_disk")
        }
    }
    if release.facts.nuked == Some(true) {
        result.deny("nuked_release")
    }

    let mut evidence = crate::custom_formats::release(release, &parsed, tv);
    if crate::custom_formats::indexer_languages(&release.metadata, tv).is_empty() {
        let parsed_langs =
            parser::parse_language_ids(title, parsed.technical_start.unwrap_or(title.len()), tv);
        if !parsed_langs.is_empty() {
            let langs = evidence.languages.get_or_insert_with(Vec::new);
            for id in parsed_langs {
                if !langs.contains(&id) {
                    langs.push(id);
                }
            }
        }
    }
    crate::providers::indexer_options::read(c, media)
        .await
        .map_err(|_| SearchError("release_storage_error"))?
        .apply(media, release, now, &mut result);
    // Enforce the current movie flag selection and Torznab peer floor at
    // every decision, including an explicit grab of a previously offered item.
    if let Some(row) = c.query(
        "SELECT minimum_seeders,required_flags FROM indexer_release_options WHERE provider_id=? AND media_type=?",
        params![indexer.to_string(),domain(media)],
    ).await?.next().await? {
        if let Some((minimum, actual)) = row.get::<Option<i64>>(0)?.zip(release.metadata.seeders)
            && i64::from(actual) < minimum {
            result.deny("not_enough_seeders");
        }
        let required: Vec<u32> = serde_json::from_str(&row.get::<String>(1)?)
            .map_err(|_|SearchError("invalid_indexer_flags"))?;
        if !required.is_empty() && !required.iter().any(|&flag| evidence.indexer_flags.unwrap_or_default() & i64::from(flag) != 0) {
            result.deny("required_indexer_flags");
        }
    }
    crate::custom_formats::populate_quality(c, &mut evidence, parsed.quality_name.as_deref(), tv)
        .await?;
    let quality = apply_quality(
        c,
        media,
        candidate.profile,
        &candidate.files,
        candidate.runtime,
        release.metadata.size_bytes,
        &parsed,
        &evidence,
        candidate.language,
        None,
        context,
        now,
        &mut result,
    )
    .await?;
    let delay = super::delay::select(c, media, &candidate.target).await?;
    if context == SearchContext::Rss && !tv {
        let delay = movie_availability_delay(c).await?;
        if !available(&candidate, now, delay) {
            result.deny("movie_unavailable");
        }
    }
    super::delay::apply(
        &delay,
        release,
        context,
        now,
        oldest_pending_publication,
        quality,
        &mut result,
    );
    let (column, id) = match &candidate.target {
        ReleaseTarget::Tv { series_id, .. } => ("series_id", *series_id),
        ReleaseTarget::Movies { movie_id } => ("movie_id", *movie_id),
    };
    // Ordinary search fingerprints include the request UUID. Compare the stable
    // GUID/locator digest to avoid resubmitting a failed release under a new UUID.
    let digest = crate::api::sha256_hex(
        release
            .guid
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&release.download_url)
            .as_bytes(),
    );
    if c.query(
        &blocklist_query(column),
        params![
            id,
            title,
            if tv { "tv" } else { "movies" },
            indexer.to_string(),
            digest
        ],
    )
    .await?
    .next()
    .await?
    .is_some()
    {
        result.deny("blocklisted_release")
    }
    check_space(c, release.metadata.size_bytes, &mut result).await?;
    Ok(result)
}

async fn missing_library_file(
    c: &Connection,
    media: MediaDomain,
    files: &[Option<i64>],
) -> Result<bool> {
    if files.iter().all(Option::is_none)
        || c.query(
            "SELECT 1 FROM import_policies WHERE media_type=? AND unmonitor_deleted_files=1",
            [domain(media)],
        )
        .await?
        .next()
        .await?
        .is_none()
    {
        return Ok(false);
    }
    let sql = match media {
        MediaDomain::Tv => "SELECT path FROM episode_files WHERE id=?",
        MediaDomain::Movies => "SELECT path FROM movie_files WHERE id=?",
    };
    for id in files
        .iter()
        .flatten()
        .copied()
        .collect::<std::collections::BTreeSet<_>>()
    {
        if let Some(row) = c.query(sql, [id]).await?.next().await? {
            let path: String = row.get(0)?;
            if !tokio::fs::try_exists(path)
                .await
                .map_err(|_| SearchError("release_storage_error"))?
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

async fn load_override_candidate(
    c: &Connection,
    media: MediaDomain,
    target: &ReleaseTarget,
) -> Result<Option<Candidate>> {
    match (media, target) {
        (
            MediaDomain::Tv,
            ReleaseTarget::Tv {
                series_id,
                episode_ids,
            },
        ) => {
            if episode_ids.is_empty() || episode_ids.len() > 256 {
                return Ok(None);
            }
            let Some(s) = c
                .query(
                    "SELECT s.monitored,l.quality_profile_id,s.original_language
                     FROM series s LEFT JOIN library_settings l ON l.series_id=s.id AND l.media_type='tv'
                     WHERE s.id=?",
                    [*series_id],
                )
                .await?
                .next()
                .await?
            else {
                return Ok(None);
            };
            let series_monitored = s.get::<i64>(0)? == 1;
            let profile = s.get::<Option<i64>>(1)?;
            let language = s.get::<Option<i64>>(2)?;
            drop(s);
            let mut ids = Vec::new();
            let mut air_dates = Vec::new();
            let mut files = Vec::new();
            let mut runtime = Some(0i64);
            let mut monitored = series_monitored;
            let body = serde_json::to_string(episode_ids)
                .map_err(|_| SearchError("invalid_stored_target"))?;
            let mut rows = c
                .query(
                    "SELECT e.id,e.monitored,e.runtime,e.episode_file_id,e.air_date_utc
                     FROM episodes e JOIN json_each(?1) j ON e.id=j.value
                     WHERE e.series_id=?2 ORDER BY e.id",
                    params![body, *series_id],
                )
                .await?;
            while let Some(e) = rows.next().await? {
                ids.push(e.get::<i64>(0)?);
                monitored &= e.get::<i64>(1)? == 1;
                runtime = runtime
                    .zip(e.get::<Option<i64>>(2)?.filter(|v| *v > 0))
                    .and_then(|(a, b)| a.checked_add(b));
                files.push(e.get::<Option<i64>>(3)?);
                air_dates.push(
                    e.get::<Option<String>>(4)?
                        .as_deref()
                        .and_then(super::restrictions::stored_instant),
                );
            }
            if ids.len() != episode_ids.len() {
                return Ok(None);
            }
            Ok(Some(Candidate {
                target: ReleaseTarget::Tv {
                    series_id: *series_id,
                    episode_ids: ids,
                },
                profile,
                runtime,
                minimum: None,
                status: None,
                cinema: None,
                digital: None,
                physical: None,
                language,
                monitored,
                files,
                air_dates,
            }))
        }
        (MediaDomain::Movies, ReleaseTarget::Movies { movie_id }) => {
            let Some(r) = c
                .query(
                    "SELECT m.id,m.monitored,l.quality_profile_id,l.minimum_availability,d.runtime,d.status,d.in_cinemas,d.digital_release,d.physical_release,d.original_language,f.id
                     FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id
                     LEFT JOIN library_settings l ON l.movie_id=m.id
                     LEFT JOIN movie_files f ON f.movie_id=m.id WHERE m.id=?",
                    [*movie_id],
                )
                .await?
                .next()
                .await?
            else {
                return Ok(None);
            };
            Ok(Some(Candidate {
                target: ReleaseTarget::Movies {
                    movie_id: r.get(0)?,
                },
                profile: r.get(2)?,
                runtime: r.get(4)?,
                minimum: r.get(3)?,
                status: r.get(5)?,
                cinema: r.get(6)?,
                digital: r.get(7)?,
                physical: r.get(8)?,
                language: r.get(9)?,
                monitored: r.get::<i64>(1)? == 1,
                files: vec![r.get(10)?],
                air_dates: Vec::new(),
            }))
        }
        _ => Ok(None),
    }
}

/// Evaluates an interactive search release with user-supplied target, quality, and/or language
/// overrides. Runs full safety and profile checks under explicit `UserSearch` semantics.
pub(crate) async fn evaluate_with_override(
    c: &Connection,
    media: MediaDomain,
    indexer: uuid::Uuid,
    release: &Release,
    spec: &InteractiveGrabOverride,
    now: i64,
    operation: &mut crate::release_profile_terms::OperationEvidence,
) -> Result<ReleaseDecision> {
    if spec.is_empty() {
        return Box::pin(evaluate_with_pending(
            c,
            media,
            indexer,
            release,
            SearchContext::UserSearch,
            now,
            None,
            operation,
        ))
        .await;
    }
    let tv = matches!(media, MediaDomain::Tv);
    let title = release.metadata.title.as_deref().unwrap_or("");
    if let Some(reason) = unsupported_download(title, release.metadata.size_bytes) {
        return Ok(ReleaseDecision::reject(reason));
    }
    let overridden_quality_name = match spec.quality_id {
        Some(qid) => {
            let Some(row) = c
                .query(
                    "SELECT name FROM quality_definitions WHERE media_type=? AND quality_id=?",
                    params![domain(media), qid],
                )
                .await?
                .next()
                .await?
            else {
                return Ok(ReleaseDecision::reject("quality_unknown"));
            };
            Some(row.get::<String>(0)?)
        }
        None => None,
    };
    let mut parsed = match parser::parse(title, tv) {
        Ok(p) => p,
        Err(code) => {
            if spec.target.is_none() {
                return Ok(ReleaseDecision::reject(code));
            }
            if let Ok(dl) = parser::parse_downloaded(title, tv) {
                dl.parsed
            } else {
                parser::ParsedRelease {
                    title: title.to_owned(),
                    year: None,
                    numbering: None,
                    quality_name: None,
                    edition: None,
                    revision: Some(crate::media_files::FileRevision {
                        version: 1,
                        real: 0,
                        is_repack: false,
                    }),
                    revision_marker: false,
                    technical_start: Some(0),
                    video_codec: None,
                    audio_codec: None,
                    languages: Vec::new(),
                    imdb_id: None,
                    tmdb_id: None,
                }
            }
        }
    };
    if let Some(name) = overridden_quality_name {
        parsed.quality_name = Some(name);
    }
    let candidate = if let Some(overridden_target) = &spec.target {
        let Some(cand) = load_override_candidate(c, media, overridden_target).await? else {
            return Ok(ReleaseDecision::reject("no_library_match"));
        };
        cand
    } else {
        // No target override: resolve target through the standard pipeline first.
        let base = Box::pin(evaluate_with_pending(
            c,
            media,
            indexer,
            release,
            SearchContext::UserSearch,
            now,
            None,
            operation,
        ))
        .await?;
        let Some(target) = base.target else {
            return Ok(base);
        };
        let Some(cand) = load_override_candidate(c, media, &target).await? else {
            return Ok(ReleaseDecision::reject("no_library_match"));
        };
        cand
    };
    let mut result = ReleaseDecision {
        target: Some(candidate.target.clone()),
        disposition: Disposition::Accept,
        reasons: Vec::new(),
        not_before: None,
        quality_id: None,
        parsed: Some(parsed.clone()),
        indexer_flags: None,
        preference: None,
        custom_formats: None,
        held_by: None,
        upgrades: Vec::new(),
    };
    if candidate.status.as_deref() == Some("deleted") {
        result.deny("movie_deleted")
    }
    super::decision_specs::apply_blocked_indexer(c, media, indexer, now, &mut result).await?;
    super::decision_specs::apply_same_episodes_grab(
        c,
        &candidate.target,
        &candidate.files,
        &mut result,
    )
    .await?;
    super::decision_specs::apply_already_imported(
        c,
        media,
        &candidate.target,
        &candidate.files,
        indexer,
        release,
        &mut result,
    )
    .await?;
    super::restrictions::apply(
        c,
        media,
        indexer,
        release,
        &candidate.target,
        &candidate.air_dates,
        matches!(parsed.numbering, Some(parser::Numbering::Season { .. })),
        now,
        &mut result,
        operation,
    )
    .await?;
    if release.facts.nuked == Some(true) {
        result.deny("nuked_release")
    }
    let mut evidence = crate::custom_formats::release(release, &parsed, tv);
    if let Some(langs) = &spec.languages {
        evidence.languages = Some(langs.clone());
    } else if crate::custom_formats::indexer_languages(&release.metadata, tv).is_empty() {
        let parsed_langs =
            parser::parse_language_ids(title, parsed.technical_start.unwrap_or(title.len()), tv);
        if !parsed_langs.is_empty() {
            let langs = evidence.languages.get_or_insert_with(Vec::new);
            for id in parsed_langs {
                if !langs.contains(&id) {
                    langs.push(id);
                }
            }
        }
    }
    crate::providers::indexer_options::read(c, media)
        .await
        .map_err(|_| SearchError("release_storage_error"))?
        .apply(media, release, now, &mut result);
    if let Some(row) = c
        .query(
            "SELECT minimum_seeders,required_flags FROM indexer_release_options WHERE provider_id=? AND media_type=?",
            params![indexer.to_string(), domain(media)],
        )
        .await?
        .next()
        .await?
    {
        if let Some((minimum, actual)) = row.get::<Option<i64>>(0)?.zip(release.metadata.seeders)
            && i64::from(actual) < minimum
        {
            result.deny("not_enough_seeders");
        }
        let required: Vec<u32> = serde_json::from_str(&row.get::<String>(1)?)
            .map_err(|_| SearchError("invalid_indexer_flags"))?;
        if !required.is_empty()
            && !required
                .iter()
                .any(|&flag| evidence.indexer_flags.unwrap_or_default() & i64::from(flag) != 0)
        {
            result.deny("required_indexer_flags");
        }
    }
    crate::custom_formats::populate_quality(c, &mut evidence, parsed.quality_name.as_deref(), tv)
        .await?;
    let quality = apply_quality(
        c,
        media,
        candidate.profile,
        &candidate.files,
        candidate.runtime,
        release.metadata.size_bytes,
        &parsed,
        &evidence,
        candidate.language,
        None,
        SearchContext::UserSearch,
        now,
        &mut result,
    )
    .await?;
    let delay = super::delay::select(c, media, &candidate.target).await?;
    super::delay::apply(
        &delay,
        release,
        SearchContext::UserSearch,
        now,
        None,
        quality,
        &mut result,
    );
    let (column, id) = match &candidate.target {
        ReleaseTarget::Tv { series_id, .. } => ("series_id", *series_id),
        ReleaseTarget::Movies { movie_id } => ("movie_id", *movie_id),
    };
    let digest = crate::api::sha256_hex(
        release
            .guid
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&release.download_url)
            .as_bytes(),
    );
    if c.query(
        &blocklist_query(column),
        params![
            id,
            title,
            if tv { "tv" } else { "movies" },
            indexer.to_string(),
            digest
        ],
    )
    .await?
    .next()
    .await?
    .is_some()
    {
        result.deny("blocklisted_release")
    }
    check_space(c, release.metadata.size_bytes, &mut result).await?;
    Ok(result)
}

pub(crate) async fn check_space(
    c: &Connection,
    size: Option<u64>,
    decision: &mut ReleaseDecision,
) -> Result<()> {
    let Some(size) = size.filter(|v| *v > 0) else {
        return Ok(());
    };
    let (media, sql, id) = match &decision.target {
        Some(ReleaseTarget::Movies { movie_id }) => (
            MediaDomain::Movies,
            "SELECT path FROM movies WHERE id=?",
            movie_id,
        ),
        Some(ReleaseTarget::Tv { series_id, .. }) => (
            MediaDomain::Tv,
            "SELECT path FROM series WHERE id=?",
            series_id,
        ),
        None => return Ok(()),
    };
    let Some(row) = c.query(sql, [*id]).await?.next().await? else {
        return Ok(());
    };
    let path = row.get::<String>(0)?;
    let policy = crate::import_policy::read(c, media)
        .await
        .map_err(|_| SearchError("release_storage_error"))?;
    if policy.media_management.skip_grab_space() {
        return Ok(());
    }
    let reserve = policy
        .minimum_bytes()
        .map_err(|_| SearchError("release_storage_error"))? as u64;
    if crate::root_folders::insufficient_space(path, size, reserve).await {
        decision.deny("minimum_free_space");
    }
    Ok(())
}
fn available(c: &Candidate, now: i64, delay_days: i64) -> bool {
    movie_available(
        &MovieReleaseFacts {
            minimum: c.minimum.as_deref(),
            cinema: c.cinema.as_deref(),
            digital: c.digital.as_deref(),
            physical: c.physical.as_deref(),
        },
        now,
        delay_days,
    )
}
/// Persisted movie facts read by the background minimum-availability rule.
pub(crate) struct MovieReleaseFacts<'a> {
    pub minimum: Option<&'a str>,
    pub cinema: Option<&'a str>,
    pub digital: Option<&'a str>,
    pub physical: Option<&'a str>,
}
/// The single background movie availability rule. Release decisions apply it only to RSS;
/// Wanted reports it as a display fact and never uses it to bypass user-search semantics.
pub(crate) fn movie_available(c: &MovieReleaseFacts<'_>, now: i64, delay_days: i64) -> bool {
    let threshold = match c.minimum {
        Some("tba" | "announced") => return true,
        Some("in_cinemas") if c.cinema.is_some() => c.cinema.and_then(timestamp),
        // Unset means released, like the add form's default.
        None | Some("released" | "in_cinemas") => {
            if c.digital.is_none() && c.physical.is_none() {
                c.cinema.and_then(timestamp).map(|t| t + 90 * 86400)
            } else {
                [c.digital, c.physical]
                    .into_iter()
                    .flatten()
                    .filter_map(timestamp)
                    .min()
            }
        }
        _ => return false,
    };
    threshold.is_some_and(|t| t.saturating_add(delay_days * 86400) <= now)
}
/// Background availability delay in days: zero until one is saved.
pub(crate) async fn movie_availability_delay(c: &Connection) -> Result<i64> {
    let saved = c
        .query(
            "SELECT availability_delay_days FROM release_delay_policies WHERE media_type='movies'",
            (),
        )
        .await?
        .next()
        .await?
        .map(|row| row.get::<i64>(0))
        .transpose()?;
    Ok(saved.unwrap_or(0))
}

/// Shared profile/rank/size/cutoff checks for releases and already downloaded files.
#[derive(Default, Clone, Copy)]
pub(super) struct QualityAssessment {
    pub highest_allowed: bool,
    pub revision_bypass: bool,
}
enum ImportTarget<'a> {
    Owned(&'a crate::db::MediaTarget),
    EpisodeSet(&'a [i64]),
}

async fn import_evidence(
    c: &Connection,
    destination: Option<(ImportTarget<'_>, &str)>,
    quality_id: i64,
    parsed: &parser::ParsedRelease,
    evidence: &crate::custom_formats::Evidence,
    remembered: &mut Option<crate::custom_formats::PinnedScore>,
    render_error: impl FnOnce(crate::naming::destination::RenderFailure) -> SearchError,
) -> Result<crate::custom_formats::Evidence> {
    use crate::naming::destination::{
        DestinationError, preview_episode_set_destination_pin, resolve_owned_destination_pin,
    };
    // Keep the grabbed title and source facts intact. Only the filename changes at import.
    let mut updated = evidence.clone();
    if let Some((target, root)) = destination {
        let basename = evidence
            .filename
            .as_deref()
            .ok_or(SearchError("invalid_scan_file"))?;
        let revision = parsed
            .revision
            .as_ref()
            .ok_or(SearchError("scan_facts_invalid"))?;
        let path = match target {
            ImportTarget::Owned(target) => {
                resolve_owned_destination_pin(
                    c,
                    target,
                    root,
                    basename,
                    quality_id,
                    revision,
                    evidence.edition.as_deref(),
                    evidence,
                    // Not measured yet: this name is only matched against custom formats.
                    None,
                    remembered,
                )
                .await
            }
            ImportTarget::EpisodeSet(ids) => preview_episode_set_destination_pin(
                c, ids, root, basename, quality_id, revision, evidence, None, remembered,
            )
            .await
            .map(|d| d.destination),
        }
        .map_err(|e| match e {
            DestinationError::Db(error) => SearchError::from(error),
            DestinationError::Unavailable(_) => SearchError("release_storage_error"),
            DestinationError::Internal(_) => SearchError("scan_facts_invalid"),
            DestinationError::Render(failure) => render_error(failure),
        })?;
        updated.filename = std::path::Path::new(&path)
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned);
    }
    Ok(updated)
}

pub(super) async fn apply_quality(
    c: &Connection,
    media: MediaDomain,
    profile_id: Option<i64>,
    files: &[Option<i64>],
    runtime: Option<i64>,
    size_bytes: Option<u64>,
    parsed: &crate::search::parser::ParsedRelease,
    evidence: &crate::custom_formats::Evidence,
    original_language: Option<i64>,
    import: Option<(&crate::db::MediaTarget, &str)>,
    search_context: SearchContext,
    now: i64,
    result: &mut ReleaseDecision,
) -> Result<QualityAssessment> {
    let mut assessment = QualityAssessment::default();
    let tv = matches!(media, MediaDomain::Tv);
    let mut assumed = evidence.clone();
    // Only untagged TV releases inherit the series language, never file or override facts.
    if !tv || (import.is_none() && assumed.languages.is_none()) {
        crate::custom_formats::assume_original(&mut assumed.languages, original_language);
    }
    let evidence = &assumed;
    let quality = if let Some(name) = &parsed.quality_name {
        c.query("SELECT quality_id,min_size,max_size FROM quality_definitions WHERE media_type=? AND name=?",params![domain(media),name.as_str()]).await?.next().await?
    } else {
        None
    };
    if let Some(q) = quality {
        let quality_id = q.get::<i64>(0)?;
        result.quality_id = Some(quality_id);
        if let Some(profile_id) = profile_id {
            let profile = load_profile(c, media, profile_id).await?;
            let ranked = profile_ranks(&profile.items);
            if let Some((_, rank, allowed, min, max)) =
                ranked.iter().find(|(id, ..)| *id == quality_id)
            {
                assessment.highest_allowed = *allowed
                    && ranked
                        .iter()
                        .filter(|(_, _, allowed, _, _)| *allowed)
                        .map(|(_, rank, ..)| *rank)
                        .max()
                        == Some(*rank);
                if !allowed {
                    result.deny("quality_not_allowed")
                }
                let minimum = min.or(q.get::<Option<f64>>(1)?);
                let maximum = max.or(q.get::<Option<f64>>(2)?);
                if minimum.is_some() || maximum.is_some() {
                    if let Some((size, runtime)) = size_bytes
                        .filter(|v| *v > 0)
                        .zip(runtime.filter(|v| *v > 0))
                    {
                        let per_minute = size as f64 / (1024.0 * 1024.0 * runtime as f64);
                        if minimum.is_some_and(|v| per_minute < v)
                            || maximum.is_some_and(|v| per_minute > v)
                        {
                            result.deny("size_outside_profile")
                        }
                    } else if import.is_some() {
                        result.deny("size_or_runtime_unknown")
                    }
                }
                if let Some(policy) = profile.policy {
                    let formats = crate::custom_formats::catalog(c, media)
                        .await
                        .map_err(|error| settings_error(error, "custom_format_catalog_invalid"))?;
                    let mut naming_pin = None;
                    let destination = import_evidence(
                        c,
                        import.filter(|_| !formats.is_empty() && files.iter().any(Option::is_some))
                            .map(|(target, root)| (ImportTarget::Owned(target), root)),
                        quality_id,
                        parsed,
                        evidence,
                        &mut naming_pin,
                        |failure| {
                            eprintln!("{}",serde_json::json!({"level":"ERROR","event":"naming_render_failed","field":failure.field,"error_class":failure.class}));
                            SearchError("naming_render_failed")
                        },
                    )
                    .await?;
                    let renamed = destination.filename != evidence.filename;
                    let score = crate::custom_formats::score(
                        &formats,
                        media,
                        destination,
                        original_language,
                        policy.format_items.clone(),
                        !c.is_autocommit(),
                    )
                    .await?;
                    if score.score < i64::from(policy.min_format_score) {
                        result.deny("custom_format_minimum_score");
                    }
                    result.custom_formats = Some(score.clone());
                    if !tv && policy.language_id != Some(-1) {
                        let original = original_language
                            .filter(|v| *v > 0)
                            .and_then(|v| i32::try_from(v).ok());
                        let wants_original = policy.language_id == Some(-2);
                        let wanted = if wants_original {
                            original
                        } else {
                            policy.language_id
                        };
                        // Without catalog facts only a release that names a language can be
                        // checked. An unnamed one is in the original language, whichever it is.
                        match (&evidence.languages, wanted) {
                            (Some(ids), Some(id)) if id > 0 && ids.contains(&id) => {}
                            (None, _) if wants_original => {}
                            (Some(_), None) | (None, Some(_)) if original.is_none() => {
                                result.deny("original_language_unknown");
                            }
                            _ => result.deny("language_not_wanted"),
                        }
                    }
                    let cutoff = match policy.cutoff {
                        Cutoff::Quality { quality_id } => ranked
                            .iter()
                            .find(|(id, ..)| *id == quality_id)
                            .map(|(_, r, ..)| *r),
                        Cutoff::Group { position } => Some(position),
                    };
                    let mode = crate::revision_policy::read(c, media)
                        .await
                        .map_err(|error| SearchError(error.code()))?
                        .mode;
                    let anime = if let Some(ReleaseTarget::Tv { series_id, .. }) = &result.target {
                        c.query(
                            "SELECT series_type='anime' FROM library_settings WHERE series_id=?",
                            [*series_id],
                        )
                        .await?
                        .next()
                        .await?
                        .map(|r| r.get::<Option<i64>>(0))
                        .transpose()?
                        .flatten()
                            == Some(1)
                    } else {
                        false
                    };
                    let clock = revision::EvaluationClock::local(now).map_err(SearchError)?;
                    let context = revision::Context {
                        mode,
                        search: search_context,
                        anime,
                        queued: false,
                        clock,
                    };
                    let comparison_policy = revision::Profile {
                        upgrade_allowed: policy.upgrade_allowed,
                        cutoff_rank: cutoff,
                        cutoff_score: i64::from(policy.cutoff_format_score),
                        minimum_increment: i64::from(policy.min_upgrade_format_score),
                    };
                    let incoming = revision::Facts {
                        quality_id: Some(quality_id),
                        rank: Some(*rank),
                        revision: parsed.revision.as_ref(),
                        score: score.score,
                        group: evidence.release_group.as_deref(),
                        date_added: None,
                    };
                    // Only confirmed downloads have durable comparison evidence. Never
                    // displace an uncertain submission or grant an exception for a pack
                    // based on just one of its overlapping receipts.
                    if import.is_none()
                        && let Some(target) = &result.target
                    {
                        let mut rows = super::holders(c, None, target).await?;
                        while let Some(row) = rows.next().await? {
                            if row.get::<String>(2)? != "observed" {
                                continue;
                            }
                            let Some(raw) = row.get::<Option<String>>(3)? else {
                                break;
                            };
                            let old: crate::custom_formats::Evidence =
                                serde_json::from_str(&raw)
                                    .map_err(|_| SearchError("invalid_comparison_facts"))?;
                            let Some(name) = parser::parse(&old.title, tv)
                                .ok()
                                .and_then(|p| p.quality_name)
                            else {
                                break;
                            };
                            let Some(q) = c.query("SELECT quality_id FROM quality_definitions WHERE media_type=? AND name=?", params![domain(media),name]).await?.next().await? else { break };
                            let (old_id, old_rank) = known_rank(&ranked, Some(q.get(0)?));
                            if old_rank.is_none() {
                                break;
                            }
                            let old_score = crate::custom_formats::score(
                                &formats,
                                media,
                                old.clone(),
                                original_language,
                                policy.format_items.clone(),
                                !c.is_autocommit(),
                            )
                            .await?;
                            let current = revision::Facts {
                                quality_id: old_id,
                                rank: old_rank,
                                revision: old.revision.as_ref().map(|r| &r.value),
                                score: old_score.score,
                                group: old.release_group.as_deref(),
                                date_added: Some(row.get(4)?),
                            };
                            if !revision::compare(
                                &incoming,
                                &current,
                                &comparison_policy,
                                &revision::Context {
                                    queued: true,
                                    ..context
                                },
                            )
                            .allowed()
                            {
                                break;
                            }
                            result.upgrades.push(row.get(0)?);
                        }
                    }
                    let mut unique_files = std::collections::BTreeMap::new();
                    for &file in files.iter().flatten() {
                        *unique_files.entry(file).or_insert(0usize) += 1;
                    }
                    // A pack may contain files we won't import. Relax only release selection;
                    // the per-file replacement checks still apply at import time.
                    let pack = tv
                        && import.is_none()
                        && matches!(parsed.numbering, Some(parser::Numbering::Season { .. }));
                    let mut blocked = 0;
                    let mut disk_blocked_episodes = std::collections::BTreeSet::new();
                    let mut pack_reasons = Vec::new();
                    for (file, episode_count) in unique_files {
                        let column = if tv {
                            "episode_file_id"
                        } else {
                            "movie_file_id"
                        };
                        let existing = c.query(&format!("SELECT quality_id,revision_json,release_group,date_added FROM file_metadata WHERE media_type=? AND {column}=?"),params![domain(media),file]).await?.next().await?;
                        let (old_quality, old_revision, old_group, old_date) = match existing {
                            Some(row) => (
                                row.get::<Option<i64>>(0)?,
                                row.get::<Option<String>>(1)?,
                                row.get::<Option<String>>(2)?,
                                row.get::<Option<String>>(3)?,
                            ),
                            None => (None, None, None, None),
                        };
                        let (old_id, old_rank) = known_rank(&ranked, old_quality);
                        let old_revision = old_revision
                            .map(|s| {
                                serde_json::from_str::<crate::media_files::FileRevision>(&s)
                                    .map_err(|_| SearchError("existing_revision_invalid"))
                            })
                            .transpose()?;
                        if let Some(old) = &old_revision {
                            old.validate()
                                .map_err(|_| SearchError("existing_revision_invalid"))?;
                        }
                        let old_date = old_date.as_deref().and_then(timestamp);
                        let old_facts = crate::custom_formats::existing(c, media, file).await?;
                        let old_score = crate::custom_formats::score(
                            &formats,
                            media,
                            old_facts,
                            original_language,
                            policy.format_items.clone(),
                            !c.is_autocommit(),
                        )
                        .await?
                        .score;
                        let current = revision::Facts {
                            quality_id: old_id,
                            rank: old_rank,
                            revision: old_revision.as_ref(),
                            score: old_score,
                            group: old_group.as_deref(),
                            date_added: old_date,
                        };
                        if renamed && Some(*rank) == old_rank && score.score < old_score {
                            let before = crate::custom_formats::score(
                                &formats,
                                media,
                                evidence.clone(),
                                original_language,
                                policy.format_items.clone(),
                                !c.is_autocommit(),
                            )
                            .await?;
                            for reason in revision::compare_import(
                                &incoming,
                                &current,
                                mode,
                                Some(before.score),
                            ) {
                                result.deny(reason);
                            }
                            continue;
                        }
                        let comparison =
                            revision::compare(&incoming, &current, &comparison_policy, &context);
                        assessment.revision_bypass |= comparison.delay_bypass(tv, true, mode);
                        if pack && !comparison.reasons.is_empty() {
                            blocked += episode_count;
                            pack_reasons.extend(comparison.reasons);
                            if let Some(ReleaseTarget::Tv { episode_ids, .. }) = &result.target {
                                for (&episode_id, episode_file) in
                                    episode_ids.iter().zip(files.iter())
                                {
                                    if *episode_file == Some(file) {
                                        disk_blocked_episodes.insert(episode_id);
                                    }
                                }
                            }
                        } else {
                            for reason in comparison.reasons {
                                result.deny(reason);
                            }
                        }
                    }
                    if blocked > 0
                        && !crate::import_policy::read(c, media)
                            .await
                            .map_err(|_| SearchError("release_storage_error"))?
                            .media_management
                            .accepts_pack(files.len() - blocked, files.len())
                    {
                        for reason in pack_reasons {
                            result.deny(reason);
                        }
                    }
                    if import.is_none()
                        && let Some(target) = result.target.clone()
                    {
                        let history_check = super::decision_specs::HistoryCheck {
                            media,
                            target: &target,
                            title: &evidence.title,
                            context: search_context,
                            now,
                            pack,
                            disk_blocked_episodes: &disk_blocked_episodes,
                            ranked: &ranked,
                            formats: &formats,
                            format_items: &policy.format_items,
                            original_language,
                            incoming: &incoming,
                            comparison_policy: &comparison_policy,
                            rev_context: &context,
                        };
                        super::decision_specs::apply_history_guard(c, &history_check, result)
                            .await?;
                    }
                } else {
                    result.deny("quality_policy_unconfigured")
                }
            } else {
                result.deny("quality_not_allowed")
            }
        } else {
            result.deny("quality_profile_unconfigured")
        }
    } else {
        result.deny("quality_unknown")
    }
    Ok(assessment)
}

async fn load_profile(
    c: &Connection,
    media: MediaDomain,
    id: i64,
) -> Result<crate::quality_profiles::Profile> {
    crate::quality_profiles::fetch(c, domain(media), id)
        .await
        .map_err(|e| settings_error(e, "release_profile_error"))
}
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportOldQuality {
    pub file_id: i64,
    /// Null when the quality is unknown or not part of the profile.
    pub quality_id: Option<i64>,
    pub rank: Option<usize>,
    pub revision: Option<crate::media_files::FileRevision>,
    pub evidence: crate::custom_formats::Evidence,
    pub score: i64,
}
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ImportQualityAssessment {
    pub quality_id: i64,
    pub rank: usize,
    pub score: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score_before_rename: Option<i64>,
    pub format_ids: Vec<i64>,
    pub mode: crate::revision_policy::Mode,
    pub policy_fingerprint: String,
    pub evidence_fingerprint: String,
    pub originals: Vec<ImportOldQuality>,
    pub reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub naming_pin: Option<crate::custom_formats::PinnedScore>,
}
pub(super) fn facts_digest(value: &impl serde::Serialize) -> Result<String> {
    struct Sink {
        hash: ring::digest::Context,
        bytes: usize,
    }
    impl std::io::Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.bytes = self.bytes.saturating_add(bytes.len());
            if self.bytes > 64 * 1024 * 1024 {
                return Err(std::io::Error::other("comparison facts limit"));
            }
            self.hash.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut sink = Sink {
        hash: ring::digest::Context::new(&ring::digest::SHA256),
        bytes: 0,
    };
    serde_json::to_writer(&mut sink, value).map_err(|_| SearchError("comparison_facts_limit"))?;
    Ok(sink
        .hash
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}
/// A single assessment for the complete physical file. Reuses factual profile ranks,
/// CF evaluation and revision facts, deliberately without release-selection vetoes.
pub(super) async fn assess_downloaded_quality(
    c: &Connection,
    target: &ReleaseTarget,
    root: &str,
    profile_id: Option<i64>,
    files: &[Option<i64>],
    parsed: &parser::ParsedRelease,
    evidence: &crate::custom_formats::Evidence,
    original_language: Option<i64>,
    warmed: Option<&ImportQualityAssessment>,
) -> Result<ImportQualityAssessment> {
    let media = match target {
        ReleaseTarget::Tv { .. } => MediaDomain::Tv,
        ReleaseTarget::Movies { .. } => MediaDomain::Movies,
    };
    if files.len() > parser::MAX_DOWNLOADED_MEMBERS {
        return Err(SearchError("episode_match_limit"));
    }
    // The stored file gets the same assumption, so two unnamed languages compare as equal.
    let mut assumed = evidence.clone();
    if media == MediaDomain::Movies {
        crate::custom_formats::assume_original(&mut assumed.languages, original_language);
    }
    let evidence = &assumed;
    let quality_name = parsed
        .quality_name
        .as_deref()
        .ok_or(SearchError("quality_observation_required"))?;
    let row = c
        .query(
            "SELECT quality_id FROM quality_definitions WHERE media_type=? AND name=?",
            params![domain(media), quality_name],
        )
        .await?
        .next()
        .await?
        .ok_or(SearchError("quality_observation_required"))?;
    let quality_id: i64 = row.get(0)?;
    let profile = load_profile(
        c,
        media,
        profile_id.ok_or(SearchError("quality_profile_unconfigured"))?,
    )
    .await?;
    let ranked = profile_ranks(&profile.items);
    let rank = ranked
        .iter()
        .find(|(id, ..)| *id == quality_id)
        .map(|(_, rank, ..)| *rank)
        .ok_or(SearchError("quality_rank_unknown"))?;
    let policy = profile
        .policy
        .as_ref()
        .ok_or(SearchError("quality_policy_unconfigured"))?;
    let formats = crate::custom_formats::catalog(c, media)
        .await
        .map_err(|e| settings_error(e, "custom_format_catalog_invalid"))?;
    let mode = crate::revision_policy::read(c, media)
        .await
        .map_err(|e| SearchError(e.code()))?;
    let policy_fingerprint = facts_digest(&(&profile, &formats, &mode, original_language))?;
    let movie;
    let owner = match target {
        ReleaseTarget::Tv { episode_ids, .. } => ImportTarget::EpisodeSet(episode_ids),
        ReleaseTarget::Movies { movie_id } => {
            movie = crate::db::MediaTarget::Movie(*movie_id);
            ImportTarget::Owned(&movie)
        }
    };
    let mut naming_pin = warmed.and_then(|warm| warm.naming_pin.clone());
    let destination = import_evidence(
        c,
        (!formats.is_empty()).then_some((owner, root)),
        quality_id,
        parsed,
        evidence,
        &mut naming_pin,
        |failure| SearchError(failure.class),
    )
    .await?;
    let renamed = destination.filename != evidence.filename;
    let evidence_fingerprint = if renamed {
        facts_digest(&(evidence, &destination.filename))?
    } else {
        facts_digest(evidence)?
    };
    let score = if let Some(warm) = warmed {
        if warm.policy_fingerprint != policy_fingerprint
            || warm.evidence_fingerprint != evidence_fingerprint
            || warm.quality_id != quality_id
            || warm.rank != rank
        {
            return Err(SearchError("scan_preflight_changed"));
        }
        crate::custom_formats::Score {
            score: warm.score,
            format_ids: warm.format_ids.clone(),
        }
    } else {
        if !c.is_autocommit() {
            return Err(SearchError("scan_warm_required"));
        }
        crate::custom_formats::score(
            &formats,
            media,
            destination,
            original_language,
            policy.format_items.clone(),
            false,
        )
        .await?
    };
    let score_before_rename = if renamed && files.iter().any(Option::is_some) {
        if let Some(warm) = warmed {
            Some(
                warm.score_before_rename
                    .ok_or(SearchError("scan_preflight_changed"))?,
            )
        } else {
            Some(
                crate::custom_formats::score(
                    &formats,
                    media,
                    evidence.clone(),
                    original_language,
                    policy.format_items.clone(),
                    false,
                )
                .await?
                .score,
            )
        }
    } else {
        None
    };
    let warmed_originals: std::collections::BTreeMap<_, _> = warmed
        .into_iter()
        .flat_map(|w| w.originals.iter())
        .map(|o| (o.file_id, o))
        .collect();
    let mut originals = Vec::new();
    let mut original_bytes = 0usize;
    let mut reasons = std::collections::BTreeSet::new();
    let column = if media == MediaDomain::Tv {
        "episode_file_id"
    } else {
        "movie_file_id"
    };
    for file_id in files
        .iter()
        .flatten()
        .copied()
        .collect::<std::collections::BTreeSet<_>>()
    {
        let row=c.query(&format!("SELECT quality_id,substr(CAST(revision_json AS BLOB),1,1025) FROM file_metadata WHERE media_type=? AND {column}=?"),params![domain(media),file_id]).await?.next().await?;
        let (old_quality, raw) = match row {
            Some(row) => (row.get::<Option<i64>>(0)?, row.get::<Option<Vec<u8>>>(1)?),
            None => (None, None),
        };
        let (old_id, old_rank) = known_rank(&ranked, old_quality);
        let old_revision = raw
            .map(|raw| {
                if raw.len() > 1024 {
                    return Err(SearchError("existing_revision_invalid"));
                }
                let r: crate::media_files::FileRevision = serde_json::from_slice(&raw)
                    .map_err(|_| SearchError("existing_revision_invalid"))?;
                r.validate()
                    .map_err(|_| SearchError("existing_revision_invalid"))?;
                Ok(r)
            })
            .transpose()?;
        let old_evidence = crate::custom_formats::existing(c, media, file_id).await?;
        let old_score = if warmed.is_some() {
            let old = warmed_originals
                .get(&file_id)
                .ok_or(SearchError("scan_preflight_changed"))?;
            if old.quality_id != old_id
                || old.rank != old_rank
                || old.revision != old_revision
                || old.evidence != old_evidence
            {
                return Err(SearchError("scan_preflight_changed"));
            }
            old.score
        } else {
            crate::custom_formats::score(
                &formats,
                media,
                old_evidence.clone(),
                original_language,
                policy.format_items.clone(),
                false,
            )
            .await?
            .score
        };
        let incoming = revision::Facts {
            quality_id: Some(quality_id),
            rank: Some(rank),
            revision: parsed.revision.as_ref(),
            score: score.score,
            group: evidence.release_group.as_deref(),
            date_added: None,
        };
        let current = revision::Facts {
            quality_id: old_id,
            rank: old_rank,
            revision: old_revision.as_ref(),
            score: old_score,
            group: old_evidence.release_group.as_deref(),
            date_added: None,
        };
        reasons.extend(
            revision::compare_import(&incoming, &current, mode.mode, score_before_rename)
                .into_iter()
                .map(str::to_owned),
        );
        let original = ImportOldQuality {
            file_id,
            quality_id: old_id,
            rank: old_rank,
            revision: old_revision,
            evidence: old_evidence,
            score: old_score,
        };
        original_bytes = original_bytes.saturating_add(
            serde_json::to_vec(&original)
                .map_err(|_| SearchError("invalid_comparison_facts"))?
                .len(),
        );
        if original_bytes > 64 * 1024 * 1024 {
            return Err(SearchError("comparison_facts_limit"));
        }
        originals.push(original);
    }
    if warmed.is_some() && originals.len() != warmed_originals.len() {
        return Err(SearchError("scan_preflight_changed"));
    }
    Ok(ImportQualityAssessment {
        quality_id,
        rank,
        score: score.score,
        score_before_rename,
        format_ids: score.format_ids,
        mode: mode.mode,
        policy_fingerprint,
        evidence_fingerprint,
        originals,
        reasons: reasons.into_iter().collect(),
        naming_pin,
    })
}

/// A stored quality and its rank, when the profile has it.
fn known_rank(
    ranked: &[(i64, usize, bool, Option<f64>, Option<f64>)],
    quality: Option<i64>,
) -> (Option<i64>, Option<usize>) {
    quality
        .and_then(|id| ranked.iter().find(|(known, ..)| *known == id))
        .map_or((None, None), |(id, rank, ..)| (Some(*id), Some(*rank)))
}
fn profile_ranks(items: &[ProfileItem]) -> Vec<(i64, usize, bool, Option<f64>, Option<f64>)> {
    let mut ranked = Vec::new();
    for (rank, item) in items.iter().enumerate() {
        match item {
            ProfileItem::Quality(l) => {
                ranked.push((l.quality_id, rank, l.allowed, l.min_size, l.max_size))
            }
            ProfileItem::Group { allowed, items, .. } => {
                for l in items {
                    ranked.push((
                        l.quality_id,
                        rank,
                        *allowed && l.allowed,
                        l.min_size,
                        l.max_size,
                    ));
                }
            }
        }
    }
    ranked
}
pub(crate) async fn target_ranks(
    c: &Connection,
    target: &crate::db::MediaTarget,
) -> Result<Vec<(i64, usize)>> {
    let (media, column, id) = match target {
        crate::db::MediaTarget::Episode(id) => (
            MediaDomain::Tv,
            "series_id",
            c.query("SELECT series_id FROM episodes WHERE id=?", [*id])
                .await?
                .next()
                .await?
                .ok_or(SearchError("release_target_missing"))?
                .get::<i64>(0)?,
        ),
        crate::db::MediaTarget::Movie(id) => (MediaDomain::Movies, "movie_id", *id),
    };
    let profile = c
        .query(
            &format!("SELECT quality_profile_id FROM library_settings WHERE {column}=?"),
            [id],
        )
        .await?
        .next()
        .await?
        .ok_or(SearchError("release_profile_error"))?
        .get::<Option<i64>>(0)?
        .ok_or(SearchError("release_profile_error"))?;
    let profile = crate::quality_profiles::fetch(c, domain(media), profile)
        .await
        .map_err(|error| settings_error(error, "release_profile_error"))?;
    Ok(profile_ranks(&profile.items)
        .into_iter()
        .filter(|(_, _, allowed, ..)| *allowed)
        .map(|(id, rank, ..)| (id, rank))
        .collect())
}

fn blocklist_query(column: &str) -> String {
    format!(
        "SELECT 1 FROM blocklist_entries WHERE {column}=?1 AND source_title=?2
         UNION ALL SELECT 1 FROM snapshot_history_failures WHERE {column}=?1 AND source_title=?2 AND allowed_at IS NULL
         UNION ALL SELECT 1 FROM rss_candidates r JOIN download_failures f ON f.candidate_id=r.id
         LEFT JOIN search_release_identities i ON i.candidate_id=r.id
         WHERE r.{column}=?1 AND r.media_type=?3 AND f.allowed_at IS NULL AND
           ((f.blocklisted=1 AND r.title=?2 AND (f.policy_revision IS NOT NULL OR r.indexer_id=?4)) OR
            (r.indexer_id=?4 AND coalesce(i.digest,r.fingerprint)=?5)) LIMIT 1"
    )
}

// One indexer could otherwise suppress a title everywhere with a corrupt copy. Only a saved failure
// policy, recorded as its revision, opts in to blocking the title at every indexer.
#[tokio::test]
async fn a_default_title_block_applies_only_to_its_own_indexer() {
    let db = libsql::Builder::new_local(":memory:")
        .build()
        .await
        .unwrap();
    let c = db.connect().unwrap();
    c.execute_batch(
        "CREATE TABLE blocklist_entries(series_id,movie_id,source_title);
         CREATE TABLE snapshot_history_failures(series_id,movie_id,source_title,allowed_at);
         CREATE TABLE rss_candidates(id,series_id,movie_id,media_type,indexer_id,fingerprint,title);
         CREATE TABLE search_release_identities(candidate_id,digest);
         CREATE TABLE download_failures(candidate_id,blocklisted,policy_revision,allowed_at);
         INSERT INTO rss_candidates VALUES('c',NULL,1,'movies','hostile','failed','Film.2004.1080p');
         INSERT INTO download_failures VALUES('c',1,NULL,NULL);",
    )
    .await
    .unwrap();
    for (revision, indexer, blocked) in [
        (None, "hostile", true),
        (None, "trusted", false),
        (Some(1), "trusted", true),
    ] {
        c.execute("UPDATE download_failures SET policy_revision=?", [revision])
            .await
            .unwrap();
        let mut rows = c
            .query(
                &blocklist_query("movie_id"),
                params![1, "Film.2004.1080p", "movies", indexer, "another"],
            )
            .await
            .unwrap();
        let found = rows.next().await.unwrap().is_some();
        assert_eq!(found, blocked, "{revision:?} {indexer}");
    }
}

// A search receipt's candidate fingerprint is namespaced by its request UUID; only the separate
// identity digest names the same release in a later request. A failed release stays excluded
// through that digest alone, never through the request-scoped fingerprint.
#[tokio::test]
async fn failed_search_release_stays_excluded_across_request_ids() {
    let db = libsql::Builder::new_local(":memory:")
        .build()
        .await
        .unwrap();
    let c = db.connect().unwrap();
    c.execute_batch(
        "CREATE TABLE blocklist_entries(series_id,movie_id,source_title);
         CREATE TABLE snapshot_history_failures(series_id,movie_id,source_title,allowed_at);
         CREATE TABLE rss_candidates(id,series_id,movie_id,media_type,indexer_id,fingerprint,title);
         CREATE TABLE search_release_identities(candidate_id,digest);
         CREATE TABLE download_failures(candidate_id,blocklisted,policy_revision,allowed_at);",
    )
    .await
    .unwrap();
    let stable = crate::api::sha256_hex(b"release-guid");
    let namespaced = crate::api::sha256_hex(b"user_search/2f0c/The.Final.Cut.2004");
    let other = crate::api::sha256_hex(b"other-guid");
    c.execute_batch(&format!(
        "INSERT INTO rss_candidates VALUES('c',NULL,1,'movies','indexer','{namespaced}','The.Final.Cut.2004.1080p.WEB-DL');
         INSERT INTO search_release_identities VALUES('c','{stable}');
         INSERT INTO download_failures VALUES('c',0,NULL,NULL);"
    ))
    .await
    .unwrap();
    let sql = blocklist_query("movie_id");
    let title = "The.Final.Cut.2004.1080p.WEB-DL";
    let mut rows = c
        .query(
            &sql,
            params![1, title, "movies", "indexer", stable.as_str()],
        )
        .await
        .unwrap();
    assert!(
        rows.next().await.unwrap().is_some(),
        "a failed release must stay excluded under a new search request id"
    );
    for (movie, digest) in [(1, other.as_str()), (2, stable.as_str())] {
        let mut rows = c
            .query(&sql, params![movie, title, "movies", "indexer", digest])
            .await
            .unwrap();
        assert!(
            rows.next().await.unwrap().is_none(),
            "movie {movie} digest {digest} must not inherit the exclusion"
        );
    }
    // The title clause and the release clause both end when the user allows the release again.
    c.execute(
        "UPDATE download_failures SET blocklisted=1,allowed_at=5",
        (),
    )
    .await
    .unwrap();
    let mut rows = c
        .query(
            &sql,
            params![1, title, "movies", "indexer", stable.as_str()],
        )
        .await
        .unwrap();
    assert!(rows.next().await.unwrap().is_none());
}

#[tokio::test]
async fn media_management_skip_grab_space_does_not_skip_import_checks() {
    let dir = std::env::temp_dir().join(format!("hrrdarr-grab-space-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    {
        let db = crate::db::Database::open_local(dir.join("db"))
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        c.execute(
            "INSERT INTO series(id,title,path) VALUES(1,'Show',?)",
            [dir.to_str().unwrap()],
        )
        .await
        .unwrap();
        for skip in [false, true] {
            let mut policy = crate::import_policy::read(&c, MediaDomain::Tv)
                .await
                .unwrap();
            if let crate::import_policy::MediaManagementScope::Tv {
                skip_free_space_check_when_grabbing,
                ..
            } = &mut policy.media_management.scope
            {
                *skip_free_space_check_when_grabbing = skip;
            }
            c.execute(
                "UPDATE import_policies SET media_management_json=? WHERE media_type='tv'",
                [serde_json::to_string(&policy.media_management).unwrap()],
            )
            .await
            .unwrap();
            let mut decision = ReleaseDecision::reject("test");
            decision.target = Some(ReleaseTarget::Tv {
                series_id: 1,
                episode_ids: vec![1],
            });
            check_space(&c, Some(u64::MAX), &mut decision)
                .await
                .unwrap();
            assert_eq!(
                decision.reasons.iter().any(|r| r == "minimum_free_space"),
                !skip
            );
            assert!(
                !crate::import_policy::read(&c, MediaDomain::Tv)
                    .await
                    .unwrap()
                    .skip_free_space_check_when_importing
            );
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
#[tokio::test]
async fn failed_releases_seek_the_library_target_in_both_domains() {
    let dir = std::env::temp_dir().join(format!("hrrdarr-release-plan-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&dir).unwrap();
    {
        let db = crate::db::Database::open_local(dir.join("db"))
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        for (column, media) in [("series_id", "tv"), ("movie_id", "movies")] {
            let sql = format!("EXPLAIN QUERY PLAN {}", blocklist_query(column));
            let mut rows = c
                .query(&sql, params![1, "title", media, "indexer", "digest"])
                .await
                .unwrap();
            let mut plan = Vec::new();
            while let Some(row) = rows.next().await.unwrap() {
                plan.push(row.get::<String>(3).unwrap());
            }
            // A seek by domain alone still visits every historical candidate on every release.
            assert!(
                plan.iter()
                    .any(|step| step.starts_with("SEARCH r ")
                        && step.contains(&format!("{column}=?"))),
                "{media}: {plan:?}"
            );
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
