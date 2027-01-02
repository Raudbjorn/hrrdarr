//! Resolves the automated owned-import destination: the naming-template render when a
//! format is configured and enabled for the target's domain/series-type, otherwise today's
//! byte-identical basename preservation. TV episodes additionally land in the rendered
//! season folder when the series uses season folders and a season/specials format is
//! stored, as in the reference; the filename component and the season component are
//! rendered separately, and no directory is created here (see docs/naming-api.md).
use super::media::MediaNamingFacts;
use super::render::{
    self, EpisodeNamingFacts, ItemNamingFacts, MovieNamingFacts, ReleaseNamingFacts, RenderConfig,
    RenderFacts, TemplateField,
};
use crate::api::MediaDomain;
use crate::db::MediaTarget;
use libsql::{Connection, params};

#[derive(Debug)]
pub(crate) enum DestinationError {
    /// Storage failure; the caller applies its own module-local storage-error mapping.
    Db(libsql::Error),
    /// An invariant that should never break in practice (missing naming_settings row,
    /// corrupt stored enum, a target that vanished mid-lookup, or a non-UTF8 destination
    /// path) rather than a per-item content problem.
    Internal(&'static str),
    /// The configured template failed to parse or render against the current facts. The
    /// caller must surface this to the operator rather than falling back silently.
    Render(RenderFailure),
    /// A failure that may clear on retry (matcher admission, timeout or worker loss, or a
    /// storage read). Carries the processing retry code; the caller retries, never blocks.
    Unavailable(&'static str),
}
/// Maps a custom-format evaluation failure code to a retry code; `None` is deterministic.
/// `custom_format_state_changed` is a writer-side cache miss: the facts changed since the
/// warm-up, which callers already treat as a decided preflight conflict, not load.
fn transient(code: &'static str) -> Option<&'static str> {
    match code {
        "custom_format_busy" | "custom_format_timeout" | "custom_format_worker_failed" => {
            Some(code)
        }
        "release_storage_error" | "database_error" => Some("storage_error"),
        _ => None,
    }
}
/// Only allowlisted field/phase identifiers may cross the process-log boundary.
#[derive(Debug)]
pub(crate) struct RenderFailure {
    pub field: &'static str,
    pub class: &'static str,
}
impl From<libsql::Error> for DestinationError {
    fn from(error: libsql::Error) -> Self {
        Self::Db(error)
    }
}
fn internal(reason: &'static str) -> DestinationError {
    eprintln!(
        "{}",
        serde_json::json!({"level":"ERROR","event":"naming_destination_internal_error","condition":reason})
    );
    DestinationError::Internal(reason)
}

async fn quality_title(
    c: &Connection,
    media: &str,
    quality_id: i64,
) -> Result<String, DestinationError> {
    Ok(c.query(
        "SELECT title FROM quality_definitions WHERE media_type=? AND quality_id=?",
        params![media, quality_id],
    )
    .await?
    .next()
    .await?
    .ok_or_else(|| internal("quality_definition_missing"))?
    .get(0)?)
}
fn preserved(root: &str, basename: &str) -> Result<String, DestinationError> {
    std::path::Path::new(root)
        .join(basename)
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| internal("non_utf8_destination"))
}
fn join_season(root: &str, dir: Option<String>) -> String {
    match dir {
        Some(dir) => format!("{}/{}", root.trim_end_matches('/'), dir),
        None => root.to_owned(),
    }
}
/// The reference's `BuildSeasonPath`: with season folders on, render the season (or
/// specials) folder format; without a stored format the flat layout is kept, never invented.
fn season_directory(
    season_folder: Option<i64>,
    season: i64,
    season_title: Option<String>,
    season_format: Option<&str>,
    specials_format: Option<&str>,
    series_title: &str,
    item: &ItemNamingFacts,
    config: &RenderConfig<'_>,
) -> Result<Option<String>, DestinationError> {
    if season_folder != Some(1) {
        return Ok(None);
    }
    let Some(template) = (if season == 0 {
        specials_format
    } else {
        season_format
    }) else {
        return Ok(None);
    };
    let fail = |class| scan_failure(TemplateField::SeasonFolder, class);
    let parsed = render::parse(TemplateField::SeasonFolder, template)
        .map_err(|_| fail("invalid_template"))?;
    let facts = EpisodeNamingFacts {
        series_title: series_title.to_owned(),
        anime: false,
        season,
        episode: 0,
        episode_title: None,
        quality_title: String::new(),
        revision: None,
        custom_formats: vec![],
        air_date: None,
        item: item.clone(),
        release: ReleaseNamingFacts::default().with_season(season_title),
    };
    let name = render::render(&parsed, RenderFacts::Episode(&facts), config)
        .map_err(|_| fail("render_failed"))?;
    if name.is_empty()
        || name.len() > render::MAX_COMPONENT_BYTES
        || matches!(name.as_str(), "." | "..")
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
        || crate::text::has_direction_controls(&name)
    {
        return Err(fail("render_failed"));
    }
    Ok(Some(name))
}
/// Renders one filename-format template and joins it with the downloaded file's own
/// extension, re-capping the rendered stem so `stem.ext` never exceeds 255 bytes (NAME_MAX)
/// even though the renderer's own 255-byte cap only accounts for the stem itself.
fn finish_render(
    field: TemplateField,
    template: &str,
    facts: RenderFacts<'_>,
    config: &RenderConfig<'_>,
    root: &str,
    basename: &str,
) -> Result<String, DestinationError> {
    let parsed = render::parse(field, template).map_err(|_| {
        DestinationError::Render(RenderFailure {
            field: field.name(),
            class: "invalid_template",
        })
    })?;
    let stem = render::render(&parsed, facts, config).map_err(|_| {
        DestinationError::Render(RenderFailure {
            field: field.name(),
            class: "render_failed",
        })
    })?;
    let extension = basename.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
    let budget = render::MAX_COMPONENT_BYTES.saturating_sub(extension.len() + 1);
    let stem = render::cap_bytes(&stem, budget);
    std::path::Path::new(root)
        .join(format!("{stem}.{extension}"))
        .to_str()
        .map(str::to_owned)
        .ok_or_else(|| internal("non_utf8_destination"))
}

/// The stored facts of an imported file come from the same evidence, so a later rename agrees.
fn released(
    evidence: &crate::custom_formats::Evidence,
    media: Option<&MediaNamingFacts>,
) -> ReleaseNamingFacts {
    ReleaseNamingFacts::new(
        Some(evidence.title.clone()),
        evidence.release_group.clone(),
        media.cloned(),
    )
}

/// Whether a filename format of this domain names what a file contains. Only then is a download
/// measured before its name is decided.
pub(crate) async fn needs_media(
    c: &Connection,
    domain: MediaDomain,
) -> Result<bool, DestinationError> {
    let (scope, fields): (_, &[TemplateField]) = match domain {
        MediaDomain::Tv => (
            "tv",
            &[
                TemplateField::StandardEpisode,
                TemplateField::DailyEpisode,
                TemplateField::AnimeEpisode,
            ],
        ),
        MediaDomain::Movies => ("movies", &[TemplateField::StandardMovie]),
    };
    let columns = fields
        .iter()
        .map(|field| field.name())
        .collect::<Vec<_>>()
        .join(",");
    let row = c
        .query(
            &format!("SELECT rename_enabled,{columns} FROM naming_settings WHERE domain=?"),
            [scope],
        )
        .await?
        .next()
        .await?
        .ok_or_else(|| internal("naming_settings_missing"))?;
    if row.get::<i64>(0)? == 0 {
        return Ok(false);
    }
    for (index, field) in (1..).zip(fields) {
        // A format that does not parse is reported when the name is rendered.
        if let Some(text) = row.get::<Option<String>>(index)?
            && render::parse(*field, &text).is_ok_and(|template| template.uses_media())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

// The same exact-input score cache guards the transaction without compiling regexes
// under its writer lock. Empty score weights deliberately make naming profile-independent.
async fn matching_names(
    c: &Connection,
    target: &MediaTarget,
    field: TemplateField,
    template: &str,
    evidence: &crate::custom_formats::Evidence,
    remembered: &mut Option<crate::custom_formats::PinnedScore>,
) -> Result<(render::Template, Vec<String>), DestinationError> {
    let fail = |code: &'static str| {
        transient(code).map_or(
            DestinationError::Render(RenderFailure {
                field: field.name(),
                class: "custom_format_evaluation_failed",
            }),
            DestinationError::Unavailable,
        )
    };
    let parsed = render::parse(field, template).map_err(|_| {
        DestinationError::Render(RenderFailure {
            field: field.name(),
            class: "invalid_template",
        })
    })?;
    if !parsed.uses_custom_formats() {
        *remembered = None;
        return Ok((parsed, Vec::new()));
    }
    let media = match target {
        MediaTarget::Episode(_) => crate::api::MediaDomain::Tv,
        MediaTarget::Movie(_) => crate::api::MediaDomain::Movies,
    };
    let formats = crate::custom_formats::catalog(c, media)
        .await
        .map_err(|e| fail(e.1))?;
    let original = crate::search::downloaded::original_language(c, target)
        .await
        .map_err(|e| fail(e.0))?;
    if formats.is_empty() {
        *remembered = None;
        return Ok((parsed, Vec::new()));
    }
    let (score, pin) = crate::custom_formats::score_with_pin(
        &formats,
        media,
        evidence.clone(),
        original,
        Vec::new(),
        !c.is_autocommit(),
        remembered.as_ref(),
    )
    .await
    .map_err(|e| fail(e.0))?;
    *remembered = Some(pin);
    let mut names = formats
        .into_iter()
        .filter(|f| f.definition.include_when_renaming && score.format_ids.contains(&f.id))
        .map(|f| f.definition.name)
        .collect::<Vec<_>>();
    names.sort();
    Ok((parsed, names))
}

/// `rename_enabled=0`, or a `NULL` format for the target's domain/series-type, both fall
/// back to `root.join(basename)` -- today's exact behavior. Never invents a default template.
pub(crate) async fn resolve_owned_destination(
    c: &Connection,
    target: &MediaTarget,
    root: &str,
    basename: &str,
    quality_id: i64,
    revision: &crate::media_files::FileRevision,
    edition: Option<&str>,
    evidence: &crate::custom_formats::Evidence,
    media: Option<&MediaNamingFacts>,
) -> Result<String, DestinationError> {
    let mut remembered = None;
    resolve_owned_destination_pin(
        c,
        target,
        root,
        basename,
        quality_id,
        revision,
        edition,
        evidence,
        media,
        &mut remembered,
    )
    .await
}
pub(crate) async fn resolve_owned_destination_pin(
    c: &Connection,
    target: &MediaTarget,
    root: &str,
    basename: &str,
    quality_id: i64,
    revision: &crate::media_files::FileRevision,
    edition: Option<&str>,
    evidence: &crate::custom_formats::Evidence,
    media: Option<&MediaNamingFacts>,
    remembered: &mut Option<crate::custom_formats::PinnedScore>,
) -> Result<String, DestinationError> {
    let domain = match target {
        MediaTarget::Episode(_) => "tv",
        MediaTarget::Movie(_) => "movies",
    };
    let settings = c
        .query(
            "SELECT rename_enabled,replace_illegal_characters,colon_replacement,custom_colon_replacement,standard_episode_format,daily_episode_format,anime_episode_format,standard_movie_format,season_folder_format,specials_folder_format FROM naming_settings WHERE domain=?",
            [domain],
        )
        .await?
        .next()
        .await?
        .ok_or_else(|| internal("naming_settings_missing"))?;
    let rename_enabled = settings.get::<i64>(0)? == 1;
    if !rename_enabled && matches!(target, MediaTarget::Movie(_)) {
        *remembered = None;
        return preserved(root, basename);
    }
    let replace_illegal_characters = settings.get::<i64>(1)? == 1;
    let colon_replacement: String = settings.get(2)?;
    let custom_colon_replacement: Option<String> = settings.get(3)?;
    let colon = super::colon_from_db(&colon_replacement)
        .map_err(|_| internal("invalid_stored_naming_settings"))?;
    let config = RenderConfig {
        replace_illegal_characters,
        colon: super::colon_policy(colon, custom_colon_replacement.as_deref()),
    };
    match target {
        MediaTarget::Episode(id) => {
            let row = c
                .query(
                    "SELECT s.title,e.season,e.number,e.title,e.air_date,l.series_type,e.absolute_episode_number,s.year,s.tvdb_id,s.imdb_id,s.tmdb_id,s.tvmaze_id,l.season_folder,(SELECT title FROM seasons WHERE series_id=e.series_id AND number=e.season) FROM episodes e JOIN series s ON s.id=e.series_id LEFT JOIN library_settings l ON l.series_id=s.id WHERE e.id=?",
                    [*id],
                )
                .await?
                .next()
                .await?
                .ok_or_else(|| internal("target_missing"))?;
            // The reference builds the season path for every import, independent of
            // episode renaming; a series without season folders keeps the flat layout.
            let season_dir = season_directory(
                row.get(12)?,
                row.get(1)?,
                row.get(13)?,
                settings.get::<Option<String>>(8)?.as_deref(),
                settings.get::<Option<String>>(9)?.as_deref(),
                &row.get::<String>(0)?,
                &ItemNamingFacts {
                    year: row.get(7)?,
                    tvdb_id: row.get(8)?,
                    tmdb_id: row.get(10)?,
                    imdb_id: row.get(9)?,
                },
                &config,
            )?;
            let root = &join_season(root, season_dir);
            if !rename_enabled {
                *remembered = None;
                return preserved(root, basename);
            }
            let series_type: Option<String> = row.get(5)?;
            let field = super::episode_field(
                series_type.as_deref(),
                row.get::<Option<String>>(4)?.is_some(),
                settings
                    .get::<Option<String>>(5)?
                    .map(|t| super::needs_air_date(&t)),
                settings.get::<Option<String>>(6)?.is_some(),
            );
            let template: Option<String> = settings.get(match field {
                TemplateField::DailyEpisode => 5,
                TemplateField::AnimeEpisode => 6,
                _ => 4,
            })?;
            let Some(template) = template else {
                *remembered = None;
                return preserved(root, basename);
            };
            let (parsed, custom_formats) =
                matching_names(c, target, field, &template, evidence, remembered).await?;
            let title: String = row.get(3)?;
            if parsed.uses_episode_title() && missing_title(&title) {
                require_episode_title(c, &[*id], field).await?;
            }
            let facts = EpisodeNamingFacts {
                custom_formats,
                series_title: row.get(0)?,
                anime: series_type.as_deref() == Some("anime"),
                season: row.get(1)?,
                episode: row.get(2)?,
                episode_title: Some(title),
                quality_title: quality_title(c, "tv", quality_id).await?,
                revision: Some(revision.clone()),
                air_date: row.get(4)?,
                item: ItemNamingFacts {
                    year: row.get(7)?,
                    tvdb_id: row.get(8)?,
                    tmdb_id: row.get(10)?,
                    imdb_id: row.get(9)?,
                },
                release: released(evidence, media)
                    .with_filename(basename)
                    .with_tvmaze_id(row.get(11)?)
                    .with_season(row.get(13)?),
            };
            if parsed.uses_absolute() {
                validated_basename(root, basename)?;
                let set = render::EpisodeSetNamingFacts::from_single(&facts, row.get(6)?);
                let stem = render::render_episode_set(&parsed, &set, None, &config)
                    .map_err(|e| set_render_failure(field, e))?;
                let filename = match basename.rsplit_once('.') {
                    Some((_, ext)) if !ext.is_empty() => format!("{stem}.{ext}"),
                    _ => stem,
                };
                validated_basename(root, &filename)?;
                return preserved(root, &filename);
            }
            finish_render(
                field,
                &template,
                RenderFacts::Episode(&facts),
                &config,
                root,
                basename,
            )
        }
        MediaTarget::Movie(id) => {
            let Some(template) = settings.get::<Option<String>>(7)? else {
                *remembered = None;
                return preserved(root, basename);
            };
            let row = c
                .query(
                    "SELECT d.title,d.year,d.tmdb_id,d.imdb_id FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id WHERE m.id=?",
                    [*id],
                )
                .await?
                .next()
                .await?
                .ok_or_else(|| internal("target_missing"))?;
            let (parsed, custom_formats) = matching_names(
                c,
                target,
                TemplateField::StandardMovie,
                &template,
                evidence,
                remembered,
            )
            .await?;
            let facts = MovieNamingFacts {
                catalog: if parsed.uses_movie_catalog() {
                    super::movie_catalog(c, Some(*id), None).await?
                } else {
                    Default::default()
                },
                custom_formats,
                movie_title: row.get(0)?,
                release_year: row.get(1)?,
                edition: edition.map(str::to_owned),
                quality_title: quality_title(c, "movies", quality_id).await?,
                revision: Some(revision.clone()),
                item: ItemNamingFacts {
                    year: None,
                    tvdb_id: None,
                    tmdb_id: row.get(2)?,
                    imdb_id: row.get(3)?,
                },
                release: released(evidence, media).with_filename(basename),
            };
            finish_render(
                TemplateField::StandardMovie,
                &template,
                RenderFacts::Movie(&facts),
                &config,
                root,
                basename,
            )
        }
    }
}

/// Whether an import kept its own name although renaming is on, because no format applied to it.
/// The format is chosen as the resolvers above choose it.
pub(crate) async fn format_missing(
    c: &Connection,
    target: &crate::search::ReleaseTarget,
    source: &str,
    destination: &str,
) -> Result<bool, DestinationError> {
    let name = |path: &str| path.rsplit('/').next().unwrap_or_default().to_owned();
    if name(source) != name(destination) {
        return Ok(false);
    }
    let domain = match target {
        crate::search::ReleaseTarget::Tv { .. } => "tv",
        crate::search::ReleaseTarget::Movies { .. } => "movies",
    };
    let settings = c
        .query(
            "SELECT rename_enabled,standard_movie_format,standard_episode_format,daily_episode_format,anime_episode_format FROM naming_settings WHERE domain=?",
            [domain],
        )
        .await?
        .next()
        .await?
        .ok_or_else(|| internal("naming_settings_missing"))?;
    if settings.get::<i64>(0)? == 0 {
        return Ok(false);
    }
    let column = match target {
        crate::search::ReleaseTarget::Movies { .. } => 1,
        crate::search::ReleaseTarget::Tv {
            series_id,
            episode_ids,
        } => {
            let ids = serde_json::to_string(episode_ids).map_err(|_| internal("target_missing"))?;
            let row = c
                .query(
                    "SELECT (SELECT series_type FROM library_settings WHERE series_id=?1),NOT EXISTS(SELECT 1 FROM episodes WHERE id IN (SELECT value FROM json_each(?2)) AND air_date IS NULL)",
                    params![*series_id, ids],
                )
                .await?
                .next()
                .await?
                .ok_or_else(|| internal("target_missing"))?;
            match super::episode_field(
                row.get::<Option<String>>(0)?.as_deref(),
                row.get(1)?,
                settings
                    .get::<Option<String>>(3)?
                    .map(|t| super::needs_air_date(&t)),
                settings.get::<Option<String>>(4)?.is_some(),
            ) {
                TemplateField::DailyEpisode => 3,
                TemplateField::AnimeEpisode => 4,
                _ => 2,
            }
        }
    };
    Ok(settings.get::<Option<String>>(column)?.is_none())
}

/// Destination and policy snapshot for immutable scan inventory. The producer must
/// compare the captured naming revision during prepare, and reserve collisions for
/// the entire published manifest; this read-only resolver does not reserve paths.
#[derive(Debug)]
pub(crate) struct EpisodeSetDestination {
    pub destination: String,
    #[allow(
        dead_code,
        reason = "captured for the producer's prepare-time comparison; tests assert it"
    )]
    pub naming_revision: i64,
    pub naming_pin: Option<crate::custom_formats::PinnedScore>,
}
fn missing_title(title: &str) -> bool {
    matches!(title.trim(), "" | "TBA")
}

async fn require_episode_title(
    c: &Connection,
    ids: &[i64],
    field: TemplateField,
) -> Result<(), DestinationError> {
    use crate::import_policy::{self, EpisodeTitleRequired, MediaManagementScope};
    let policy = import_policy::read(c, crate::api::MediaDomain::Tv)
        .await
        .map_err(|_| internal("import_policy_unavailable"))?;
    let MediaManagementScope::Tv {
        episode_title_required,
        ..
    } = policy.media_management.scope
    else {
        return Err(internal("invalid_import_domain"));
    };
    if episode_title_required == EpisodeTitleRequired::Never {
        return Ok(());
    }
    // A missing title stops a new name only during the first two days. A bulk release
    // has at least four episodes sharing the same air time (including unknown times).
    let encoded = serde_json::to_string(ids).map_err(|_| internal("episode_ids_encoding"))?;
    if c.query("SELECT 1 FROM episodes e WHERE e.id IN (SELECT value FROM json_each(?1))
        AND trim(coalesce(e.title,'')) IN ('','TBA')
        AND coalesce(julianday(e.air_date_utc) >= julianday('now','-48 hours'),1)
        AND (?2 OR e.air_date_utc IS NULL OR (SELECT count(*) FROM episodes other
        WHERE other.series_id=e.series_id AND other.season=e.season AND (other.air_date_utc IS NULL OR other.air_date_utc=e.air_date_utc)) >= 4)
        LIMIT 1",params![encoded,episode_title_required == EpisodeTitleRequired::Always]).await?.next().await?.is_some() {
        return Err(scan_failure(field,"episode_title_required"));
    }
    Ok(())
}
fn scan_failure(field: TemplateField, class: &'static str) -> DestinationError {
    DestinationError::Render(RenderFailure {
        field: field.name(),
        class,
    })
}
fn set_render_failure(field: TemplateField, error: render::RenderError) -> DestinationError {
    scan_failure(
        field,
        match error {
            render::RenderError::NeedsPolicy => "multi_episode_style_required",
            render::RenderError::MissingMembershipToken => "membership_token_required",
            render::RenderError::MissingAbsoluteNumber => "absolute_number_required",
            render::RenderError::MissingAirDate => "air_date_required",
            render::RenderError::ComponentTooLong => "filename_too_long",
            render::RenderError::IllegalCharacter => "illegal_character",
            render::RenderError::InvalidEpisodeSet => "invalid_episode_set",
            _ => "render_failed",
        },
    )
}
fn validated_basename(root: &str, basename: &str) -> Result<(), DestinationError> {
    if !std::path::Path::new(root).is_absolute()
        || basename.is_empty()
        || basename.len() > render::MAX_COMPONENT_BYTES
        || matches!(basename, "." | "..")
        || basename
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
        || crate::text::has_direction_controls(basename)
    {
        return Err(scan_failure(
            TemplateField::StandardEpisode,
            "invalid_source_basename",
        ));
    }
    Ok(())
}
/// Complete membership, loaded in the caller's read/write transaction. The bounded
/// set must belong to one series/season. Duplicate IDs are harmless, conflicting
/// coordinates or missing rows fail. No filesystem writes or collision guesses.
pub(crate) async fn resolve_episode_set_destination(
    c: &Connection,
    episode_ids: &[i64],
    root: &str,
    basename: &str,
    quality_id: i64,
    revision: &crate::media_files::FileRevision,
    evidence: &crate::custom_formats::Evidence,
) -> Result<EpisodeSetDestination, DestinationError> {
    let mut remembered = None;
    resolve_episode_set_destination_pin(
        c,
        episode_ids,
        root,
        basename,
        quality_id,
        revision,
        evidence,
        None,
        &mut remembered,
    )
    .await
}
pub(crate) async fn resolve_episode_set_destination_pin(
    c: &Connection,
    episode_ids: &[i64],
    root: &str,
    basename: &str,
    quality_id: i64,
    revision: &crate::media_files::FileRevision,
    evidence: &crate::custom_formats::Evidence,
    media: Option<&MediaNamingFacts>,
    remembered: &mut Option<crate::custom_formats::PinnedScore>,
) -> Result<EpisodeSetDestination, DestinationError> {
    if c.is_autocommit() {
        return Err(internal("episode_set_requires_snapshot"));
    }
    preview_episode_set_destination_pin(
        c,
        episode_ids,
        root,
        basename,
        quality_id,
        revision,
        evidence,
        media,
        remembered,
    )
    .await
}

/// Preflight can warm the filename score outside a transaction. Admission always
/// re-renders the complete set from the transaction snapshot.
pub(crate) async fn preview_episode_set_destination(
    c: &Connection,
    episode_ids: &[i64],
    root: &str,
    basename: &str,
    quality_id: i64,
    revision: &crate::media_files::FileRevision,
    evidence: &crate::custom_formats::Evidence,
) -> Result<EpisodeSetDestination, DestinationError> {
    let mut remembered = None;
    preview_episode_set_destination_pin(
        c,
        episode_ids,
        root,
        basename,
        quality_id,
        revision,
        evidence,
        None,
        &mut remembered,
    )
    .await
}
pub(crate) async fn preview_episode_set_destination_pin(
    c: &Connection,
    episode_ids: &[i64],
    root: &str,
    basename: &str,
    quality_id: i64,
    revision: &crate::media_files::FileRevision,
    evidence: &crate::custom_formats::Evidence,
    media: Option<&MediaNamingFacts>,
    remembered: &mut Option<crate::custom_formats::PinnedScore>,
) -> Result<EpisodeSetDestination, DestinationError> {
    use render::{EpisodeMemberNamingFacts, EpisodeSetNamingFacts, MultiEpisodeStyle};
    let fail = |class| scan_failure(TemplateField::StandardEpisode, class);
    validated_basename(root, basename)?;
    if episode_ids.is_empty()
        || episode_ids.len() > render::MAX_EPISODE_MEMBERS
        || episode_ids.iter().any(|id| *id <= 0)
    {
        return Err(fail("invalid_episode_set"));
    }
    let ids = episode_ids
        .iter()
        .copied()
        .collect::<std::collections::BTreeSet<_>>();
    let encoded = serde_json::to_string(&ids).map_err(|_| internal("episode_ids_encoding"))?;
    let mut rows=c.query("SELECT e.id,e.series_id,e.season,e.number,substr(e.title,1,4097),substr(e.air_date,1,33),e.absolute_episode_number,substr(s.title,1,4097),l.series_type,s.year,s.tvdb_id,s.imdb_id,s.tmdb_id,s.tvmaze_id,l.season_folder,(SELECT title FROM seasons WHERE series_id=e.series_id AND number=e.season) FROM episodes e JOIN series s ON s.id=e.series_id LEFT JOIN library_settings l ON l.series_id=s.id WHERE e.id IN (SELECT value FROM json_each(?)) ORDER BY e.season,e.number,e.id LIMIT 20001",[encoded]).await?;
    const MAX_SET_FACT_BYTES: usize = 64 * 1024 * 1024;
    let mut fact_bytes = 0usize;
    let mut members = Vec::with_capacity(ids.len());
    let mut owner = None;
    let mut series_title = None;
    let mut series_type = None;
    let mut season_folder = None;
    let mut item = ItemNamingFacts::default();
    let mut tvmaze_id = None;
    let mut season_title = None;
    while let Some(row) = rows.next().await? {
        let current: i64 = row.get(1)?;
        if owner.is_some_and(|id| id != current) {
            return Err(fail("mixed_series"));
        }
        owner = Some(current);
        series_title = Some(row.get::<String>(7)?);
        series_type = row.get::<Option<String>>(8)?;
        season_folder = row.get(14)?;
        item = ItemNamingFacts {
            year: row.get(9)?,
            tvdb_id: row.get(10)?,
            tmdb_id: row.get(12)?,
            imdb_id: row.get(11)?,
        };
        tvmaze_id = row.get(13)?;
        season_title = row.get(15)?;
        let member = EpisodeMemberNamingFacts {
            episode_id: row.get(0)?,
            season: row.get(2)?,
            episode: row.get(3)?,
            title: row.get(4)?,
            air_date: row.get(5)?,
            absolute_episode_number: row.get(6)?,
        };
        fact_bytes = fact_bytes
            .saturating_add(std::mem::size_of::<EpisodeMemberNamingFacts>())
            .saturating_add(member.title.as_ref().map_or(0, String::len))
            .saturating_add(member.air_date.as_ref().map_or(0, String::len));
        if fact_bytes > MAX_SET_FACT_BYTES
            || member.title.as_ref().is_some_and(|s| s.len() > 4096)
            || member.air_date.as_ref().is_some_and(|s| s.len() > 32)
            || series_title.as_ref().is_some_and(|s| s.len() > 4096)
        {
            return Err(fail("naming_facts_too_large"));
        }
        members.push(member);
    }
    if members.len() != ids.len() {
        return Err(fail("target_missing"));
    }
    if members
        .windows(2)
        .any(|w| w[0].season != w[1].season || w[0].episode == w[1].episode)
    {
        return Err(fail("invalid_episode_set"));
    }
    let settings=c.query("SELECT revision,rename_enabled,replace_illegal_characters,colon_replacement,custom_colon_replacement,standard_episode_format,daily_episode_format,anime_episode_format,multi_episode_style,season_folder_format,specials_folder_format FROM naming_settings WHERE domain='tv'",()).await?.next().await?.ok_or_else(||internal("naming_settings_missing"))?;
    let naming_revision = settings.get(0)?;
    let field = super::episode_field(
        series_type.as_deref(),
        members.iter().all(|m| m.air_date.is_some()),
        settings
            .get::<Option<String>>(6)?
            .map(|t| super::needs_air_date(&t)),
        settings.get::<Option<String>>(7)?.is_some(),
    );
    let template: Option<String> = settings.get(match field {
        TemplateField::DailyEpisode => 6,
        TemplateField::AnimeEpisode => 7,
        _ => 5,
    })?;
    let colon: String = settings.get(3)?;
    let custom: Option<String> = settings.get(4)?;
    let config = RenderConfig {
        replace_illegal_characters: settings.get::<i64>(2)? == 1,
        colon: super::colon_policy(
            super::colon_from_db(&colon).map_err(|_| internal("invalid_stored_naming_settings"))?,
            custom.as_deref(),
        ),
    };
    // Packs land in the same season folder the reference builds for every import.
    let season_dir = season_directory(
        season_folder,
        members[0].season,
        season_title.clone(),
        settings.get::<Option<String>>(9)?.as_deref(),
        settings.get::<Option<String>>(10)?.as_deref(),
        series_title
            .as_deref()
            .ok_or_else(|| fail("target_missing"))?,
        &item,
        &config,
    )?;
    let root = &join_season(root, season_dir);
    if settings.get::<i64>(1)? == 0 || template.is_none() {
        *remembered = None;
        return Ok(EpisodeSetDestination {
            destination: preserved(root, basename)?,
            naming_revision,
            naming_pin: None,
        });
    }
    let template = template.unwrap();
    let style = settings
        .get::<Option<i64>>(8)?
        .map(MultiEpisodeStyle::try_from)
        .transpose()
        .map_err(|_| internal("invalid_stored_naming_style"))?;
    // Original-language/custom-format facts are series-scoped; only after proving
    // the common owner may an ID be used for that lookup. It never selects naming membership.
    let (parsed, custom_formats) = matching_names(
        c,
        &MediaTarget::Episode(members[0].episode_id),
        field,
        &template,
        evidence,
        remembered,
    )
    .await?;
    if parsed.uses_episode_title()
        && members
            .iter()
            .any(|member| missing_title(member.title.as_deref().unwrap_or_default()))
    {
        require_episode_title(c, episode_ids, field).await?;
    }
    let facts = EpisodeSetNamingFacts {
        series_title: series_title.ok_or_else(|| fail("target_missing"))?,
        anime: series_type.as_deref() == Some("anime"),
        members,
        quality_title: quality_title(c, "tv", quality_id).await?,
        revision: Some(revision.clone()),
        custom_formats,
        item,
        release: released(evidence, media)
            .with_filename(basename)
            .with_tvmaze_id(tvmaze_id)
            .with_season(season_title),
    };
    let stem = render::render_episode_set(&parsed, &facts, style, &config)
        .map_err(|e| set_render_failure(field, e))?;
    let filename = match basename.rsplit_once('.') {
        Some((_, ext)) if !ext.is_empty() => format!("{stem}.{ext}"),
        _ => stem,
    };
    validated_basename(root, &filename).map_err(|_| scan_failure(field, "filename_too_long"))?;
    Ok(EpisodeSetDestination {
        destination: preserved(root, &filename)?,
        naming_revision,
        naming_pin: remembered.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use render::ColonPolicy;
    #[tokio::test]
    async fn media_management_episode_title_wait_expires_and_respects_bulk_policy() {
        let dir = std::env::temp_dir().join(format!("hrrdarr-title-wait-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        {
            let db = crate::db::Database::open_local(dir.join("db"))
                .await
                .unwrap();
            let c = db.connect().await.unwrap();
            c.execute_batch("INSERT INTO series(id,title,path) VALUES(1,'Show','/library/Show');
                INSERT INTO seasons(series_id,number) VALUES(1,1);
                INSERT INTO episodes(id,series_id,season,number,title,air_date_utc) VALUES(1,1,1,1,'TBA',datetime('now')),(2,1,1,2,'TBA',datetime('now','-3 days')); ").await.unwrap();
            let field = TemplateField::StandardEpisode;
            assert!(matches!(
                require_episode_title(&c, &[1, 2], field).await,
                Err(DestinationError::Render(RenderFailure {
                    class: "episode_title_required",
                    ..
                }))
            ));
            require_episode_title(&c, &[2], field).await.unwrap();
            let mut policy = crate::import_policy::read(&c, crate::api::MediaDomain::Tv)
                .await
                .unwrap();
            if let crate::import_policy::MediaManagementScope::Tv {
                episode_title_required,
                ..
            } = &mut policy.media_management.scope
            {
                *episode_title_required =
                    crate::import_policy::EpisodeTitleRequired::BulkSeasonReleases;
            }
            c.execute(
                "UPDATE import_policies SET media_management_json=? WHERE media_type='tv'",
                [serde_json::to_string(&policy.media_management).unwrap()],
            )
            .await
            .unwrap();
            require_episode_title(&c, &[1], field).await.unwrap();
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn transient_evaluation_failures_retry_and_decided_ones_render() {
        // Each retry code must be one processing::preflight_failure requeues.
        for (code, retry) in [
            ("custom_format_busy", "custom_format_busy"),
            ("custom_format_timeout", "custom_format_timeout"),
            ("custom_format_worker_failed", "custom_format_worker_failed"),
            ("release_storage_error", "storage_error"),
            ("database_error", "storage_error"),
        ] {
            assert_eq!(transient(code), Some(retry), "{code}");
        }
        // A writer-side cache miss is a decided conflict (owned_tests pins it as Render).
        for code in [
            "custom_format_state_changed",
            "custom_format_regex_invalid",
            "custom_format_facts_invalid",
            "invalid_request",
        ] {
            assert_eq!(transient(code), None, "{code}");
        }
    }

    fn config() -> RenderConfig<'static> {
        RenderConfig {
            replace_illegal_characters: true,
            colon: ColonPolicy::Dash,
        }
    }

    /// #447: a file that already had the right name was named by its format, not left alone.
    #[tokio::test]
    async fn a_format_is_missing_only_when_none_applies_to_the_series_type() {
        let folder =
            std::env::temp_dir().join(format!("hrrdarr-format-missing-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&folder).unwrap();
        let db = crate::db::Database::open_local(folder.join("db"))
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        c.execute_batch("INSERT INTO series(id,title,path) VALUES(1,'Show','/library/Show'); INSERT INTO seasons(series_id,number) VALUES(1,1);
            INSERT INTO episodes(id,series_id,season,number,title,air_date) VALUES(1,1,1,1,'One','2020-01-01'),(2,1,1,2,'Two',NULL);
            INSERT INTO library_settings(media_type,series_id,series_type,use_scene_numbering) VALUES('tv',1,'standard',0);").await.unwrap();
        let daily = "'{Series Title} {Air-Date}'";
        let anime = "'{Series Title} {absolute:000}'";
        for (kind, episode, standard, daily, anime, missing) in [
            ("standard", 1, "NULL", daily, anime, true),
            ("standard", 1, "'{Series Title}'", "NULL", "NULL", false),
            ("daily", 1, "NULL", daily, "NULL", false),
            ("daily", 2, "NULL", daily, "NULL", true),
            ("anime", 1, "NULL", "NULL", anime, false),
            ("anime", 1, "NULL", daily, "NULL", true),
        ] {
            c.execute_batch(&format!("UPDATE library_settings SET series_type='{kind}'; UPDATE naming_settings SET rename_enabled=1,standard_episode_format={standard},daily_episode_format={daily},anime_episode_format={anime},revision=revision+1 WHERE domain='tv'")).await.unwrap();
            let target = crate::search::ReleaseTarget::Tv {
                series_id: 1,
                episode_ids: vec![episode],
            };
            let check = async |to| format_missing(&c, &target, "/dl/a.mkv", to).await.unwrap();
            assert_eq!(
                check("/library/Show/a.mkv").await,
                missing,
                "{kind} {episode}"
            );
            assert!(!check("/library/Show/b.mkv").await);
        }
        drop((c, db));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn complete_set_destination_reads_real_members_and_preserves_unconfigured_basename() {
        struct Scratch(std::path::PathBuf);
        impl Drop for Scratch {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let scratch = Scratch(
            std::env::temp_dir().join(format!("hrrdarr-set-naming-{}", uuid::Uuid::new_v4())),
        );
        std::fs::create_dir(&scratch.0).unwrap();
        let db = crate::db::Database::open_local(scratch.0.join("db"))
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        c.execute("INSERT INTO series(id,title,path) VALUES(1,'Halcyon Vale','/library/Show'),(2,'Other','/library/Other')",()).await.unwrap();
        c.execute(
            "INSERT INTO seasons(series_id,number) VALUES(1,3),(2,3)",
            (),
        )
        .await
        .unwrap();
        c.execute("INSERT INTO episodes(id,series_id,season,number,title,absolute_episode_number) VALUES(7,1,3,7,'Part One',47),(8,1,3,8,'Part Two',48),(10,1,3,10,'Part Four',50),(20,2,3,7,'Other',7)",()).await.unwrap();
        let evidence = crate::custom_formats::Evidence {
            version: 1,
            revision: None,
            title: "release".into(),
            filename: None,
            languages: None,
            release_group: None,
            indexer_flags: None,
            release_type: None,
            size: None,
            year: None,
            edition: None,
            source: 0,
            resolution: 0,
            modifier: 0,
        };
        let revision = crate::media_files::FileRevision {
            version: 1,
            real: 0,
            is_repack: false,
        };
        assert!(
            resolve_episode_set_destination(
                &c,
                &[7, 8],
                "/library/Show",
                "complete.mkv",
                0,
                &revision,
                &evidence
            )
            .await
            .is_err()
        );
        let tx = c.transaction().await.unwrap();
        let original = resolve_episode_set_destination(
            &tx,
            &[8, 7, 7],
            "/library/Show",
            "complete.mkv",
            0,
            &revision,
            &evidence,
        )
        .await
        .unwrap();
        assert_eq!(original.destination, "/library/Show/complete.mkv");
        // Reasoning: 0257_season_folder_defaults advances initial TV naming revision from 2 to 3.
        assert_eq!(original.naming_revision, 3);
        assert!(
            resolve_episode_set_destination(
                &tx,
                &[7, 20],
                "/library/Show",
                "complete.mkv",
                0,
                &revision,
                &evidence
            )
            .await
            .is_err()
        );
        assert!(
            resolve_episode_set_destination(
                &tx,
                &[7, 99],
                "/library/Show",
                "complete.mkv",
                0,
                &revision,
                &evidence
            )
            .await
            .is_err()
        );
        assert!(
            resolve_episode_set_destination(
                &tx,
                &[7, 8],
                "/library/Show",
                "../escape.mkv",
                0,
                &revision,
                &evidence
            )
            .await
            .is_err()
        );
        tx.rollback().await.unwrap();
        c.execute("UPDATE naming_settings SET rename_enabled=1,standard_episode_format='S{season:00}E{episode:00}',multi_episode_style=NULL,revision=revision+1 WHERE domain='tv'",()).await.unwrap();
        let tx = c.transaction().await.unwrap();
        let error = resolve_episode_set_destination(
            &tx,
            &[7, 8],
            "/library/Show",
            "complete.mkv",
            0,
            &revision,
            &evidence,
        )
        .await
        .unwrap_err();
        assert!(matches!(
            error,
            DestinationError::Render(RenderFailure {
                class: "multi_episode_style_required",
                ..
            })
        ));
        tx.rollback().await.unwrap();
        c.execute("UPDATE naming_settings SET multi_episode_style=5,revision=revision+1 WHERE domain='tv'",()).await.unwrap();
        let tx = c.transaction().await.unwrap();
        let named = resolve_episode_set_destination(
            &tx,
            &[10, 8, 7],
            "/library/Show",
            "complete.mkv",
            0,
            &revision,
            &evidence,
        )
        .await
        .unwrap();
        assert_eq!(named.destination, "/library/Show/S03E07-E08+E10.mkv");
        assert_eq!(named.naming_revision, 5);
        tx.rollback().await.unwrap();
        c.execute("UPDATE naming_settings SET standard_episode_format=NULL,revision=revision+1 WHERE domain='tv'",()).await.unwrap();
        let tx = c.transaction().await.unwrap();
        let original = resolve_episode_set_destination(
            &tx,
            &[7, 8],
            "/library/Show",
            "complete.mkv",
            0,
            &revision,
            &evidence,
        )
        .await
        .unwrap();
        assert_eq!(original.destination, "/library/Show/complete.mkv");
        assert_eq!(original.naming_revision, 6);
        tx.rollback().await.unwrap();
    }
    #[test]
    fn short_stem_is_untouched_and_joined_with_the_downloaded_files_own_extension() {
        let facts = EpisodeNamingFacts {
            item: Default::default(),
            release: Default::default(),
            series_title: "Halcyon Vale".into(),
            anime: false,
            season: 3,
            episode: 7,
            episode_title: Some("The Long Dark".into()),
            quality_title: "WEBDL-1080p".into(),
            revision: None,
            custom_formats: vec![],
            air_date: None,
        };
        let destination = finish_render(
            TemplateField::StandardEpisode,
            "{Series Title} - S{season:00}E{episode:00}",
            RenderFacts::Episode(&facts),
            &config(),
            "/library/Show",
            "release.name.mkv",
        )
        .unwrap();
        assert_eq!(destination, "/library/Show/Halcyon Vale - S03E07.mkv");
    }

    #[test]
    fn a_very_long_rendered_stem_is_capped_to_leave_room_for_the_extension() {
        let facts = EpisodeNamingFacts {
            item: Default::default(),
            release: Default::default(),
            series_title: "x".repeat(500),
            anime: false,
            season: 1,
            episode: 1,
            episode_title: None,
            quality_title: "WEBDL-1080p".into(),
            revision: None,
            custom_formats: vec![],
            air_date: None,
        };
        let destination = finish_render(
            TemplateField::StandardEpisode,
            "{Series Title}",
            RenderFacts::Episode(&facts),
            &config(),
            "/library/Show",
            "source.mkv",
        )
        .unwrap();
        let filename = std::path::Path::new(&destination)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap();
        // 255 (NAME_MAX) total, minus ".mkv" (4 bytes), minus the joining dot (1 byte).
        assert_eq!(filename.len(), 255);
        assert!(filename.ends_with(".mkv"));
        let mut facts = facts;
        facts.custom_formats = vec!["é".repeat(100), "ü".repeat(100)];
        let destination = finish_render(
            TemplateField::StandardEpisode,
            "{Custom Formats}",
            RenderFacts::Episode(&facts),
            &config(),
            "/library/Show",
            "source.mkv",
        )
        .unwrap();
        let filename = std::path::Path::new(&destination)
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        assert!(filename.len() <= render::MAX_COMPONENT_BYTES);
        assert!(filename.ends_with(".mkv"));
    }

    #[test]
    fn a_template_that_renders_empty_is_a_render_error_not_a_silent_fallback() {
        let facts = EpisodeNamingFacts {
            item: Default::default(),
            release: Default::default(),
            series_title: "Halcyon Vale".into(),
            anime: false,
            season: 1,
            episode: 1,
            episode_title: None,
            quality_title: "WEBDL-1080p".into(),
            revision: None,
            custom_formats: vec![],
            air_date: None,
        };
        let err = finish_render(
            TemplateField::StandardEpisode,
            "{Episode Title}",
            RenderFacts::Episode(&facts),
            &config(),
            "/library/Show",
            "release.mkv",
        )
        .unwrap_err();
        assert!(
            matches!(
                err,
                DestinationError::Render(RenderFailure {
                    field: "standard_episode_format",
                    class: "render_failed"
                })
            ),
            "{err:?}"
        );
    }

    /// #648: imports place episodes in the rendered season folder, like the reference —
    /// including when episode renaming is off, and for specials and multi-episode packs.
    #[tokio::test]
    async fn imports_place_episodes_in_the_season_folder() {
        let folder =
            std::env::temp_dir().join(format!("hrrdarr-season-import-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&folder).unwrap();
        let db = crate::db::Database::open_local(folder.join("db"))
            .await
            .unwrap();
        let c = db.connect().await.unwrap();
        c.execute_batch(
            "INSERT INTO series(id,title,path,year,tvdb_id) VALUES(1,'Show','/library/Show',2020,101);\
             INSERT INTO seasons(series_id,number) VALUES(1,0),(1,1);\
             INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'One'),(2,1,0,1,'Special'),(3,1,1,2,'Two');\
             INSERT INTO library_settings(media_type,series_id,series_type,use_scene_numbering,season_folder) VALUES('tv',1,'standard',0,1);\
             UPDATE naming_settings SET rename_enabled=1,standard_episode_format='{Series Title} - S{season:00}E{episode:00}',season_folder_format='Season {season}',specials_folder_format='Specials',revision=revision+1 WHERE domain='tv';",
        )
        .await
        .unwrap();
        let revision = crate::media_files::FileRevision {
            version: 1,
            real: 0,
            is_repack: false,
        };
        let evidence = |stem: &str| {
            let parsed = crate::search::parser::parse(stem, true).unwrap();
            crate::custom_formats::parsed(stem, &parsed, true, Some(1073741824))
        };
        let single = evidence("Show.S01E01.1080p.WEB-DL");
        let dest = resolve_owned_destination(
            &c,
            &MediaTarget::Episode(1),
            "/library/Show",
            "Show.S01E01.1080p.WEB-DL.mkv",
            7,
            &revision,
            None,
            &single,
            None,
        )
        .await
        .unwrap();
        assert_eq!(dest, "/library/Show/Season 1/Show - S01E01.mkv");
        let special = evidence("Show.S00E01.1080p.WEB-DL");
        let dest = resolve_owned_destination(
            &c,
            &MediaTarget::Episode(2),
            "/library/Show",
            "Show.S00E01.1080p.WEB-DL.mkv",
            7,
            &revision,
            None,
            &special,
            None,
        )
        .await
        .unwrap();
        assert_eq!(dest, "/library/Show/Specials/Show - S00E01.mkv");
        // Renaming off keeps the original basename but still uses the season folder.
        c.execute(
            "UPDATE naming_settings SET rename_enabled=0,revision=revision+1 WHERE domain='tv'",
            (),
        )
        .await
        .unwrap();
        let dest = resolve_owned_destination(
            &c,
            &MediaTarget::Episode(1),
            "/library/Show",
            "release.mkv",
            7,
            &revision,
            None,
            &single,
            None,
        )
        .await
        .unwrap();
        assert_eq!(dest, "/library/Show/Season 1/release.mkv");
        // Season folders off: flat.
        c.execute_batch(
            "UPDATE naming_settings SET rename_enabled=1,revision=revision+1 WHERE domain='tv';\
             UPDATE library_settings SET season_folder=0;",
        )
        .await
        .unwrap();
        let dest = resolve_owned_destination(
            &c,
            &MediaTarget::Episode(1),
            "/library/Show",
            "release.mkv",
            7,
            &revision,
            None,
            &single,
            None,
        )
        .await
        .unwrap();
        assert_eq!(dest, "/library/Show/Show - S01E01.mkv");
        // No stored season format: flat, never invented at import time.
        c.execute_batch(
            "UPDATE library_settings SET season_folder=1;\
             UPDATE naming_settings SET season_folder_format=NULL,revision=revision+1 WHERE domain='tv';",
        )
        .await
        .unwrap();
        let dest = resolve_owned_destination(
            &c,
            &MediaTarget::Episode(1),
            "/library/Show",
            "release.mkv",
            7,
            &revision,
            None,
            &single,
            None,
        )
        .await
        .unwrap();
        assert_eq!(dest, "/library/Show/Show - S01E01.mkv");
        // A multi-episode pack lands in the same season folder.
        c.execute_batch(
            "UPDATE naming_settings SET season_folder_format='Season {season}',revision=revision+1 WHERE domain='tv';",
        )
        .await
        .unwrap();
        let pack = evidence("Show.S01E01E02.1080p.WEB-DL");
        let dest = preview_episode_set_destination(
            &c,
            &[1, 3],
            "/library/Show",
            "Show.S01E01E02.1080p.WEB-DL.mkv",
            7,
            &revision,
            &pack,
        )
        .await
        .unwrap();
        assert!(
            dest.destination.starts_with("/library/Show/Season 1/")
                && dest.destination.ends_with(".mkv"),
            "{}",
            dest.destination
        );
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
