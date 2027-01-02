//! Downloaded filenames must independently agree with their trusted receipt target.
use super::{Disposition, ReleaseDecision, ReleaseTarget, SearchError, decision, parser};
use crate::{api::MediaDomain, db::MediaTarget};
use libsql::{Connection, params};

pub(crate) struct AcceptedFile {
    pub basename: String,
    pub root: String,
    pub quality_id: i64,
    pub revision_json: String,
    pub revision_binding: super::revision::Binding,
    pub edition: Option<String>,
    pub evidence: crate::custom_formats::Evidence,
}
pub(crate) struct DownloadedDecision {
    pub accepted: Option<AcceptedFile>,
    pub reasons: Vec<String>,
}
fn rejected(reason: &str) -> DownloadedDecision {
    DownloadedDecision {
        accepted: None,
        reasons: vec![reason.into()],
    }
}

pub(crate) struct AbsoluteMatches {
    pub(crate) ids: Vec<i64>,
    pub(crate) unverified_scene: bool,
}

// This retains the existing native scene-policy switch; upstream sceneSource/origin mapping
// is a separate unfinished contract. Local rescans deliberately do not call this resolver.
pub(crate) async fn absolute_candidates(
    c: &Connection,
    series_id: i64,
    scene: bool,
    episode: i64,
) -> super::Result<AbsoluteMatches> {
    if scene {
        let hits = absolute_hits(c, series_id, true, episode).await?;
        // A unique but unverified override must not fall through to another
        // episode with the same ordinary absolute number.
        if hits.ids.len() == 1 {
            return Ok(hits);
        }
    }
    absolute_hits(c, series_id, false, episode).await
}

/// Batched equivalent of `absolute_candidates` for multi-episode absolute ranges (at most two
/// queries regardless of range size), preserving unique-scene precedence, unverified-scene
/// refusal, and ordinary-column fallback per requested episode.
pub(crate) async fn absolute_range_candidates(
    c: &Connection,
    series_id: i64,
    scene: bool,
    episodes: &[i64],
) -> super::Result<std::collections::BTreeMap<i64, AbsoluteMatches>> {
    let unique: Vec<i64> = episodes
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    if unique.is_empty() {
        return Ok(std::collections::BTreeMap::new());
    }
    if !scene {
        return absolute_hits_batch(c, series_id, false, &unique).await;
    }
    let mut scene_hits = absolute_hits_batch(c, series_id, true, &unique).await?;
    let mut resolved = std::collections::BTreeMap::new();
    let mut fallback = Vec::new();
    for number in &unique {
        if let Some(hits) = scene_hits.remove(number)
            && hits.ids.len() == 1
        {
            resolved.insert(*number, hits);
        } else {
            fallback.push(*number);
        }
    }
    if !fallback.is_empty() {
        let plain = absolute_hits_batch(c, series_id, false, &fallback).await?;
        resolved.extend(plain);
    }
    Ok(resolved)
}

/// Which profile rules an import does not apply. Identity, naming and file checks always apply.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Waiver {
    #[cfg(test)]
    None,
    /// The size limits chose this release. The file's own size differs from the announced one, and
    /// refusing it after the download helps nobody.
    Size,
    /// The user accepted the file as it is.
    Profile,
}
/// Whether only the profile, and not the file itself, stands in the way of an import.
pub(crate) fn refused_by_profile(reasons: &[String]) -> bool {
    !reasons.is_empty() && reasons.iter().all(|reason| Waiver::Profile.covers(reason))
}
impl Waiver {
    fn covers(self, reason: &str) -> bool {
        let size = matches!(reason, "size_outside_profile" | "size_or_runtime_unknown");
        match self {
            #[cfg(test)]
            Self::None => false,
            Self::Size => size,
            Self::Profile => {
                size || matches!(
                    reason,
                    "quality_not_allowed"
                        | "language_not_wanted"
                        | "custom_format_minimum_score"
                        | "quality_profile_unconfigured"
                        | "quality_policy_unconfigured"
                        | "existing_quality_unknown"
                        | "cutoff_met"
                        | "not_quality_upgrade"
                        | "upgrades_disabled"
                        | "not_revision_upgrade"
                        | "revision_unknown"
                        | "revision_upgrade_disabled"
                        | "revision_age_unknown"
                        | "revision_too_old"
                        | "existing_revision_unknown"
                        | "repack_upgrade_disabled"
                        | "repack_group_mismatch"
                        | "anime_revision_group_mismatch"
                        | "custom_format_not_upgrade"
                        | "not_custom_format_upgrade"
                        | "not_custom_format_upgrade_after_rename"
                        | "custom_format_upgrade_increment"
                        | "episode_file_contains_more_episodes"
                )
            }
        }
    }
    async fn of(c: &Connection, candidate: &str) -> super::Result<Self> {
        let chosen = c
            .query(
                "SELECT 1 FROM download_processing WHERE candidate_id=? AND import_anyway=1",
                [candidate],
            )
            .await?
            .next()
            .await?
            .is_some();
        Ok(if chosen { Self::Profile } else { Self::Size })
    }
}

#[cfg(test)]
pub(crate) async fn evaluate_fresh_release(
    c: &Connection,
    target: &MediaTarget,
    filename: &str,
    size: u64,
) -> super::Result<DownloadedDecision> {
    // These numbering/quality cases model a newly observed release whose title
    // matches the test file stem. Legacy absent receipt evidence is tested separately.
    let stem = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(filename)
        .rsplit_once('.')
        .map_or(filename, |(s, _)| s);
    let tv = matches!(target, MediaTarget::Episode(_));
    let receipt = parser::parse(stem, tv)
        .ok()
        .map(|parsed| crate::custom_formats::parsed(stem, &parsed, tv, Some(size)));
    evaluate_with_evidence(c, target, filename, size, receipt).await
}
#[cfg(test)]
pub(crate) async fn evaluate_with_evidence(
    c: &Connection,
    target: &MediaTarget,
    filename: &str,
    size: u64,
    receipt: Option<crate::custom_formats::Evidence>,
) -> super::Result<DownloadedDecision> {
    evaluate_bound(
        c,
        target,
        filename,
        size,
        receipt,
        None,
        super::SearchContext::Rss,
        Waiver::None,
        false,
    )
    .await
}
pub(crate) async fn evaluate_owned(
    c: &Connection,
    target: &MediaTarget,
    filename: &str,
    size: u64,
    receipt: Option<crate::custom_formats::Evidence>,
    frozen: &crate::media_files::FileRevision,
    candidate: &str,
) -> super::Result<DownloadedDecision> {
    let id = uuid::Uuid::parse_str(candidate).map_err(|_| SearchError("release_target_missing"))?;
    let context = crate::commands::search::authority(c, id)
        .await
        .map_err(|_| SearchError("release_authority_changed"))?;
    let waiver = Waiver::of(c, candidate).await?;
    evaluate_bound(
        c,
        target,
        filename,
        size,
        receipt,
        Some(frozen),
        context,
        waiver,
        true,
    )
    .await
}
/// Why a file is not the video of its download, judged by its name alone.
fn video_refusal(basename: &str, tv: bool) -> Option<&'static str> {
    let Some((stem, extension)) = basename.rsplit_once('.') else {
        return Some("unsupported_file_type");
    };
    if !scan_extension_supported(extension, tv) {
        return Some(if crate::media_files::is_archive_extension(extension) {
            "archive_file"
        } else {
            "unsupported_file_type"
        });
    }
    stem.split(|c: char| !c.is_alphanumeric())
        .any(|v| v.eq_ignore_ascii_case("sample"))
        .then_some("sample_file")
}
/// The file of a single-title download that the grabbed release describes when its own name does
/// not: the largest video of a movie, or the only video of an episode. With several videos next
/// to each other, nothing says which one is the episode.
pub(crate) fn described_by_release<'a>(
    files: impl Iterator<Item = (usize, &'a str, u64)>,
    tv: bool,
) -> Option<usize> {
    let videos = files
        .filter(|(_, name, _)| {
            video_refusal(name.rsplit(['/', '\\']).next().unwrap_or(""), tv).is_none()
        })
        .collect::<Vec<_>>();
    if tv && videos.len() > 1 {
        return None;
    }
    videos
        .into_iter()
        .max_by_key(|(_, _, size)| *size)
        .map(|(index, _, _)| index)
}
#[allow(clippy::too_many_arguments)]
async fn evaluate_bound(
    c: &Connection,
    target: &MediaTarget,
    filename: &str,
    size: u64,
    receipt: Option<crate::custom_formats::Evidence>,
    frozen: Option<&crate::media_files::FileRevision>,
    context: super::SearchContext,
    waiver: Waiver,
    described: bool,
) -> super::Result<DownloadedDecision> {
    if filename.is_empty() || filename.len() > 4096 || filename.chars().any(char::is_control) {
        return Ok(rejected("invalid_filename"));
    }
    let basename = filename.rsplit(['/', '\\']).next().unwrap_or("");
    let tv = matches!(target, MediaTarget::Episode(_));
    if let Some(reason) = video_refusal(basename, tv) {
        return Ok(rejected(reason));
    }
    let stem = basename.rsplit_once('.').map_or(basename, |(stem, _)| stem);
    let release = receipt.as_ref().filter(|_| described).and_then(|receipt| {
        Some((
            receipt.title.clone(),
            parser::parse(&receipt.title, tv).ok()?,
        ))
    });
    // Obfuscated and home-made names say nothing. The grab already tied the release to this title.
    let title;
    let (stem, mut parsed) = match (parser::parse(stem, tv), release) {
        (Ok(mut parsed), Some((name, mut release))) => {
            if !tv
                && parsed.year.is_none()
                && parsed.imdb_id.is_none()
                && parsed.tmdb_id.is_none()
                && parser::normalize(&parsed.title) != parser::normalize(&release.title)
            {
                release.quality_name = release.quality_name.or(parsed.quality_name);
                title = name;
                (title.as_str(), release)
            } else {
                parsed.quality_name = parsed.quality_name.or(release.quality_name);
                (stem, parsed)
            }
        }
        (Ok(parsed), None) => (stem, parsed),
        (Err(_), Some((name, release))) => {
            title = name;
            (title.as_str(), release)
        }
        (Err(code), None) => return Ok(rejected(code)),
    };
    let (typed, root, profile, runtime, old_file) = match target {
        MediaTarget::Episode(id) => {
            let Some(r)=c.query("SELECT s.id,s.title,s.path,l.quality_profile_id,l.series_type,l.use_scene_numbering,e.season,e.number,e.runtime,e.episode_file_id,e.air_date,e.absolute_episode_number,e.scene_absolute_episode_number,e.scene_season_number,e.scene_episode_number,s.year FROM episodes e JOIN series s ON s.id=e.series_id LEFT JOIN library_settings l ON l.series_id=s.id WHERE e.id=?",[*id]).await?.next().await? else{return Ok(rejected("target_changed"))};
            let series_id = r.get::<i64>(0)?;
            let title = r.get::<String>(1)?;
            if !super::decision::TvTitle::new(&parsed.title).matches(&title, r.get(15)?) {
                return Ok(rejected("filename_target_mismatch"));
            }
            let Some(series_type) = r.get::<Option<String>>(4)? else {
                return Ok(rejected("series_type_unconfigured"));
            };
            let scene = r.get::<Option<i64>>(5)? == Some(1);
            let target_season = r.get::<i64>(6)?;
            let target_number = r.get::<i64>(7)?;
            let mismatch = match &parsed.numbering {
                Some(parser::Numbering::Episodes { season, episodes }) => {
                    if scene {
                        // This path owns one episode. A shared scene number needs a multi-file scan.
                        if let [number] = episodes.as_slice() {
                            let hits = crate::metadata::scene_cloud::resolve_scene_episodes(
                                c, series_id, *season, *number,
                            )
                            .await?;
                            match hits.as_slice() {
                                [] => {
                                    // An episode without any scene mapping imports by its ordinary
                                    // numbers, the same fallback search and decision use; a known
                                    // mapping is never overridden.
                                    let has_alt =
                                        !crate::metadata::scene_cloud::series_scene_coordinate_map(
                                            c, series_id,
                                        )
                                        .await?
                                        .get(&(target_season, target_number))
                                        .is_none_or(Vec::is_empty);
                                    if r.get::<Option<i64>>(13)?.is_none()
                                        && r.get::<Option<i64>>(14)?.is_none()
                                        && !has_alt
                                    {
                                        (*season != target_season
                                            || episodes.as_slice() != [target_number])
                                        .then_some("filename_target_mismatch")
                                    } else {
                                        Some("numbering_unsupported")
                                    }
                                }
                                [(matched_id, _, _, is_unverified)] => {
                                    if *matched_id != *id {
                                        Some("filename_target_mismatch")
                                    } else if *is_unverified {
                                        Some("scene_mapping_unverified")
                                    } else {
                                        None
                                    }
                                }
                                _ => Some("ambiguous_scene_number"),
                            }
                        } else {
                            Some("filename_target_mismatch")
                        }
                    } else {
                        (*season != target_season || episodes.as_slice() != [target_number])
                            .then_some("filename_target_mismatch")
                    }
                }
                Some(parser::Numbering::Daily { date, .. }) if series_type != "standard" => {
                    match_daily(c, series_id, *id, r.get::<Option<String>>(10)?, date).await?
                }
                Some(parser::Numbering::Absolute {
                    episodes,
                    special_episode,
                }) => {
                    if special_episode.is_some() || episodes.len() != 1 {
                        Some("filename_target_mismatch")
                    } else {
                        match_absolute(
                            c,
                            series_id,
                            *id,
                            scene,
                            r.get::<Option<i64>>(12)?,
                            r.get::<Option<i64>>(11)?,
                            episodes[0],
                        )
                        .await?
                    }
                }
                Some(parser::Numbering::SplitEpisode { .. }) => Some("split_episode"),
                Some(parser::Numbering::MultiSeason { .. }) => Some("multi_season_pack"),
                Some(parser::Numbering::PartialSeason { .. }) => Some("partial_season_pack"),
                _ => Some("filename_target_mismatch"),
            };
            if let Some(reason) = mismatch {
                return Ok(rejected(reason));
            }
            if super::downloaded_specs::missing_required_absolute_single(
                c,
                series_id,
                &series_type,
                *id,
                target_season,
                r.get::<Option<i64>>(11)?,
                chrono::Utc::now().timestamp(),
            )
            .await?
            {
                return Ok(rejected("episode_absolute_number_unknown"));
            }
            (
                ReleaseTarget::Tv {
                    series_id,
                    episode_ids: vec![*id],
                },
                r.get::<String>(2)?,
                r.get::<Option<i64>>(3)?,
                r.get::<Option<i64>>(8)?,
                r.get::<Option<i64>>(9)?,
            )
        }
        MediaTarget::Movie(id) => {
            let Some(r)=c.query("SELECT d.id,d.title,d.year,d.secondary_year,m.path,l.quality_profile_id,d.runtime,f.id,d.tmdb_id,d.imdb_id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id LEFT JOIN library_settings l ON l.movie_id=m.id LEFT JOIN movie_files f ON f.movie_id=m.id WHERE m.id=?",[*id]).await?.next().await? else{return Ok(rejected("target_changed"))};
            let metadata_id = r.get::<i64>(0)?;
            let title = r.get::<String>(1)?;
            let year = r.get::<Option<i64>>(2)?;
            let secondary = r.get::<Option<i64>>(3)?;
            let root = r.get::<String>(4)?;
            let profile = r.get::<Option<i64>>(5)?;
            let runtime = r.get::<Option<i64>>(6)?;
            let old = r.get::<Option<i64>>(7)?;
            let stored_tmdb = r.get::<Option<i64>>(8)?;
            let stored_imdb = r.get::<Option<String>>(9)?;
            let tmdb_conflict = parsed
                .tmdb_id
                .is_some_and(|t| stored_tmdb.is_some_and(|s| s != i64::from(t)));
            let imdb_conflict = parsed.imdb_id.as_deref().is_some_and(|i| {
                stored_imdb
                    .as_deref()
                    .is_some_and(|s| !s.eq_ignore_ascii_case(i))
            });
            if tmdb_conflict
                || imdb_conflict
                || other_movie_owns_id(c, *id, parsed.tmdb_id, parsed.imdb_id.as_deref()).await?
            {
                return Ok(rejected("filename_target_mismatch"));
            }
            let id_matched = parsed
                .tmdb_id
                .is_some_and(|t| stored_tmdb == Some(i64::from(t)))
                || parsed.imdb_id.as_deref().is_some_and(|i| {
                    stored_imdb
                        .as_deref()
                        .is_some_and(|s| s.eq_ignore_ascii_case(i))
                });
            if parsed.year.is_some() && parsed.year != year && parsed.year != secondary {
                return Ok(rejected("filename_year_mismatch"));
            }
            let titles = parser::TitleChoices::new(stem, Some(&parsed));
            let mut rank = titles.rank(&title);
            if rank != Some(titles.full_rank()) {
                let mut rows = c
                    .query(
                        "SELECT title FROM movie_alternative_titles WHERE metadata_id=? LIMIT 1001",
                        [metadata_id],
                    )
                    .await?;
                let mut count = 0;
                while let Some(r) = rows.next().await? {
                    count += 1;
                    if count > 1000 {
                        return Err(SearchError("library_match_limit"));
                    }
                    rank = rank.max(titles.rank(&r.get::<String>(0)?));
                }
            }
            if let Some(rank) = rank {
                titles.apply(rank, &mut parsed);
            } else if !id_matched {
                return Ok(rejected("filename_target_mismatch"));
            }
            (
                ReleaseTarget::Movies { movie_id: *id },
                root,
                profile,
                runtime,
                old,
            )
        }
    };
    if size == 0 {
        return Ok(rejected("empty_file"));
    }
    let release_observation = receipt.as_ref().and_then(|e| e.revision.as_ref());
    let revision_binding = if let Some(frozen) = frozen {
        frozen
            .validate()
            .map_err(|_| SearchError("revision_evidence_invalid"))?;
        let filename =
            super::revision::Observation::from_parsed(&parsed).filter(|v| v.explicit_marker);
        if filename.as_ref().is_some_and(|v| v.value != *frozen)
            || release_observation.is_some_and(|v| v.value != *frozen)
        {
            return Ok(rejected("revision_evidence_conflict"));
        }
        super::revision::Binding {
            version: 1,
            release: release_observation.cloned(),
            filename,
            effective: frozen.clone(),
        }
    } else {
        match super::revision::reconcile(release_observation, &parsed) {
            Ok(binding) => binding,
            Err(reason) => return Ok(rejected(reason)),
        }
    };
    parsed.revision = Some(revision_binding.effective.clone());
    let mut result = ReleaseDecision {
        target: Some(typed),
        disposition: Disposition::Accept,
        reasons: vec![],
        not_before: None,
        quality_id: None,
        parsed: Some(parsed.clone()),
        indexer_flags: None,
        preference: None,
        custom_formats: None,
        held_by: None,
        upgrades: Vec::new(),
    };

    let mut evidence = crate::custom_formats::parsed(stem, &parsed, tv, Some(size));
    if let Some(receipt) = receipt {
        crate::custom_formats::validate_evidence(
            if tv {
                MediaDomain::Tv
            } else {
                MediaDomain::Movies
            },
            &receipt,
        )
        .map_err(SearchError)?;
        merge_receipt(&mut evidence, receipt);
    }
    crate::custom_formats::populate_quality(c, &mut evidence, parsed.quality_name.as_deref(), tv)
        .await?;
    evidence.filename = Some(basename.to_owned());
    evidence.revision = revision_binding
        .release
        .clone()
        .or_else(|| revision_binding.filename.clone());
    let original = original_language(c, target).await?;
    decision::apply_quality(
        c,
        if tv {
            MediaDomain::Tv
        } else {
            MediaDomain::Movies
        },
        profile,
        &[old_file],
        runtime,
        Some(size),
        &parsed,
        &evidence,
        original,
        Some((target, &root)),
        context,
        chrono::Utc::now().timestamp(),
        &mut result,
    )
    .await?;
    if let MediaTarget::Episode(id) = target
        && super::downloaded_specs::has_more_episodes_on_disk(c, &[old_file], &[*id]).await?
    {
        result.deny("episode_file_contains_more_episodes");
    }
    result.reasons.retain(|reason| !waiver.covers(reason));
    if !result.reasons.is_empty() {
        return Ok(DownloadedDecision {
            accepted: None,
            reasons: result.reasons,
        });
    }
    Ok(DownloadedDecision {
        accepted: Some(AcceptedFile {
            basename: basename.into(),
            root,
            quality_id: result.quality_id.ok_or(SearchError("quality_unknown"))?,
            revision_json: serde_json::to_string(&revision_binding.effective)
                .map_err(|_| SearchError("revision_evidence_invalid"))?,
            revision_binding,
            edition: parsed.edition,
            evidence,
        }),
        reasons: vec![],
    })
}

/// Daily (air-date) matching: an exact string match against the episode's air
/// date, no tolerance window (Sonarr's EpisodeRepository.FindOneByAirDate).
/// When more than one episode in the series shares that date, specials
/// (season 0) are excluded first; the match is only resolved if that leaves
/// exactly one regular episode -- which must be this target, or the file
/// belongs to that other regular episode instead -- otherwise it stays
/// ambiguous rather than guessing.
async fn match_daily(
    c: &Connection,
    series_id: i64,
    episode_id: i64,
    target_air_date: Option<String>,
    date: &str,
) -> super::Result<Option<&'static str>> {
    let Some(air_date) = target_air_date else {
        return Ok(Some("episode_air_date_unknown"));
    };
    if air_date != date {
        return Ok(Some("filename_target_mismatch"));
    }
    let candidates = daily_candidates(c, series_id, date).await?;
    if candidates.len() == 1 {
        return Ok((candidates[0] != episode_id).then_some("filename_target_mismatch"));
    }
    Ok(Some("ambiguous_air_date_match"))
}

// Shared by release selection and downloaded-target validation. Resolve identity before
// accumulating monitoring/runtime/file facts, so excluded specials cannot affect policy.
pub(crate) async fn daily_candidates(
    c: &Connection,
    series_id: i64,
    date: &str,
) -> super::Result<Vec<i64>> {
    let mut rows = c
        .query(
            "SELECT id,season FROM episodes WHERE series_id=? AND air_date=? LIMIT 1001",
            params![series_id, date],
        )
        .await?;
    let mut all = Vec::new();
    while let Some(row) = rows.next().await? {
        if all.len() == 1000 {
            return Err(SearchError("episode_match_limit"));
        }
        all.push((row.get::<i64>(0)?, row.get::<i64>(1)?));
    }
    if all.len() > 1 {
        all.retain(|(_, season)| *season > 0);
    }
    Ok(all.into_iter().map(|(id, _)| id).collect())
}

/// Retain verification only for the coordinate actually used to resolve the release.
async fn absolute_hits(
    c: &Connection,
    series_id: i64,
    scene: bool,
    number: i64,
) -> super::Result<AbsoluteMatches> {
    let column = if scene {
        "scene_absolute_episode_number"
    } else {
        "absolute_episode_number"
    };
    let mut rows = c.query(
        &format!("SELECT id, unverified_scene_numbering FROM episodes WHERE series_id=? AND {column}=? LIMIT 1001"),
        params![series_id, number],
    ).await?;
    let mut ids = Vec::new();
    let mut unverified_scene = false;
    while let Some(row) = rows.next().await? {
        if ids.len() == 1000 {
            return Err(SearchError("episode_match_limit"));
        }
        ids.push(row.get::<i64>(0)?);
        unverified_scene |= scene && row.get::<Option<i64>>(1)? == Some(1);
    }
    Ok(AbsoluteMatches {
        ids,
        unverified_scene,
    })
}

async fn absolute_hits_batch(
    c: &Connection,
    series_id: i64,
    scene: bool,
    numbers: &[i64],
) -> super::Result<std::collections::BTreeMap<i64, AbsoluteMatches>> {
    let column = if scene {
        "scene_absolute_episode_number"
    } else {
        "absolute_episode_number"
    };
    let body = serde_json::to_string(numbers).map_err(|_| SearchError("episode_match_limit"))?;
    let mut rows = c
        .query(
            &format!(
                "SELECT {column}, id, unverified_scene_numbering FROM episodes
                 WHERE series_id=?1 AND {column} IN (SELECT value FROM json_each(?2))
                 ORDER BY id LIMIT 10001"
            ),
            params![series_id, body],
        )
        .await?;
    let mut result: std::collections::BTreeMap<i64, AbsoluteMatches> =
        std::collections::BTreeMap::new();
    let mut scanned = 0usize;
    while let Some(row) = rows.next().await? {
        scanned += 1;
        if scanned > 10_000 {
            return Err(SearchError("episode_match_limit"));
        }
        let number = row.get::<i64>(0)?;
        let entry = result.entry(number).or_insert_with(|| AbsoluteMatches {
            ids: Vec::new(),
            unverified_scene: false,
        });
        if entry.ids.len() == 1000 {
            return Err(SearchError("episode_match_limit"));
        }
        entry.ids.push(row.get::<i64>(1)?);
        entry.unverified_scene |= scene && row.get::<Option<i64>>(2)? == Some(1);
    }
    Ok(result)
}

/// Absolute (anime) matching, mirroring Sonarr's ParsingService.GetAnimeEpisodes:
/// when the series uses scene numbering, a scene_absolute_episode_number match
/// is used only if it resolves to exactly one episode in the series; an empty
/// or ambiguous scene-column result is discarded (not rejected) and matching
/// retries against the plain absolute_episode_number column, which is also
/// used directly when the series does not use scene numbering. A second
/// episode sharing that final column's value is an unresolved ambiguity
/// (Sonarr's Find(seriesId, absoluteEpisodeNumber) uses `.SingleOrDefault()`,
/// which rejects rather than picks a duplicate).
async fn match_absolute(
    c: &Connection,
    series_id: i64,
    episode_id: i64,
    scene: bool,
    target_scene_absolute: Option<i64>,
    target_absolute: Option<i64>,
    episode: i64,
) -> super::Result<Option<&'static str>> {
    let hits = absolute_candidates(c, series_id, scene, episode).await?;
    if hits.unverified_scene {
        return Ok(Some("scene_mapping_unverified"));
    }
    match hits.ids.len() {
        0 => {
            if target_absolute.is_none() && (!scene || target_scene_absolute.is_none()) {
                Ok(Some("episode_absolute_number_unknown"))
            } else {
                Ok(Some("filename_target_mismatch"))
            }
        }
        1 => Ok((hits.ids[0] != episode_id).then_some("filename_target_mismatch")),
        _ => Ok(Some("ambiguous_absolute_match")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn receipt_facts_outrank_renamed_path_tokens() {
        let evidence =
            |title: &str, languages, group: Option<&str>| crate::custom_formats::Evidence {
                version: 1,
                revision: None,
                title: title.into(),
                filename: None,
                languages,
                release_group: group.map(str::to_owned),
                indexer_flags: None,
                release_type: None,
                size: None,
                year: Some(2020),
                edition: None,
                source: 0,
                resolution: 0,
                modifier: 0,
            };
        let mut renamed = evidence(
            "Harbor.2020.German.1080p-RENAMED",
            Some(vec![4]),
            Some("RENAMED"),
        );
        merge_receipt(
            &mut renamed,
            evidence(
                "Harbor.2020.French.1080p-GROUP",
                Some(vec![2]),
                Some("GROUP"),
            ),
        );
        assert_eq!(renamed.languages, Some(vec![2]));
        assert_eq!(renamed.release_group.as_deref(), Some("GROUP"));
        // The path still fills facts the receipt never recorded.
        let mut sparse = evidence(
            "Harbor.2020.German.1080p-RENAMED",
            Some(vec![4]),
            Some("RENAMED"),
        );
        merge_receipt(&mut sparse, evidence("Harbor.2020.1080p", None, None));
        assert_eq!(sparse.languages, Some(vec![4]));
        assert_eq!(sparse.release_group.as_deref(), Some("RENAMED"));
        assert_eq!(sparse.title, "Harbor.2020.1080p");
        // A measured empty list must not be refilled from a renamed path's language token.
        let mut measured = evidence(
            "Harbor.2020.German.1080p-RENAMED",
            Some(vec![4]),
            Some("RENAMED"),
        );
        merge_receipt(
            &mut measured,
            evidence("Harbor.2020.1080p", Some(vec![]), None),
        );
        assert_eq!(measured.languages, Some(vec![]));
    }
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    #[tokio::test]
    async fn downloaded_files_require_exact_target_quality_and_size() {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-downloaded-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = crate::db::Database::open_local(scratch.0.join("db"))
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        // Any (-1) keeps this fixture language-unrestricted; Original (-2) requires audio matching.
        c.execute_batch("INSERT INTO series(id,title,year,path)VALUES(1,'The Harbor',2020,'/fictional/tv'); INSERT INTO seasons(series_id,number)VALUES(1,1);INSERT INTO episodes(id,series_id,season,number,title,runtime)VALUES(1,1,1,1,'Pilot',45);INSERT INTO movie_metadata(id,title,year,runtime)VALUES(1,'Harbor',2020,100);INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/fictional/movie');INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD');INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',3,0,1),(2,'movies',3,0,1);INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',1,3,0,0,1,NULL),(2,'movies',1,3,0,0,1,-1);INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',1,1,'standard',0);INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)VALUES('movies',1,2,'released');").await.unwrap();
        for (target, name, reason) in [
            (
                MediaTarget::Episode(1),
                "Harbor.S01E02.1080p.WEB-DL.mkv",
                "filename_target_mismatch",
            ),
            (
                MediaTarget::Episode(1),
                "Harbor.2021.S01E01.1080p.WEB-DL.mkv",
                "filename_target_mismatch",
            ),
            (
                MediaTarget::Movie(1),
                "Harbor.2021.1080p.WEB-DL.mkv",
                "filename_year_mismatch",
            ),
            (
                MediaTarget::Episode(1),
                "Harbor.S01E01.sample.1080p.WEB-DL.mkv",
                "sample_file",
            ),
            (
                MediaTarget::Movie(1),
                "Harbor.2020.sample.1080p.WEB-DL.mkv",
                "sample_file",
            ),
            (
                MediaTarget::Episode(1),
                "Harbor.S01E01.1080p.Bluray.mkv",
                "quality_not_allowed",
            ),
            (
                MediaTarget::Movie(1),
                "Harbor.2020.1080p.Bluray.mkv",
                "quality_not_allowed",
            ),
        ] {
            let result = evaluate_fresh_release(&c, &target, name, 1073741824)
                .await
                .unwrap();
            assert!(result.accepted.is_none(), "{name}");
            assert!(
                result.reasons.iter().any(|r| r == reason),
                "{name}: {:?}",
                result.reasons
            );
        }
        for (target, name) in [
            (
                MediaTarget::Episode(1),
                "folder/Harbor.S01E01.1080p.WEB-DL.mkv",
            ),
            (
                MediaTarget::Episode(1),
                "Harbor.2020.S01E01.1080p.WEB-DL.mkv",
            ),
            (MediaTarget::Movie(1), "folder/Harbor.2020.1080p.WEB-DL.mkv"),
        ] {
            let accepted = evaluate_fresh_release(&c, &target, name, 1073741824)
                .await
                .unwrap()
                .accepted
                .unwrap();
            assert_eq!(accepted.quality_id, 3);
            assert!(!accepted.basename.contains('/'));
        }
        // The name carries no language, so it is taken to be in the movie's own (1, English).
        c.execute("UPDATE movie_metadata SET original_language=1", ())
            .await
            .unwrap();
        for language in [-2, 0, 1, 57, -1] {
            c.execute(
                "UPDATE quality_profile_policies SET language_id=? WHERE media_type='movies'",
                [language],
            )
            .await
            .unwrap();
            let result = evaluate_fresh_release(
                &c,
                &MediaTarget::Movie(1),
                "Harbor.2020.1080p.WEB-DL.mkv",
                1073741824,
            )
            .await
            .unwrap();
            let wanted = [-1, -2, 1].contains(&language);
            assert_eq!(result.accepted.is_some(), wanted, "{language}");
            assert_eq!(
                result.reasons.contains(&"language_not_wanted".into()),
                !wanted
            );
            assert!(
                evaluate_fresh_release(
                    &c,
                    &MediaTarget::Episode(1),
                    "Harbor.S01E01.1080p.WEB-DL.mkv",
                    1073741824
                )
                .await
                .unwrap()
                .accepted
                .is_some()
            );
        }
        let tiny = evaluate_fresh_release(
            &c,
            &MediaTarget::Episode(1),
            "Harbor.S01E01.1080p.WEB-DL.mkv",
            1,
        )
        .await
        .unwrap();
        assert!(tiny.reasons.iter().any(|r| r == "size_outside_profile"));
        c.execute_batch("INSERT INTO episode_files(id,series_id,path)VALUES(1,1,'/fictional/tv/old.mkv');UPDATE episodes SET episode_file_id=1 WHERE id=1;INSERT INTO file_metadata(media_type,episode_file_id,quality_id)VALUES('tv',1,3);INSERT INTO movie_files(id,movie_id,path)VALUES(1,1,'/fictional/movie/old.mkv');INSERT INTO file_metadata(media_type,movie_file_id,quality_id)VALUES('movies',1,3);").await.unwrap();
        for (target, name) in [
            (MediaTarget::Episode(1), "Harbor.S01E01.1080p.WEB-DL.mkv"),
            (MediaTarget::Movie(1), "Harbor.2020.1080p.WEB-DL.mkv"),
        ] {
            let result = evaluate_fresh_release(&c, &target, name, 1073741824)
                .await
                .unwrap();
            assert!(
                result.accepted.is_none(),
                "existing cutoff file cannot be replaced by same quality"
            );
        }
    }

    #[tokio::test]
    async fn daily_and_absolute_numbering_match_real_episode_data() {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "hrrdarr-downloaded-numbering-{}",
            uuid::Uuid::new_v4()
        )));
        std::fs::create_dir(&scratch.0).unwrap();
        let db = crate::db::Database::open_local(scratch.0.join("db"))
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        c.execute_batch(
            "INSERT INTO quality_profiles VALUES(9,'tv','HD');\
             INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(9,'tv',3,0,1);\
             INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(9,'tv',1,3,0,0,1,NULL);\
             INSERT INTO series(id,title,path)VALUES(10,'Nightly','/fictional/tv-daily');\
             INSERT INTO seasons(series_id,number)VALUES(10,0),(10,1);\
             INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',10,9,'daily',0);\
             INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date)VALUES\
                (101,10,1,1,'Regular airing alone',45,'2024-05-14'),\
                (102,10,1,2,'First of a same-day pair',45,'2024-05-15'),\
                (103,10,1,3,'Second of a same-day pair',45,'2024-05-15'),\
                (104,10,1,4,'Undated episode',45,NULL),\
                (105,10,0,1,'Special sharing the regular episode date',45,'2024-05-14'),\
                (106,10,0,2,'Special that collides with a unique regular episode',45,'2024-05-16'),\
                (107,10,1,5,'The regular episode that actually owns that date',45,'2024-05-16');\
             INSERT INTO series(id,title,path)VALUES(20,'Aurora','/fictional/tv-anime');\
             INSERT INTO seasons(series_id,number)VALUES(20,1);\
             INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',20,9,'anime',0);\
             INSERT INTO episodes(id,series_id,season,number,title,runtime,absolute_episode_number)VALUES\
                (201,20,1,1,'Unique absolute number',45,23),\
                (202,20,1,2,'First of a duplicate pair',45,24),\
                (203,20,1,3,'Second of a duplicate pair',45,24),\
                (204,20,1,4,'Missing absolute number',45,NULL);\
             INSERT INTO series(id,title,path)VALUES(21,'Borealis','/fictional/tv-anime-scene');\
             INSERT INTO seasons(series_id,number)VALUES(21,1);\
             INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',21,9,'anime',1);\
             INSERT INTO episodes(id,series_id,season,number,title,runtime,absolute_episode_number,scene_absolute_episode_number)VALUES\
                (301,21,1,1,'Scene-numbered episode',45,999,50),\
                (302,21,1,2,'No scene mapping, falls back to the plain column',45,51,NULL),\
                (303,21,1,3,'Shares a scene number but is unique on the plain column',45,60,60),\
                (304,21,1,4,'Collides on the scene number only',45,70,60);",
        )
        .await
        .unwrap();

        // Daily: an exact air-date match succeeds even though a season-0 special
        // shares the same date (upstream excludes specials when disambiguating).
        let accepted = evaluate_fresh_release(
            &c,
            &MediaTarget::Episode(101),
            "Nightly.2024.05.14.1080p.WEB-DL.mkv",
            1073741824,
        )
        .await
        .unwrap()
        .accepted
        .unwrap();
        assert_eq!(accepted.quality_id, 3);

        // Daily: two regular (non-special) episodes share the same air date, so
        // matching either of them by date alone is ambiguous.
        let ambiguous = evaluate_fresh_release(
            &c,
            &MediaTarget::Episode(102),
            "Nightly.2024.05.15.1080p.WEB-DL.mkv",
            1073741824,
        )
        .await
        .unwrap();
        assert!(ambiguous.accepted.is_none());
        assert!(
            ambiguous
                .reasons
                .iter()
                .any(|r| r == "ambiguous_air_date_match"),
            "{:?}",
            ambiguous.reasons
        );

        // Daily: the target episode has no recorded air date, so it can never be
        // verified against a parsed date -- this is a distinct, honest reason
        // from a plain mismatch.
        let unknown = evaluate_fresh_release(
            &c,
            &MediaTarget::Episode(104),
            "Nightly.2024.01.01.1080p.WEB-DL.mkv",
            1073741824,
        )
        .await
        .unwrap();
        assert!(unknown.accepted.is_none());
        assert!(
            unknown
                .reasons
                .iter()
                .any(|r| r == "episode_air_date_unknown"),
            "{:?}",
            unknown.reasons
        );

        // Daily: the target is a special that shares its date with exactly one
        // regular episode. Upstream resolves that collision to the regular
        // episode, so this file belongs to episode 107, not this special --
        // a mismatch, not an ambiguity.
        let mismatch = evaluate_fresh_release(
            &c,
            &MediaTarget::Episode(106),
            "Nightly.2024.05.16.1080p.WEB-DL.mkv",
            1073741824,
        )
        .await
        .unwrap();
        assert!(mismatch.accepted.is_none());
        assert!(
            mismatch
                .reasons
                .iter()
                .any(|r| r == "filename_target_mismatch"),
            "{:?}",
            mismatch.reasons
        );

        // Absolute (anime, no scene numbering): a unique absolute number matches.
        let accepted = evaluate_fresh_release(
            &c,
            &MediaTarget::Episode(201),
            "Aurora - 023 1080p WEB-DL.mkv",
            1073741824,
        )
        .await
        .unwrap()
        .accepted
        .unwrap();
        assert_eq!(accepted.quality_id, 3);

        // Absolute: a parsed number that matches no episode's absolute number is a
        // plain mismatch, not an ambiguous or missing-data condition.
        let mismatch = evaluate_fresh_release(
            &c,
            &MediaTarget::Episode(201),
            "Aurora - 999 1080p WEB-DL.mkv",
            1073741824,
        )
        .await
        .unwrap();
        assert!(mismatch.accepted.is_none());
        assert!(
            mismatch
                .reasons
                .iter()
                .any(|r| r == "filename_target_mismatch"),
            "{:?}",
            mismatch.reasons
        );

        // Absolute: two episodes share the same absolute number, so picking
        // either one for that number is ambiguous.
        let ambiguous = evaluate_fresh_release(
            &c,
            &MediaTarget::Episode(202),
            "Aurora - 024 1080p WEB-DL.mkv",
            1073741824,
        )
        .await
        .unwrap();
        assert!(ambiguous.accepted.is_none());
        assert!(
            ambiguous
                .reasons
                .iter()
                .any(|r| r == "ambiguous_absolute_match"),
            "{:?}",
            ambiguous.reasons
        );

        // Absolute: the target episode has no absolute number recorded.
        let unknown = evaluate_fresh_release(
            &c,
            &MediaTarget::Episode(204),
            "Aurora - 025 1080p WEB-DL.mkv",
            1073741824,
        )
        .await
        .unwrap();
        assert!(unknown.accepted.is_none());
        assert!(
            unknown
                .reasons
                .iter()
                .any(|r| r == "episode_absolute_number_unknown"),
            "{:?}",
            unknown.reasons
        );

        // Absolute (anime, scene numbering enabled): matches against
        // scene_absolute_episode_number, not the plain absolute_episode_number
        // (999) recorded on the same row.
        let accepted = evaluate_fresh_release(
            &c,
            &MediaTarget::Episode(301),
            "Borealis - 050 1080p WEB-DL.mkv",
            1073741824,
        )
        .await
        .unwrap()
        .accepted
        .unwrap();
        assert_eq!(accepted.quality_id, 3);

        // Absolute (anime, scene numbering enabled, but this episode has no
        // scene mapping): the scene column has zero hits for 51, so matching
        // falls back to the plain absolute_episode_number column, mirroring
        // Sonarr's GetAnimeEpisodes falling back to FindEpisode(series,
        // absoluteEpisodeNumber) when the scene lookup finds nothing.
        let accepted = evaluate_fresh_release(
            &c,
            &MediaTarget::Episode(302),
            "Borealis - 051 1080p WEB-DL.mkv",
            1073741824,
        )
        .await
        .unwrap()
        .accepted
        .unwrap();
        assert_eq!(accepted.quality_id, 3);

        // Absolute (anime, scene numbering enabled): two episodes (303, 304)
        // share scene_absolute_episode_number=60, so that scene-column match
        // is ambiguous and discarded (not rejected outright); matching retries
        // against absolute_episode_number=60, which only episode 303 has, so
        // the match still resolves.
        let accepted = evaluate_fresh_release(
            &c,
            &MediaTarget::Episode(303),
            "Borealis - 060 1080p WEB-DL.mkv",
            1073741824,
        )
        .await
        .unwrap()
        .accepted
        .unwrap();
        assert_eq!(accepted.quality_id, 3);
        // Series type controls query construction, but source admission only excludes daily
        // numbering on Standard. Daily-on-anime and ordinary absolute on other known types
        // must reach the same identity/quality/size checks rather than fail at a type gate.
        for kind in ["daily", "anime", "standard"] {
            c.execute(
                "UPDATE library_settings SET series_type=? WHERE series_id=10",
                [kind],
            )
            .await
            .unwrap();
            let result = evaluate_fresh_release(
                &c,
                &MediaTarget::Episode(101),
                "Nightly.2024.05.14.1080p.WEB-DL.mkv",
                1073741824,
            )
            .await
            .unwrap();
            assert_eq!(
                result.accepted.is_some(),
                kind != "standard",
                "{kind}: {:?}",
                result.reasons
            );
            assert!(
                evaluate_fresh_release(
                    &c,
                    &MediaTarget::Episode(105),
                    "Nightly.2024.05.14.1080p.WEB-DL.mkv",
                    1073741824
                )
                .await
                .unwrap()
                .accepted
                .is_none()
            );
            assert!(
                evaluate_fresh_release(
                    &c,
                    &MediaTarget::Episode(102),
                    "Nightly.2024.05.15.1080p.WEB-DL.mkv",
                    1073741824
                )
                .await
                .unwrap()
                .accepted
                .is_none()
            );
            c.execute(
                "UPDATE library_settings SET series_type=? WHERE series_id=20",
                [kind],
            )
            .await
            .unwrap();
            assert!(
                evaluate_fresh_release(
                    &c,
                    &MediaTarget::Episode(201),
                    "Aurora - 023 1080p WEB-DL.mkv",
                    1073741824
                )
                .await
                .unwrap()
                .accepted
                .is_some()
            );
            let ambiguous = evaluate_fresh_release(
                &c,
                &MediaTarget::Episode(202),
                "Aurora - 024 1080p WEB-DL.mkv",
                1073741824,
            )
            .await
            .unwrap();
            assert_eq!(ambiguous.reasons, vec!["ambiguous_absolute_match"]);
        }
        c.execute(
            "UPDATE episodes SET absolute_episode_number=NULL WHERE id=201",
            (),
        )
        .await
        .unwrap();
        let changed = evaluate_fresh_release(
            &c,
            &MediaTarget::Episode(201),
            "Aurora - 023 1080p WEB-DL.mkv",
            1073741824,
        )
        .await
        .unwrap();
        assert_eq!(changed.reasons, vec!["episode_absolute_number_unknown"]);
    }

    #[tokio::test]
    async fn scene_numbered_import_requires_one_verified_mapping() {
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-downloaded-scene-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = crate::db::Database::open_local(scratch.0.join("db"))
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        c.execute_batch(
            "INSERT INTO series(id,title,path)VALUES(1,'Harbor','/fictional/tv');\
             INSERT INTO seasons(series_id,number)VALUES(1,1);\
             INSERT INTO episodes(id,series_id,season,number,title,runtime)VALUES(1,1,1,1,'Pilot',45);\
             INSERT INTO library_settings(media_type,series_id,series_type,use_scene_numbering)VALUES('tv',1,'standard',1);\
             INSERT INTO series(id,title,path)VALUES(2,'Comet','/fictional/tv2');\
             INSERT INTO seasons(series_id,number)VALUES(2,1);\
             INSERT INTO episodes(id,series_id,season,number,title,runtime,absolute_episode_number)VALUES(2,2,1,1,'Premiere',45,1);\
             INSERT INTO library_settings(media_type,series_id,series_type,use_scene_numbering)VALUES('tv',2,'anime',1);",
        )
        .await
        .unwrap();
        c.execute_batch("INSERT INTO quality_profiles VALUES(1,'tv','HD');
            INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES(1,'tv',3,0,1);
            INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id) VALUES(1,'tv',1,3,0,0,1,NULL);
            UPDATE library_settings SET quality_profile_id=1;").await.unwrap();
        // Changed for #646: an episode without any scene mapping imports by its ordinary
        // numbers. Search, decision and the multi-file scan already honor this fallback;
        // the singleton resolver must agree, or an accepted release downloads into a block.
        for (target, name) in [
            (MediaTarget::Episode(1), "Harbor.S01E01.1080p.WEB-DL.mkv"),
            (MediaTarget::Episode(2), "Comet.S01E01.1080p.WEB-DL.mkv"),
        ] {
            let result = evaluate_fresh_release(&c, &target, name, 1073741824)
                .await
                .unwrap();
            assert!(result.accepted.is_some(), "{name}: {:?}", result.reasons);
        }
        // A wrong ordinary coordinate still fails the unmapped fallback.
        assert_eq!(
            evaluate_fresh_release(
                &c,
                &MediaTarget::Episode(1),
                "Harbor.S01E02.1080p.WEB-DL.mkv",
                1073741824
            )
            .await
            .unwrap()
            .reasons,
            ["filename_target_mismatch"]
        );
        c.execute_batch("UPDATE episodes SET scene_season_number=3,scene_episode_number=8,unverified_scene_numbering=0 WHERE id=1;").await.unwrap();
        c.execute_batch("INSERT INTO series_scene_coordinates(episode_id,series_id,tvdb_season,tvdb_episode,scene_season,scene_episode,slot)
            VALUES(1,1,1,1,5,7,'scene_2');").await.unwrap();
        let alternate = evaluate_fresh_release(
            &c,
            &MediaTarget::Episode(1),
            "Harbor.S05E07.1080p.WEB-DL.mkv",
            1073741824,
        )
        .await
        .unwrap();
        assert!(alternate.accepted.is_some(), "{:?}", alternate.reasons);
        // A known mapping is never overridden: the ordinary coordinate no longer imports.
        assert_eq!(
            evaluate_fresh_release(
                &c,
                &MediaTarget::Episode(1),
                "Harbor.S01E01.1080p.WEB-DL.mkv",
                1073741824
            )
            .await
            .unwrap()
            .reasons,
            ["numbering_unsupported"]
        );
        let anime = MediaTarget::Episode(2);
        let absolute = "Comet - 042 1080p WEB-DL.mkv";
        c.execute_batch("UPDATE episodes SET scene_absolute_episode_number=42,unverified_scene_numbering=1 WHERE id=2;").await.unwrap();
        assert_eq!(
            evaluate_fresh_release(&c, &anime, absolute, 1073741824)
                .await
                .unwrap()
                .reasons,
            ["scene_mapping_unverified"]
        );
        c.execute_batch("UPDATE episodes SET unverified_scene_numbering=0 WHERE id=2;")
            .await
            .unwrap();
        let accepted = evaluate_fresh_release(&c, &anime, absolute, 1073741824)
            .await
            .unwrap();
        assert!(accepted.accepted.is_some(), "{:?}", accepted.reasons);
        let name = "Harbor.S03E08.1080p.WEB-DL.mkv";
        let target = MediaTarget::Episode(1);
        let result = evaluate_fresh_release(&c, &target, name, 1073741824)
            .await
            .unwrap();
        assert!(result.accepted.is_some(), "{:?}", result.reasons);
        c.execute_batch("UPDATE episodes SET unverified_scene_numbering=1 WHERE id=1")
            .await
            .unwrap();
        assert_eq!(
            evaluate_fresh_release(&c, &target, name, 1073741824)
                .await
                .unwrap()
                .reasons,
            ["scene_mapping_unverified"]
        );
        c.execute_batch("INSERT INTO episodes(id,series_id,season,number,title,scene_season_number,scene_episode_number) VALUES(3,1,1,2,'Other',3,8)").await.unwrap();
        assert_eq!(
            evaluate_fresh_release(&c, &target, name, 1073741824)
                .await
                .unwrap()
                .reasons,
            ["ambiguous_scene_number"]
        );
    }

    #[tokio::test]
    async fn unconfigured_series_type_is_reported_distinctly() {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "hrrdarr-downloaded-unconfigured-{}",
            uuid::Uuid::new_v4()
        )));
        std::fs::create_dir(&scratch.0).unwrap();
        let db = crate::db::Database::open_local(scratch.0.join("db"))
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        c.execute_batch(
            "INSERT INTO series(id,title,path)VALUES(1,'Harbor','/fictional/tv');\
             INSERT INTO seasons(series_id,number)VALUES(1,1);\
             INSERT INTO episodes(id,series_id,season,number,title,runtime)VALUES(1,1,1,1,'Pilot',45);",
        )
        .await
        .unwrap();
        let result = evaluate_fresh_release(
            &c,
            &MediaTarget::Episode(1),
            "Harbor.S01E01.1080p.WEB-DL.mkv",
            1073741824,
        )
        .await
        .unwrap();
        assert!(result.accepted.is_none());
        assert!(
            result
                .reasons
                .iter()
                .any(|r| r == "series_type_unconfigured"),
            "{:?}",
            result.reasons
        );
    }
}

pub(crate) async fn original_language(
    c: &Connection,
    target: &MediaTarget,
) -> super::Result<Option<i64>> {
    let sql = match target {
        MediaTarget::Episode(_) => {
            "SELECT s.original_language FROM series s JOIN episodes e ON e.series_id=s.id WHERE e.id=?"
        }
        MediaTarget::Movie(_) => {
            "SELECT d.original_language FROM movie_metadata d JOIN movies m ON m.metadata_id=d.id WHERE m.id=?"
        }
    };
    let id = match target {
        MediaTarget::Episode(id) | MediaTarget::Movie(id) => *id,
    };
    Ok(c.query(sql, [id])
        .await?
        .next()
        .await?
        .map(|r| r.get(0))
        .transpose()?
        .flatten())
}

/// Facts frozen at submission outrank tokens in a (possibly renamed) downloaded path;
/// the filename only fills what the receipt did not record. A recorded empty language
/// list is a measurement, not an absence, so it is kept as-is.
fn merge_receipt(
    evidence: &mut crate::custom_formats::Evidence,
    receipt: crate::custom_formats::Evidence,
) {
    evidence.title = receipt.title;
    evidence.indexer_flags = receipt.indexer_flags;
    if receipt.languages.is_some() {
        evidence.languages = receipt.languages;
    }
    if receipt.release_group.is_some() {
        evidence.release_group = receipt.release_group;
    }
}
/// `described` lets the grabbed release name the file, see [`described_by_release`]. Callers that
/// repeat a decision pass `true`: the first one already chose the file.
pub(crate) async fn evaluate_receipt(
    c: &Connection,
    target: &MediaTarget,
    filename: &str,
    size: u64,
    candidate: &str,
    described: bool,
) -> super::Result<DownloadedDecision> {
    let row = c
        .query(
            "SELECT comparison_facts_json FROM rss_candidates WHERE id=?",
            [candidate],
        )
        .await?
        .next()
        .await?
        .ok_or(SearchError("release_target_missing"))?;
    let evidence = row
        .get::<Option<String>>(0)?
        .map(|s| serde_json::from_str(&s).map_err(|_| SearchError("custom_format_facts_invalid")))
        .transpose()?;
    let id = uuid::Uuid::parse_str(candidate).map_err(|_| SearchError("release_target_missing"))?;
    let context = crate::commands::search::authority(c, id)
        .await
        .map_err(|_| SearchError("release_authority_changed"))?;
    let waiver = Waiver::of(c, candidate).await?;
    evaluate_bound(
        c, target, filename, size, evidence, None, context, waiver, described,
    )
    .await
}

// Explicit downloaded-scan decisions. These values authorize no filesystem effects.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
const SCAN_FACT_BYTES: usize = 64 * 1024 * 1024;
const SCAN_PROOF_BYTES: usize = 16 * 1024;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "media_type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ScanOwner {
    Tv { series_id: i64 },
    Movies { movie_id: i64 },
}
impl ScanOwner {
    fn media(self) -> MediaDomain {
        match self {
            Self::Tv { .. } => MediaDomain::Tv,
            Self::Movies { .. } => MediaDomain::Movies,
        }
    }
    fn id(self) -> i64 {
        match self {
            Self::Tv { series_id } => series_id,
            Self::Movies { movie_id } => movie_id,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ScanAuthority {
    Local {
        owner: ScanOwner,
    },
    Receipt {
        candidate_id: uuid::Uuid,
        provider_id: uuid::Uuid,
        provider_revision: i64,
        media_type: MediaDomain,
        remote_id: String,
    },
}
#[derive(Clone, Copy)]
pub(crate) struct ScanFileInput<'a> {
    pub basename: &'a str,
    pub relative_path: &'a str,
    pub size: u64,
    /// Exact serialized descriptor identity captured by the scanner/importer. This
    /// evaluator checks structure/equality; the caller must actually verify the FD.
    pub source_identity_json: &'a str,
    pub folder_name: Option<&'a str>,
    pub pack_name: Option<&'a str>,
    /// Actual current client name, bound by caller to the matching provider/remote
    /// observation. This is evidence only and can never supply receipt authority.
    pub download_name: Option<&'a str>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ScanPrerequisite {
    QualityObservation,
    MediaSample,
    AudioObservation,
    SiblingMultipart,
    UnpackingState,
    DestinationSpace,
    NamingPolicy,
    ImportHistoryCoverage,
}
#[derive(Debug)]
pub(crate) enum ScanFileDecision {
    Rejected {
        reasons: Vec<String>,
    },
    NeedsObservation {
        #[allow(
            dead_code,
            reason = "decision contract; asserted by tests, import consumer pending"
        )]
        requirements: Vec<ScanPrerequisite>,
    },
    PolicyEligible(ScanPolicyEligible),
}
#[derive(Debug)]
pub(crate) struct ScanPolicyEligible {
    pub proof: ScanDecisionProof,
    pub target: ReleaseTarget,
    pub members: Vec<ScanMember>,
    pub root: String,
    #[allow(
        dead_code,
        reason = "decision contract; asserted by tests, import consumer pending"
    )]
    pub parsed: parser::ParsedFile,
    pub evidence: crate::custom_formats::Evidence,
    pub revision: super::revision::ScanRevisionEvidence,
    pub quality: decision::ImportQualityAssessment,
    pub import_policy: crate::import_policy::Policy,
    pub runtime_minutes: Option<i64>,
    pub preference: ScanPreference,
    /// Eligibility is ONLY identity/quality policy. Consumers must resolve each
    /// prerequisite using measured scanner facts before creating an import journal.
    #[allow(
        dead_code,
        reason = "decision contract; asserted by tests, import consumer pending"
    )]
    pub requirements: Vec<ScanPrerequisite>,
}
impl ScanPolicyEligible {
    /// New downloaded files only. An existing-library rescan has different sample exemptions.
    /// This resolves media policy, not the remaining prerequisites or filesystem authority.
    pub fn media_rejections(
        &self,
        observation: &crate::import::probe::Observation,
    ) -> Vec<&'static str> {
        use crate::import::probe::Observation;
        let tv = matches!(self.target, ReleaseTarget::Tv { .. });
        let extension = self
            .proof
            .basename
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase());
        let sample_exempt = matches!(extension.as_deref(), Some("flv" | "strm"))
            || (!tv && matches!(extension.as_deref(), Some("iso" | "img" | "m2ts")))
            || (tv && self.members.first().is_some_and(|m| m.season == 0));
        let mut reasons = Vec::new();
        if !sample_exempt {
            let duration = match observation {
                Observation::Measured(media) => media.runtime_ticks,
                Observation::Unavailable(_) => None,
            };
            const TICKS_PER_SECOND: i64 = 10_000_000;
            let minimum_seconds = match self.runtime_minutes.unwrap_or(0) {
                ..=3 => 15,
                4..=10 => 90,
                11..=30 => 300,
                _ => 600,
            };
            match duration {
                None => reasons.push("sample_indeterminate"),
                Some(ticks) if ticks < minimum_seconds * TICKS_PER_SECOND => {
                    reasons.push("sample_file")
                }
                Some(_) => (),
            }
        }
        if matches!(observation, Observation::Measured(media) if media.audio_stream_count == 0) {
            reasons.push("no_audio_tracks");
        }
        reasons
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScanMember {
    pub episode_id: i64,
    pub season: i64,
    pub number: i64,
    pub title: String,
    pub runtime: Option<i64>,
    pub old_file_id: Option<i64>,
    pub air_date: Option<String>,
    pub absolute: Option<i64>,
    pub scene_season: Option<i64>,
    pub scene_episode: Option<i64>,
    pub scene_absolute: Option<i64>,
    pub unverified_scene: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scene_coordinates: Vec<(i64, i64)>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ScanDecisionProof {
    pub version: u8,
    pub owner: ScanOwner,
    pub basename: String,
    pub relative_path: String,
    pub size: u64,
    pub source_identity_json: String,
    pub folder_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_name: Option<String>,
    pub download_name: Option<String>,
    pub authority_fingerprint: String,
    pub owner_fingerprint: String,
    pub membership_fingerprint: String,
    pub parsed_fingerprint: String,
    pub policy_fingerprint: String,
    pub evidence_fingerprint: String,
    pub revision: super::revision::ScanRevisionEvidence,
}
/// Higher policy/size first; normalized and then raw path break ties ascending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ScanPreference {
    pub policy: (usize, i64, i64, i64),
    pub size: u64,
    pub normalized_path: String,
    pub relative_path: String,
}
impl Ord for ScanPreference {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.policy
            .cmp(&other.policy)
            .then(self.size.cmp(&other.size))
            .then_with(|| other.normalized_path.cmp(&self.normalized_path))
            .then_with(|| other.relative_path.cmp(&self.relative_path))
    }
}
impl PartialOrd for ScanPreference {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
fn scan_rejected(code: &str) -> ScanFileDecision {
    ScanFileDecision::Rejected {
        reasons: vec![code.into()],
    }
}
fn scan_text(row: &libsql::Row, index: i32, limit: usize) -> super::Result<Option<String>> {
    row.get::<Option<Vec<u8>>>(index)?
        .map(|bytes| {
            if bytes.len() > limit {
                return Err(SearchError("scan_facts_limit"));
            }
            let text = String::from_utf8(bytes).map_err(|_| SearchError("scan_facts_invalid"))?;
            if text.chars().any(char::is_control) {
                return Err(SearchError("scan_facts_invalid"));
            }
            Ok(text)
        })
        .transpose()
}
fn scan_json_text(row: &libsql::Row, index: i32, limit: usize) -> super::Result<Option<String>> {
    row.get::<Option<Vec<u8>>>(index)?
        .map(|bytes| {
            if bytes.len() > limit {
                return Err(SearchError("scan_facts_limit"));
            }
            String::from_utf8(bytes).map_err(|_| SearchError("scan_facts_invalid"))
        })
        .transpose()
}
fn scan_id(value: i64) -> super::Result<i64> {
    if (1..=9_007_199_254_740_991).contains(&value) {
        Ok(value)
    } else {
        Err(SearchError("invalid_stored_target"))
    }
}
fn source_identity(raw: &str, size: u64) -> super::Result<String> {
    if raw.len() > 4096 {
        return Err(SearchError("source_identity_invalid"));
    }
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| SearchError("source_identity_invalid"))?;
    let object = value
        .as_object()
        .ok_or(SearchError("source_identity_invalid"))?;
    if object.len() != 8
        || object.get("version").and_then(|v| v.as_u64()) != Some(1)
        || !["dev", "ino", "size"]
            .iter()
            .all(|k| object.get(*k).and_then(|v| v.as_u64()).is_some())
        || !["mtime", "ctime"]
            .iter()
            .all(|k| object.get(*k).and_then(|v| v.as_i64()).is_some())
        || !["mtime_ns", "ctime_ns"].iter().all(|k| {
            object
                .get(*k)
                .and_then(|v| v.as_i64())
                .is_some_and(|v| (0..1_000_000_000).contains(&v))
        })
        || object.get("size").and_then(|v| v.as_u64()) != Some(size)
    {
        return Err(SearchError("source_identity_invalid"));
    }
    serde_json::to_string(&value).map_err(|_| SearchError("source_identity_invalid"))
}
#[derive(Debug, Serialize)]
struct ScanOwnerFacts {
    owner: ScanOwner,
    title: String,
    year: Option<i64>,
    secondary_year: Option<i64>,
    tmdb_id: Option<i64>,
    imdb_id: Option<String>,
    root: String,
    profile: Option<i64>,
    series_type: Option<String>,
    scene: bool,
    original_language: Option<i64>,
    runtime: Option<i64>,
    old_file: Option<i64>,
    alternatives: Vec<String>,
}
async fn scan_owner_facts(c: &Connection, owner: ScanOwner) -> super::Result<ScanOwnerFacts> {
    scan_id(owner.id())?;
    let mut facts = match owner {
        ScanOwner::Tv { series_id } => {
            let r=c.query("SELECT substr(CAST(s.title AS BLOB),1,4097),substr(CAST(s.path AS BLOB),1,4097),l.quality_profile_id,l.series_type,l.use_scene_numbering,s.original_language,s.runtime FROM series s LEFT JOIN library_settings l ON l.series_id=s.id WHERE s.id=?",[series_id]).await?.next().await?.ok_or(SearchError("target_changed"))?;
            ScanOwnerFacts {
                owner,
                title: scan_text(&r, 0, 4096)?.ok_or(SearchError("target_changed"))?,
                root: scan_text(&r, 1, 4096)?.ok_or(SearchError("target_changed"))?,
                profile: r.get(2)?,
                series_type: r.get(3)?,
                scene: r.get::<Option<i64>>(4)? == Some(1),
                original_language: r.get(5)?,
                year: None,
                secondary_year: None,
                tmdb_id: None,
                imdb_id: None,
                runtime: r.get(6)?,
                old_file: None,
                alternatives: Vec::new(),
            }
        }
        ScanOwner::Movies { movie_id } => {
            let r=c.query("SELECT d.id,substr(CAST(d.title AS BLOB),1,4097),d.year,d.secondary_year,substr(CAST(m.path AS BLOB),1,4097),l.quality_profile_id,d.original_language,d.runtime,f.id,d.tmdb_id,substr(CAST(d.imdb_id AS BLOB),1,65) FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id LEFT JOIN library_settings l ON l.movie_id=m.id LEFT JOIN movie_files f ON f.movie_id=m.id WHERE m.id=?",[movie_id]).await?.next().await?.ok_or(SearchError("target_changed"))?;
            let mut alternatives = Vec::new();
            let mut rows=c.query("SELECT substr(CAST(title AS BLOB),1,4097) FROM movie_alternative_titles WHERE metadata_id=? ORDER BY title LIMIT 1001",[r.get::<i64>(0)?]).await?;
            while let Some(row) = rows.next().await? {
                if alternatives.len() == 1000 {
                    return Err(SearchError("library_match_limit"));
                }
                alternatives
                    .push(scan_text(&row, 0, 4096)?.ok_or(SearchError("scan_facts_invalid"))?);
            }
            ScanOwnerFacts {
                owner,
                title: scan_text(&r, 1, 4096)?.ok_or(SearchError("target_changed"))?,
                year: r.get(2)?,
                secondary_year: r.get(3)?,
                tmdb_id: r.get(9)?,
                imdb_id: scan_text(&r, 10, 64)?,
                root: scan_text(&r, 4, 4096)?.ok_or(SearchError("target_changed"))?,
                profile: r.get(5)?,
                original_language: r.get(6)?,
                runtime: r.get(7)?,
                old_file: r.get(8)?,
                series_type: None,
                scene: false,
                alternatives,
            }
        }
    };
    facts.alternatives.sort();
    if !std::path::Path::new(&facts.root).is_absolute() {
        return Err(SearchError("owner_root_invalid"));
    }
    Ok(facts)
}
async fn other_movie_owns_id(
    c: &Connection,
    movie_id: i64,
    tmdb_id: Option<u32>,
    imdb_id: Option<&str>,
) -> super::Result<bool> {
    if let Some(t) = tmdb_id
        && c.query(
            "SELECT 1 FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE d.tmdb_id=?1 AND m.id!=?2 LIMIT 1",
            params![i64::from(t), movie_id],
        )
        .await?
        .next()
        .await?
        .is_some()
    {
        return Ok(true);
    }
    if let Some(i) = imdb_id
        && c.query(
            "SELECT 1 FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE LOWER(d.imdb_id)=LOWER(?1) AND m.id!=?2 LIMIT 1",
            params![i, movie_id],
        )
        .await?
        .next()
        .await?
        .is_some()
    {
        return Ok(true);
    }
    Ok(false)
}
fn identity_agrees(facts: &ScanOwnerFacts, observed: &parser::ParsedRelease) -> bool {
    if facts.owner.media() == MediaDomain::Movies {
        if observed
            .tmdb_id
            .is_some_and(|t| facts.tmdb_id.is_some_and(|s| s != i64::from(t)))
            || observed.imdb_id.as_deref().is_some_and(|i| {
                facts
                    .imdb_id
                    .as_deref()
                    .is_some_and(|s| !s.eq_ignore_ascii_case(i))
            })
        {
            return false;
        }
        if observed
            .year
            .is_some_and(|y| Some(y) != facts.year && Some(y) != facts.secondary_year)
        {
            return false;
        }
        let id_matched = observed
            .tmdb_id
            .is_some_and(|t| facts.tmdb_id == Some(i64::from(t)))
            || observed.imdb_id.as_deref().is_some_and(|i| {
                facts
                    .imdb_id
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(i))
            });
        if id_matched {
            return true;
        }
    }
    let title = parser::normalize(&observed.title);
    !title.is_empty()
        && (parser::normalize(&facts.title) == title
            || facts
                .alternatives
                .iter()
                .any(|s| parser::normalize(s) == title))
}
fn folder_identity(raw: &str) -> &str {
    // Identification only; the raw folder remains in proof and UnpackingState must
    // independently reject a still-active working folder before effects.
    raw.strip_prefix("_UNPACK_")
        .or_else(|| raw.strip_prefix("_FAILED_"))
        .unwrap_or(raw)
}
/// Resolve one unique existing owner from actual filename/folder identity. SQL and
/// accumulated title bytes are bounded; same-title collisions are never first-row wins.
pub(crate) async fn resolve_scan_owner(
    c: &Connection,
    media: MediaDomain,
    raw: &str,
) -> super::Result<ScanOwner> {
    if raw.is_empty() || raw.len() > 1024 || raw.chars().any(char::is_control) {
        return Err(SearchError("invalid_owner_identification"));
    }
    let raw = folder_identity(raw);
    let parsed = parser::parse_downloaded(raw, media == MediaDomain::Tv).ok();
    let title = parsed.as_ref().map_or(raw, |p| p.parsed.title.as_str());
    let year = parsed.as_ref().and_then(|p| p.parsed.year);
    let parsed_tmdb = parsed.as_ref().and_then(|p| p.parsed.tmdb_id);
    let parsed_imdb = parsed.as_ref().and_then(|p| p.parsed.imdb_id.as_deref());
    let id_tagged =
        media == MediaDomain::Movies && (parsed_tmdb.is_some() || parsed_imdb.is_some());
    let titles = parser::TitleChoices::new(raw, parsed.as_ref().map(|p| &p.parsed));
    let mut best = 0;
    if parser::normalize(title).is_empty() && !id_tagged {
        return Err(SearchError("missing_owner_identification"));
    }
    let sql = if media == MediaDomain::Tv {
        "SELECT id,substr(CAST(title AS BLOB),1,4097),NULL,NULL,NULL,NULL FROM series ORDER BY id LIMIT 20001"
    } else {
        "SELECT m.id,substr(CAST(d.title AS BLOB),1,4097),d.year,d.secondary_year,d.tmdb_id,substr(CAST(d.imdb_id AS BLOB),1,65) FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id UNION ALL SELECT m.id,substr(CAST(a.title AS BLOB),1,4097),d.year,d.secondary_year,d.tmdb_id,substr(CAST(d.imdb_id AS BLOB),1,65) FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id JOIN movie_alternative_titles a ON a.metadata_id=d.id LIMIT 20001"
    };
    let mut rows = c.query(sql, ()).await?;
    let mut count = 0;
    let mut bytes = 0usize;
    let mut id_matches: Vec<(i64, bool, bool)> = Vec::new();
    let mut title_matches = BTreeSet::new();
    let mut tmdb_seen_in_lib = false;
    let mut imdb_seen_in_lib = false;
    while let Some(r) = rows.next().await? {
        count += 1;
        if count > 20_000 {
            return Err(SearchError("library_match_limit"));
        }
        let title = scan_text(&r, 1, 4096)?.ok_or(SearchError("scan_facts_invalid"))?;
        bytes += title.len();
        if bytes > SCAN_FACT_BYTES {
            return Err(SearchError("scan_facts_limit"));
        }
        let primary_year = r.get::<Option<i64>>(2)?;
        let secondary_year = r.get::<Option<i64>>(3)?;
        let mut tmdb_hit = false;
        let mut imdb_hit = false;
        if media != MediaDomain::Tv {
            let stored_tmdb = r.get::<Option<i64>>(4)?;
            let stored_imdb = scan_text(&r, 5, 64)?;
            tmdb_hit = parsed_tmdb.is_some_and(|t| stored_tmdb == Some(i64::from(t)));
            imdb_hit = parsed_imdb.is_some_and(|i| {
                stored_imdb
                    .as_deref()
                    .is_some_and(|s| s.eq_ignore_ascii_case(i))
            });
            tmdb_seen_in_lib |= tmdb_hit;
            imdb_seen_in_lib |= imdb_hit;
            let tmdb_conflict =
                parsed_tmdb.is_some_and(|t| stored_tmdb.is_some_and(|s| s != i64::from(t)));
            let imdb_conflict = parsed_imdb.is_some_and(|i| {
                stored_imdb
                    .as_deref()
                    .is_some_and(|s| !s.eq_ignore_ascii_case(i))
            });
            if tmdb_conflict || imdb_conflict {
                continue;
            }
            if year.is_some_and(|y| primary_year != Some(y) && secondary_year != Some(y)) {
                continue;
            }
        }
        let row_id = scan_id(r.get(0)?)?;
        if tmdb_hit || imdb_hit {
            id_matches.push((row_id, tmdb_hit, imdb_hit));
        } else if let Some(rank) = titles.rank(&title).filter(|&rank| rank >= best) {
            if rank > best {
                title_matches.clear();
                best = rank;
            }
            title_matches.insert(row_id);
        }
    }
    let matches: BTreeSet<i64> = if tmdb_seen_in_lib || imdb_seen_in_lib {
        id_matches
            .into_iter()
            .filter(|&(_, th, ih)| (!tmdb_seen_in_lib || th) && (!imdb_seen_in_lib || ih))
            .map(|(id, _, _)| id)
            .collect()
    } else {
        title_matches
    };
    if matches.len() != 1 {
        return Err(SearchError(if matches.is_empty() {
            "no_library_match"
        } else {
            "ambiguous_library_match"
        }));
    }
    let id = *matches.first().unwrap();
    Ok(if media == MediaDomain::Tv {
        ScanOwner::Tv { series_id: id }
    } else {
        ScanOwner::Movies { movie_id: id }
    })
}
struct ScanReceipt {
    owner: ScanOwner,
    title: String,
    evidence: Option<crate::custom_formats::Evidence>,
    episodes: BTreeSet<i64>,
    fingerprint: String,
}
async fn scan_receipt(c: &Connection, authority: &ScanAuthority) -> super::Result<ScanReceipt> {
    let ScanAuthority::Receipt {
        candidate_id,
        provider_id,
        provider_revision,
        media_type,
        remote_id,
    } = authority
    else {
        return Err(SearchError("invalid_receipt_authority"));
    };
    if *provider_revision <= 0
        || !matches!(remote_id.len(), 40 | 64)
        || !remote_id
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(SearchError("invalid_receipt_authority"));
    }
    let r=c.query("SELECT r.media_type,r.series_id,r.movie_id,r.client_id,r.tracking_revision,r.observed_hash,r.status,substr(CAST(r.title AS BLOB),1,1025),substr(CAST(r.comparison_facts_json AS BLOB),1,16385),substr(CAST(r.submission_identity_json AS BLOB),1,4097),r.created_at,r.updated_at,r.search_result_id,p.revision,p.enabled,p.implementation FROM tracked_downloads r JOIN providers p ON p.id=r.client_id JOIN provider_scopes s ON s.provider_id=p.id AND s.media_type=r.media_type WHERE r.id=?",[candidate_id.to_string()]).await?.next().await?.ok_or(SearchError("release_authority_changed"))?;
    if r.get::<String>(0)? != super::domain(*media_type)
        || r.get::<String>(3)? != provider_id.to_string()
        || r.get::<i64>(4)? != *provider_revision
        || r.get::<String>(5)? != *remote_id
        || r.get::<String>(6)? != "observed"
        || r.get::<i64>(14)? != 1
    {
        return Err(SearchError("release_authority_changed"));
    }
    let protocol = crate::providers::Protocol::of_implementation(&r.get::<String>(15)?)
        .ok_or(SearchError("release_authority_changed"))?;
    let owner = match media_type {
        MediaDomain::Tv => ScanOwner::Tv {
            series_id: scan_id(r.get(1)?)?,
        },
        MediaDomain::Movies => ScanOwner::Movies {
            movie_id: scan_id(r.get(2)?)?,
        },
    };
    let title = scan_text(&r, 7, 1024)?.ok_or(SearchError("release_authority_changed"))?;
    let evidence_raw = scan_json_text(&r, 8, 16384)?;
    let evidence: Option<crate::custom_formats::Evidence> = evidence_raw
        .as_deref()
        .map(|s| serde_json::from_str(s).map_err(|_| SearchError("custom_format_facts_invalid")))
        .transpose()?;
    if let Some(evidence) = &evidence {
        crate::custom_formats::validate_evidence(*media_type, evidence).map_err(SearchError)?;
    }
    let identity_raw =
        scan_json_text(&r, 9, 4096)?.ok_or(SearchError("release_authority_changed"))?;
    let identity: crate::providers::qbittorrent::SubmissionIdentity =
        serde_json::from_str(&identity_raw)
            .map_err(|_| SearchError("release_authority_changed"))?;
    let identity_value: serde_json::Value = serde_json::from_str(&identity_raw)
        .map_err(|_| SearchError("release_authority_changed"))?;
    if identity.validate_target_shape().is_err()
        || identity_value.get("version").and_then(|v| v.as_u64())
            != Some(u64::from(identity.version()))
        // A torrent is tracked by a hash that was submitted. A Usenet client names its own job,
        // which the receipt observed; only the submitted token is claimed.
        || (protocol == crate::providers::Protocol::Torrent
            && !identity.hashes().iter().any(|hash| hash == remote_id))
        || identity.hashes().iter().any(|hash| {
            !matches!(hash.len(), 40 | 64)
                || !hash
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        })
        || identity.hashes().is_empty()
        || identity.hashes().len() > 2
        || ["settings_fingerprint", "payload_sha256"]
            .iter()
            .any(|key| {
                !identity_value
                    .get(*key)
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| {
                        s.len() == 64
                            && s.bytes()
                                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
                    })
            })
    {
        return Err(SearchError("release_authority_changed"));
    }
    let mut episodes = BTreeSet::new();
    if let ScanOwner::Tv { series_id } = owner {
        let mut rows=c.query("SELECT e.episode_id,e.series_id FROM rss_candidate_episodes e WHERE e.candidate_id=? ORDER BY e.episode_id LIMIT 20001",[candidate_id.to_string()]).await?;
        while let Some(row) = rows.next().await? {
            if episodes.len() == parser::MAX_DOWNLOADED_MEMBERS || row.get::<i64>(1)? != series_id {
                return Err(SearchError("release_target_invalid"));
            }
            episodes.insert(scan_id(row.get(0)?)?);
        }
        if episodes.is_empty() {
            return Err(SearchError("release_target_missing"));
        }
    }
    let target_matches = match owner {
        ScanOwner::Tv { series_id } => identity.matches_target(Some(series_id), &episodes, None),
        ScanOwner::Movies { movie_id } => identity.matches_target(None, &episodes, Some(movie_id)),
    };
    if !target_matches {
        return Err(SearchError("release_target_invalid"));
    }
    let claimed = match protocol {
        crate::providers::Protocol::Torrent => remote_id,
        crate::providers::Protocol::Usenet => &identity.hashes()[0],
    };
    if c.query(
        "SELECT candidate_id FROM rss_hash_claims WHERE client_id=? AND hash=?",
        params![provider_id.to_string(), claimed.clone()],
    )
    .await?
    .next()
    .await?
    .map(|r| r.get::<String>(0))
    .transpose()?
    .as_deref()
        != Some(candidate_id.to_string().as_str())
    {
        return Err(SearchError("release_authority_changed"));
    }
    let origin = crate::commands::search::authority(c, *candidate_id)
        .await
        .map_err(|_| SearchError("release_authority_changed"))?;
    let origin = match origin {
        super::SearchContext::Rss => "rss",
        super::SearchContext::UserSearch | super::SearchContext::InteractiveOverride(_) => {
            "user_search"
        }
    };
    let fingerprint = decision::facts_digest(&(
        authority,
        &title,
        &evidence,
        &identity_value,
        &episodes,
        r.get::<i64>(10)?,
        r.get::<i64>(11)?,
        r.get::<Option<String>>(12)?,
        origin,
    ))?;
    Ok(ScanReceipt {
        owner,
        title,
        evidence,
        episodes,
        fingerprint,
    })
}

async fn scan_catalog(c: &Connection, series_id: i64) -> super::Result<Vec<ScanMember>> {
    let coord_map = crate::metadata::scene_cloud::series_scene_coordinate_map(c, series_id).await?;
    let mut rows=c.query("SELECT id,season,number,substr(CAST(title AS BLOB),1,4097),runtime,episode_file_id,substr(CAST(air_date AS BLOB),1,65),absolute_episode_number,scene_season_number,scene_episode_number,scene_absolute_episode_number,unverified_scene_numbering FROM episodes WHERE series_id=? ORDER BY id LIMIT 20001",[series_id]).await?;
    let mut catalog = Vec::new();
    let mut bytes = 0usize;
    while let Some(row) = rows.next().await? {
        if catalog.len() == parser::MAX_DOWNLOADED_MEMBERS {
            return Err(SearchError("episode_match_limit"));
        }
        let season: i64 = row.get(1)?;
        let number: i64 = row.get(2)?;
        let scene_coordinates = coord_map
            .get(&(season, number))
            .cloned()
            .unwrap_or_default();
        let member = ScanMember {
            episode_id: scan_id(row.get(0)?)?,
            season,
            number,
            title: scan_text(&row, 3, 4096)?.unwrap_or_default(),
            runtime: row.get(4)?,
            old_file_id: row.get(5)?,
            air_date: scan_text(&row, 6, 64)?,
            absolute: row.get(7)?,
            scene_season: row.get(8)?,
            scene_episode: row.get(9)?,
            scene_absolute: row.get(10)?,
            unverified_scene: row.get::<Option<i64>>(11)? == Some(1),
            scene_coordinates,
        };
        bytes = bytes.saturating_add(
            member.title.len() + member.air_date.as_ref().map_or(0, String::len) + 128,
        );
        if bytes > SCAN_FACT_BYTES {
            return Err(SearchError("scan_facts_limit"));
        }
        catalog.push(member);
    }
    Ok(catalog)
}
/// Index once for the complete file: scene mappings may map one scene coordinate
/// onto multiple ordinary episodes, but no missing member is silently dropped.
fn scan_members(
    catalog: &[ScanMember],
    numbering: &parser::DownloadedNumbering,
    scene: bool,
    series_type: &str,
    folder: bool,
) -> super::Result<Vec<ScanMember>> {
    let mut ordinary: BTreeMap<(i64, i64), Vec<usize>> = BTreeMap::new();
    let mut scene_numbers: BTreeMap<(i64, i64), Vec<usize>> = BTreeMap::new();
    let mut absolute: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    let mut scene_absolute: BTreeMap<i64, Vec<usize>> = BTreeMap::new();
    let mut dates: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, m) in catalog.iter().enumerate() {
        ordinary.entry((m.season, m.number)).or_default().push(i);
        if let (Some(s), Some(e)) = (m.scene_season, m.scene_episode) {
            scene_numbers.entry((s, e)).or_default().push(i);
        }
        for &(s, e) in &m.scene_coordinates {
            let entry = scene_numbers.entry((s, e)).or_default();
            if !entry.contains(&i) {
                entry.push(i);
            }
        }
        if let Some(n) = m.absolute {
            absolute.entry(n).or_default().push(i);
        }
        if let Some(n) = m.scene_absolute {
            scene_absolute.entry(n).or_default().push(i);
        }
        if let Some(date) = m.air_date.as_deref() {
            dates.entry(date).or_default().push(i);
        }
    }
    let mut selected = BTreeSet::new();
    let mut add = |hits: &[usize], scene_mapping: bool, multiple: bool| -> super::Result<()> {
        if hits.is_empty() {
            return Err(SearchError("episode_match_missing"));
        }
        if !multiple && hits.len() != 1 {
            return Err(SearchError("episode_match_ambiguous"));
        }
        for i in hits {
            if scene_mapping && catalog[*i].unverified_scene {
                return Err(SearchError("scene_mapping_unverified"));
            }
            selected.insert(*i);
        }
        Ok(())
    };
    use parser::DownloadedNumbering as N;
    match numbering {
        N::Episodes { season, episodes } => {
            for number in episodes {
                if let Some(hits) = scene
                    .then(|| scene_numbers.get(&(*season, *number)))
                    .flatten()
                {
                    add(hits, true, true)?;
                } else {
                    add(
                        ordinary.get(&(*season, *number)).map_or(&[], Vec::as_slice),
                        false,
                        false,
                    )?;
                }
            }
        }
        N::Absolute { episodes, .. } => {
            if episodes.is_empty() {
                return Err(SearchError("numbering_unsupported"));
            }
            for number in episodes {
                if let Some(hits) = scene
                    .then(|| scene_absolute.get(number))
                    .flatten()
                    .filter(|hits| hits.len() == 1)
                {
                    add(hits, true, false)?;
                } else {
                    add(
                        absolute.get(number).map_or(&[], Vec::as_slice),
                        false,
                        false,
                    )?;
                }
            }
        }
        N::Daily { dates: wanted, .. } => {
            if series_type == "standard" {
                return Err(SearchError("numbering_unsupported"));
            }
            for date in wanted {
                let hits = dates
                    .get(date.as_str())
                    .ok_or(SearchError("episode_match_missing"))?;
                let regular: Vec<_> = hits
                    .iter()
                    .copied()
                    .filter(|i| catalog[*i].season != 0)
                    .collect();
                add(if hits.len() > 1 { &regular } else { hits }, false, false)?;
            }
        }
        N::Season { season } if folder => {
            // Without a scene mapping for the folder's season, an unmapped pack selects
            // only unmapped episodes by ordinary season, the same fallback search uses.
            let scene_season_exists = scene && catalog.iter().any(|m| m.in_scene_season(*season));
            let hits: Vec<_> = catalog
                .iter()
                .enumerate()
                .filter(|(_, m)| {
                    if scene_season_exists {
                        m.in_scene_season(*season)
                    } else {
                        m.season == *season && (!scene || !m.has_scene_mapping())
                    }
                })
                .map(|(i, _)| i)
                .collect();
            add(&hits, scene_season_exists, true)?;
        }
        N::Season { .. } => return Err(SearchError("file_numbering_incomplete")),
        N::PartialSeason { .. } => return Err(SearchError("partial_season_pack")),
        N::MultiSeason { .. } => return Err(SearchError("multi_season_pack")),
        N::SplitEpisode { .. } => return Err(SearchError("split_episode")),
    }
    if selected.is_empty() {
        return Err(SearchError("episode_match_missing"));
    }
    let result: Vec<_> = selected.into_iter().map(|i| catalog[i].clone()).collect();
    // Each media file remains restricted to a single season, while a pack folder (such as a
    // cross-season anime absolute range `01-24`) may authorize individual single-season files.
    if !folder && result.iter().any(|m| m.season != result[0].season) {
        return Err(SearchError("cross_season_file"));
    }
    Ok(result)
}
impl ScanMember {
    fn has_scene_mapping(&self) -> bool {
        self.scene_season.is_some()
            || self.scene_episode.is_some()
            || !self.scene_coordinates.is_empty()
    }
    fn in_scene_season(&self, season: i64) -> bool {
        self.scene_season == Some(season)
            || self.scene_coordinates.iter().any(|&(s, _)| s == season)
    }
}

fn scene_season_allows(
    catalog: &[ScanMember],
    season: i64,
    numbering: &parser::DownloadedNumbering,
    members: &[ScanMember],
) -> super::Result<bool> {
    let mut numbers = BTreeSet::new();
    let mut duplicate = false;
    let mut unverified = false;
    for m in catalog.iter().filter(|m| m.in_scene_season(season)) {
        // The primary pair is normally also present in the coordinate table.
        // Only reuse by another episode makes a scene number ambiguous.
        let mut own = BTreeSet::new();
        if m.scene_season == Some(season) {
            own.insert(
                m.scene_episode
                    .filter(|n| *n > 0)
                    .ok_or(SearchError("scene_mapping_incomplete"))?,
            );
        }
        own.extend(
            m.scene_coordinates
                .iter()
                .filter_map(|&(s, n)| (s == season).then_some(n)),
        );
        for number in own {
            duplicate |= !numbers.insert(number);
        }
        unverified |= m.unverified_scene;
    }
    if numbers.is_empty() {
        // No scene mapping for this season: an unmapped pack imports by ordinary season,
        // the same fallback search and decision use. Every member must be unmapped and
        // sit in the folder's ordinary season; a known mapping is never overridden.
        if members
            .iter()
            .all(|m| !m.has_scene_mapping() && m.season == season)
        {
            if let parser::DownloadedNumbering::Episodes {
                season: s,
                episodes,
            } = numbering
            {
                let ordinary: BTreeSet<_> = members.iter().map(|m| m.number).collect();
                if *s != season || episodes.iter().any(|n| !ordinary.contains(n)) {
                    return Ok(false);
                }
            }
            return Ok(true);
        }
        return Err(SearchError("episode_match_missing"));
    }
    if duplicate {
        return Err(SearchError("ambiguous_scene_number"));
    }
    if unverified {
        return Err(SearchError("scene_mapping_unverified"));
    }
    // A file's ordinary-number fallback cannot authorize an unknown scene coordinate.
    if let parser::DownloadedNumbering::Episodes {
        season: s,
        episodes,
    } = numbering
        && (*s != season || episodes.iter().any(|n| !numbers.contains(n)))
    {
        return Ok(false);
    }
    Ok(members.iter().all(|m| m.in_scene_season(season)))
}

fn scan_runtime(members: &[ScanMember], series_runtime: Option<i64>) -> super::Result<Option<i64>> {
    let mut total = 0i64;
    for m in members {
        let runtime = m.runtime.filter(|v| *v > 0).or(series_runtime).unwrap_or(0);
        if runtime < 0 {
            return Err(SearchError("runtime_invalid"));
        }
        total = total
            .checked_add(runtime)
            .ok_or(SearchError("runtime_overflow"))?;
    }
    // This is expected-runtime policy, not an observed metadata value; fallback is once per file.
    Ok(Some(if total == 0 { 45 } else { total }))
}
pub(crate) fn scan_extension_supported(extension: &str, tv: bool) -> bool {
    use crate::media_files::VideoFormat;
    match crate::media_files::video_extension(extension) {
        Some(VideoFormat::Common) => true,
        Some(VideoFormat::MovieOnly) => !tv,
        None => false,
    }
}
fn scan_path_excluded(file: ScanFileInput<'_>, tv: bool) -> bool {
    let basename = file.basename.to_ascii_lowercase();
    if basename.starts_with("._")
        || basename.starts_with(".unmanic")
        || matches!(basename.as_str(), ".ds_store" | "thumbs.db")
    {
        return true;
    }
    if let Some((stem, _)) = basename.rsplit_once('.')
        && let Some((_, suffix)) = stem.rsplit_once('-')
        && matches!(
            suffix,
            "trailer"
                | "other"
                | "behindthescenes"
                | "deleted"
                | "featurette"
                | "interview"
                | "scene"
                | "short"
        )
    {
        return true;
    }
    let Some((parents, _)) = file.relative_path.rsplit_once('/') else {
        return false;
    };
    parents.split('/').any(|part| {
        let part = part.to_ascii_lowercase();
        part.starts_with('.')
            || matches!(
                part.as_str(),
                "@eadir"
                    | "plex versions"
                    | "extras"
                    | "extrafanart"
                    | "behind the scenes"
                    | "deleted scenes"
                    | "featurettes"
                    | "interviews"
                    | "other"
                    | "scenes"
                    | "samples"
                    | "shorts"
                    | "trailers"
            )
            || (!tv && part == "sample")
            || (tv
                && matches!(
                    part.as_str(),
                    "backdrops" | "theme-music" | "theme_music" | "theme.music" | "theme music"
                ))
    })
}
fn scan_file_valid(file: ScanFileInput<'_>) -> super::Result<String> {
    if file.basename.is_empty()
        || file.basename.len() > 255
        || file.basename.contains(['/', '\\'])
        || file.basename.chars().any(char::is_control)
        || file.relative_path.is_empty()
        || file.relative_path.len() > 4096
        || file.relative_path.contains('\\')
        || file.relative_path.chars().any(char::is_control)
        || file
            .relative_path
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
        || file.relative_path.rsplit('/').next() != Some(file.basename)
        || file.size == 0
        || file.size > 256 * 1024 * 1024 * 1024
    {
        return Err(SearchError("invalid_scan_file"));
    }
    if file.folder_name.into_iter().chain(file.pack_name).any(|s| {
        s.is_empty() || s.len() > 1024 || s.contains(['/', '\\']) || s.chars().any(char::is_control)
    }) {
        return Err(SearchError("invalid_scan_folder"));
    }
    if file
        .download_name
        .is_some_and(|s| s.is_empty() || s.len() > 1024 || s.chars().any(char::is_control))
    {
        return Err(SearchError("invalid_download_name"));
    }
    source_identity(file.source_identity_json, file.size)
}
/// Opaque per-file evaluated facts avoid the process-wide cache's 2048-entry
/// limit. This is not authority: the transaction rereads and compares every fact.
pub(crate) struct ScanWarmFile {
    decision: ScanFileDecision,
    rejected_quality: Option<decision::ImportQualityAssessment>,
}
impl ScanWarmFile {
    pub fn decision(&self) -> &ScanFileDecision {
        &self.decision
    }
}
pub(crate) async fn warm_scan_file(
    c: &Connection,
    authority: &ScanAuthority,
    file: ScanFileInput<'_>,
) -> super::Result<ScanWarmFile> {
    if !c.is_autocommit() {
        return Err(SearchError("scan_warm_requires_autocommit"));
    }
    let mut rejected_quality = None;
    let decision = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        evaluate_scan_inner(c, authority, file, None, &mut rejected_quality),
    )
    .await
    .map_err(|_| SearchError("scan_decision_timeout"))??;
    Ok(ScanWarmFile {
        decision,
        rejected_quality,
    })
}
/// Caller owns a read/write snapshot and must independently reverify the captured
/// descriptor identity. Expected proof equality is required before journal/link CAS.
pub(crate) async fn evaluate_scan_file(
    c: &Connection,
    authority: &ScanAuthority,
    file: ScanFileInput<'_>,
    expected: Option<&ScanDecisionProof>,
    warmed: &ScanWarmFile,
) -> super::Result<ScanFileDecision> {
    if c.is_autocommit() {
        return Err(SearchError("scan_snapshot_required"));
    }
    if let Some(proof) = expected
        && (proof.version != 1
            || serde_json::to_vec(proof)
                .map_err(|_| SearchError("scan_proof_invalid"))?
                .len()
                > SCAN_PROOF_BYTES)
    {
        return Err(SearchError("scan_proof_invalid"));
    }
    let mut rejected_quality = None;
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        evaluate_scan_inner(
            c,
            authority,
            file,
            match &warmed.decision {
                ScanFileDecision::PolicyEligible(p) => Some(&p.quality),
                _ => warmed.rejected_quality.as_ref(),
            },
            &mut rejected_quality,
        ),
    )
    .await
    .map_err(|_| SearchError("scan_decision_timeout"))??;
    if let Some(expected) = expected
        && !matches!(&result,ScanFileDecision::PolicyEligible(current) if &current.proof==expected)
    {
        return Err(SearchError("scan_preflight_changed"));
    }
    Ok(result)
}
async fn evaluate_scan_inner(
    c: &Connection,
    authority: &ScanAuthority,
    file: ScanFileInput<'_>,
    warmed: Option<&decision::ImportQualityAssessment>,
    rejected_quality: &mut Option<decision::ImportQualityAssessment>,
) -> super::Result<ScanFileDecision> {
    let identity = scan_file_valid(file)?;
    // Validate known receipt before considering local parse prerequisites. A missing
    // or contradictory tracked authority can never turn into an untracked scan.
    let receipt = match authority {
        ScanAuthority::Receipt { .. } => Some(scan_receipt(c, authority).await?),
        ScanAuthority::Local { .. } => None,
    };
    let owner = receipt
        .as_ref()
        .map(|r| r.owner)
        .unwrap_or_else(|| match authority {
            ScanAuthority::Local { owner } => *owner,
            _ => unreachable!(),
        });
    if matches!(authority, ScanAuthority::Local { .. }) && file.download_name.is_some() {
        return Err(SearchError("download_name_requires_receipt"));
    }
    let facts = scan_owner_facts(c, owner).await?;
    let tv = owner.media() == MediaDomain::Tv;
    let Some((stem, extension)) = file.basename.rsplit_once('.') else {
        return Ok(scan_rejected("unsupported_file_type"));
    };
    if !scan_extension_supported(extension, tv) {
        return Ok(scan_rejected(
            if crate::media_files::is_archive_extension(extension) {
                "archive_file"
            } else {
                "unsupported_file_type"
            },
        ));
    }
    if scan_path_excluded(file, tv) {
        return Ok(scan_rejected("excluded_media_path"));
    }
    // "Sample" can be a title; measured runtime and excluded directory segments decide samples.
    // Resolve every independent observation against this owner before
    // comparing identities or deriving edition-dependent import evidence.
    let parse_identity = |value: &str| {
        let mut file = parser::parse_downloaded(value, tv)?;
        if !tv && file.parsed.edition.is_some() {
            let titles = parser::TitleChoices::new(value, Some(&file.parsed));
            if let Some(rank) = std::iter::once(&facts.title)
                .chain(facts.alternatives.iter())
                .filter_map(|name| titles.rank(name))
                .max()
            {
                titles.apply(rank, &mut file.parsed);
            }
        }
        Ok(file)
    };
    let mut parsed = match parse_identity(stem) {
        Ok(p) => p,
        Err(code) => return Ok(scan_rejected(code)),
    };
    let folder = file
        .folder_name
        .map(folder_identity)
        .map(parse_identity)
        .transpose()
        .map_err(SearchError)?;
    let pack = file
        .pack_name
        .map(parse_identity)
        .transpose()
        .map_err(SearchError)?;
    if let Some(pack) = &pack {
        use parser::DownloadedNumbering::{Episodes, Season};
        if !matches!(authority, ScanAuthority::Local { .. })
            || !matches!((&pack.numbering, folder.as_ref().and_then(|p| p.numbering.as_ref())),
                (Some(Season { season }), Some(Episodes { season: inner, .. })) if season == inner)
        {
            return Ok(scan_rejected("folder_target_mismatch"));
        }
    }
    let download = file
        .download_name
        .map(parse_identity)
        .transpose()
        .map_err(SearchError)?;
    let receipt_parsed = receipt
        .as_ref()
        .map(|r| parse_identity(&r.title))
        .transpose()
        .map_err(SearchError)?;
    let mut identified = false;
    for observed in std::iter::once(&parsed)
        .chain(folder.iter())
        .chain(pack.iter())
        .chain(download.iter())
        .chain(receipt_parsed.iter())
    {
        if observed.parsed.title.is_empty()
            && observed.parsed.tmdb_id.is_none()
            && observed.parsed.imdb_id.is_none()
        {
            continue;
        }
        if !identity_agrees(&facts, &observed.parsed) {
            return Ok(scan_rejected("filename_target_mismatch"));
        }
        if let ScanOwner::Movies { movie_id } = owner
            && other_movie_owns_id(
                c,
                movie_id,
                observed.parsed.tmdb_id,
                observed.parsed.imdb_id.as_deref(),
            )
            .await?
        {
            return Ok(scan_rejected("filename_target_mismatch"));
        }
        identified = true;
    }
    if !identified {
        return Ok(scan_rejected("missing_owner_identification"));
    }
    if let ScanAuthority::Local { .. } = authority {
        // Explicit owner is not permission to override a collision in catalog identity.
        let observed = if !parsed.parsed.title.is_empty()
            || parsed.parsed.tmdb_id.is_some()
            || parsed.parsed.imdb_id.is_some()
        {
            stem
        } else {
            file.folder_name
                .ok_or(SearchError("missing_owner_identification"))?
        };
        if resolve_scan_owner(c, owner.media(), observed).await? != owner {
            return Ok(scan_rejected("filename_target_mismatch"));
        }
    }
    let (members, target, runtime, files) = match owner {
        ScanOwner::Tv { series_id } => {
            for candidate_numbering in [
                parsed.numbering.as_ref(),
                folder.as_ref().and_then(|f| f.numbering.as_ref()),
                pack.as_ref().and_then(|p| p.numbering.as_ref()),
                download.as_ref().and_then(|d| d.numbering.as_ref()),
                receipt_parsed.as_ref().and_then(|r| r.numbering.as_ref()),
            ] {
                if let Some(reason) =
                    super::downloaded_specs::unsupported_pack_or_split_reason(candidate_numbering)
                {
                    return Ok(scan_rejected(reason));
                }
            }
            let catalog = scan_catalog(c, series_id).await?;
            let series_type = facts
                .series_type
                .as_deref()
                .ok_or(SearchError("series_type_unconfigured"))?;
            let numbering = parsed
                .numbering
                .as_ref()
                .or_else(|| folder.as_ref().and_then(|f| f.numbering.as_ref()))
                .ok_or(SearchError("file_numbering_incomplete"))?;
            let members = scan_members(&catalog, numbering, facts.scene, series_type, false)?;
            let folder_numbering = folder.as_ref().and_then(|f| f.numbering.as_ref());
            if facts.scene
                && let Some(parser::DownloadedNumbering::Season { season }) = folder_numbering
            {
                if !scene_season_allows(&catalog, *season, numbering, &members)? {
                    return Ok(scan_rejected("folder_target_mismatch"));
                }
            } else if let Some(numbering) = folder_numbering {
                let allowed: BTreeSet<_> =
                    scan_members(&catalog, numbering, facts.scene, series_type, true)?
                        .into_iter()
                        .map(|m| m.episode_id)
                        .collect();
                if members.iter().any(|m| !allowed.contains(&m.episode_id)) {
                    return Ok(scan_rejected("folder_target_mismatch"));
                }
            }
            if receipt
                .as_ref()
                .is_some_and(|r| members.iter().any(|m| !r.episodes.contains(&m.episode_id)))
            {
                return Ok(scan_rejected("release_target_mismatch"));
            }
            if super::downloaded_specs::missing_required_absolute_number(
                c,
                series_id,
                series_type,
                &members,
                chrono::Utc::now().timestamp(),
            )
            .await?
            {
                return Ok(scan_rejected("episode_absolute_number_unknown"));
            }
            let runtime = scan_runtime(&members, facts.runtime)?;
            let files = members.iter().map(|m| m.old_file_id).collect::<Vec<_>>();
            let ids: Vec<i64> = members.iter().map(|m| m.episode_id).collect();
            if super::downloaded_specs::has_more_episodes_on_disk(c, &files, &ids).await? {
                return Ok(scan_rejected("episode_file_contains_more_episodes"));
            }
            (
                members,
                ReleaseTarget::Tv {
                    series_id,
                    episode_ids: ids,
                },
                runtime,
                files,
            )
        }
        ScanOwner::Movies { movie_id } => (
            Vec::new(),
            ReleaseTarget::Movies { movie_id },
            facts.runtime,
            vec![facts.old_file],
        ),
    };
    let revision = super::revision::scan_revision(
        &parsed.parsed,
        // A pack revision is folder evidence only when the episode folder lacks its own marker.
        folder
            .as_ref()
            .filter(|f| f.parsed.revision_marker)
            .or(pack.as_ref())
            .or(folder.as_ref())
            .map(|f| &f.parsed),
        download.as_ref().map(|f| &f.parsed),
        receipt
            .as_ref()
            .and_then(|r| r.evidence.as_ref())
            .and_then(|e| e.revision.as_ref()),
    )
    .map_err(SearchError)?;
    // Preserve every observation in proof; choose technical facts only from an
    // actual parsed observation when the filename did not supply them.
    if parsed.parsed.quality_name.is_none() {
        parsed.parsed.quality_name = folder
            .as_ref()
            .and_then(|p| p.parsed.quality_name.clone())
            .or_else(|| pack.as_ref().and_then(|p| p.parsed.quality_name.clone()))
            .or_else(|| {
                download
                    .as_ref()
                    .and_then(|p| p.parsed.quality_name.clone())
            })
            .or_else(|| {
                receipt_parsed
                    .as_ref()
                    .and_then(|p| p.parsed.quality_name.clone())
            });
    }
    parsed.parsed.revision = Some(revision.effective.clone());
    let mut evidence = crate::custom_formats::parsed(stem, &parsed.parsed, tv, Some(file.size));
    evidence.filename = Some(file.basename.into());
    // CF revision evidence must refer to an actual retained observation, not an
    // effective value rewritten onto the filename's different marker provenance.
    evidence.revision = [
        Some(&revision.filename),
        revision.folder.as_ref(),
        revision.download.as_ref(),
        revision.receipt.as_ref(),
    ]
    .into_iter()
    .flatten()
    .find(|observed| observed.value == revision.effective)
    .cloned();
    evidence.release_type = tv.then_some(if members.len() > 1 { 2 } else { 1 });
    if let Some(prior) = receipt.as_ref().and_then(|r| r.evidence.as_ref()) {
        evidence.title = prior.title.clone();
        evidence.indexer_flags = prior.indexer_flags;
        if evidence.languages.is_none() {
            evidence.languages = prior.languages.clone();
        }
        if evidence.release_group.is_none() {
            evidence.release_group = prior.release_group.clone();
        }
    }
    crate::custom_formats::populate_quality(
        c,
        &mut evidence,
        parsed.parsed.quality_name.as_deref(),
        tv,
    )
    .await?;
    let quality = match decision::assess_downloaded_quality(
        c,
        &target,
        &facts.root,
        facts.profile,
        &files,
        &parsed.parsed,
        &evidence,
        facts.original_language,
        warmed,
    )
    .await
    {
        Ok(q) => q,
        Err(SearchError("quality_observation_required")) => {
            return Ok(ScanFileDecision::NeedsObservation {
                requirements: vec![ScanPrerequisite::QualityObservation],
            });
        }
        Err(e) => return Err(e),
    };
    if !quality.reasons.is_empty() {
        let reasons = quality.reasons.clone();
        *rejected_quality = Some(quality);
        return Ok(ScanFileDecision::Rejected { reasons });
    }
    let import_policy = crate::import_policy::read(c, owner.media())
        .await
        .map_err(|_| SearchError("import_policy_unavailable"))?;
    let proof = ScanDecisionProof {
        version: 1,
        owner,
        basename: file.basename.into(),
        relative_path: file.relative_path.into(),
        size: file.size,
        source_identity_json: identity,
        folder_name: file.folder_name.map(str::to_owned),
        pack_name: file.pack_name.map(str::to_owned),
        download_name: file.download_name.map(str::to_owned),
        authority_fingerprint: receipt
            .as_ref()
            .map(|r| r.fingerprint.clone())
            .unwrap_or(decision::facts_digest(authority)?),
        owner_fingerprint: decision::facts_digest(&facts)?,
        membership_fingerprint: decision::facts_digest(&members)?,
        parsed_fingerprint: decision::facts_digest(&(
            &parsed,
            &folder,
            &download,
            &receipt_parsed,
        ))?,
        // Revalidation must observe changed import settings before any filesystem effect.
        policy_fingerprint: decision::facts_digest(&(&quality, &import_policy))?,
        evidence_fingerprint: decision::facts_digest(&evidence)?,
        revision: revision.clone(),
    };
    if serde_json::to_vec(&proof)
        .map_err(|_| SearchError("scan_proof_invalid"))?
        .len()
        > SCAN_PROOF_BYTES
    {
        return Err(SearchError("scan_proof_limit"));
    }
    let preference = ScanPreference {
        policy: super::revision::preference_key(
            quality.rank,
            Some(&revision.effective),
            quality.score,
            quality.mode,
        )
        .map_err(SearchError)?,
        size: file.size,
        normalized_path: file.relative_path.to_lowercase(),
        relative_path: file.relative_path.into(),
    };
    Ok(ScanFileDecision::PolicyEligible(ScanPolicyEligible {
        proof,
        target,
        members,
        root: facts.root,
        parsed,
        evidence,
        revision,
        quality,
        import_policy,
        runtime_minutes: runtime,
        preference,
        requirements: vec![
            ScanPrerequisite::MediaSample,
            ScanPrerequisite::AudioObservation,
            ScanPrerequisite::SiblingMultipart,
            ScanPrerequisite::UnpackingState,
            ScanPrerequisite::DestinationSpace,
            ScanPrerequisite::NamingPolicy,
            ScanPrerequisite::ImportHistoryCoverage,
        ],
    }))
}
/// Deterministic whole-file greedy selection; a shared physical file is never
/// partially selected. The scanner separately rejects hardlink identity aliases.
pub(crate) fn select_scan_files(files: &[ScanPolicyEligible]) -> super::Result<Vec<usize>> {
    if files.len() > parser::MAX_DOWNLOADED_MEMBERS {
        return Err(SearchError("scan_file_limit"));
    }
    let mut order: Vec<_> = (0..files.len()).collect();
    let mut paths = BTreeSet::new();
    for file in files {
        if !paths.insert((
            &file.proof.relative_path,
            file.proof.owner.id(),
            file.proof.owner.media() as u8,
        )) {
            return Err(SearchError("duplicate_scan_file"));
        }
    }
    order.sort_by(|a, b| files[*b].preference.cmp(&files[*a].preference));
    let mut claimed = BTreeSet::new();
    let mut selected = Vec::new();
    for i in order {
        let keys: Vec<_> = match &files[i].target {
            ReleaseTarget::Tv {
                series_id,
                episode_ids,
            } => episode_ids.iter().map(|id| (0, *series_id, *id)).collect(),
            ReleaseTarget::Movies { movie_id } => vec![(1, *movie_id, 0)],
        };
        if keys.iter().all(|key| !claimed.contains(key)) {
            claimed.extend(keys);
            selected.push(i);
        }
    }
    Ok(selected)
}

#[cfg(test)]
mod scan_tests {
    use super::*;
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    async fn fixture() -> (Scratch, crate::db::Database, crate::db::PooledConnection) {
        let s = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-scan-decision-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&s.0).unwrap();
        let db = crate::db::Database::open_local(s.0.join("db"))
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        // Import comparisons intentionally do not inherit release wanted/cutoff,
        // availability, upgrade_allowed, minimum CF or movie-language vetoes.
        c.execute_batch("INSERT INTO series(id,title,path)VALUES(1,'Harbor','/fictional/tv');INSERT INTO seasons(series_id,number)VALUES(1,0),(1,1),(1,2);INSERT INTO episodes(id,series_id,season,number,title,runtime,absolute_episode_number,air_date)VALUES(1,1,1,1,'Pilot',45,47,'2026-09-24'),(2,1,1,2,'Next',45,48,'2026-09-25'),(3,1,1,3,'End',45,49,'2026-09-26');INSERT INTO movie_metadata(id,title,year,runtime,original_language)VALUES(1,'Harbor',2020,100,1);INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/fictional/movie');INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD');INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',3,0,0),(1,'tv',7,1,1),(2,'movies',3,0,0),(2,'movies',7,1,1);INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',0,7,100,100,100,NULL),(2,'movies',0,7,100,100,100,2);INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',1,1,'standard',0);INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)VALUES('movies',1,2,'released');").await.unwrap();
        (s, db, c)
    }
    const IDENTITY: &str = r#"{"version":1,"dev":1,"ino":2,"size":1073741824,"mtime":1,"mtime_ns":0,"ctime":1,"ctime_ns":0}"#;
    fn input(name: &str) -> ScanFileInput<'_> {
        ScanFileInput {
            basename: name,
            relative_path: name,
            size: 1073741824,
            source_identity_json: IDENTITY,
            folder_name: None,
            pack_name: None,
            download_name: None,
        }
    }
    async fn assess(
        c: &Connection,
        authority: &ScanAuthority,
        file: ScanFileInput<'_>,
    ) -> ScanFileDecision {
        let warm = warm_scan_file(c, authority, file).await.unwrap();
        c.execute_batch("BEGIN").await.unwrap();
        let result = evaluate_scan_file(c, authority, file, None, &warm)
            .await
            .unwrap();
        c.execute_batch("ROLLBACK").await.unwrap();
        result
    }
    fn eligible(result: ScanFileDecision) -> ScanPolicyEligible {
        match result {
            ScanFileDecision::PolicyEligible(p) => p,
            other => panic!("expected policy eligibility, got {other:?}"),
        }
    }
    #[tokio::test]
    async fn edition_phrase_in_movie_title_survives_download_and_scan_verification() {
        let (_scratch, _db, c) = fixture().await;
        c.execute_batch("UPDATE movie_metadata SET title='The Final Cut',year=2004 WHERE id=1;
          INSERT INTO movie_metadata(id,title,year,runtime) VALUES(2,'The',2004,100);
          INSERT INTO movies(id,metadata_id,path) VALUES(2,2,'/fictional/short');
          UPDATE quality_profile_items SET allowed=1 WHERE profile_id=2;
          UPDATE quality_profile_policies SET language_id=-1,min_format_score=0 WHERE profile_id=2;")
            .await.unwrap();
        let owner = ScanOwner::Movies { movie_id: 1 };
        let authority = ScanAuthority::Local { owner };
        for (name, edition) in [
            ("The.Final.Cut.2004.1080p.WEB-DL.mkv", None),
            (
                "The.Final.Cut.2004.Extended.1080p.WEB-DL.mkv",
                Some("Extended"),
            ),
            (
                "The.Final.Cut.Directors.Cut.2004.1080p.WEB-DL.mkv",
                Some("Directors Cut"),
            ),
        ] {
            let decision = evaluate_fresh_release(&c, &MediaTarget::Movie(1), name, 1073741824)
                .await
                .unwrap();
            let accepted = decision
                .accepted
                .unwrap_or_else(|| panic!("{name}: {:?}", decision.reasons));
            assert_eq!(accepted.edition.as_deref(), edition);
            let mut source = input(name);
            source.folder_name = Some("The.Final.Cut.2004");
            let scan = eligible(assess(&c, &authority, source).await);
            assert_eq!(scan.parsed.parsed.title, "The Final Cut");
            assert_eq!(scan.evidence.edition.as_deref(), edition);
        }
    }

    #[tokio::test]
    async fn scan_observation_consumes_real_source_policy_and_retains_metadata() {
        use crate::import::{scan, scan_fs::Inventory};
        use std::{
            sync::atomic::AtomicBool,
            time::{Duration, Instant},
        };
        let (scratch, _db, c) = fixture().await;
        let directory = scratch.0.join("downloads");
        std::fs::create_dir(&directory).unwrap();
        // One second of PCM audio, identified from bytes rather than the suffix.
        // FLV is intentionally sample-exempt in both pinned import contracts.
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&16036u32.to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8000u32.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.resize(16044, 0);
        let cancel = AtomicBool::new(false);
        for (domain, authority, name) in [
            (
                MediaDomain::Tv,
                ScanAuthority::Local {
                    owner: ScanOwner::Tv { series_id: 1 },
                },
                "Harbor.S01E01.1080p.WEB-DL.flv",
            ),
            (
                MediaDomain::Movies,
                ScanAuthority::Local {
                    owner: ScanOwner::Movies { movie_id: 1 },
                },
                "Harbor.2020.1080p.WEB-DL.flv",
            ),
        ] {
            let source = directory.join(name);
            std::fs::write(&source, &wav).unwrap();
            let inventory = Inventory::capture(source.to_str().unwrap()).unwrap();
            let identity = inventory.entries()[0].identity_json().unwrap();
            let input = ScanFileInput {
                basename: name,
                relative_path: name,
                size: wav.len() as u64,
                source_identity_json: &identity,
                folder_name: None,
                pack_name: None,
                download_name: None,
            };
            let p = eligible(assess(&c, &authority, input).await);
            let observed = scan::observe(
                &inventory,
                0,
                &p,
                Instant::now() + Duration::from_secs(20),
                &cancel,
            )
            .unwrap();
            assert!(observed.reasons.is_empty(), "{:?}", observed.reasons);
            assert!(
                matches!(
                    observed.media,
                    scan::MediaObservation::Measured {
                        audio_stream_count: 1,
                        ..
                    }
                ),
                "real installed ffprobe required for this consumer test"
            );
            assert_eq!(observed.space, scan::SpaceObservation::Unavailable); // fictional owner parent
            let command = uuid::Uuid::new_v4();
            let child = uuid::Uuid::new_v4();
            c.execute("INSERT INTO downloaded_scan_commands(id,media_type,source_path,requested_mode,ready_order_at,next_attempt_at,created_at)VALUES(?1,?2,?3,'copy',100,100,100)",params![command.to_string(),crate::import_policy::domain(domain),source.to_str().unwrap()]).await.unwrap();
            c.execute("UPDATE downloaded_scan_commands SET status='running',attempts=1,run_generation=1,started_at=100 WHERE id=?",[command.to_string()]).await.unwrap();
            let decision =
                serde_json::json!({"version":1,"observation":observed.media}).to_string();
            c.execute_batch("BEGIN IMMEDIATE").await.unwrap();
            c.execute("INSERT INTO downloaded_scan_children(id,command_id,ordinal,relative_path,source_path,decision_json,disposition)VALUES(?1,?2,0,?3,?4,?5,'rejected')",params![child.to_string(),command.to_string(),name,source.to_str().unwrap(),decision]).await.unwrap();
            observed.persist_media(&c, child, command).await.unwrap();
            c.execute_batch("COMMIT").await.unwrap();
            let raw = scan::retained_media(&c, child, command, &observed.media)
                .await
                .unwrap()
                .unwrap();
            assert!(raw.contains("runtime_ticks"));
            assert!(
                scan::retained_media(&c, child, uuid::Uuid::new_v4(), &observed.media)
                    .await
                    .is_err()
            );
            let mut altered = observed.media.clone();
            if let scan::MediaObservation::Measured {
                audio_stream_count, ..
            } = &mut altered
            {
                *audio_stream_count = 0;
            }
            assert!(
                scan::retained_media(&c, child, command, &altered)
                    .await
                    .is_err()
            );
            let old = crate::import_policy::read(&c, domain).await.unwrap();
            c.execute_batch("BEGIN IMMEDIATE").await.unwrap();
            crate::import_policy::set(
                &c,
                domain,
                &crate::import_policy::Update {
                    revision: old.revision,
                    skip_free_space_check_when_importing: true,
                    minimum_free_space_mib: 100,
                    download_client_working_folders: "downloads".into(),
                    use_hardlinks: true,
                    import_extra_files: false,
                    extra_file_extensions: "srt".into(),
                },
                true,
            )
            .await
            .unwrap();
            c.execute_batch("COMMIT").await.unwrap();
            let changed = eligible(assess(&c, &authority, input).await);
            let veto = scan::observe(
                &inventory,
                0,
                &changed,
                Instant::now() + Duration::from_secs(20),
                &cancel,
            )
            .unwrap();
            assert_eq!(veto.space, scan::SpaceObservation::Skipped);
            assert_eq!(veto.reasons, vec!["working_folder"]);
            assert_eq!(std::fs::read(&source).unwrap(), wav);
            std::fs::rename(&source, source.with_extension("moved")).unwrap();
            assert_eq!(
                scan::retained_media(&c, child, command, &observed.media)
                    .await
                    .unwrap(),
                Some(raw)
            );
            assert!(
                scan::observe(
                    &inventory,
                    0,
                    &changed,
                    Instant::now() + Duration::from_secs(20),
                    &cancel
                )
                .is_err()
            );
        }
    }
    async fn filename_scores(c: &Connection, media: &str, profile: i64) {
        for (id, pattern, score) in [
            (1, "WEB-DL[.]mkv$", 60),
            (2, "renamed[.]mkv$", 20),
            (3, "current[.]mkv$", 50),
        ] {
            let specs = serde_json::json!([{"name":"Filename","required":false,"negate":false,"condition":{"kind":"release_title","pattern":pattern}}]);
            c.execute("INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specifications_json) VALUES(?,?,?,0,?)",params![id,media,format!("Filename {id}"),specs.to_string()]).await.unwrap();
            c.execute(
                "INSERT INTO quality_profile_format_scores VALUES(?,?,?,?)",
                params![profile, id, media, score],
            )
            .await
            .unwrap();
        }
    }

    /// Neither name states a language, so a language format scores both files the same.
    #[tokio::test]
    async fn scan_movie_replacement_without_a_language_ties_the_current_file() {
        let (_s, _db, c) = fixture().await;
        let authority = ScanAuthority::Local {
            owner: ScanOwner::Movies { movie_id: 1 },
        };
        c.execute_batch(
            r#"UPDATE movie_metadata SET original_language=1;
            INSERT INTO movie_files(id,movie_id,path) VALUES(1,1,'/fictional/movie/current.mkv');
            INSERT INTO file_metadata(media_type,movie_file_id,quality_id,revision_json)
            VALUES('movies',1,3,'{"version":1,"real":0,"is_repack":false}');
            INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specifications_json)
            VALUES(1,'movies','English',0,'[{"name":"English","required":false,"negate":false,"condition":{"kind":"language","value":1,"except_language":false}}]');
            INSERT INTO quality_profile_format_scores VALUES(2,1,'movies',40);"#,
        )
        .await
        .unwrap();
        let file = input("Harbor.2020.1080p.WEB-DL.mkv");
        let decided = eligible(assess(&c, &authority, file).await);
        assert_eq!(decided.quality.score, 40);
        assert_eq!(decided.quality.originals[0].score, 40);
    }

    #[tokio::test]
    async fn tv_upgrade_checks_renamed_single_and_multi_episode_scores() {
        let (_s, _db, c) = fixture().await;
        let authority = ScanAuthority::Local {
            owner: ScanOwner::Tv { series_id: 1 },
        };
        c.execute_batch(
            r#"INSERT INTO episode_files(id,series_id,path)VALUES(1,1,'/fictional/tv/current.mkv');
            UPDATE episodes SET episode_file_id=1 WHERE id=1;
            INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json)
            VALUES('tv',1,3,'{"version":1,"real":0,"is_repack":false}');
            UPDATE quality_profile_items SET allowed=1 WHERE profile_id=1;
            UPDATE quality_profile_policies SET upgrade_allowed=1,min_format_score=0,min_upgrade_format_score=1 WHERE profile_id=1;
            UPDATE quality_definitions SET min_size=0,max_size=NULL WHERE media_type='tv' AND quality_id=3;"#,
        ).await.unwrap();
        filename_scores(&c, "tv", 1).await;
        let single = input("Harbor.S01E01.1080p.WEB-DL.mkv");
        let multi = input("Harbor.S01E01-E03.1080p.WEB-DL.mkv");
        for file in [single, multi] {
            let before = eligible(assess(&c, &authority, file).await);
            assert_eq!(before.quality.score, 60);
            assert_eq!(before.quality.originals[0].score, 50);
        }
        let stale = warm_scan_file(&c, &authority, multi).await.unwrap();
        c.execute_batch("UPDATE naming_settings SET revision=revision+1,rename_enabled=1,multi_episode_style=0,standard_episode_format='S{season:00}E{episode:00} renamed' WHERE domain='tv'").await.unwrap();
        c.execute_batch("BEGIN").await.unwrap();
        assert!(matches!(
            evaluate_scan_file(&c, &authority, multi, None, &stale).await,
            Err(SearchError("scan_preflight_changed"))
        ));
        c.execute_batch("ROLLBACK").await.unwrap();

        // Sonarr's upgrade fixture distinguishes losing a previously higher score during rename.
        for file in [single, multi] {
            let warm = warm_scan_file(&c, &authority, file).await.unwrap();
            assert_eq!(warm.rejected_quality.unwrap().score, 20);
            assert!(
                matches!(assess(&c,&authority,file).await,ScanFileDecision::Rejected{reasons} if reasons==["not_custom_format_upgrade_after_rename"])
            );
        }
        let receipt =
            evaluate_fresh_release(&c, &MediaTarget::Episode(1), single.basename, single.size)
                .await
                .unwrap();
        assert!(receipt.accepted.is_none());
        assert_eq!(receipt.reasons, ["not_custom_format_upgrade_after_rename"]);
    }

    #[tokio::test]
    async fn scan_movie_upgrade_uses_rendered_score_and_explains_rename_loss() {
        let (_s, _db, c) = fixture().await;
        let authority = ScanAuthority::Local {
            owner: ScanOwner::Movies { movie_id: 1 },
        };
        let file = input("Harbor.2020.1080p.WEB-DL.mkv");
        c.execute_batch(
            r#"INSERT INTO movie_files(id,movie_id,path) VALUES(1,1,'/fictional/movie/current.mkv');
            INSERT INTO file_metadata(media_type,movie_file_id,quality_id,revision_json)
            VALUES('movies',1,3,'{"version":1,"real":0,"is_repack":false}');"#,
        )
        .await
        .unwrap();
        filename_scores(&c, "movies", 2).await;
        let before = eligible(assess(&c, &authority, file).await);
        assert_eq!(before.quality.score, 60);
        assert_eq!(before.quality.originals[0].score, 50);
        let stale = warm_scan_file(&c, &authority, file).await.unwrap();
        c.execute_batch("UPDATE naming_settings SET revision=revision+1,rename_enabled=1,standard_movie_format='{Movie Title} renamed' WHERE domain='movies'").await.unwrap();
        c.execute_batch("BEGIN").await.unwrap();
        assert!(matches!(
            evaluate_scan_file(&c, &authority, file, None, &stale).await,
            Err(SearchError("scan_preflight_changed"))
        ));
        c.execute_batch("ROLLBACK").await.unwrap();

        // Radarr UpgradeSpecificationFixture: a 60 -> 20 loss against 50 explains the rejection.
        let warm = warm_scan_file(&c, &authority, file).await.unwrap();
        assert_eq!(warm.rejected_quality.unwrap().score, 20);
        assert!(
            matches!(assess(&c,&authority,file).await,ScanFileDecision::Rejected{reasons} if reasons==["not_custom_format_upgrade_after_rename"])
        );
        // The receipt-driven importer must not replace a file the scanner would protect.
        c.execute_batch("UPDATE quality_profile_items SET allowed=1 WHERE profile_id=2;
            UPDATE quality_profile_policies SET upgrade_allowed=1,min_format_score=0,min_upgrade_format_score=1,language_id=-1 WHERE profile_id=2;
            UPDATE quality_definitions SET min_size=0,max_size=NULL WHERE media_type='movies' AND quality_id=3").await.unwrap();
        let receipt = evaluate_fresh_release(&c, &MediaTarget::Movie(1), file.basename, file.size)
            .await
            .unwrap();
        assert!(receipt.accepted.is_none());
        assert_eq!(receipt.reasons, ["not_custom_format_upgrade_after_rename"]);
        // Revision preference takes precedence even when the renamed score would also lose.
        c.execute_batch(r#"UPDATE file_metadata SET revision_json='{"version":2,"real":0,"is_repack":false}' WHERE movie_file_id=1"#).await.unwrap();
        assert!(
            matches!(assess(&c,&authority,file).await,ScanFileDecision::Rejected{reasons} if reasons==["not_revision_upgrade"])
        );
        let receipt = evaluate_fresh_release(&c, &MediaTarget::Movie(1), file.basename, file.size)
            .await
            .unwrap();
        assert!(receipt.accepted.is_none());
        assert_eq!(receipt.reasons, ["not_revision_upgrade"]);
        c.execute_batch("UPDATE revision_policies SET mode='do_not_prefer',revision=revision+1 WHERE media_type='movies'").await.unwrap();
        assert!(
            matches!(assess(&c,&authority,file).await,ScanFileDecision::Rejected{reasons} if reasons==["not_custom_format_upgrade_after_rename"])
        );
        // Tying the current score before rename was never an improvement.
        c.execute_batch("UPDATE quality_profile_format_scores SET score=50 WHERE format_id=1")
            .await
            .unwrap();
        assert!(
            matches!(assess(&c,&authority,file).await,ScanFileDecision::Rejected{reasons} if reasons==["not_custom_format_upgrade"])
        );
        // Early rendering for scoring must preserve the processing worker's naming diagnosis.
        c.execute_batch("UPDATE naming_settings SET revision=revision+1,standard_movie_format='{Unsupported}' WHERE domain='movies'").await.unwrap();
        assert!(matches!(
            evaluate_fresh_release(&c, &MediaTarget::Movie(1), file.basename, file.size).await,
            Err(SearchError("naming_render_failed"))
        ));
        assert!(matches!(
            warm_scan_file(&c, &authority, file).await,
            Err(SearchError("invalid_template"))
        ));
    }
    #[tokio::test]
    async fn scan_complete_members_runtime_and_both_domain_import_equality() {
        let (_s, _db, c) = fixture().await;
        c.execute_batch("INSERT INTO episode_files(id,series_id,path)VALUES(1,1,'/fictional/tv/old.mkv'),(2,1,'/fictional/tv/other.mkv');UPDATE episodes SET episode_file_id=1 WHERE id IN(1,2);UPDATE episodes SET episode_file_id=2 WHERE id=3;INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json)VALUES('tv',1,3,'{\"version\":1,\"real\":0,\"is_repack\":false}'),('tv',2,3,'{\"version\":1,\"real\":0,\"is_repack\":false}');INSERT INTO movie_files(id,movie_id,path)VALUES(1,1,'/fictional/movie/old.mkv');INSERT INTO file_metadata(media_type,movie_file_id,quality_id,revision_json)VALUES('movies',1,3,'{\"version\":1,\"real\":0,\"is_repack\":false}');").await.unwrap();
        let tv = ScanAuthority::Local {
            owner: ScanOwner::Tv { series_id: 1 },
        };
        let movie = ScanAuthority::Local {
            owner: ScanOwner::Movies { movie_id: 1 },
        };
        let p = eligible(assess(&c, &tv, input("Harbor.S01E01-E03.1080p.WEB-DL.mkv")).await);
        assert_eq!(
            p.members.iter().map(|m| m.episode_id).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        assert_eq!(p.runtime_minutes, Some(135));
        assert_eq!(p.quality.originals.len(), 2);
        assert_eq!(p.revision.effective.version, 1);
        assert!(!p.requirements.is_empty());
        let m = eligible(assess(&c, &movie, input("Harbor.2020.1080p.WEB-DL.mkv")).await);
        assert_eq!(m.runtime_minutes, Some(100));
        assert_eq!(m.quality.originals.len(), 1);
        // Every distinct original participates: a better third-member file rejects
        // the entire multi-member source, even though the first two compare equal.
        c.execute_batch(
            "UPDATE file_metadata SET quality_id=7 WHERE media_type='tv' AND episode_file_id=2",
        )
        .await
        .unwrap();
        assert!(
            matches!(assess(&c,&tv,input("Harbor.S01E01-E03.1080p.WEB-DL.mkv")).await,ScanFileDecision::Rejected{reasons} if reasons==["not_quality_upgrade"])
        );
        assert!(matches!(
            assess(&c, &movie, input("Harbor.2021.1080p.WEB-DL.mkv")).await,
            ScanFileDecision::Rejected { .. }
        ));
    }
    #[test]
    fn release_selection_counts_new_formats_but_excludes_samples_and_movie_only_files() {
        let files = [
            (0, "episode.WMV", 5),
            (1, "clip.sample.mov", 20),
            (2, "film.mk3d", 10),
        ];
        assert_eq!(described_by_release(files.into_iter(), true), Some(0));
        assert_eq!(described_by_release(files.into_iter(), false), Some(2));
    }

    #[tokio::test]
    async fn scan_format_breadth_and_sample_titles_retain_measured_policy() {
        let (_s, _db, c) = fixture().await;
        c.execute_batch("UPDATE series SET title='Sample' WHERE id=1;UPDATE movie_metadata SET title='Sample' WHERE id=1").await.unwrap();
        let tv = ScanAuthority::Local {
            owner: ScanOwner::Tv { series_id: 1 },
        };
        let movie = ScanAuthority::Local {
            owner: ScanOwner::Movies { movie_id: 1 },
        };
        for (authority, stem) in [(&tv, "Sample.S01E01"), (&movie, "Sample.2020")] {
            for extension in ["WEBM", "mov", "flv", "strm", "iso", "m3u", "dvr-ms"] {
                let name = format!("{stem}.1080p.WEB-DL.{extension}");
                let result = eligible(assess(&c, authority, input(&name)).await);
                // Format recognition and a legitimate title never bypass the measured checks.
                assert!(result.requirements.contains(&ScanPrerequisite::MediaSample));
                assert!(
                    result
                        .requirements
                        .contains(&ScanPrerequisite::AudioObservation)
                );
            }
            assert!(
                matches!(assess(&c, authority, input(&format!("{stem}.1080p.WEB-DL.exe"))).await,
                ScanFileDecision::Rejected { reasons } if reasons == ["unsupported_file_type"])
            );
        }
        eligible(assess(&c, &movie, input("Sample.2020.1080p.WEB-DL.mk3d")).await);
        assert!(
            matches!(assess(&c, &tv, input("Sample.S01E01.1080p.WEB-DL.mk3d")).await,
            ScanFileDecision::Rejected { reasons } if reasons == ["unsupported_file_type"])
        );
    }
    #[tokio::test]
    async fn scan_import_settings_are_domain_scoped_and_invalidate_retained_proofs() {
        use crate::import_policy::{self, Update};
        let (_s, _db, c) = fixture().await;
        for (media, other, owner, name) in [
            (
                MediaDomain::Tv,
                MediaDomain::Movies,
                ScanOwner::Tv { series_id: 1 },
                "Harbor.S01E01.1080p.WEB-DL.mkv",
            ),
            (
                MediaDomain::Movies,
                MediaDomain::Tv,
                ScanOwner::Movies { movie_id: 1 },
                "Harbor.2020.1080p.WEB-DL.mkv",
            ),
        ] {
            let authority = ScanAuthority::Local { owner };
            let file = input(name);
            let before = eligible(assess(&c, &authority, file).await);
            let warm = warm_scan_file(&c, &authority, file).await.unwrap();
            let other_policy = import_policy::read(&c, other).await.unwrap();
            let tx = c
                .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
                .await
                .unwrap();
            import_policy::set(
                &tx,
                other,
                &Update {
                    revision: other_policy.revision,
                    skip_free_space_check_when_importing: !other_policy
                        .skip_free_space_check_when_importing,
                    minimum_free_space_mib: other_policy.minimum_free_space_mib,
                    download_client_working_folders: other_policy.download_client_working_folders,
                    use_hardlinks: true,
                    import_extra_files: false,
                    extra_file_extensions: "srt".into(),
                },
                true,
            )
            .await
            .unwrap();
            tx.commit().await.unwrap();
            c.execute_batch("BEGIN").await.unwrap();
            eligible(
                evaluate_scan_file(&c, &authority, file, Some(&before.proof), &warm)
                    .await
                    .unwrap(),
            );
            c.execute_batch("ROLLBACK").await.unwrap();
            // Every setting and an explicit same-value revision invalidate old approval.
            for changed in 0..4 {
                let before = eligible(assess(&c, &authority, file).await);
                let warm = warm_scan_file(&c, &authority, file).await.unwrap();
                let current = import_policy::read(&c, media).await.unwrap();
                assert_eq!(before.import_policy, current);
                let mut update = Update {
                    revision: current.revision,
                    skip_free_space_check_when_importing: current
                        .skip_free_space_check_when_importing,
                    minimum_free_space_mib: current.minimum_free_space_mib,
                    download_client_working_folders: current.download_client_working_folders,
                    use_hardlinks: true,
                    import_extra_files: false,
                    extra_file_extensions: "srt".into(),
                };
                match changed {
                    0 => {
                        update.skip_free_space_check_when_importing =
                            !update.skip_free_space_check_when_importing
                    }
                    1 => update.minimum_free_space_mib += 1,
                    2 => update.download_client_working_folders = " busy|_FAILED_".into(),
                    _ => (),
                }
                let tx = c
                    .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
                    .await
                    .unwrap();
                let saved = import_policy::set(&tx, media, &update, true).await.unwrap();
                tx.commit().await.unwrap();
                c.execute_batch("BEGIN").await.unwrap();
                assert_eq!(
                    evaluate_scan_file(&c, &authority, file, Some(&before.proof), &warm)
                        .await
                        .unwrap_err()
                        .0,
                    "scan_preflight_changed"
                );
                c.execute_batch("ROLLBACK").await.unwrap();
                let current = eligible(assess(&c, &authority, file).await);
                assert_eq!(current.import_policy, saved);
                assert!(
                    current
                        .requirements
                        .contains(&ScanPrerequisite::DestinationSpace)
                );
                assert!(
                    current
                        .requirements
                        .contains(&ScanPrerequisite::UnpackingState)
                );
            }
        }
    }
    #[tokio::test]
    async fn scan_runtime_uses_series_fallback_and_invalidates_proof() {
        let (_s, _db, c) = fixture().await;
        let authority = ScanAuthority::Local {
            owner: ScanOwner::Tv { series_id: 1 },
        };
        let file = input("Harbor.S01E01-E03.1080p.WEB-DL.mkv");
        c.execute_batch("UPDATE series SET runtime=20 WHERE id=1;UPDATE episodes SET runtime=CASE id WHEN 1 THEN 10 WHEN 2 THEN 0 ELSE NULL END").await.unwrap();
        let selected = eligible(assess(&c, &authority, file).await);
        assert_eq!(selected.runtime_minutes, Some(50));
        let warm = warm_scan_file(&c, &authority, file).await.unwrap();
        c.execute_batch("UPDATE series SET runtime=30 WHERE id=1;BEGIN")
            .await
            .unwrap();
        assert_eq!(
            evaluate_scan_file(&c, &authority, file, Some(&selected.proof), &warm)
                .await
                .unwrap_err()
                .0,
            "scan_preflight_changed"
        );
        c.execute_batch("ROLLBACK").await.unwrap();
        assert_eq!(
            eligible(assess(&c, &authority, file).await).runtime_minutes,
            Some(70)
        );
        c.execute_batch("UPDATE series SET runtime=NULL WHERE id=1")
            .await
            .unwrap();
        assert_eq!(
            eligible(assess(&c, &authority, file).await).runtime_minutes,
            Some(10)
        );
        c.execute_batch("UPDATE episodes SET runtime=0")
            .await
            .unwrap();
        // Upstream's zero-total fallback is45 once for this file, not once per unknown episode.
        assert_eq!(
            eligible(assess(&c, &authority, file).await).runtime_minutes,
            Some(45)
        );
        c.execute_batch("UPDATE series SET runtime=0 WHERE id=1;UPDATE episodes SET runtime=NULL")
            .await
            .unwrap();
        assert_eq!(
            eligible(assess(&c, &authority, file).await).runtime_minutes,
            Some(45)
        );
        let mut members = selected.members;
        members[0].runtime = Some(i64::MAX);
        members[1].runtime = Some(1);
        assert_eq!(
            scan_runtime(&members, None).unwrap_err().0,
            "runtime_overflow"
        );
    }
    #[tokio::test]
    async fn scan_measured_sample_and_audio_boundaries_keep_domain_exemptions() {
        use crate::import::probe::Observation;
        let observed = |ticks: Option<i64>, audio: bool| {
            let duration =
                ticks.map(|ticks| format!("{}.{:07}", ticks / 10_000_000, ticks % 10_000_000));
            let streams = if audio {
                serde_json::json!([{"codec_type":"audio"}])
            } else {
                serde_json::json!([])
            };
            Observation::Measured(
                crate::media_files::probe::parse(
                    &serde_json::to_vec(
                        &serde_json::json!({"format":{"duration":duration},"streams":streams}),
                    )
                    .unwrap(),
                )
                .unwrap(),
            )
        };
        let (_s, _db, c) = fixture().await;
        for (authority, name) in [
            (
                ScanAuthority::Local {
                    owner: ScanOwner::Tv { series_id: 1 },
                },
                "Harbor.S01E01.1080p.WEB-DL.mkv",
            ),
            (
                ScanAuthority::Local {
                    owner: ScanOwner::Movies { movie_id: 1 },
                },
                "Harbor.2020.1080p.WEB-DL.mkv",
            ),
        ] {
            let mut decision = eligible(assess(&c, &authority, input(name)).await);
            for (expected, seconds) in [
                (0, 15),
                (3, 15),
                (4, 90),
                (10, 90),
                (11, 300),
                (30, 300),
                (31, 600),
                (100, 600),
            ] {
                decision.runtime_minutes = Some(expected);
                assert!(
                    decision
                        .media_rejections(&observed(Some(seconds * 10_000_000), true))
                        .is_empty()
                );
                assert_eq!(
                    decision.media_rejections(&observed(Some(seconds * 10_000_000 - 1), true)),
                    ["sample_file"]
                );
            }
            assert_eq!(
                decision.media_rejections(&observed(Some(0), false)),
                ["sample_file", "no_audio_tracks"]
            );
            assert_eq!(
                decision.media_rejections(&observed(None, true)),
                ["sample_indeterminate"]
            );
            assert_eq!(
                decision.media_rejections(&Observation::Unavailable("probe_timeout")),
                ["sample_indeterminate"]
            );
            for extension in ["FLV", "strm", "ISO", "img", "m2ts"] {
                decision.proof.basename = name.replace("mkv", extension);
                let exempt = extension.eq_ignore_ascii_case("flv")
                    || extension == "strm"
                    || matches!(
                        authority,
                        ScanAuthority::Local {
                            owner: ScanOwner::Movies { .. }
                        }
                    );
                let reasons = decision.media_rejections(&Observation::Unavailable("probe_failed"));
                assert_eq!(reasons.is_empty(), exempt);
                let reasons = decision.media_rejections(&observed(Some(0), false));
                assert!(reasons.contains(&"no_audio_tracks"));
                assert_eq!(!reasons.contains(&"sample_file"), exempt);
            }
            if matches!(
                authority,
                ScanAuthority::Local {
                    owner: ScanOwner::Tv { .. }
                }
            ) {
                decision.proof.basename = name.into();
                decision.members[0].season = 0;
                assert!(
                    decision
                        .media_rejections(&Observation::Unavailable("probe_failed"))
                        .is_empty()
                );
                assert_eq!(
                    decision.media_rejections(&observed(Some(0), false)),
                    ["no_audio_tracks"]
                );
            }
        }
    }
    #[tokio::test]
    async fn scan_excludes_relative_extras_without_rejecting_owner_titles() {
        let (_s, _db, c) = fixture().await;
        for (authority, name, tv) in [
            (
                ScanAuthority::Local {
                    owner: ScanOwner::Tv { series_id: 1 },
                },
                "Harbor.S01E01.1080p.WEB-DL.mkv",
                true,
            ),
            (
                ScanAuthority::Local {
                    owner: ScanOwner::Movies { movie_id: 1 },
                },
                "Harbor.2020.1080p.WEB-DL.mkv",
                false,
            ),
        ] {
            for parent in [
                "nested/SaMpLeS",
                "Extras",
                "nested/.cache",
                "@eaDir",
                "Plex Versions",
            ] {
                let relative = format!("{parent}/{name}");
                let file = ScanFileInput {
                    relative_path: &relative,
                    ..input(name)
                };
                assert!(matches!(assess(&c, &authority, file).await,
                    ScanFileDecision::Rejected { reasons } if reasons == ["excluded_media_path"]));
            }
            for parent in ["sample", "backdrops", "theme_music", "My Samples"] {
                let relative = format!("{parent}/{name}");
                let file = ScanFileInput {
                    relative_path: &relative,
                    ..input(name)
                };
                let rejected = (parent == "sample" && !tv)
                    || (tv && matches!(parent, "backdrops" | "theme_music"));
                let result = assess(&c, &authority, file).await;
                if rejected {
                    assert!(
                        matches!(result, ScanFileDecision::Rejected { reasons } if reasons == ["excluded_media_path"])
                    );
                } else {
                    eligible(result);
                }
            }
            let trailer = name.replace(".mkv", "-trailer.mkv");
            assert!(matches!(assess(&c, &authority, input(&trailer)).await,
                ScanFileDecision::Rejected { reasons } if reasons == ["excluded_media_path"]));
        }
    }
    #[tokio::test]
    async fn scan_daily_absolute_scene_complete_and_ambiguous_members() {
        let (_s, _db, c) = fixture().await;
        let tv = ScanAuthority::Local {
            owner: ScanOwner::Tv { series_id: 1 },
        };
        c.execute_batch("UPDATE library_settings SET series_type='daily' WHERE series_id=1;INSERT INTO episodes(id,series_id,season,number,title,air_date)VALUES(4,1,0,1,'Special','2026-09-24')").await.unwrap();
        let p = eligible(
            assess(
                &c,
                &tv,
                input("Harbor.2026.09.24.2026.09.25.1080p.WEB-DL.mkv"),
            )
            .await,
        );
        assert_eq!(p.members.len(), 2);
        c.execute_batch("UPDATE library_settings SET series_type='anime',use_scene_numbering=1 WHERE series_id=1;UPDATE episodes SET scene_season_number=3,scene_episode_number=7 WHERE id IN(1,2);UPDATE episodes SET scene_season_number=3,scene_episode_number=8 WHERE id=3").await.unwrap();
        let p = eligible(assess(&c, &tv, input("Harbor.S03E07E08.1080p.WEB-DL.mkv")).await);
        assert_eq!(p.members.len(), 3);
        let p = eligible(assess(&c, &tv, input("Harbor - 047-049v0 1080p WEB-DL.mkv")).await);
        assert_eq!(p.members.len(), 3);
        assert_eq!(p.revision.effective.version, 0);
        c.execute_batch("UPDATE episodes SET unverified_scene_numbering=1 WHERE id=2")
            .await
            .unwrap();
        assert_eq!(
            warm_scan_file(&c, &tv, input("Harbor.S03E07.1080p.WEB-DL.mkv"))
                .await
                .err()
                .unwrap()
                .0,
            "scene_mapping_unverified"
        );
        c.execute_batch("UPDATE episodes SET absolute_episode_number=47 WHERE id=2")
            .await
            .unwrap();
        assert_eq!(
            warm_scan_file(&c, &tv, input("Harbor - 047 1080p WEB-DL.mkv"))
                .await
                .err()
                .unwrap()
                .0,
            "episode_match_ambiguous"
        );
        assert_eq!(
            warm_scan_file(&c, &tv, input("Harbor.S01E01-E05.1080p.WEB-DL.mkv"))
                .await
                .err()
                .unwrap()
                .0,
            "episode_match_missing"
        );
    }
    #[tokio::test]
    async fn scene_season_folder_requires_complete_unique_verified_numbers() {
        let (_s, _db, c) = fixture().await;
        let tv = ScanAuthority::Local {
            owner: ScanOwner::Tv { series_id: 1 },
        };
        c.execute_batch(
            "UPDATE library_settings SET use_scene_numbering=1 WHERE series_id=1;
             UPDATE episodes SET scene_season_number=1,scene_episode_number=number+6;",
        )
        .await
        .unwrap();
        let file = ScanFileInput {
            folder_name: Some("Harbor.S01.1080p.WEB-DL"),
            ..input("Harbor.S01E07.1080p.WEB-DL.mkv")
        };
        // A scene_2 season differs from both the primary and ordinary seasons.
        c.execute_batch("INSERT INTO series_scene_coordinates(episode_id,series_id,tvdb_season,tvdb_episode,scene_season,scene_episode,slot)
            VALUES(1,1,1,1,5,7,'scene_2');").await.unwrap();
        eligible(
            assess(
                &c,
                &tv,
                ScanFileInput {
                    folder_name: Some("Harbor.S05.1080p.WEB-DL"),
                    ..input("Harbor.S05E07.1080p.WEB-DL.mkv")
                },
            )
            .await,
        );
        // Ordinary 1x01 is mapped to scene 1x07. Falling back would claim the same ID.
        let wrong = ScanFileInput {
            folder_name: file.folder_name,
            ..input("Harbor.S01E01.1080p.WEB-DL.mkv")
        };
        assert!(matches!(assess(&c, &tv, wrong).await,
            ScanFileDecision::Rejected { reasons } if reasons == ["folder_target_mismatch"]));
        eligible(assess(&c, &tv, file).await);
        for (number, unverified, code) in [
            (None, 0, "scene_mapping_incomplete"),
            // Imported catalogs may contain zero. Only a scene season can be zero.
            (Some(0), 0, "scene_mapping_incomplete"),
            (Some(8), 0, "ambiguous_scene_number"),
            (Some(9), 1, "scene_mapping_unverified"),
        ] {
            c.execute("UPDATE episodes SET scene_episode_number=?,unverified_scene_numbering=? WHERE id=3",
                params![number, unverified]).await.unwrap();
            assert_eq!(warm_scan_file(&c, &tv, file).await.err().unwrap().0, code);
        }
        c.execute_batch("UPDATE episodes SET scene_season_number=0,scene_episode_number=number+6,unverified_scene_numbering=0;")
            .await.unwrap();
        eligible(
            assess(
                &c,
                &tv,
                ScanFileInput {
                    folder_name: Some("Harbor.S00.1080p.WEB-DL"),
                    ..input("Harbor.S00E07.1080p.WEB-DL.mkv")
                },
            )
            .await,
        );
    }
    /// #646 review: an unmapped scene-enabled series imports an ordinary season pack;
    /// a known mapping is never claimed by the ordinary fallback.
    #[tokio::test]
    async fn unmapped_scene_series_imports_ordinary_season_pack() {
        let (_s, _db, c) = fixture().await;
        let tv = ScanAuthority::Local {
            owner: ScanOwner::Tv { series_id: 1 },
        };
        c.execute_batch("UPDATE library_settings SET use_scene_numbering=1 WHERE series_id=1;")
            .await
            .unwrap();
        fn pack(name: &str) -> ScanFileInput<'_> {
            ScanFileInput {
                folder_name: Some("Harbor.S01.1080p.WEB-DL"),
                ..input(name)
            }
        }
        // No scene mappings: the ordinary pack selects all three episodes.
        let p = eligible(assess(&c, &tv, pack("Harbor.S01E01E02E03.1080p.WEB-DL.mkv")).await);
        assert_eq!(p.members.len(), 3);
        // A mapped episode keeps its scene identity; the unmapped rest still import.
        c.execute_batch(
            "UPDATE episodes SET scene_season_number=3,scene_episode_number=7 WHERE id=1;",
        )
        .await
        .unwrap();
        let p = eligible(assess(&c, &tv, pack("Harbor.S01E02.1080p.WEB-DL.mkv")).await);
        assert_eq!(p.members.len(), 1);
        assert_eq!(p.members[0].episode_id, 2);
        // The mapped episode's ordinary coordinate is not claimed by the fallback.
        assert_eq!(
            warm_scan_file(&c, &tv, pack("Harbor.S01E01.1080p.WEB-DL.mkv"))
                .await
                .err()
                .unwrap()
                .0,
            "episode_match_missing"
        );
    }

    #[tokio::test]
    async fn scan_proof_rejects_changed_identity_membership_and_policy() {
        let (_s, _db, c) = fixture().await;
        let tv = ScanAuthority::Local {
            owner: ScanOwner::Tv { series_id: 1 },
        };
        let file = input("Harbor.S01E01.1080p.WEB-DL.mkv");
        let warm = warm_scan_file(&c, &tv, file).await.unwrap();
        let proof = match warm.decision() {
            ScanFileDecision::PolicyEligible(p) => p.proof.clone(),
            other => panic!("{other:?}"),
        };
        c.execute_batch("BEGIN").await.unwrap();
        assert!(
            evaluate_scan_file(&c, &tv, file, Some(&proof), &warm)
                .await
                .is_ok()
        );
        let changed = IDENTITY.replace("\"ino\":2", "\"ino\":3");
        assert_eq!(
            evaluate_scan_file(
                &c,
                &tv,
                ScanFileInput {
                    source_identity_json: &changed,
                    ..file
                },
                Some(&proof),
                &warm
            )
            .await
            .unwrap_err()
            .0,
            "scan_preflight_changed"
        );
        c.execute_batch("ROLLBACK;UPDATE episodes SET runtime=46 WHERE id=1;BEGIN")
            .await
            .unwrap();
        assert_eq!(
            evaluate_scan_file(&c, &tv, file, Some(&proof), &warm)
                .await
                .unwrap_err()
                .0,
            "scan_preflight_changed"
        );
        c.execute_batch("ROLLBACK;UPDATE quality_profile_policies SET min_format_score=99 WHERE profile_id=1;BEGIN").await.unwrap();
        assert_eq!(
            evaluate_scan_file(&c, &tv, file, None, &warm)
                .await
                .unwrap_err()
                .0,
            "scan_preflight_changed"
        );
        c.execute_batch("ROLLBACK").await.unwrap();
        assert_eq!(
            evaluate_scan_file(&c, &tv, file, None, &warm)
                .await
                .unwrap_err()
                .0,
            "scan_snapshot_required"
        );
        let observation = assess(&c, &tv, input("Harbor.S01E01.mkv")).await;
        assert!(
            matches!(observation,ScanFileDecision::NeedsObservation{requirements} if requirements==[ScanPrerequisite::QualityObservation])
        );
        assert!(
            scan_file_valid(ScanFileInput {
                relative_path: "../a.mkv",
                ..file
            })
            .is_err()
        );
        assert!(source_identity("{}", 1).is_err());
    }
    #[tokio::test]
    async fn scan_selection_is_whole_file_and_deterministic() {
        let (_s, _db, c) = fixture().await;
        let tv = ScanAuthority::Local {
            owner: ScanOwner::Tv { series_id: 1 },
        };
        let a = eligible(assess(&c, &tv, input("Harbor.S01E01E02.1080p.WEB-DL.mkv")).await);
        let b = eligible(assess(&c, &tv, input("Harbor.S01E02E03.1080p.WEB-DL.mkv")).await);
        let files = vec![b, a];
        assert_eq!(select_scan_files(&files).unwrap(), vec![1]);
    }
    async fn receipt(
        c: &Connection,
        media: MediaDomain,
        explicit_revision: Option<i64>,
    ) -> ScanAuthority {
        let indexer = uuid::Uuid::new_v4();
        let client = uuid::Uuid::new_v4();
        let command = uuid::Uuid::new_v4();
        let candidate = uuid::Uuid::new_v4();
        let domain = super::super::domain(media);
        for (id, implementation) in [(indexer, "torznab"), (client, "qbittorrent")] {
            c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,?,?,1,1,1,1,'http://fixture.invalid')",params![id.to_string(),implementation,implementation]).await.unwrap();
        }
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year)VALUES(?,'torznab',?,?,'[]',?,?)",params![indexer.to_string(),domain,if media==MediaDomain::Tv{"[5000]"}else{"[2000]"},if media==MediaDomain::Tv{Some(0)}else{None},if media==MediaDomain::Movies{Some(0)}else{None}]).await.unwrap();
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)VALUES(?,'qbittorrent',?,?,0,0,'started','default',0,0,0)",params![client.to_string(),domain,domain]).await.unwrap();
        c.execute("INSERT INTO rss_commands(id,name,media_type,indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at)VALUES(?,'rss_sync',?,?,1,?,1,100,100)",params![command.to_string(),domain,indexer.to_string(),client.to_string()]).await.unwrap();
        let title = if media == MediaDomain::Tv {
            "Harbor.S01E01.1080p.WEB-DL"
        } else {
            "Harbor.2020.1080p.WEB-DL"
        };
        let evidence = explicit_revision.map(|version| {
            let p =
                parser::parse(&format!("{title}.v{version}"), media == MediaDomain::Tv).unwrap();
            serde_json::to_string(&crate::custom_formats::parsed(
                title,
                &p,
                media == MediaDomain::Tv,
                Some(1073741824),
            ))
            .unwrap()
        });
        c.execute("INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,status,decision_reasons_json,created_at,updated_at)SELECT ?,id,media_type,indexer_id,indexer_revision,client_id,client_revision,?,?,?,?,'pending','[]',100,100 FROM rss_commands WHERE id=?",params![candidate.to_string(),"a".repeat(64),title,vec![1u8;29],if media==MediaDomain::Tv{Some(1)}else{None},command.to_string()]).await.unwrap();
        if media == MediaDomain::Tv {
            c.execute(
                "INSERT INTO rss_candidate_episodes VALUES(?,1,1)",
                [candidate.to_string()],
            )
            .await
            .unwrap();
        }
        let hash = "a".repeat(40);
        let identity=serde_json::json!({"version":1,"target":{"media_type":if media==MediaDomain::Tv{"episode"}else{"movie"},"id":1},"hashes":[hash],"settings_fingerprint":"c".repeat(64),"payload_sha256":"d".repeat(64)}).to_string();
        c.execute("UPDATE rss_candidates SET status='prepared',submission_identity_json=?,movie_id=? WHERE id=?",params![identity,if media==MediaDomain::Movies{Some(1)}else{None},candidate.to_string()]).await.unwrap();
        c.execute(
            "INSERT INTO rss_hash_claims VALUES(?,?,?)",
            params![client.to_string(), hash.clone(), candidate.to_string()],
        )
        .await
        .unwrap();
        c.execute(
            // Capture evidence at the schema's real dispatch boundary, never initial INSERT.
            "UPDATE rss_candidates SET status='submitting',private_payload=NULL,comparison_facts_json=? WHERE id=?",
            params![evidence,candidate.to_string()],
        )
        .await
        .unwrap();
        c.execute(
            "UPDATE rss_candidates SET status='observed',observed_hash=? WHERE id=?",
            params![hash.clone(), candidate.to_string()],
        )
        .await
        .unwrap();
        ScanAuthority::Receipt {
            candidate_id: candidate,
            provider_id: client,
            provider_revision: 1,
            media_type: media,
            remote_id: hash,
        }
    }
    #[tokio::test]
    async fn scan_real_receipt_missing_revision_is_local_evidence_not_untracked_authority() {
        let (_s, _db, c) = fixture().await;
        for (media, name) in [
            (MediaDomain::Tv, "Harbor.S01E01.1080p.WEB-DL.mkv"),
            (MediaDomain::Movies, "Harbor.2020.1080p.WEB-DL.mkv"),
        ] {
            let authority = receipt(&c, media, None).await;
            let p = eligible(assess(&c, &authority, input(name)).await);
            assert!(p.revision.receipt.is_none());
            assert_eq!(p.revision.effective.version, 1);
            let ScanAuthority::Receipt {
                candidate_id,
                provider_id,
                provider_revision,
                media_type,
                remote_id,
            } = authority
            else {
                unreachable!()
            };
            let stale = ScanAuthority::Receipt {
                candidate_id,
                provider_id,
                provider_revision: provider_revision + 1,
                media_type,
                remote_id,
            };
            assert_eq!(
                warm_scan_file(&c, &stale, input(name))
                    .await
                    .err()
                    .unwrap()
                    .0,
                "release_authority_changed"
            );
        }
        // A second receipt is a separate scenario; active receipts retain target ownership.
        let (_revision_scratch, _revision_db, c) = fixture().await;
        let authority = receipt(&c, MediaDomain::Tv, Some(2)).await;
        let p = eligible(assess(&c, &authority, input("Harbor.S01E01v0.1080p.WEB-DL.mkv")).await);
        assert_eq!(p.revision.filename.value.version, 0);
        assert_eq!(p.revision.receipt.as_ref().unwrap().value.version, 2);
        assert_eq!(p.revision.effective.version, 2);
        let client_name = "Harbor.S01E01.REAL.v0.1080p.WEB-DL";
        let with_client = ScanFileInput {
            download_name: Some(client_name),
            ..input("Harbor.S01E01.1080p.WEB-DL.mkv")
        };
        let p = eligible(assess(&c, &authority, with_client).await);
        assert_eq!(
            (p.revision.effective.real, p.revision.effective.version),
            (1, 0)
        );
        assert_eq!(p.proof.download_name.as_deref(), Some(client_name));
        assert!(p.revision.download.is_some());
        let local = ScanAuthority::Local {
            owner: ScanOwner::Tv { series_id: 1 },
        };
        assert_eq!(
            warm_scan_file(&c, &local, with_client)
                .await
                .err()
                .unwrap()
                .0,
            "download_name_requires_receipt"
        );
        // Missing known receipt must fail even when an explicit local owner could match.
        let missing = ScanAuthority::Receipt {
            candidate_id: uuid::Uuid::new_v4(),
            provider_id: uuid::Uuid::new_v4(),
            provider_revision: 1,
            media_type: MediaDomain::Tv,
            remote_id: "a".repeat(40),
        };
        assert_eq!(
            warm_scan_file(&c, &missing, input("Harbor.S01E01.mkv"))
                .await
                .err()
                .unwrap()
                .0,
            "release_authority_changed"
        );
    }
    #[tokio::test]
    async fn scan_more_than_global_cache_capacity_revalidates_all_originals() {
        let (_s, _db, c) = fixture().await;
        let specs=serde_json::json!([{"name":"English","negate":false,"required":true,"condition":{"kind":"language","value":1,"except_language":false}}]).to_string();
        // A nonempty unique catalog forces real scoring and prevents another parallel
        // fixture from restoring the first entry into the process-wide cache.
        let format_name = format!("Capacity {}", uuid::Uuid::new_v4());
        c.execute("INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specifications_json)VALUES(1,'tv',?,1,?)",params![format_name.clone(),specs]).await.unwrap();
        c.execute("UPDATE naming_settings SET revision=revision+1,rename_enabled=1,multi_episode_style=4,standard_episode_format='{episode:00} {Custom Formats}' WHERE domain='tv'",()).await.unwrap();
        c.execute_batch("BEGIN;
          WITH RECURSIVE n(i) AS(VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<2049) INSERT INTO episode_files(id,series_id,path)SELECT i,1,'/fictional/tv/old-'||i||'.mkv' FROM n;
          WITH RECURSIVE n(i) AS(VALUES(4) UNION ALL SELECT i+1 FROM n WHERE i<2049) INSERT INTO episodes(id,series_id,season,number,title,runtime,episode_file_id)SELECT i,1,1,i,'Episode '||i,45,i FROM n;
          UPDATE episodes SET episode_file_id=id WHERE id<=3;
          INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json)SELECT 'tv',id,3,'{\"version\":1,\"real\":0,\"is_repack\":false}' FROM episode_files;
          COMMIT;").await.unwrap();
        let authority = ScanAuthority::Local {
            owner: ScanOwner::Tv { series_id: 1 },
        };
        let file = input("Harbor.S01E01-E2049.1080p.WEB-DL.mkv");
        let warm = warm_scan_file(&c, &authority, file).await.unwrap();
        let prepared = match warm.decision() {
            ScanFileDecision::PolicyEligible(p) => p,
            other => panic!("{other:?}"),
        };
        assert_eq!(prepared.members.len(), 2049);
        assert_eq!(prepared.quality.originals.len(), 2049);
        let formats = crate::custom_formats::catalog(&c, MediaDomain::Tv)
            .await
            .unwrap();
        // The original cache-only approach is demonstrably insufficient here: the
        // first actual old-file score has been evicted by 2048 later distinct scores.
        assert_eq!(
            crate::custom_formats::score(
                &formats,
                MediaDomain::Tv,
                prepared.quality.originals[0].evidence.clone(),
                None,
                vec![],
                true
            )
            .await
            .unwrap_err()
            .0,
            "custom_format_state_changed"
        );
        let language = original_language(&c, &crate::db::MediaTarget::Episode(1))
            .await
            .unwrap();
        // The episode-set naming score is inserted before those originals, so it is gone too.
        assert_eq!(
            crate::custom_formats::score(
                &formats,
                MediaDomain::Tv,
                prepared.evidence.clone(),
                language,
                vec![],
                true
            )
            .await
            .unwrap_err()
            .0,
            "custom_format_state_changed"
        );
        assert!(prepared.quality.naming_pin.is_some());
        c.execute_batch("BEGIN IMMEDIATE").await.unwrap();
        let current = eligible(
            evaluate_scan_file(&c, &authority, file, Some(&prepared.proof), &warm)
                .await
                .unwrap(),
        );
        assert_eq!(current.quality.originals.len(), 2049);
        assert_eq!(current.runtime_minutes, Some(2049 * 45));
        let ids: Vec<i64> = current.members.iter().map(|m| m.episode_id).collect();
        let mut naming_pin = current.quality.naming_pin.clone();
        let destination = crate::naming::destination::resolve_episode_set_destination_pin(
            &c,
            &ids,
            &current.root,
            file.basename,
            current.quality.quality_id,
            &current.revision.effective,
            &current.evidence,
            None,
            &mut naming_pin,
        )
        .await
        .unwrap();
        assert!(destination.destination.contains("01-2049"));
        c.execute_batch("ROLLBACK").await.unwrap();
    }

    #[tokio::test]
    async fn cross_season_anime_range_folder_allows_single_season_files_and_rejects_cross_season_file()
     {
        let (_s, _db, c) = fixture().await;
        c.execute_batch(
            "UPDATE library_settings SET series_type='anime' WHERE series_id=1;
             UPDATE quality_profile_items SET allowed=1 WHERE profile_id=1;
             UPDATE episodes SET absolute_episode_number=1 WHERE id=1;
             UPDATE episodes SET absolute_episode_number=2 WHERE id=2;
             DELETE FROM episodes WHERE id=3;
             INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc,absolute_episode_number) VALUES
                (3,1,2,1,'S2E1',45,'2020-01-03T00:00:00Z',3),
                (4,1,2,2,'S2E2',45,'2020-01-04T00:00:00Z',4);",
        )
        .await
        .unwrap();
        let authority = ScanAuthority::Local {
            owner: ScanOwner::Tv { series_id: 1 },
        };
        // Individual files inside a cross-season absolute range pack folder pass validation.
        for basename in [
            "[Sub] Harbor - 01 [1080p] WEB-DL.mkv",
            "[Sub] Harbor - 03 [1080p] WEB-DL.mkv",
        ] {
            let file = ScanFileInput {
                folder_name: Some("[Sub] Harbor - 01-04 [1080p] WEB-DL"),
                ..input(basename)
            };
            let p = eligible(assess(&c, &authority, file).await);
            assert_eq!(p.members.len(), 1, "{basename}");
        }
        // A single file claiming episodes from two seasons is still rejected as cross_season_file.
        let cross_file = ScanFileInput {
            folder_name: Some("[Sub] Harbor - 01-04 [1080p] WEB-DL"),
            ..input("[Sub] Harbor - 02-03 [1080p] WEB-DL.mkv")
        };
        assert_eq!(
            warm_scan_file(&c, &authority, cross_file)
                .await
                .err()
                .unwrap()
                .0,
            "cross_season_file"
        );
    }

    #[tokio::test]
    async fn batched_absolute_range_candidates_preserve_scene_precedence_and_fallback() {
        let (_s, _db, c) = fixture().await;
        c.execute_batch(
            "DELETE FROM episodes WHERE series_id=1;
             INSERT INTO episodes(id,series_id,season,number,title,runtime,absolute_episode_number,scene_absolute_episode_number,unverified_scene_numbering) VALUES
                (1,1,1,1,'Verified',45,1,10,0),
                (2,1,1,2,'Unverified',45,2,20,1),
                (3,1,1,3,'DupSceneA',45,3,30,0),
                (4,1,1,4,'DupSceneB',45,4,30,0),
                (5,1,1,5,'Plain30',45,30,NULL,0);",
        )
        .await
        .unwrap();
        let hits = absolute_range_candidates(&c, 1, true, &[10, 20, 30, 99])
            .await
            .unwrap();
        assert_eq!(hits[&10].ids, vec![1]);
        assert!(!hits[&10].unverified_scene);
        assert_eq!(hits[&20].ids, vec![2]);
        assert!(hits[&20].unverified_scene);
        // Duplicate scene 30 falls back to unique ordinary absolute 30 (episode 5).
        assert_eq!(hits[&30].ids, vec![5]);
        assert!(!hits[&30].unverified_scene);
        assert!(!hits.contains_key(&99));
    }

    #[tokio::test]
    async fn generic_yearless_movie_filename_keeps_receipt_fallback_and_missing_stored_id_stays_unknown()
     {
        let (_s, _db, c) = fixture().await;
        c.execute_batch(
            "UPDATE movie_metadata SET tmdb_id=201,imdb_id=NULL WHERE id=1;
             INSERT INTO movie_metadata(id,tmdb_id,imdb_id,title,year,runtime,original_language)
                VALUES(2,202,'tt0000202','Other',2019,100,1);
             INSERT INTO movies(id,metadata_id,path) VALUES(2,2,'/fictional/other');
             UPDATE quality_profile_items SET allowed=1 WHERE profile_id=2;
             UPDATE quality_profile_policies SET language_id=-1,min_format_score=0 WHERE profile_id=2;",
        )
        .await
        .unwrap();
        let receipt_parsed = parser::parse("Harbor.2020.1080p.BluRay", false).unwrap();
        let receipt_ev =
            crate::custom_formats::parsed("Harbor.2020.1080p.BluRay", &receipt_parsed, false, None);
        // Generic/obfuscated yearless movie filenames fall back to the trusted receipt identity.
        for generic in ["movie.1080p.BluRay.mkv", "abc123.1080p.mkv"] {
            let decision = evaluate_bound(
                &c,
                &MediaTarget::Movie(1),
                generic,
                1_073_741_824,
                Some(receipt_ev.clone()),
                None,
                super::super::SearchContext::Rss,
                Waiver::None,
                true,
            )
            .await
            .unwrap();
            assert!(
                decision.accepted.is_some(),
                "{generic}: {:?}",
                decision.reasons
            );
        }
        // An unknown IMDb ID on a movie without stored imdb_id still matches by title + year.
        let unknown_imdb = evaluate_bound(
            &c,
            &MediaTarget::Movie(1),
            "Harbor.2020.tt9999999.1080p.BluRay.mkv",
            1_073_741_824,
            Some(receipt_ev.clone()),
            None,
            super::super::SearchContext::Rss,
            Waiver::None,
            false,
        )
        .await
        .unwrap();
        assert!(
            unknown_imdb.accepted.is_some(),
            "unknown imdb_id should pass via title+year: {:?}",
            unknown_imdb.reasons
        );
        assert_eq!(
            resolve_scan_owner(
                &c,
                MediaDomain::Movies,
                "Harbor.2020.tt9999999.1080p.BluRay"
            )
            .await
            .unwrap(),
            ScanOwner::Movies { movie_id: 1 }
        );
        // An IMDb ID owned by another library movie still rejects.
        let foreign_imdb = evaluate_bound(
            &c,
            &MediaTarget::Movie(1),
            "Harbor.2020.tt0000202.1080p.BluRay.mkv",
            1_073_741_824,
            Some(receipt_ev),
            None,
            super::super::SearchContext::Rss,
            Waiver::None,
            false,
        )
        .await
        .unwrap();
        assert_eq!(foreign_imdb.reasons, ["filename_target_mismatch"]);
        assert_eq!(
            resolve_scan_owner(
                &c,
                MediaDomain::Movies,
                "Harbor.2020.tt0000202.1080p.BluRay"
            )
            .await
            .unwrap_err()
            .0,
            "no_library_match"
        );
    }
}
